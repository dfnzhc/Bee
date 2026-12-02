use bee_renderer::{
    DisplayTarget, FrameReport, FrameTarget, ModuleKind, ModuleParams, Renderer, UiFrame, UiPass,
};
use bee_rg::{ExecuteOptions, GraphBuilder, GraphExecutor, TextureAccess, TextureState};
use bee_rhi::*;
use bee_rhi_vulkan::{DeviceOptions, DiagnosticLog, ValidationStatus, VulkanDevice};
use bee_scene::{
    Camera, DisplaySettings, IndexBuffer, Instance, Light, Material, Mesh, Point3, RenderSettings,
    Scene, TextureAsset, TextureFormat, Transform3, Vertex, WorldState,
};

const COPY_SOURCE: TextureState = TextureState {
    state: ResourceState::new(PipelineStage::COPY, Access::COPY_READ),
    layout: TextureLayout::CopySource,
};

struct Target {
    texture: TextureId,
    desc: TextureDesc,
    rendered: bool,
}

impl Target {
    fn new(device: &mut VulkanDevice, extent: [u32; 2]) -> Self {
        Self::with_format(device, extent, Format::Rgba8Unorm)
    }

    fn with_format(device: &mut VulkanDevice, extent: [u32; 2], format: Format) -> Self {
        let desc = TextureDesc {
            extent,
            mips: 1,
            layers: 1,
            format,
            usage: TextureUsage::COPY_SRC | TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
            location: MemoryLocation::GpuOnly,
        };
        let texture = device.create_texture(&desc).unwrap();
        Self {
            texture,
            desc,
            rendered: false,
        }
    }

    fn import(&self, graph: &mut GraphBuilder<'_>) -> DisplayTarget {
        let initial = if self.rendered {
            COPY_SOURCE
        } else {
            TextureState {
                state: ResourceState::default(),
                layout: TextureLayout::Undefined,
            }
        };
        DisplayTarget {
            texture: graph
                .import_texture("output", self.desc, self.texture, initial)
                .unwrap(),
            format: self.desc.format,
        }
    }

    fn render(
        &mut self,
        renderer: &mut Renderer<VulkanDevice>,
        executor: &mut GraphExecutor<'_, VulkanDevice>,
        world: &WorldState,
        slot: u32,
    ) -> FrameReport {
        let initial = if self.rendered {
            COPY_SOURCE
        } else {
            TextureState {
                state: ResourceState::default(),
                layout: TextureLayout::Undefined,
            }
        };
        let target = FrameTarget::Texture {
            id: self.texture,
            desc: self.desc,
            initial,
            after: COPY_SOURCE,
        };
        let report = unsafe { renderer.render(executor, world, target, slot, None) }.unwrap();
        self.rendered = true;
        report
    }

    fn read(&self, device: &mut VulkanDevice, slot: u32) -> Vec<[u8; 4]> {
        let size = self.desc.extent.into_iter().map(u64::from).product::<u64>() * 4;
        let buffer = device
            .create_buffer(&BufferDesc {
                size,
                usage: BufferUsage::COPY_DST,
                location: MemoryLocation::GpuToCpu,
            })
            .unwrap();
        let buffer = BufferSlice {
            buffer,
            offset: 0,
            size,
        };
        device.wait_frame_slot(slot).unwrap();
        let mut commands = unsafe { device.begin_commands(QueueType::Graphics, slot) }.unwrap();
        commands
            .copy_texture_to_buffer(
                self.texture,
                buffer.buffer,
                BufferTextureCopy {
                    buffer_offset: 0,
                    aspect: TextureAspect::COLOR,
                    mip: 0,
                    layer: 0,
                    area: Rect {
                        origin: [0, 0],
                        extent: self.desc.extent,
                    },
                },
            )
            .unwrap();
        commands
            .barriers(&BarrierBatch {
                buffers: &[BufferBarrier {
                    buffer,
                    before: ResourceState::new(PipelineStage::COPY, Access::COPY_WRITE),
                    after: ResourceState::new(PipelineStage::HOST, Access::HOST_READ),
                    queue_transfer: None,
                }],
                ..Default::default()
            })
            .unwrap();
        commands.submit(&SubmitInfo::default()).unwrap();
        device.wait_frame_slot(slot).unwrap();
        let mut bytes = vec![0u8; size as usize];
        unsafe { device.read_buffer(buffer, &mut bytes) }.unwrap();
        device.destroy_buffer(buffer.buffer).unwrap();
        bytes
            .chunks_exact(4)
            .map(|chunk| chunk.try_into().unwrap())
            .collect()
    }
}

fn gpu(ray_tracing: bool) -> (VulkanDevice, std::sync::Arc<DiagnosticLog>) {
    let device = VulkanDevice::new(DeviceOptions {
        validation: true,
        ray_tracing,
        frame_slots: 2,
    })
    .unwrap();
    assert_eq!(device.validation_status(), ValidationStatus::Enabled);
    if ray_tracing {
        assert_eq!(
            device.capabilities().ray_tracing,
            RayTracingSupport::Available
        );
    }
    let log = device.diagnostics();
    (device, log)
}

fn assert_validation(log: &DiagnosticLog) {
    assert_eq!(
        log.error_count(),
        0,
        "{:#?}",
        log.messages()
            .into_iter()
            .filter(|message| message.error)
            .collect::<Vec<_>>()
    );
}

fn quad() -> Mesh {
    Mesh {
        vertices: [
            [-1.0, -1.0, 0.0],
            [1.0, -1.0, 0.0],
            [1.0, 1.0, 0.0],
            [-1.0, 1.0, 0.0],
        ]
        .into_iter()
        .zip([[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]])
        .map(|(position, uv)| Vertex {
            position,
            uv,
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
        })
        .collect(),
        indices: IndexBuffer::U16([0, 1, 2, 0, 2, 3].into()),
    }
}

fn select_path(renderer: &mut Renderer<VulkanDevice>, kind: ModuleKind) {
    let node = renderer
        .flow()
        .applied()
        .nodes()
        .find(|(_, kind)| matches!(kind, ModuleKind::PathTracing | ModuleKind::Rasterization))
        .unwrap()
        .0;
    renderer
        .flow_mut()
        .draft_mut()
        .set_kind(node, kind)
        .unwrap();
    renderer.apply_flow().unwrap();
}

fn pixel(camera: Camera, extent: [u32; 2], point: Point3) -> usize {
    let [width, height] = extent;
    let ndc = camera
        .matrices(width as f32 / height as f32)
        .unwrap()
        .view_projection
        .transform_point3d(point)
        .unwrap();
    let x = ((ndc.x + 1.0) * 0.5 * width as f32) as usize;
    let y = ((1.0 - ndc.y) * 0.5 * height as f32) as usize;
    y * width as usize + x
}

fn front_camera() -> Camera {
    Camera {
        eye: Point3::new(0.0, 0.0, 6.0),
        target: Point3::origin(),
        ..Default::default()
    }
}

fn ui_quad(
    texture: egui::TextureId,
    bounds: egui::Rect,
    clip_rect: egui::Rect,
    color: egui::Color32,
) -> egui::ClippedPrimitive {
    let mut mesh = egui::Mesh::with_texture(texture);
    mesh.add_rect_with_uv(
        bounds,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        color,
    );
    egui::ClippedPrimitive {
        clip_rect,
        primitive: egui::epaint::Primitive::Mesh(mesh),
    }
}

const FONT: egui::TextureId = egui::TextureId::Managed(0);

fn font_atlas(colors: &[egui::Color32]) -> egui::TexturesDelta {
    let mut delta = egui::TexturesDelta::default();
    delta.push(
        FONT,
        egui::epaint::ImageDelta::full(
            egui::ColorImage::new([colors.len(), 1], colors.to_vec()),
            egui::TextureOptions::NEAREST,
        ),
    );
    delta
}

fn submit_ui(
    executor: &mut GraphExecutor<'_, VulkanDevice>,
    ui: &mut UiPass,
    graph: &GraphBuilder<'_>,
    frame_slot: u32,
) {
    let result = unsafe {
        executor.execute(
            graph,
            ExecuteOptions {
                frame_slot,
                ..Default::default()
            },
            None,
        )
    };
    ui.finish_frame(executor.device_mut(), result.is_ok())
        .unwrap();
    result.unwrap();
}

#[test]
#[ignore = "requires a Vulkan GPU, synchronization validation and slangc"]
fn ui_composites_srgb_and_unorm_with_linear_blending_and_hidpi_clipping() {
    use egui::{pos2, Color32, Rect};
    let (mut device, log) = gpu(false);
    let mut ui = UiPass::default();
    let mut executor = GraphExecutor::new(&mut device);
    for (i, format) in [
        Format::Rgba8Srgb,
        Format::Bgra8Srgb,
        Format::Rgba8Unorm,
        Format::Bgra8Unorm,
    ]
    .into_iter()
    .enumerate()
    {
        let mut output = Target::with_format(executor.device_mut(), [8, 8], format);
        let entire = Rect::from_min_max(pos2(0.0, 0.0), pos2(4.0, 4.0));
        let clip = Rect::from_min_max(pos2(-5.0, 1.0), pos2(2.0, 3.0));
        let half_black = Color32::from_rgba_unmultiplied(0, 0, 0, 127);
        // 背景为线性 0.25；裁剪区被半透明黑压暗为 0.125。
        for (slot, load) in [
            LoadOp::Clear([1.0; 4]),
            LoadOp::Clear([0.25, 0.25, 0.25, 1.0]),
            LoadOp::Load,
        ]
        .into_iter()
        .enumerate()
        {
            let mut graph = GraphBuilder::new();
            let target = output.import(&mut graph);
            let mut delta = if i == 0 && slot == 0 {
                font_atlas(&[Color32::WHITE])
            } else {
                Default::default()
            };
            let mut meshes = vec![ui_quad(FONT, entire, clip, half_black)];
            meshes.push(ui_quad(
                egui::TextureId::User(999),
                entire,
                Rect::NOTHING,
                Color32::RED,
            ));
            if slot == 1 {
                meshes.clear();
            }
            let result = ui.record(
                executor.device_mut(),
                &mut graph,
                target,
                load,
                slot as u32 % 2,
                UiFrame {
                    extent: output.desc.extent,
                    pixels_per_point: 2.0,
                    primitives: &meshes,
                    textures: &delta,
                    user_textures: &[],
                },
            );
            delta.clear();
            graph.export_texture(result.unwrap(), COPY_SOURCE).unwrap();
            submit_ui(&mut executor, &mut ui, &graph, slot as u32 % 2);
            output.rendered = true;
            let pixels = output.read(executor.device_mut(), slot as u32 % 2);
            let (inside, outside): (u8, u8) = [(188, 255), (137, 137), (99, 137)][slot];
            for (index, expected) in [
                (2 * 8 + 3, inside),
                (2 * 8 + 4, outside),
                (6 * 8 + 3, outside),
            ] {
                let pixel = pixels[index];
                assert!(
                    pixel[..3]
                        .iter()
                        .all(|&channel| channel.abs_diff(expected) <= 1),
                    "{format:?} {load:?} pixel {index}: {pixel:?}, expected {expected}"
                );
                assert_eq!(pixel[3], 255);
            }
        }
        executor
            .device_mut()
            .destroy_texture(output.texture)
            .unwrap();
    }
    ui.close(executor.device_mut()).unwrap();
    executor.close().unwrap();
    drop(device);
    assert_validation(&log);
}

#[test]
#[ignore = "requires a Vulkan GPU, synchronization validation and slangc"]
fn ui_atlas_partial_updates_and_release_compose_with_same_graph_scene() {
    use egui::{pos2, Color32, Rect};
    let (mut device, log) = gpu(false);
    let mut output = Target::with_format(&mut device, [32, 24], Format::Rgba8Srgb);
    let mut renderer = Renderer::new(&mut device, None).unwrap();
    let mut ui = UiPass::default();
    let mut scene = Scene::default();
    let mesh = scene.add_mesh(quad()).unwrap();
    let material = scene
        .add_material(Material {
            emissive: [1.0, 0.0, 0.0],
            ..Default::default()
        })
        .unwrap();
    scene
        .add_instance(Instance {
            mesh,
            material,
            transform: Transform3::identity(),
        })
        .unwrap();
    let mut world = WorldState::new(scene);
    world.set_camera(front_camera()).unwrap();
    let mut executor = GraphExecutor::new(&mut device);
    let region = |x0, y0, x1, y1| Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
    let entire = region(0.0, 0.0, 32.0, 24.0);
    let viewport = egui::TextureId::User(1);
    for slot in 0..2 {
        let mut graph = GraphBuilder::new();
        let (viewport_texture, _) = renderer
            .record(
                executor.device_mut(),
                &mut graph,
                &world,
                [32, 24],
                slot,
                None,
            )
            .unwrap();
        let target = output.import(&mut graph);
        let mut meshes = vec![
            ui_quad(viewport, entire, entire, Color32::WHITE),
            ui_quad(FONT, region(0.0, 0.0, 8.0, 4.0), entire, Color32::WHITE),
            ui_quad(
                FONT,
                region(14.0, 10.0, 16.0, 14.0),
                entire,
                Color32::from_rgba_unmultiplied(255, 255, 255, 128),
            ),
        ];
        // 强制覆盖层采样图集左侧不变的白点。
        if let egui::epaint::Primitive::Mesh(mesh) = &mut meshes[2].primitive {
            for vertex in &mut mesh.vertices {
                vertex.uv = pos2(0.25, 0.5);
            }
        }
        let mut delta = if slot == 0 {
            font_atlas(&[Color32::WHITE; 2])
        } else {
            Default::default()
        };
        if slot == 1 {
            for color in [
                Color32::BLUE,
                Color32::from_rgba_unmultiplied(255, 255, 255, 128),
            ] {
                delta.push(
                    FONT,
                    egui::epaint::ImageDelta::partial(
                        [1, 0],
                        egui::ColorImage::filled([1, 1], color),
                        egui::TextureOptions::NEAREST,
                    ),
                );
            }
            delta.free(FONT);
        }
        let sampler = SamplerDesc {
            min: Filter::Nearest,
            mag: Filter::Nearest,
            mip: Filter::Nearest,
            address: [AddressMode::ClampToEdge; 3],
        };
        let bindings = [(1, viewport_texture, sampler)];
        let record = ui.record(
            executor.device_mut(),
            &mut graph,
            target,
            LoadOp::Clear([0.0; 4]),
            slot,
            UiFrame {
                extent: output.desc.extent,
                pixels_per_point: 1.0,
                primitives: &meshes,
                textures: &delta,
                user_textures: &bindings,
            },
        );
        delta.clear();
        graph.export_texture(record.unwrap(), COPY_SOURCE).unwrap();
        submit_ui(&mut executor, &mut ui, &graph, slot);
        renderer.finish_frame(true);
        output.rendered = true;
        let pixels = output.read(executor.device_mut(), slot);
        assert_eq!(pixels[1], [255; 4]);
        assert_eq!(
            pixels[6],
            if slot == 0 {
                [255; 4]
            } else {
                [188, 188, 188, 255]
            }
        );
        let uncovered = pixels[12 * 32 + 16];
        let overlaid = pixels[12 * 32 + 15];
        assert_eq!(uncovered, [188, 0, 0, 255]);
        assert!(
            overlaid[0].abs_diff(225) <= 1 && overlaid[1] == 188 && overlaid[2] == 188,
            "{overlaid:?}"
        );
    }
    renderer.close(executor.device_mut()).unwrap();
    ui.close(executor.device_mut()).unwrap();
    executor
        .device_mut()
        .destroy_texture(output.texture)
        .unwrap();
    executor.close().unwrap();
    drop(device);
    assert_validation(&log);
}

#[test]
#[ignore = "requires a Vulkan GPU, synchronization validation and slangc"]
fn raster_batches_depth_texturing_frame_slots_and_exposure() {
    let (mut device, log) = gpu(false);
    let cache = device.export_pipeline_cache().unwrap();
    let mut renderer = Renderer::new(&mut device, Some(&cache)).unwrap();
    let mut targets = [
        Target::new(&mut device, [64, 48]),
        Target::new(&mut device, [64, 48]),
    ];
    let mut executor = GraphExecutor::new(&mut device);
    let mut scene = Scene::default();
    let a = scene.add_mesh(quad()).unwrap();
    let mut u32_quad = quad();
    u32_quad.indices = IndexBuffer::U32([0, 1, 2, 0, 2, 3].into());
    let b = scene.add_mesh(u32_quad).unwrap();
    let tex = scene
        .add_texture(TextureAsset {
            extent: [1, 1],
            format: TextureFormat::Rgba8Srgb,
            pixels: [0, 255, 0, 255].into(),
        })
        .unwrap();
    let green = scene
        .add_material(Material {
            base_color_texture: Some(tex),
            metallic: 0.2,
            roughness: 0.7,
            ..Default::default()
        })
        .unwrap();
    let red = scene
        .add_material(Material {
            emissive: [0.15, 0.0, 0.0],
            base_color: [0.8, 0.0, 0.0, 1.0],
            ..Default::default()
        })
        .unwrap();
    for (mesh, material, transform) in [
        (
            a,
            green,
            Transform3::scale(0.46, 0.46, 1.0).then(&Transform3::translation(0.0, 0.0, 1.0)),
        ),
        (b, red, Transform3::translation(100.0, 0.0, 0.0)),
        (a, red, Transform3::identity()),
        (b, red, Transform3::translation(104.0, 0.0, 0.0)),
    ] {
        scene
            .add_instance(Instance {
                mesh,
                material,
                transform,
            })
            .unwrap();
    }
    scene
        .add_light(Light::Directional {
            direction: [0.0, 0.0, -1.0],
            radiance: [0.6; 3],
        })
        .unwrap();
    scene
        .add_light(Light::Point {
            position: [1.0, 0.0, 2.5],
            intensity: [0.15; 3],
        })
        .unwrap();
    let mut world = WorldState::new(scene);
    let mut camera = Camera {
        eye: Point3::new(0.0, 0.0, 4.0),
        target: Point3::origin(),
        ..Default::default()
    };
    let mut stable_compilation = 0;
    for i in 0..6 {
        camera.eye.x = 0.001 * i as f32;
        world.set_camera(camera).unwrap();
        let frame = targets[i % 2].render(&mut renderer, &mut executor, &world, (i % 2) as u32);
        assert_eq!(frame.work.raster_draws, 2);
        assert_eq!(frame.work.raster_hdr_slot, Some((i % 2) as u32));
        if i >= 1 {
            assert_eq!(frame.work.scene.upload_bytes, 0);
        }
        if i >= 3 {
            assert_eq!(executor.compilation_count(), stable_compilation);
        }
        stable_compilation = executor.compilation_count();
    }
    let before = targets[1].read(executor.device_mut(), 1);
    assert_validation(&log);
    let near = 24 * 64 + 32;
    let far = 24 * 64 + 42;
    assert!(
        before[near][1] > 65 && before[near][1] > 2 * before[near][0],
        "{:?}",
        before[near]
    );
    assert!(
        before[far][0] > 65 && before[far][0] > 2 * before[far][1],
        "{:?}",
        before[far]
    );
    world
        .set_display_settings(DisplaySettings { exposure_ev: 2.0 })
        .unwrap();
    let exposure = targets[0].render(&mut renderer, &mut executor, &world, 0);
    assert_eq!(exposure.work.raster_draws, 0);
    assert_eq!(exposure.work.raster_hdr_slot, Some(1));
    assert_eq!(exposure.work.scene.upload_bytes, 0);
    let after = targets[0].read(executor.device_mut(), 0);
    assert!(after[near][1] > before[near][1] && after[far][0] > before[far][0]);
    let mut graph = GraphBuilder::new();
    let (display, _) = renderer
        .record(executor.device_mut(), &mut graph, &world, [64, 48], 1, None)
        .unwrap();
    let consumer = graph.add_pass("consume viewport", QueueType::Graphics, true);
    graph
        .read_texture(
            consumer,
            display,
            TextureAccess::Sampled(PipelineStage::FRAGMENT_SHADER),
        )
        .unwrap();
    graph
        .set_recording(consumer, move |_, resources| {
            assert_eq!(resources.texture(display)?.1.format, Format::Rgba8Srgb);
            resources.texture_index(display, BindlessKind::SampledTexture)?;
            Ok(())
        })
        .unwrap();
    unsafe {
        executor.execute(
            &graph,
            ExecuteOptions {
                frame_slot: 1,
                ..Default::default()
            },
            None,
        )
    }
    .unwrap();
    renderer.finish_frame(true);
    assert!(!renderer
        .export_pipeline_cache(executor.device())
        .unwrap()
        .0
        .is_empty());
    renderer.close(executor.device_mut()).unwrap();
    executor.close().unwrap();
    for target in targets {
        device.destroy_texture(target.texture).unwrap();
    }
    drop(device);
    assert_validation(&log);
}

#[test]
#[ignore = "requires Vulkan ray tracing, synchronization validation and slangc"]
fn raster_and_path_agree_on_faces_and_mirrored_lighting() {
    let (mut device, log) = gpu(true);
    let mut renderer = Renderer::new(&mut device, None).unwrap();
    let extent = [96, 64];
    let mut target = Target::new(&mut device, extent);
    let mut executor = GraphExecutor::new(&mut device);
    let mut scene = Scene::default();
    let mesh = scene.add_mesh(quad()).unwrap();
    let single = scene
        .add_material(Material {
            base_color: [0.85, 0.18, 0.12, 1.0],
            ..Default::default()
        })
        .unwrap();
    let double = scene
        .add_material(Material {
            double_sided: true,
            ..*scene.material(single).unwrap()
        })
        .unwrap();
    scene
        .add_light(Light::Directional {
            direction: [0.0, 0.0, -1.0],
            radiance: [1.2; 3],
        })
        .unwrap();
    let camera = front_camera();
    let mut checks = Vec::new();
    for mirrored in [false, true] {
        for (column, (back, material)) in [
            (false, single),
            (true, single),
            (false, double),
            (true, double),
        ]
        .into_iter()
        .enumerate()
        {
            let center = Point3::new(
                column as f32 * 1.6 - 2.4,
                if mirrored { -1.0 } else { 1.0 },
                0.0,
            );
            let transform = Transform3::scale(
                if mirrored != back { -0.52 } else { 0.52 },
                0.63,
                if back { -0.8 } else { 0.8 },
            )
            .then_translate(center.to_vector());
            scene
                .add_instance(Instance {
                    mesh,
                    material,
                    transform,
                })
                .unwrap();
            checks.push((pixel(camera, extent, center), !back || material == double));
        }
    }
    let mut world = WorldState::new(scene);
    world.set_camera(camera).unwrap();
    world
        .set_render_settings(RenderSettings {
            max_path_bounces: 1,
        })
        .unwrap();
    assert_eq!(
        target
            .render(&mut renderer, &mut executor, &world, 0)
            .work
            .raster_draws,
        4
    );
    let raster = target.read(executor.device_mut(), 0);
    select_path(&mut renderer, ModuleKind::PathTracing);
    let report = target.render(&mut renderer, &mut executor, &world, 1);
    assert_eq!(report.work.trace_dispatches, 1);
    assert_eq!(report.work.sample_count, 1);
    let path = target.read(executor.device_mut(), 1);
    assert_validation(&log);
    for (index, lit) in checks {
        for pixels in [&raster, &path] {
            let p = pixels[index];
            if lit {
                assert!(p[0] > 90 && p[0] > p[1], "pixel {index}: {p:?}");
            } else {
                assert_eq!(p, [0, 0, 0, 255], "pixel {index}");
            }
        }
        assert!(
            raster[index][0].abs_diff(path[index][0]) <= 8,
            "pixel {index}: raster {:?}, path {:?}",
            raster[index],
            path[index]
        );
    }
    renderer.close(executor.device_mut()).unwrap();
    executor.close().unwrap();
    device.destroy_texture(target.texture).unwrap();
    drop(device);
    assert_validation(&log);
}

#[test]
#[ignore = "requires Vulkan ray tracing, synchronization validation and slangc"]
fn path_shadows_indirect_light_convergence_and_history_reset() {
    let (mut device, log) = gpu(true);
    let mut renderer = Renderer::new(&mut device, None).unwrap();
    select_path(&mut renderer, ModuleKind::PathTracing);
    let extent = [64, 48];
    let mut targets = [
        Target::new(&mut device, extent),
        Target::new(&mut device, extent),
    ];
    let mut executor = GraphExecutor::new(&mut device);
    let mut scene = Scene::default();
    let mesh = scene.add_mesh(quad()).unwrap();
    let matte = scene
        .add_material(Material {
            roughness: 0.9,
            ..Default::default()
        })
        .unwrap();
    let blocker = scene
        .add_material(Material {
            double_sided: true,
            base_color: [0.0, 0.0, 0.0, 1.0],
            ..Default::default()
        })
        .unwrap();
    let emitter = scene
        .add_material(Material {
            emissive: [0.0, 0.0, 1.6],
            ..*scene.material(blocker).unwrap()
        })
        .unwrap();
    for (material, transform) in [
        (matte, Transform3::scale(2.0, 2.0, 1.0)),
        (
            blocker,
            Transform3::scale(0.29, 0.45, 1.0).then(&Transform3::translation(0.75, 0.0, 1.0)),
        ),
        (
            emitter,
            Transform3::new(
                0.0, 0.0, -1.55, 0.0, 0.0, 2.1, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -1.65, 0.0, 1.65, 1.0,
            ),
        ),
    ] {
        scene
            .add_instance(Instance {
                mesh,
                material,
                transform,
            })
            .unwrap();
    }
    scene
        .add_light(Light::Directional {
            direction: [-0.75, 0.0, -1.0],
            radiance: [1.8, 0.0, 0.0],
        })
        .unwrap();
    let camera = front_camera();
    let mut world = WorldState::new(scene);
    world.set_camera(camera).unwrap();
    world
        .set_render_settings(RenderSettings {
            max_path_bounces: 1,
        })
        .unwrap();
    let initial = targets[0].render(&mut renderer, &mut executor, &world, 0);
    assert_eq!(initial.work.sample_count, 1);
    let direct = targets[0].read(executor.device_mut(), 0);
    assert_validation(&log);
    let shadow = pixel(camera, extent, Point3::origin());
    let lit = pixel(camera, extent, Point3::new(-0.7, 0.0, 0.0));
    assert!(direct[shadow][0] < 8, "{:?}", direct[shadow]);
    assert!(
        direct[lit][0] > 90 && direct[lit][2] == 0,
        "{:?}",
        direct[lit]
    );

    world
        .set_render_settings(RenderSettings {
            max_path_bounces: 4,
        })
        .unwrap();
    let mut first = Vec::new();
    let mut halfway = Vec::new();
    let mut converged = Vec::new();
    let mut stable_compilation = None;
    for sample in 1..=64 {
        let slot = sample % 2;
        let frame = targets[slot].render(&mut renderer, &mut executor, &world, slot as u32);
        assert_eq!(frame.work.sample_count, sample as u32);
        assert_eq!(frame.work.trace_dispatches, 1);
        if sample >= 3 {
            let count = executor.compilation_count();
            assert_eq!(count, *stable_compilation.get_or_insert(count));
        }
        match sample {
            1 => first = targets[slot].read(executor.device_mut(), slot as u32),
            32 => halfway = targets[slot].read(executor.device_mut(), slot as u32),
            64 => converged = targets[slot].read(executor.device_mut(), slot as u32),
            _ => {}
        }
    }
    let mut blue = 0;
    let mut first_error = 0;
    let mut half_error = 0;
    for y in 20..28 {
        for x in 23..28 {
            let i = y * extent[0] as usize + x;
            assert_eq!(direct[i][2], 0);
            blue += u32::from(converged[i][2]);
            first_error += u32::from(converged[i][2].abs_diff(first[i][2]));
            half_error += u32::from(converged[i][2].abs_diff(halfway[i][2]));
        }
    }
    assert!(blue > 40 * 30, "expected indirect blue energy, sum {blue}");
    assert!(
        half_error * 2 < first_error,
        "noise deltas {first_error} and {half_error}"
    );

    world
        .set_display_settings(DisplaySettings { exposure_ev: 1.0 })
        .unwrap();
    let exposure = targets[1].render(&mut renderer, &mut executor, &world, 1);
    assert_eq!(exposure.work.sample_count, 64);
    assert_eq!(exposure.work.trace_dispatches, 0);
    let remapped = targets[1].read(executor.device_mut(), 1);
    assert!(remapped[lit][0] > converged[lit][0] && remapped[lit][2] > converged[lit][2]);
    let tone = renderer
        .flow()
        .applied()
        .nodes()
        .find(|(_, kind)| **kind == ModuleKind::ToneMapping)
        .unwrap()
        .0;
    renderer
        .flow_mut()
        .draft_mut()
        .node_mut(tone)
        .unwrap()
        .params = ModuleParams::ToneMapping { exposure_ev: 2.0 };
    renderer.apply_flow().unwrap();
    let node_exposure = targets[0].render(&mut renderer, &mut executor, &world, 0);
    assert_eq!(node_exposure.work.sample_count, 64);
    assert_eq!(node_exposure.work.trace_dispatches, 0);
    assert!(targets[0].read(executor.device_mut(), 0)[lit][0] > remapped[lit][0]);
    let material = *world.scene().material(blocker).unwrap();
    world.scene_mut().set_material(emitter, material).unwrap();
    world
        .scene_mut()
        .add_light(Light::Point {
            position: [-0.65, 0.0, 1.8],
            intensity: [1.0, 0.0, 0.0],
        })
        .unwrap();
    let scene_reset = targets[0].render(&mut renderer, &mut executor, &world, 0);
    assert_eq!(scene_reset.work.sample_count, 1);
    assert_eq!(targets[0].read(executor.device_mut(), 0)[lit][2], 0);
    let mut angled = camera;
    angled.eye.x += 0.1;
    world.set_camera(angled).unwrap();
    let camera_reset = targets[1].render(&mut renderer, &mut executor, &world, 1);
    assert_eq!(camera_reset.work.sample_count, 1);
    assert_eq!(camera_reset.work.scene.upload_bytes, 0);
    let mut resized = Target::new(executor.device_mut(), [72, 54]);
    let resized_frame = resized.render(&mut renderer, &mut executor, &world, 0);
    assert_eq!(resized_frame.work.sample_count, 1);
    renderer.close(executor.device_mut()).unwrap();
    executor.close().unwrap();
    for target in targets.into_iter().chain([resized]) {
        device.destroy_texture(target.texture).unwrap();
    }
    drop(device);
    assert_validation(&log);
}
