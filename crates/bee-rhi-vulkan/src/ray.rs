use crate::{
    pipeline::{pipeline_result, Pipeline, Shader},
    resources::{align_up, check_range},
    retirement::Retired,
    vk_error, BufferUpload, StagingUploader, VulkanDevice, VulkanEncoder,
};
use ash::vk;
use bee_rhi::*;

pub(crate) struct RayTracing {
    acceleration: ash::khr::acceleration_structure::Device,
    pipeline: ash::khr::ray_tracing_pipeline::Device,
    accel_properties: vk::PhysicalDeviceAccelerationStructurePropertiesKHR<'static>,
    pipeline_properties: vk::PhysicalDeviceRayTracingPipelinePropertiesKHR<'static>,
}

impl RayTracing {
    pub fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        physical: vk::PhysicalDevice,
    ) -> Self {
        let mut accel_properties = vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
        let mut pipeline_properties = vk::PhysicalDeviceRayTracingPipelinePropertiesKHR::default();
        let mut properties = vk::PhysicalDeviceProperties2::default()
            .push_next(&mut accel_properties)
            .push_next(&mut pipeline_properties);
        unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
        accel_properties.p_next = std::ptr::null_mut();
        pipeline_properties.p_next = std::ptr::null_mut();
        Self {
            acceleration: ash::khr::acceleration_structure::Device::new(instance, device),
            pipeline: ash::khr::ray_tracing_pipeline::Device::new(instance, device),
            accel_properties,
            pipeline_properties,
        }
    }

    pub fn scratch_alignment(&self) -> u64 {
        u64::from(
            self.accel_properties
                .min_acceleration_structure_scratch_offset_alignment,
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Acceleration {
    raw: vk::AccelerationStructureKHR,
    buffer: BufferId,
    size: u64,
    index: BindlessIndex,
}

pub(crate) struct Sbt {
    destination: BufferSlice,
    regions: [vk::StridedDeviceAddressRegionKHR; 4],
    pub bytes: Vec<u8>,
    pub submitted: Option<(usize, u64)>,
}

impl Sbt {
    pub fn buffer(&self) -> BufferId {
        self.destination.buffer
    }
}

const TOP: vk::AccelerationStructureTypeKHR = vk::AccelerationStructureTypeKHR::TOP_LEVEL;
const BOTTOM: vk::AccelerationStructureTypeKHR = vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL;

fn build_info<'a>(
    ty: vk::AccelerationStructureTypeKHR,
    allow_update: bool,
    geometries: &'a [vk::AccelerationStructureGeometryKHR<'a>],
) -> vk::AccelerationStructureBuildGeometryInfoKHR<'a> {
    let mut flags = vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE;
    if allow_update {
        flags |= vk::BuildAccelerationStructureFlagsKHR::ALLOW_UPDATE;
    }
    vk::AccelerationStructureBuildGeometryInfoKHR::default()
        .ty(ty)
        .flags(flags)
        .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
        .geometries(geometries)
}

impl VulkanDevice {
    fn rays(&self) -> Result<&RayTracing> {
        self.ray.as_ref().ok_or_else(|| {
            let RayTracingSupport::Unavailable(reasons) = &self.capabilities.ray_tracing else {
                unreachable!("ray tracing capability and loader diverged");
            };
            Error::Unsupported(format!(
                "hardware ray tracing unavailable: {}",
                reasons.join(", ")
            ))
        })
    }

    fn address(&self, slice: BufferSlice, usage: BufferUsage) -> Result<vk::DeviceAddress> {
        let buffer = self.resources().buffers.get(slice.buffer)?;
        check_range(slice.offset, slice.size, buffer.desc.size)?;
        if !buffer.desc.usage.contains(usage) {
            return Err(Error::Invalid(
                "buffer lacks acceleration structure usage".into(),
            ));
        }
        let base = unsafe {
            self.raw.get_buffer_device_address(
                &vk::BufferDeviceAddressInfo::default().buffer(buffer.raw),
            )
        };
        base.checked_add(slice.offset)
            .filter(|_| base != 0)
            .ok_or_else(|| Error::Invalid("invalid buffer device address".into()))
    }

    fn triangle_geometry(
        &self,
        desc: &BlasDesc<'_>,
    ) -> Result<(Vec<vk::AccelerationStructureGeometryKHR<'static>>, Vec<u32>)> {
        let props = &self.rays()?.accel_properties;
        if desc.triangles.is_empty() || desc.triangles.len() as u64 > props.max_geometry_count {
            return Err(Error::Invalid("BLAS geometry count out of range".into()));
        }
        let mut triangles = 0_u64;
        let mut geometries = Vec::with_capacity(desc.triangles.len());
        let mut counts = Vec::with_capacity(desc.triangles.len());
        for mesh in desc.triangles {
            triangles += u64::from(mesh.triangle_count);
            let vertices = self.address(mesh.vertices, BufferUsage::ACCELERATION_INPUT)?;
            let required = u64::from(mesh.vertex_count.saturating_sub(1))
                .checked_mul(mesh.vertex_stride)
                .and_then(|prefix| prefix.checked_add(12));
            if mesh.vertex_count == 0
                || mesh.triangle_count == 0
                || mesh.vertex_stride < 12
                || mesh.vertex_stride > u64::from(u32::MAX)
                || !mesh.vertex_stride.is_multiple_of(4)
                || !vertices.is_multiple_of(4)
                || required.is_none_or(|size| size > mesh.vertices.size)
            {
                return Err(Error::Invalid(
                    "invalid BLAS vertex buffer range or alignment".into(),
                ));
            }
            let elements = u64::from(mesh.triangle_count) * 3;
            let (indices, format) = if let Some((buffer, format)) = mesh.indices {
                let (stride, format) = match format {
                    IndexFormat::Uint16 => (2, vk::IndexType::UINT16),
                    IndexFormat::Uint32 => (4, vk::IndexType::UINT32),
                };
                let address = self.address(buffer, BufferUsage::ACCELERATION_INPUT)?;
                if !address.is_multiple_of(stride) || elements * stride > buffer.size {
                    return Err(Error::Invalid(
                        "invalid BLAS index buffer range or alignment".into(),
                    ));
                }
                (address, format)
            } else {
                if elements > u64::from(mesh.vertex_count) {
                    return Err(Error::Invalid(
                        "BLAS triangle count exceeds vertex count".into(),
                    ));
                }
                (0, vk::IndexType::NONE_KHR)
            };
            let data = vk::AccelerationStructureGeometryTrianglesDataKHR::default()
                .vertex_format(vk::Format::R32G32B32_SFLOAT)
                .vertex_data(vk::DeviceOrHostAddressConstKHR {
                    device_address: vertices,
                })
                .vertex_stride(mesh.vertex_stride)
                .max_vertex(mesh.vertex_count - 1)
                .index_type(format)
                .index_data(vk::DeviceOrHostAddressConstKHR {
                    device_address: indices,
                });
            geometries.push(
                vk::AccelerationStructureGeometryKHR::default()
                    .geometry_type(vk::GeometryTypeKHR::TRIANGLES)
                    .geometry(vk::AccelerationStructureGeometryDataKHR { triangles: data })
                    .flags(if mesh.opaque {
                        vk::GeometryFlagsKHR::OPAQUE
                    } else {
                        vk::GeometryFlagsKHR::empty()
                    }),
            );
            counts.push(mesh.triangle_count);
        }
        if triangles > props.max_primitive_count {
            return Err(Error::Invalid(
                "BLAS triangle count exceeds device limit".into(),
            ));
        }
        Ok((geometries, counts))
    }

    fn instance_geometry(address: u64) -> vk::AccelerationStructureGeometryKHR<'static> {
        let instances = vk::AccelerationStructureGeometryInstancesDataKHR::default().data(
            vk::DeviceOrHostAddressConstKHR {
                device_address: address,
            },
        );
        vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::INSTANCES)
            .geometry(vk::AccelerationStructureGeometryDataKHR { instances })
    }

    fn acceleration_sizes(
        &self,
        info: &vk::AccelerationStructureBuildGeometryInfoKHR<'_>,
        counts: &[u32],
    ) -> Result<AccelerationSizes> {
        let ray = self.rays()?;
        let mut sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
        unsafe {
            ray.acceleration.get_acceleration_structure_build_sizes(
                vk::AccelerationStructureBuildTypeKHR::DEVICE,
                info,
                counts,
                &mut sizes,
            )
        };
        Ok(AccelerationSizes {
            structure: sizes.acceleration_structure_size,
            build_scratch: sizes.build_scratch_size,
            update_scratch: sizes.update_scratch_size,
            scratch_alignment: ray.scratch_alignment(),
        })
    }

    pub fn blas_sizes(&self, desc: &BlasDesc<'_>) -> Result<AccelerationSizes> {
        let (geometry, counts) = self.triangle_geometry(desc)?;
        self.acceleration_sizes(&build_info(BOTTOM, desc.allow_update, &geometry), &counts)
    }

    pub fn tlas_sizes(&self, instance_count: u32, allow_update: bool) -> Result<AccelerationSizes> {
        let ray = self.rays()?;
        if u64::from(instance_count) > ray.accel_properties.max_instance_count {
            return Err(Error::Invalid(
                "TLAS instance count exceeds device limit".into(),
            ));
        }
        let geometry = [Self::instance_geometry(0)];
        self.acceleration_sizes(&build_info(TOP, allow_update, &geometry), &[instance_count])
    }

    fn create_acceleration(
        &mut self,
        size: u64,
        ty: vk::AccelerationStructureTypeKHR,
    ) -> Result<Acceleration> {
        let native = self.rays()?.acceleration.clone();
        let buffer = self.add_buffer_with_usage(
            &BufferDesc {
                size,
                usage: BufferUsage::COPY_DST,
                location: MemoryLocation::GpuOnly,
            },
            None,
            vk::BufferUsageFlags::ACCELERATION_STRUCTURE_STORAGE_KHR
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
        )?;
        let raw_buffer = self.resources().buffers.get(buffer)?.raw;
        let info = vk::AccelerationStructureCreateInfoKHR::default()
            .buffer(raw_buffer)
            .size(size)
            .ty(ty);
        let raw = match unsafe { native.create_acceleration_structure(&info, None) } {
            Ok(raw) => raw,
            Err(error) => {
                self.free_private_buffer(buffer);
                return Err(vk_error("vkCreateAccelerationStructureKHR", error));
            }
        };
        let mut object = Acceleration {
            raw,
            buffer,
            size,
            index: BindlessIndex::INVALID,
        };
        if ty == TOP {
            let bindless = self.bindless_mut();
            let kind = BindlessKind::AccelerationStructure;
            let index = match bindless
                .prepare_write()
                .and_then(|()| bindless.reserve(kind))
            {
                Ok(index) => index,
                Err(error) => {
                    self.free_acceleration(object);
                    return Err(error);
                }
            };
            let structures = [raw];
            let mut data = vk::WriteDescriptorSetAccelerationStructureKHR::default()
                .acceleration_structures(&structures);
            let write = bindless
                .write(kind, index)
                .descriptor_count(1)
                .push_next(&mut data);
            unsafe { self.raw.update_descriptor_sets(&[write], &[]) };
            object.index = index;
        }
        Ok(object)
    }

    pub fn create_blas(&mut self, size: u64) -> Result<BlasId> {
        let object = self.create_acceleration(size, BOTTOM)?;
        Ok(self.retirement.blases.insert(object))
    }

    pub fn create_tlas(&mut self, size: u64) -> Result<TlasId> {
        let object = self.create_acceleration(size, TOP)?;
        Ok(self.retirement.tlases.insert(object))
    }

    pub fn tlas_index(&self, tlas: TlasId) -> Result<BindlessIndex> {
        self.rays()?;
        Ok(self.retirement.tlases.get(tlas)?.index)
    }

    pub fn encode_instances(&self, instances: &[AccelerationInstance]) -> Result<Vec<u8>> {
        let ray = self.rays()?;
        if instances.len() as u64 > ray.accel_properties.max_instance_count {
            return Err(Error::Invalid(
                "TLAS instance count exceeds device limit".into(),
            ));
        }
        let mut bytes = Vec::with_capacity(instances.len().saturating_mul(64));
        for entry in instances {
            let [a, b, c] = entry.transform;
            let det = a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]);
            if entry.custom_index >= 1 << 24
                || entry.hit_group_offset >= 1 << 24
                || !entry
                    .transform
                    .iter()
                    .flatten()
                    .all(|value| value.is_finite())
                || !det.is_finite()
                || det == 0.0
            {
                return Err(Error::Invalid(
                    "invalid TLAS instance transform or 24-bit field".into(),
                ));
            }
            let blas = self.retirement.blases.get(entry.blas)?;
            let address = unsafe {
                ray.acceleration.get_acceleration_structure_device_address(
                    &vk::AccelerationStructureDeviceAddressInfoKHR::default()
                        .acceleration_structure(blas.raw),
                )
            };
            bytes.extend(
                entry
                    .transform
                    .iter()
                    .flatten()
                    .flat_map(|value| value.to_le_bytes()),
            );
            bytes.extend((entry.custom_index | (u32::from(entry.mask) << 24)).to_le_bytes());
            let mut flags = vk::GeometryInstanceFlagsKHR::empty();
            if !entry.cull_back_faces {
                flags |= vk::GeometryInstanceFlagsKHR::TRIANGLE_FACING_CULL_DISABLE;
            }
            if entry.front_face == FrontFace::Clockwise {
                flags |= vk::GeometryInstanceFlagsKHR::TRIANGLE_FLIP_FACING;
            }
            bytes.extend((entry.hit_group_offset | (flags.as_raw() << 24)).to_le_bytes());
            bytes.extend(address.to_le_bytes());
        }
        Ok(bytes)
    }

    pub fn destroy_blas(&mut self, blas: BlasId) -> Result<()> {
        self.rays()?;
        let object = self.retirement.blases.remove(blas)?;
        self.retire(Retired::Acceleration(object));
        self.collect_garbage()
    }

    pub fn destroy_tlas(&mut self, tlas: TlasId) -> Result<()> {
        self.rays()?;
        let object = self.retirement.tlases.remove(tlas)?;
        self.retire(Retired::Acceleration(object));
        self.collect_garbage()
    }

    pub(crate) fn free_acceleration(&mut self, object: Acceleration) {
        unsafe {
            self.ray
                .as_ref()
                .unwrap()
                .acceleration
                .destroy_acceleration_structure(object.raw, None)
        };
        self.free_private_buffer(object.buffer);
        self.bindless_mut()
            .release(BindlessKind::AccelerationStructure, object.index);
    }

    pub(crate) fn ray_pipeline(&mut self, desc: &RayTracingPipelineDesc<'_>) -> Result<Pipeline> {
        let ray = self.rays()?;
        if desc.max_recursion_depth == 0
            || desc.max_recursion_depth > ray.pipeline_properties.max_ray_recursion_depth
        {
            return Err(Error::Invalid("invalid ray tracing recursion depth".into()));
        }
        let mut modules = Vec::new();
        let mut groups = Vec::new();
        let mut general = |code, stage| -> Result<()> {
            let index = modules.len() as u32;
            modules.push(Shader::new(self, code, stage)?);
            groups.push(
                ray_group()
                    .ty(vk::RayTracingShaderGroupTypeKHR::GENERAL)
                    .general_shader(index),
            );
            Ok(())
        };
        general(desc.ray_gen, ShaderStage::RayGeneration)?;
        for &code in desc.miss {
            general(code, ShaderStage::Miss)?;
        }
        for group in desc.hit_groups {
            let mut native = ray_group().ty(if group.intersection.is_some() {
                vk::RayTracingShaderGroupTypeKHR::PROCEDURAL_HIT_GROUP
            } else {
                vk::RayTracingShaderGroupTypeKHR::TRIANGLES_HIT_GROUP
            });
            if group.closest_hit.is_none()
                && group.any_hit.is_none()
                && group.intersection.is_none()
            {
                return Err(Error::Invalid("empty ray tracing hit group".into()));
            }
            for (code, stage, index) in [
                (
                    group.closest_hit,
                    ShaderStage::ClosestHit,
                    &mut native.closest_hit_shader,
                ),
                (
                    group.any_hit,
                    ShaderStage::AnyHit,
                    &mut native.any_hit_shader,
                ),
                (
                    group.intersection,
                    ShaderStage::Intersection,
                    &mut native.intersection_shader,
                ),
            ] {
                if let Some(code) = code {
                    *index = modules.len() as u32;
                    modules.push(Shader::new(self, code, stage)?);
                }
            }
            groups.push(native);
        }
        for &code in desc.callable {
            let index = modules.len() as u32;
            modules.push(Shader::new(self, code, ShaderStage::Callable)?);
            groups.push(
                ray_group()
                    .ty(vk::RayTracingShaderGroupTypeKHR::GENERAL)
                    .general_shader(index),
            );
        }
        let stages = modules.iter().map(Shader::info).collect::<Vec<_>>();
        let info = vk::RayTracingPipelineCreateInfoKHR::default()
            .stages(&stages)
            .groups(&groups)
            .max_pipeline_ray_recursion_depth(desc.max_recursion_depth)
            .layout(self.bindless().layout);
        let raw = pipeline_result(&self.raw, "vkCreateRayTracingPipelinesKHR", unsafe {
            ray.pipeline.create_ray_tracing_pipelines(
                vk::DeferredOperationKHR::null(),
                self.bindless().cache,
                &[info],
                None,
            )
        })?;
        drop(modules);
        let counts = [
            1,
            desc.miss.len() as u32,
            desc.hit_groups.len() as u32,
            desc.callable.len() as u32,
        ];
        match self.create_sbt(raw, counts) {
            Ok(sbt) => Ok(Pipeline {
                raw,
                point: vk::PipelineBindPoint::RAY_TRACING_KHR,
                sbt: Some(sbt),
            }),
            Err(error) => {
                unsafe { self.raw.destroy_pipeline(raw, None) };
                Err(error)
            }
        }
    }

    fn create_sbt(&mut self, pipeline: vk::Pipeline, counts: [u32; 4]) -> Result<Sbt> {
        let ray = self.rays()?;
        let p = &ray.pipeline_properties;
        let handle = u64::from(p.shader_group_handle_size);
        let base = u64::from(p.shader_group_base_alignment);
        let stride = align_up(handle, u64::from(p.shader_group_handle_alignment)).unwrap();
        if stride > u64::from(p.max_shader_group_stride) {
            return Err(Error::Unsupported(
                "shader binding table stride too large".into(),
            ));
        }
        let total: u32 = counts.iter().sum();
        let handles = unsafe {
            ray.pipeline.get_ray_tracing_shader_group_handles(
                pipeline,
                0,
                total,
                (u64::from(total) * handle) as usize,
            )
        }
        .map_err(|error| vk_error("vkGetRayTracingShaderGroupHandlesKHR", error))?;
        let mut bytes = Vec::new();
        let mut offset = 0;
        let mut regions = [vk::StridedDeviceAddressRegionKHR::default(); 4];
        for (region, count) in regions.iter_mut().zip(counts) {
            if count == 0 {
                continue;
            }
            let start = align_up(bytes.len() as u64, base).unwrap();
            let size = stride * u64::from(count);
            bytes.resize((start + size) as usize, 0);
            for index in 0..u64::from(count) {
                let dest = (start + index * stride) as usize;
                bytes[dest..dest + handle as usize]
                    .copy_from_slice(&handles[offset..offset + handle as usize]);
                offset += handle as usize;
            }
            *region = vk::StridedDeviceAddressRegionKHR {
                device_address: start,
                stride,
                size,
            };
        }
        let size = bytes.len() as u64;
        let buffer = self.add_buffer_with_usage(
            &BufferDesc {
                size: size + base - 1,
                usage: BufferUsage::COPY_DST,
                location: MemoryLocation::GpuOnly,
            },
            None,
            vk::BufferUsageFlags::SHADER_BINDING_TABLE_KHR
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
        )?;
        let address = match self
            .address(
                BufferSlice {
                    buffer,
                    offset: 0,
                    size,
                },
                BufferUsage::COPY_DST,
            )
            .and_then(|address| {
                align_up(address, base)
                    .map(|aligned| (address, aligned))
                    .ok_or_else(|| Error::Invalid("SBT address overflow".into()))
            }) {
            Ok(value) => value,
            Err(error) => {
                self.free_private_buffer(buffer);
                return Err(error);
            }
        };
        for region in &mut regions {
            if region.size != 0 {
                region.device_address += address.1;
            }
        }
        Ok(Sbt {
            destination: BufferSlice {
                buffer,
                offset: address.1 - address.0,
                size,
            },
            regions,
            bytes,
            submitted: None,
        })
    }
}

fn ray_group() -> vk::RayTracingShaderGroupCreateInfoKHR<'static> {
    vk::RayTracingShaderGroupCreateInfoKHR::default()
        .general_shader(vk::SHADER_UNUSED_KHR)
        .closest_hit_shader(vk::SHADER_UNUSED_KHR)
        .any_hit_shader(vk::SHADER_UNUSED_KHR)
        .intersection_shader(vk::SHADER_UNUSED_KHR)
}

impl VulkanEncoder<'_> {
    fn acceleration_build(
        &mut self,
        dst: &Acceleration,
        mut info: vk::AccelerationStructureBuildGeometryInfoKHR<'_>,
        counts: &[u32],
        scratch: BufferSlice,
        update: bool,
    ) -> Result<()> {
        let ray = self.device.rays()?;
        if self.render_area.is_some()
            || self.queue == QueueType::Transfer
            || (update
                && !info
                    .flags
                    .contains(vk::BuildAccelerationStructureFlagsKHR::ALLOW_UPDATE))
        {
            return Err(Error::Invalid(
                "invalid acceleration build queue, rendering state or update flags".into(),
            ));
        }
        let sizes = self.device.acceleration_sizes(&info, counts)?;
        let address = self
            .device
            .address(scratch, BufferUsage::ACCELERATION_SCRATCH)?;
        if dst.size < sizes.structure
            || !address.is_multiple_of(sizes.scratch_alignment)
            || scratch.size
                < if update {
                    sizes.update_scratch
                } else {
                    sizes.build_scratch
                }
        {
            return Err(Error::Invalid(
                "acceleration structure or scratch range is too small or misaligned".into(),
            ));
        }
        info = info
            .dst_acceleration_structure(dst.raw)
            .scratch_data(vk::DeviceOrHostAddressKHR {
                device_address: address,
            });
        if update {
            info = info
                .src_acceleration_structure(dst.raw)
                .mode(vk::BuildAccelerationStructureModeKHR::UPDATE);
        }
        let ranges = counts
            .iter()
            .map(|&count| {
                vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(count)
            })
            .collect::<Vec<_>>();
        unsafe {
            ray.acceleration
                .cmd_build_acceleration_structures(self.command, &[info], &[&ranges])
        };
        Ok(())
    }

    fn record_blas(
        &mut self,
        dst: BlasId,
        desc: &BlasDesc<'_>,
        scratch: BufferSlice,
        update: bool,
    ) -> Result<()> {
        let (geometry, counts) = self.device.triangle_geometry(desc)?;
        let dst = *self.device.retirement.blases.get(dst)?;
        self.acceleration_build(
            &dst,
            build_info(BOTTOM, desc.allow_update, &geometry),
            &counts,
            scratch,
            update,
        )
    }

    fn record_tlas(
        &mut self,
        dst: TlasId,
        desc: &TlasDesc,
        scratch: BufferSlice,
        update: bool,
    ) -> Result<()> {
        self.device
            .tlas_sizes(desc.instance_count, desc.allow_update)?;
        let address = self
            .device
            .address(desc.instances, BufferUsage::ACCELERATION_INPUT)?;
        if !address.is_multiple_of(16) || desc.instances.size < u64::from(desc.instance_count) * 64
        {
            return Err(Error::Invalid(
                "invalid TLAS instance range or alignment".into(),
            ));
        }
        let geometry = [VulkanDevice::instance_geometry(address)];
        let dst = *self.device.retirement.tlases.get(dst)?;
        self.acceleration_build(
            &dst,
            build_info(TOP, desc.allow_update, &geometry),
            &[desc.instance_count],
            scratch,
            update,
        )
    }

    pub fn build_blas(
        &mut self,
        dst: BlasId,
        desc: &BlasDesc<'_>,
        scratch: BufferSlice,
    ) -> Result<()> {
        self.record_blas(dst, desc, scratch, false)
    }

    pub fn update_blas(
        &mut self,
        dst: BlasId,
        desc: &BlasDesc<'_>,
        scratch: BufferSlice,
    ) -> Result<()> {
        self.record_blas(dst, desc, scratch, true)
    }

    pub fn build_tlas(&mut self, dst: TlasId, desc: &TlasDesc, scratch: BufferSlice) -> Result<()> {
        self.record_tlas(dst, desc, scratch, false)
    }

    pub fn update_tlas(
        &mut self,
        dst: TlasId,
        desc: &TlasDesc,
        scratch: BufferSlice,
    ) -> Result<()> {
        self.record_tlas(dst, desc, scratch, true)
    }

    pub fn trace_rays(&mut self, extent: [u32; 3]) -> Result<()> {
        let ray = self.device.rays()?;
        self.check_pipeline(vk::PipelineBindPoint::RAY_TRACING_KHR, false)?;
        let invocations = extent
            .iter()
            .try_fold(1_u64, |total, &axis| total.checked_mul(u64::from(axis)));
        if extent.contains(&0)
            || invocations.is_none_or(|count| {
                count > u64::from(ray.pipeline_properties.max_ray_dispatch_invocation_count)
            })
        {
            return Err(Error::Invalid("ray dispatch exceeds device limits".into()));
        }
        let pipeline = self.pipeline.unwrap();
        let table = self
            .device
            .retirement
            .pipelines
            .get(pipeline)?
            .sbt
            .as_ref()
            .unwrap();
        let regions = table.regions;
        if !self.sbt_uses.contains(&pipeline) {
            if table.submitted.is_none() {
                let destination = table.destination;
                let bytes = table.bytes.clone();
                StagingUploader {
                    data: &bytes,
                    buffers: &[BufferUpload {
                        source_offset: 0,
                        destination,
                        after: ResourceState::new(
                            PipelineStage::RAY_TRACING_SHADER,
                            Access::SHADER_READ,
                        ),
                    }],
                    textures: &[],
                }
                .record(self)?;
            }
            self.sbt_uses.push(pipeline);
        }
        unsafe {
            self.device.rays()?.pipeline.cmd_trace_rays(
                self.command,
                &regions[0],
                &regions[1],
                &regions[2],
                &regions[3],
                extent[0],
                extent[1],
                extent[2],
            )
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceOptions, ValidationStatus};
    use bee_shader::{EntryPoint, ShaderCompileRequest, ShaderCompiler, SlangCompiler};
    use std::path::Path;

    #[test]
    #[ignore = "requires slangc and Vulkan 1.3 hardware ray tracing with synchronization validation"]
    fn acceleration_build_update_and_trace_share_one_submission() {
        let options = DeviceOptions {
            validation: true,
            ..Default::default()
        };
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../bee-shader/tests/fixtures/bindless_ray.slang");
        let shaders = SlangCompiler::default()
            .compile(&ShaderCompileRequest::new(
                &file,
                &[
                    EntryPoint {
                        name: "rayMain",
                        stage: ShaderStage::RayGeneration,
                    },
                    EntryPoint {
                        name: "missMain",
                        stage: ShaderStage::Miss,
                    },
                    EntryPoint {
                        name: "hitMain",
                        stage: ShaderStage::ClosestHit,
                    },
                ],
            ))
            .unwrap();
        let pipeline = PipelineDesc::RayTracing(RayTracingPipelineDesc {
            ray_gen: shaders[0].code(),
            miss: &[shaders[1].code()],
            hit_groups: &[HitGroup {
                closest_hit: Some(shaders[2].code()),
                any_hit: None,
                intersection: None,
            }],
            callable: &[],
            max_recursion_depth: 1,
        });
        let mut disabled = VulkanDevice::new(DeviceOptions {
            ray_tracing: false,
            ..options
        })
        .unwrap();
        assert_eq!(disabled.validation_status(), ValidationStatus::Enabled);
        assert!(matches!(
            disabled.create_blas(1024),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            disabled.create_tlas(1024),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            unsafe { disabled.create_pipeline(&pipeline) },
            Err(Error::Unsupported(_))
        ));
        let log = disabled.diagnostics();
        drop(disabled);
        assert_eq!(log.error_count(), 0, "{:?}", log.messages());

        let mut device = VulkanDevice::new(options).unwrap();
        assert_eq!(device.validation_status(), ValidationStatus::Enabled);
        if let RayTracingSupport::Unavailable(reasons) = &device.capabilities().ray_tracing {
            eprintln!("hardware ray tracing unavailable: {}", reasons.join(", "));
            return;
        }
        let log = device.diagnostics();
        let pipeline = unsafe { device.create_pipeline(&pipeline) }.unwrap();
        let make_buffer = |device: &mut VulkanDevice, size, usage, location| BufferSlice {
            buffer: device
                .create_buffer(&BufferDesc {
                    size,
                    usage,
                    location,
                })
                .unwrap(),
            offset: 0,
            size,
        };
        let input_usage = BufferUsage::COPY_DST | BufferUsage::ACCELERATION_INPUT;
        let vertices = make_buffer(&mut device, 36, input_usage, MemoryLocation::GpuOnly);
        let triangles = [BlasTriangles {
            vertices,
            vertex_stride: 12,
            vertex_count: 3,
            indices: None,
            triangle_count: 1,
            opaque: true,
        }];
        let blas_desc = BlasDesc {
            triangles: &triangles,
            allow_update: true,
        };
        let blas_sizes = device.blas_sizes(&blas_desc).unwrap();
        let blas = device.create_blas(blas_sizes.structure).unwrap();
        let instances = device
            .encode_instances(&[AccelerationInstance {
                blas,
                transform: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ],
                custom_index: 0,
                mask: 255,
                hit_group_offset: 0,
                front_face: FrontFace::default(),
                cull_back_faces: true,
            }])
            .unwrap();
        let tlas_desc = TlasDesc {
            instances: make_buffer(
                &mut device,
                instances.len() as u64,
                input_usage,
                MemoryLocation::GpuOnly,
            ),
            instance_count: 1,
            allow_update: true,
        };
        let tlas_sizes = device
            .tlas_sizes(tlas_desc.instance_count, tlas_desc.allow_update)
            .unwrap();
        let tlas = device.create_tlas(tlas_sizes.structure).unwrap();
        let scratch = make_buffer(
            &mut device,
            blas_sizes
                .build_scratch
                .max(blas_sizes.update_scratch)
                .max(tlas_sizes.build_scratch)
                .max(tlas_sizes.update_scratch),
            BufferUsage::ACCELERATION_SCRATCH,
            MemoryLocation::GpuOnly,
        );
        let output = device
            .create_texture(&TextureDesc {
                extent: [1, 1],
                mips: 1,
                layers: 1,
                format: Format::Rgba32Float,
                usage: TextureUsage::STORAGE | TextureUsage::COPY_SRC,
                location: MemoryLocation::GpuOnly,
            })
            .unwrap();
        let readback = make_buffer(
            &mut device,
            16,
            BufferUsage::COPY_DST,
            MemoryLocation::GpuToCpu,
        );
        let push = [
            device.tlas_index(tlas).unwrap().0,
            device
                .texture_index(output, BindlessKind::StorageTexture)
                .unwrap()
                .0,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
        let data = [-1.0_f32, -1.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 0.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .chain(instances)
            .collect::<Vec<_>>();
        let input = ResourceState::new(PipelineStage::ACCELERATION_BUILD, Access::SHADER_READ);
        let build_write = ResourceState::new(
            PipelineStage::ACCELERATION_BUILD,
            Access::ACCELERATION_WRITE,
        );
        let ray_write =
            ResourceState::new(PipelineStage::RAY_TRACING_SHADER, Access::STORAGE_WRITE);
        let texture = TextureBarrier {
            texture: output,
            range: TextureRange {
                aspects: TextureAspect::COLOR,
                mips: 0..1,
                layers: 0..1,
            },
            before: ResourceState::default(),
            after: ray_write,
            old_layout: TextureLayout::Undefined,
            new_layout: TextureLayout::General,
            queue_transfer: None,
        };
        let between_builds = BarrierBatch {
            memory: &[MemoryBarrier {
                before: build_write,
                after: ResourceState::new(
                    PipelineStage::ACCELERATION_BUILD,
                    Access::ACCELERATION_READ | Access::ACCELERATION_WRITE,
                ),
            }],
            ..Default::default()
        };
        let mut encoder = unsafe { device.begin_commands(QueueType::Graphics, 0) }.unwrap();
        StagingUploader {
            data: &data,
            buffers: &[
                BufferUpload {
                    source_offset: 0,
                    destination: vertices,
                    after: input,
                },
                BufferUpload {
                    source_offset: vertices.size,
                    destination: tlas_desc.instances,
                    after: input,
                },
            ],
            textures: &[],
        }
        .record(&mut encoder)
        .unwrap();
        encoder.build_blas(blas, &blas_desc, scratch).unwrap();
        encoder.barriers(&between_builds).unwrap();
        encoder.update_blas(blas, &blas_desc, scratch).unwrap();
        encoder.barriers(&between_builds).unwrap();
        encoder.build_tlas(tlas, &tlas_desc, scratch).unwrap();
        encoder.barriers(&between_builds).unwrap();
        encoder.update_tlas(tlas, &tlas_desc, scratch).unwrap();
        encoder
            .barriers(&BarrierBatch {
                memory: &[MemoryBarrier {
                    before: build_write,
                    after: ResourceState::new(
                        PipelineStage::RAY_TRACING_SHADER,
                        Access::ACCELERATION_READ,
                    ),
                }],
                textures: &[texture.clone()],
                ..Default::default()
            })
            .unwrap();
        encoder.bind_pipeline(pipeline).unwrap();
        encoder.push_constants(0, &push).unwrap();
        encoder.trace_rays([1, 1, 1]).unwrap();
        encoder
            .barriers(&BarrierBatch {
                textures: &[TextureBarrier {
                    before: ray_write,
                    after: ResourceState::new(PipelineStage::COPY, Access::COPY_READ),
                    old_layout: TextureLayout::General,
                    new_layout: TextureLayout::CopySource,
                    ..texture
                }],
                ..Default::default()
            })
            .unwrap();
        encoder
            .copy_texture_to_buffer(
                output,
                readback.buffer,
                BufferTextureCopy {
                    buffer_offset: 0,
                    aspect: TextureAspect::COLOR,
                    mip: 0,
                    layer: 0,
                    area: Rect {
                        origin: [0, 0],
                        extent: [1, 1],
                    },
                },
            )
            .unwrap();
        encoder
            .barriers(&BarrierBatch {
                buffers: &[BufferBarrier {
                    buffer: readback,
                    before: ResourceState::new(PipelineStage::COPY, Access::COPY_WRITE),
                    after: ResourceState::new(PipelineStage::HOST, Access::HOST_READ),
                    queue_transfer: None,
                }],
                ..Default::default()
            })
            .unwrap();
        encoder.submit(&SubmitInfo::default()).unwrap();
        device.wait_idle().unwrap();
        let mut result = [0; 16];
        unsafe { device.read_buffer(readback, &mut result) }.unwrap();
        assert_eq!(f32::from_le_bytes(result[..4].try_into().unwrap()), 1.0);
        assert_eq!(f32::from_le_bytes(result[12..].try_into().unwrap()), 1.0);
        device.destroy_tlas(tlas).unwrap();
        device.destroy_blas(blas).unwrap();
        device.destroy_pipeline(pipeline).unwrap();
        drop(device);
        assert_eq!(log.error_count(), 0, "{:?}", log.messages());
    }
}
