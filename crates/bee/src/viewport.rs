mod gizmo;
mod picking;
mod queue;

#[cfg(test)]
mod preview_acceptance;
#[cfg(test)]
mod project_acceptance;

use super::transform::{InstanceKey, TransformEdit};
use super::workbench::scene::Item;
use super::workbench::theme::{
    ACCENT, BORDER, CHROME, CONTENT, ERROR, ERROR_BG, HOVER, MUTED, SELECTED, TEXT, WARNING,
    WARNING_BG,
};
use crate::flow_editor::FlowEditor;
use crate::Bee;
use bee::scene_document::{PreparedScene, SceneDocument};
use bee_renderer::Module;
use bee_scene::{DisplayParameters, SceneState, Versions};
use bee_vulkan::{Backend, DiagnosticLevel, DiagnosticSender, TestImage};
use gizmo::{Drag, Gizmo, HandleId, Tool};
use gpui::{
    canvas, div, prelude::*, px, rgb, Bounds, Context, Corners, DispatchPhase, EventEmitter,
    FocusHandle, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, RenderImage, Window,
};
use gpui_component::{tooltip::Tooltip, StyledExt};
use picking::{CanvasRegion, FrameScene};
use queue::{Completed, Preview, RenderQueue, Request};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;

type Extent = (u32, u32);

struct PaintedFrame {
    image: Arc<RenderImage>,
    scene: FrameScene,
    region: CanvasRegion,
    gizmo: Option<Gizmo>,
    gizmo_key: Option<InstanceKey>,
}

#[derive(Clone, Copy)]
enum CameraGesture {
    Click(Point<Pixels>),
    Orbit(Point<Pixels>),
}

fn crossed_click_threshold(start: Point<Pixels>, end: Point<Pixels>) -> bool {
    let delta = end - start;
    f32::from(delta.x).hypot(f32::from(delta.y)) >= 4.0
}

impl Bee {
    fn select_gizmo_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        if self.viewport.is_editing() || (tool != Tool::Move && self.selected_has_shear()) {
            return;
        }
        if self.viewport.tool != tool {
            self.viewport.tool = tool;
            self.viewport.notify_frame(cx);
        }
    }

    pub(crate) fn selected_has_shear(&self) -> bool {
        self.selected_transform()
            .is_some_and(|(_, edit)| edit.components.is_none())
    }

    fn begin_pointer(
        &mut self,
        cursor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.viewport.is_editing() {
            cx.stop_propagation();
            return;
        }
        window.focus(self.viewport.canvas_focus.as_ref().unwrap());
        self.viewport.drag = self.selected_transform().and_then(|(key, edit)| {
            let painted = self.viewport.painted.borrow();
            let frame = painted.as_ref()?;
            // 等新矩阵实际绘出后，再允许从对应的手柄位置开始下一次拖动。
            if frame.gizmo_key != Some(key)
                || frame
                    .scene
                    .snapshot
                    .scene
                    .instances
                    .get(key.index)?
                    .transform
                    != edit.matrix
            {
                return None;
            }
            frame.gizmo.as_ref()?.start_drag(key, edit, cursor)
        });
        if self.viewport.is_editing() {
            self.viewport.gesture += 1;
            self.viewport.camera_gesture = None;
            cx.stop_propagation();
        } else {
            self.viewport.camera_gesture = Some(CameraGesture::Click(cursor));
        }
    }

    fn move_pointer(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = &mut self.viewport.drag {
            if event.pressed_button != Some(MouseButton::Left) {
                self.viewport.cancel_drag(&self.state, window, cx);
            } else if drag.update(event.position) {
                self.viewport.start(&self.state, window, cx);
                cx.notify();
            }
            cx.stop_propagation();
        } else {
            self.move_camera_gesture(event, window, cx);
            self.update_gizmo_hover(event.position, cx);
        }
    }

    fn release_pointer(
        &mut self,
        cursor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = self.viewport.drag.take() {
            let _ = self.commit_transform(drag.key, drag.candidate, cx);
            if drag.previewed {
                // 结束手势的接收范围，补交提交状态，即使拖回了起始矩阵。
                self.viewport.versions = Some(self.state.versions());
                self.viewport.start(&self.state, window, cx);
            }
            cx.notify();
            cx.stop_propagation();
        } else {
            self.finish_camera_gesture(cursor, cx);
        }
    }

    fn update_gizmo_hover(&mut self, cursor: Point<Pixels>, cx: &mut Context<Self>) {
        let hovered = self
            .viewport
            .painted
            .borrow()
            .as_ref()
            .and_then(|frame| frame.gizmo.as_ref()?.hit(cursor))
            .map(|handle| handle.id);
        if self.viewport.hovered_handle != hovered {
            self.viewport.hovered_handle = hovered;
            self.viewport.notify_frame(cx);
        }
    }

    fn move_camera_gesture(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gesture) = self.viewport.camera_gesture else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.viewport.camera_gesture = None;
            return;
        }
        let previous = match gesture {
            CameraGesture::Click(start) if !crossed_click_threshold(start, event.position) => {
                return
            }
            CameraGesture::Click(start) | CameraGesture::Orbit(start) => start,
        };
        self.viewport.camera_gesture = Some(CameraGesture::Orbit(event.position));
        let delta = event.position - previous;
        let mut camera = self.state.camera();
        if camera.orbit(delta.x.into(), delta.y.into()) && self.state.set_camera(camera) {
            self.viewport
                .synchronize(self.viewport.extent, &self.state, window, cx);
        }
    }

    fn finish_camera_gesture(&mut self, cursor: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(CameraGesture::Click(start)) = self.viewport.camera_gesture.take() else {
            return;
        };
        if crossed_click_threshold(start, cursor) {
            return;
        }
        let pick = {
            let painted = self.viewport.painted.borrow();
            painted
                .as_ref()
                .filter(|frame| frame.region.visible.contains(&cursor))
                .map(|frame| {
                    (
                        frame.scene.generation,
                        frame.region.pick(&frame.scene, cursor).map(Item::Instance),
                    )
                })
        };
        if let Some((generation, item)) = pick {
            self.select(generation, item, cx);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderMode {
    Raster,
    Path,
}

impl RenderMode {
    fn from_source(source: Module) -> Self {
        match source {
            Module::Rasterization => Self::Raster,
            Module::PathTracing => Self::Path,
            _ => unreachable!("validated scene source"),
        }
    }
}

pub(crate) struct ViewportChanged;
impl EventEmitter<ViewportChanged> for Bee {}

#[cfg(test)]
thread_local! {
    static PAINTED_IMAGES: std::cell::Cell<(usize, Option<(Bounds<Pixels>, gpui::ImageId)>)> =
        const { std::cell::Cell::new((0, None)) };
}

pub struct Viewport {
    backend: Option<Arc<Backend>>,
    diagnostics: DiagnosticSender,
    extent: Option<Extent>,
    versions: Option<Versions>,
    generation: u64,
    pub(crate) scene_generation: u64,
    history_epoch: u64,
    displayed_sequence: u64,
    queue: Option<RenderQueue>,
    docked: bool,
    closing: bool,
    active: bool,
    zoom_hidden: bool,
    image: Option<Arc<RenderImage>>,
    painted: Rc<RefCell<Option<PaintedFrame>>>,
    image_scene: Option<FrameScene>,
    image_versions: Option<Versions>,
    error: Option<String>,
    camera_gesture: Option<CameraGesture>,
    drag: Option<Drag>,
    gesture: u64,
    tool: Tool,
    local_axes: bool,
    hovered_handle: Option<HandleId>,
    canvas_focus: Option<FocusHandle>,
    mode: RenderMode,
    path_focus: Option<FocusHandle>,
    samples: u32,
    pub(crate) flow: FlowEditor,
    #[cfg(test)]
    render_delay: Option<Duration>,
}

impl Viewport {
    pub fn new(
        backend: Option<Arc<Backend>>,
        diagnostics: DiagnosticSender,
        flow: FlowEditor,
    ) -> Self {
        if backend.is_some() {
            diagnostics.send(
                DiagnosticLevel::Info,
                "Viewport",
                "Image presentation: async Vulkan readback",
            );
        }
        Self {
            backend,
            diagnostics,
            extent: None,
            versions: None,
            generation: 0,
            scene_generation: 0,
            history_epoch: 0,
            displayed_sequence: 0,
            queue: None,
            docked: false,
            closing: false,
            active: true,
            zoom_hidden: false,
            image: None,
            painted: Rc::default(),
            image_scene: None,
            image_versions: None,
            error: None,
            camera_gesture: None,
            drag: None,
            gesture: 0,
            tool: Tool::Move,
            local_axes: false,
            hovered_handle: None,
            canvas_focus: None,
            mode: RenderMode::from_source(flow.prepared().source()),
            path_focus: None,
            samples: 0,
            flow,
            #[cfg(test)]
            render_delay: None,
        }
    }

    fn notice(&self) -> Option<(DiagnosticLevel, String)> {
        let error = if let Some(error) = &self.error {
            format!("Viewport error: {error} | See Console")
        } else if let Some(error) = self.flow.error() {
            format!("{error} | See Render Flow")
        } else if self.backend.is_none() {
            "Viewport unavailable | See Console".into()
        } else {
            return self.flow.preview_reason().map(|reason| {
                (
                    DiagnosticLevel::Warning,
                    format!("Raster preview | Path tracing unavailable: {reason}"),
                )
            });
        };
        Some((DiagnosticLevel::Error, error))
    }

    pub(crate) fn path_unavailable(backend: Option<&Backend>) -> Option<String> {
        match backend {
            None => Some("Vulkan device unavailable".into()),
            Some(backend) if !backend.report.ray_tracing_missing.is_empty() => {
                Some(backend.report.ray_tracing_missing.join(", "))
            }
            _ => None,
        }
    }

    pub(crate) fn prepare_scene(&self, document: &SceneDocument) -> Result<PreparedScene, String> {
        document.prepare_with_previous(
            Self::path_unavailable(self.backend.as_deref()),
            Some(self.flow.prepared()),
        )
    }

    pub(crate) fn load_flow(
        &mut self,
        flow: FlowEditor,
        state: &SceneState,
        window: &mut Window,
        cx: &mut Context<Bee>,
    ) {
        self.mode = RenderMode::from_source(flow.prepared().source());
        self.flow = flow;
        self.camera_gesture = None;
        self.drag = None;
        self.versions = None;
        // 新旧场景的版本号可能相同，呈现和累积历史分别切换代际。
        self.generation = self.generation.wrapping_add(1);
        self.scene_generation += 1;
        self.history_epoch += 1;
        self.drop_image();
        self.synchronize(self.extent, state, window, cx);
    }

    fn mode_button(
        &self,
        mode: RenderMode,
        unavailable: Option<&str>,
        focus: Option<&FocusHandle>,
        cx: &Context<Bee>,
    ) -> impl IntoElement {
        let active = self.backend.is_some() && self.mode == mode;
        let (id, index) = match mode {
            RenderMode::Raster => ("raster-mode", 0),
            RenderMode::Path => ("path-mode", 1),
        };
        let label = match (mode, active, unavailable.is_some()) {
            (RenderMode::Raster, true, _) => "Raster (active)",
            (RenderMode::Raster, false, _) => "Raster",
            (RenderMode::Path, _, true) => "Path tracing unavailable",
            (RenderMode::Path, true, false) => "Path tracing (active)",
            (RenderMode::Path, false, false) => "Path tracing",
        };
        div()
            .id(id)
            .debug_selector(move || id.into())
            .tab_index(index)
            .when_some(focus, |button, focus| button.track_focus(focus))
            .when(unavailable.is_none(), |button| button.cursor_pointer())
            .flex()
            .items_center()
            .justify_center()
            .px_2()
            .h(px(24.0))
            .flex_shrink_0()
            .rounded_sm()
            .border_1()
            .border_color(rgb(if active { SELECTED } else { CHROME }))
            .bg(rgb(if active {
                SELECTED
            } else if unavailable.is_some() {
                WARNING_BG
            } else {
                CONTENT
            }))
            .text_color(rgb(if unavailable.is_some() { WARNING } else { TEXT }))
            .when(!active && unavailable.is_none(), |button| {
                button.hover(|style| style.bg(rgb(HOVER)))
            })
            .when(active, |button| button.font_semibold())
            .focus(|style| style.border_color(rgb(ACCENT)))
            .when_some(unavailable, |button, reason| {
                let text = format!("Path tracing unavailable: {reason}");
                button.tooltip(move |window, cx| {
                    Tooltip::new(text.clone())
                        .max_w(px(400.0))
                        .build(window, cx)
                })
            })
            .child(label)
            .on_click(
                cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                    // 键盘由按下事件处理，松开时合成的点击不再切换模式。
                    match event {
                        gpui::ClickEvent::Mouse(_) => {
                            view.viewport.select_mode(mode, &mut view.state, window, cx);
                        }
                        gpui::ClickEvent::Keyboard(_) => cx.stop_propagation(),
                    }
                }),
            )
            .on_key_down(
                cx.listener(move |view, event: &gpui::KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        // 模式按钮接收的按键不应继续触发抽屉入口。
                        cx.stop_propagation();
                        view.viewport.select_mode(mode, &mut view.state, window, cx);
                    }
                }),
            )
    }

    pub(crate) fn status(&self) -> (&'static str, u32) {
        if self.backend.is_none() || self.error.is_some() {
            ("Viewport unavailable", ERROR)
        } else if self.flow.preview_reason().is_some() {
            ("Raster preview", WARNING)
        } else if self.mode == RenderMode::Path {
            ("Accumulating", ACCENT)
        } else {
            ("Raster ready", ACCENT)
        }
    }

    fn toolbar(&mut self, shear: bool, cx: &mut Context<Bee>) -> impl IntoElement {
        let path_focus = self
            .path_focus
            .get_or_insert_with(|| cx.focus_handle().tab_index(1).tab_stop(true))
            .clone();
        let unavailable = Self::path_unavailable(self.backend.as_deref());
        let (tool, local) = self.tool.settings(self.local_axes, shear);
        div()
            .id("viewport-toolbar")
            .debug_selector(|| "viewport-toolbar".into())
            .flex()
            .items_center()
            .gap_1()
            .px_1p5()
            .h(px(30.0))
            .w_full()
            .min_w_0()
            .overflow_x_scroll()
            .whitespace_nowrap()
            .text_size(px(12.0))
            .tab_group()
            .child(self.mode_button(RenderMode::Raster, None, None, cx))
            .child(self.mode_button(
                RenderMode::Path,
                unavailable.as_deref(),
                Some(&path_focus),
                cx,
            ))
            .when(self.mode == RenderMode::Path, |toolbar| {
                toolbar.child(
                    div()
                        .id("viewport-samples")
                        .debug_selector(|| "viewport-samples".into())
                        .flex_shrink_0()
                        .min_w(px(92.0))
                        .rounded_sm()
                        .bg(rgb(CONTENT))
                        .px_2()
                        .text_color(rgb(MUTED))
                        .child(format!("Samples: {}", self.samples)),
                )
            })
            .children(
                [
                    ("gizmo-move", "Move W", Tool::Move),
                    ("gizmo-rotate", "Rotate E", Tool::Rotate),
                    ("gizmo-scale", "Scale R", Tool::Scale),
                ]
                .into_iter()
                .enumerate()
                .map(|(index, (id, label, option))| {
                    let disabled = shear && option != Tool::Move;
                    Self::gizmo_button(
                        id,
                        label,
                        2 + index as isize,
                        tool == option,
                        disabled,
                        disabled
                            .then_some("A sheared transform supports world-axis movement only."),
                        cx.listener(move |view, _, _, cx| view.select_gizmo_tool(option, cx)),
                    )
                }),
            )
            .child(Self::gizmo_button(
                "gizmo-space",
                if local { "Local" } else { "World" },
                5,
                false,
                shear || tool == Tool::Scale,
                if shear {
                    Some("A sheared transform supports world-axis movement only.")
                } else if tool == Tool::Scale {
                    Some("Scaling always uses the instance's local axes.")
                } else {
                    Some("Switch between world and local axes.")
                },
                cx.listener(|view, _, _, cx| {
                    if !view.viewport.is_editing()
                        && !view.selected_has_shear()
                        && view.viewport.tool != Tool::Scale
                    {
                        view.viewport.local_axes = !view.viewport.local_axes;
                        view.viewport.notify_frame(cx);
                    }
                }),
            ))
            .child(div().flex_1())
            .child(div().text_color(rgb(MUTED)).child("Perspective"))
    }

    fn gizmo_button(
        id: &'static str,
        label: &'static str,
        tab: isize,
        active: bool,
        disabled: bool,
        tooltip: Option<&'static str>,
        action: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .tab_index(tab)
            .tab_stop(true)
            .flex_shrink_0()
            .h(px(24.0))
            .flex()
            .items_center()
            .px_1p5()
            .rounded_sm()
            .border_1()
            .border_color(rgb(if active { SELECTED } else { CHROME }))
            .bg(rgb(if active { SELECTED } else { CONTENT }))
            .text_color(rgb(if disabled { MUTED } else { TEXT }))
            .focus(|style| style.border_color(rgb(ACCENT)))
            .when(!disabled, |button| {
                button
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(HOVER)))
                    .on_click(action)
            })
            .when_some(tooltip, |button, message| {
                button.tooltip(move |window, cx| Tooltip::new(message).build(window, cx))
            })
            .child(label)
    }

    pub fn render(
        &mut self,
        state: &SceneState,
        selection: Option<(InstanceKey, TransformEdit)>,
        window: &mut Window,
        cx: &mut Context<Bee>,
    ) -> impl IntoElement {
        let extent = self.extent;
        let versions = state.versions();
        let requested_versions = self.versions;
        let generation = self.generation;
        let image = self.image.clone().zip(self.image_scene.clone());
        let painted = self.painted.clone();
        let resize_view = cx.weak_entity();
        let error_view = resize_view.clone();
        let gesture_view = resize_view.clone();
        let shear = selection.is_some_and(|(_, edit)| edit.components.is_none());
        let toolbar = self.toolbar(shear, cx);
        let canvas_focus = self
            .canvas_focus
            .get_or_insert_with(|| {
                let focus = cx.focus_handle();
                cx.on_blur(&focus, window, |view, window, cx| {
                    view.viewport.camera_gesture = None;
                    view.viewport.cancel_drag(&view.state, window, cx);
                })
                .detach();
                cx.observe_window_activation(window, |view, window, cx| {
                    if !window.is_window_active() {
                        view.viewport.camera_gesture = None;
                        view.viewport.cancel_drag(&view.state, window, cx);
                    }
                })
                .detach();
                focus
            })
            .clone();
        let drag_region = self.drag.as_ref().map(|drag| drag.region);
        let display_selection =
            selection.map(|(key, edit)| (key, self.preview_for(key).unwrap_or(edit)));
        let (tool, local_axes) = (self.tool, self.local_axes);
        let unavailable = Self::path_unavailable(self.backend.as_deref());
        let show_path_reason = unavailable.is_some()
            && self
                .path_focus
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window));
        let drawn_extent = extent.filter(|_| image.is_some());
        let notice = unavailable
            .as_deref()
            .filter(|_| show_path_reason)
            .map(|reason| {
                let prefix = if self.flow.preview_reason().is_some() {
                    "Raster preview | "
                } else {
                    ""
                };
                (
                    DiagnosticLevel::Warning,
                    format!("{prefix}Path tracing unavailable: {reason}"),
                )
            })
            .or_else(|| self.notice());
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            // 工具栏随画布宽度裁剪，停靠标签独立保留拖动区域。
            .child(
                div()
                    .flex_shrink_0()
                    .bg(rgb(CHROME))
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(toolbar),
            )
            .child(
                div()
                    .id("scene-canvas")
                    .debug_selector(|| "scene-canvas".into())
                    .track_focus(&canvas_focus)
                    .tab_index(6)
                    .tab_stop(true)
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .bg(rgb(CONTENT))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                            view.begin_pointer(event.position, window, cx);
                        }),
                    )
                    .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                        if !view
                            .viewport
                            .canvas_focus
                            .as_ref()
                            .unwrap()
                            .is_focused(window)
                            || event.keystroke.modifiers.modified()
                        {
                            return;
                        }
                        let tool = match event.keystroke.key.as_str() {
                            "w" => Tool::Move,
                            "e" => Tool::Rotate,
                            "r" => Tool::Scale,
                            "escape" if view.viewport.is_editing() => {
                                view.viewport.cancel_drag(&view.state, window, cx);
                                cx.stop_propagation();
                                return;
                            }
                            _ => return,
                        };
                        cx.stop_propagation();
                        view.select_gizmo_tool(tool, cx);
                    }))
                    .on_scroll_wheel(cx.listener(
                        |view, event: &gpui::ScrollWheelEvent, window, cx| {
                            if view.viewport.is_editing() {
                                cx.stop_propagation();
                                return;
                            }
                            if matches!(view.viewport.camera_gesture, Some(CameraGesture::Click(_)))
                            {
                                view.viewport.camera_gesture = None;
                            }
                            let scroll = f32::from(event.delta.pixel_delta(px(20.0)).y);
                            let mut camera = view.state.camera();
                            if camera.zoom(scroll) && view.state.set_camera(camera) {
                                view.viewport.synchronize(
                                    view.viewport.extent,
                                    &view.state,
                                    window,
                                    cx,
                                );
                            }
                        },
                    ))
                    .child(
                        canvas(
                            move |bounds, window, cx| {
                                // 布局提供物理尺寸，也补齐尚未同步的场景状态。
                                let next = physical_extent(bounds, window.scale_factor());
                                let moved =
                                    drag_region.is_some_and(|region| region.bounds != bounds);
                                if next != extent || requested_versions != Some(versions) || moved {
                                    window.defer(cx, move |window, cx| {
                                        resize_view
                                            .update(cx, |view, cx| {
                                                if view.viewport.generation == generation
                                                    && view.viewport.active
                                                    && !view.viewport.zoom_hidden
                                                {
                                                    if moved && next == view.viewport.extent {
                                                        view.viewport.cancel_drag(
                                                            &view.state,
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                    view.viewport.synchronize(
                                                        next,
                                                        &view.state,
                                                        window,
                                                        cx,
                                                    )
                                                }
                                            })
                                            .ok();
                                    });
                                }
                                (next == extent).then_some(image).flatten()
                            },
                            move |bounds, image, window, cx| {
                                // 按下归画布，之后在整个窗口追踪移动和释放。
                                let moving = gesture_view.clone();
                                window.on_mouse_event(
                                    move |event: &MouseMoveEvent, phase, window, cx| {
                                        if phase == DispatchPhase::Capture {
                                            let _ = moving.update(cx, |view, cx| {
                                                view.move_pointer(event, window, cx)
                                            });
                                        }
                                    },
                                );
                                let releasing = gesture_view.clone();
                                window.on_mouse_event(
                                    move |event: &MouseUpEvent, phase, window, cx| {
                                        if phase == DispatchPhase::Capture
                                            && event.button == MouseButton::Left
                                        {
                                            let _ = releasing.update(cx, |view, cx| {
                                                view.release_pointer(event.position, window, cx)
                                            });
                                        }
                                    },
                                );
                                // 退役的是已绘入 GPUI 场景的纹理，不是尚未绘制的 CPU 帧。
                                let mut next_painted = None;
                                if let Some((image, scene)) = image {
                                    let id = image.id;
                                    let result = window.paint_image(
                                        bounds,
                                        Corners::default(),
                                        image.clone(),
                                        0,
                                        false,
                                    );
                                    if result.is_ok() {
                                        let visible =
                                            bounds.intersect(&window.content_mask().bounds);
                                        let region = CanvasRegion {
                                            bounds,
                                            visible,
                                            extent: scene.extent,
                                        };
                                        let gizmo = display_selection.and_then(|(key, current)| {
                                            if key.generation != scene.generation {
                                                return None;
                                            }
                                            let matrix = scene
                                                .snapshot
                                                .scene
                                                .instances
                                                .get(key.index)?
                                                .transform;
                                            let edit = if matrix == current.matrix {
                                                current
                                            } else {
                                                TransformEdit::from_matrix(matrix)
                                            };
                                            Gizmo::new(
                                                region,
                                                scene.snapshot.camera,
                                                edit,
                                                tool,
                                                local_axes,
                                            )
                                        });
                                        if let Some(gizmo) = &gizmo {
                                            gizmo.paint(window, cx);
                                        }
                                        next_painted = Some(PaintedFrame {
                                            image,
                                            region,
                                            scene,
                                            gizmo,
                                            gizmo_key: display_selection.map(|(key, _)| key),
                                        });
                                        #[cfg(test)]
                                        PAINTED_IMAGES
                                            .set((PAINTED_IMAGES.get().0 + 1, Some((visible, id))));
                                    }
                                    if let Err(error) = result {
                                        let reason = format!("GPUI image upload failed: {error:#}");
                                        window.defer(cx, move |window, cx| {
                                            error_view
                                                .update(cx, |view, cx| {
                                                    // 旧图像上传失败时不能清除已替换的新图像。
                                                    if view
                                                        .viewport
                                                        .image
                                                        .as_ref()
                                                        .map(|image| image.id)
                                                        == Some(id)
                                                    {
                                                        view.viewport.cancel_drag(
                                                            &view.state,
                                                            window,
                                                            cx,
                                                        );
                                                        view.viewport.fail(reason, window);
                                                        cx.notify();
                                                    }
                                                })
                                                .ok();
                                        });
                                    }
                                }
                                let mut painted = painted.borrow_mut();
                                let next_id = next_painted.as_ref().map(|frame| frame.image.id);
                                if let Some(old) = std::mem::replace(&mut *painted, next_painted) {
                                    if Some(old.image.id) != next_id {
                                        window.defer(cx, move |window, _| {
                                            if let Err(error) = window.drop_image(old.image) {
                                                eprintln!(
                                                    "Could not release GPUI image: {error:#}"
                                                );
                                            }
                                        });
                                    }
                                }
                            },
                        )
                        .size_full(),
                    )
                    .when_some(drawn_extent, |canvas, (width, height)| {
                        canvas.child(
                            div()
                                .absolute()
                                .left_3()
                                .bottom_3()
                                .right_3()
                                .flex()
                                .justify_between()
                                .gap_2()
                                .text_size(px(11.0))
                                .text_color(rgb(TEXT))
                                .child(
                                    div()
                                        .rounded_sm()
                                        .bg(gpui::rgba(0x191919d9))
                                        .px_1p5()
                                        .child("Click to select · Drag to orbit · Scroll to zoom"),
                                )
                                .child(
                                    div()
                                        .rounded_sm()
                                        .bg(gpui::rgba(0x191919d9))
                                        .px_1p5()
                                        .child(format!("{width} × {height}")),
                                ),
                        )
                    })
                    .when_some(notice, |canvas, (level, notice)| {
                        let tooltip = notice.clone();
                        let warning = level == DiagnosticLevel::Warning;
                        canvas.child(
                            div().absolute().left_2().right_2().top_2().flex().child(
                                div()
                                    .id("viewport-notice")
                                    .debug_selector(|| "viewport-notice".into())
                                    .min_w_0()
                                    .max_h(px(96.0))
                                    .overflow_y_scroll()
                                    .rounded_sm()
                                    .bg(rgb(if warning { WARNING_BG } else { ERROR_BG }))
                                    .px_2()
                                    .py_1()
                                    .text_size(px(12.0))
                                    .text_color(rgb(if warning { WARNING } else { ERROR }))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tooltip.clone())
                                            .max_w(px(400.0))
                                            .build(window, cx)
                                    })
                                    .child(
                                        div()
                                            .when(show_path_reason, |text| {
                                                text.debug_selector(|| {
                                                    "viewport-path-reason".into()
                                                })
                                            })
                                            .child(notice),
                                    ),
                            ),
                        )
                    }),
            )
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn extent(&self) -> Option<Extent> {
        self.extent
    }

    fn select_mode(
        &mut self,
        mode: RenderMode,
        state: &mut SceneState,
        window: &mut Window,
        cx: &mut Context<Bee>,
    ) {
        if self.is_editing() || (self.mode == mode && self.flow.preview_reason().is_none()) {
            return;
        }
        let source = match mode {
            RenderMode::Raster => Module::Rasterization,
            RenderMode::Path => Module::PathTracing,
        };
        match self.flow.select_source(source) {
            Ok(()) => self.apply_flow(state, window, cx),
            Err(error) => {
                eprintln!("Render Flow: {error}");
                self.diagnostics
                    .send(DiagnosticLevel::Error, "Render Flow", error);
                cx.notify();
            }
        }
    }

    pub(crate) fn apply_flow(
        &mut self,
        state: &mut SceneState,
        window: &mut Window,
        cx: &mut Context<Bee>,
    ) {
        let unavailable = Self::path_unavailable(self.backend.as_deref());
        let previous = self.flow.active().clone();
        let graph = match self.flow.apply(unavailable) {
            Ok(graph) => graph,
            Err(error) => {
                eprintln!("Render Flow: {error}");
                self.diagnostics
                    .send(DiagnosticLevel::Error, "Render Flow", error);
                cx.notify();
                return;
            }
        };
        if graph == previous {
            cx.notify();
            return;
        }
        self.discard_drag(cx);
        let exposure_ev = self.flow.prepared().exposure_ev;
        let mode = RenderMode::from_source(self.flow.prepared().source());
        let mode_changed = self.mode != mode;
        self.mode = mode;
        state.set_display_parameters(DisplayParameters { exposure_ev });
        self.versions = Some(state.versions());
        self.generation = self.generation.wrapping_add(1);
        if mode_changed {
            self.history_epoch += 1;
            self.drop_image();
        }
        self.error = None;
        self.start(state, window, cx);
        cx.notify();
    }

    pub(crate) fn set_active(
        &mut self,
        active: bool,
        state: &SceneState,
        window: &mut Window,
        cx: &mut Context<Bee>,
    ) {
        if self.active != active {
            self.active = active;
            self.visibility_changed(state, window, cx);
        }
    }

    pub(crate) fn request_close(&mut self, _window: &mut Window) -> bool {
        self.closing = true;
        self.drag = None;
        self.drop_image();
        // 窗口可能仍呈现缓存的场景；纹理随窗口一起释放。
        self.painted.borrow_mut().take();
        self.backend = None;
        if let Some(queue) = &self.queue {
            queue.close();
            false
        } else {
            true
        }
    }

    pub(crate) fn set_zoom_hidden(
        &mut self,
        hidden: bool,
        state: &SceneState,
        window: &mut Window,
        cx: &mut Context<Bee>,
    ) {
        if self.zoom_hidden != hidden {
            self.zoom_hidden = hidden;
            self.visibility_changed(state, window, cx);
        }
    }

    fn visibility_changed(
        &mut self,
        state: &SceneState,
        window: &mut Window,
        cx: &mut Context<Bee>,
    ) {
        self.generation = self.generation.wrapping_add(1);
        if !self.active || self.zoom_hidden {
            self.camera_gesture = None;
            self.synchronize(None, state, window, cx);
        }
        self.notify_frame(cx);
    }

    fn synchronize(
        &mut self,
        extent: Option<Extent>,
        state: &SceneState,
        window: &mut Window,
        cx: &mut Context<Bee>,
    ) {
        let versions = state.versions();
        if self.extent == extent && self.versions == Some(versions) {
            return;
        }

        // 尺寸变化时释放旧图像；状态变化期间保留上一帧。
        if self.extent != extent {
            self.discard_drag(cx);
            self.drop_image();
            self.extent = extent;
            self.generation = self.generation.wrapping_add(1);
            self.history_epoch += 1;
        }
        self.versions = Some(versions);
        self.error = None;
        self.start(state, window, cx);
        self.notify_frame(cx);
    }

    fn start(&mut self, state: &SceneState, window: &mut Window, cx: &mut Context<Bee>) {
        if self.closing {
            return;
        }
        let (Some(backend), Some(extent)) = (&self.backend, self.extent) else {
            if let Some(queue) = &self.queue {
                queue.replace(None);
            }
            return;
        };
        if !self.active || self.zoom_hidden {
            if let Some(queue) = &self.queue {
                queue.replace(None);
            }
            return;
        }
        let preview = self.pending_preview();
        let queue = self.queue.get_or_insert_with(|| {
            let (queue, ready) = RenderQueue::new(backend.clone(), cx.background_executor());
            cx.spawn_in(window, async move |view, cx| {
                while ready.recv().await.is_ok() {
                    let alive = view
                        .update_in(cx, |view, window, cx| {
                            let viewport = &mut view.viewport;
                            if let Some(completed) =
                                viewport.queue.as_ref().and_then(RenderQueue::take)
                            {
                                // 状态变更可能先于布局回调，丢弃旧帧前补交最新输入。
                                viewport.synchronize(viewport.extent, &view.state, window, cx);
                                viewport.accept(completed, &view.state, window, cx);
                            }
                        })
                        .is_ok();
                    if !alive {
                        return;
                    }
                }
                let _ = view.update_in(cx, |view, window, _| {
                    view.viewport.queue = None;
                    if view.viewport.closing {
                        window.remove_window();
                    }
                });
            })
            .detach();
            queue
        });
        queue.replace(Some(Request {
            snapshot: state.snapshot(),
            flow: self.flow.prepared().clone(),
            extent,
            generation: self.generation,
            scene_generation: self.scene_generation,
            preview,
            history_epoch: self.history_epoch,
            accumulate: self.mode == RenderMode::Path,
            #[cfg(test)]
            delay: self.render_delay,
        }));
    }

    fn accept(
        &mut self,
        completed: Completed,
        state: &SceneState,
        window: &mut Window,
        cx: &mut Context<Bee>,
    ) {
        let versions = completed.request.snapshot.versions;
        let current = state.versions();
        let preview = completed.request.preview;
        let pending = self.pending_preview();
        // 允许相机逐步追上输入，禁止旧代际或乱序完成回退画面。
        if self.closing
            || !self.active
            || self.zoom_hidden
            || completed.request.generation != self.generation
            || completed.request.scene_generation != self.scene_generation
            || completed.sequence <= self.displayed_sequence
            || preview.map(|p| p.gesture) != pending.map(|p| p.gesture)
            || (versions.scene, versions.render, versions.display)
                != (current.scene, current.render, current.display)
            || self
                .image_versions
                .is_some_and(|shown| versions.camera < shown.camera)
        {
            return;
        }
        match completed.image {
            Ok(image) => {
                self.drop_image();
                self.displayed_sequence = completed.sequence;
                self.samples = completed.samples;
                self.image_versions = Some(versions);
                self.image_scene = Some(FrameScene {
                    snapshot: completed.request.snapshot,
                    generation: completed.request.scene_generation,
                    extent: completed.request.extent,
                    preview: preview.is_some(),
                });
                self.image = Some(image);
                self.error = None;
                self.notify_frame(cx);
            }
            Err(reason) if versions == current && preview == pending => {
                self.cancel_drag(state, window, cx);
                self.fail(format!("Vulkan image readback failed: {reason}"), window);
                self.notify_frame(cx);
            }
            _ => {}
        }
    }

    pub(crate) fn set_docked(&mut self) {
        self.docked = true;
    }

    pub(crate) fn is_editing(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn preview_for(&self, key: InstanceKey) -> Option<TransformEdit> {
        self.drag
            .as_ref()
            .filter(|drag| drag.key == key)
            .map(|drag| drag.candidate)
    }

    fn pending_preview(&self) -> Option<Preview> {
        let drag = self.drag.as_ref().filter(|drag| drag.previewed)?;
        Some(Preview {
            gesture: self.gesture,
            index: drag.key.index,
            transform: drag.candidate.matrix,
        })
    }

    fn cancel_drag(&mut self, state: &SceneState, window: &mut Window, cx: &mut Context<Bee>) {
        if self.discard_drag(cx) {
            self.start(state, window, cx);
        }
    }

    fn discard_drag(&mut self, cx: &mut Context<Bee>) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        if drag.previewed && self.image_scene.as_ref().is_some_and(|scene| scene.preview) {
            self.drop_image();
        }
        cx.notify();
        drag.previewed
    }

    fn notify_frame(&self, cx: &mut Context<Bee>) {
        if self.docked {
            cx.emit(ViewportChanged);
        } else {
            cx.notify();
        }
    }

    #[cfg(test)]
    fn running(&self) -> bool {
        self.queue.as_ref().is_some_and(RenderQueue::running)
    }

    fn fail(&mut self, reason: String, _window: &mut Window) {
        eprintln!("{reason}");
        self.diagnostics
            .send(DiagnosticLevel::Error, "Viewport", reason.clone());
        self.drop_image();
        self.error = Some(reason);
    }

    fn drop_image(&mut self) {
        self.image_versions = None;
        self.image_scene = None;
        self.samples = 0;
        self.image = None;
    }
}

fn physical_extent(bounds: Bounds<Pixels>, scale: f32) -> Option<Extent> {
    let width = (f32::from(bounds.size.width) * scale).ceil() as u32;
    let height = (f32::from(bounds.size.height) * scale).ceil() as u32;
    (width > 0 && height > 0).then_some((width, height))
}

fn render_image(image: TestImage) -> Result<Arc<RenderImage>, String> {
    let row_bytes = (image.width as usize)
        .checked_mul(4)
        .ok_or("Image row size overflow")?;
    let bytes = row_bytes
        .checked_mul(image.height as usize)
        .ok_or("Image size overflow")?;
    let source_bytes = image
        .row_stride
        .checked_mul(image.height as usize)
        .ok_or("Image stride overflow")?;
    if image.width == 0
        || image.height == 0
        || image.row_stride < row_bytes
        || image.bgra.len() < source_bytes
    {
        return Err("Invalid Vulkan image dimensions or stride".into());
    }

    let mut packed = image.bgra;
    if image.row_stride != row_bytes {
        bee_vulkan::profile::record("pixel_repack", 1.0);
        for row in 1..image.height as usize {
            let offset = row * image.row_stride;
            packed.copy_within(offset..offset + row_bytes, row * row_bytes);
        }
    }
    packed.truncate(bytes);
    // 尽管 image 的缓冲区类型为 RGBA，GPUI 仍将原始字节解释为 BGRA。
    let buffer = image::RgbaImage::from_raw(image.width, image.height, packed)
        .ok_or("Could not create GPUI image")?;
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size, Modifiers, ScrollDelta, ScrollWheelEvent};

    const FRAME_DELAY: Duration = Duration::from_millis(5);

    fn finish_frame(cx: &mut gpui::VisualTestContext) {
        cx.executor().advance_clock(FRAME_DELAY);
        cx.run_until_parked();
    }

    pub(super) fn instance_cursor(bee: &Bee, index: usize) -> Point<Pixels> {
        let painted = bee.viewport.painted.borrow();
        let frame = painted.as_ref().expect("a painted scene");
        let snapshot = &frame.scene.snapshot;
        let t = snapshot.scene.instances[index].transform;
        let ndc = snapshot
            .camera
            .view_projection(frame.region.aspect())
            .unwrap()
            .transform_point3d(bee_scene::Point3::new(t.m41, t.m42, t.m43))
            .unwrap();
        frame.region.screen(ndc)
    }

    pub(super) fn install_test_frame(bee: &mut Bee) {
        bee.viewport.image_scene = Some(FrameScene {
            snapshot: bee.state.snapshot(),
            generation: bee.viewport.scene_generation,
            extent: bee.viewport.extent.unwrap(),
            preview: false,
        });
        bee.viewport.image = Some(
            render_image(TestImage {
                width: 1,
                height: 1,
                row_stride: 4,
                bgra: vec![128; 4],
            })
            .unwrap(),
        );
    }

    #[test]
    fn gizmo_drag_owns_the_pointer_until_release_escape_or_blur() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (view, cx) = app.add_window_view(|_, _| Bee::failure("test device".into()));
        let dimensions = size(px(1000.0), px(520.0));
        cx.simulate_resize(dimensions);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| view.clone());
            cx.run_until_parked();
        };
        draw(cx);
        view.update(cx, |bee, cx| {
            install_test_frame(bee);
            bee.select(bee.viewport.scene_generation, Some(Item::Instance(1)), cx);
        });
        draw(cx);
        let begin = |cx: &mut gpui::VisualTestContext| {
            let grip = view.read_with(cx, |bee, _| {
                let painted = bee.viewport.painted.borrow();
                painted
                    .as_ref()
                    .unwrap()
                    .gizmo
                    .as_ref()
                    .unwrap()
                    .grip(HandleId::Axis(0))
            });
            cx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
            assert!(view.read_with(cx, |bee, _| bee.viewport.is_editing()));
            cx.simulate_mouse_move(
                grip + point(px(30.0), px(0.0)),
                MouseButton::Left,
                Modifiers::none(),
            );
            view.read_with(cx, |bee, _| {
                let (key, committed) = bee.selected_transform().unwrap();
                let preview = bee.viewport.preview_for(key).unwrap();
                assert!(preview.matrix.m41 > committed.matrix.m41);
                assert_eq!(preview.matrix.m42, committed.matrix.m42);
                preview.matrix
            })
        };
        let (camera, baseline) = view.read_with(cx, |bee, _| {
            (bee.state.camera(), bee.state.scene().instances[1].transform)
        });
        begin(cx);
        cx.simulate_keystrokes("r");
        assert_eq!(view.read_with(cx, |bee, _| bee.viewport.tool), Tool::Move);
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |bee, _| {
            assert!(!bee.viewport.is_editing());
            assert_eq!(bee.state.scene().instances[1].transform, baseline);
        });
        draw(cx);

        begin(cx);
        draw(cx);
        cx.update(|window, cx| window.focus(view.read(cx).viewport.path_focus.as_ref().unwrap()));
        draw(cx);
        view.read_with(cx, |bee, _| {
            assert!(!bee.viewport.is_editing());
            assert_eq!(bee.state.scene().instances[1].transform, baseline);
        });

        let candidate = begin(cx);
        let outside = point(px(950.0), px(470.0));
        assert!(!cx.debug_bounds("scene-canvas").unwrap().contains(&outside));
        cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
        view.read_with(cx, |bee, _| {
            assert!(!bee.viewport.is_editing());
            assert_eq!(bee.state.scene().instances[1].transform, candidate);
            assert_eq!(bee.state.camera(), camera);
            assert_eq!(bee.selected(), Some(Item::Instance(1)));
            assert_eq!(bee.state.versions().scene, 1);
        });
    }

    #[test]
    fn viewport_clicks_pick_the_painted_scene_without_orbiting() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (view, cx) = app.add_window_view(|_, _| Bee::failure("test device".into()));
        let dimensions = size(px(1000.0), px(520.0));
        cx.simulate_resize(dimensions);
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| view.clone());
            cx.run_until_parked();
        };
        draw(cx);
        view.update(cx, |bee, cx| {
            install_test_frame(bee);
            bee.select(bee.viewport.scene_generation, Some(Item::Camera), cx);
        });
        draw(cx);
        let target = cx.update(|_, cx| instance_cursor(view.read(cx), 1));
        let before = view.read_with(cx, |bee, _| bee.state.versions());
        cx.simulate_mouse_down(target, MouseButton::Left, Modifiers::none());
        let jitter = target + point(px(2.0), px(1.0));
        cx.simulate_mouse_move(jitter, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(jitter, MouseButton::Left, Modifiers::none());
        view.read_with(cx, |bee, _| {
            assert_eq!(bee.selected(), Some(Item::Instance(1)));
            assert_eq!(bee.state.versions(), before);
        });
        draw(cx);

        cx.simulate_keystrokes("e");
        assert_eq!(view.read_with(cx, |bee, _| bee.viewport.tool), Tool::Rotate);
        cx.simulate_keystrokes("r");
        assert_eq!(view.read_with(cx, |bee, _| bee.viewport.tool), Tool::Scale);
        draw(cx);
        assert!(view.read_with(cx, |bee, _| {
            let painted = bee.viewport.painted.borrow();
            painted
                .as_ref()
                .unwrap()
                .gizmo
                .as_ref()
                .unwrap()
                .hit(target)
                .is_some_and(|handle| handle.id == HandleId::Uniform)
        }));
        cx.simulate_keystrokes("w");
        assert_eq!(view.read_with(cx, |bee, _| bee.viewport.tool), Tool::Move);
        draw(cx);
        let space = cx.debug_bounds("gizmo-space").unwrap().center();
        cx.simulate_click(space, Modifiers::none());
        assert!(view.read_with(cx, |bee, _| bee.viewport.local_axes));
        draw(cx);

        let bounds = cx.debug_bounds("scene-canvas").unwrap();
        let empty = bounds.origin + point(px(10.0), px(10.0));
        let orbit = empty + point(px(20.0), px(8.0));
        cx.simulate_mouse_down(empty, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(orbit, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(orbit, MouseButton::Left, Modifiers::none());
        cx.simulate_event(ScrollWheelEvent {
            position: empty,
            delta: ScrollDelta::Lines(point(0.0, 1.0)),
            ..Default::default()
        });
        draw(cx);
        let raster = cx.debug_bounds("raster-mode").unwrap().center();
        cx.simulate_click(raster, Modifiers::none());
        view.read_with(cx, |bee, _| {
            assert_eq!(bee.selected(), Some(Item::Instance(1)));
            assert_eq!(bee.state.versions().camera, before.camera + 2);
        });
        cx.simulate_click(empty, Modifiers::none());
        assert_eq!(view.read_with(cx, |bee, _| bee.selected()), None);
    }

    #[test]
    fn property_fields_commit_cancel_and_follow_the_gizmo_preview() {
        let mut app = gpui::TestAppContext::single();
        let directory = tempfile::tempdir().unwrap();
        bee::project::Project::create(
            bee::project::ProjectLocation::ExistingEmptyDirectory(directory.path()),
            "Properties",
            "Example",
            &SceneDocument::builtin(),
        )
        .unwrap();
        let mut editor = crate::workbench::ProjectEditor::with_bee(
            &mut app,
            None,
            Bee::failure("test device".into()),
        );
        editor.open(directory.path());
        editor.cx.update(|window, _| window.activate_window());
        editor.draw();
        let bee = editor.bee();
        editor.click("scene-instance-1");
        let initial = bee.read_with(editor.cx, |bee, _| bee.selected_transform().unwrap().1);
        editor.type_property("property-position-x", "5");
        assert_eq!(editor.property_text(0).as_str(), "5");
        editor.cx.simulate_keystrokes("escape");
        assert_eq!(editor.property_text(0), initial.position().x.to_string());

        editor.type_property("property-rotation-z", "30");
        editor.click("property-position-y");
        assert_eq!(editor.property_text(5).as_str(), "0");
        editor.cx.simulate_keystrokes("w e r");
        assert!(editor.property_text(1).contains("wer"));
        assert_eq!(
            bee.read_with(editor.cx, |bee, _| bee.viewport.tool),
            Tool::Move
        );

        for (value, changes) in [("text", false), ("0", false), ("NaN", false), ("2.5", true)] {
            editor.type_property("property-scale-x", value);
            assert_eq!(editor.property_text(6).as_str(), value);
            editor.cx.simulate_keystrokes("enter");
            editor.draw();
            if !changes {
                assert!(editor.cx.debug_bounds("property-error-scale-x").is_some());
            }
            bee.read_with(editor.cx, |bee, _| {
                let (_, edit) = bee.selected_transform().unwrap();
                assert_eq!(
                    edit.components.unwrap().scale[0],
                    if changes { 2.5 } else { 1.0 }
                );
                assert_eq!(edit.position(), initial.position());
            });
        }

        bee.update(editor.cx, |bee, cx| {
            install_test_frame(bee);
            cx.notify();
        });
        editor.draw();
        let grip = bee.read_with(editor.cx, |bee, _| {
            bee.viewport
                .painted
                .borrow()
                .as_ref()
                .unwrap()
                .gizmo
                .as_ref()
                .unwrap()
                .grip(HandleId::Axis(0))
        });
        editor
            .cx
            .simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        editor.cx.simulate_mouse_move(
            grip + point(px(24.), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        editor.draw();
        let preview = bee.read_with(editor.cx, |bee, _| {
            bee.viewport
                .preview_for(bee.selected_instance().unwrap())
                .unwrap()
                .position()
                .x
        });
        assert_eq!(editor.property_text(0), preview.to_string());
        editor.cx.simulate_keystrokes("escape");
        editor.draw();
        assert_eq!(editor.property_text(0), initial.position().x.to_string());

        let sheared = bee.update(editor.cx, |bee, cx| {
            let mut matrix = bee.selected_transform().unwrap().1.matrix;
            matrix.m12 = 0.25;
            assert!(bee.state.set_instance_transform(1, matrix).unwrap());
            cx.notify();
            matrix
        });
        editor.draw();
        assert!(editor.cx.debug_bounds("property-shear-notice").is_some());
        assert!(editor.property_text(5).is_empty());
        assert!(editor.property_text(6).is_empty());
        editor.type_property("property-position-z", "2");
        editor.cx.simulate_keystrokes("enter");
        bee.read_with(editor.cx, |bee, _| {
            let matrix = bee.state.scene().instances[1].transform;
            let mut expected = sheared;
            expected.m43 = 2.0;
            assert_eq!(matrix, expected);
        });
    }

    #[test]
    fn readback_removes_padding_without_changing_bgra() {
        let image = TestImage {
            width: 2,
            height: 2,
            row_stride: 12,
            bgra: vec![
                0, 0, 255, 255, 0, 255, 0, 255, 9, 9, 9, 9, 255, 0, 0, 255, 255, 255, 255, 255, 8,
                8, 8, 8,
            ],
        };
        let rendered = render_image(image).unwrap();
        assert_eq!(
            rendered.as_bytes(0).unwrap(),
            &[0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255]
        );
        assert_eq!(rendered.size(0).width.0, 2);
        assert_eq!(rendered.size(0).height.0, 2);
        assert!(render_image(TestImage {
            width: 2,
            height: 2,
            row_stride: 7,
            bgra: vec![0; 14],
        })
        .is_err());
    }

    #[test]
    fn runtime_errors_reach_console_without_removing_local_errors_or_active_flow() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (view, cx) = app.add_window_view(|_, _| Bee::failure("test device".into()));
        view.update_in(cx, |view, window, cx| {
            let active = view.viewport.flow.active().clone();
            view.viewport
                .fail("Vulkan image readback failed: simulated".into(), window);
            assert!(view.viewport.notice().unwrap().1.contains("See Console"));
            view.viewport
                .flow
                .select_source(Module::PathTracing)
                .unwrap();
            view.viewport.apply_flow(&mut view.state, window, cx);
            assert_eq!(view.viewport.flow.active(), &active);
            assert!(view
                .viewport
                .flow
                .error()
                .unwrap()
                .contains("Vulkan device unavailable"));
            assert!(view.viewport.error().unwrap().contains("readback failed"));
            view.console.drain();
            for (source, text) in [
                ("Viewport", "readback failed"),
                ("Render Flow", "Vulkan device unavailable"),
            ] {
                assert!(view
                    .console
                    .visible()
                    .any(|message| message.level == DiagnosticLevel::Error
                        && message.source == source
                        && message.message.contains(text)));
            }
        });
    }

    #[test]
    fn invalid_viewport_extent_is_not_rendered() {
        assert_eq!(
            physical_extent(
                Bounds::new(point(px(0.0), px(0.0)), size(px(17.0), px(9.0))),
                2.0
            ),
            Some((34, 18))
        );
        assert_eq!(
            physical_extent(
                Bounds::new(point(px(0.0), px(0.0)), size(px(0.0), px(9.0))),
                1.0
            ),
            None
        );
    }

    #[test]
    fn scene_switch_rejects_delayed_frame_with_identical_versions() {
        let mut first = SceneDocument::builtin();
        let (source, _) = first.applied_flow.display_source().unwrap();
        *first.applied_flow.module_mut(source).unwrap() = Module::PathTracing;
        first.draft_flow = first.applied_flow.clone();
        let mut second = first.clone();
        second.scene = SceneDocument::blank().scene;

        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (view, cx) = app.add_window_view(|_, _| Bee::failure("test device".into()));
        view.update_in(cx, |view, window, cx| {
            let request = |view: &Bee| Request {
                snapshot: view.state.snapshot(),
                flow: view.viewport.flow.prepared().clone(),
                extent: view.viewport.extent.unwrap(),
                generation: view.viewport.generation,
                scene_generation: view.viewport.scene_generation,
                preview: None,
                history_epoch: view.viewport.history_epoch,
                accumulate: view.viewport.mode == RenderMode::Path,
                delay: None,
            };
            let pixel = |bgra| {
                render_image(TestImage {
                    width: 1,
                    height: 1,
                    row_stride: 4,
                    bgra,
                })
                .unwrap()
            };
            view.viewport.extent = Some((1, 1));
            view.load_scene(first.prepare(None).unwrap(), window, cx);
            let old_request = request(view);
            let versions = old_request.snapshot.versions;
            let old_image = pixel(vec![255, 0, 0, 255]);
            view.viewport.accept(
                Completed {
                    request: old_request.clone(),
                    sequence: 1,
                    samples: 4,
                    image: Ok(old_image.clone()),
                },
                &view.state,
                window,
                cx,
            );
            assert_eq!(view.viewport.image.as_ref().unwrap().id, old_image.id);
            assert_eq!(view.viewport.samples, 4);

            let target = second
                .prepare_with_previous(None, Some(view.viewport.flow.prepared()))
                .unwrap();
            assert_eq!(target.state.versions(), versions);
            assert_ne!(target.state.scene(), view.state.scene());
            view.load_scene(target, window, cx);
            let new_request = request(view);
            assert_eq!(new_request.extent, old_request.extent);
            assert_ne!(new_request.history_epoch, old_request.history_epoch);
            assert!(view.viewport.image.is_none());
            assert!(view.viewport.image_versions.is_none());
            assert_eq!(view.viewport.samples, 0);

            view.viewport.accept(
                Completed {
                    request: old_request,
                    sequence: 2,
                    samples: 5,
                    image: Ok(old_image),
                },
                &view.state,
                window,
                cx,
            );
            assert!(view.viewport.image.is_none());
            assert_eq!(view.viewport.samples, 0);

            let new_image = pixel(vec![0, 0, 255, 255]);
            view.viewport.accept(
                Completed {
                    request: new_request,
                    sequence: 3,
                    samples: 1,
                    image: Ok(new_image.clone()),
                },
                &view.state,
                window,
                cx,
            );
            assert_eq!(view.viewport.image.as_ref().unwrap().id, new_image.id);
            assert_eq!(view.viewport.samples, 1);
        });
    }

    #[test]
    #[ignore = "requires a Vulkan graphics device"]
    fn workbench_viewport_renders_after_layout_and_resize() {
        use gpui::VisualTestContext;
        use gpui_component::dock::ToggleZoom;

        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let mut bee = None;
        let (root, cx) = app.add_window_view(|window, cx| {
            let view = cx.new(|_| Bee::new());
            bee = Some(view.clone());
            let workbench = cx.new(|cx| crate::workbench::Workbench::new(view, window, cx));
            gpui_component::Root::new(workbench, window, cx)
        });
        let bee = bee.unwrap();
        let redraw = |cx: &mut VisualTestContext, dimensions| {
            cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        };
        let assert_frame = |cx: &mut VisualTestContext, dimensions| {
            redraw(cx, dimensions);
            cx.run_until_parked();
            let previous_paints = PAINTED_IMAGES.get().0;
            redraw(cx, dimensions);
            let canvas = cx.debug_bounds("scene-canvas").unwrap();
            let scale = cx.update(|window, _| window.scale_factor());
            let expected = physical_extent(canvas, scale).expect("drawable canvas");
            cx.update(|_, cx| {
                let bee = bee.read(cx);
                let viewport = &bee.viewport;
                assert!(viewport.error.is_none(), "{:?}", viewport.error);
                assert_eq!(viewport.extent, Some(expected));
                assert_eq!(viewport.image_versions, Some(bee.state.versions()));
                let image = viewport.image.as_ref().expect("Vulkan readback image");
                assert_eq!(image.size(0).width.0 as u32, expected.0);
                assert_eq!(image.size(0).height.0 as u32, expected.1);
                let pixels = image.as_bytes(0).unwrap();
                assert!(pixels
                    .chunks_exact(4)
                    .any(|pixel| pixel[2] > pixel[0].saturating_add(20)));
                assert!(pixels
                    .chunks_exact(4)
                    .any(|pixel| pixel[0] > pixel[2].saturating_add(20)));
            });
            let (paints, painted_image) = PAINTED_IMAGES.get();
            assert!(paints > previous_paints);
            assert_eq!(painted_image.unwrap().0, canvas);
            expected
        };
        let click = |cx: &mut VisualTestContext, selector| {
            let target = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(target, Modifiers::none());
        };

        let large = size(px(1200.0), px(800.0));
        cx.simulate_resize(large);
        let default_extent = assert_frame(cx, large);
        let painted = PAINTED_IMAGES.get().1.unwrap().0.size;
        let width = f32::from(painted.width);
        let height = f32::from(painted.height);
        let coverage = (width * height) / (f32::from(large.width) * f32::from(large.height));
        println!(
            "Default viewport image: {width:.1} x {height:.1} logical pixels, {:.2}% of the client area",
            coverage * 100.0
        );
        assert!(coverage >= 0.5);

        let small = size(px(960.0), px(640.0));
        cx.simulate_resize(small);
        let closed = assert_frame(cx, small);
        click(cx, "drawer-console");
        let open = assert_frame(cx, small);
        assert_eq!(open.0, closed.0);
        assert!(open.1 < closed.1);
        click(cx, "drawer-console");
        assert_eq!(assert_frame(cx, small), closed);

        click(cx, "tab-scene");
        cx.dispatch_action(ToggleZoom);
        redraw(cx, small);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let viewport = &bee.read(cx).viewport;
            assert!(viewport.extent.is_none());
            assert!(viewport.image.is_none());
            assert!(!viewport.running());
        });
        cx.dispatch_action(ToggleZoom);
        assert_eq!(assert_frame(cx, small), closed);

        cx.simulate_resize(large);
        assert_eq!(assert_frame(cx, large), default_extent);
    }

    #[test]
    #[ignore = "requires a ray tracing device and Vulkan validation layer"]
    fn docked_viewport_paints_camera_progress_during_drag() {
        for mode in [RenderMode::Raster, RenderMode::Path] {
            let mut app = gpui::TestAppContext::single();
            app.update(|cx| {
                gpui_component::init(cx);
                crate::workbench::init_theme(cx);
            });
            let mut bee = None;
            let (root, cx) = app.add_window_view(|window, cx| {
                let view = cx.new(|_| Bee::new());
                bee = Some(view.clone());
                let workbench = cx.new(|cx| crate::workbench::Workbench::new(view, window, cx));
                gpui_component::Root::new(workbench, window, cx)
            });
            let bee = bee.unwrap();
            let dimensions = size(px(960.0), px(640.0));
            let redraw = |cx: &mut gpui::VisualTestContext| {
                cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
            };
            cx.simulate_resize(dimensions);
            redraw(cx);
            cx.run_until_parked();
            if mode == RenderMode::Path {
                let button = cx.debug_bounds("path-mode").unwrap().center();
                cx.simulate_click(button, Modifiers::none());
            }
            bee.update_in(cx, |bee, _, _| {
                let viewport = &mut bee.viewport;
                assert_eq!(viewport.mode, mode);
                assert_eq!(
                    viewport.backend.as_ref().unwrap().report.validation,
                    bee_vulkan::ValidationStatus::Enabled
                );
                assert!(viewport.image.is_some());
                viewport.render_delay = Some(FRAME_DELAY * 4);
            });

            let start = cx.debug_bounds("scene-canvas").unwrap().center();
            cx.simulate_mouse_move(start, None, Modifiers::none());
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
            let drag = |cx: &mut gpui::VisualTestContext, offset| {
                let position = point(start.x + px(offset), start.y + px(offset / 2.0));
                cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::none());
                cx.update(|_, cx| {
                    let bee = bee.read(cx);
                    assert!(bee.viewport.running());
                    (bee.state.versions(), position)
                })
            };
            let paint = |cx: &mut gpui::VisualTestContext, versions, position| {
                let image = cx.update(|_, cx| {
                    let viewport = &bee.read(cx).viewport;
                    assert!(matches!(viewport.camera_gesture, Some(CameraGesture::Orbit(last)) if last == position));
                    assert_eq!(viewport.image_versions, Some(versions));
                    assert!(viewport.error.is_none(), "{:?}", viewport.error);
                    viewport.image.as_ref().unwrap().clone()
                });
                let previous_paints = PAINTED_IMAGES.get().0;
                redraw(cx);
                let (paints, painted_image) = PAINTED_IMAGES.get();
                assert!(paints > previous_paints);
                assert_eq!(
                    painted_image,
                    Some((cx.debug_bounds("scene-canvas").unwrap(), image.id))
                );
                image
            };

            let in_flight = |cx: &mut gpui::VisualTestContext| {
                cx.update(|_, cx| bee.read(cx).viewport.queue.as_ref().unwrap().in_flight())
            };

            // 留住第一个完成回调，其余请求只能用第二个槽推进。
            drag(cx, 18.0);
            assert_eq!(in_flight(cx), 1);
            bee.update_in(cx, |bee, _, _| {
                bee.viewport.render_delay = Some(FRAME_DELAY)
            });
            let (second, position) = drag(cx, 36.0);
            assert_eq!(in_flight(cx), 2);
            finish_frame(cx);
            assert_eq!(in_flight(cx), 1);
            let second_image = paint(cx, second, position);

            let (third, _) = drag(cx, 54.0);
            drag(cx, 72.0);
            let (latest, position) = drag(cx, 90.0);
            assert_eq!(in_flight(cx), 2);
            finish_frame(cx);
            assert_eq!(in_flight(cx), 2);
            cx.update(|_, cx| assert_eq!(bee.read(cx).viewport.image_versions, Some(third)));
            finish_frame(cx);
            let latest_image = paint(cx, latest, position);
            assert!(second_image.as_bytes(0) != latest_image.as_bytes(0));
            assert_eq!(in_flight(cx), 1);
            finish_frame(cx);
            cx.update(|_, cx| assert!(!bee.read(cx).viewport.running()));
            assert_eq!(paint(cx, latest, position).id, latest_image.id);
            cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
            bee.update_in(cx, |bee, window, _| bee.viewport.request_close(window));
            cx.run_until_parked();
            app.quit();
        }
    }

    #[test]
    fn workbench_close_without_vulkan_is_immediate() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (_workbench, cx) = app.add_window_view(|window, cx| {
            let bee = cx.new(|_| Bee::failure("test device".into()));
            crate::workbench::Workbench::new(bee, window, cx)
        });
        assert!(cx.simulate_close());
        assert!(cx.simulate_close());
    }

    #[test]
    fn file_exit_without_vulkan_closes_the_window() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (workbench, cx) = app.add_window_view(|window, cx| {
            let bee = cx.new(|_| Bee::failure("test device".into()));
            crate::workbench::Workbench::new(bee, window, cx)
        });
        let dimensions = size(px(960.0), px(640.0));
        cx.simulate_resize(dimensions);
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| {
            workbench.clone()
        });
        let file = cx.debug_bounds("file-menu").unwrap().center();
        cx.simulate_click(file, Modifiers::none());
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| {
            workbench.clone()
        });
        assert!(cx.debug_bounds("exit-bee").is_some());
        cx.simulate_keystrokes("down enter");
        cx.cx.update(|cx| assert!(cx.windows().is_empty()));
    }

    #[test]
    #[ignore = "requires a ray tracing device and Vulkan validation layer"]
    fn workbench_close_releases_resources_before_process_exit() {
        if std::env::var_os("BEE_TEST_CLOSE_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "viewport::tests::workbench_close_releases_resources_before_process_exit",
                    "--ignored",
                    "--nocapture",
                ])
                .env("BEE_TEST_CLOSE_CHILD", "1")
                .env("VK_LAYER_VALIDATE_SYNC", "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stdout}\n{stderr}");
            assert!(
                !stderr
                    .lines()
                    .any(|line| line.starts_with("Vulkan validation ") && line.contains("ERROR")),
                "{stderr}"
            );
            return;
        }

        for (mode, from_menu) in [
            (RenderMode::Raster, false),
            (RenderMode::Path, false),
            (RenderMode::Raster, true),
            (RenderMode::Path, true),
        ] {
            for in_flight in [false, true] {
                let mut app = gpui::TestAppContext::single();
                app.update(|cx| {
                    gpui_component::init(cx);
                    crate::workbench::init_theme(cx);
                });
                let mut bee = None;
                let (root, cx) = app.add_window_view(|window, cx| {
                    let view = cx.new(|_| Bee::new());
                    bee = Some(view.clone());
                    let workbench = cx.new(|cx| crate::workbench::Workbench::new(view, window, cx));
                    gpui_component::Root::new(workbench, window, cx)
                });
                let bee = bee.unwrap();
                let dimensions = size(px(960.0), px(640.0));
                cx.simulate_resize(dimensions);
                cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
                cx.run_until_parked();
                let backend = cx.update(|_, cx| {
                    let backend = bee.read(cx).viewport.backend.as_ref().unwrap();
                    assert_eq!(
                        backend.report.validation,
                        bee_vulkan::ValidationStatus::Enabled
                    );
                    assert!(backend.report.ray_tracing_missing.is_empty());
                    Arc::downgrade(backend)
                });
                if mode == RenderMode::Path {
                    let button = cx.debug_bounds("path-mode").unwrap().center();
                    cx.simulate_click(button, Modifiers::none());
                    cx.run_until_parked();
                }
                let file_menu_window = from_menu.then(|| {
                    let file = cx.debug_bounds("file-menu").unwrap().center();
                    cx.simulate_click(file, Modifiers::none());
                    cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
                    cx.simulate_keystrokes("down");
                    cx.update(|window, _| window.window_handle())
                });
                bee.update_in(cx, |bee, window, cx| {
                    assert_eq!(bee.viewport.mode, mode);
                    assert!(bee.viewport.error.is_none(), "{:?}", bee.viewport.error);
                    assert!(!bee.viewport.running());
                    assert!(bee.viewport.image.is_some());
                    if mode == RenderMode::Path {
                        assert!(bee.viewport.queue.is_some());
                    }
                    if in_flight {
                        bee.viewport.render_delay = Some(FRAME_DELAY);
                        bee.viewport.start(&bee.state, window, cx);
                        assert!(bee.viewport.running());
                    }
                });
                cx.run_until_parked();

                if let Some(window) = file_menu_window {
                    // 直接发送确认键，检查窗口状态后再让后台任务运行。
                    cx.cx
                        .dispatch_keystroke(window, gpui::Keystroke::parse("enter").unwrap());
                    cx.cx.update(|cx| {
                        let viewport = &bee.read(cx).viewport;
                        assert!(viewport.closing);
                        assert_eq!(viewport.running(), in_flight);
                        assert_eq!(cx.windows().len(), 1);
                    });
                } else {
                    assert!(!cx.simulate_close());
                }
                cx.run_until_parked();
                if in_flight {
                    cx.cx.update(|cx| {
                        assert!(bee.read(cx).viewport.running());
                        assert_eq!(cx.windows().len(), 1);
                    });
                    assert!(backend.upgrade().is_some());
                }
                cx.executor().advance_clock(Duration::from_millis(120));
                cx.run_until_parked();
                cx.cx.update(|cx| {
                    // 界面实体仍被测试持有时，也必须完成 GPU 清理。
                    let viewport = &bee.read(cx).viewport;
                    assert!(!viewport.running());
                    assert!(viewport.backend.is_none());
                    assert!(viewport.queue.is_none());
                    assert!(viewport.image.is_none());
                    assert!(cx.windows().is_empty());
                });
                assert!(backend.upgrade().is_none());
                drop(root);
                drop(bee);
                app.quit();
            }
        }
    }

    #[test]
    #[ignore = "requires a ray tracing device and Vulkan validation layer"]
    fn workbench_selection_preserves_path_samples() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let mut bee = None;
        let (root, cx) = app.add_window_view(|window, cx| {
            let view = cx.new(|_| Bee::new());
            bee = Some(view.clone());
            let workbench = cx.new(|cx| crate::workbench::Workbench::new(view, window, cx));
            gpui_component::Root::new(workbench, window, cx)
        });
        let bee = bee.unwrap();
        let dimensions = size(px(960.0), px(640.0));
        cx.simulate_resize(dimensions);
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.run_until_parked();
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        let path = cx.debug_bounds("path-mode").unwrap().center();
        cx.simulate_click(path, Modifiers::none());
        cx.run_until_parked();
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.run_until_parked();
        let (extent, generation, versions, mut samples) = cx.update(|_, cx| {
            let bee = bee.read(cx);
            assert_eq!(bee.viewport.mode, RenderMode::Path);
            let graph = bee.viewport.flow.active();
            let (source, _) = graph.display_source().unwrap();
            assert_eq!(graph.module(source), Some(Module::PathTracing));
            assert!(bee.viewport.error.is_none(), "{:?}", bee.viewport.error);
            assert!(bee.viewport.samples > 0);
            (
                bee.viewport.extent,
                bee.viewport.generation,
                bee.state.versions(),
                bee.viewport.samples,
            )
        });
        let toolbar = cx.debug_bounds("viewport-toolbar").unwrap();
        let path = cx.debug_bounds("path-mode").unwrap();
        let sample_count = cx.debug_bounds("viewport-samples").unwrap();
        assert!(sample_count.left() >= path.right() && sample_count.right() <= toolbar.right());
        assert!(sample_count.top() >= toolbar.top() && sample_count.bottom() <= toolbar.bottom());

        bee.update_in(cx, |bee, _, cx| {
            assert!(bee
                .viewport
                .flow
                .apply(Some("simulated missing ray tracing".into()))
                .is_err());
            let (_, notice) = bee.viewport.notice().unwrap();
            assert!(notice.contains("simulated missing ray tracing"));
            cx.notify();
        });
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("viewport-samples"), Some(sample_count));
        assert!(cx.debug_bounds("viewport-notice").is_some());
        cx.update(|_, cx| {
            let bee = bee.read(cx);
            assert_eq!(bee.viewport.extent, extent);
            assert_eq!(bee.viewport.generation, generation);
            assert!(bee.viewport.samples >= samples);
        });
        bee.update_in(cx, |bee, _, cx| {
            bee.viewport.flow.apply(None).unwrap();
            cx.notify();
        });

        for (selector, property) in [
            ("scene-instance-0", "property-albedo"),
            ("scene-light-0", "property-intensity"),
            ("scene-camera", "property-fov"),
            ("scene-clear", "properties-empty-0"),
        ] {
            let bounds = cx.debug_bounds(selector).expect(selector);
            cx.simulate_click(bounds.center(), Modifiers::none());
            cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
            cx.run_until_parked();
            assert!(cx.debug_bounds(property).is_some(), "{property}");
            cx.update(|_, cx| {
                let bee = bee.read(cx);
                assert_eq!(bee.viewport.extent, extent);
                assert_eq!(bee.viewport.generation, generation);
                assert_eq!(bee.state.versions(), versions);
                assert!(bee.viewport.samples >= samples);
            });
            cx.executor().advance_clock(Duration::from_millis(17));
            cx.run_until_parked();
            let next = cx.update(|_, cx| bee.read(cx).viewport.samples);
            assert!(next > samples, "{selector}: {samples} -> {next}");
            samples = next;
        }

        let cube = cx.update(|_, cx| instance_cursor(bee.read(cx), 1));
        cx.simulate_click(cube, Modifiers::none());
        cx.executor().advance_clock(Duration::from_millis(17));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let bee = bee.read(cx);
            assert_eq!(bee.selected(), Some(Item::Instance(1)));
            assert_eq!(bee.state.versions(), versions);
            assert!(bee.viewport.samples > samples);
        });

        // 在途样本完成后保持暂停，恢复时继续使用当前场景和流程。
        bee.update_in(cx, |bee, window, cx| {
            bee.viewport.start(&bee.state, window, cx);
            assert!(bee.viewport.running());
            bee.viewport.set_active(false, &bee.state, window, cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let viewport = &bee.read(cx).viewport;
            assert!(!viewport.running());
            assert!(viewport.extent.is_none());
            assert!(viewport.image.is_none());
            assert_eq!(viewport.samples, 0);
        });
        bee.update_in(cx, |bee, window, cx| {
            bee.viewport.set_active(true, &bee.state, window, cx);
        });
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let viewport = &bee.read(cx).viewport;
            assert_eq!(viewport.mode, RenderMode::Path);
            assert!(viewport.image.is_some());
            assert!(viewport.samples > 0);
        });

        // 按文档通过流程面板切换渲染源，再用快捷按钮切回。
        let flow_entry = cx.debug_bounds("drawer-flow").unwrap().center();
        cx.simulate_click(flow_entry, Modifiers::none());
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.run_until_parked();
        let click_flow = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
            let panel = cx.debug_bounds("panel-content-flow").unwrap();
            for _ in 0..40 {
                let target = cx.debug_bounds(selector).expect(selector).center();
                if target.y > panel.top() && target.y < panel.bottom() {
                    cx.simulate_click(target, Modifiers::none());
                    cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
                    cx.run_until_parked();
                    return;
                }
                let direction = if target.y < panel.top() { 1.0 } else { -1.0 };
                cx.simulate_event(ScrollWheelEvent {
                    position: panel.center(),
                    delta: ScrollDelta::Lines(point(0.0, direction)),
                    ..Default::default()
                });
                cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
                cx.run_until_parked();
            }
            panic!("could not scroll to {selector}");
        };
        click_flow(cx, "flow-output-0");
        click_flow(cx, "flow-input-2");
        click_flow(cx, "flow-apply");
        cx.update(|_, cx| {
            let viewport = &bee.read(cx).viewport;
            let graph = viewport.flow.active();
            let (source, _) = graph.display_source().unwrap();
            assert_eq!(graph.module(source), Some(Module::Rasterization));
            assert_eq!(viewport.mode, RenderMode::Raster);
            assert!(viewport.image.is_some());
        });

        let path = cx.debug_bounds("path-mode").unwrap().center();
        cx.simulate_click(path, Modifiers::none());
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let viewport = &bee.read(cx).viewport;
            let graph = viewport.flow.active();
            let (source, _) = graph.display_source().unwrap();
            assert_eq!(graph.module(source), Some(Module::PathTracing));
            assert_eq!(viewport.mode, RenderMode::Path);
            assert!(viewport.image.is_some());
        });

        // 停止采样并消化已安排的定时器后再释放测试窗口。
        let raster = cx.debug_bounds("raster-mode").unwrap().center();
        cx.simulate_click(raster, Modifiers::none());
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(17));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let viewport = &bee.read(cx).viewport;
            assert_eq!(viewport.mode, RenderMode::Raster);
            let graph = viewport.flow.active();
            let (source, _) = graph.display_source().unwrap();
            assert_eq!(graph.module(source), Some(Module::Rasterization));
            assert!(!viewport.running());
        });
        drop(root);
        drop(bee);
        app.quit();
    }

    #[test]
    fn viewport_mouse_input_changes_camera() {
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (view, cx) = app.add_window_view(|_, _| Bee::failure("test device".into()));
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(700.0), px(500.0)),
            |_, _| view.clone(),
        );

        let start = point(px(100.0), px(150.0));
        let end = point(px(150.0), px(180.0));
        let bounds = cx.debug_bounds("scene-canvas").unwrap();
        assert!(bounds.contains(&end), "viewport bounds: {bounds:?}");
        let initial = cx.update(|_, cx| view.read(cx).state.camera());
        cx.simulate_mouse_move(start, None, Modifiers::none());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        assert_eq!(
            cx.update(|_, cx| match view.read(cx).viewport.camera_gesture {
                Some(CameraGesture::Click(start)) => Some(start),
                _ => None,
            }),
            Some(start),
            "viewport bounds: {:?}",
            cx.debug_bounds("scene-canvas")
        );
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        assert_eq!(
            cx.update(|_, cx| match view.read(cx).viewport.camera_gesture {
                Some(CameraGesture::Orbit(last)) => Some(last),
                _ => None,
            }),
            Some(end)
        );
        let rotated = cx.update(|_, cx| view.read(cx).state.camera());
        assert_ne!(rotated.position(), initial.position());
        assert_ne!(
            rotated.view_transform().unwrap(),
            initial.view_transform().unwrap()
        );

        cx.simulate_mouse_up(
            point(px(690.0), px(480.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(start, None, Modifiers::none());
        assert_eq!(cx.update(|_, cx| view.read(cx).state.camera()), rotated);
        cx.simulate_event(ScrollWheelEvent {
            position: start,
            delta: ScrollDelta::Lines(point(0.0, 1.0)),
            ..Default::default()
        });
        let zoomed = cx.update(|_, cx| view.read(cx).state.camera());
        assert!(zoomed.distance < rotated.distance);
        assert_ne!(
            zoomed.view_transform().unwrap(),
            rotated.view_transform().unwrap()
        );
        assert_eq!(cx.update(|_, cx| view.read(cx).state.versions().camera), 2);
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(700.0), px(500.0)),
            |_, _| view.clone(),
        );
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.viewport.versions, Some(view.state.versions()));
        });
    }

    #[test]
    #[ignore = "requires a ray tracing device and Vulkan validation layer"]
    fn gpui_flow_connections_and_exposure_drive_rendering() {
        if std::env::var_os("BEE_TEST_FLOW_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "viewport::tests::gpui_flow_connections_and_exposure_drive_rendering",
                    "--ignored",
                    "--nocapture",
                ])
                .env("BEE_TEST_FLOW_CHILD", "1")
                .env("VK_LAYER_VALIDATE_SYNC", "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stdout}\n{stderr}");
            assert!(
                !stderr
                    .lines()
                    .any(|line| line.starts_with("Vulkan validation ") && line.contains("ERROR")),
                "{stderr}"
            );
            return;
        }

        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (view, cx) = app.add_window_view(|_, _| Bee::new());
        let dimensions = size(px(1100.0), px(1400.0));
        cx.simulate_resize(dimensions);
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| view.clone());
        cx.run_until_parked();
        let click = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
            let bounds = cx.debug_bounds(selector).expect(selector);
            cx.simulate_click(bounds.center(), Modifiers::none());
            cx.run_until_parked();
        };
        let original = cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert!(viewport.error.is_none(), "{:?}", viewport.error);
            viewport
                .image
                .as_ref()
                .unwrap()
                .as_bytes(0)
                .unwrap()
                .to_vec()
        });

        // 节点参数作用于当前的光栅化输出。
        click(cx, "flow-exposure-up-2");
        click(cx, "flow-exposure-up-2");
        click(cx, "flow-apply");
        let (raster_flow, raster_frame) = cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            let image = viewport.image.as_ref().unwrap();
            let brighter = image.as_bytes(0).unwrap();
            assert!(brighter.iter().zip(&original).any(|(new, old)| *new > *old));
            (viewport.flow.active().clone(), image.id)
        });

        // 缺少色调映射输入时只报告草稿错误，视口继续显示上一帧。
        click(cx, "flow-disconnect-2");
        click(cx, "flow-apply");
        assert!(cx.debug_bounds("flow-error").is_some());
        view.update_in(cx, |view, _, _| {
            let viewport = &view.viewport;
            let error = viewport.flow.error().expect("missing tone mapping input");
            assert!(error.contains("required input"), "{error}");
            assert_eq!(viewport.flow.active(), &raster_flow);
            assert_ne!(viewport.flow.draft(), &raster_flow);
            assert_eq!(viewport.image.as_ref().unwrap().id, raster_frame);
            assert_eq!(PAINTED_IMAGES.get().1.unwrap().1, raster_frame);
            view.console.drain();
            assert!(view.console.visible().any(|message| {
                message.level == DiagnosticLevel::Error
                    && message.source == "Render Flow"
                    && message.message == error
            }));
        });

        // 重连后应执行实际路径追踪，而不是只改变界面标记。
        click(cx, "flow-output-1");
        click(cx, "flow-input-2");
        click(cx, "flow-apply");
        let (backend, snapshot, extent, graph, path_pixels) = cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.viewport.mode, RenderMode::Path);
            assert_eq!(view.viewport.samples, 1);
            assert!(view.viewport.error.is_none(), "{:?}", view.viewport.error);
            assert!(view.viewport.flow.error().is_none());
            assert_eq!(view.viewport.flow.active(), view.viewport.flow.draft());
            let image = view.viewport.image.as_ref().unwrap();
            assert_ne!(image.id, raster_frame);
            assert_eq!(PAINTED_IMAGES.get().1.unwrap().1, image.id);
            (
                view.viewport.backend.as_ref().unwrap().clone(),
                view.state.snapshot(),
                view.viewport.extent.unwrap(),
                view.viewport.flow.active().clone(),
                image.as_bytes(0).unwrap().to_vec(),
            )
        });
        let mut fresh = bee_renderer::PathRenderer::new(&backend).unwrap();
        let expected = fresh
            .render_graph(&backend, &snapshot, extent.0, extent.1, 1, &graph)
            .unwrap();
        assert_eq!(path_pixels.len(), expected.len());
        let different = path_pixels
            .iter()
            .zip(&expected)
            .filter(|(a, b)| a.abs_diff(**b) > 2)
            .count();
        assert_eq!(
            different, 0,
            "{different} path image channels differ by more than 2"
        );

        // 重新映射曝光时仍呈现已有的首个样本。
        click(cx, "flow-exposure-up-2");
        click(cx, "flow-apply");
        let graph = cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert_eq!(viewport.samples, 1);
            assert!(viewport.image.as_ref().unwrap().as_bytes(0).unwrap() != path_pixels);
            viewport.flow.active().clone()
        });

        click(cx, "flow-output-0");
        click(cx, "flow-input-3");
        click(cx, "flow-apply");
        view.update_in(cx, |view, _, _| {
            let viewport = &view.viewport;
            assert_eq!(viewport.mode, RenderMode::Path);
            assert_eq!(viewport.flow.active(), &graph);
            let error = viewport.flow.error().expect("invalid flow error");
            assert!(viewport.notice().unwrap().1.contains(error));
            view.console.drain();
            assert!(view.console.visible().any(|message| {
                message.level == DiagnosticLevel::Error
                    && message.source == "Render Flow"
                    && message.message == error
            }));
        });
        click(cx, "flow-output-2");
        click(cx, "flow-input-3");
        click(cx, "flow-output-0");
        click(cx, "flow-input-2");
        click(cx, "flow-apply");
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.viewport.mode, RenderMode::Raster);
            assert!(view.viewport.error.is_none(), "{:?}", view.viewport.error);
            let expected = bee_renderer::render_raster_graph(
                &backend,
                &view.state.snapshot(),
                extent.0,
                extent.1,
                view.viewport.flow.active(),
            )
            .unwrap();
            assert!(view.viewport.image.as_ref().unwrap().as_bytes(0).unwrap() == expected);
        });
        cx.executor().advance_clock(Duration::from_millis(17));
        cx.run_until_parked();
        drop(fresh);
        drop(backend);
        assert!(!view.update_in(cx, |view, window, _| view.viewport.request_close(window)));
        cx.run_until_parked();
        assert!(cx.cx.update(|cx| cx.windows().is_empty()));
        drop(view);
        app.quit();
    }

    #[test]
    #[ignore = "requires a ray tracing device and Vulkan validation layer"]
    fn gpui_path_tracing_accumulates_and_discards_stale_frames() {
        if std::env::var_os("BEE_TEST_PATH_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "viewport::tests::gpui_path_tracing_accumulates_and_discards_stale_frames",
                    "--ignored",
                    "--nocapture",
                ])
                .env("BEE_TEST_PATH_CHILD", "1")
                .env("VK_LAYER_VALIDATE_SYNC", "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stdout}\n{stderr}");
            assert!(
                !stderr
                    .lines()
                    .any(|line| line.starts_with("Vulkan validation ") && line.contains("ERROR")),
                "{stderr}"
            );
            return;
        }
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (view, cx) = app.add_window_view(|_, _| Bee::new());
        let dimensions = size(px(800.0), px(300.0));
        cx.simulate_resize(dimensions);
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| view.clone());
        cx.run_until_parked();
        let path_button = cx.debug_bounds("path-mode").unwrap().center();
        cx.simulate_click(path_button, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert_eq!(viewport.mode, RenderMode::Path);
            assert!(viewport.error.is_none(), "{:?}", viewport.error);
            assert_eq!(viewport.samples, 1);
            assert!(viewport.image.is_some());
        });
        cx.executor().advance_clock(Duration::from_millis(17));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).viewport.samples, 2));
        let start = cx.debug_bounds("scene-canvas").unwrap().center();
        let first = point(start.x + px(8.0), start.y + px(4.0));
        let second = point(start.x + px(16.0), start.y + px(8.0));
        let (initial_camera, initial_image) = view.update_in(cx, |view, _, _| {
            view.viewport.render_delay = Some(FRAME_DELAY);
            (
                view.state.camera(),
                view.viewport.image.as_ref().unwrap().id,
            )
        });
        cx.simulate_mouse_move(start, None, Modifiers::none());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(first, MouseButton::Left, Modifiers::none());
        let first_version = cx.update(|_, cx| view.read(cx).state.versions());
        cx.simulate_mouse_move(second, MouseButton::Left, Modifiers::none());
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert!(viewport.running());
            assert_eq!(viewport.image.as_ref().unwrap().id, initial_image);
            assert_eq!(viewport.samples, 2);
        });
        finish_frame(cx);
        let latest_image = cx.update(|_, cx| {
            let view = view.read(cx);
            assert_ne!(view.state.versions(), first_version);
            assert_ne!(view.state.camera(), initial_camera);
            assert_eq!(view.viewport.image_versions, Some(view.state.versions()));
            assert_eq!(view.viewport.samples, 1);
            assert!(!view.viewport.running());
            view.viewport.image.as_ref().unwrap().id
        });
        cx.simulate_mouse_up(second, MouseButton::Left, Modifiers::none());

        // 旧计时器先到期，此时最新视角已显示且处于空闲。
        cx.executor().advance_clock(Duration::from_millis(8));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert!(!viewport.running());
            assert_eq!(viewport.image.as_ref().unwrap().id, latest_image);
            assert_eq!(viewport.samples, 1);
        });
        cx.executor().advance_clock(Duration::from_millis(15));
        finish_frame(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.viewport.image_versions, Some(view.state.versions()));
            assert_ne!(view.viewport.image.as_ref().unwrap().id, latest_image);
            assert_eq!(view.viewport.samples, 2);
        });

        // 旧快照仍在处理时连续更改状态；新历史必须从首个样本开始。
        view.update_in(cx, |view, window, cx| {
            view.viewport.render_delay = None;
            let original_id = view.viewport.image.as_ref().unwrap().id;
            view.viewport.start(&view.state, window, cx);
            assert!(view.viewport.running());
            let mut camera = view.state.camera();
            camera.orbit(30.0, 8.0);
            assert!(view.state.set_camera(camera));
            view.viewport
                .synchronize(view.viewport.extent, &view.state, window, cx);
            assert_eq!(view.viewport.image.as_ref().unwrap().id, original_id);
            let mut camera = view.state.camera();
            camera.orbit(25.0, -4.0);
            assert!(view.state.set_camera(camera));
            view.viewport
                .synchronize(view.viewport.extent, &view.state, window, cx);
            assert_eq!(view.viewport.image.as_ref().unwrap().id, original_id);
            let mut scene = view.state.scene().clone();
            scene.materials[1].albedo = [0.2, 0.7, 0.3];
            assert!(view.state.set_scene(scene));
            view.viewport
                .synchronize(view.viewport.extent, &view.state, window, cx);
        });
        cx.run_until_parked();
        let (backend, snapshot, extent, actual) = cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(!view.viewport.running());
            assert!(view.viewport.error.is_none(), "{:?}", view.viewport.error);
            assert_eq!(view.viewport.samples, 1);
            assert_eq!(view.viewport.image_versions, Some(view.state.versions()));
            (
                view.viewport.backend.as_ref().unwrap().clone(),
                view.state.snapshot(),
                view.viewport.extent.unwrap(),
                view.viewport
                    .image
                    .as_ref()
                    .unwrap()
                    .as_bytes(0)
                    .unwrap()
                    .to_vec(),
            )
        });
        let mut fresh = bee_renderer::PathRenderer::new(&backend).unwrap();
        let expected = fresh
            .render(&backend, &snapshot, extent.0, extent.1, 1)
            .unwrap();
        let differences = actual
            .iter()
            .zip(&expected)
            .filter(|(a, b)| a.abs_diff(**b) > 2)
            .count();
        assert!(
            differences == 0,
            "old frames contaminated the new sampling history: {differences} channels differ"
        );
        cx.executor().advance_clock(Duration::from_millis(17));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).viewport.samples, 2));
        let raster_button = cx.debug_bounds("raster-mode").unwrap().center();
        cx.simulate_click(raster_button, Modifiers::none());
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(17));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert_eq!(viewport.mode, RenderMode::Raster);
            assert_eq!(viewport.samples, 0);
            assert!(!viewport.running());
            assert!(viewport.error.is_none(), "{:?}", viewport.error);
            assert!(viewport.image.is_some());
        });
        let path_button = cx.debug_bounds("path-mode").unwrap().center();
        cx.simulate_click(path_button, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).viewport.mode, RenderMode::Path));
        cx.update(|_, cx| {
            cx.bind_keys([
                gpui::KeyBinding::new("tab", crate::FocusNext, None),
                gpui::KeyBinding::new("shift-tab", crate::FocusPrevious, None),
            ])
        });
        cx.simulate_keystrokes("shift-tab enter");
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).viewport.mode, RenderMode::Raster));
        cx.executor().advance_clock(Duration::from_millis(17));
        cx.run_until_parked();
        drop(fresh);
        drop(backend);
        assert!(!view.update_in(cx, |view, window, _| view.viewport.request_close(window)));
        cx.run_until_parked();
        assert!(cx.cx.update(|cx| cx.windows().is_empty()));
        drop(view);
        app.quit();
    }

    #[test]
    #[ignore = "requires a Vulkan graphics device"]
    fn gpui_unavailable_path_keeps_raster_view() {
        let mut backend = Backend::new(true).unwrap();
        backend.report.ray_tracing_missing = vec!["simulated missing ray tracing".into()];
        let backend = Arc::new(backend);
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
            cx.bind_keys([gpui::KeyBinding::new("tab", crate::FocusNext, None)]);
        });
        let mut bee = None;
        let (root, cx) = app.add_window_view(|window, cx| {
            let view = cx.new(|_| {
                let console = crate::workbench::console::Console::default();
                let mut document = bee::scene_document::SceneDocument::builtin();
                let (source, _) = document.applied_flow.display_source().unwrap();
                *document.applied_flow.module_mut(source).unwrap() = Module::PathTracing;
                document.draft_flow = document.applied_flow.clone();
                Bee::with_scene(Some(backend.clone()), vec![], console, &document).unwrap()
            });
            bee = Some(view.clone());
            let workbench = cx.new(|cx| crate::workbench::Workbench::new(view, window, cx));
            gpui_component::Root::new(workbench, window, cx)
        });
        let bee = bee.unwrap();
        let dimensions = size(px(960.0), px(640.0));
        cx.simulate_resize(dimensions);
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.run_until_parked();
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.run_until_parked();
        let (active, image_id, extent) = cx.update(|_, cx| {
            let bee = bee.read(cx);
            let viewport = &bee.viewport;
            assert_eq!(viewport.mode, RenderMode::Raster);
            let (level, notice) = viewport.notice().unwrap();
            assert_eq!(level, DiagnosticLevel::Warning);
            assert_eq!(
                notice,
                "Raster preview | Path tracing unavailable: simulated missing ray tracing"
            );
            (
                viewport.flow.active().clone(),
                viewport.image.as_ref().expect("raster image").id,
                viewport.extent,
            )
        });
        let canvas = cx.debug_bounds("scene-canvas").unwrap();
        assert!(cx.debug_bounds("viewport-notice").is_some());
        let raster_button = cx.debug_bounds("raster-mode").unwrap().center();
        cx.simulate_mouse_down(raster_button, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(canvas.center(), MouseButton::Left, Modifiers::none());
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.simulate_keystrokes("tab");
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        assert!(cx.debug_bounds("viewport-path-reason").is_some());
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let bee = bee.read(cx);
            let viewport = &bee.viewport;
            assert_eq!(viewport.mode, RenderMode::Raster);
            assert!(viewport.error.is_none(), "{:?}", viewport.error);
            assert_eq!(viewport.flow.active(), &active);
            assert_eq!(viewport.image.as_ref().unwrap().id, image_id);
            assert_eq!(viewport.extent, extent);
            assert!(viewport
                .notice()
                .unwrap()
                .1
                .contains("Path tracing unavailable: simulated missing ray tracing"));
        });
        assert_eq!(cx.debug_bounds("scene-canvas").unwrap(), canvas);
        let notice = cx.debug_bounds("viewport-notice").unwrap();
        assert!(notice.left() >= canvas.left() && notice.right() <= canvas.right());
        assert!(notice.top() >= canvas.top() && notice.bottom() <= canvas.bottom());

        let start = canvas.center();
        let end = point(start.x + px(20.0), start.y + px(10.0));
        cx.simulate_mouse_move(start, None, Modifiers::none());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.draw(point(px(0.0), px(0.0)), dimensions, |_, _| root.clone());
        cx.run_until_parked();
        bee.update_in(cx, |bee, _, _| {
            let viewport = &bee.viewport;
            assert_eq!(viewport.mode, RenderMode::Raster);
            assert_eq!(viewport.flow.active(), &active);
            assert_eq!(viewport.image_versions, Some(bee.state.versions()));
            assert_ne!(viewport.image.as_ref().unwrap().id, image_id);
            assert!(viewport.error.is_none(), "{:?}", viewport.error);
            bee.console.drain();
            assert_eq!(
                bee.console
                    .visible()
                    .filter(|message| {
                        message.level == DiagnosticLevel::Info
                            && message.source == "Viewport"
                            && message.message == "Image presentation: async Vulkan readback"
                    })
                    .count(),
                1
            );
            assert_eq!(
                bee.console
                    .visible()
                    .filter(|message| {
                        message.level == DiagnosticLevel::Error
                            && message.source == "Render Flow"
                            && message.message.contains("simulated missing ray tracing")
                    })
                    .count(),
                1
            );
        });
    }

    #[test]
    #[ignore = "requires a Vulkan graphics device and validation layer"]
    fn gpui_camera_input_changes_raster_image() {
        if std::env::var_os("BEE_TEST_CAMERA_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "viewport::tests::gpui_camera_input_changes_raster_image",
                    "--ignored",
                    "--nocapture",
                ])
                .env("BEE_TEST_CAMERA_CHILD", "1")
                .env("VK_LAYER_VALIDATE_SYNC", "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stdout}\n{stderr}");
            assert!(
                !stderr
                    .lines()
                    .any(|line| line.starts_with("Vulkan validation ") && line.contains("ERROR")),
                "{stderr}"
            );
            return;
        }
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (view, cx) = app.add_window_view(|_, _| Bee::new());
        cx.simulate_resize(size(px(700.0), px(500.0)));
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(700.0), px(500.0)),
            |_, _| view.clone(),
        );
        cx.run_until_parked();
        let (camera_before, image_before, idle_backend_owners) = cx.update(|_, cx| {
            let view = view.read(cx);
            assert!(view.viewport.error.is_none(), "{:?}", view.viewport.error);
            (
                view.state.camera(),
                view.viewport
                    .image
                    .as_ref()
                    .unwrap()
                    .as_bytes(0)
                    .unwrap()
                    .to_vec(),
                Arc::strong_count(view.viewport.backend.as_ref().unwrap()),
            )
        });
        view.update_in(cx, |view, _, _| {
            view.viewport.render_delay = Some(FRAME_DELAY);
        });
        let start = point(px(100.0), px(150.0));
        cx.simulate_mouse_move(start, None, Modifiers::none());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        for (index, position) in [
            point(px(120.0), px(160.0)),
            point(px(140.0), px(170.0)),
            point(px(170.0), px(180.0)),
        ]
        .into_iter()
        .enumerate()
        {
            cx.simulate_mouse_move(position, MouseButton::Left, Modifiers::none());
            cx.update(|_, cx| {
                let view = view.read(cx);
                assert_eq!(view.state.versions().camera, index as u64 + 1);
                assert!(view.viewport.running());
                assert_eq!(
                    Arc::strong_count(view.viewport.backend.as_ref().unwrap()),
                    idle_backend_owners
                );
            });
        }
        finish_frame(cx);
        finish_frame(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_ne!(view.state.camera(), camera_before);
            assert!(view.viewport.error.is_none(), "{:?}", view.viewport.error);
            assert!(!view.viewport.running());
            assert_eq!(view.viewport.image_versions, Some(view.state.versions()));
            assert!(
                view.viewport.image.as_ref().unwrap().as_bytes(0).unwrap() != image_before,
                "camera movement must change the rendered image"
            );
        });
        let end = point(px(170.0), px(180.0));
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        cx.simulate_event(ScrollWheelEvent {
            position: end,
            delta: ScrollDelta::Lines(point(0.0, 1.0)),
            ..Default::default()
        });
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.state.versions().camera, 4);
            assert!(view.viewport.running());
        });
        finish_frame(cx);
        cx.update(|_, cx| {
            let view = view.read(cx);
            assert_eq!(view.viewport.image_versions, Some(view.state.versions()));
            assert!(!view.viewport.running());
        });
    }

    #[test]
    #[ignore = "requires a Vulkan graphics device"]
    fn gpui_displays_readback_and_recovers_from_resize_and_failure() {
        if std::env::var_os("BEE_TEST_VIEWPORT_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "viewport::tests::gpui_displays_readback_and_recovers_from_resize_and_failure",
                    "--ignored",
                    "--nocapture",
                ])
                .env("BEE_TEST_VIEWPORT_CHILD", "1")
                .env("VK_LAYER_VALIDATE_SYNC", "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stdout}\n{stderr}");
            assert!(
                !stderr.lines().any(|line| {
                    line.starts_with("Vulkan validation ") && line.contains("ERROR")
                }),
                "{stderr}"
            );
            return;
        }

        // 渲染初始图像，验证尺寸和场景内容。
        let mut app = gpui::TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let cx = app.add_empty_window();
        let view = cx.update(|_, cx| cx.new(|_| Bee::new()));
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx)
                    .viewport
                    .backend
                    .as_ref()
                    .unwrap()
                    .report
                    .validation,
                bee_vulkan::ValidationStatus::Enabled
            );
        });

        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(700.0), px(500.0)),
            |_, _| view.clone(),
        );
        cx.run_until_parked();
        let (old_image, original_extent) = cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert!(!viewport.running());
            assert!(viewport.error.is_none(), "{:?}", viewport.error);
            let image = viewport.image.as_ref().expect("Vulkan image");
            let extent = viewport.extent.unwrap();
            assert_eq!(image.size(0).width.0 as u32, extent.0);
            assert_eq!(image.size(0).height.0 as u32, extent.1);
            let bytes = image.as_bytes(0).unwrap();
            assert!(bytes
                .chunks_exact(4)
                .any(|p| p[2] > p[0].saturating_add(20)));
            assert!(bytes
                .chunks_exact(4)
                .any(|p| p[0] > p[2].saturating_add(20)));
            (Arc::downgrade(image), extent)
        });
        // 新输入等待期间保留上一张图，完成的兼容相机帧要通知界面。
        let notified = std::rc::Rc::new(std::cell::Cell::new(None));
        let _observer = view.update_in(cx, |view, _, cx| {
            view.viewport.render_delay = Some(FRAME_DELAY);
            let notified = notified.clone();
            cx.observe_self(move |view, _| notified.set(view.viewport.image_versions))
        });
        let latest_version = view.update_in(cx, |view, window, cx| {
            let original_id = view.viewport.image.as_ref().unwrap().id;
            let mut camera = view.state.camera();
            assert!(camera.orbit(20.0, 5.0));
            assert!(view.state.set_camera(camera));
            view.viewport
                .synchronize(view.viewport.extent, &view.state, window, cx);
            assert!(view.viewport.running());
            assert_eq!(view.viewport.image.as_ref().unwrap().id, original_id);
            assert!(camera.orbit(25.0, -3.0));
            assert!(view.state.set_camera(camera));
            view.viewport
                .synchronize(view.viewport.extent, &view.state, window, cx);
            assert_eq!(view.viewport.image.as_ref().unwrap().id, original_id);
            view.state.versions()
        });
        let previous_paints = PAINTED_IMAGES.get().0;
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(700.0), px(500.0)),
            |_, _| view.clone(),
        );
        assert_eq!(PAINTED_IMAGES.get().0, previous_paints + 1);
        finish_frame(cx);
        assert_eq!(notified.get(), Some(latest_version));
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert!(!viewport.running());
            assert_eq!(viewport.image_versions, Some(latest_version));
            assert!(viewport.error.is_none(), "{:?}", viewport.error);
        });
        // 替换图集条目前，先验证 GPUI 的 paint_image 路径。
        let previous_paints = PAINTED_IMAGES.get().0;
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(700.0), px(500.0)),
            |_, _| view.clone(),
        );
        assert_eq!(PAINTED_IMAGES.get().0, previous_paints + 1);
        cx.simulate_resize(size(px(850.0), px(600.0)));
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(850.0), px(600.0)),
            |_, _| view.clone(),
        );
        finish_frame(cx);
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert_ne!(viewport.extent, Some(original_extent));
            let extent = viewport.extent.unwrap();
            let image = viewport.image.as_ref().unwrap();
            assert_eq!(image.size(0).width.0 as u32, extent.0);
            assert_eq!(image.size(0).height.0 as u32, extent.1);
        });
        assert!(old_image.upgrade().is_none());

        // GPUI 在窗口最小化时暂停帧回调，恢复时发送尺寸变化事件。
        let (generation, image_id) = cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            (viewport.generation, viewport.image.as_ref().unwrap().id)
        });
        cx.run_until_parked();
        cx.simulate_resize(size(px(850.0), px(600.0)));
        let previous_paints = PAINTED_IMAGES.get().0;
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(850.0), px(600.0)),
            |_, _| view.clone(),
        );
        cx.run_until_parked();
        assert_eq!(PAINTED_IMAGES.get().0, previous_paints + 1);
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert_eq!(viewport.generation, generation);
            assert_eq!(viewport.image.as_ref().unwrap().id, image_id);
            assert!(!viewport.running());
        });

        let expect_replacement = |cx: &mut gpui::VisualTestContext, previous| {
            cx.run_until_parked();
            cx.update(|_, cx| {
                let viewport = &view.read(cx).viewport;
                assert!(
                    viewport.running(),
                    "replaced request must start immediately"
                );
                assert_eq!(viewport.image.as_ref().map(|image| image.id), previous);
                assert!(viewport.error.is_none(), "{:?}", viewport.error);
            });
            finish_frame(cx);
            cx.update(|_, cx| {
                let view = view.read(cx);
                let viewport = &view.viewport;
                assert!(!viewport.running());
                assert!(viewport.error.is_none(), "{:?}", viewport.error);
                assert_eq!(viewport.versions, Some(view.state.versions()));
                assert_eq!(viewport.image_versions, Some(view.state.versions()));
                let image = viewport.image.as_ref().unwrap();
                assert_ne!(Some(image.id), previous);
                assert_eq!(
                    Some((image.size(0).width.0 as u32, image.size(0).height.0 as u32)),
                    viewport.extent
                );
            });
        };

        // 分别更改尚未同步的场景、渲染和显示参数，避免一处检查掩盖另一处。
        let changes: [fn(&mut SceneState); 3] = [
            |state| {
                let mut scene = state.scene().clone();
                scene.materials[0].albedo[0] = 0.4;
                assert!(state.set_scene(scene));
            },
            |state| {
                assert!(state.set_render_parameters(bee_scene::RenderParameters {
                    max_path_bounces: 3,
                }));
            },
            |state| {
                assert!(state.set_display_parameters(DisplayParameters { exposure_ev: 1.0 }));
            },
        ];
        for change in changes {
            let previous = view.update_in(cx, |view, window, cx| {
                view.viewport.start(&view.state, window, cx);
                change(&mut view.state);
                assert_ne!(view.viewport.versions, Some(view.state.versions()));
                view.viewport.image.as_ref().unwrap().id
            });
            cx.run_until_parked();
            finish_frame(cx);
            expect_replacement(cx, Some(previous));
        }

        // 同模式应用不同流程也会淘汰在途帧。
        let previous = view.update_in(cx, |view, window, cx| {
            view.viewport.start(&view.state, window, cx);
            let versions = view.state.versions();
            let viewport = &mut view.viewport;
            let original_graph = viewport.flow.active().clone();
            let tone = original_graph
                .nodes()
                .find_map(|(id, module)| matches!(module, Module::ToneMapping { .. }).then_some(id))
                .unwrap();
            *viewport.flow.draft_mut().module_mut(tone).unwrap() = Module::ToneMapping {
                exposure_ev: view.state.snapshot().display.exposure_ev,
            };
            viewport.apply_flow(&mut view.state, window, cx);
            assert_ne!(viewport.flow.active(), &original_graph);
            assert_eq!(viewport.mode, RenderMode::Raster);
            assert_eq!(view.state.versions(), versions);
            viewport.image.as_ref().unwrap().id
        });
        expect_replacement(cx, Some(previous));

        // 只显示最新尺寸的图像；尺寸为空时清除图像。
        view.update_in(cx, |view, window, cx| {
            view.viewport
                .synchronize(Some((17, 9)), &view.state, window, cx);
            view.viewport
                .synchronize(Some((7, 13)), &view.state, window, cx);
            assert!(view.viewport.running());
            assert!(view.viewport.image.is_none());
        });
        expect_replacement(cx, None);
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert_eq!(viewport.extent, Some((7, 13)));
            let image = viewport.image.as_ref().unwrap();
            assert_eq!(image.size(0).width.0, 7);
            assert_eq!(image.size(0).height.0, 13);
        });

        view.update_in(cx, |view, window, cx| {
            view.viewport
                .synchronize(Some((19, 11)), &view.state, window, cx);
        });
        cx.run_until_parked();
        view.update_in(cx, |view, window, cx| {
            view.viewport.synchronize(None, &view.state, window, cx);
            assert!(view.viewport.image.is_none());
            assert!(view.viewport.running());
        });
        finish_frame(cx);
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert!(!viewport.running());
            assert!(viewport.image.is_none());
            assert!(viewport.extent.is_none());
        });
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(850.0), px(600.0)),
            |_, _| view.clone(),
        );
        finish_frame(cx);
        cx.update(|_, cx| assert!(view.read(cx).viewport.image.is_some()));

        // 隐藏后以相同尺寸和相机恢复，旧帧的版本仍相同。
        view.update_in(cx, |view, window, cx| {
            let extent = view.viewport.extent;
            view.viewport.start(&view.state, window, cx);
            assert!(view.viewport.running());
            view.viewport.set_active(false, &view.state, window, cx);
            view.viewport.set_active(true, &view.state, window, cx);
            view.viewport.synchronize(extent, &view.state, window, cx);
            assert!(view.viewport.image.is_none());
        });
        expect_replacement(cx, None);

        // 已被取代的失败不能清除上一张图或送出诊断。
        let previous = view.update_in(cx, |view, window, cx| {
            let scene = view.state.scene().clone();
            let mut invalid = scene.clone();
            invalid.environment[0] = -1.0;
            assert!(view.state.set_scene(invalid));
            view.viewport
                .synchronize(view.viewport.extent, &view.state, window, cx);
            assert!(view.viewport.running());
            assert!(view.state.set_scene(scene));
            view.viewport
                .synchronize(view.viewport.extent, &view.state, window, cx);
            view.viewport.image.as_ref().unwrap().id
        });
        expect_replacement(cx, Some(previous));
        view.update_in(cx, |view, _, _| {
            view.console.drain();
            assert!(!view
                .console
                .visible()
                .any(|message| message.level == DiagnosticLevel::Error
                    && message.source == "Viewport"));
        });

        // 读回和上传失败时应清除图像，并在尺寸变化后恢复。
        view.update_in(cx, |view, window, cx| {
            view.viewport.render_delay = None;
            view.viewport
                .synchronize(Some((u32::MAX, 1)), &view.state, window, cx);
        });
        cx.run_until_parked();
        view.update_in(cx, |view, _, _| {
            let viewport = &view.viewport;
            assert!(viewport.image.is_none());
            let error = viewport.error.as_ref().unwrap();
            assert!(error.contains("readback failed"));
            let (_, notice) = viewport.notice().unwrap();
            assert!(notice.contains(error) && notice.contains("See Console"));
            view.console.drain();
            assert!(view.console.visible().any(|message| {
                message.level == DiagnosticLevel::Error
                    && message.source == "Viewport"
                    && message.message == *error
            }));
        });
        view.update_in(cx, |view, window, cx| {
            view.viewport
                .synchronize(Some((17, 9)), &view.state, window, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert!(viewport.error.is_none());
            assert_eq!(viewport.image.as_ref().unwrap().size(0).width.0, 17);
        });
        view.update_in(cx, |view, window, _| {
            view.viewport
                .fail("GPUI image upload failed: simulated".into(), window);
            assert!(view.viewport.image.is_none());
            assert!(view.viewport.error().unwrap().contains("upload failed"));
        });
        cx.simulate_resize(size(px(250.0), px(320.0)));
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(250.0), px(320.0)),
            |_, _| view.clone(),
        );
        cx.run_until_parked();
        cx.update(|_, cx| {
            let viewport = &view.read(cx).viewport;
            assert!(viewport.error.is_none());
            assert!(viewport.extent.is_some());
            assert!(viewport.image.is_some());
        });
        assert!(!view.update_in(cx, |view, window, _| view.viewport.request_close(window)));
        cx.run_until_parked();
    }
}
