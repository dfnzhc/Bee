use crate::{resources::check_range, vk_error, vk_types::*, VulkanDevice};
use ash::vk;
use bee_rhi::*;

struct CommandSubslot {
    pool: vk::CommandPool,
    command: vk::CommandBuffer,
    value: u64,
    staging: Vec<BufferId>,
}

impl CommandSubslot {
    fn new(device: &ash::Device, family: u32) -> Result<Self> {
        let info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(family)
            .flags(vk::CommandPoolCreateFlags::TRANSIENT);
        let pool = unsafe { device.create_command_pool(&info, None) }
            .map_err(|error| vk_error("vkCreateCommandPool", error))?;
        let info = vk::CommandBufferAllocateInfo::default()
            .command_pool(pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        match unsafe { device.allocate_command_buffers(&info) } {
            Ok(commands) => Ok(Self {
                pool,
                command: commands[0],
                value: 0,
                staging: Vec::new(),
            }),
            Err(error) => {
                unsafe { device.destroy_command_pool(pool, None) };
                Err(vk_error("vkAllocateCommandBuffers", error))
            }
        }
    }
}

pub(crate) struct Queue {
    pub family: u32,
    pub raw: vk::Queue,
    pub timeline: vk::Semaphore,
    pub value: u64,
    slots: Vec<Vec<CommandSubslot>>,
}

pub(crate) struct CommandSlots {
    device: ash::Device,
    pub queues: Vec<Queue>,
}

impl CommandSlots {
    pub fn new(device: &ash::Device, families: &[u32], slots: u32) -> Result<Self> {
        let mut result = Self {
            device: device.clone(),
            queues: Vec::new(),
        };
        for &family in families {
            let timeline = create_timeline(device, 0)?;
            result.queues.push(Queue {
                family,
                raw: unsafe { device.get_device_queue(family, 0) },
                timeline,
                value: 0,
                slots: (0..slots).map(|_| Vec::new()).collect(),
            });
        }
        Ok(result)
    }

    pub fn frame_slots(&self) -> usize {
        self.queues[0].slots.len()
    }
}

impl Drop for CommandSlots {
    fn drop(&mut self) {
        unsafe {
            for queue in &self.queues {
                for slot in queue.slots.iter().flatten() {
                    self.device.destroy_command_pool(slot.pool, None);
                }
                self.device.destroy_semaphore(queue.timeline, None);
            }
        }
    }
}

pub(crate) fn create_timeline(device: &ash::Device, initial_value: u64) -> Result<vk::Semaphore> {
    let mut timeline = vk::SemaphoreTypeCreateInfo::default()
        .semaphore_type(vk::SemaphoreType::TIMELINE)
        .initial_value(initial_value);
    unsafe {
        device.create_semaphore(
            &vk::SemaphoreCreateInfo::default().push_next(&mut timeline),
            None,
        )
    }
    .map_err(|error| vk_error("vkCreateSemaphore (timeline)", error))
}

pub(crate) fn wait(
    device: &ash::Device,
    semaphore: vk::Semaphore,
    value: u64,
    timeout_ns: u64,
) -> Result<()> {
    let semaphores = [semaphore];
    let values = [value];
    let info = vk::SemaphoreWaitInfo::default()
        .semaphores(&semaphores)
        .values(&values);
    unsafe { device.wait_semaphores(&info, timeout_ns) }.map_err(|error| {
        if error == vk::Result::TIMEOUT {
            Error::Timeout
        } else {
            vk_error("vkWaitSemaphores", error)
        }
    })
}

pub struct VulkanEncoder<'a> {
    pub(crate) device: &'a mut VulkanDevice,
    pub(crate) command: vk::CommandBuffer,
    pub(crate) queue: QueueType,
    queue_index: usize,
    pub(crate) slot_index: usize,
    subslot_index: usize,
    staging: Vec<BufferId>,
    pub(crate) render_area: Option<Rect>,
    pub(crate) pipeline: Option<PipelineId>,
    pub(crate) descriptor_bound: [bool; 3],
    pub(crate) index_count: u64,
    pub(crate) sbt_uses: Vec<PipelineId>,
}

impl VulkanDevice {
    /// 查询帧槽是否可以重用，不等待仍在运行的提交。
    pub fn frame_slot_ready(&self, frame_slot: u32) -> Result<bool> {
        let commands = self.commands.as_ref().unwrap();
        if frame_slot as usize >= commands.frame_slots() {
            return Err(Error::Invalid(format!(
                "invalid command frame slot {frame_slot}"
            )));
        }
        for queue in &commands.queues {
            if let Some(value) = queue.slots[frame_slot as usize]
                .iter()
                .map(|slot| slot.value)
                .max()
            {
                let completed = unsafe { self.raw.get_semaphore_counter_value(queue.timeline) }
                    .map_err(|error| vk_error("vkGetSemaphoreCounterValue", error))?;
                if completed < value {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub fn wait_frame_slot(&mut self, frame_slot: u32) -> Result<()> {
        let commands = self.commands.as_ref().unwrap();
        if frame_slot as usize >= commands.frame_slots() {
            return Err(Error::Invalid(format!(
                "invalid command frame slot {frame_slot}"
            )));
        }
        // 每个物理队列只需等待该帧槽最后一次提交。
        for queue in &commands.queues {
            let subslots = &queue.slots[frame_slot as usize];
            if let Some(value) = subslots
                .iter()
                .map(|slot| slot.value)
                .max()
                .filter(|&v| v != 0)
            {
                wait(&self.raw, queue.timeline, value, u64::MAX)?;
            }
        }
        self.collect_garbage()
    }

    /// # Safety
    /// 调用方须遵循 RHI 状态与同步契约。
    pub unsafe fn begin_commands(
        &mut self,
        queue: QueueType,
        frame_slot: u32,
    ) -> Result<VulkanEncoder<'_>> {
        let family = self.capabilities.queues.get(queue).group;
        let slot_index = frame_slot as usize;
        let queues = &mut self.commands.as_mut().unwrap().queues;
        let queue_index = queues
            .iter()
            .position(|queue| queue.family == family)
            .unwrap();
        let state = &mut queues[queue_index];
        let subslots = state
            .slots
            .get_mut(slot_index)
            .ok_or_else(|| Error::Invalid(format!("invalid command frame slot {frame_slot}")))?;
        let completed = unsafe { self.raw.get_semaphore_counter_value(state.timeline) }
            .map_err(|error| vk_error("vkGetSemaphoreCounterValue", error))?;
        // 帧内提交不等待先前批次，只重用已完成的命令池。
        let subslot_index = match subslots.iter().position(|slot| slot.value <= completed) {
            Some(index) => index,
            None => {
                subslots.push(CommandSubslot::new(&self.raw, family)?);
                subslots.len() - 1
            }
        };
        let slot = &mut subslots[subslot_index];
        unsafe {
            self.raw
                .reset_command_pool(slot.pool, vk::CommandPoolResetFlags::empty())
        }
        .map_err(|error| vk_error("vkResetCommandPool", error))?;
        let command = slot.command;
        let staged = std::mem::take(&mut slot.staging);
        for id in staged {
            self.free_private_buffer(id);
        }
        self.collect_garbage()?;
        unsafe {
            self.raw.begin_command_buffer(
                command,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
        }
        .map_err(|error| vk_error("vkBeginCommandBuffer", error))?;
        Ok(VulkanEncoder {
            device: self,
            command,
            queue,
            queue_index,
            slot_index,
            subslot_index,
            staging: Vec::new(),
            render_area: None,
            pipeline: None,
            descriptor_bound: [false; 3],
            index_count: 0,
            sbt_uses: Vec::new(),
        })
    }

    pub(crate) fn free_private_buffer(&mut self, id: BufferId) {
        let device = self.raw.clone();
        let resources = self.resources_mut();
        let buffer = resources.buffers.remove(id).expect("live private buffer");
        resources.free_buffer(&device, buffer);
    }

    pub fn wait_idle(&mut self) -> Result<()> {
        unsafe { self.raw.device_wait_idle() }
            .map_err(|error| vk_error("vkDeviceWaitIdle", error))?;
        self.release_after_idle();
        Ok(())
    }
}

impl VulkanEncoder<'_> {
    pub(crate) fn finish(
        mut self,
        info: &SubmitInfo<'_>,
        binary_waits: &[vk::SemaphoreSubmitInfo<'_>],
        binary_signals: &[vk::SemaphoreSubmitInfo<'_>],
        submitted: impl FnOnce(&mut VulkanDevice, u64) -> Result<()>,
    ) -> Result<()> {
        if self.render_area.is_some() {
            return Err(Error::Invalid(
                "end dynamic rendering before submitting".into(),
            ));
        }
        let ray = self.device.capabilities.ray_tracing == RayTracingSupport::Available;
        let family = self.device.capabilities.queues.get(self.queue).group;
        let timelines = &self.device.retirement.timelines;
        let mut waits = binary_waits.to_vec();
        let mut signals = binary_signals.to_vec();
        for &(id, value, stage) in info.wait_timelines {
            let semaphore = timelines.get(id)?.raw;
            let mask = stages(stage, ray);
            if mask.is_empty() || waits.iter().any(|wait| wait.semaphore == semaphore) {
                return Err(Error::Invalid(
                    "timeline wait needs a stage and unique semaphore".into(),
                ));
            }
            waits.push(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(semaphore)
                    .value(value)
                    .stage_mask(mask),
            );
        }
        for &(id, value, stage) in info.signal_timelines {
            let timeline = timelines.get(id)?;
            let mask = stages(stage, ray);
            if mask.is_empty()
                || value <= timeline.signal
                || signals
                    .iter()
                    .any(|signal| signal.semaphore == timeline.raw)
            {
                return Err(Error::Invalid(
                    "timeline signal needs a stage and increasing value on a unique semaphore"
                        .into(),
                ));
            }
            let crosses_queues = timeline.signal_queue.is_some_and(|owner| owner != family);
            if let Some(wait) = waits.iter_mut().find(|wait| wait.semaphore == timeline.raw) {
                if wait.value >= value {
                    return Err(Error::Invalid(
                        "timeline signal must exceed the wait value".into(),
                    ));
                }
                if crosses_queues {
                    wait.value = wait.value.max(timeline.signal);
                    wait.stage_mask |= vk::PipelineStageFlags2::ALL_COMMANDS;
                }
            } else if crosses_queues {
                // 等待另一队列先前登记的信号，避免 Timeline 值乱序完成。
                waits.push(
                    vk::SemaphoreSubmitInfo::default()
                        .semaphore(timeline.raw)
                        .value(timeline.signal)
                        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
                );
            }
            signals.push(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(timeline.raw)
                    .value(value)
                    .stage_mask(mask),
            );
        }
        // SBT 首次使用时上传，其他队列只需等待首次上传的完成点。
        for &id in &self.sbt_uses {
            let sbt = self
                .device
                .retirement
                .pipelines
                .get(id)?
                .sbt
                .as_ref()
                .unwrap();
            if let Some((queue, value)) = sbt
                .submitted
                .filter(|(queue, _)| *queue != self.queue_index)
            {
                let semaphore = self.device.commands.as_ref().unwrap().queues[queue].timeline;
                if let Some(wait) = waits.iter_mut().find(|wait| wait.semaphore == semaphore) {
                    wait.value = wait.value.max(value);
                } else {
                    waits.push(
                        vk::SemaphoreSubmitInfo::default()
                            .semaphore(semaphore)
                            .value(value)
                            .stage_mask(vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR),
                    );
                }
            }
        }
        let device = &self.device.raw;
        unsafe { device.end_command_buffer(self.command) }
            .map_err(|error| vk_error("vkEndCommandBuffer", error))?;
        let queue = &mut self.device.commands.as_mut().unwrap().queues[self.queue_index];
        let value = queue
            .value
            .checked_add(1)
            .ok_or_else(|| Error::Backend("queue timeline exhausted".into()))?;
        let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(self.command)];
        signals.push(
            vk::SemaphoreSubmitInfo::default()
                .semaphore(queue.timeline)
                .value(value)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
        );
        let native = vk::SubmitInfo2::default()
            .command_buffer_infos(&commands)
            .wait_semaphore_infos(&waits)
            .signal_semaphore_infos(&signals);
        unsafe { device.queue_submit2(queue.raw, &[native], vk::Fence::null()) }
            .map_err(|error| vk_error("vkQueueSubmit2", error))?;
        queue.value = value;
        let slot = &mut queue.slots[self.slot_index][self.subslot_index];
        slot.value = value;
        slot.staging = std::mem::take(&mut self.staging);
        for &id in &self.sbt_uses {
            let sbt = self
                .device
                .retirement
                .pipelines
                .get_mut(id)
                .unwrap()
                .sbt
                .as_mut()
                .unwrap();
            if sbt.submitted.is_none() {
                sbt.submitted = Some((self.queue_index, value));
                sbt.bytes = Vec::new();
            }
        }
        for &(id, value, _) in info.signal_timelines {
            let timeline = self
                .device
                .retirement
                .timelines
                .get_mut(id)
                .expect("validated signal");
            timeline.signal = value;
            timeline.signal_queue = Some(family);
        }
        submitted(self.device, value)
    }

    pub fn submit(self, info: &SubmitInfo<'_>) -> Result<()> {
        self.finish(info, &[], &[], |_, _| Ok(()))
    }

    fn queue_scope(
        &self,
        before: ResourceState,
        after: ResourceState,
        ownership: Option<QueueTransfer>,
    ) -> Result<(ResourceState, ResourceState, u32, u32)> {
        let ignored = vk::QUEUE_FAMILY_IGNORED;
        if let Some(transfer) = ownership {
            let queues = &self.device.capabilities.queues;
            let src = queues.get(transfer.source).group;
            let dst = queues.get(transfer.destination).group;
            let current = queues.get(self.queue).group;
            if src != dst {
                return if current == src {
                    Ok((before, ResourceState::default(), src, dst))
                } else if current == dst {
                    Ok((ResourceState::default(), after, src, dst))
                } else {
                    Err(Error::Invalid(
                        "queue ownership barrier recorded on an unrelated queue".into(),
                    ))
                };
            }
        }
        Ok((before, after, ignored, ignored))
    }

    pub fn barriers(&mut self, batch: &BarrierBatch<'_>) -> Result<()> {
        if self.render_area.is_some() {
            return Err(Error::Invalid(
                "barriers must be recorded outside rendering".into(),
            ));
        }
        let ray = self.device.capabilities.ray_tracing == RayTracingSupport::Available;
        let stage = |state: ResourceState| stages(state.stages, ray);
        let memory = batch
            .memory
            .iter()
            .map(|barrier| {
                vk::MemoryBarrier2::default()
                    .src_stage_mask(stage(barrier.before))
                    .src_access_mask(access(barrier.before.access))
                    .dst_stage_mask(stage(barrier.after))
                    .dst_access_mask(access(barrier.after.access))
            })
            .collect::<Vec<_>>();
        let mut buffers = Vec::with_capacity(batch.buffers.len());
        for barrier in batch.buffers {
            let buffer = self.device.resources().buffers.get(barrier.buffer.buffer)?;
            check_range(barrier.buffer.offset, barrier.buffer.size, buffer.desc.size)?;
            let (before, after, src, dst) =
                self.queue_scope(barrier.before, barrier.after, barrier.queue_transfer)?;
            buffers.push(
                vk::BufferMemoryBarrier2::default()
                    .buffer(buffer.raw)
                    .offset(barrier.buffer.offset)
                    .size(barrier.buffer.size)
                    .src_stage_mask(stage(before))
                    .src_access_mask(access(before.access))
                    .dst_stage_mask(stage(after))
                    .dst_access_mask(access(after.access))
                    .src_queue_family_index(src)
                    .dst_queue_family_index(dst),
            );
        }
        let mut textures = Vec::with_capacity(batch.textures.len());
        for barrier in batch.textures {
            let texture = self.device.resources().textures.get(barrier.texture)?;
            let range = &barrier.range;
            if range.mips.is_empty()
                || range.layers.is_empty()
                || range.mips.end > texture.desc.mips
                || range.layers.end > texture.desc.layers
                || range.aspects.is_empty()
                || !format_aspects(texture.desc.format).contains(range.aspects)
            {
                return Err(Error::Invalid("invalid texture subresource range".into()));
            }
            let subresources = vk::ImageSubresourceRange::default()
                .aspect_mask(aspect(range.aspects))
                .base_mip_level(range.mips.start)
                .level_count(range.mips.end - range.mips.start)
                .base_array_layer(range.layers.start)
                .layer_count(range.layers.end - range.layers.start);
            let (before, after, src, dst) =
                self.queue_scope(barrier.before, barrier.after, barrier.queue_transfer)?;
            textures.push(
                vk::ImageMemoryBarrier2::default()
                    .image(texture.raw)
                    .subresource_range(subresources)
                    .old_layout(layout(barrier.old_layout))
                    .new_layout(layout(barrier.new_layout))
                    .src_stage_mask(stage(before))
                    .src_access_mask(access(before.access))
                    .dst_stage_mask(stage(after))
                    .dst_access_mask(access(after.access))
                    .src_queue_family_index(src)
                    .dst_queue_family_index(dst),
            );
        }
        let info = vk::DependencyInfo::default()
            .memory_barriers(&memory)
            .buffer_memory_barriers(&buffers)
            .image_memory_barriers(&textures);
        unsafe { self.device.raw.cmd_pipeline_barrier2(self.command, &info) };
        Ok(())
    }

    pub fn copy_buffer(&mut self, src: BufferSlice, dst: BufferSlice) -> Result<()> {
        if self.render_area.is_some() {
            return Err(Error::Invalid(
                "copies must be recorded outside rendering".into(),
            ));
        }
        let source = self.device.resources().buffers.get(src.buffer)?;
        let destination = self.device.resources().buffers.get(dst.buffer)?;
        if src.size != dst.size
            || !source.desc.usage.contains(BufferUsage::COPY_SRC)
            || !destination.desc.usage.contains(BufferUsage::COPY_DST)
        {
            return Err(Error::Invalid(
                "buffer copy needs matching sizes and copy usages".into(),
            ));
        }
        check_range(src.offset, src.size, source.desc.size)?;
        check_range(dst.offset, dst.size, destination.desc.size)?;
        let region = vk::BufferCopy::default()
            .src_offset(src.offset)
            .dst_offset(dst.offset)
            .size(src.size);
        unsafe {
            self.device
                .raw
                .cmd_copy_buffer(self.command, source.raw, destination.raw, &[region])
        };
        Ok(())
    }

    fn copy_texture(
        &mut self,
        buffer: BufferId,
        texture: TextureId,
        copy: BufferTextureCopy,
        upload: bool,
    ) -> Result<()> {
        if self.render_area.is_some() {
            return Err(Error::Invalid(
                "copies must be recorded outside rendering".into(),
            ));
        }
        let buffer = self.device.resources().buffers.get(buffer)?;
        let texture = self.device.resources().textures.get(texture)?;
        let buffer_usage = if upload {
            BufferUsage::COPY_SRC
        } else {
            BufferUsage::COPY_DST
        };
        let image_usage = if upload {
            TextureUsage::COPY_DST
        } else {
            TextureUsage::COPY_SRC
        };
        if !buffer.desc.usage.contains(buffer_usage)
            || !texture.desc.usage.contains(image_usage)
            || copy.mip >= texture.desc.mips
            || copy.layer >= texture.desc.layers
            || copy.aspect.bits().count_ones() != 1
            || !format_aspects(texture.desc.format).contains(copy.aspect)
        {
            return Err(Error::Invalid(
                "texture copy needs valid copy usages and subresource".into(),
            ));
        }
        let texel_bytes = match (texture.desc.format, copy.aspect) {
            (Format::R8Unorm, _) | (Format::D24UnormS8Uint, TextureAspect::STENCIL) => 1,
            (Format::Rgba16Float, _) => 8,
            (Format::Rgb32Float, _) => 12,
            (Format::Rgba32Float, _) => 16,
            _ => 4,
        };
        for axis in 0..2 {
            check_range(
                u64::from(copy.area.origin[axis]),
                u64::from(copy.area.extent[axis]),
                u64::from((texture.desc.extent[axis] >> copy.mip).max(1)),
            )?;
        }
        if !copy.buffer_offset.is_multiple_of(texel_bytes)
            || ((self.queue == QueueType::Transfer || copy.aspect != TextureAspect::COLOR)
                && !copy.buffer_offset.is_multiple_of(4))
        {
            return Err(Error::Invalid(
                "texture copy buffer offset is misaligned".into(),
            ));
        }
        let bytes = u64::from(copy.area.extent[0])
            .checked_mul(u64::from(copy.area.extent[1]))
            .and_then(|pixels| pixels.checked_mul(texel_bytes))
            .ok_or_else(|| Error::Invalid("texture copy byte count overflow".into()))?;
        check_range(copy.buffer_offset, bytes, buffer.desc.size)?;
        let region = vk::BufferImageCopy::default()
            .buffer_offset(copy.buffer_offset)
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(aspect(copy.aspect))
                    .mip_level(copy.mip)
                    .base_array_layer(copy.layer)
                    .layer_count(1),
            )
            .image_offset(vk::Offset3D {
                x: copy.area.origin[0] as i32,
                y: copy.area.origin[1] as i32,
                z: 0,
            })
            .image_extent(vk::Extent3D {
                width: copy.area.extent[0],
                height: copy.area.extent[1],
                depth: 1,
            });
        unsafe {
            if upload {
                self.device.raw.cmd_copy_buffer_to_image(
                    self.command,
                    buffer.raw,
                    texture.raw,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[region],
                );
            } else {
                self.device.raw.cmd_copy_image_to_buffer(
                    self.command,
                    texture.raw,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    buffer.raw,
                    &[region],
                );
            }
        }
        Ok(())
    }

    pub fn copy_buffer_to_texture(
        &mut self,
        src: BufferId,
        dst: TextureId,
        copy: BufferTextureCopy,
    ) -> Result<()> {
        self.copy_texture(src, dst, copy, true)
    }

    pub fn copy_texture_to_buffer(
        &mut self,
        src: TextureId,
        dst: BufferId,
        copy: BufferTextureCopy,
    ) -> Result<()> {
        self.copy_texture(dst, src, copy, false)
    }
}

impl Drop for VulkanEncoder<'_> {
    fn drop(&mut self) {
        for id in self.staging.drain(..) {
            self.device.free_private_buffer(id);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BufferUpload {
    pub source_offset: u64,
    pub destination: BufferSlice,
    pub after: ResourceState,
}

#[derive(Clone, Copy, Debug)]
pub struct TextureUpload {
    pub destination: TextureId,
    pub copy: BufferTextureCopy,
    pub after: ResourceState,
    pub layout: TextureLayout,
}

pub struct StagingUploader<'a> {
    pub data: &'a [u8],
    pub buffers: &'a [BufferUpload],
    pub textures: &'a [TextureUpload],
}

impl StagingUploader<'_> {
    /// 目标纹理从 Undefined 开始。调用方负责重复上传时的前一轮缓冲区访问同步。
    pub fn record(&self, encoder: &mut VulkanEncoder<'_>) -> Result<()> {
        if self.buffers.is_empty() && self.textures.is_empty() {
            return Ok(());
        }
        for upload in self.buffers {
            if encoder
                .device
                .resources()
                .buffers
                .get(upload.destination.buffer)?
                .desc
                .location
                != MemoryLocation::GpuOnly
            {
                return Err(Error::Invalid(
                    "staging upload requires a GpuOnly destination".into(),
                ));
            }
        }
        for upload in self.textures {
            if encoder
                .device
                .resources()
                .textures
                .get(upload.destination)?
                .desc
                .location
                != MemoryLocation::GpuOnly
            {
                return Err(Error::Invalid(
                    "staging upload requires a GpuOnly destination".into(),
                ));
            }
        }
        let size = self.data.len() as u64;
        let staging = encoder.device.create_buffer(&BufferDesc {
            size,
            usage: BufferUsage::COPY_SRC,
            location: MemoryLocation::CpuToGpu,
        })?;
        encoder.staging.push(staging);
        unsafe {
            encoder.device.write_buffer(
                BufferSlice {
                    buffer: staging,
                    offset: 0,
                    size,
                },
                self.data,
            )?
        };
        let transfer = ResourceState::new(PipelineStage::COPY, Access::COPY_WRITE);
        let mut transitions = self
            .textures
            .iter()
            .map(|upload| TextureBarrier {
                texture: upload.destination,
                range: TextureRange {
                    aspects: upload.copy.aspect,
                    mips: upload.copy.mip..upload.copy.mip.saturating_add(1),
                    layers: upload.copy.layer..upload.copy.layer.saturating_add(1),
                },
                before: ResourceState::default(),
                after: transfer,
                old_layout: TextureLayout::Undefined,
                new_layout: TextureLayout::CopyDestination,
                queue_transfer: None,
            })
            .collect::<Vec<_>>();
        if !transitions.is_empty() {
            encoder.barriers(&BarrierBatch {
                textures: &transitions,
                ..Default::default()
            })?;
        }
        for upload in self.buffers {
            encoder.copy_buffer(
                BufferSlice {
                    buffer: staging,
                    offset: upload.source_offset,
                    size: upload.destination.size,
                },
                upload.destination,
            )?;
        }
        for upload in self.textures {
            encoder.copy_buffer_to_texture(staging, upload.destination, upload.copy)?;
        }

        let buffers = self
            .buffers
            .iter()
            .map(|upload| BufferBarrier {
                buffer: upload.destination,
                before: transfer,
                after: upload.after,
                queue_transfer: None,
            })
            .collect::<Vec<_>>();
        for (barrier, upload) in transitions.iter_mut().zip(self.textures) {
            barrier.before = transfer;
            barrier.after = upload.after;
            barrier.old_layout = TextureLayout::CopyDestination;
            barrier.new_layout = upload.layout;
        }
        encoder.barriers(&BarrierBatch {
            buffers: &buffers,
            textures: &transitions,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceOptions, ValidationStatus};
    use std::{sync::mpsc, thread, time::Duration};

    #[test]
    #[ignore = "requires Vulkan 1.3 with synchronization validation"]
    fn pending_batches_grow_the_slot_once_and_reuse_its_command_pools() {
        let mut device = VulkanDevice::new(DeviceOptions {
            validation: true,
            frame_slots: 1,
            ..Default::default()
        })
        .unwrap();
        let log = device.diagnostics();
        assert_eq!(device.validation_status(), ValidationStatus::Enabled);
        let queue = QueueType::Graphics;
        let gate = device.create_timeline(0).unwrap();
        let semaphore = device.retirement.timelines.get(gate).unwrap().raw;
        let mut warm_pools = Vec::new();

        for value in 1..=4 {
            device.wait_frame_slot(0).unwrap();
            let commands = unsafe { device.begin_commands(queue, 0) }.unwrap();
            let queue_index = commands.queue_index;
            commands
                .submit(&SubmitInfo {
                    wait_timelines: &[(gate, value, PipelineStage::ALL_COMMANDS)],
                    ..Default::default()
                })
                .unwrap();

            // 超时后仍解除门控，让回归测试能报错退出而不是挂死。
            let (recorded, release) = mpsc::channel();
            let raw = device.raw.clone();
            let watchdog = thread::spawn(move || {
                let recorded_while_pending = release.recv_timeout(Duration::from_secs(5)).is_ok();
                unsafe {
                    raw.signal_semaphore(
                        &vk::SemaphoreSignalInfo::default()
                            .semaphore(semaphore)
                            .value(value),
                    )
                }
                .unwrap();
                recorded_while_pending
            });
            let second = unsafe { device.begin_commands(queue, 0) }
                .and_then(|commands| commands.submit(&SubmitInfo::default()));
            let _ = recorded.send(());
            assert!(
                watchdog.join().unwrap(),
                "the second batch waited for the first"
            );
            second.unwrap();

            let pools = device.commands.as_ref().unwrap().queues[queue_index].slots[0]
                .iter()
                .map(|slot| slot.pool)
                .collect::<Vec<_>>();
            assert_eq!(pools.len(), 2);
            if value == 1 {
                warm_pools = pools;
            } else {
                assert_eq!(pools, warm_pools);
            }
        }
        device.wait_frame_slot(0).unwrap();
        device.destroy_timeline(gate).unwrap();
        drop(device);
        assert_eq!(log.error_count(), 0, "{:?}", log.messages());
    }
}
