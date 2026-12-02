use super::*;
use bee_scene::Transform3;
use egui::{
    epaint::Shape, vec2, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect,
};

struct Headless {
    ctx: Context,
    area: Rect,
    output: egui::FullOutput,
}

impl Headless {
    fn new(width: f32, height: f32) -> Self {
        let ctx = Context::default();
        Editor::theme(&ctx);
        Self {
            ctx,
            area: Rect::from_min_size(Pos2::ZERO, vec2(width, height)),
            output: Default::default(),
        }
    }

    fn frame(&mut self, editor: &mut Editor, events: Vec<Event>) {
        self.output = self.ctx.run_ui(
            RawInput {
                screen_rect: Some(self.area),
                events,
                ..Default::default()
            },
            |ui| {
                editor.update(ui);
            },
        );
        self.output.textures_delta.clear();
    }

    fn text(&self, label: &str) -> Pos2 {
        fn find(shape: &Shape, label: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.rect.center().to_vec2())
                }
                Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, label)),
                _ => None,
            }
        }
        self.output
            .shapes
            .iter()
            .find_map(|shape| find(&shape.shape, label))
            .unwrap_or_else(|| panic!("Missing label {label}"))
    }

    fn click(&mut self, editor: &mut Editor, label: &str) {
        let pos = self.text(label);
        self.frame(editor, vec![Event::PointerMoved(pos), pointer(pos, true)]);
        self.frame(editor, vec![pointer(pos, false)]);
        self.frame(editor, Vec::new());
    }

    fn key(&mut self, editor: &mut Editor, key: Key, modifiers: Modifiers) {
        self.frame(
            editor,
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
        );
        self.frame(
            editor,
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers,
            }],
        );
    }
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn project(root: &Path) -> Editor {
    let mut editor = Editor::new(Some(root.join("recent.json")), |_| None);
    editor
        .create_project("Example".into(), root.to_owned(), false, Template::Example)
        .unwrap();
    editor
}

#[test]
fn dock_image_fills_default_window_and_drawer_reuses_moved_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = project(dir.path());
    let mut ui = Headless::new(1200.0, 800.0);
    ui.frame(&mut editor, Vec::new());
    let full = editor.viewport.region.unwrap().visible().area();
    assert!(full >= ui.area.area() * 0.50, "default view area {full}");
    ui.click(&mut editor, "Files");
    assert_eq!(editor.layout.drawer(), Some(Panel::Files));
    assert!(editor.viewport.region.unwrap().visible().area() < full);
    let files = editor.layout.dock.find_tab(&Panel::Files).unwrap();
    let scene = editor.layout.dock.find_tab(&Panel::Scene).unwrap();
    editor
        .layout
        .dock
        .move_tab(files, (scene.node_path(), egui_dock::TabInsert::Append));
    assert_eq!(editor.layout.drawer(), None);
    editor.layout.show(Panel::Files, true);
    assert_eq!(
        editor
            .layout
            .dock
            .iter_all_tabs()
            .filter(|(_, tab)| **tab == Panel::Files)
            .count(),
        1
    );
    let path = editor.files.path.clone();
    editor.console.filter = Some(Level::Warning);
    ui.frame(&mut editor, Vec::new());
    ui.click(&mut editor, "View");
    ui.click(&mut editor, "Reset Layout");
    assert_eq!(editor.layout.dock.iter_all_tabs().count(), 3);
    assert_eq!(editor.files.path, path);
    assert_eq!(editor.console.filter, Some(Level::Warning));
    assert_eq!(editor.viewport.region.unwrap().visible().area(), full);
    let mut small = Headless::new(960.0, 640.0);
    small.frame(&mut editor, Vec::new());
    for label in [
        "File",
        "View",
        "Example / Scene",
        "Raster",
        "Path tracing",
        "World",
        "Files",
        "Console",
        "Render Flow",
    ] {
        assert!(small.area.contains(small.text(label)), "clipped {label}");
    }
}

#[test]
fn keyboard_can_open_file_menu_and_exit_after_dirty_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = project(dir.path());
    let mut ui = Headless::new(960.0, 640.0);
    ui.frame(&mut editor, Vec::new());
    ui.key(&mut editor, Key::Tab, Modifiers::NONE);
    let focus = ui.ctx.memory(|memory| memory.focused()).unwrap();
    ui.key(&mut editor, Key::Enter, Modifiers::NONE);
    ui.text("Save Scene");
    ui.key(&mut editor, Key::Escape, Modifiers::NONE);
    assert_eq!(ui.ctx.memory(|memory| memory.focused()), Some(focus));
    let session = editor.session.as_mut().unwrap();
    session.content.start_camera.eye.x += 1.0;
    ui.click(&mut editor, "File");
    ui.click(&mut editor, "Exit");
    assert!(matches!(editor.dialog, Some(Dialog::Unsaved(_))));
    ui.click(&mut editor, "Cancel");
    assert!(!editor.exiting());
    assert!(editor.dirty());
    editor.request_exit();
    ui.frame(&mut editor, Vec::new());
    ui.click(&mut editor, "Save");
    assert!(editor.exiting());
    assert!(!editor.dirty());
}

#[test]
fn project_scene_lifecycle_and_backup_recovery_preserve_user_data() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = project(dir.path());
    let original = editor.session.as_ref().unwrap().content.saved.id();
    let id = editor
        .session
        .as_ref()
        .unwrap()
        .content
        .world
        .scene()
        .instances()
        .next()
        .unwrap()
        .0;
    editor
        .transform(id, Transform3::translation(0.2, 0.3, 0.4))
        .unwrap();
    editor
        .name_scene(NameAction::New, "Second".into(), Template::Blank)
        .unwrap();
    let mut ui = Headless::new(1200.0, 800.0);
    ui.frame(&mut editor, Vec::new());
    ui.frame(&mut editor, Vec::new());
    ui.click(&mut editor, "Cancel");
    assert_eq!(
        editor.session.as_ref().unwrap().content.saved.id(),
        original
    );
    assert!(editor.dirty());
    editor.save().unwrap();
    editor
        .name_scene(NameAction::New, "Second".into(), Template::Blank)
        .unwrap();
    let second = editor.session.as_ref().unwrap().content.saved.id();
    editor
        .name_scene(NameAction::Copy, "Copy".into(), Template::Blank)
        .unwrap();
    editor
        .name_scene(NameAction::Rename, "Renamed".into(), Template::Blank)
        .unwrap();
    editor
        .session
        .as_mut()
        .unwrap()
        .project
        .set_startup_scene(second)
        .unwrap();
    editor.delete_scene(original).unwrap();
    let session = editor.session.as_ref().unwrap();
    assert_eq!(session.project.manifest().startup_scene, original);
    assert_eq!(session.content.saved.id(), original);
    assert!(!session
        .project
        .manifest()
        .scenes
        .iter()
        .any(|entry| entry.id == second));
    assert_eq!(
        session
            .content
            .world
            .scene()
            .instance(id)
            .unwrap()
            .transform
            .m43,
        0.4
    );
    let root = session.project.root().to_owned();
    let path = session.project.scene_path(original).unwrap();
    editor.close_project().unwrap();
    std::fs::write(&path, b"damaged scene").unwrap();
    editor.open_project(root, None).unwrap();
    assert!(editor.session.is_none());
    ui.frame(&mut editor, Vec::new());
    ui.click(&mut editor, "Restore Backup...");
    ui.click(&mut editor, "Restore");
    assert_eq!(
        editor.session.as_ref().unwrap().content.saved.id(),
        original
    );
    assert!(!editor.dirty());
}

#[test]
fn property_input_cancels_and_commits_without_changing_gizmo_tool() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = project(dir.path());
    let scene = editor.session.as_ref().unwrap().content.world.scene();
    let (id, instance) = scene.instances().next().unwrap();
    let original_x = instance.transform.m41;
    editor.select(Some(Selection::Instance(id)));
    let mut ui = Headless::new(1200.0, 800.0);
    let field = egui::Id::unique(("transform", id, 0usize));
    ui.frame(&mut editor, Vec::new());
    ui.ctx.memory_mut(|memory| memory.request_focus(field));
    ui.key(&mut editor, Key::E, Modifiers::NONE);
    assert_eq!(editor.viewport.tool, crate::gizmo::Tool::Move);
    ui.key(&mut editor, Key::Escape, Modifiers::NONE);
    assert!(!editor.dirty());
    ui.ctx.memory_mut(|memory| memory.request_focus(field));
    ui.key(&mut editor, Key::A, Modifiers::COMMAND);
    ui.frame(&mut editor, vec![Event::Text("3.5".into())]);
    ui.key(&mut editor, Key::Enter, Modifiers::NONE);
    let x = editor
        .session
        .as_ref()
        .unwrap()
        .content
        .world
        .scene()
        .instance(id)
        .unwrap()
        .transform
        .m41;
    assert_eq!(x, 3.5);
    assert_ne!(x, original_x);
    assert!(editor.dirty());
}

#[test]
fn studio_dark_theme_resists_host_light_mode_and_preserves_contrast() {
    let dir = tempfile::tempdir().unwrap();
    let mut editor = project(dir.path());
    editor.layout.show(Panel::Flow, false);
    let ctx = Context::default();
    Editor::theme(&ctx);
    let mut output = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 640.0))),
            system_theme: Some(egui::Theme::Light),
            ..Default::default()
        },
        |ui| {
            editor.update(ui);
        },
    );
    output.textures_delta.clear();
    assert_eq!(ctx.theme(), egui::Theme::Dark);
    let visuals = ctx.global_style().visuals.clone();
    assert!(visuals.dark_mode);
    assert!(BG_GUTTER.r() < BG_RECESSED.r());
    assert!(BG_RECESSED.r() < BG_CHROME.r());
    assert!(BG_CHROME.r() < BG_PANEL.r());
    assert!(BG_PANEL.r() < BG_ELEVATED.r());
    assert!(BG_ELEVATED.r() < BG_WIDGET.r());
    assert!(visuals.text_color().r() >= 210);
    assert!(visuals.widgets.inactive.bg_stroke.width >= 1.0);
}
