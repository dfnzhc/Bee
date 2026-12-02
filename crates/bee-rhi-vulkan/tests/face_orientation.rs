use bee_rhi::*;
use bee_rhi_vulkan::{
    BufferUpload, DeviceOptions, StagingUploader, ValidationStatus, VulkanDevice,
};
use bee_shader::{EntryPoint, ShaderCompileRequest, ShaderCompiler, SlangCompiler};
use std::path::Path;

#[test]
#[ignore = "requires slangc and Vulkan hardware ray tracing with synchronization validation"]
fn raster_and_ray_tracing_agree_on_front_back_and_mirrored_faces() {
    let mut device = VulkanDevice::new(DeviceOptions {
        validation: true,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(device.validation_status(), ValidationStatus::Enabled);
    assert_eq!(
        device.capabilities().ray_tracing,
        RayTracingSupport::Available
    );
    let diagnostics = device.diagnostics();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/face_orientation.slang");
    let entries = [
        ("vertexMain", ShaderStage::Vertex),
        ("fragmentMain", ShaderStage::Fragment),
        ("rayMain", ShaderStage::RayGeneration),
        ("missMain", ShaderStage::Miss),
        ("hitMain", ShaderStage::ClosestHit),
    ]
    .map(|(name, stage)| EntryPoint { name, stage });
    let shaders = SlangCompiler::default()
        .compile(&ShaderCompileRequest::new(&source, &entries))
        .unwrap();

    // 每个实例从正反两侧各测试一次。最后一个用例显式指定局部顺时针。
    use FrontFace::{Clockwise, CounterClockwise};
    let cases = [
        (1.0, true, CounterClockwise),
        (1.0, false, CounterClockwise),
        (-1.0, true, CounterClockwise),
        (-1.0, false, CounterClockwise),
        (1.0, true, Clockwise),
    ];
    let area = Rect {
        origin: [0, 0],
        extent: [2 * cases.len() as u32, 1],
    };
    let mut graphics = Vec::new();
    for (scale_x, cull, front_face) in cases {
        graphics.push(
            unsafe {
                device.create_pipeline(&PipelineDesc::Graphics(GraphicsPipelineDesc {
                    vertex: shaders[0].code(),
                    fragment: shaders[1].code(),
                    colors: &[ColorTarget {
                        format: Format::Rgba32Float,
                        blend: BlendMode::None,
                    }],
                    depth: None,
                    cull_mode: if cull { CullMode::Back } else { CullMode::None },
                    front_face: if scale_x < 0.0 { Clockwise } else { front_face },
                }))
            }
            .unwrap(),
        );
    }
    let ray_pipeline = unsafe {
        device.create_pipeline(&PipelineDesc::RayTracing(RayTracingPipelineDesc {
            ray_gen: shaders[2].code(),
            miss: &[shaders[3].code()],
            hit_groups: &[HitGroup {
                closest_hit: Some(shaders[4].code()),
                any_hit: None,
                intersection: None,
            }],
            callable: &[],
            max_recursion_depth: 1,
        }))
    }
    .unwrap();

    let vertices = make_buffer(
        &mut device,
        36,
        BufferUsage::ACCELERATION_INPUT | BufferUsage::COPY_DST,
        MemoryLocation::GpuOnly,
    );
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
        allow_update: false,
    };
    let blas_sizes = device.blas_sizes(&blas_desc).unwrap();
    let blas = device.create_blas(blas_sizes.structure).unwrap();
    let instances: Vec<_> = cases
        .into_iter()
        .enumerate()
        .map(
            |(i, (scale_x, cull_back_faces, front_face))| AccelerationInstance {
                blas,
                transform: [
                    [scale_x, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                ],
                custom_index: i as u32,
                mask: 1 << i,
                hit_group_offset: 0,
                front_face,
                cull_back_faces,
            },
        )
        .collect();
    let instance_bytes = device.encode_instances(&instances).unwrap();
    assert_eq!(
        instance_bytes
            .chunks_exact(64)
            .map(|record| record[55])
            .collect::<Vec<_>>(),
        [0, 1, 0, 1, 2]
    );
    let tlas_desc = TlasDesc {
        instances: make_buffer(
            &mut device,
            instance_bytes.len() as u64,
            BufferUsage::ACCELERATION_INPUT | BufferUsage::COPY_DST,
            MemoryLocation::GpuOnly,
        ),
        instance_count: instances.len() as u32,
        allow_update: false,
    };
    let tlas_sizes = device.tlas_sizes(tlas_desc.instance_count, false).unwrap();
    let tlas = device.create_tlas(tlas_sizes.structure).unwrap();
    let scratch = make_buffer(
        &mut device,
        blas_sizes.build_scratch.max(tlas_sizes.build_scratch),
        BufferUsage::ACCELERATION_SCRATCH,
        MemoryLocation::GpuOnly,
    );
    let texture_desc = TextureDesc {
        extent: area.extent,
        mips: 1,
        layers: 1,
        format: Format::Rgba32Float,
        usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
        location: MemoryLocation::GpuOnly,
    };
    let raster_image = device.create_texture(&texture_desc).unwrap();
    let ray_image = device
        .create_texture(&TextureDesc {
            usage: TextureUsage::STORAGE | TextureUsage::COPY_SRC,
            ..texture_desc
        })
        .unwrap();
    let image_bytes = u64::from(area.extent[0]) * 16;
    let readback = make_buffer(
        &mut device,
        image_bytes * 2,
        BufferUsage::COPY_DST,
        MemoryLocation::GpuToCpu,
    );
    let ray_constants = [
        device.tlas_index(tlas).unwrap().0,
        device
            .texture_index(ray_image, BindlessKind::StorageTexture)
            .unwrap()
            .0,
    ];
    let data: Vec<_> = [-0.8_f32, -0.8, 0.0, 0.8, -0.8, 0.0, 0.0, 0.8, 0.0]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .chain(instance_bytes)
        .collect();
    let build = PipelineStage::ACCELERATION_BUILD;
    let input = ResourceState::new(build, Access::SHADER_READ);
    let build_write = ResourceState::new(build, Access::ACCELERATION_WRITE);
    let color_write = ResourceState::new(PipelineStage::COLOR_OUTPUT, Access::COLOR_ATTACHMENT);
    let ray_write = ResourceState::new(PipelineStage::RAY_TRACING_SHADER, Access::STORAGE_WRITE);
    let targets = [
        (raster_image, color_write, TextureLayout::ColorAttachment),
        (ray_image, ray_write, TextureLayout::General),
    ];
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
    encoder
        .barriers(&BarrierBatch {
            memory: &[MemoryBarrier {
                before: build_write,
                after: ResourceState::new(
                    build,
                    Access::ACCELERATION_READ | Access::ACCELERATION_WRITE,
                ),
            }],
            ..Default::default()
        })
        .unwrap();
    encoder.build_tlas(tlas, &tlas_desc, scratch).unwrap();

    let range = TextureRange {
        aspects: TextureAspect::COLOR,
        mips: 0..1,
        layers: 0..1,
    };
    encoder
        .barriers(&BarrierBatch {
            memory: &[MemoryBarrier {
                before: build_write,
                after: ResourceState::new(
                    PipelineStage::RAY_TRACING_SHADER,
                    Access::ACCELERATION_READ,
                ),
            }],
            textures: &targets.map(|(texture, after, new_layout)| TextureBarrier {
                texture,
                range: range.clone(),
                before: ResourceState::default(),
                after,
                old_layout: TextureLayout::Undefined,
                new_layout,
                queue_transfer: None,
            }),
            ..Default::default()
        })
        .unwrap();
    encoder
        .begin_rendering(&RenderingInfo {
            area,
            colors: &[ColorAttachment {
                texture: raster_image,
                ops: AttachmentOps {
                    load: LoadOp::Clear([0.0; 4]),
                    store: StoreOp::Store,
                },
            }],
            depth_stencil: None,
        })
        .unwrap();
    for tile in 0..area.extent[0] {
        encoder
            .bind_pipeline(graphics[(tile / 2) as usize])
            .unwrap();
        encoder.push_constants(0, &constants([0, 0, tile])).unwrap();
        encoder.draw(0..3, 0..1).unwrap();
    }
    encoder.end_rendering().unwrap();
    encoder.bind_pipeline(ray_pipeline).unwrap();
    encoder
        .push_constants(0, &constants([ray_constants[0], ray_constants[1], 0]))
        .unwrap();
    encoder.trace_rays([area.extent[0], 1, 1]).unwrap();

    encoder
        .barriers(&BarrierBatch {
            textures: &targets.map(|(texture, before, old_layout)| TextureBarrier {
                texture,
                range: range.clone(),
                before,
                after: ResourceState::new(PipelineStage::COPY, Access::COPY_READ),
                old_layout,
                new_layout: TextureLayout::CopySource,
                queue_transfer: None,
            }),
            ..Default::default()
        })
        .unwrap();
    for (i, (image, _, _)) in targets.into_iter().enumerate() {
        encoder
            .copy_texture_to_buffer(
                image,
                readback.buffer,
                BufferTextureCopy {
                    buffer_offset: i as u64 * image_bytes,
                    aspect: TextureAspect::COLOR,
                    mip: 0,
                    layer: 0,
                    area,
                },
            )
            .unwrap();
    }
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
    let mut pixels = vec![0; readback.size as usize];
    unsafe { device.read_buffer(readback, &mut pixels) }.unwrap();
    drop(device);
    assert_eq!(diagnostics.error_count(), 0, "{:?}", diagnostics.messages());

    let (raster, ray) = pixels.split_at(image_bytes as usize);
    let decode = |bytes: &[u8]| {
        bytes
            .chunks_exact(16)
            .map(|p| {
                std::array::from_fn(|i| f32::from_le_bytes(p[i * 4..i * 4 + 4].try_into().unwrap()))
            })
            .collect::<Vec<[f32; 4]>>()
    };
    let front = [1.0, 0.0, 0.0, 1.0];
    let back = [0.0, 1.0, 0.0, 1.0];
    let miss = [0.0; 4];
    let expected = [
        front, miss, front, back, front, miss, front, back, miss, front,
    ];
    assert_eq!(decode(raster), expected, "raster");
    assert_eq!(decode(ray), expected, "ray tracing");
}

fn make_buffer(
    device: &mut VulkanDevice,
    size: u64,
    usage: BufferUsage,
    location: MemoryLocation,
) -> BufferSlice {
    BufferSlice {
        buffer: device
            .create_buffer(&BufferDesc {
                size,
                usage,
                location,
            })
            .unwrap(),
        offset: 0,
        size,
    }
}

fn constants(words: [u32; 3]) -> [u8; 12] {
    let [a, b, c] = words.map(u32::to_le_bytes);
    [
        a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3], c[0], c[1], c[2], c[3],
    ]
}
