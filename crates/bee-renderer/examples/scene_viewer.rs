use bee_renderer::{FrameTarget, ModuleKind, NodeId, RenderWork, Renderer};
use bee_rg::GraphExecutor;
use bee_rhi::{AcquireResult, RayTracingSupport, Swapchain, SwapchainDesc};
use bee_rhi_vulkan::{
    DeviceOptions, ObjectCounts, ValidationStatus, VulkanDevice, VulkanSwapchain,
};
use bee_scene::{DisplaySettings, InstanceId, Scene, Vector3, WorldState};
use std::{
    error::Error,
    rc::Rc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, NamedKey},
    window::{Window, WindowId},
};

type AppResult<T> = Result<T, Box<dyn Error>>;

const FRAME_SLOTS: u32 = 2;
const START_SIZE: [u32; 2] = [480, 320];
const RESIZE_TO: [u32; 2] = [576, 384];

struct Viewer<'a> {
    window: Rc<Window>,
    executor: GraphExecutor<'a, VulkanDevice>,
    swapchain: VulkanSwapchain,
    renderer: Renderer<VulkanDevice>,
    world: WorldState,
    scene_node: NodeId,
    instance: InstanceId,
    path: bool,
    slot: u32,
    presented: u32,
    extent: [u32; 2],
}

impl<'a> Viewer<'a> {
    fn new(
        window: Rc<Window>,
        device_slot: &'a mut Option<VulkanDevice>,
        verify: bool,
    ) -> AppResult<Self> {
        let mut device = VulkanDevice::for_window(
            DeviceOptions {
                validation: true,
                ray_tracing: true,
                frame_slots: FRAME_SLOTS,
            },
            window.as_ref(),
        )?;
        if verify && device.validation_status() != ValidationStatus::Enabled {
            return Err("verification requires Vulkan validation layers with a callback".into());
        }
        if let RayTracingSupport::Unavailable(reasons) = &device.capabilities().ray_tracing {
            if verify {
                return Err(
                    format!("verification requires hardware ray tracing: {reasons:?}").into(),
                );
            }
            eprintln!("Hardware ray tracing unavailable: {reasons:?}");
        }
        let swapchain = device.create_swapchain(
            window.clone(),
            &SwapchainDesc {
                extent: window_extent(&window),
                frame_slots: FRAME_SLOTS,
            },
        )?;
        let renderer = Renderer::new(&mut device, None)?;
        let scene_node = renderer
            .flow()
            .applied()
            .nodes()
            .find(|(_, kind)| **kind == ModuleKind::Rasterization)
            .unwrap()
            .0;
        let world = WorldState::new(Scene::builtin());
        let instance = world.scene().instances().next().unwrap().0;
        Ok(Self {
            window,
            executor: GraphExecutor::new(device_slot.insert(device)),
            swapchain,
            renderer,
            world,
            scene_node,
            instance,
            path: false,
            slot: 0,
            presented: 0,
            extent: [0, 0],
        })
    }

    fn draw(&mut self) -> AppResult<Option<RenderWork>> {
        self.swapchain.resize(window_extent(&self.window));
        let AcquireResult::Ready(frame) = self
            .swapchain
            .acquire(self.executor.device_mut(), self.slot)?
        else {
            return Ok(None);
        };
        let target = FrameTarget::Present {
            frame,
            format: self.swapchain.format(),
        };
        self.window.pre_present_notify();
        let report = unsafe {
            self.renderer.render(
                &mut self.executor,
                &self.world,
                target,
                self.slot,
                Some(&mut self.swapchain),
            )?
        };
        self.presented += 1;
        self.extent = frame.extent;
        self.slot = (self.slot + 1) % FRAME_SLOTS;
        Ok(Some(report.work))
    }

    fn set_path(&mut self, path: bool) -> AppResult<()> {
        let kind = if path {
            ModuleKind::PathTracing
        } else {
            ModuleKind::Rasterization
        };
        self.renderer
            .flow_mut()
            .draft_mut()
            .set_kind(self.scene_node, kind)?;
        self.renderer.apply_flow()?;
        self.path = path;
        let name = match (&self.executor.device().capabilities().ray_tracing, path) {
            (RayTracingSupport::Available, true) => "Path Tracing",
            (RayTracingSupport::Unavailable(_), true) => "Rasterization (ray tracing unavailable)",
            (_, false) => "Rasterization",
        };
        self.window.set_title(&format!("Bee Scene Viewer | {name}"));
        Ok(())
    }

    fn orbit(&mut self, delta: [f32; 2], zoom: f32) -> AppResult<()> {
        let mut camera = self.world.camera();
        let offset = camera.eye - camera.target;
        let distance = offset.length();
        let yaw = offset.x.atan2(offset.z) - delta[0] * 0.006;
        let pitch =
            ((offset.y / distance).clamp(-1.0, 1.0).asin() + delta[1] * 0.006).clamp(-1.5, 1.5);
        let radius = (distance * (-zoom * 0.13).exp()).clamp(0.5, 150.0);
        camera.eye = camera.target
            + Vector3::new(
                yaw.sin() * pitch.cos(),
                pitch.sin(),
                yaw.cos() * pitch.cos(),
            ) * radius;
        self.world.set_camera(camera)?;
        Ok(())
    }

    fn move_instance(&mut self, delta: [f32; 2]) -> AppResult<()> {
        let transform = self
            .world
            .scene()
            .instance(self.instance)
            .unwrap()
            .transform;
        let transform = transform.then_translate(Vector3::new(delta[0], 0.0, delta[1]));
        self.world
            .scene_mut()
            .set_instance_transform(self.instance, transform)?;
        Ok(())
    }

    fn exposure(&mut self, delta: f32) -> AppResult<()> {
        let current = self.world.snapshot().display.exposure_ev;
        self.world.set_display_settings(DisplaySettings {
            exposure_ev: (current + delta).clamp(-10.0, 10.0),
        })?;
        Ok(())
    }

    fn key(&mut self, key: Key) -> AppResult<()> {
        match key {
            Key::Named(NamedKey::Space) => self.set_path(!self.path),
            Key::Named(NamedKey::ArrowLeft) => self.move_instance([-0.13, 0.0]),
            Key::Named(NamedKey::ArrowRight) => self.move_instance([0.13, 0.0]),
            Key::Named(NamedKey::ArrowUp) => self.move_instance([0.0, -0.13]),
            Key::Named(NamedKey::ArrowDown) => self.move_instance([0.0, 0.13]),
            Key::Character(key) if matches!(key.as_str(), "+" | "=") => self.exposure(0.5),
            Key::Character(key) if key.as_str() == "-" => self.exposure(-0.5),
            _ => Ok(()),
        }
    }

    fn close(mut self) -> AppResult<()> {
        let swapchain = self.swapchain.close(self.executor.device_mut());
        let renderer = self.renderer.close(self.executor.device_mut());
        let graph = self.executor.close();
        swapchain?;
        renderer?;
        graph?;
        Ok(())
    }
}

fn window_extent(window: &Window) -> [u32; 2] {
    if window.is_minimized() == Some(true) {
        return [0, 0];
    }
    let size = window.inner_size();
    [size.width, size.height]
}

#[derive(Debug)]
enum Check {
    Raster,
    RasterSteady {
        baseline: ObjectCounts,
        presented: u32,
    },
    Path,
    Steady {
        baseline: ObjectCounts,
        samples: u32,
    },
    Camera,
    Move,
    Exposure {
        samples: u32,
    },
    RasterAgain,
    Resize,
    Minimize,
    Restore,
}

fn require(condition: bool, detail: impl FnOnce() -> String) -> AppResult<()> {
    if condition {
        Ok(())
    } else {
        Err(detail().into())
    }
}

struct Verification {
    check: Check,
    deadline: Instant,
}

impl Verification {
    fn frame(&mut self, viewer: &mut Viewer<'_>, work: RenderWork) -> AppResult<bool> {
        let counts = viewer.executor.device().object_counts();
        self.check = match self.check {
            Check::Raster if viewer.presented >= 6 => {
                require(work.raster_draws > 0 && work.trace_dispatches == 0, || {
                    format!("initial raster frame: {work:?}")
                })?;
                Check::RasterSteady {
                    baseline: counts,
                    presented: viewer.presented,
                }
            }
            Check::RasterSteady {
                baseline,
                presented,
            } if viewer.presented >= presented + 6 => {
                require(counts == baseline, || {
                    format!("steady raster objects changed: {baseline:?} -> {counts:?}")
                })?;
                println!("Steady raster frames: no new image views, samplers, descriptor pools or fences");
                viewer.set_path(true)?;
                Check::Path
            }
            Check::Path if work.sample_count >= 4 => {
                require(work.trace_dispatches == 1 && work.raster_draws == 0, || {
                    format!("path switch: {work:?}")
                })?;
                Check::Steady {
                    baseline: counts,
                    samples: work.sample_count,
                }
            }
            Check::Steady { baseline, samples } if work.sample_count >= samples + 6 => {
                require(counts == baseline, || {
                    format!("steady frame objects changed: {baseline:?} -> {counts:?}")
                })?;
                println!(
                    "Steady path frames: no new image views, samplers, descriptor pools or fences"
                );
                viewer.orbit([12.0, -6.0], 0.75)?;
                Check::Camera
            }
            Check::Camera => {
                let scene = work.scene;
                require(
                    work.sample_count == 1
                        && scene.upload_bytes == 0
                        && scene.gpu_buffers_created == 0
                        && scene.blas_builds + scene.tlas_builds + scene.tlas_updates == 0,
                    || format!("camera edit: {work:?}"),
                )?;
                println!("Camera orbit and zoom: zero uploads and acceleration builds");
                viewer.move_instance([0.16, 0.0])?;
                Check::Move
            }
            Check::Move => {
                require(
                    work.sample_count == 1
                        && work.scene.upload_bytes > 0
                        && work.scene.meshes_uploaded == 0
                        && work.scene.blas_builds == 0
                        && work.scene.tlas_updates == 1
                        && work.scene.tlas_builds == 0,
                    || format!("instance edit: {work:?}"),
                )?;
                println!("Instance edit: one TLAS update and zero BLAS rebuilds");
                viewer.exposure(0.75)?;
                Check::Exposure {
                    samples: work.sample_count,
                }
            }
            Check::Exposure { samples } => {
                require(
                    work.trace_dispatches == 0 && work.sample_count == samples,
                    || format!("exposure edit: {work:?}"),
                )?;
                println!("Exposure edit: zero new path samples");
                viewer.set_path(false)?;
                Check::RasterAgain
            }
            Check::RasterAgain => {
                require(work.raster_draws > 0 && work.trace_dispatches == 0, || {
                    format!("raster switch: {work:?}")
                })?;
                println!("Presented raster, path tracing, and raster again on the same swapchain");
                let _ = viewer
                    .window
                    .request_inner_size(PhysicalSize::new(RESIZE_TO[0], RESIZE_TO[1]));
                Check::Resize
            }
            Check::Resize if viewer.extent == RESIZE_TO => {
                println!(
                    "Resized and presented at {} by {}",
                    RESIZE_TO[0], RESIZE_TO[1]
                );
                viewer.window.set_minimized(true);
                Check::Minimize
            }
            Check::Restore if viewer.extent == RESIZE_TO => {
                println!("Restored and presented after minimizing");
                return Ok(true);
            }
            _ => return Ok(false),
        };
        Ok(false)
    }

    fn poll(&mut self, viewer: &mut Viewer<'_>) -> AppResult<()> {
        require(Instant::now() < self.deadline, || {
            format!(
                "verification timed out at {:?} after {} frames",
                self.check, viewer.presented
            )
        })?;
        if matches!(self.check, Check::Minimize) && viewer.window.is_minimized() == Some(true) {
            viewer.swapchain.resize([0, 0]);
            let acquired = viewer
                .swapchain
                .acquire(viewer.executor.device_mut(), viewer.slot)?;
            require(matches!(acquired, AcquireResult::Minimized), || {
                format!("minimized result: {acquired:?}")
            })?;
            viewer.window.set_minimized(false);
            self.check = Check::Restore;
        }
        Ok(())
    }
}

struct App<'a> {
    device_slot: Option<&'a mut Option<VulkanDevice>>,
    viewer: Option<Viewer<'a>>,
    verify: Option<Verification>,
    error: Option<Box<dyn Error>>,
    cursor: Option<PhysicalPosition<f64>>,
    dragging: bool,
}

impl App<'_> {
    fn stop(&mut self, event_loop: &ActiveEventLoop, result: AppResult<()>) {
        let closed = self.viewer.take().map_or(Ok(()), Viewer::close);
        if let Err(error) = result.and(closed) {
            self.error.get_or_insert(error);
        }
        event_loop.exit();
    }
}

impl ApplicationHandler for App<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let Some(device_slot) = self.device_slot.take() else {
            return;
        };
        let window = event_loop.create_window(
            Window::default_attributes()
                .with_title("Bee Scene Viewer | Rasterization")
                .with_inner_size(PhysicalSize::new(START_SIZE[0], START_SIZE[1])),
        );
        match window
            .map_err(Into::into)
            .and_then(|window| Viewer::new(Rc::new(window), device_slot, self.verify.is_some()))
        {
            Ok(viewer) => self.viewer = Some(viewer),
            Err(error) => self.stop(event_loop, Err(error)),
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(viewer) = &mut self.viewer else {
            return;
        };
        if viewer.window.id() != window_id {
            return;
        }
        let result = (|| {
            match event {
                WindowEvent::CloseRequested => {
                    require(self.verify.is_none(), || {
                        "verification was interrupted".into()
                    })?;
                    return Ok(true);
                }
                WindowEvent::RedrawRequested => {
                    if let (Some(work), Some(verify)) = (viewer.draw()?, &mut self.verify) {
                        return verify.frame(viewer, work);
                    }
                }
                WindowEvent::KeyboardInput {
                    event,
                    is_synthetic: false,
                    ..
                } if self.verify.is_none() && event.state == ElementState::Pressed => {
                    viewer.key(event.logical_key)?
                }
                WindowEvent::MouseInput {
                    state,
                    button: MouseButton::Left,
                    ..
                } => {
                    self.dragging = state == ElementState::Pressed;
                }
                WindowEvent::Focused(false) => self.dragging = false,
                WindowEvent::CursorMoved { position, .. } => {
                    if let Some(previous) = self.cursor.replace(position) {
                        if self.dragging && self.verify.is_none() {
                            viewer.orbit(
                                [
                                    (position.x - previous.x) as f32,
                                    (position.y - previous.y) as f32,
                                ],
                                0.0,
                            )?;
                        }
                    }
                }
                WindowEvent::MouseWheel { delta, .. } if self.verify.is_none() => {
                    let zoom = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y,
                        MouseScrollDelta::PixelDelta(delta) => delta.y as f32 / 48.0,
                    };
                    viewer.orbit([0.0; 2], zoom)?;
                }
                _ => {}
            }
            Ok(false)
        })();
        match result {
            Ok(false) => {}
            Ok(true) => self.stop(event_loop, Ok(())),
            Err(error) => self.stop(event_loop, Err(error)),
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(viewer) = &mut self.viewer else {
            return;
        };
        if let Some(verify) = &mut self.verify {
            if let Err(error) = verify.poll(viewer) {
                self.stop(event_loop, Err(error));
                return;
            }
        }
        let visible = !window_extent(&viewer.window).contains(&0);
        event_loop.set_control_flow(if visible || self.verify.is_some() {
            ControlFlow::Poll
        } else {
            ControlFlow::Wait
        });
        if visible {
            viewer.window.request_redraw();
        }
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        if self.viewer.is_some() {
            self.stop(event_loop, Ok(()));
        }
    }
}

fn main() -> AppResult<()> {
    let verify = std::env::args().any(|arg| arg == "--verify");
    let event_loop = EventLoop::new()?;
    let mut device = None;
    let mut app = App {
        device_slot: Some(&mut device),
        viewer: None,
        verify: verify.then(|| Verification {
            check: Check::Raster,
            deadline: Instant::now() + Duration::from_secs(45),
        }),
        error: None,
        cursor: None,
        dragging: false,
    };
    let event_result = event_loop.run_app(&mut app);
    let app_error = app.error.take();
    drop(app);
    let log = device.as_ref().map(VulkanDevice::diagnostics);
    drop(device);
    if let Some(log) = log {
        require(log.error_count() == 0, || {
            format!(
                "{} Vulkan validation errors: {:#?}",
                log.error_count(),
                log.messages()
                    .into_iter()
                    .filter(|diagnostic| diagnostic.error)
                    .collect::<Vec<_>>()
            )
        })?;
    }
    event_result?;
    if let Some(error) = app_error {
        return Err(error);
    }
    if verify {
        println!("Scene viewer verification passed with zero Vulkan validation errors");
    }
    Ok(())
}
