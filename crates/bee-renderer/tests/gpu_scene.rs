use bee_renderer::{GpuScene, SceneWork};
use bee_rg::{ExecuteOptions, GraphBuilder, GraphExecutor};
use bee_rhi::RayTracingSupport;
use bee_rhi_vulkan::{DeviceOptions, ValidationStatus, VulkanDevice};
use bee_scene::{Scene, TextureAsset, TextureFormat, Transform3, Vector3, WorldState};

#[test]
#[ignore = "requires a Vulkan ray tracing GPU and validation layers"]
fn scene_uploads_and_acceleration_updates_are_incremental() {
    let mut device = VulkanDevice::new(DeviceOptions {
        validation: true,
        ray_tracing: true,
        frame_slots: 2,
    })
    .unwrap();
    assert_eq!(device.validation_status(), ValidationStatus::Enabled);
    let mut executor = GraphExecutor::new(&mut device);
    assert_eq!(
        bee_rhi::Device::capabilities(executor.device()).ray_tracing,
        RayTracingSupport::Available,
    );
    let diagnostics = executor.device().diagnostics();
    let mut gpu = GpuScene::default();
    let mut world = WorldState::new(Scene::builtin());
    let (id, instance) = world
        .scene()
        .instances()
        .next()
        .map(|(id, inst)| (id, *inst))
        .unwrap();
    let mesh = world.scene().mesh(instance.mesh).unwrap().clone();
    let second_mesh = world.scene_mut().add_mesh(mesh).unwrap();
    world
        .scene_mut()
        .add_instance(bee_scene::Instance {
            mesh: second_mesh,
            ..instance
        })
        .unwrap();
    let tex = world
        .scene_mut()
        .add_texture(TextureAsset {
            extent: [1, 1],
            format: TextureFormat::Rgba8Srgb,
            pixels: [255; 4].into(),
        })
        .unwrap();
    let mut material = *world.scene().material(instance.material).unwrap();
    material.base_color_texture = Some(tex);
    world
        .scene_mut()
        .set_material(instance.material, material)
        .unwrap();

    let mut frame = |world: &WorldState, slot| {
        let mut graph = GraphBuilder::new();
        let scene = gpu
            .record(executor.device_mut(), &mut graph, world.scene(), slot, true)
            .unwrap();
        unsafe {
            executor.execute(
                &graph,
                ExecuteOptions {
                    frame_slot: slot,
                    ..Default::default()
                },
                None,
            )
        }
        .unwrap();
        gpu.commit();
        scene.work
    };
    let initial = frame(&world, 0);
    assert_eq!(initial.meshes_uploaded, 2);
    assert_eq!(initial.blas_builds, 2);
    assert_eq!(initial.tlas_builds, 1);
    assert_eq!(initial.instanced_triangles, 48);
    assert!(initial.upload_bytes > 0);

    let mut camera = world.camera();
    camera.eye += Vector3::new(0.1, 0.0, 0.0);
    world.set_camera(camera).unwrap();
    assert_eq!(
        frame(&world, 1),
        SceneWork {
            instanced_triangles: 48,
            ..Default::default()
        }
    );
    for step in 1..=33 {
        world
            .scene_mut()
            .set_instance_transform(id, Transform3::translation(step as f32 * 0.01, 0.0, 0.0))
            .unwrap();
        let work = frame(&world, step % 2);
        assert_eq!(
            (
                work.meshes_uploaded,
                work.blas_builds,
                work.gpu_buffers_created
            ),
            (0, 0, 0)
        );
        assert_eq!(work.tlas_updates, u32::from(step <= 32));
        assert_eq!(work.tlas_builds, u32::from(step == 33));
        if step <= 32 {
            assert_eq!(
                work.upload_bytes,
                112 + 64,
                "one instance and one TLAS entry"
            );
        }
    }
    gpu.close(executor.device_mut()).unwrap();
    executor.close().unwrap();
    drop(device);
    assert_eq!(
        diagnostics.error_count(),
        0,
        "{:#?}",
        diagnostics
            .messages()
            .into_iter()
            .filter(|diagnostic| diagnostic.error)
            .collect::<Vec<_>>()
    );
}
