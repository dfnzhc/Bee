use super::{
    button, focused, selectable, status, Editor, FolderPicker, Level, AXIS_COLORS, TEXT_MUTED,
};
use crate::{
    directory::{read_directory, Entry},
    transform::{Field, TransformEdit},
};
use bee_scene::{InstanceId, Light, LightId};
use egui::{Id, Key, RichText, ScrollArea, TextEdit, Ui};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Files {
    assets: Option<PathBuf>,
    external: bool,
    pub(super) path: Option<PathBuf>,
    entries: Vec<Entry>,
    error: Option<String>,
}

impl Files {
    pub fn set_project(&mut self, assets: Option<PathBuf>) {
        self.assets = assets;
        self.show_assets();
    }

    fn show_assets(&mut self) {
        self.external = false;
        self.path.clone_from(&self.assets);
        self.reload();
    }

    fn boundary(&self) -> Option<&Path> {
        self.assets.as_deref().filter(|_| !self.external)
    }

    fn parent(&self) -> Option<PathBuf> {
        self.path
            .as_deref()
            .and_then(Path::parent)
            .filter(|parent| {
                self.boundary()
                    .is_none_or(|assets| parent.starts_with(assets))
            })
            .map(Path::to_owned)
    }

    fn reload(&mut self) {
        self.error = None;
        self.entries.clear();
        if let Some(path) = &self.path {
            match read_directory(path, self.boundary()) {
                Ok(entries) => self.entries = entries,
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn navigate(&mut self, path: PathBuf, external: bool) {
        match read_directory(&path, if external { None } else { self.boundary() }) {
            Ok(entries) => {
                self.path = Some(path);
                self.external = external;
                self.entries = entries;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, picker: &mut FolderPicker) {
        ui.horizontal_wrapped(|ui| {
            if button(ui, "Browse Folder...").clicked() {
                if let Some(path) = picker(self.path.as_deref()) {
                    self.navigate(path, true);
                }
            }
            if self.external && button(ui, "Back to Assets").clicked() {
                self.show_assets();
            }
            if let Some(parent) = self.parent() {
                if button(ui, "Up").clicked() {
                    self.navigate(parent, self.external);
                }
            }
            if button(ui, "Refresh").clicked() {
                self.reload();
            }
        });
        if let Some(path) = &self.path {
            let path = path.display().to_string();
            let text = if self.external {
                format!("External: {path}")
            } else {
                path.clone()
            };
            ui.add(egui::Label::new(RichText::new(text).color(TEXT_MUTED)).truncate())
                .on_hover_text(path);
        }
        if let Some(error) = &self.error {
            ui.label(status(Level::Error, error));
        }
        let mut destination = None;
        ScrollArea::both().show(ui, |ui| {
            for entry in &self.entries {
                let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
                if entry.directory {
                    if button(ui, format!("{name}/")).clicked() {
                        destination = Some(entry.path.clone());
                    }
                } else {
                    ui.label(name.as_ref());
                }
            }
        });
        if let Some(path) = destination {
            self.navigate(path, self.external);
        }
    }
}

const LOG_LIMIT: usize = 1000;

#[derive(Default)]
pub(super) struct Console {
    rows: VecDeque<(Level, String)>,
    pub(super) filter: Option<Level>,
    dropped: u64,
}

impl Console {
    pub fn push(&mut self, level: Level, message: String) {
        if self.rows.len() == LOG_LIMIT {
            self.rows.pop_front();
            self.drop_count(1);
        }
        self.rows.push_back((level, message));
    }

    pub fn drop_count(&mut self, count: u64) {
        self.dropped = self.dropped.saturating_add(count);
    }

    fn visible(&self) -> impl Iterator<Item = &(Level, String)> {
        self.rows
            .iter()
            .filter(|(level, _)| self.filter.is_none_or(|filter| filter == *level))
    }

    pub fn show(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for filter in [
                None,
                Some(Level::Info),
                Some(Level::Warning),
                Some(Level::Error),
            ] {
                if selectable(
                    ui,
                    self.filter == filter,
                    filter.map_or("All", Level::label),
                )
                .clicked()
                {
                    self.filter = filter;
                }
            }
            if self.dropped > 0 {
                ui.label(status(
                    Level::Warning,
                    &format!("{} messages dropped", self.dropped),
                ));
            }
        });
        ui.separator();
        ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
            for (level, message) in self.visible() {
                ui.label(status(*level, message));
            }
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    Instance(InstanceId),
    Camera,
    Light(LightId),
}

#[derive(Default)]
pub(super) struct Properties {
    pub edit: Option<(InstanceId, TransformEdit)>,
    fields: [String; 9],
    error: Option<(usize, String)>,
}

impl Properties {
    pub fn transform(&mut self, id: InstanceId, matrix: bee_scene::Transform3) -> TransformEdit {
        if let Some((current, edit)) = self.edit {
            if current == id && edit.matrix == matrix {
                return edit;
            }
        }
        let edit = TransformEdit::from_matrix(matrix);
        self.edit = Some((id, edit));
        edit
    }
}

impl Editor {
    pub(super) fn select(&mut self, selection: Option<Selection>) {
        if self.selection != selection {
            self.cancel_drag();
            self.selection = selection;
            self.properties = Properties::default();
        }
    }

    pub(super) fn scene_tree(&mut self, ui: &mut Ui) {
        let scene = self.session.as_ref().unwrap().content.world.scene();
        let mut selection = self.selection;
        ScrollArea::both().show(ui, |ui| {
            egui::CollapsingHeader::new("Instances")
                .default_open(true)
                .show(ui, |ui| {
                    for (id, _) in scene.instances() {
                        let item = Selection::Instance(id);
                        if selectable(ui, selection == Some(item), format!("{id:?}")).clicked() {
                            selection = Some(item);
                        }
                    }
                });
            egui::CollapsingHeader::new("Lights")
                .default_open(true)
                .show(ui, |ui| {
                    for (id, light) in scene.lights() {
                        let item = Selection::Light(id);
                        let kind = match light {
                            Light::Point { .. } => "Point",
                            Light::Directional { .. } => "Directional",
                            Light::RectArea { .. } => "Area",
                        };
                        if selectable(ui, selection == Some(item), format!("{kind} {id:?}"))
                            .clicked()
                        {
                            selection = Some(item);
                        }
                    }
                });
            if selectable(ui, selection == Some(Selection::Camera), "Camera").clicked() {
                selection = Some(Selection::Camera);
            }
        });
        self.select(selection);
    }

    pub(super) fn properties_ui(&mut self, ui: &mut Ui) {
        ScrollArea::both().show(ui, |ui| {
            let world = &self.session.as_ref().unwrap().content.world;
            match self.selection {
                Some(Selection::Camera) => {
                    let camera = world.camera();
                    ui.strong("Camera");
                    vector(ui, "Eye", camera.eye.to_array());
                    vector(ui, "Target", camera.target.to_array());
                    vector(ui, "Up", camera.up.to_array());
                    ui.label(format!("FOV {:.1} deg", camera.fov_y.to_degrees()));
                    ui.label(format!("Near {}   Far {}", camera.near, camera.far));
                }
                Some(Selection::Light(id)) => {
                    ui.strong(format!("{id:?}"));
                    match world.scene().light(id) {
                        Some(Light::Point {
                            position,
                            intensity,
                        }) => {
                            vector(ui, "Position", *position);
                            vector(ui, "Intensity", *intensity);
                        }
                        Some(Light::Directional {
                            direction,
                            radiance,
                        }) => {
                            vector(ui, "Direction", *direction);
                            vector(ui, "Radiance", *radiance);
                        }
                        Some(Light::RectArea {
                            origin,
                            edge_u,
                            edge_v,
                            radiance,
                        }) => {
                            vector(ui, "Origin", *origin);
                            vector(ui, "Edge U", *edge_u);
                            vector(ui, "Edge V", *edge_v);
                            vector(ui, "Radiance", *radiance);
                        }
                        None => {}
                    }
                }
                Some(Selection::Instance(id)) => {
                    let Some(instance) = world.scene().instance(id) else {
                        return;
                    };
                    let matrix = instance.transform;
                    let material = *world.scene().material(instance.material).unwrap();
                    ui.strong(format!("{id:?}"));
                    self.transform_fields(ui, id, matrix);
                    ui.separator();
                    ui.strong("Material");
                    ui.label(format!("Color {:.2?}", material.base_color));
                    vector(ui, "Emissive", material.emissive);
                    ui.label(format!("Metallic {:.3}", material.metallic));
                    ui.label(format!("Roughness {:.3}", material.roughness));
                    ui.label(if material.double_sided {
                        "Double-sided"
                    } else {
                        "Single-sided"
                    });
                    if let Some(texture) = material.base_color_texture {
                        ui.label(format!("Color texture {texture:?}"));
                    }
                }
                None => {
                    ui.label(RichText::new("No selection").color(TEXT_MUTED));
                }
            }
        });
    }

    fn transform_fields(&mut self, ui: &mut Ui, id: InstanceId, matrix: bee_scene::Transform3) {
        let mut edit = self
            .viewport
            .drag
            .as_ref()
            .filter(|drag| drag.id() == id)
            .map_or_else(|| self.properties.transform(id, matrix), |drag| drag.edit());
        let preview = self.viewport.drag.is_some();
        for (group, (field, name)) in [
            (Field::Position, "Position"),
            (Field::Rotation, "Rotation (deg)"),
            (Field::Scale, "Scale"),
        ]
        .into_iter()
        .enumerate()
        {
            ui.label(name);
            if let Some(values) = edit.values(field) {
                for (axis, (label, value)) in ["X", "Y", "Z"].into_iter().zip(values).enumerate() {
                    let index = group * 3 + axis;
                    let field_id = Id::unique(("transform", id, index));
                    let had_focus = ui.memory(|memory| memory.has_focus(field_id));
                    let (commit, cancel) = ui.input(|input| {
                        (
                            had_focus && input.key_pressed(Key::Enter),
                            had_focus && input.key_pressed(Key::Escape),
                        )
                    });
                    if !had_focus || cancel || preview {
                        self.properties.fields[index] = value.to_string();
                        if self
                            .properties
                            .error
                            .as_ref()
                            .is_some_and(|(i, _)| *i == index)
                        {
                            self.properties.error = None;
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(label).strong().color(AXIS_COLORS[axis]));
                        let response = ui.add_enabled(
                            !preview,
                            TextEdit::singleline(&mut self.properties.fields[index])
                                .id(field_id)
                                .desired_width(83.0)
                                .return_key(None),
                        );
                        let response = focused(ui, response);
                        if cancel {
                            response.surrender_focus();
                        } else if commit && !preview {
                            let result = self.properties.fields[index]
                                .trim()
                                .parse::<f32>()
                                .map_err(|_| "Enter a finite number.".to_owned())
                                .and_then(|value| {
                                    edit.with_field(field, axis, value).map_err(str::to_owned)
                                })
                                .and_then(|candidate| {
                                    self.transform(id, candidate.matrix)?;
                                    edit = candidate;
                                    self.properties.edit = Some((id, candidate));
                                    Ok(())
                                });
                            match result {
                                Ok(()) => {
                                    self.properties.error = None;
                                    response.surrender_focus();
                                }
                                Err(error) => self.properties.error = Some((index, error)),
                            }
                        }
                    });
                    if let Some((i, error)) = &self.properties.error {
                        if *i == index {
                            ui.label(status(Level::Error, error));
                        }
                    }
                }
            } else if group == 1 {
                ui.label("Rotation and scale are read-only for a sheared transform.");
            }
        }
    }
}

fn vector(ui: &mut Ui, label: &str, [x, y, z]: [f32; 3]) {
    ui.label(format!("{label}: {x:.3}, {y:.3}, {z:.3}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_bounds_and_filters_messages() {
        let mut console = Console::default();
        for row in 0..1002 {
            console.push(
                if row % 2 == 0 {
                    Level::Info
                } else {
                    Level::Error
                },
                row.to_string(),
            );
        }
        assert_eq!(console.dropped, 2);
        assert_eq!(console.visible().count(), LOG_LIMIT);
        console.filter = Some(Level::Error);
        assert_eq!(console.visible().count(), 500);
        assert_eq!(console.visible().next().unwrap().1, "3");
    }

    #[test]
    fn files_keep_assets_boundary_until_an_explicit_external_choice() {
        let root = tempfile::tempdir().unwrap();
        let assets = root.path().join("Assets");
        std::fs::create_dir_all(assets.join("Child")).unwrap();
        let assets = assets.canonicalize().unwrap();
        let root = root.path().canonicalize().unwrap();
        let mut files = Files::default();
        files.set_project(Some(assets.clone()));
        assert!(files.parent().is_none());
        files.navigate(assets.join("Child"), false);
        assert_eq!(files.parent().as_ref(), Some(&assets));
        files.navigate(assets.join(".."), false);
        assert!(files.error.is_some());
        assert_eq!(files.path.as_ref(), Some(&assets.join("Child")));
        files.navigate(root.clone(), true);
        assert_eq!(files.path, Some(root));
        assert!(files.error.is_none());
        files.show_assets();
        assert_eq!(files.path, Some(assets));
        assert!(files.parent().is_none());
    }
}
