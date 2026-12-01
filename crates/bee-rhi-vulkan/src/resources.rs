use crate::{arena::Arena, device::VulkanDevice, vk_error, vk_types::*};
use ash::vk;
use bee_rhi::*;
use gpu_allocator::vulkan::{
    Allocation, AllocationCreateDesc, AllocationScheme, Allocator, AllocatorCreateDesc,
};
use std::ptr::NonNull;
use std::rc::Rc;

pub(crate) struct Heap {
    device: ash::Device,
    raw: vk::DeviceMemory,
    index: u32,
    desc: HeapDesc,
    mapped: Option<NonNull<u8>>,
}

impl Drop for Heap {
    fn drop(&mut self) {
        unsafe {
            if self.mapped.is_some() {
                self.device.unmap_memory(self.raw);
            }
            self.device.free_memory(self.raw, None);
        }
    }
}

pub(crate) enum Memory {
    Managed(Allocation),
    Placed(Rc<Heap>, u64),
}

impl Memory {
    fn binding(&self) -> (vk::DeviceMemory, u64) {
        match self {
            Self::Managed(allocation) => (unsafe { allocation.memory() }, allocation.offset()),
            Self::Placed(heap, offset) => (heap.raw, *offset),
        }
    }

    fn map(&self) -> Option<NonNull<u8>> {
        match self {
            Self::Managed(allocation) => allocation.mapped_ptr().map(NonNull::cast),
            Self::Placed(heap, offset) => {
                heap.mapped.map(|ptr| unsafe { ptr.add(*offset as usize) })
            }
        }
    }
}

pub(crate) struct Buffer {
    pub raw: vk::Buffer,
    pub desc: BufferDesc,
    pub memory: Memory,
    pub index: BindlessIndex,
}

pub(crate) struct Texture {
    pub raw: vk::Image,
    pub view: vk::ImageView,
    pub sampled_view: Option<vk::ImageView>,
    pub desc: TextureDesc,
    pub memory: Option<Memory>,
    pub indices: [BindlessIndex; 2],
}

pub(crate) struct Resources {
    pub allocator: Allocator,
    pub buffers: Arena<BufferId, Buffer>,
    pub textures: Arena<TextureId, Texture>,
    pub heaps: Arena<HeapId, Rc<Heap>>,
}

impl Resources {
    pub fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        physical: vk::PhysicalDevice,
    ) -> Result<Self> {
        let allocator = Allocator::new(&AllocatorCreateDesc {
            instance: instance.clone(),
            device: device.clone(),
            physical_device: physical,
            debug_settings: Default::default(),
            buffer_device_address: true,
            allocation_sizes: Default::default(),
        })
        .map_err(|error| Error::Backend(format!("initialize gpu-allocator: {error}")))?;
        Ok(Self {
            allocator,
            buffers: Arena::default(),
            textures: Arena::default(),
            heaps: Arena::default(),
        })
    }

    pub fn free(&mut self, memory: Memory) {
        if let Memory::Managed(allocation) = memory {
            self.allocator
                .free(allocation)
                .expect("free tracked suballocation");
        }
    }

    pub fn free_buffer(&mut self, device: &ash::Device, buffer: Buffer) {
        unsafe { device.destroy_buffer(buffer.raw, None) };
        self.free(buffer.memory);
    }

    pub fn free_texture(&mut self, device: &ash::Device, texture: Texture) {
        unsafe {
            if let Some(view) = texture.sampled_view {
                device.destroy_image_view(view, None);
            }
            device.destroy_image_view(texture.view, None);
        }
        if let Some(memory) = texture.memory {
            unsafe { device.destroy_image(texture.raw, None) };
            self.free(memory);
        }
    }

    pub fn clear(&mut self, device: &ash::Device) {
        let buffers = self.buffers.drain().collect::<Vec<_>>();
        for buffer in buffers {
            self.free_buffer(device, buffer);
        }
        let textures = self.textures.drain().collect::<Vec<_>>();
        for texture in textures {
            self.free_texture(device, texture);
        }
        self.heaps.drain().for_each(drop);
    }
}

pub(crate) fn align_up(value: u64, alignment: u64) -> Option<u64> {
    value
        .checked_add(alignment - 1)
        .map(|value| value & !(alignment - 1))
}

fn requirements(
    raw: vk::MemoryRequirements,
    dedicated: bool,
    granularity: u64,
) -> Result<MemoryRequirements> {
    Ok(MemoryRequirements {
        size: align_up(raw.size, granularity)
            .ok_or_else(|| Error::Invalid("resource size overflow".into()))?,
        alignment: raw.alignment.max(granularity),
        memory_types: raw.memory_type_bits,
        requires_dedicated: dedicated,
    })
}

pub(crate) fn check_range(offset: u64, size: u64, capacity: u64) -> Result<()> {
    if size == 0 || offset.checked_add(size).is_none_or(|end| end > capacity) {
        return Err(Error::Invalid(
            "resource range is empty or out of bounds".into(),
        ));
    }
    Ok(())
}

fn placed(
    heap: &Rc<Heap>,
    offset: u64,
    req: MemoryRequirements,
    location: MemoryLocation,
) -> Result<Memory> {
    if req.requires_dedicated
        || req.memory_types & (1 << heap.index) == 0
        || location != heap.desc.location
    {
        return Err(Error::Invalid(
            "placed resource is incompatible with the heap memory type".into(),
        ));
    }
    if !offset.is_multiple_of(req.alignment) {
        return Err(Error::Invalid(format!(
            "placed resource offset {offset} requires alignment {}",
            req.alignment
        )));
    }
    check_range(offset, req.size, heap.desc.size)?;
    Ok(Memory::Placed(heap.clone(), offset))
}

fn allocation(
    resources: &mut Resources,
    name: &str,
    raw: vk::MemoryRequirements,
    location: MemoryLocation,
    linear: bool,
    allocation_scheme: AllocationScheme,
) -> Result<Memory> {
    let location = match location {
        MemoryLocation::GpuOnly => gpu_allocator::MemoryLocation::GpuOnly,
        MemoryLocation::CpuToGpu => gpu_allocator::MemoryLocation::CpuToGpu,
        MemoryLocation::GpuToCpu => gpu_allocator::MemoryLocation::GpuToCpu,
    };
    resources
        .allocator
        .allocate(&AllocationCreateDesc {
            name,
            requirements: raw,
            location,
            linear,
            allocation_scheme,
        })
        .map(Memory::Managed)
        .map_err(|error| Error::Backend(format!("allocate {name}: {error}")))
}

impl VulkanDevice {
    fn buffer_info(
        &self,
        desc: &BufferDesc,
        extra: vk::BufferUsageFlags,
    ) -> Result<vk::BufferCreateInfo<'static>> {
        if desc.size == 0 || desc.usage.is_empty() || !BufferUsage::all().contains(desc.usage) {
            return Err(Error::Invalid(
                "buffer needs a nonzero size and valid usage".into(),
            ));
        }
        if desc.usage.contains(BufferUsage::STORAGE)
            && desc.size > u64::from(self.properties.limits.max_storage_buffer_range)
        {
            return Err(Error::Invalid(
                "bindless buffer exceeds maxStorageBufferRange".into(),
            ));
        }
        if desc
            .usage
            .intersects(BufferUsage::ACCELERATION_INPUT | BufferUsage::ACCELERATION_SCRATCH)
            && self.capabilities.ray_tracing != RayTracingSupport::Available
        {
            return Err(Error::Unsupported(
                "buffer requires hardware ray tracing".into(),
            ));
        }
        Ok(vk::BufferCreateInfo::default()
            .size(desc.size)
            .usage(buffer_usage(desc.usage) | extra)
            .sharing_mode(vk::SharingMode::EXCLUSIVE))
    }

    fn image_info(&self, desc: &TextureDesc, alias: bool) -> Result<vk::ImageCreateInfo<'static>> {
        if desc.extent.contains(&0)
            || desc.layers == 0
            || desc.mips == 0
            || desc.usage.is_empty()
            || !TextureUsage::all().contains(desc.usage)
        {
            return Err(Error::Invalid(
                "texture needs a nonzero extent, layers, mips and valid usage".into(),
            ));
        }
        let format = format(desc.format);
        let flags = if alias {
            vk::ImageCreateFlags::ALIAS
        } else {
            vk::ImageCreateFlags::empty()
        };
        let mut usage = texture_usage(desc.usage);
        if !desc.usage.intersects(
            TextureUsage::SAMPLED
                | TextureUsage::STORAGE
                | TextureUsage::COLOR_ATTACHMENT
                | TextureUsage::DEPTH_STENCIL_ATTACHMENT,
        ) {
            // 仅复制的纹理仍需支持创建默认视图。
            usage |= vk::ImageUsageFlags::SAMPLED;
        }
        let limits = unsafe {
            self.instance
                .raw
                .get_physical_device_image_format_properties(
                    self.physical,
                    format,
                    vk::ImageType::TYPE_2D,
                    vk::ImageTiling::OPTIMAL,
                    usage,
                    flags,
                )
        }
        .map_err(|error| vk_error("query image format support", error))?;
        let [width, height] = desc.extent;
        if width > limits.max_extent.width
            || height > limits.max_extent.height
            || desc.mips > limits.max_mip_levels.min(width.max(height).ilog2() + 1)
            || desc.layers > limits.max_array_layers
        {
            return Err(Error::Invalid(
                "texture extent, mip count or layer count exceeds format limits".into(),
            ));
        }
        Ok(vk::ImageCreateInfo::default()
            .flags(flags)
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(desc.mips)
            .array_layers(desc.layers)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED))
    }

    fn buffer_requirements(
        &self,
        info: &vk::BufferCreateInfo<'_>,
    ) -> (vk::MemoryRequirements, bool) {
        let mut dedicated = vk::MemoryDedicatedRequirements::default();
        let mut output = vk::MemoryRequirements2::default().push_next(&mut dedicated);
        unsafe {
            self.raw.get_device_buffer_memory_requirements(
                &vk::DeviceBufferMemoryRequirements::default().create_info(info),
                &mut output,
            )
        };
        let mut requirements = output.memory_requirements;
        if info
            .usage
            .contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS)
        {
            if let Some(ray) = &self.ray {
                requirements.alignment = requirements.alignment.max(ray.scratch_alignment());
            }
        }
        (
            requirements,
            dedicated.requires_dedicated_allocation == vk::TRUE,
        )
    }

    fn image_requirements(&self, info: &vk::ImageCreateInfo<'_>) -> (vk::MemoryRequirements, bool) {
        let mut dedicated = vk::MemoryDedicatedRequirements::default();
        let mut output = vk::MemoryRequirements2::default().push_next(&mut dedicated);
        unsafe {
            self.raw.get_device_image_memory_requirements(
                &vk::DeviceImageMemoryRequirements::default().create_info(info),
                &mut output,
            )
        };
        (
            output.memory_requirements,
            dedicated.requires_dedicated_allocation == vk::TRUE,
        )
    }

    pub fn buffer_memory_requirements(&self, desc: &BufferDesc) -> Result<MemoryRequirements> {
        let (raw, dedicated) =
            self.buffer_requirements(&self.buffer_info(desc, vk::BufferUsageFlags::empty())?);
        requirements(
            raw,
            dedicated,
            self.properties.limits.buffer_image_granularity,
        )
    }

    pub fn texture_memory_requirements(&self, desc: &TextureDesc) -> Result<MemoryRequirements> {
        let (raw, dedicated) = self.image_requirements(&self.image_info(desc, true)?);
        requirements(
            raw,
            dedicated,
            self.properties.limits.buffer_image_granularity,
        )
    }

    pub fn create_heap(&mut self, desc: &HeapDesc) -> Result<HeapId> {
        if desc.size == 0
            || (desc.location != MemoryLocation::GpuOnly && desc.size > isize::MAX as u64)
        {
            return Err(Error::Invalid("invalid heap size".into()));
        }
        let host = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let required = if desc.location == MemoryLocation::GpuOnly {
            vk::MemoryPropertyFlags::DEVICE_LOCAL
        } else {
            host
        };
        let index = (0..self.memory.memory_type_count)
            .filter(|&index| {
                desc.memory_types & (1 << index) != 0
                    && self.memory.memory_types[index as usize]
                        .property_flags
                        .contains(required)
            })
            .max_by_key(|&index| {
                let flags = self.memory.memory_types[index as usize].property_flags;
                match desc.location {
                    MemoryLocation::GpuToCpu => {
                        flags.contains(vk::MemoryPropertyFlags::HOST_CACHED)
                    }
                    _ => flags.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL),
                }
            })
            .ok_or_else(|| Error::Unsupported("no compatible memory type for heap".into()))?;
        let mut flags =
            vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(desc.size)
            .memory_type_index(index)
            .push_next(&mut flags);
        let raw = unsafe { self.raw.allocate_memory(&info, None) }
            .map_err(|error| vk_error("vkAllocateMemory (heap)", error))?;
        let mut heap = Heap {
            device: self.raw.clone(),
            raw,
            index,
            desc: *desc,
            mapped: None,
        };
        if desc.location != MemoryLocation::GpuOnly {
            let ptr = unsafe {
                self.raw
                    .map_memory(raw, 0, desc.size, vk::MemoryMapFlags::empty())
            }
            .map_err(|error| vk_error("vkMapMemory (heap)", error))?;
            heap.mapped = NonNull::new(ptr.cast());
        }
        Ok(self.resources_mut().heaps.insert(Rc::new(heap)))
    }

    pub fn destroy_heap(&mut self, heap: HeapId) -> Result<()> {
        self.resources_mut().heaps.remove(heap)?;
        Ok(())
    }

    pub fn create_buffer(&mut self, desc: &BufferDesc) -> Result<BufferId> {
        self.add_buffer(desc, None)
    }

    pub fn create_placed_buffer(
        &mut self,
        heap: HeapId,
        offset: u64,
        desc: &BufferDesc,
    ) -> Result<BufferId> {
        let req = self.buffer_memory_requirements(desc)?;
        let memory = placed(
            self.resources().heaps.get(heap)?,
            offset,
            req,
            desc.location,
        )?;
        self.add_buffer(desc, Some(memory))
    }

    fn add_buffer(&mut self, desc: &BufferDesc, memory: Option<Memory>) -> Result<BufferId> {
        self.add_buffer_with_usage(desc, memory, vk::BufferUsageFlags::empty())
    }

    pub(crate) fn add_buffer_with_usage(
        &mut self,
        desc: &BufferDesc,
        memory: Option<Memory>,
        additional: vk::BufferUsageFlags,
    ) -> Result<BufferId> {
        let mut info = self.buffer_info(desc, additional)?;
        let families = [
            self.capabilities.queues.graphics.group,
            self.capabilities.queues.compute.group,
        ];
        if additional.contains(vk::BufferUsageFlags::SHADER_BINDING_TABLE_KHR)
            && families[0] != families[1]
        {
            info = info
                .sharing_mode(vk::SharingMode::CONCURRENT)
                .queue_family_indices(&families);
        }
        let (req, dedicated) = self.buffer_requirements(&info);
        let raw = unsafe { self.raw.create_buffer(&info, None) }
            .map_err(|error| vk_error("vkCreateBuffer", error))?;
        let result = match memory {
            Some(memory) => Ok(memory),
            None => allocation(
                self.resources_mut(),
                "buffer",
                req,
                desc.location,
                true,
                if dedicated {
                    AllocationScheme::DedicatedBuffer(raw)
                } else {
                    AllocationScheme::GpuAllocatorManaged
                },
            ),
        };
        let memory = match result {
            Ok(memory) => memory,
            Err(error) => {
                unsafe { self.raw.destroy_buffer(raw, None) };
                return Err(error);
            }
        };
        let (block, offset) = memory.binding();
        if let Err(error) = unsafe { self.raw.bind_buffer_memory(raw, block, offset) } {
            unsafe { self.raw.destroy_buffer(raw, None) };
            self.resources_mut().free(memory);
            return Err(vk_error("vkBindBufferMemory", error));
        }
        let index = if desc.usage.contains(BufferUsage::STORAGE) {
            match self.bindless_mut().buffer(raw, desc.size) {
                Ok(index) => index,
                Err(error) => {
                    unsafe { self.raw.destroy_buffer(raw, None) };
                    self.resources_mut().free(memory);
                    return Err(error);
                }
            }
        } else {
            BindlessIndex::INVALID
        };
        Ok(self.resources_mut().buffers.insert(Buffer {
            raw,
            desc: *desc,
            memory,
            index,
        }))
    }

    pub fn create_texture(&mut self, desc: &TextureDesc) -> Result<TextureId> {
        self.add_texture(desc, None)
    }

    pub fn create_placed_texture(
        &mut self,
        heap: HeapId,
        offset: u64,
        desc: &TextureDesc,
    ) -> Result<TextureId> {
        let req = self.texture_memory_requirements(desc)?;
        let memory = placed(
            self.resources().heaps.get(heap)?,
            offset,
            req,
            desc.location,
        )?;
        self.add_texture(desc, Some(memory))
    }

    fn add_texture(&mut self, desc: &TextureDesc, memory: Option<Memory>) -> Result<TextureId> {
        let info = self.image_info(desc, memory.is_some())?;
        let (req, dedicated) = self.image_requirements(&info);
        let raw = unsafe { self.raw.create_image(&info, None) }
            .map_err(|error| vk_error("vkCreateImage", error))?;
        let result = match memory {
            Some(memory) => Ok(memory),
            None => allocation(
                self.resources_mut(),
                "texture",
                req,
                desc.location,
                false,
                if dedicated {
                    AllocationScheme::DedicatedImage(raw)
                } else {
                    AllocationScheme::GpuAllocatorManaged
                },
            ),
        };
        let memory = match result {
            Ok(memory) => memory,
            Err(error) => {
                unsafe { self.raw.destroy_image(raw, None) };
                return Err(error);
            }
        };
        let (block, offset) = memory.binding();
        let mut texture = Texture {
            raw,
            view: vk::ImageView::null(),
            sampled_view: None,
            desc: *desc,
            memory: Some(memory),
            indices: [BindlessIndex::INVALID; 2],
        };
        let result = (|| {
            unsafe { self.raw.bind_image_memory(raw, block, offset) }
                .map_err(|error| vk_error("vkBindImageMemory", error))?;
            texture.view = self.image_view(raw, desc, format_aspects(desc.format))?;
            // 深度模板附件需要两个 Aspect，采样描述符只能选择其中一个。
            if desc.format == Format::D24UnormS8Uint && desc.usage.contains(TextureUsage::SAMPLED) {
                texture.sampled_view = Some(self.image_view(raw, desc, TextureAspect::DEPTH)?);
            }
            texture.indices = self.bindless_mut().texture(
                texture.view,
                texture.sampled_view.unwrap_or(texture.view),
                desc.usage,
            )?;
            Ok(())
        })();
        if let Err(error) = result {
            let device = self.raw.clone();
            self.resources_mut().free_texture(&device, texture);
            return Err(error);
        }
        Ok(self.resources_mut().textures.insert(texture))
    }

    pub(crate) fn image_view(
        &self,
        image: vk::Image,
        desc: &TextureDesc,
        aspects: TextureAspect,
    ) -> Result<vk::ImageView> {
        let info = vk::ImageViewCreateInfo::default()
            .image(image)
            .format(format(desc.format))
            .view_type(if desc.layers == 1 {
                vk::ImageViewType::TYPE_2D
            } else {
                vk::ImageViewType::TYPE_2D_ARRAY
            })
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(aspect(aspects))
                    .level_count(desc.mips)
                    .layer_count(desc.layers),
            );
        let view = unsafe { self.raw.create_image_view(&info, None) }
            .map_err(|error| vk_error("vkCreateImageView", error))?;
        let mut counts = self.counts.get();
        counts.image_views += 1;
        self.counts.set(counts);
        Ok(view)
    }

    fn mapped(&self, slice: BufferSlice, len: usize) -> Result<NonNull<u8>> {
        let buffer = self.resources().buffers.get(slice.buffer)?;
        if buffer.desc.location == MemoryLocation::GpuOnly {
            return Err(Error::Invalid("GpuOnly buffers cannot be mapped".into()));
        }
        if len as u64 != slice.size {
            return Err(Error::Invalid(
                "mapped range length differs from host slice".into(),
            ));
        }
        check_range(slice.offset, slice.size, buffer.desc.size)?;
        let ptr = buffer
            .memory
            .map()
            .ok_or_else(|| Error::Backend("host buffer has no persistent mapping".into()))?;
        Ok(unsafe { ptr.add(slice.offset as usize) })
    }

    /// # Safety
    /// 调用方须保证 GPU 不再访问该范围。
    pub unsafe fn write_buffer(&mut self, slice: BufferSlice, data: &[u8]) -> Result<()> {
        let ptr = self.mapped(slice, data.len())?;
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.as_ptr(), data.len()) };
        Ok(())
    }

    /// # Safety
    /// 调用方须保证此前的 GPU 写入已完成且对主机可见。
    pub unsafe fn read_buffer(&self, slice: BufferSlice, data: &mut [u8]) -> Result<()> {
        let ptr = self.mapped(slice, data.len())?;
        unsafe { std::ptr::copy_nonoverlapping(ptr.as_ptr(), data.as_mut_ptr(), data.len()) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BufferUpload, DeviceOptions, StagingUploader, TextureUpload, ValidationStatus};
    use std::collections::HashSet;

    #[test]
    #[ignore = "requires Vulkan 1.3 with synchronization validation"]
    fn suballocates_uploads_and_reuses_a_placed_heap() {
        let mut device = VulkanDevice::new(DeviceOptions {
            validation: true,
            ..Default::default()
        })
        .unwrap();
        let log = device.diagnostics();
        assert_eq!(device.validation_status(), ValidationStatus::Enabled);
        let buffer_desc = BufferDesc {
            size: 16,
            usage: BufferUsage::COPY_DST | BufferUsage::COPY_SRC,
            location: MemoryLocation::GpuOnly,
        };
        let texture_desc = TextureDesc {
            extent: [2, 2],
            mips: 1,
            layers: 1,
            format: Format::Rgba8Unorm,
            usage: TextureUsage::COPY_SRC | TextureUsage::COPY_DST | TextureUsage::SAMPLED,
            location: MemoryLocation::GpuOnly,
        };
        let mut blocks = HashSet::new();
        for _ in 0..64 {
            let buffer = device.create_buffer(&buffer_desc).unwrap();
            let texture = device.create_texture(&texture_desc).unwrap();
            blocks.insert(
                device
                    .resources()
                    .buffers
                    .get(buffer)
                    .unwrap()
                    .memory
                    .binding()
                    .0,
            );
            blocks.insert(
                device
                    .resources()
                    .textures
                    .get(texture)
                    .unwrap()
                    .memory
                    .as_ref()
                    .unwrap()
                    .binding()
                    .0,
            );
        }
        assert!(
            blocks.len() < 16,
            "expected suballocations, found {} blocks",
            blocks.len()
        );

        let buffer_req = device.buffer_memory_requirements(&buffer_desc).unwrap();
        let texture_req = device.texture_memory_requirements(&texture_desc).unwrap();
        let heap = device
            .create_heap(&HeapDesc {
                size: buffer_req.size.max(texture_req.size),
                memory_types: buffer_req.memory_types & texture_req.memory_types,
                location: MemoryLocation::GpuOnly,
            })
            .unwrap();
        let buffer = device.create_placed_buffer(heap, 0, &buffer_desc).unwrap();
        let texture = device
            .create_placed_texture(heap, 0, &texture_desc)
            .unwrap();
        assert!(device.create_placed_buffer(heap, 1, &buffer_desc).is_err());
        assert!(device
            .create_placed_texture(heap, u64::MAX, &texture_desc)
            .is_err());
        assert_eq!(
            device
                .resources()
                .buffers
                .get(buffer)
                .unwrap()
                .memory
                .binding(),
            device
                .resources()
                .textures
                .get(texture)
                .unwrap()
                .memory
                .as_ref()
                .unwrap()
                .binding(),
        );
        device.destroy_heap(heap).unwrap();

        let readback = device
            .create_buffer(&BufferDesc {
                size: 32,
                usage: BufferUsage::COPY_DST,
                location: MemoryLocation::GpuToCpu,
            })
            .unwrap();
        let slice = |buffer, offset| BufferSlice {
            buffer,
            offset,
            size: 16,
        };
        assert!(unsafe { device.write_buffer(slice(buffer, 0), &[0; 16]) }.is_err());
        let read = ResourceState::new(PipelineStage::COPY, Access::COPY_READ);
        let write = ResourceState::new(PipelineStage::COPY, Access::COPY_WRITE);
        let mut commands = unsafe { device.begin_commands(QueueType::Graphics, 0) }.unwrap();
        StagingUploader {
            data: &[42; 16],
            buffers: &[BufferUpload {
                source_offset: 0,
                destination: slice(buffer, 0),
                after: read,
            }],
            textures: &[],
        }
        .record(&mut commands)
        .unwrap();
        commands
            .copy_buffer(slice(buffer, 0), slice(readback, 0))
            .unwrap();
        commands
            .barriers(&BarrierBatch {
                memory: &[MemoryBarrier {
                    before: ResourceState::new(
                        PipelineStage::COPY,
                        Access::COPY_READ | Access::COPY_WRITE,
                    ),
                    after: ResourceState::new(PipelineStage::COPY, Access::MEMORY_WRITE),
                }],
                ..Default::default()
            })
            .unwrap();
        let copy = BufferTextureCopy {
            buffer_offset: 0,
            aspect: TextureAspect::COLOR,
            mip: 0,
            layer: 0,
            area: Rect {
                origin: [0, 0],
                extent: [2, 2],
            },
        };
        StagingUploader {
            data: &[17; 16],
            buffers: &[],
            textures: &[TextureUpload {
                destination: texture,
                copy,
                after: read,
                layout: TextureLayout::CopySource,
            }],
        }
        .record(&mut commands)
        .unwrap();
        commands
            .copy_texture_to_buffer(
                texture,
                readback,
                BufferTextureCopy {
                    buffer_offset: 16,
                    ..copy
                },
            )
            .unwrap();
        commands
            .barriers(&BarrierBatch {
                buffers: &[BufferBarrier {
                    buffer: BufferSlice {
                        size: 32,
                        ..slice(readback, 0)
                    },
                    before: write,
                    after: ResourceState::new(PipelineStage::HOST, Access::HOST_READ),
                    queue_transfer: None,
                }],
                ..Default::default()
            })
            .unwrap();
        commands.submit(&SubmitInfo::default()).unwrap();
        device.wait_idle().unwrap();
        let mut result = [0; 32];
        unsafe {
            device.read_buffer(
                BufferSlice {
                    size: 32,
                    ..slice(readback, 0)
                },
                &mut result,
            )
        }
        .unwrap();
        assert_eq!(&result[..16], &[42; 16]);
        assert_eq!(&result[16..], &[17; 16]);
        drop(device);
        assert_eq!(log.error_count(), 0, "{:?}", log.messages());
    }
}
