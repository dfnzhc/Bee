mod dialogs;
mod flow;
mod native;
mod panels;
mod render;
mod session;
mod viewport;

#[cfg(test)]
mod tests;

use crate::picking::CanvasRegion;
use egui::{Color32, Response, Stroke, StrokeKind, Ui, WidgetText};
use egui_dock::{DockArea, DockState, NodeIndex, NodePath, TabViewer};
use panels::{Console, Files, Properties, Selection};
use session::{Dialog, NameAction, Recents, Session, Template};
use std::path::{Path, PathBuf};
use uuid::Uuid;
use viewport::Viewport;

pub use native::run as run_native;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Warning => "Warning",
            Self::Error => "Error",
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::Info => Color32::from_rgb(181, 203, 222),
            Self::Warning => Color32::from_rgb(245, 193, 107),
            Self::Error => Color32::from_rgb(249, 128, 131),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Panel {
    Scene,
    Viewport,
    Properties,
    Files,
    Console,
    Flow,
}

impl Panel {
    const DRAWER: [Self; 3] = [Self::Files, Self::Console, Self::Flow];
    const MAIN: [Self; 3] = [Self::Scene, Self::Viewport, Self::Properties];

    fn label(self) -> &'static str {
        match self {
            Self::Scene => "Scene",
            Self::Viewport => "Viewport",
            Self::Properties => "Properties",
            Self::Files => "Files",
            Self::Console => "Console",
            Self::Flow => "Render Flow",
        }
    }
}

struct Layout {
    dock: DockState<Panel>,
    drawer: Option<Panel>,
    last_drawer: Panel,
}

impl Default for Layout {
    fn default() -> Self {
        let mut dock = DockState::new(vec![Panel::Viewport]);
        let tree = dock.main_surface_mut();
        let [viewport, _] = tree.split_right(NodeIndex::root(), 0.80, vec![Panel::Properties]);
        tree.split_left(viewport, 0.225, vec![Panel::Scene]);
        Self {
            dock,
            drawer: None,
            last_drawer: Panel::Files,
        }
    }
}

impl Layout {
    fn drawer(&self) -> Option<Panel> {
        self.drawer.filter(|panel| {
            self.dock.find_tab(panel).is_some_and(|path| {
                path.node_path() == NodePath::MAIN_ROOT.right_node()
                    && self
                        .dock
                        .leaf(path.node_path())
                        .is_ok_and(|leaf| leaf.tabs == [*panel])
            })
        })
    }

    fn collapse(&mut self) {
        if let Some(path) = self.drawer().and_then(|panel| self.dock.find_tab(&panel)) {
            self.dock.remove_tab(path);
        }
        self.drawer = None;
    }

    fn show(&mut self, panel: Panel, toggle: bool) {
        if self.drawer() == Some(panel) && toggle {
            self.collapse();
            return;
        }
        if let Some(path) = self.dock.find_tab(&panel) {
            if let Ok(leaf) = self.dock.leaf_mut(path.node_path()) {
                leaf.collapsed = false;
            }
            let _ = self.dock.set_active_tab(path);
            self.dock.set_focused_node_and_surface(path.node_path());
        } else if Panel::DRAWER.contains(&panel) {
            self.collapse();
            if self.dock.main_surface().is_empty() {
                self.dock.push_to_first_leaf(panel);
            } else {
                self.dock
                    .main_surface_mut()
                    .split_below(NodeIndex::root(), 0.64, vec![panel]);
                self.drawer = Some(panel);
            }
            self.last_drawer = panel;
        } else {
            self.dock.push_to_first_leaf(panel);
            self.show(panel, false);
        }
    }
}

type FolderPicker = Box<dyn FnMut(Option<&Path>) -> Option<PathBuf>>;

pub struct Editor {
    layout: Layout,
    session: Option<Session>,
    recents: Recents,
    dialog: Option<Dialog>,
    picker: FolderPicker,
    files: Files,
    console: Console,
    selection: Option<Selection>,
    properties: Properties,
    viewport: Viewport,
    flow_canvas: Option<flow::Canvas>,
    flow_error: Option<String>,
    notice: Option<(Level, String)>,
    exit: bool,
}

impl Editor {
    pub fn new(
        settings: Option<PathBuf>,
        picker: impl FnMut(Option<&Path>) -> Option<PathBuf> + 'static,
    ) -> Self {
        let (recents, error) = Recents::load(settings);
        let mut editor = Self {
            layout: Layout::default(),
            session: None,
            recents,
            dialog: None,
            picker: Box::new(picker),
            files: Files::default(),
            console: Console::default(),
            selection: None,
            properties: Properties::default(),
            viewport: Viewport::default(),
            flow_canvas: None,
            flow_error: None,
            notice: error.map(|error| (Level::Warning, error)),
            exit: false,
        };
        if let Some((level, message)) = &editor.notice {
            editor.console.push(*level, message.clone());
        }
        editor
    }

    pub fn theme(ctx: &egui::Context) {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_gray(31);
        visuals.window_fill = Color32::from_gray(35);
        visuals.extreme_bg_color = Color32::from_gray(22);
        visuals.faint_bg_color = Color32::from_gray(42);
        visuals.selection.bg_fill = Color32::from_rgb(40, 79, 120);
        visuals.selection.stroke.color = Color32::from_rgb(191, 224, 255);
        visuals.warn_fg_color = Level::Warning.color();
        visuals.error_fg_color = Level::Error.color();
        ctx.set_visuals(visuals);
    }

    pub fn update(&mut self, ui: &mut Ui) -> Option<CanvasRegion> {
        let scene_id = self
            .session
            .as_ref()
            .map(|session| session.content.world.scene().revisions().scene_id);
        self.viewport.region = None;
        if self.session.is_some()
            && self.dialog.is_none()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S))
        {
            let result = self.save();
            self.report(result);
        }
        egui::Panel::top("bee-top").show(ui, |ui| self.top(ui));
        if self.session.is_some() {
            egui::Panel::bottom("bee-drawer").show(ui, |ui| {
                ui.horizontal(|ui| {
                    let drawer = self.layout.drawer();
                    let label = if drawer.is_some() { "▾" } else { "▴" };
                    if button(ui, label).on_hover_text("Toggle drawer").clicked() {
                        self.layout
                            .show(drawer.unwrap_or(self.layout.last_drawer), true);
                    }
                    for panel in Panel::DRAWER {
                        if selectable(
                            ui,
                            self.layout.dock.find_tab(&panel).is_some(),
                            panel.label(),
                        )
                        .clicked()
                        {
                            self.layout.show(panel, true);
                        }
                    }
                    if let Some((level, message)) = &self.notice {
                        ui.separator();
                        ui.add(egui::Label::new(status(*level, message)).truncate())
                            .on_hover_text(message);
                    }
                });
            });
            let mut dock = std::mem::replace(&mut self.layout.dock, DockState::new(Vec::new()));
            let style = egui_dock::Style::from_egui(ui.style());
            DockArea::new(&mut dock)
                .id(egui::Id::unique("bee-dock"))
                .style(style)
                .show_inside(ui, &mut Viewer(self));
            self.layout.dock = dock;
            if self.viewport.region.is_none() {
                self.cancel_drag();
                self.viewport.presented = None;
            }
        } else {
            self.landing(ui);
        }
        self.dialog_ui(ui.ctx());
        if scene_id
            != self
                .session
                .as_ref()
                .map(|session| session.content.world.scene().revisions().scene_id)
        {
            ui.ctx().request_repaint();
        }
        self.viewport.region.filter(|_| self.session.is_some())
    }

    fn top(&mut self, ui: &mut Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.strong("Bee");
            ui.separator();
            let project_open = self.session.is_some();
            menu(ui, egui::Button::new("File"), |ui| {
                if command(ui, "New Project...") {
                    self.new_project_dialog(None);
                }
                if command(ui, "Open Project...") {
                    self.pick_project(None);
                }
                if project_open && command(ui, "Save Scene") {
                    let result = self.save();
                    self.report(result);
                }
                if project_open && command(ui, "Close Project") {
                    let result = self.close_project();
                    self.report(result);
                }
                ui.separator();
                if command(ui, "Exit") {
                    self.request_exit();
                }
            });
            if self.session.is_some() {
                menu(ui, egui::Button::new("View"), |ui| {
                    for panel in Panel::MAIN.into_iter().chain(Panel::DRAWER) {
                        if command(ui, panel.label()) {
                            self.layout.show(panel, false);
                        }
                    }
                    ui.separator();
                    if command(ui, "Reset Layout") {
                        self.layout = Layout::default();
                    }
                });
                self.scenes(ui);
            }
        });
    }

    fn landing(&mut self, ui: &mut Ui) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.set_max_width(720.0);
            ui.add_space(24.0);
            ui.heading("Projects");
            ui.horizontal(|ui| {
                if button(ui, "New Project...").clicked() {
                    self.new_project_dialog(None);
                }
                if button(ui, "Open Project...").clicked() {
                    self.pick_project(None);
                }
            });
            if let Some((level, message)) = &self.notice {
                ui.label(status(*level, message));
            }
            ui.separator();
            ui.strong("Recent Projects");
            egui::ScrollArea::vertical().show(ui, |ui| {
                for recent in self.recents.items.clone() {
                    ui.push_id(recent.id, |ui| {
                        ui.horizontal(|ui| {
                            if button(ui, &recent.name).clicked() {
                                let result =
                                    self.open_project(recent.directory.clone(), Some(recent.id));
                                self.report(result);
                            }
                            if button(ui, "Locate...").clicked() {
                                self.pick_project(Some(recent.id));
                            }
                            if button(ui, "Remove").clicked() {
                                let result = self.recents.remove(recent.id);
                                self.report(result);
                            }
                        });
                        ui.label(recent.directory.display().to_string());
                        ui.separator();
                    });
                }
            });
        });
    }

    fn pick_project(&mut self, expected: Option<Uuid>) {
        if let Some(directory) = (self.picker)(None) {
            let result = self.open_project(directory.clone(), expected);
            if expected.is_none()
                && std::fs::metadata(directory.join("project.beeproj"))
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                self.new_project_dialog(Some(directory));
            }
            self.report(result);
        }
    }

    fn new_project_dialog(&mut self, directory: Option<PathBuf>) {
        self.dialog = Some(Dialog::NewProject {
            name: String::new(),
            directory,
            use_empty: false,
            template: Template::Blank,
        });
    }

    fn scenes(&mut self, ui: &mut Ui) {
        let session = self.session.as_ref().unwrap();
        let manifest = session.project.manifest();
        let current = session.content.saved.id();
        let startup = manifest.startup_scene;
        let entries = manifest.scenes.clone();
        let current_name = &entries
            .iter()
            .find(|scene| scene.id == current)
            .unwrap()
            .name;
        let label = format!(
            "{} / {}{}",
            manifest.name,
            current_name,
            if self.dirty() { " *" } else { "" }
        );
        ui.separator();
        let trigger = egui::Button::new(egui::RichText::new(&label).strong()).truncate();
        menu(ui, trigger, |ui| {
            for scene in &entries {
                let label = if scene.id == startup {
                    format!("{} (startup)", scene.name)
                } else {
                    scene.name.clone()
                };
                if selectable(ui, scene.id == current, label).clicked() {
                    ui.close();
                    let result = self.open_scene(None, scene.id);
                    self.report(result);
                }
            }
            ui.separator();
            for (label, action, name) in [
                ("New Scene...", NameAction::New, String::new()),
                (
                    "Copy Scene...",
                    NameAction::Copy,
                    format!("{current_name} Copy"),
                ),
                ("Rename Scene...", NameAction::Rename, current_name.clone()),
            ] {
                if command(ui, label) {
                    self.dialog = Some(Dialog::Name {
                        name,
                        action,
                        template: Template::Blank,
                    });
                }
            }
            let delete = ui.add_enabled(entries.len() > 1, egui::Button::new("Delete Scene..."));
            if focused(ui, delete).clicked() {
                ui.close();
                self.dialog = Some(Dialog::Delete { replacement: None });
            }
            if command(ui, "Set as Startup Scene") {
                let result = self
                    .session
                    .as_mut()
                    .unwrap()
                    .project
                    .set_startup_scene(current)
                    .map_err(|error| error.to_string());
                self.report(result);
            }
            if command(ui, "Set Start View") {
                let content = &mut self.session.as_mut().unwrap().content;
                content.start_camera = content.world.camera();
            }
            if command(ui, "Restore Backup...") {
                self.dialog = Some(Dialog::ConfirmRestore {
                    project: None,
                    id: current,
                });
            }
        })
        .on_hover_text(label);
    }

    fn reset_scene_ui(&mut self) {
        self.viewport.reset_scene();
        self.selection = None;
        self.properties = Properties::default();
        self.flow_canvas = None;
        self.flow_error = self.session.as_ref().and_then(|session| {
            session
                .content
                .flow
                .draft()
                .validate_builtin()
                .err()
                .map(|error| error.to_string())
        });
    }

    pub fn exiting(&self) -> bool {
        self.exit
    }

    pub fn log(&mut self, level: Level, message: impl Into<String>) {
        self.console.push(level, message.into());
    }

    fn report(&mut self, result: Result<(), String>) {
        if let Err(error) = result {
            self.log(Level::Error, error.clone());
            self.notice = Some((Level::Error, error));
        }
    }
}

struct Viewer<'a>(&'a mut Editor);

impl TabViewer for Viewer<'_> {
    type Tab = Panel;

    fn id(&mut self, tab: &mut Panel) -> egui::Id {
        egui::Id::unique(("workbench-panel", *tab))
    }

    fn title(&mut self, tab: &mut Panel) -> WidgetText {
        tab.label().into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Panel) {
        match tab {
            Panel::Scene => self.0.scene_tree(ui),
            Panel::Viewport => self.0.viewport_ui(ui),
            Panel::Properties => self.0.properties_ui(ui),
            Panel::Files => self.0.files.show(ui, &mut self.0.picker),
            Panel::Console => self.0.console.show(ui),
            Panel::Flow => self.0.flow_ui(ui),
        }
    }

    fn scroll_bars(&self, _: &Panel) -> [bool; 2] {
        [false; 2]
    }
}

fn status(level: Level, message: &str) -> egui::RichText {
    egui::RichText::new(format!("{}: {message}", level.label())).color(level.color())
}

fn focused(ui: &Ui, response: Response) -> Response {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            4.0,
            Stroke::new(1.5, Color32::from_rgb(153, 210, 255)),
            StrokeKind::Inside,
        );
    }
    response
}

fn selectable(ui: &mut Ui, selected: bool, text: impl Into<WidgetText>) -> Response {
    let response = ui.selectable_label(selected, text.into());
    focused(ui, response)
}

fn button(ui: &mut Ui, text: impl Into<WidgetText>) -> Response {
    let response = ui.button(text.into());
    focused(ui, response)
}

fn command(ui: &mut Ui, text: &str) -> bool {
    let clicked = button(ui, text).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn menu(ui: &mut Ui, trigger: egui::Button<'_>, content: impl FnOnce(&mut Ui)) -> Response {
    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
    let (response, popup) =
        egui::containers::menu::MenuButton::from_button(trigger).ui(ui, content);
    let state = response.id.with(egui::IdSalt::new("menu-open"));
    let was_open = ui.data_mut(|data| {
        let was_open = data.get_temp::<bool>(state).unwrap_or(false);
        data.insert_temp(state, popup.is_some());
        was_open
    });
    if escape && was_open {
        response.request_focus();
    }
    focused(ui, response)
}
