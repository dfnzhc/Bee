use super::*;
use crate::{BufferAccess, PassId, RgBuffer, TextureAccess};
use bee_rhi_vulkan::{DeviceOptions, ValidationStatus, VulkanDevice};
use bee_shader::{EntryPoint, Optimization, ShaderCompileRequest, ShaderCompiler, SlangCompiler};
use std::path::Path;

const COMPUTE: PipelineStage = PipelineStage::COMPUTE_SHADER;
const HOST_READ: ResourceState = ResourceState::new(PipelineStage::HOST, Access::HOST_READ);

struct Pipelines {
    write: PipelineId,
    add: PipelineId,
    sample: PipelineId,
    draw: PipelineId,
}

impl Pipelines {
    fn new(device: &mut VulkanDevice) -> Self {
        use ShaderStage::*;
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/graph.slang");
        let compiler = SlangCompiler::default();
        let compute_entries = [
            EntryPoint {
                name: "writeValue",
                stage: Compute,
            },
            EntryPoint {
                name: "addValue",
                stage: Compute,
            },
            EntryPoint {
                name: "sampleDepth",
                stage: Compute,
            },
        ];
        let draw_entries = [
            EntryPoint {
                name: "vertexMain",
                stage: Vertex,
            },
            EntryPoint {
                name: "fragmentMain",
                stage: Fragment,
            },
        ];
        let shaders = compiler
            .compile(&ShaderCompileRequest {
                defines: &[("BEE_WRITABLE_BUFFERS", "1")],
                optimization: Optimization::O2,
                ..ShaderCompileRequest::new(&source, &compute_entries)
            })
            .unwrap();
        let mut compute = |index: usize| unsafe {
            device
                .create_pipeline(&PipelineDesc::Compute(shaders[index].code()))
                .unwrap()
        };
        let (write, add, sample) = (compute(0), compute(1), compute(2));
        let shaders = compiler
            .compile(&ShaderCompileRequest {
                optimization: Optimization::O2,
                ..ShaderCompileRequest::new(&source, &draw_entries)
            })
            .unwrap();
        let draw = unsafe {
            device
                .create_pipeline(&PipelineDesc::Graphics(GraphicsPipelineDesc {
                    vertex: shaders[0].code(),
                    fragment: shaders[1].code(),
                    colors: &[ColorTarget {
                        format: Format::Rgba8Unorm,
                        blend: BlendMode::None,
                    }],
                    depth: None,
                    cull_mode: CullMode::default(),
                    front_face: FrontFace::default(),
                }))
                .unwrap()
        };
        Self {
            write,
            add,
            sample,
            draw,
        }
    }
}

#[derive(Clone, Copy)]
struct Output {
    id: BufferId,
    desc: BufferDesc,
}

impl Output {
    fn new(device: &mut VulkanDevice, usage: BufferUsage) -> Self {
        let desc = BufferDesc {
            size: 4,
            usage,
            location: MemoryLocation::GpuToCpu,
        };
        Self {
            id: device.create_buffer(&desc).unwrap(),
            desc,
        }
    }

    fn read(self, device: &VulkanDevice) -> [u8; 4] {
        let mut value = [0; 4];
        unsafe {
            device.read_buffer(
                BufferSlice {
                    buffer: self.id,
                    offset: 0,
                    size: 4,
                },
                &mut value,
            )
        }
        .unwrap();
        value
    }

    fn export(
        self,
        graph: &mut GraphBuilder<'_>,
        pass: PassId,
        name: &str,
        access: BufferAccess,
    ) -> RgBuffer {
        let external = graph
            .import_buffer(name, self.desc, self.id, HOST_READ)
            .unwrap();
        let result = graph.write_buffer(pass, external, access).unwrap();
        graph.export_buffer(result, HOST_READ).unwrap();
        result
    }
}

struct Outputs {
    compute: Output,
    fragment: Output,
    overwrite: Output,
    depth: Output,
    history: Output,
}

impl Outputs {
    fn new(device: &mut VulkanDevice) -> Self {
        Self {
            compute: Output::new(device, BufferUsage::STORAGE),
            fragment: Output::new(device, BufferUsage::COPY_DST),
            overwrite: Output::new(device, BufferUsage::STORAGE),
            depth: Output::new(device, BufferUsage::STORAGE),
            history: Output::new(device, BufferUsage::STORAGE),
        }
    }

    fn check(&self, device: &VulkanDevice, accumulated: u32) {
        assert_eq!(u32::from_le_bytes(self.compute.read(device)), 19);
        assert_eq!(self.fragment.read(device), [19, 0, 0, 255]);
        assert_eq!(u32::from_le_bytes(self.overwrite.read(device)), 41);
        assert_eq!(u32::from_le_bytes(self.history.read(device)), accumulated);
        let depth = f32::from_le_bytes(self.depth.read(device));
        assert!((depth - 0.375).abs() < 1e-6, "sampled depth: {depth}");
    }
}

fn constants(words: [u32; 3]) -> [u8; 12] {
    let mut bytes = [0; 12];
    for (chunk, word) in bytes.chunks_exact_mut(4).zip(words) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

fn compute(
    graph: &mut GraphBuilder<'_>,
    pass: PassId,
    pipeline: PipelineId,
    source: Option<RgBuffer>,
    destination: RgBuffer,
    value: u32,
) {
    graph
        .set_recording(pass, move |encoder, resources| {
            let source = source
                .map(|buffer| resources.buffer_index(buffer))
                .transpose()?
                .map_or(0, |index| index.0);
            let destination = resources.buffer_index(destination)?.0;
            encoder.bind_pipeline(pipeline)?;
            encoder.push_constants(0, &constants([source, destination, value]))?;
            encoder.dispatch([1; 3])?;
            Ok(())
        })
        .unwrap();
}

fn buffer(size: u64) -> BufferDesc {
    BufferDesc {
        size,
        usage: BufferUsage::STORAGE,
        location: MemoryLocation::GpuOnly,
    }
}

fn texture(format: Format) -> TextureDesc {
    TextureDesc {
        extent: [1; 2],
        mips: 1,
        layers: 1,
        format,
        usage: TextureUsage::empty(),
        location: MemoryLocation::GpuOnly,
    }
}

fn make_graph(
    p: &Pipelines,
    out: &Outputs,
    sampler: BindlessIndex,
    reset: bool,
) -> (GraphBuilder<'static>, usize, usize) {
    let mut graph = GraphBuilder::new();
    let gfx = QueueType::Graphics;
    let data = graph.buffer("SSA data", buffer(4));
    let init = graph.add_pass("Initialize", gfx, false);
    let first = graph
        .write_buffer(init, data, BufferAccess::StorageWrite(COMPUTE))
        .unwrap();
    compute(&mut graph, init, p.write, None, first, 7);

    let increment = graph.add_pass("Async increment", QueueType::Compute, false);
    let second = graph
        .write_buffer(increment, first, BufferAccess::StorageReadWrite(COMPUTE))
        .unwrap();
    compute(&mut graph, increment, p.add, Some(first), second, 12);

    let read_compute = graph.add_pass("Compute reader", gfx, false);
    graph
        .read_buffer(read_compute, second, BufferAccess::StorageRead(COMPUTE))
        .unwrap();
    let result = out.compute.export(
        &mut graph,
        read_compute,
        "Compute value",
        BufferAccess::StorageWrite(COMPUTE),
    );
    compute(&mut graph, read_compute, p.add, Some(second), result, 0);

    let area = Rect {
        origin: [0; 2],
        extent: [1; 2],
    };
    let read_fragment = graph.add_pass("Fragment reader", gfx, false);
    graph
        .read_buffer(
            read_fragment,
            second,
            BufferAccess::StorageRead(PipelineStage::FRAGMENT_SHADER),
        )
        .unwrap();
    let color = graph.texture("Fragment result", texture(Format::Rgba8Unorm));
    let clear = LoadOp::Clear([0.0; 4]);
    let color = graph
        .write_texture(
            read_fragment,
            color,
            TextureAccess::ColorAttachment {
                load: clear,
                blend: false,
            },
        )
        .unwrap();
    let draw = p.draw;
    graph
        .set_recording(read_fragment, move |encoder, resources| {
            let (texture, _) = resources.texture(color)?;
            encoder.begin_rendering(&RenderingInfo {
                area,
                colors: &[ColorAttachment {
                    texture,
                    ops: AttachmentOps {
                        load: clear,
                        store: StoreOp::Store,
                    },
                }],
                depth_stencil: None,
            })?;
            encoder.bind_pipeline(draw)?;
            encoder.push_constants(0, &constants([resources.buffer_index(second)?.0, 0, 0]))?;
            encoder.draw(0..3, 0..1)?;
            encoder.end_rendering()?;
            Ok(())
        })
        .unwrap();

    let overwrite = graph.add_pass("Overwrite after readers", gfx, false);
    let third = graph
        .write_buffer(overwrite, second, BufferAccess::StorageWrite(COMPUTE))
        .unwrap();
    compute(&mut graph, overwrite, p.write, None, third, 41);
    let read_after = graph.add_pass("Read overwrite", gfx, false);
    graph
        .read_buffer(read_after, third, BufferAccess::StorageRead(COMPUTE))
        .unwrap();
    let result = out.overwrite.export(
        &mut graph,
        read_after,
        "Overwrite value",
        BufferAccess::StorageWrite(COMPUTE),
    );
    compute(&mut graph, read_after, p.add, Some(third), result, 0);

    let copy = graph.add_pass("Read fragment color", gfx, false);
    graph
        .read_texture(copy, color, TextureAccess::CopySource)
        .unwrap();
    let result = out.fragment.export(
        &mut graph,
        copy,
        "Fragment color",
        BufferAccess::CopyDestination,
    );
    graph
        .set_recording(copy, move |encoder, resources| {
            let (texture, _) = resources.texture(color)?;
            encoder.copy_texture_to_buffer(
                texture,
                resources.buffer(result)?.buffer,
                BufferTextureCopy {
                    buffer_offset: 0,
                    aspect: TextureAspect::COLOR,
                    mip: 0,
                    layer: 0,
                    area,
                },
            )?;
            Ok(())
        })
        .unwrap();

    let scratch = graph.buffer("Short-lived buffer", buffer(4096));
    let write_scratch = graph.add_pass("Write alias buffer", gfx, true);
    graph.depends_on(write_scratch, copy).unwrap();
    graph.depends_on(write_scratch, read_after).unwrap();
    let scratch = graph
        .write_buffer(write_scratch, scratch, BufferAccess::StorageWrite(COMPUTE))
        .unwrap();
    compute(&mut graph, write_scratch, p.write, None, scratch, 9);

    let depth = graph.texture("Depth stencil", texture(Format::D24UnormS8Uint));
    let depth_clear = graph.add_pass("Clear depth and stencil", gfx, false);
    graph.depends_on(depth_clear, write_scratch).unwrap();
    let depth = graph
        .write_texture(
            depth_clear,
            depth,
            TextureAccess::DepthStencilWrite {
                load: false,
                test: false,
            },
        )
        .unwrap();
    graph
        .set_recording(depth_clear, move |encoder, resources| {
            let (texture, _) = resources.texture(depth)?;
            encoder.begin_rendering(&RenderingInfo {
                area,
                colors: &[],
                depth_stencil: Some(DepthStencilAttachment {
                    texture,
                    depth: Some(AttachmentOps {
                        load: LoadOp::Clear(0.375),
                        store: StoreOp::Store,
                    }),
                    stencil: Some(AttachmentOps {
                        load: LoadOp::Clear(17),
                        store: StoreOp::Store,
                    }),
                    read_only: false,
                }),
            })?;
            encoder.end_rendering()?;
            Ok(())
        })
        .unwrap();
    let depth_sample = graph.add_pass("Sample aliased depth", gfx, false);
    graph
        .read_texture(depth_sample, depth, TextureAccess::Sampled(COMPUTE))
        .unwrap();
    let depth_value = out.depth.export(
        &mut graph,
        depth_sample,
        "Depth value",
        BufferAccess::StorageWrite(COMPUTE),
    );
    let pipeline = p.sample;
    graph
        .set_recording(depth_sample, move |encoder, resources| {
            let source = resources
                .texture_index(depth, BindlessKind::SampledTexture)?
                .0;
            let destination = resources.buffer_index(depth_value)?.0;
            encoder.bind_pipeline(pipeline)?;
            encoder.push_constants(0, &constants([source, destination, sampler.0]))?;
            encoder.dispatch([1; 3])?;
            Ok(())
        })
        .unwrap();

    let history = graph
        .history_buffer("Accumulation", buffer(4), reset)
        .unwrap();
    let update = graph.add_pass("Update history", gfx, false);
    let access = if reset {
        BufferAccess::StorageWrite(COMPUTE)
    } else {
        BufferAccess::StorageReadWrite(COMPUTE)
    };
    let latest = graph.write_buffer(update, history, access).unwrap();
    if reset {
        compute(&mut graph, update, p.write, None, latest, 100);
    } else {
        compute(&mut graph, update, p.add, Some(history), latest, 5);
    }
    let read_history = graph.add_pass("Read history", gfx, false);
    graph
        .read_buffer(read_history, latest, BufferAccess::StorageRead(COMPUTE))
        .unwrap();
    let accumulated = out.history.export(
        &mut graph,
        read_history,
        "Accumulation readback",
        BufferAccess::StorageWrite(COMPUTE),
    );
    compute(
        &mut graph,
        read_history,
        p.add,
        Some(latest),
        accumulated,
        0,
    );
    (graph, scratch.0.slot, depth.0.slot)
}

#[test]
#[ignore = "requires slangc and Vulkan 1.3 with synchronization validation"]
fn vulkan_graph_executes_ssa_aliasing_history_and_queue_round_trip() {
    let mut device = VulkanDevice::new(DeviceOptions {
        validation: true,
        ray_tracing: false,
        frame_slots: 2,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(device.validation_status(), ValidationStatus::Enabled);
    let log = device.diagnostics();
    let queues = device.capabilities().queues;
    eprintln!(
        "Vulkan queue groups: graphics={}, compute={}, transfer={}",
        queues.graphics.group, queues.compute.group, queues.transfer.group
    );
    let pipelines = Pipelines::new(&mut device);
    let outputs = [Outputs::new(&mut device), Outputs::new(&mut device)];
    let sampler = device
        .create_sampler(&SamplerDesc {
            min: Filter::Nearest,
            mag: Filter::Nearest,
            mip: Filter::Nearest,
            address: [AddressMode::ClampToEdge; 3],
        })
        .unwrap();
    let sampler = device.sampler_index(sampler).unwrap();
    let workers = rayon::ThreadPoolBuilder::new()
        .num_threads(3)
        .build()
        .unwrap();
    let mut executor = GraphExecutor::new(&mut device);
    let mut pending = [None; 2];
    let mut baseline = None;
    for frame in 0..8 {
        let frame_slot = frame % 2;
        let index = frame_slot as usize;
        if let Some(value) = pending[index] {
            executor.device_mut().wait_frame_slot(frame_slot).unwrap();
            outputs[index].check(executor.device(), value);
        }
        let reset = frame % 4 == 0;
        let (graph, scratch, depth) = make_graph(&pipelines, &outputs[index], sampler, reset);
        let options = ExecuteOptions {
            frame_slot,
            profile_gpu: true,
            workers: Some(&workers),
        };
        let timings = unsafe { executor.execute(&graph, options, None) }.unwrap();
        assert!(executor.slots[&frame_slot].pool.aliases[depth].contains(&scratch));
        if pending[index].is_some() {
            assert_eq!(timings.len(), graph.passes.len());
            for (timing, pass) in timings.iter().zip(&graph.passes) {
                assert_eq!(timing.name, pass.name);
                assert_eq!(
                    timing.duration.is_some(),
                    queues.get(pass.queue).timestamp_bits != 0
                );
            }
            assert!(timings
                .iter()
                .filter_map(|timing| timing.duration)
                .any(|time| time > Duration::ZERO));
        } else {
            assert!(timings.is_empty());
        }
        pending[index] = Some(100 + 5 * (frame % 4));
        if frame == 1 {
            baseline = Some(executor.device().object_counts());
        } else if let Some(baseline) = baseline {
            assert_eq!(executor.device().object_counts(), baseline);
        }
    }
    executor.device_mut().wait_idle().unwrap();
    for (out, expected) in outputs.iter().zip(pending) {
        out.check(executor.device(), expected.unwrap());
    }
    executor.close().unwrap();
    drop(device);
    assert_eq!(log.error_count(), 0, "{:?}", log.messages());
}
