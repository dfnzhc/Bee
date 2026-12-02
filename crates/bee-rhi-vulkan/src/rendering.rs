use crate::{
    resources::{check_range, Texture},
    vk_types::format_aspects,
    VulkanEncoder,
};
use ash::vk;
use bee_rhi::*;
use std::ops::Range;

fn rect(value: Rect) -> Result<vk::Rect2D> {
    let [x, y] = value.origin;
    let [width, height] = value.extent;
    if width == 0
        || height == 0
        || x.saturating_add(width) > i32::MAX as u32
        || y.saturating_add(height) > i32::MAX as u32
    {
        return Err(Error::Invalid("invalid render area".into()));
    }
    Ok(vk::Rect2D {
        offset: vk::Offset2D {
            x: x as i32,
            y: y as i32,
        },
        extent: vk::Extent2D { width, height },
    })
}

fn attachment<T: Copy>(
    texture: &Texture,
    ops: AttachmentOps<T>,
    layout: vk::ImageLayout,
    clear: impl FnOnce(T) -> vk::ClearValue,
) -> vk::RenderingAttachmentInfo<'static> {
    let mut info = vk::RenderingAttachmentInfo::default()
        .image_view(texture.view)
        .image_layout(layout)
        .store_op(match ops.store {
            StoreOp::Store => vk::AttachmentStoreOp::STORE,
            StoreOp::Discard => vk::AttachmentStoreOp::DONT_CARE,
        });
    match ops.load {
        LoadOp::Load => info.load_op(vk::AttachmentLoadOp::LOAD),
        LoadOp::Discard => info.load_op(vk::AttachmentLoadOp::DONT_CARE),
        LoadOp::Clear(value) => {
            info = info.clear_value(clear(value));
            info.load_op(vk::AttachmentLoadOp::CLEAR)
        }
    }
}

fn check_attachment(
    texture: &Texture,
    area: Rect,
    usage: TextureUsage,
    aspects: TextureAspect,
) -> Result<()> {
    if !texture.desc.usage.contains(usage) || !format_aspects(texture.desc.format).contains(aspects)
    {
        return Err(Error::Invalid(
            "invalid rendering attachment usage or format".into(),
        ));
    }
    for axis in 0..2 {
        check_range(
            u64::from(area.origin[axis]),
            u64::from(area.extent[axis]),
            u64::from(texture.desc.extent[axis]),
        )?;
    }
    Ok(())
}

fn counts(range: Range<u32>) -> Result<(u32, u32)> {
    let n = range
        .end
        .checked_sub(range.start)
        .ok_or_else(|| Error::Invalid("draw range is reversed".into()))?;
    Ok((range.start, n))
}

impl VulkanEncoder<'_> {
    pub fn begin_rendering(&mut self, info: &RenderingInfo<'_>) -> Result<()> {
        if self.render_area.is_some()
            || self.queue != QueueType::Graphics
            || info.colors.len() > self.device.properties.limits.max_color_attachments as usize
        {
            return Err(Error::Invalid(
                "cannot begin rendering on this encoder".into(),
            ));
        }
        let area = rect(info.area)?;
        let mut colors = Vec::with_capacity(info.colors.len());
        let textures = &self.device.resources().textures;
        for color in info.colors {
            let texture = textures.get(color.texture)?;
            check_attachment(
                texture,
                info.area,
                TextureUsage::COLOR_ATTACHMENT,
                TextureAspect::COLOR,
            )?;
            colors.push(attachment(
                texture,
                color.ops,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                |value| vk::ClearValue {
                    color: vk::ClearColorValue { float32: value },
                },
            ));
        }
        let mut depth = None;
        let mut stencil = None;
        if let Some(ops) = info.depth_stencil {
            let texture = textures.get(ops.texture)?;
            let layout = if ops.read_only {
                vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL
            } else {
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
            };
            if let Some(ops_depth) = ops.depth {
                check_attachment(
                    texture,
                    info.area,
                    TextureUsage::DEPTH_STENCIL_ATTACHMENT,
                    TextureAspect::DEPTH,
                )?;
                if ops.read_only && matches!(ops_depth.load, LoadOp::Clear(_)) {
                    return Err(Error::Invalid(
                        "cannot clear a read-only depth attachment".into(),
                    ));
                }
                depth = Some(attachment(texture, ops_depth, layout, |depth| {
                    vk::ClearValue {
                        depth_stencil: vk::ClearDepthStencilValue { depth, stencil: 0 },
                    }
                }));
            }
            if let Some(ops_stencil) = ops.stencil {
                check_attachment(
                    texture,
                    info.area,
                    TextureUsage::DEPTH_STENCIL_ATTACHMENT,
                    TextureAspect::STENCIL,
                )?;
                if ops.read_only && matches!(ops_stencil.load, LoadOp::Clear(_)) {
                    return Err(Error::Invalid(
                        "cannot clear a read-only stencil attachment".into(),
                    ));
                }
                stencil = Some(attachment(texture, ops_stencil, layout, |stencil| {
                    vk::ClearValue {
                        depth_stencil: vk::ClearDepthStencilValue {
                            depth: 1.0,
                            stencil,
                        },
                    }
                }));
            }
        }
        let mut native = vk::RenderingInfo::default()
            .render_area(area)
            .layer_count(1)
            .color_attachments(&colors);
        if let Some(depth) = &depth {
            native = native.depth_attachment(depth);
        }
        if let Some(stencil) = &stencil {
            native = native.stencil_attachment(stencil);
        }
        let viewport = vk::Viewport {
            x: area.offset.x as f32,
            y: area.offset.y as f32,
            width: area.extent.width as f32,
            height: area.extent.height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        unsafe {
            self.device.raw.cmd_begin_rendering(self.command, &native);
            self.device
                .raw
                .cmd_set_viewport(self.command, 0, &[viewport]);
            self.device.raw.cmd_set_scissor(self.command, 0, &[area]);
        }
        self.render_area = Some(info.area);
        Ok(())
    }

    pub fn set_scissor(&mut self, scissor: Rect) -> Result<()> {
        if !self.render_area.is_some_and(|area| area.contains(scissor)) {
            return Err(Error::Invalid(
                "scissor must be non-empty and inside the current render area".into(),
            ));
        }
        let native = rect(scissor)?;
        unsafe { self.device.raw.cmd_set_scissor(self.command, 0, &[native]) };
        Ok(())
    }

    pub fn end_rendering(&mut self) -> Result<()> {
        if self.render_area.take().is_none() {
            return Err(Error::Invalid(
                "no dynamic rendering instance is active".into(),
            ));
        }
        unsafe { self.device.raw.cmd_end_rendering(self.command) };
        Ok(())
    }

    pub fn bind_pipeline(&mut self, pipeline: PipelineId) -> Result<()> {
        let state = self.device.retirement.pipelines.get(pipeline)?;
        let slot = match (state.point, self.queue) {
            (vk::PipelineBindPoint::GRAPHICS, QueueType::Graphics) => 0,
            (vk::PipelineBindPoint::COMPUTE, QueueType::Graphics | QueueType::Compute) => 1,
            (vk::PipelineBindPoint::RAY_TRACING_KHR, QueueType::Graphics | QueueType::Compute) => 2,
            _ => {
                return Err(Error::Invalid(
                    "pipeline is incompatible with the command queue".into(),
                ))
            }
        };
        unsafe {
            self.device
                .raw
                .cmd_bind_pipeline(self.command, state.point, state.raw);
            if !self.descriptor_bound[slot] {
                let bindless = self.device.bindless();
                self.device.raw.cmd_bind_descriptor_sets(
                    self.command,
                    state.point,
                    bindless.layout,
                    0,
                    &[bindless.set],
                    &[],
                );
                self.descriptor_bound[slot] = true;
            }
        }
        self.pipeline = Some(pipeline);
        Ok(())
    }

    pub(crate) fn check_pipeline(
        &self,
        point: vk::PipelineBindPoint,
        rendering: bool,
    ) -> Result<()> {
        let pipeline = self
            .pipeline
            .and_then(|id| self.device.retirement.pipelines.get(id).ok());
        if !pipeline.is_some_and(|pipeline| pipeline.point == point)
            || self.render_area.is_some() != rendering
        {
            return Err(Error::Invalid(
                "command requires a compatible pipeline and rendering state".into(),
            ));
        }
        Ok(())
    }

    pub fn push_constants(&mut self, offset: u32, bytes: &[u8]) -> Result<()> {
        if !offset.is_multiple_of(4) || !bytes.len().is_multiple_of(4) {
            return Err(Error::Invalid(
                "push constants require a four-byte aligned range".into(),
            ));
        }
        check_range(
            u64::from(offset),
            bytes.len() as u64,
            u64::from(PUSH_CONSTANT_BYTES),
        )?;
        unsafe {
            self.device.raw.cmd_push_constants(
                self.command,
                self.device.bindless().layout,
                vk::ShaderStageFlags::ALL,
                offset,
                bytes,
            )
        };
        Ok(())
    }

    pub fn bind_index_buffer(&mut self, buffer: BufferSlice, format: IndexFormat) -> Result<()> {
        let native = self.device.resources().buffers.get(buffer.buffer)?;
        let (format, stride) = match format {
            IndexFormat::Uint16 => (vk::IndexType::UINT16, 2),
            IndexFormat::Uint32 => (vk::IndexType::UINT32, 4),
        };
        if self.queue != QueueType::Graphics
            || !native.desc.usage.contains(BufferUsage::INDEX)
            || !buffer.offset.is_multiple_of(stride)
            || !buffer.size.is_multiple_of(stride)
        {
            return Err(Error::Invalid(
                "invalid index buffer usage, queue or alignment".into(),
            ));
        }
        check_range(buffer.offset, buffer.size, native.desc.size)?;
        unsafe {
            self.device
                .raw
                .cmd_bind_index_buffer(self.command, native.raw, buffer.offset, format)
        };
        self.index_count = buffer.size / stride;
        Ok(())
    }

    pub fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) -> Result<()> {
        self.check_pipeline(vk::PipelineBindPoint::GRAPHICS, true)?;
        let (vertex, vertex_count) = counts(vertices)?;
        let (instance, instance_count) = counts(instances)?;
        unsafe {
            self.device
                .raw
                .cmd_draw(self.command, vertex_count, instance_count, vertex, instance)
        };
        Ok(())
    }

    pub fn draw_indexed(
        &mut self,
        indices: Range<u32>,
        vertex_offset: i32,
        instances: Range<u32>,
    ) -> Result<()> {
        self.check_pipeline(vk::PipelineBindPoint::GRAPHICS, true)?;
        if self.index_count == 0 || u64::from(indices.end) > self.index_count {
            return Err(Error::Invalid(
                "index draw exceeds the bound buffer slice".into(),
            ));
        }
        let (index, index_count) = counts(indices)?;
        let (instance, instance_count) = counts(instances)?;
        unsafe {
            self.device.raw.cmd_draw_indexed(
                self.command,
                index_count,
                instance_count,
                index,
                vertex_offset,
                instance,
            )
        };
        Ok(())
    }

    pub fn dispatch(&mut self, groups: [u32; 3]) -> Result<()> {
        self.check_pipeline(vk::PipelineBindPoint::COMPUTE, false)?;
        if groups
            .iter()
            .zip(self.device.properties.limits.max_compute_work_group_count)
            .any(|(&group, limit)| group > limit)
        {
            return Err(Error::Invalid("dispatch exceeds workgroup limits".into()));
        }
        unsafe {
            self.device
                .raw
                .cmd_dispatch(self.command, groups[0], groups[1], groups[2])
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BufferUpload, DeviceOptions, StagingUploader, TextureUpload, ValidationStatus, VulkanDevice,
    };
    use bee_shader::{
        CompiledShader, EntryPoint, ShaderCompileRequest, ShaderCompiler, SlangCompiler,
    };
    use std::{path::Path, time::Duration};

    fn shaders(file: &str, entries: &[EntryPoint<'_>]) -> Vec<CompiledShader> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../bee-shader/tests/fixtures");
        SlangCompiler::default()
            .compile(&ShaderCompileRequest::new(&root.join(file), entries))
            .unwrap()
    }

    #[test]
    #[ignore = "requires slangc and Vulkan 1.3 with synchronization validation"]
    fn samples_depth_stencil_attachment_through_bindless() {
        let mut device = VulkanDevice::new(DeviceOptions {
            validation: true,
            ..Default::default()
        })
        .unwrap();
        let log = device.diagnostics();
        assert_eq!(device.validation_status(), ValidationStatus::Enabled);
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample_depth.slang");
        let shader = SlangCompiler::default()
            .compile(&ShaderCompileRequest::new(
                &source,
                &[EntryPoint {
                    name: "sampleDepth",
                    stage: ShaderStage::Compute,
                }],
            ))
            .unwrap();
        let pipeline =
            unsafe { device.create_pipeline(&PipelineDesc::Compute(shader[0].code())) }.unwrap();
        let texture = device
            .create_texture(&TextureDesc {
                extent: [2, 2],
                mips: 1,
                layers: 1,
                format: Format::D24UnormS8Uint,
                usage: TextureUsage::DEPTH_STENCIL_ATTACHMENT | TextureUsage::SAMPLED,
                location: MemoryLocation::GpuOnly,
            })
            .unwrap();
        let readback = BufferSlice {
            buffer: device
                .create_buffer(&BufferDesc {
                    size: 4,
                    usage: BufferUsage::STORAGE,
                    location: MemoryLocation::GpuToCpu,
                })
                .unwrap(),
            offset: 0,
            size: 4,
        };
        let sampler = device
            .create_sampler(&SamplerDesc {
                min: Filter::Nearest,
                mag: Filter::Nearest,
                mip: Filter::Nearest,
                address: [AddressMode::ClampToEdge; 3],
            })
            .unwrap();
        let constants: Vec<_> = [
            device
                .texture_index(texture, BindlessKind::SampledTexture)
                .unwrap()
                .0,
            device.sampler_index(sampler).unwrap().0,
            device.buffer_index(readback.buffer).unwrap().0,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let depth_write = ResourceState::new(
            PipelineStage::EARLY_DEPTH_STENCIL | PipelineStage::LATE_DEPTH_STENCIL,
            Access::DEPTH_STENCIL_WRITE,
        );
        let attachment = TextureBarrier {
            texture,
            range: TextureRange {
                aspects: TextureAspect::DEPTH | TextureAspect::STENCIL,
                mips: 0..1,
                layers: 0..1,
            },
            before: ResourceState::default(),
            after: depth_write,
            old_layout: TextureLayout::Undefined,
            new_layout: TextureLayout::DepthStencilAttachment,
            queue_transfer: None,
        };
        let mut commands = unsafe { device.begin_commands(QueueType::Graphics, 0) }.unwrap();
        commands
            .barriers(&BarrierBatch {
                textures: std::slice::from_ref(&attachment),
                ..Default::default()
            })
            .unwrap();
        commands
            .begin_rendering(&RenderingInfo {
                area: Rect {
                    origin: [0, 0],
                    extent: [2, 2],
                },
                colors: &[],
                depth_stencil: Some(DepthStencilAttachment {
                    texture,
                    depth: Some(AttachmentOps {
                        load: LoadOp::Clear(0.375),
                        store: StoreOp::Store,
                    }),
                    stencil: Some(AttachmentOps {
                        load: LoadOp::Clear(19),
                        store: StoreOp::Store,
                    }),
                    read_only: false,
                }),
            })
            .unwrap();
        commands.end_rendering().unwrap();
        commands
            .barriers(&BarrierBatch {
                textures: &[TextureBarrier {
                    before: depth_write,
                    after: ResourceState::new(PipelineStage::COMPUTE_SHADER, Access::SAMPLED_READ),
                    old_layout: TextureLayout::DepthStencilAttachment,
                    new_layout: TextureLayout::ShaderReadOnly,
                    ..attachment
                }],
                ..Default::default()
            })
            .unwrap();
        commands.bind_pipeline(pipeline).unwrap();
        commands.push_constants(0, &constants).unwrap();
        commands.dispatch([1, 1, 1]).unwrap();
        commands
            .barriers(&BarrierBatch {
                buffers: &[BufferBarrier {
                    buffer: readback,
                    before: ResourceState::new(
                        PipelineStage::COMPUTE_SHADER,
                        Access::STORAGE_WRITE,
                    ),
                    after: ResourceState::new(PipelineStage::HOST, Access::HOST_READ),
                    queue_transfer: None,
                }],
                ..Default::default()
            })
            .unwrap();
        commands.submit(&SubmitInfo::default()).unwrap();
        device.wait_idle().unwrap();
        let mut bytes = [0; 4];
        unsafe { device.read_buffer(readback, &mut bytes) }.unwrap();
        let depth = f32::from_le_bytes(bytes);
        assert!((depth - 0.375).abs() < 1.0e-6, "sampled depth: {depth}");
        device.destroy_texture(texture).unwrap();
        drop(device);
        assert_eq!(log.error_count(), 0, "{:?}", log.messages());
    }

    #[test]
    #[ignore = "requires slangc and Vulkan 1.3 with synchronization validation"]
    fn compute_feeds_indexed_dynamic_rendering_and_frame_slots_reuse_objects() {
        let mut device = VulkanDevice::new(DeviceOptions {
            validation: true,
            ray_tracing: false,
            ..Default::default()
        })
        .unwrap();
        let log = device.diagnostics();
        assert_eq!(device.validation_status(), ValidationStatus::Enabled);
        assert!(matches!(
            device.capabilities().ray_tracing,
            RayTracingSupport::Unavailable(_)
        ));
        let compute_shader = shaders(
            "compute.slang",
            &[EntryPoint {
                name: "writeValue",
                stage: ShaderStage::Compute,
            }],
        );
        let compute =
            unsafe { device.create_pipeline(&PipelineDesc::Compute(compute_shader[0].code())) }
                .unwrap();
        let graphics_shaders = shaders(
            "bindless_graphics.slang",
            &[
                EntryPoint {
                    name: "vertexMain",
                    stage: ShaderStage::Vertex,
                },
                EntryPoint {
                    name: "fragmentMain",
                    stage: ShaderStage::Fragment,
                },
            ],
        );
        let graphics = unsafe {
            device.create_pipeline(&PipelineDesc::Graphics(GraphicsPipelineDesc {
                vertex: graphics_shaders[0].code(),
                fragment: graphics_shaders[1].code(),
                colors: &[ColorTarget {
                    format: Format::Rgba8Unorm,
                    blend: BlendMode::Premultiplied,
                }],
                depth: None,
                cull_mode: CullMode::default(),
                front_face: FrontFace::default(),
            }))
        }
        .unwrap();
        let mut buffer = |size, usage, location| {
            device
                .create_buffer(&BufferDesc {
                    size,
                    usage,
                    location,
                })
                .unwrap()
        };
        let vertices = buffer(
            48,
            BufferUsage::COPY_DST | BufferUsage::STORAGE,
            MemoryLocation::GpuOnly,
        );
        let index = buffer(
            12,
            BufferUsage::COPY_DST | BufferUsage::INDEX,
            MemoryLocation::GpuOnly,
        );
        let readback = buffer(64, BufferUsage::COPY_DST, MemoryLocation::GpuToCpu);
        let mut texture = |extent, usage| {
            device
                .create_texture(&TextureDesc {
                    extent,
                    mips: 1,
                    layers: 1,
                    format: Format::Rgba8Unorm,
                    usage,
                    location: MemoryLocation::GpuOnly,
                })
                .unwrap()
        };
        let output = texture(
            [4, 4],
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
        );
        let sampled = texture([1, 1], TextureUsage::COPY_DST | TextureUsage::SAMPLED);
        let sampler = device
            .create_sampler(&SamplerDesc {
                min: Filter::Nearest,
                mag: Filter::Nearest,
                mip: Filter::Nearest,
                address: [AddressMode::ClampToEdge; 3],
            })
            .unwrap();
        let vertex_index = device.buffer_index(vertices).unwrap().0;
        let sampled_index = device
            .texture_index(sampled, BindlessKind::SampledTexture)
            .unwrap()
            .0;
        let sampler_index = device.sampler_index(sampler).unwrap().0;
        let timeline = device.create_timeline(0).unwrap();
        let timestamps = device.create_timestamp_pool(2).unwrap().unwrap();
        let separate_compute = device.capabilities().queues.compute.group
            != device.capabilities().queues.graphics.group;
        let baseline = device.object_counts();
        let vertex_bytes = [
            0.9_f32, -1.0, 0.0, 0.0, 3.0, -1.0, 0.0, 0.0, -1.0, 3.0, 0.0, 0.0,
        ]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
        let vertex_slice = BufferSlice {
            buffer: vertices,
            offset: 0,
            size: 48,
        };
        let index_slice = BufferSlice {
            buffer: index,
            offset: 0,
            size: 12,
        };
        let compute_write =
            ResourceState::new(PipelineStage::COMPUTE_SHADER, Access::STORAGE_WRITE);
        let vertex_read = ResourceState::new(PipelineStage::VERTEX_SHADER, Access::STORAGE_READ);
        let ownership = BufferBarrier {
            buffer: vertex_slice,
            before: compute_write,
            after: vertex_read,
            queue_transfer: separate_compute.then_some(QueueTransfer {
                source: QueueType::Compute,
                destination: QueueType::Graphics,
            }),
        };
        let mut commands = unsafe { device.begin_commands(QueueType::Compute, 0) }.unwrap();
        StagingUploader {
            data: &vertex_bytes,
            buffers: &[BufferUpload {
                source_offset: 0,
                destination: vertex_slice,
                after: compute_write,
            }],
            textures: &[],
        }
        .record(&mut commands)
        .unwrap();
        commands.bind_pipeline(compute).unwrap();
        let constants = [vertex_index, (-1.0_f32).to_bits()]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        commands.push_constants(0, &constants).unwrap();
        commands.dispatch([1, 1, 1]).unwrap();
        if separate_compute {
            commands
                .barriers(&BarrierBatch {
                    buffers: &[ownership],
                    ..Default::default()
                })
                .unwrap();
        }
        commands
            .submit(&SubmitInfo {
                signal_timelines: &[(timeline, 1, PipelineStage::ALL_COMMANDS)],
                ..Default::default()
            })
            .unwrap();

        let color_state = ResourceState::new(PipelineStage::COLOR_OUTPUT, Access::COLOR_ATTACHMENT);
        let copy_state = ResourceState::new(PipelineStage::COPY, Access::COPY_READ);
        let area = Rect {
            origin: [0, 0],
            extent: [4, 4],
        };
        let output_barrier = TextureBarrier {
            texture: output,
            range: TextureRange {
                aspects: TextureAspect::COLOR,
                mips: 0..1,
                layers: 0..1,
            },
            before: ResourceState::default(),
            after: color_state,
            old_layout: TextureLayout::Undefined,
            new_layout: TextureLayout::ColorAttachment,
            queue_transfer: None,
        };
        let constants = [vertex_index, sampled_index, sampler_index]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        let index_and_pixel = [0, 1, 2, u32::from_le_bytes([0, 64, 0, 128])]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        for frame in 0..4 {
            let mut commands =
                unsafe { device.begin_commands(QueueType::Graphics, frame % 2) }.unwrap();
            if frame == 0 {
                commands
                    .barriers(&BarrierBatch {
                        buffers: &[ownership],
                        ..Default::default()
                    })
                    .unwrap();
                StagingUploader {
                    data: &index_and_pixel,
                    buffers: &[BufferUpload {
                        source_offset: 0,
                        destination: index_slice,
                        after: ResourceState::new(PipelineStage::INDEX_INPUT, Access::INDEX_READ),
                    }],
                    textures: &[TextureUpload {
                        destination: sampled,
                        copy: BufferTextureCopy {
                            buffer_offset: 12,
                            aspect: TextureAspect::COLOR,
                            mip: 0,
                            layer: 0,
                            area: Rect {
                                origin: [0, 0],
                                extent: [1, 1],
                            },
                        },
                        after: ResourceState::new(
                            PipelineStage::FRAGMENT_SHADER,
                            Access::SAMPLED_READ,
                        ),
                        layout: TextureLayout::ShaderReadOnly,
                    }],
                }
                .record(&mut commands)
                .unwrap();
            }
            let transition = if frame == 0 {
                output_barrier.clone()
            } else {
                TextureBarrier {
                    before: color_state,
                    old_layout: TextureLayout::ColorAttachment,
                    ..output_barrier.clone()
                }
            };
            commands
                .barriers(&BarrierBatch {
                    textures: &[transition],
                    ..Default::default()
                })
                .unwrap();
            if frame == 3 {
                commands.reset_timestamps(timestamps, 0..2).unwrap();
                commands
                    .write_timestamp(timestamps, 0, PipelineStage::ALL_COMMANDS)
                    .unwrap();
            }
            assert!(matches!(commands.set_scissor(area), Err(Error::Invalid(_))));
            commands
                .begin_rendering(&RenderingInfo {
                    area,
                    colors: &[ColorAttachment {
                        texture: output,
                        ops: AttachmentOps {
                            load: if frame == 0 {
                                LoadOp::Clear([0.25, 0.0, 0.5, 1.0])
                            } else {
                                LoadOp::Load
                            },
                            store: StoreOp::Store,
                        },
                    }],
                    depth_stencil: None,
                })
                .unwrap();
            commands.bind_pipeline(graphics).unwrap();
            commands
                .bind_index_buffer(index_slice, IndexFormat::Uint32)
                .unwrap();
            commands.push_constants(0, &constants).unwrap();
            assert!(matches!(
                commands.set_scissor(Rect {
                    origin: [3, 0],
                    extent: [2, 1],
                }),
                Err(Error::Invalid(_))
            ));
            for origin in [[0, 0], [1, 1]] {
                commands
                    .set_scissor(Rect {
                        origin,
                        extent: [2, 2],
                    })
                    .unwrap();
                commands.draw_indexed(0..3, 0, 0..1).unwrap();
            }
            commands.end_rendering().unwrap();
            if frame == 3 {
                commands
                    .write_timestamp(timestamps, 1, PipelineStage::ALL_COMMANDS)
                    .unwrap();
                commands
                    .barriers(&BarrierBatch {
                        textures: &[TextureBarrier {
                            before: color_state,
                            after: copy_state,
                            old_layout: TextureLayout::ColorAttachment,
                            new_layout: TextureLayout::CopySource,
                            ..output_barrier.clone()
                        }],
                        ..Default::default()
                    })
                    .unwrap();
                commands
                    .copy_texture_to_buffer(
                        output,
                        readback,
                        BufferTextureCopy {
                            buffer_offset: 0,
                            aspect: TextureAspect::COLOR,
                            mip: 0,
                            layer: 0,
                            area,
                        },
                    )
                    .unwrap();
                commands
                    .barriers(&BarrierBatch {
                        buffers: &[BufferBarrier {
                            buffer: BufferSlice {
                                buffer: readback,
                                offset: 0,
                                size: 64,
                            },
                            before: ResourceState::new(PipelineStage::COPY, Access::COPY_WRITE),
                            after: ResourceState::new(PipelineStage::HOST, Access::HOST_READ),
                            queue_transfer: None,
                        }],
                        ..Default::default()
                    })
                    .unwrap();
            }
            let wait = [(timeline, 1, PipelineStage::ALL_COMMANDS)];
            commands
                .submit(&SubmitInfo {
                    wait_timelines: if frame == 0 { &wait } else { &[] },
                    signal_timelines: &[(
                        timeline,
                        u64::from(frame) + 2,
                        PipelineStage::ALL_COMMANDS,
                    )],
                })
                .unwrap();
            assert_eq!(device.object_counts(), baseline);
        }
        device
            .wait_timeline(timeline, 5, Duration::from_secs(5))
            .unwrap();
        assert!(
            device
                .timestamp_duration(timestamps, QueueType::Graphics, 0, 1)
                .unwrap()
                .unwrap()
                > Duration::ZERO
        );
        let mut result = [0; 64];
        unsafe {
            device.read_buffer(
                BufferSlice {
                    buffer: readback,
                    offset: 0,
                    size: 64,
                },
                &mut result,
            )
        }
        .unwrap();
        for (index, pixel) in result.chunks_exact(4).enumerate() {
            let (x, y) = (index % 4, index / 4);
            let draws = 4 * (i32::from(x < 2 && y < 2)
                + i32::from((1..3).contains(&x) && (1..3).contains(&y)));
            let background = (127.0_f32 / 255.0).powi(draws);
            let expected = [
                (64.0 * background).round() as u8,
                (127.5 * (1.0 - background)).round() as u8,
                (128.0 * background).round() as u8,
                255,
            ];
            assert!(
                pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                "pixel ({x}, {y}) is {pixel:?}, expected {expected:?}"
            );
        }
        drop(device);
        assert_eq!(log.error_count(), 0, "{:?}", log.messages());
    }
}
