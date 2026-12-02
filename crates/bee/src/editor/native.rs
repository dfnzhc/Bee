use super::{
    render::{FrameStats, Paint, Result, WorkbenchRenderer},
    Editor, Level,
};
use bee_renderer::FrameTarget;
use bee_rg::{ExecuteOptions, GraphExecutor};
use bee_rhi::{AcquireResult, Swapchain, SwapchainDesc};
use bee_rhi_vulkan::{
    DeviceOptions, DiagnosticSeverity, ValidationStatus, VulkanDevice, VulkanSwapchain,
};
use std::{
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, KeyEvent, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, KeyCode, NamedKey, PhysicalKey},
    window::{Window, WindowId},
};

#[path = "verify.rs"]
mod verify;

const SLOTS: u32 = 2;
const RETRY: Duration = Duration::from_millis(4);

struct Workbench {
    window: Rc<Window>,
    swapchain: VulkanSwapchain,
    executor: GraphExecutor<'static, VulkanDevice>,
    renderer: WorkbenchRenderer<VulkanDevice>,
    editor: Editor,
    input: egui_winit::State,
    clipboard: Option<arboard::Clipboard>,
    slot: u32,
    cursor: u64,
    wake: Option<Instant>,
    profile: bool,
    last: Option<FrameStats>,
    submitted: u64,
}

fn extent(window: &Window) -> [u32; 2] {
    if window.is_minimized() == Some(true) {
        [0, 0]
    } else {
        let size = window.inner_size();
        [size.width, size.height]
    }
}

fn paste_shortcut(logical: &Key, physical: PhysicalKey, modifiers: egui::Modifiers) -> bool {
    let physical_v = physical == PhysicalKey::Code(KeyCode::KeyV);
    match logical {
        Key::Named(NamedKey::Paste) => true,
        Key::Named(NamedKey::Insert) => cfg!(windows) && modifiers.shift,
        Key::Character(text) => {
            let is_v = egui::Key::from_name(text).map_or(physical_v, |key| key == egui::Key::V);
            modifiers.command_only() && is_v
        }
        Key::Unidentified(_) | Key::Dead(_) => modifiers.command_only() && physical_v,
        _ => false,
    }
}

impl Workbench {
    fn new(event_loop: &ActiveEventLoop, verify: bool, profile: bool) -> Result<Self> {
        let window = Rc::new(
            event_loop.create_window(
                Window::default_attributes()
                    .with_title("Bee")
                    .with_theme(Some(winit::window::Theme::Dark))
                    .with_inner_size(LogicalSize::new(1200, 800))
                    .with_min_inner_size(LogicalSize::new(780, 440)),
            )?,
        );
        let mut device = VulkanDevice::for_window(
            DeviceOptions {
                validation: verify || cfg!(debug_assertions),
                frame_slots: SLOTS,
                ..Default::default()
            },
            window.as_ref(),
        )?;
        if verify && device.validation_status() != ValidationStatus::Enabled {
            return Err(format!(
                "Vulkan validation unavailable: {:?}",
                device.validation_status()
            )
            .into());
        }
        let swapchain = device.create_swapchain(
            window.clone(),
            &SwapchainDesc {
                extent: extent(&window),
                frame_slots: SLOTS,
            },
        )?;
        let renderer = WorkbenchRenderer::new(&mut device)?;
        let settings = if verify {
            None
        } else {
            std::env::var_os("LOCALAPPDATA")
                .or_else(|| std::env::var_os("XDG_STATE_HOME"))
                .map(PathBuf::from)
                .map(|base| base.join("Bee").join("recent-projects.json"))
                .or_else(|| {
                    std::env::var_os("HOME")
                        .map(PathBuf::from)
                        .map(|base| base.join(".local/state/Bee/recent-projects.json"))
                })
        };
        let parent = window.clone();
        let mut editor = Editor::new(settings, move |directory| {
            let mut dialog = rfd::FileDialog::new().set_parent(parent.as_ref());
            if let Some(directory) = directory {
                dialog = dialog.set_directory(directory);
            }
            dialog.pick_folder()
        });
        editor.log_device(device.capabilities());
        editor.log(
            Level::Info,
            format!("Vulkan validation: {:?}", device.validation_status()),
        );
        let ctx = egui::Context::default();
        Editor::theme(&ctx);
        let input = egui_winit::State::new(
            ctx,
            egui::ViewportId::ROOT,
            window.as_ref(),
            Some(window.scale_factor() as f32),
            Some(winit::window::Theme::Dark),
            None,
        );
        let now = Instant::now();
        Ok(Self {
            window,
            swapchain,
            executor: GraphExecutor::from_device(device),
            renderer,
            editor,
            input,
            clipboard: arboard::Clipboard::new().ok(),
            slot: 0,
            cursor: 0,
            wake: Some(now),
            profile,
            last: None,
            submitted: 0,
        })
    }

    fn redraw(
        &mut self,
        event_loop: &ActiveEventLoop,
        verification: Option<&mut verify::Verification>,
    ) -> Result<()> {
        let now = Instant::now();
        self.wake = None;
        let size = extent(&self.window);
        self.swapchain.resize(size);
        if size.contains(&0) {
            self.editor.cancel_drag();
            self.editor.viewport.presented = None;
            self.renderer.invalidate_viewport();
            return Ok(());
        }
        if !self.executor.device().frame_slot_ready(self.slot)? {
            self.wake = Some(now + RETRY);
            return Ok(());
        }
        let frame = match self
            .swapchain
            .try_acquire(self.executor.device_mut(), self.slot)?
        {
            AcquireResult::Ready(frame) => frame,
            AcquireResult::Minimized => return Ok(()),
            AcquireResult::Retry => {
                self.wake = Some(now + RETRY);
                return Ok(());
            }
        };
        let diag = self.executor.device().diagnostics();
        if let Some((events, missed)) = diag.try_read(&mut self.cursor) {
            self.editor.console.drop_count(missed);
            for event in events {
                self.editor.log(
                    match event.severity {
                        DiagnosticSeverity::Warning => Level::Warning,
                        DiagnosticSeverity::Error => Level::Error,
                    },
                    event.message,
                );
            }
        }
        let ctx = self.input.egui_ctx().clone();
        let mut input = self.input.take_egui_input(&self.window);
        let scale = egui_winit::pixels_per_point(&ctx, &self.window);
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(frame.extent[0] as f32, frame.extent[1] as f32) / scale,
        ));
        let advance_samples = verification
            .as_ref()
            .is_none_or(|check| check.advance_samples());
        if let Some(check) = verification {
            check.input(&mut input);
        }
        let ui_start = Instant::now();
        let mut output = ctx.run_ui(input, |ui| {
            self.editor.update(ui);
        });
        let pixels_per_point = output.pixels_per_point;
        let primitives = ctx.tessellate(std::mem::take(&mut output.shapes), pixels_per_point);
        let prepare_ui = ui_start.elapsed();
        if let Some(clipboard) = &mut self.clipboard {
            for command in &output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    if let Err(error) = clipboard.set_text(text.as_str()) {
                        self.editor
                            .log(Level::Warning, format!("Could not copy text: {error}"));
                    }
                }
            }
        }
        self.input.handle_platform_output_with_event_loop(
            &self.window,
            event_loop,
            std::mem::take(&mut output.platform_output),
        );
        let delay = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |root| root.repaint_delay);

        self.window.pre_present_notify();
        let result = unsafe {
            self.renderer.draw(
                &mut self.executor,
                &mut self.editor,
                FrameTarget::Present {
                    frame,
                    format: self.swapchain.format(),
                },
                Paint {
                    pixels_per_point,
                    primitives: &primitives,
                    textures: &output.textures_delta,
                },
                ExecuteOptions {
                    frame_slot: self.slot,
                    profile_gpu: self.profile,
                    ..Default::default()
                },
                advance_samples,
                Some(&mut self.swapchain),
            )
        };
        output.textures_delta.clear();
        let stats = result?;
        if stats.view_error {
            self.wake = Some(now);
        }
        self.submitted += 1;
        if self.submitted == 1 {
            self.editor.log(
                Level::Info,
                format!(
                    "Zero-copy presentation: Vulkan swapchain ({:?}), render graph + UiPass",
                    self.swapchain.format()
                ),
            );
            self.wake = Some(now);
        }
        if self.profile {
            eprintln!("Bee frame {} {:?} viewport={:?} UI={prepare_ui:?} prepare={:?} record+submit={:?} graph_compiles={} work={:?} GPU={:?}",
                self.submitted, stats.extent, stats.viewport, stats.prepare, stats.execute,
                self.executor.compilation_count(), stats.scene, stats.timings);
        }
        let now = Instant::now();
        if let Some(repaint) = now.checked_add(delay) {
            self.schedule(repaint);
        }
        if self.editor.tracing()
            && stats.viewport.is_some()
            && self.editor.viewport.samples < u32::MAX
        {
            self.schedule(now);
        }
        self.last = Some(stats);
        self.slot = (self.slot + 1) % SLOTS;
        Ok(())
    }

    fn schedule(&mut self, at: Instant) {
        self.wake = Some(self.wake.map_or(at, |previous| previous.min(at)));
    }

    fn on_event(&mut self, event: &WindowEvent) -> egui_winit::EventResponse {
        // 用系统文本剪贴板填充 egui 的回退缓存，保留原有快捷键处理。
        if let (
            Some(clipboard),
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        state: ElementState::Pressed,
                        logical_key,
                        physical_key,
                        ..
                    },
                is_synthetic: false,
                ..
            },
        ) = (&mut self.clipboard, event)
        {
            let modifiers = self
                .input
                .egui_input()
                .events
                .iter()
                .rev()
                .find_map(|event| match event {
                    egui::Event::ModifiersChanged(modifiers) => Some(*modifiers),
                    egui::Event::WindowFocused(false) => Some(egui::Modifiers::NONE),
                    _ => None,
                })
                .unwrap_or_else(|| self.input.egui_ctx().input(|input| input.modifiers));
            if paste_shortcut(logical_key, *physical_key, modifiers) {
                self.input
                    .set_clipboard_text(clipboard.get_text().unwrap_or_default());
            }
        }
        self.input.on_window_event(&self.window, event)
    }

    fn close(mut self, verify: bool) -> Result<()> {
        let log = self.executor.device().diagnostics();
        let swapchain = self.swapchain.close(self.executor.device_mut());
        let renderer = self.renderer.close(self.executor.device_mut());
        let graph = self.executor.close();
        swapchain?;
        renderer?;
        graph?;
        if verify && log.error_count() != 0 {
            return Err(format!(
                "{} Vulkan validation errors: {:?}",
                log.error_count(),
                log.messages()
            )
            .into());
        }
        if verify {
            println!(
                "Bee verification passed: {} frames presented, zero Vulkan validation errors",
                self.submitted
            );
        }
        Ok(())
    }
}

struct App {
    workbench: Option<Workbench>,
    verify: Option<verify::Verification>,
    profile: bool,
    error: Option<Box<dyn std::error::Error>>,
}

impl App {
    fn stop(&mut self, event_loop: &ActiveEventLoop, error: Option<Box<dyn std::error::Error>>) {
        self.error = self.error.take().or(error);
        if let Some(workbench) = self.workbench.take() {
            if let Err(error) = workbench.close(self.verify.is_some() && self.error.is_none()) {
                self.error.get_or_insert(error);
            }
        }
        event_loop.exit();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.workbench.is_some() {
            return;
        }
        match Workbench::new(event_loop, self.verify.is_some(), self.profile) {
            Ok(workbench) => {
                self.workbench = Some(workbench);
            }
            Err(error) => self.stop(event_loop, Some(error)),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(app) = &mut self.workbench else {
            return;
        };
        if id != app.window.id() {
            return;
        }
        let event_response = app.on_event(&event);
        if event_response.repaint {
            app.schedule(Instant::now());
        }
        match event {
            WindowEvent::CloseRequested => {
                app.editor.request_exit();
                app.schedule(Instant::now());
            }
            WindowEvent::Resized(_)
            | WindowEvent::ScaleFactorChanged { .. }
            | WindowEvent::Occluded(_) => {
                if extent(&app.window).contains(&0) {
                    app.editor.cancel_drag();
                    app.editor.viewport.presented = None;
                    app.renderer.invalidate_viewport();
                } else {
                    app.editor.viewport.error = None;
                }
                app.schedule(Instant::now());
            }
            WindowEvent::RedrawRequested => {
                if let Err(error) = app.redraw(event_loop, self.verify.as_mut()) {
                    self.stop(event_loop, Some(error));
                    return;
                }
            }
            _ => {}
        }
        if app.editor.exiting() {
            self.stop(event_loop, None);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(app) = &mut self.workbench else {
            return;
        };
        let now = Instant::now();
        if let Some(verification) = &mut self.verify {
            match verification.advance(app) {
                Ok(()) if app.editor.exiting() => {
                    self.stop(event_loop, None);
                    return;
                }
                Ok(()) => app.schedule(now + RETRY),
                Err(error) => {
                    self.stop(event_loop, Some(error));
                    return;
                }
            }
        }
        if let Some(wake) = app.wake {
            if wake <= now {
                app.wake = None;
                if !extent(&app.window).contains(&0) {
                    app.window.request_redraw();
                } else if self.verify.is_some() {
                    app.schedule(now + RETRY);
                }
            }
        }
        let wake = if extent(&app.window).contains(&0) && self.verify.is_none() {
            None
        } else {
            app.wake
        };
        event_loop.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        if self.workbench.is_some() {
            self.stop(event_loop, None);
        }
    }
}

pub fn run(verify: bool, profile: bool) -> Result<()> {
    let event_loop = EventLoop::new()?;
    let mut app = App {
        workbench: None,
        verify: verify.then(verify::Verification::new).transpose()?,
        profile,
        error: None,
    };
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_shortcut_prefers_the_logical_layout() {
        let command = egui::Modifiers::COMMAND;
        let v = PhysicalKey::Code(KeyCode::KeyV);
        let other = PhysicalKey::Code(KeyCode::KeyC);
        assert!(paste_shortcut(&Key::Character("v".into()), other, command));
        assert!(!paste_shortcut(&Key::Character("c".into()), v, command));
        assert!(paste_shortcut(&Key::Dead(None), v, command));
        assert!(!paste_shortcut(
            &Key::Character("v".into()),
            v,
            egui::Modifiers::NONE
        ));
    }
}
