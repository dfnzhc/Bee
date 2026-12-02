use super::{flow, focused, selectable, status, Editor, Level, Selection};
use crate::{
    gizmo::{Drag, DragStatus, Gizmo, Tool},
    picking::CanvasRegion,
};
use bee_renderer::ModuleKind;
use bee_scene::{Angle, Camera, InstanceId, Scene, Transform3, WorldState};
use egui::{pos2, Color32, Key, PointerButton, Pos2, Rect, Response, Sense, TextureId, Ui, Vec2};
use std::collections::HashMap;

pub(super) const VIEWPORT_TEXTURE: u64 = 0;

#[derive(Default)]
pub(super) struct Viewport {
    pub region: Option<CanvasRegion>,
    pub drag: Option<Drag>,
    pub tool: Tool,
    pub local: bool,
    pub unavailable: Option<String>,
    pub error: Option<String>,
    pub samples: u32,
    pub presented: Option<Presented>,
    gesture: Option<Gesture>,
}

struct Gesture {
    start: Pos2,
    last: Pos2,
    orbit: bool,
}

pub(super) struct Presented {
    region: CanvasRegion,
    camera: Camera,
    scene_id: u64,
    edited: HashMap<InstanceId, Transform3>,
}

impl Viewport {
    pub fn mark_presented(&mut self, region: CanvasRegion, world: &WorldState) {
        self.presented = Some(Presented {
            region,
            camera: world.camera(),
            scene_id: world.scene().revisions().scene_id,
            edited: HashMap::new(),
        });
    }

    pub fn remember_transform(&mut self, scene: &Scene, id: InstanceId) {
        if let Some(frame) = self
            .presented
            .as_mut()
            .filter(|frame| frame.scene_id == scene.revisions().scene_id)
        {
            if let Some(instance) = scene.instance(id) {
                frame.edited.entry(id).or_insert(instance.transform);
            }
        }
    }

    pub fn reset_scene(&mut self) {
        self.region = None;
        self.drag = None;
        self.gesture = None;
        self.samples = 0;
        self.presented = None;
        self.error = None;
    }
}

impl Editor {
    pub(super) fn viewport_ui(&mut self, ui: &mut Ui) {
        self.viewport_toolbar(ui);
        let (bounds, canvas) =
            ui.allocate_exact_size(ui.available_size().max(Vec2::ZERO), Sense::click_and_drag());
        let region = CanvasRegion::new(bounds, ui.clip_rect(), ui.pixels_per_point());
        self.viewport.region = region;
        let Some(region) = region else { return };
        let painter = ui.painter().with_clip_rect(region.visible());
        painter.rect_filled(bounds, 0.0, Color32::from_gray(17));
        if let Some(error) = &self.viewport.error {
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(region.visible().shrink(8.0)),
                |ui| {
                    ui.set_clip_rect(region.visible());
                    ui.label(status(Level::Error, error));
                },
            );
            return;
        }
        painter.image(
            TextureId::User(VIEWPORT_TEXTURE),
            bounds,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        self.viewport_input(ui, &canvas, region);
        if let Some(gizmo) = self.gizmo(region, None) {
            let hover = canvas
                .contains_pointer()
                .then(|| {
                    canvas
                        .interact_pointer_pos()
                        .or_else(|| ui.input(|input| input.pointer.hover_pos()))
                })
                .flatten();
            gizmo.paint(&painter, hover);
        }
    }

    fn viewport_toolbar(&mut self, ui: &mut Ui) {
        let session = self.session.as_ref().unwrap();
        let applied = session.content.flow.applied();
        let path = flow::source(applied)
            .is_some_and(|id| applied.node(id).unwrap().kind == ModuleKind::PathTracing);
        let tracing = path && self.viewport.unavailable.is_none();
        let shear = self
            .selected_edit()
            .is_some_and(|(_, edit)| edit.components.is_none());
        ui.horizontal(|ui| {
            if selectable(ui, !tracing, "Raster").clicked() {
                self.select_source(ModuleKind::Rasterization);
            }
            let path_button = ui.add_enabled(
                self.viewport.unavailable.is_none(),
                egui::Button::selectable(tracing, "Path tracing"),
            );
            if focused(ui, path_button).clicked() {
                self.select_source(ModuleKind::PathTracing);
            }
            ui.separator();
            for (tool, label, shortcut) in [
                (Tool::Move, "Move", "W"),
                (Tool::Rotate, "Rotate", "E"),
                (Tool::Scale, "Scale", "R"),
            ] {
                let response = ui.add_enabled(
                    !shear || tool == Tool::Move,
                    egui::Button::selectable(
                        self.viewport.tool.settings(self.viewport.local, shear).0 == tool,
                        label,
                    ),
                );
                if focused(ui, response).on_hover_text(shortcut).clicked() {
                    self.viewport.tool = tool;
                }
            }
            let axis = if shear || !self.viewport.local && self.viewport.tool != Tool::Scale {
                "World"
            } else {
                "Local"
            };
            let swap_axes = ui.add_enabled(
                !shear && self.viewport.tool != Tool::Scale,
                egui::Button::new(axis),
            );
            if focused(ui, swap_axes)
                .on_hover_text("Toggle world / local axes")
                .clicked()
            {
                self.viewport.local = !self.viewport.local;
            }
            ui.separator();
            if tracing {
                ui.label(format!("Samples {}", self.viewport.samples));
            } else if let Some(reason) = &self.viewport.unavailable {
                let label = if path {
                    "Raster fallback"
                } else {
                    "RT unavailable"
                };
                let menu = ui.menu_button(status(Level::Warning, label), |ui| {
                    ui.set_max_width(300.0);
                    ui.label(reason);
                });
                focused(ui, menu.response).on_hover_text(reason);
            }
        });
        if shear {
            // 剪切说明放在工具提示里，避免改变视口高度及光追累积。
            ui.response()
                .on_hover_text("Sheared transform: world-axis move only");
        }
    }

    fn selected_edit(
        &mut self,
    ) -> Option<(bee_scene::InstanceId, crate::transform::TransformEdit)> {
        let Selection::Instance(id) = self.selection? else {
            return None;
        };
        let instance = self.session.as_ref()?.content.world.scene().instance(id)?;
        let edit = self
            .viewport
            .drag
            .as_ref()
            .filter(|drag| drag.id() == id)
            .map_or_else(
                || self.properties.transform(id, instance.transform),
                |drag| drag.edit(),
            );
        Some((id, edit))
    }

    pub(super) fn gizmo(&mut self, region: CanvasRegion, camera: Option<Camera>) -> Option<Gizmo> {
        let (_, edit) = self.selected_edit()?;
        let camera =
            camera.unwrap_or_else(|| self.session.as_ref().unwrap().content.world.camera());
        Gizmo::new(
            region,
            camera,
            edit,
            self.viewport.tool,
            self.viewport.local,
        )
    }

    pub(super) fn cancel_drag(&mut self) {
        if let Some(mut drag) = self.viewport.drag.take() {
            if let Some(session) = self.session.as_mut() {
                self.viewport
                    .remember_transform(session.content.world.scene(), drag.id());
                let result = drag
                    .cancel(session.content.world.scene_mut())
                    .map_err(|error| error.to_string());
                self.report(result);
            }
        }
    }

    fn viewport_input(&mut self, ui: &Ui, canvas: &Response, region: CanvasRegion) {
        if self.dialog.is_some() {
            self.cancel_drag();
            self.viewport.gesture = None;
            return;
        }
        if canvas.has_focus() {
            for (key, tool) in [
                (Key::W, Tool::Move),
                (Key::E, Tool::Rotate),
                (Key::R, Tool::Scale),
            ] {
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key)) {
                    self.viewport.tool = tool;
                }
            }
        }
        if let Some(mut drag) = self.viewport.drag.take() {
            let content = &mut self.session.as_mut().unwrap().content;
            if !canvas.has_focus() {
                self.viewport.drag = Some(drag);
                self.cancel_drag();
                return;
            }
            self.viewport
                .remember_transform(content.world.scene(), drag.id());
            match ui.input(|input| drag.update(content.world.scene_mut(), input)) {
                Ok(DragStatus::Active) => self.viewport.drag = Some(drag),
                Ok(DragStatus::Committed(edit)) => {
                    content.track_transform(drag.id());
                    self.properties.edit = Some((drag.id(), edit));
                }
                Ok(DragStatus::Cancelled) => {}
                Err(error) => self.report(Err(error.to_string())),
            }
            return;
        }
        let (cursor, pressed, released, down, window_focused, scroll) = ui.input(|input| {
            (
                input.pointer.interact_pos(),
                input.pointer.button_pressed(PointerButton::Primary),
                input.pointer.primary_released(),
                input.pointer.primary_down(),
                input.focused,
                input.smooth_scroll_delta.y,
            )
        });
        if !window_focused {
            self.viewport.gesture = None;
            return;
        }
        let world = &self.session.as_ref().unwrap().content.world;
        let live = world.camera();
        let scene_id = world.scene().revisions().scene_id;
        let displayed = self
            .viewport
            .presented
            .as_ref()
            .filter(|frame| frame.scene_id == scene_id && frame.region == region);
        if pressed && canvas.contains_pointer() {
            if let Some(cursor) = cursor.filter(|pos| region.visible().contains(*pos)) {
                canvas.request_focus();
                if let Some(camera) = displayed.map(|frame| frame.camera) {
                    if let Some(gizmo) = self.gizmo(region, Some(camera)) {
                        if let Some(Selection::Instance(id)) = self.selection {
                            let scene = self.session.as_ref().unwrap().content.world.scene();
                            if let Some(drag) = gizmo.start_drag(scene, id, cursor) {
                                self.viewport.drag = Some(drag);
                                return;
                            }
                        }
                    }
                }
                self.viewport.gesture = Some(Gesture {
                    start: cursor,
                    last: cursor,
                    orbit: false,
                });
            }
        }
        let mut camera = live;
        if let Some(mut gesture) = self.viewport.gesture.take() {
            if let Some(cursor) = cursor {
                gesture.orbit |= cursor.distance(gesture.start) > 4.0;
                if gesture.orbit {
                    camera = orbit(camera, cursor - gesture.last);
                    gesture.last = cursor;
                } else if released && canvas.contains_pointer() {
                    if let Some(frame) = self
                        .viewport
                        .presented
                        .as_ref()
                        .filter(|frame| frame.scene_id == scene_id && frame.region == region)
                    {
                        let scene = self.session.as_ref().unwrap().content.world.scene();
                        let selection = region.pick_with(scene, frame.camera, cursor, |id| {
                            frame.edited.get(&id).copied()
                        });
                        self.select(selection.map(Selection::Instance));
                    }
                }
            }
            if down && !released {
                self.viewport.gesture = Some(gesture);
            }
        }
        if scroll != 0.0 && canvas.contains_pointer() {
            let offset = camera.eye - camera.target;
            let distance = offset.length();
            let zoomed = (distance * (-0.003 * scroll).exp()).clamp(camera.near, camera.far);
            camera.eye = camera.target + offset * (zoomed / distance);
        }
        if camera != live {
            let result = self
                .session
                .as_mut()
                .unwrap()
                .content
                .world
                .set_camera(camera)
                .map_err(|error| error.to_string());
            self.report(result);
        }
    }
}

fn orbit(mut camera: Camera, delta: Vec2) -> Camera {
    if delta == Vec2::ZERO {
        return camera;
    }
    let up = camera.up.normalize();
    let rotate = |axis: bee_scene::Vector3, angle| {
        Transform3::rotation(axis.x, axis.y, axis.z, Angle::radians(angle))
    };
    let offset = rotate(up, -delta.x * 0.009).transform_vector3d(camera.eye - camera.target);
    let right = up.cross(offset).normalize();
    let pitched = rotate(right, -delta.y * 0.009).transform_vector3d(offset);
    camera.eye = camera.target
        + if pitched.normalize().dot(up).abs() < 0.997 {
            pitched
        } else {
            offset
        };
    camera
}
