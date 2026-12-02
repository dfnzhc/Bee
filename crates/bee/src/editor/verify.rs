use super::{extent, Workbench};
use crate::{
    editor::{
        panels::Selection,
        render::Result,
        session::{Dialog, SceneProject},
    },
    gizmo::HandleId,
    project::ProjectLocation,
    scene_document::SceneDocument,
};
use bee_renderer::ModuleKind;
use bee_rhi::{AcquireResult, Swapchain};
use bee_scene::{Camera, InstanceId, Transform3};
use egui::{pos2, vec2, Event, Key, Modifiers, Pos2, RawInput};
use std::time::{Duration, Instant};
use winit::dpi::PhysicalSize;

enum Phase {
    Landing,
    Raster,
    OrbitStart {
        camera: Camera,
        cursor: Pos2,
    },
    OrbitPreview {
        camera: Camera,
        cursor: Pos2,
    },
    Select,
    GizmoStart {
        id: InstanceId,
        matrix: Transform3,
        cursor: Pos2,
    },
    GizmoPreview {
        id: InstanceId,
        matrix: Transform3,
    },
    GizmoCancel {
        id: InstanceId,
        matrix: Transform3,
    },
    Trace,
    Panel {
        samples: u32,
    },
    Resize([u32; 2]),
    Minimize([u32; 2]),
    Restore([u32; 2]),
}

pub(super) struct Verification {
    project: tempfile::TempDir,
    phase: Phase,
    last: u64,
    inject: Vec<Event>,
    deadline: Instant,
}

impl Verification {
    pub fn new() -> Result<Self> {
        let project = tempfile::tempdir()?;
        SceneProject::create(
            ProjectLocation::ExistingEmptyDirectory(project.path()),
            "Verify",
            "Example",
            &SceneDocument::builtin(),
        )?;
        Ok(Self {
            project,
            phase: Phase::Landing,
            last: 0,
            inject: Vec::new(),
            deadline: Instant::now() + Duration::from_secs(90),
        })
    }

    pub fn advance_samples(&self) -> bool {
        matches!(
            self.phase,
            Phase::Trace | Phase::Resize(_) | Phase::Restore(_)
        )
    }

    pub fn input(&mut self, input: &mut RawInput) {
        input.focused = true;
        input.events.append(&mut self.inject);
    }

    pub fn advance(&mut self, app: &mut Workbench) -> Result<()> {
        if Instant::now() >= self.deadline {
            return Err(format!(
                "Bee verification timed out at frame {} ({:?})",
                app.submitted,
                app.last.as_ref().map(|stats| stats.extent)
            )
            .into());
        }
        if let Phase::Minimize(size) = self.phase {
            if extent(&app.window) == [0, 0] {
                app.swapchain.resize([0, 0]);
                require(
                    matches!(
                        app.swapchain
                            .try_acquire(app.executor.device_mut(), app.slot)?,
                        AcquireResult::Minimized
                    ),
                    "acquired a minimized swapchain",
                )?;
                app.renderer.invalidate_viewport();
                app.window.set_minimized(false);
                self.phase = Phase::Restore(size);
            }
            return Ok(());
        }
        if self.last == app.submitted {
            return Ok(());
        }
        self.last = app.submitted;
        let stats = app.last.as_ref().unwrap();
        require(
            !stats.view_error,
            app.editor
                .viewport
                .error
                .as_deref()
                .unwrap_or("viewport error"),
        )?;
        let editor = &mut app.editor;
        self.phase = match self.phase {
            Phase::Landing => {
                require(
                    stats.viewport.is_none() && editor.session.is_none(),
                    "expected the project chooser",
                )?;
                editor.open_project(self.project.path().to_owned(), None)?;
                Phase::Raster
            }
            Phase::Raster => {
                verify_area(editor)?;
                require(
                    stats.scene.is_some_and(|work| work.raster_draws > 0),
                    "the opened example did not rasterize",
                )?;
                let cursor = editor.viewport.region.unwrap().visible().center();
                let camera = editor.session.as_ref().unwrap().content.world.camera();
                self.inject = vec![Event::PointerMoved(cursor), pointer(cursor, true)];
                Phase::OrbitStart { camera, cursor }
            }
            Phase::OrbitStart { camera, cursor } => {
                let cursor = cursor + vec2(41.0, 9.0);
                self.inject.push(Event::PointerMoved(cursor));
                Phase::OrbitPreview { camera, cursor }
            }
            Phase::OrbitPreview { camera, cursor } => {
                let updated = editor.session.as_ref().unwrap().content.world.camera();
                require(
                    updated != camera
                        && stats.scene.is_some_and(|work| {
                            work.raster_draws > 0 && work.scene.upload_bytes == 0
                        }),
                    "camera drag did not present an incremental raster frame",
                )?;
                self.inject.push(pointer(cursor, false));
                Phase::Select
            }
            Phase::Select => {
                let (id, matrix) = example_instance(editor)?;
                editor.select(Some(Selection::Instance(id)));
                let cursor = handle(editor)?;
                self.inject = vec![Event::PointerMoved(cursor), pointer(cursor, true)];
                Phase::GizmoStart { id, matrix, cursor }
            }
            Phase::GizmoStart { id, matrix, cursor } => {
                require(
                    editor.viewport.drag.is_some(),
                    "Gizmo did not capture the pointer",
                )?;
                self.inject
                    .push(Event::PointerMoved(cursor + vec2(37.0, -7.0)));
                Phase::GizmoPreview { id, matrix }
            }
            Phase::GizmoPreview { id, matrix } => {
                let work = stats.scene.ok_or("Gizmo preview did not redraw")?;
                require(
                    instance_transform(editor, id)? != matrix
                        && work.scene.meshes_uploaded == 0
                        && work.scene.upload_bytes > 0,
                    "Gizmo preview did not update the instance incrementally",
                )?;
                self.inject = vec![
                    escape(),
                    pointer(editor.viewport.region.unwrap().bounds().center(), false),
                ];
                Phase::GizmoCancel { id, matrix }
            }
            Phase::GizmoCancel { id, matrix } => {
                require(
                    instance_transform(editor, id)? == matrix
                        && editor.viewport.drag.is_none()
                        && !editor.dirty(),
                    "Esc did not restore the committed transform",
                )?;
                editor.select_source(ModuleKind::PathTracing);
                Phase::Trace
            }
            Phase::Trace => {
                let samples = editor.viewport.samples;
                if editor.tracing() && samples < 2 {
                    Phase::Trace
                } else {
                    if editor.viewport.unavailable.is_some() {
                        require(
                            stats.scene.is_some_and(|work| work.raster_draws > 0) && samples == 0,
                            "missing raster fallback",
                        )?;
                    }
                    editor.select(Some(Selection::Camera));
                    Phase::Panel { samples }
                }
            }
            Phase::Panel { samples } => {
                require(
                    stats.scene.is_none() && editor.viewport.samples == samples,
                    "a panel update did not reuse viewport history",
                )?;
                let current = stats.extent;
                let next = [current[0] - 80, current[1] - 60];
                let _ = app
                    .window
                    .request_inner_size(PhysicalSize::new(next[0], next[1]));
                Phase::Resize(next)
            }
            Phase::Resize(size) if stats.extent == size => {
                require(
                    stats.viewport.is_some() && stats.scene.is_some(),
                    "the resized viewport was not rendered",
                )?;
                app.window.set_minimized(true);
                Phase::Minimize(size)
            }
            Phase::Restore(size) if stats.extent == size && stats.viewport.is_some() => {
                editor.request_exit();
                let Some(Dialog::Unsaved(discard)) = editor.dialog.take() else {
                    return Err("expected confirmation before closing an edited scene".into());
                };
                discard(editor)?;
                println!("Verified project opening, camera and Gizmo previews, history reuse, resize and minimize/restore");
                Phase::Restore(size)
            }
            Phase::Resize(size) => Phase::Resize(size),
            Phase::Restore(size) => Phase::Restore(size),
            Phase::Minimize(_) => unreachable!(),
        };
        Ok(())
    }
}

fn require(condition: bool, error: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(error.into())
    }
}

fn verify_area(editor: &crate::editor::Editor) -> Result<()> {
    require(
        editor.viewport.presented.is_some() && editor.viewport.region.is_some(),
        "viewport not presented",
    )
}

pub(super) fn example_instance(editor: &crate::editor::Editor) -> Result<(InstanceId, Transform3)> {
    let session = editor.session.as_ref().ok_or("no verification project")?;
    session
        .content
        .world
        .scene()
        .instances()
        .next()
        .map(|(id, instance)| (id, instance.transform))
        .ok_or_else(|| "no example instance".into())
}

pub(super) fn instance_transform(
    editor: &crate::editor::Editor,
    id: InstanceId,
) -> Result<Transform3> {
    Ok(editor
        .session
        .as_ref()
        .unwrap()
        .content
        .world
        .scene()
        .instance(id)
        .ok_or("missing instance")?
        .transform)
}

pub(super) fn handle(editor: &mut crate::editor::Editor) -> Result<Pos2> {
    let region = editor
        .viewport
        .region
        .ok_or("no viewport to pick a handle")?;
    let gizmo = editor
        .gizmo(region, None)
        .ok_or("selected instance has no visible Gizmo")?;
    let visible = region.visible();
    for y in (visible.top().ceil() as i32..visible.bottom().ceil() as i32).step_by(2) {
        for x in (visible.left().ceil() as i32..visible.right().ceil() as i32).step_by(2) {
            let point = pos2(x as f32, y as f32);
            if gizmo.hit(point) == Some(HandleId::Axis(0)) {
                return Ok(point);
            }
        }
    }
    Err("no visible X handle".into())
}

pub(super) fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

pub(super) fn escape() -> Event {
    Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[cfg(test)]
#[path = "gpu_tests.rs"]
mod gpu_tests;
