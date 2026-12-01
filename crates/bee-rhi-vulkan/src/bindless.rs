use crate::{arena::Arena, vk_error, VulkanDevice};
use ash::vk;
use bee_rhi::*;
use std::collections::HashMap;

const KINDS: [BindlessKind; 5] = [
    BindlessKind::Buffer,
    BindlessKind::SampledTexture,
    BindlessKind::StorageTexture,
    BindlessKind::Sampler,
    BindlessKind::AccelerationStructure,
];

fn descriptor_type(kind: BindlessKind) -> vk::DescriptorType {
    match kind {
        BindlessKind::Buffer => vk::DescriptorType::STORAGE_BUFFER,
        BindlessKind::SampledTexture => vk::DescriptorType::SAMPLED_IMAGE,
        BindlessKind::StorageTexture => vk::DescriptorType::STORAGE_IMAGE,
        BindlessKind::Sampler => vk::DescriptorType::SAMPLER,
        BindlessKind::AccelerationStructure => vk::DescriptorType::ACCELERATION_STRUCTURE_KHR,
    }
}

#[derive(Default)]
struct Slots {
    next: u32,
    free: Vec<u32>,
}

pub(crate) struct Sampler {
    pub raw: vk::Sampler,
    pub index: BindlessIndex,
    desc: SamplerDesc,
    refs: usize,
}

pub(crate) struct Bindless {
    device: ash::Device,
    limits: BindlessLimits,
    update_unused: bool,
    slots: [Slots; 5],
    descriptor_layout: vk::DescriptorSetLayout,
    pool: vk::DescriptorPool,
    pub set: vk::DescriptorSet,
    pub layout: vk::PipelineLayout,
    pub cache: vk::PipelineCache,
    pub samplers: Arena<SamplerId, Sampler>,
    sampler_cache: HashMap<SamplerDesc, SamplerId>,
}

impl Bindless {
    pub fn new(device: &ash::Device, limits: BindlessLimits, update_unused: bool) -> Result<Self> {
        let mut result = Self {
            device: device.clone(),
            limits,
            update_unused,
            slots: Default::default(),
            descriptor_layout: vk::DescriptorSetLayout::null(),
            pool: vk::DescriptorPool::null(),
            set: vk::DescriptorSet::null(),
            layout: vk::PipelineLayout::null(),
            cache: vk::PipelineCache::null(),
            samplers: Arena::default(),
            sampler_cache: HashMap::new(),
        };
        let bindings = KINDS
            .into_iter()
            .filter(|kind| limits.get(*kind) != 0)
            .map(|kind| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(kind as u32)
                    .descriptor_type(descriptor_type(kind))
                    .descriptor_count(limits.get(kind))
                    .stage_flags(vk::ShaderStageFlags::ALL)
            })
            .collect::<Vec<_>>();
        let mut flags = vk::DescriptorBindingFlags::UPDATE_AFTER_BIND
            | vk::DescriptorBindingFlags::PARTIALLY_BOUND;
        if update_unused {
            flags |= vk::DescriptorBindingFlags::UPDATE_UNUSED_WHILE_PENDING;
        }
        let flags = vec![flags; bindings.len()];
        let mut binding_flags =
            vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&flags);
        let info = vk::DescriptorSetLayoutCreateInfo::default()
            .bindings(&bindings)
            .flags(vk::DescriptorSetLayoutCreateFlags::UPDATE_AFTER_BIND_POOL)
            .push_next(&mut binding_flags);
        result.descriptor_layout = unsafe { device.create_descriptor_set_layout(&info, None) }
            .map_err(|error| vk_error("vkCreateDescriptorSetLayout", error))?;

        let pool_sizes = bindings
            .iter()
            .map(|binding| {
                vk::DescriptorPoolSize::default()
                    .ty(binding.descriptor_type)
                    .descriptor_count(binding.descriptor_count)
            })
            .collect::<Vec<_>>();
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .pool_sizes(&pool_sizes)
            .max_sets(1)
            .flags(vk::DescriptorPoolCreateFlags::UPDATE_AFTER_BIND);
        result.pool = unsafe { device.create_descriptor_pool(&pool_info, None) }
            .map_err(|error| vk_error("vkCreateDescriptorPool", error))?;
        let layouts = [result.descriptor_layout];
        let allocation = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(result.pool)
            .set_layouts(&layouts);
        result.set = unsafe { device.allocate_descriptor_sets(&allocation) }
            .map_err(|error| vk_error("vkAllocateDescriptorSets", error))?[0];

        let push = [vk::PushConstantRange::default()
            .size(PUSH_CONSTANT_BYTES)
            .stage_flags(vk::ShaderStageFlags::ALL)];
        let pipeline_layout = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&layouts)
            .push_constant_ranges(&push);
        result.layout = unsafe { device.create_pipeline_layout(&pipeline_layout, None) }
            .map_err(|error| vk_error("vkCreatePipelineLayout", error))?;
        result.replace_cache(&[])?;
        Ok(result)
    }

    fn replace_cache(&mut self, bytes: &[u8]) -> Result<()> {
        let info = vk::PipelineCacheCreateInfo::default().initial_data(bytes);
        let new = unsafe { self.device.create_pipeline_cache(&info, None) }
            .map_err(|error| vk_error("vkCreatePipelineCache", error))?;
        unsafe { self.device.destroy_pipeline_cache(self.cache, None) };
        self.cache = new;
        Ok(())
    }

    pub fn reserve(&mut self, kind: BindlessKind) -> Result<BindlessIndex> {
        let slots = &mut self.slots[kind as usize];
        if let Some(index) = slots.free.pop() {
            return Ok(BindlessIndex(index));
        }
        if slots.next == self.limits.get(kind) {
            return Err(Error::Unsupported(format!(
                "no free {kind:?} bindless slots"
            )));
        }
        let index = slots.next;
        slots.next += 1;
        Ok(BindlessIndex(index))
    }

    pub fn release(&mut self, kind: BindlessKind, index: BindlessIndex) {
        if index != BindlessIndex::INVALID {
            self.slots[kind as usize].free.push(index.0);
        }
    }

    pub fn prepare_write(&self) -> Result<()> {
        if !self.update_unused {
            // 无 UPDATE_UNUSED_WHILE_PENDING 时，修改描述符前排空使用全局集合的提交。
            unsafe { self.device.device_wait_idle() }
                .map_err(|error| vk_error("vkDeviceWaitIdle", error))?;
        }
        Ok(())
    }

    pub fn write(
        &self,
        kind: BindlessKind,
        index: BindlessIndex,
    ) -> vk::WriteDescriptorSet<'static> {
        vk::WriteDescriptorSet::default()
            .dst_set(self.set)
            .dst_binding(kind as u32)
            .dst_array_element(index.0)
            .descriptor_type(descriptor_type(kind))
    }

    pub fn buffer(&mut self, raw: vk::Buffer, size: u64) -> Result<BindlessIndex> {
        self.prepare_write()?;
        let index = self.reserve(BindlessKind::Buffer)?;
        let info = [vk::DescriptorBufferInfo::default().buffer(raw).range(size)];
        let write = self.write(BindlessKind::Buffer, index).buffer_info(&info);
        unsafe { self.device.update_descriptor_sets(&[write], &[]) };
        Ok(index)
    }

    pub fn texture(
        &mut self,
        view: vk::ImageView,
        sampled_view: vk::ImageView,
        usage: TextureUsage,
    ) -> Result<[BindlessIndex; 2]> {
        if !usage.intersects(TextureUsage::SAMPLED | TextureUsage::STORAGE) {
            return Ok([BindlessIndex::INVALID; 2]);
        }
        self.prepare_write()?;
        let sampled = if usage.contains(TextureUsage::SAMPLED) {
            self.reserve(BindlessKind::SampledTexture)?
        } else {
            BindlessIndex::INVALID
        };
        let storage = if usage.contains(TextureUsage::STORAGE) {
            match self.reserve(BindlessKind::StorageTexture) {
                Ok(index) => index,
                Err(error) => {
                    self.release(BindlessKind::SampledTexture, sampled);
                    return Err(error);
                }
            }
        } else {
            BindlessIndex::INVALID
        };
        for (kind, index, view, layout) in [
            (
                BindlessKind::SampledTexture,
                sampled,
                sampled_view,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            ),
            (
                BindlessKind::StorageTexture,
                storage,
                view,
                vk::ImageLayout::GENERAL,
            ),
        ] {
            if index != BindlessIndex::INVALID {
                let info = [vk::DescriptorImageInfo::default()
                    .image_view(view)
                    .image_layout(layout)];
                let write = self.write(kind, index).image_info(&info);
                unsafe { self.device.update_descriptor_sets(&[write], &[]) };
            }
        }
        Ok([sampled, storage])
    }
}

impl Drop for Bindless {
    fn drop(&mut self) {
        unsafe {
            for sampler in self.samplers.drain() {
                self.device.destroy_sampler(sampler.raw, None);
            }
            self.device.destroy_pipeline_cache(self.cache, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptor_layout, None);
        }
    }
}

impl VulkanDevice {
    pub(crate) fn bindless(&self) -> &Bindless {
        self.bindless.as_ref().unwrap()
    }

    pub(crate) fn bindless_mut(&mut self) -> &mut Bindless {
        self.bindless.as_mut().unwrap()
    }

    pub fn buffer_index(&self, buffer: BufferId) -> Result<BindlessIndex> {
        Ok(self.resources().buffers.get(buffer)?.index)
    }

    pub fn texture_index(&self, texture: TextureId, kind: BindlessKind) -> Result<BindlessIndex> {
        let texture = self.resources().textures.get(texture)?;
        match kind {
            BindlessKind::SampledTexture => Ok(texture.indices[0]),
            BindlessKind::StorageTexture => Ok(texture.indices[1]),
            _ => Err(Error::Invalid("not a texture bindless binding".into())),
        }
    }

    pub fn sampler_index(&self, sampler: SamplerId) -> Result<BindlessIndex> {
        Ok(self.bindless().samplers.get(sampler)?.index)
    }

    pub fn create_sampler(&mut self, desc: &SamplerDesc) -> Result<SamplerId> {
        let bindless = self.bindless_mut();
        if let Some(&id) = bindless.sampler_cache.get(desc) {
            let sampler = bindless.samplers.get_mut(id)?;
            sampler.refs = sampler
                .refs
                .checked_add(1)
                .ok_or_else(|| Error::Backend("sampler reference count overflow".into()))?;
            return Ok(id);
        }
        bindless.prepare_write()?;
        let kind = BindlessKind::Sampler;
        let index = bindless.reserve(kind)?;
        let filter = |filter| match filter {
            Filter::Nearest => vk::Filter::NEAREST,
            Filter::Linear => vk::Filter::LINEAR,
        };
        let address = |address| match address {
            AddressMode::ClampToEdge => vk::SamplerAddressMode::CLAMP_TO_EDGE,
            AddressMode::Repeat => vk::SamplerAddressMode::REPEAT,
            AddressMode::MirroredRepeat => vk::SamplerAddressMode::MIRRORED_REPEAT,
        };
        let info = vk::SamplerCreateInfo::default()
            .min_filter(filter(desc.min))
            .mag_filter(filter(desc.mag))
            .mipmap_mode(match desc.mip {
                Filter::Nearest => vk::SamplerMipmapMode::NEAREST,
                Filter::Linear => vk::SamplerMipmapMode::LINEAR,
            })
            .address_mode_u(address(desc.address[0]))
            .address_mode_v(address(desc.address[1]))
            .address_mode_w(address(desc.address[2]))
            .max_lod(vk::LOD_CLAMP_NONE);
        let raw = match unsafe { bindless.device.create_sampler(&info, None) } {
            Ok(raw) => raw,
            Err(error) => {
                bindless.release(kind, index);
                return Err(vk_error("vkCreateSampler", error));
            }
        };
        let info = [vk::DescriptorImageInfo::default().sampler(raw)];
        let write = bindless.write(kind, index).image_info(&info);
        unsafe { bindless.device.update_descriptor_sets(&[write], &[]) };
        let id = bindless.samplers.insert(Sampler {
            raw,
            index,
            desc: *desc,
            refs: 1,
        });
        bindless.sampler_cache.insert(*desc, id);
        let mut counts = self.counts.get();
        counts.samplers += 1;
        self.counts.set(counts);
        Ok(id)
    }

    pub fn destroy_sampler(&mut self, sampler: SamplerId) -> Result<()> {
        let bindless = self.bindless_mut();
        let entry = bindless.samplers.get_mut(sampler)?;
        if entry.refs > 1 {
            entry.refs -= 1;
        } else {
            let sampler = bindless.samplers.remove(sampler)?;
            bindless.sampler_cache.remove(&sampler.desc);
            self.retire(crate::retirement::Retired::Sampler(sampler));
        }
        Ok(())
    }

    pub fn load_pipeline_cache(&mut self, cache: &PipelineCache) -> Result<()> {
        if !cache.0.is_empty() {
            let field =
                |offset| u32::from_le_bytes(cache.0[offset..offset + 4].try_into().unwrap());
            if cache.0.len() < 32
                || field(0) != 32
                || field(4) != 1
                || field(8) != self.properties.vendor_id
                || field(12) != self.properties.device_id
                || cache.0[16..32] != self.properties.pipeline_cache_uuid
            {
                return Err(Error::Invalid(
                    "pipeline cache header does not match this Vulkan device".into(),
                ));
            }
        }
        self.bindless_mut().replace_cache(&cache.0)
    }

    pub fn export_pipeline_cache(&self) -> Result<PipelineCache> {
        unsafe { self.raw.get_pipeline_cache_data(self.bindless().cache) }
            .map(PipelineCache)
            .map_err(|error| vk_error("vkGetPipelineCacheData", error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BufferUpload, DeviceOptions, StagingUploader, ValidationStatus};

    #[test]
    #[ignore = "requires Vulkan 1.3 with synchronization validation"]
    fn in_flight_resources_keep_their_slots_until_queue_completion() {
        let mut device = VulkanDevice::new(DeviceOptions {
            validation: true,
            ..Default::default()
        })
        .unwrap();
        let log = device.diagnostics();
        assert_eq!(device.validation_status(), ValidationStatus::Enabled);
        let desc = BufferDesc {
            size: 64,
            usage: BufferUsage::STORAGE | BufferUsage::COPY_DST,
            location: MemoryLocation::GpuOnly,
        };
        let old = device.create_buffer(&desc).unwrap();
        let old_index = device.buffer_index(old).unwrap();
        let gate = device.create_timeline(0).unwrap();
        let raw_gate = device.retirement.timelines.get(gate).unwrap().raw;
        let mut commands = unsafe { device.begin_commands(QueueType::Graphics, 0) }.unwrap();
        StagingUploader {
            data: &[42; 64],
            buffers: &[BufferUpload {
                source_offset: 0,
                destination: BufferSlice {
                    buffer: old,
                    offset: 0,
                    size: 64,
                },
                after: ResourceState::new(PipelineStage::COMPUTE_SHADER, Access::STORAGE_READ),
            }],
            textures: &[],
        }
        .record(&mut commands)
        .unwrap();
        let waits = [vk::SemaphoreSubmitInfo::default()
            .semaphore(raw_gate)
            .value(1)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        commands
            .finish(&SubmitInfo::default(), &waits, &[], |_, _| Ok(()))
            .unwrap();
        let destroyed = device.destroy_buffer(old);
        let free_while_pending = device.bindless().slots[BindlessKind::Buffer as usize]
            .free
            .contains(&old_index.0);
        let during = device.bindless().update_unused.then(|| {
            device
                .create_buffer(&desc)
                .and_then(|id| device.buffer_index(id))
        });
        unsafe {
            device.raw.signal_semaphore(
                &vk::SemaphoreSignalInfo::default()
                    .semaphore(raw_gate)
                    .value(1),
            )
        }
        .unwrap();
        destroyed.unwrap();
        assert!(!free_while_pending);
        assert!(device.buffer_index(old).is_err());
        if let Some(during) = during {
            assert_ne!(during.unwrap(), old_index);
        }
        device.wait_idle().unwrap();
        let reused = device.create_buffer(&desc).unwrap();
        assert_eq!(device.buffer_index(reused).unwrap(), old_index);
        assert_ne!(reused, old);
        device.destroy_timeline(gate).unwrap();

        let sampler = SamplerDesc {
            min: Filter::Nearest,
            mag: Filter::Nearest,
            mip: Filter::Nearest,
            address: [AddressMode::ClampToEdge; 3],
        };
        let first = device.create_sampler(&sampler).unwrap();
        assert_eq!(device.create_sampler(&sampler).unwrap(), first);
        assert_eq!(device.object_counts().samplers, 1);
        device.destroy_sampler(first).unwrap();
        assert!(device.sampler_index(first).is_ok());
        device.destroy_sampler(first).unwrap();
        assert!(device.sampler_index(first).is_err());
        let cache = device.export_pipeline_cache().unwrap();
        device.load_pipeline_cache(&cache).unwrap();
        assert!(device
            .load_pipeline_cache(&PipelineCache(vec![0; 32]))
            .is_err());
        drop(device);
        assert_eq!(log.error_count(), 0, "{:?}", log.messages());
    }
}
