pub(crate) mod flow_editor;
mod transform;
mod viewport;
mod workbench;

use bee::scene_document::{PreparedScene, SceneDocument};
use bee_scene::SceneState;
use bee_vulkan::{Backend, DiagnosticLevel};
use flow_editor::FlowEditor;
use gpui::{
    actions, div, prelude::*, px, relative, rgb, size, App, Application, Bounds, Context,
    KeyBinding, Window, WindowBounds, WindowOptions,
};
use std::sync::Arc;
use transform::{InstanceKey, TransformEdit};
use viewport::Viewport;
use workbench::scene::Item;
use workbench::theme::{CONTENT, ERROR, MUTED, TEXT};
use workbench::Workbench;

actions!(bee, [FocusNext, FocusPrevious, SaveScene]);

pub(crate) struct Bee {
    viewport: Viewport,
    state: SceneState,
    selection: Option<(u64, Item)>,
    transform: Option<TransformEdit>,
    lines: Vec<String>,
    failed: bool,
    console: workbench::console::Console,
}

fn sharing_unavailable_reason() -> &'static str {
    "GPUI 0.2.2 does not expose Windows shared textures or synchronization"
}

impl Bee {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::with_device(&SceneDocument::builtin())
    }

    pub(crate) fn with_device(document: &SceneDocument) -> Self {
        // 先建立诊断通道，实例创建和设备失败消息也能保留。
        let mut console = workbench::console::Console::default();
        match bee_vulkan::Backend::new_with_diagnostics(
            cfg!(debug_assertions),
            console.sender.clone(),
        ) {
            Ok(backend) => {
                let report = &backend.report;
                let version = report.api_version;
                let mut lines = vec![
                    format!("Device: {}", report.name),
                    format!(
                        "Vulkan {}.{}.{} | Rasterization: available | Graphics queue: {}",
                        version >> 22,
                        (version >> 12) & 0x3ff,
                        version & 0xfff,
                        report.graphics_queue
                    ),
                    format!(
                        "Maximum 2D image: {} px | Color attachments: {}",
                        report.max_image_dimension_2d, report.max_color_attachments
                    ),
                    format!("Validation: {}", report.validation),
                    format!(
                        "GPU image sharing unavailable: {}",
                        sharing_unavailable_reason()
                    ),
                ];
                if report.ray_tracing_missing.is_empty() {
                    lines.push("Ray tracing: available".into());
                } else {
                    lines.push("Ray tracing: unavailable".into());
                    lines.extend(report.ray_tracing_missing.iter().cloned());
                }
                for line in &lines {
                    eprintln!("{line}");
                    console
                        .sender
                        .send(DiagnosticLevel::Info, "Device", line.clone());
                }
                console.drain();
                Self::with_scene(Some(Arc::new(backend)), lines, console, document)
                    .expect("valid initial scene")
            }
            Err(error) => Self::failure_with_console(format!("{error:#}"), console, document),
        }
    }

    #[cfg(test)]
    fn failure(reason: String) -> Self {
        Self::failure_with_console(
            reason,
            workbench::console::Console::default(),
            &SceneDocument::builtin(),
        )
    }

    fn failure_with_console(
        reason: String,
        mut console: workbench::console::Console,
        document: &SceneDocument,
    ) -> Self {
        let message = format!("Vulkan initialization failed: {reason}");
        eprintln!("{message}");
        console
            .sender
            .send(DiagnosticLevel::Error, "Device", message.clone());
        console.drain();
        Self::with_scene(None, vec![message], console, document).expect("valid initial scene")
    }

    fn with_scene(
        backend: Option<Arc<Backend>>,
        lines: Vec<String>,
        console: workbench::console::Console,
        document: &SceneDocument,
    ) -> Result<Self, String> {
        let scene = document.prepare(Viewport::path_unavailable(backend.as_deref()))?;
        Ok(Self {
            failed: backend.is_none(),
            viewport: Viewport::new(
                backend,
                console.sender.clone(),
                FlowEditor::new(scene.flow, scene.preview, scene.preview_reason),
            ),
            state: scene.state,
            selection: None,
            transform: None,
            lines,
            console,
        })
    }

    fn load_scene(&mut self, scene: PreparedScene, window: &mut Window, cx: &mut Context<Self>) {
        self.selection = None;
        self.transform = None;
        self.state = scene.state;
        let flow = FlowEditor::new(scene.flow, scene.preview, scene.preview_reason);
        self.viewport.load_flow(flow, &self.state, window, cx);
        cx.notify();
    }

    fn selected(&self) -> Option<Item> {
        self.selection.and_then(|(generation, item)| {
            (generation == self.viewport.scene_generation && item.exists(&self.state))
                .then_some(item)
        })
    }

    fn select(&mut self, generation: u64, item: Option<Item>, cx: &mut Context<Self>) {
        if !self.viewport.is_editing()
            && generation == self.viewport.scene_generation
            && item.is_none_or(|item| item.exists(&self.state))
            && self.selected() != item
        {
            self.selection = item.map(|item| (generation, item));
            self.transform = None;
            cx.notify();
        }
    }

    fn selected_instance(&self) -> Option<InstanceKey> {
        let Item::Instance(index) = self.selected()? else {
            return None;
        };
        Some(InstanceKey {
            generation: self.viewport.scene_generation,
            index,
        })
    }

    fn selected_transform(&self) -> Option<(InstanceKey, TransformEdit)> {
        let key = self.selected_instance()?;
        let matrix = self.state.scene().instances[key.index].transform;
        let edit = self
            .transform
            .filter(|edit| edit.matrix == matrix)
            .unwrap_or_else(|| TransformEdit::from_matrix(matrix));
        Some((key, edit))
    }

    fn commit_transform(
        &mut self,
        key: InstanceKey,
        edit: TransformEdit,
        cx: &mut Context<Self>,
    ) -> Result<bool, &'static str> {
        if self.selected_instance() != Some(key) {
            return Err("The selection has changed.");
        }
        if self.viewport.is_editing() {
            return Err("Finish the viewport drag first.");
        }
        let changed = self.state.set_instance_transform(key.index, edit.matrix)?;
        if changed {
            self.transform = Some(edit);
            cx.notify();
        }
        Ok(changed)
    }
}

impl Render for Bee {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let position = self.state.camera().position();
        let scene_info = [
            format!(
                "Scene data: {} instances",
                self.state.scene().instances.len()
            ),
            format!(
                "Camera: {:.2}, {:.2}, {:.2}",
                position.x, position.y, position.z
            ),
        ];
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .on_action(cx.listener(|_, _: &FocusNext, window, _| window.focus_next()))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, _| window.focus_prev()))
            .bg(rgb(CONTENT))
            .text_color(rgb(TEXT))
            .p_6()
            .child("Bee")
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    // 并排显示视口和设备报告。
                    .child(
                        self.viewport
                            .render(&self.state, self.selected_transform(), window, cx),
                    )
                    .child(
                        div()
                            .id("device-info")
                            .w(px(300.0))
                            .max_w(relative(0.4))
                            .flex_shrink_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .text_color(rgb(if self.failed { ERROR } else { MUTED }))
                            .child(self.viewport.flow.render(cx))
                            .child("Device information")
                            .children(
                                self.lines.iter().cloned().chain(scene_info).chain(
                                    self.viewport
                                        .error()
                                        .map(|error| format!("Viewport error: {error}")),
                                ),
                            ),
                    ),
            )
    }
}

fn main() {
    Application::new()
        .with_assets(gpui_component_assets::Assets)
        .run(|cx: &mut App| {
            gpui_component::init(cx);
            workbench::init_theme(cx);
            cx.bind_keys([
                KeyBinding::new("tab", FocusNext, None),
                KeyBinding::new("shift-tab", FocusPrevious, None),
                KeyBinding::new("ctrl-s", SaveScene, None),
                KeyBinding::new("ctrl-w", gpui_component::dock::ClosePanel, None),
            ]);
            let bounds = Bounds::centered(None, size(px(1200.0), px(800.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some("Bee".into()),
                        ..gpui_component::TitleBar::title_bar_options()
                    }),
                    ..Default::default()
                },
                |window, cx| {
                    let bee = cx.new(|_| Bee::with_device(&SceneDocument::blank()));
                    let workbench = cx.new(|cx| Workbench::start(bee, window, cx));
                    cx.new(|cx| gpui_component::Root::new(workbench, window, cx))
                },
            )
            .expect("Failed to open the Bee window");
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpui_component_uses_shared_gpui_and_loads_dock_icons() {
        use gpui::AssetSource;

        let app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        assert!(gpui_component_assets::Assets
            .load("icons/ellipsis.svg")
            .unwrap()
            .is_some());
    }

    #[test]
    fn sharing_reports_missing_gpui_interop() {
        let reason = sharing_unavailable_reason();
        assert!(reason.contains("GPUI 0.2.2"));
        assert!(reason.contains("shared textures"));
        assert!(reason.contains("synchronization"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires Vulkan and Direct3D 11 graphics devices"]
    fn probe_gpui_and_vulkan_adapters_without_a_window() -> Result<(), Box<dyn std::error::Error>> {
        use windows::core::Interface;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::{
            D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_11_1,
        };
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS, D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS,
            D3D11_SDK_VERSION,
        };
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory2, IDXGIAdapter1, IDXGIFactory6, DXGI_CREATE_FACTORY_FLAGS,
        };

        // 按 GPUI 的要求筛选适配器，再比较它与 Vulkan 的 LUID。
        let backend = bee_vulkan::Backend::new(true)?;
        let report = backend.probe_sharing()?;
        let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
        let mut selected = None;
        for index in 0.. {
            let Ok(adapter) = (unsafe { factory.EnumAdapters(index) }) else {
                break;
            };
            let adapter: IDXGIAdapter1 = adapter.cast()?;
            let mut device = None;
            if unsafe {
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[
                        D3D_FEATURE_LEVEL_11_1,
                        D3D_FEATURE_LEVEL_11_0,
                        D3D_FEATURE_LEVEL_10_1,
                    ]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )
            }
            .is_err()
            {
                continue;
            }
            let mut features = D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS::default();
            let Some(device) = device else { continue };
            if unsafe {
                device.CheckFeatureSupport(
                    D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS,
                    &mut features as *mut _ as _,
                    std::mem::size_of_val(&features) as u32,
                )
            }
            .is_err()
                || !features
                    .ComputeShaders_Plus_RawAndStructuredBuffers_Via_Shader_4_x
                    .as_bool()
            {
                continue;
            }
            let desc = unsafe { adapter.GetDesc1() }?;
            let mut luid = [0u8; 8];
            luid[..4].copy_from_slice(&desc.AdapterLuid.LowPart.to_le_bytes());
            luid[4..].copy_from_slice(&desc.AdapterLuid.HighPart.to_le_bytes());
            selected = Some((
                String::from_utf16_lossy(&desc.Description)
                    .trim_matches(char::from(0))
                    .to_owned(),
                luid,
            ));
            break;
        }
        let (name, dxgi_luid) = selected.ok_or("no usable Direct3D 11 adapter")?;
        println!("GPUI adapter selection: {name}, LUID {dxgi_luid:02x?}");
        println!("Vulkan sharing probe: {report:?}");
        println!(
            "Adapter LUIDs match: {}",
            report.device_luid == Some(dxgi_luid)
        );
        Ok(())
    }

    #[test]
    fn unavailable_device_is_shown_as_an_error() {
        if std::env::var_os("BEE_TEST_NO_DRIVER").is_some() {
            let view = Bee::new();
            assert!(view.failed);
            assert!(view.lines[0].contains("Vulkan initialization failed"));
            assert!(view
                .console
                .visible()
                .any(|message| message.level == DiagnosticLevel::Error
                    && message.message == view.lines[0]));
            assert!(
                view.lines[0].contains("could not create the Vulkan instance")
                    || view.lines[0].contains("no usable Vulkan graphics device")
                    || view.lines[0].contains("could not load the Vulkan loader"),
                "{}",
                view.lines[0]
            );
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::unavailable_device_is_shown_as_an_error",
                "--nocapture",
            ])
            .env("BEE_TEST_NO_DRIVER", "1")
            .env("VK_DRIVER_FILES", "bee-no-such-vulkan-driver.json")
            .env("VK_ICD_FILENAMES", "bee-no-such-vulkan-driver.json")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
