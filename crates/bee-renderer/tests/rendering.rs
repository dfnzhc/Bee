use bee_renderer::{FrameReport, FrameTarget, ModuleKind, Renderer};
use bee_rg::{GraphExecutor, TextureState};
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
        let desc = TextureDesc {
            extent,
            mips: 1,
            layers: 1,
            format: Format::Rgba8Unorm,
            usage: TextureUsage::COPY_SRC | TextureUsage::COLOR_ATTACHMENT,
            location: MemoryLocation::GpuOnly,
        };
        let texture = device.create_texture(&desc).unwrap();
        Self {
            texture,
            desc,
            rendered: false,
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
