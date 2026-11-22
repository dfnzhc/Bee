use super::*;
use crate::workbench::ProjectEditor;
use bee::project::{Project, ProjectLocation};
use bee_renderer::{map_linear_color, render_raster_snapshot, PathRenderer};
use bee_scene::{Point3, Transform3};
use bee_vulkan::ValidationStatus;
use gpui::{point, size, Entity, Modifiers, ScrollDelta, ScrollWheelEvent, TestAppContext};

fn preview_x_move(
    editor: &mut ProjectEditor,
    bee: &Entity<Bee>,
    pixels: f32,
) -> (Point<Pixels>, Transform3) {
    let grip = bee.read_with(editor.cx, |bee, _| {
        let painted = bee.viewport.painted.borrow();
        painted
            .as_ref()
            .unwrap()
            .gizmo
            .as_ref()
            .unwrap()
            .grip(HandleId::Axis(0))
    });
    let target = grip + point(px(pixels), px(0.0));
    editor
        .cx
        .simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
    editor
        .cx
        .simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    editor.draw();
    let matrix = bee.read_with(editor.cx, |bee, _| {
        bee.viewport
            .pending_preview()
            .expect("应有移动预览")
            .transform
    });
    (target, matrix)
}

#[test]
fn save_uses_committed_transforms_and_preserves_edits_on_conflict() {
    let directory = tempfile::tempdir().unwrap();
    let example = SceneDocument::builtin();
    let project = Project::create(
        ProjectLocation::ExistingEmptyDirectory(directory.path()),
        "Save acceptance",
        "Example",
        &example,
    )
    .unwrap();
    let id = project.manifest().startup_scene;
    let saved_matrix = || project.read_scene(id).unwrap().content.scene.instances[1].transform;

    let mut app = TestAppContext::single();
    let mut editor = ProjectEditor::with_bee(&mut app, None, Bee::failure("test device".into()));
    let bee = editor.bee();
    editor.open(directory.path());
    editor.cx.update(|window, _| window.activate_window());
    editor.draw();
    editor.click("scene-instance-1");
    editor.type_property("property-scale-x", "1.0");
    editor.keys("enter");
    assert!(!editor.dirty());

    // 用一张已绘出的测试帧触发真实的鼠标手势，保存命令走工作台快捷键。
    bee.update(editor.cx, |bee, cx| {
        super::tests::install_test_frame(bee);
        cx.notify();
    });
    editor.draw();
    let (target, preview) = preview_x_move(&mut editor, &bee, 35.0);
    assert_ne!(preview, example.scene.instances[1].transform);
    assert!(!editor.dirty());
    editor.keys("ctrl-s");
    assert_eq!(editor.notice(), "Scene saved");
    assert_eq!(saved_matrix(), example.scene.instances[1].transform);
    assert!(bee.read_with(editor.cx, |bee, _| bee.viewport.is_editing()));

    editor
        .cx
        .simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    editor.draw();
    assert!(editor.dirty());
    assert!(editor.cx.debug_bounds("scene-dirty").is_some());
    editor.type_property("property-position-z", "2");
    editor.keys("ctrl-s");
    assert_eq!(editor.property_text(2).as_str(), "2");
    assert_eq!(saved_matrix(), preview);
    assert!(!editor.dirty());

    editor.keys("enter");
    assert!(editor.dirty());
    let mut external = project.read_scene(id).unwrap();
    external.content.scene.environment = [0.1; 3];
    project.save_scene(&mut external).unwrap();

    editor.keys("ctrl-s");
    assert!(editor.notice().contains("contents changed on disk"));
    assert!(editor.dirty());
    let mut edited = preview;
    edited.m43 = 2.0;
    bee.read_with(editor.cx, |bee, _| {
        assert_eq!(bee.state.scene().instances[1].transform, edited);
    });
    assert_eq!(project.read_scene(id).unwrap().content, external.content);
}

#[test]
#[ignore = "requires a ray tracing device and Vulkan validation layer"]
fn edit_and_reopen_the_builtin_example_in_both_render_modes() {
    let directory = tempfile::tempdir().unwrap();
    let mut example = SceneDocument::builtin();
    let center = |index: usize| {
        let matrix = example.scene.instances[index].transform;
        Point3::new(matrix.m41, matrix.m42, matrix.m43)
    };
    let (front, back) = (center(1), center(2));
    let separation = front - back;
    // 沿两立方体中心的连线观察，让共享网格的两个实例遮挡在同一像素。
    example.start_camera.target = back + separation * 0.5;
    example.start_camera.yaw = separation.x.atan2(separation.z);
    example.start_camera.pitch = 0.0;
    let project = Project::create(
        ProjectLocation::ExistingEmptyDirectory(directory.path()),
        "Object editing acceptance",
        "Example",
        &example,
    )
    .unwrap();
    let id = project.manifest().startup_scene;

    let mut app = TestAppContext::single();
    let mut editor = ProjectEditor::with_bee(&mut app, None, Bee::new());
    let bee = editor.bee();
    let backend = bee.read_with(editor.cx, |bee, _| {
        bee.viewport
            .backend
            .as_ref()
            .expect("Vulkan device")
            .clone()
    });
    println!("{}: built-in example edit and reopen", backend.report.name);
    assert_eq!(backend.report.validation, ValidationStatus::Enabled);
    assert!(
        backend.report.ray_tracing_missing.is_empty(),
        "{:?}",
        backend.report.ray_tracing_missing
    );
    editor.cx.simulate_resize(size(px(1000.0), px(640.0)));
    editor.open(directory.path());
    editor.cx.update(|window, _| window.activate_window());
    editor.draw();

    let image = |editor: &mut ProjectEditor, mode| {
        editor.draw();
        bee.read_with(editor.cx, |bee, _| {
            let viewport = &bee.viewport;
            assert!(viewport.error.is_none(), "{:?}", viewport.error);
            assert_eq!(viewport.mode, mode);
            assert_eq!(viewport.samples, u32::from(mode == RenderMode::Path));
            let painted = viewport.painted.borrow();
            let frame = painted.as_ref().expect("应有已绘出的画面");
            assert!(!frame.scene.preview);
            assert_eq!(frame.scene.snapshot.versions, bee.state.versions());
            (
                frame.image.clone(),
                frame.region,
                frame.scene.snapshot.clone(),
            )
        })
    };
    let (before, region, _) = image(&mut editor, RenderMode::Raster);
    editor
        .cx
        .simulate_click(region.bounds.center(), Modifiers::none());
    editor.draw();
    assert_eq!(
        bee.read_with(editor.cx, |bee, _| bee.selected()),
        Some(Item::Instance(1))
    );
    assert!(!editor.dirty());

    let (target, moved) = preview_x_move(&mut editor, &bee, 45.0);
    assert_ne!(moved.m41, front.x);
    editor
        .cx
        .simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    editor.draw();
    assert_eq!(
        bee.read_with(editor.cx, |bee, _| bee.state.scene().instances[1].transform),
        moved
    );
    for (field, index, value) in [
        ("property-rotation-z", 5, "35"),
        ("property-scale-x", 6, "1.5"),
    ] {
        editor.type_property(field, value);
        assert_eq!(editor.property_text(index).as_str(), value, "{field}");
        editor.keys("enter");
    }
    assert!(editor.dirty());
    let (edited, _, edited_snapshot) = image(&mut editor, RenderMode::Raster);
    assert_ne!(before.as_bytes(0).unwrap(), edited.as_bytes(0).unwrap());
    editor.keys("ctrl-s");
    let saved = project.read_scene(id).unwrap().content;
    assert_eq!(&saved.scene, edited_snapshot.scene.as_ref());
    assert_eq!(saved.scene.instances[2], example.scene.instances[2]);
    let saved_components = TransformEdit::from_matrix(saved.scene.instances[1].transform)
        .components
        .unwrap();
    assert!(
        (saved_components.degrees[2] - 35.0).abs() < 1.0e-4,
        "{saved_components:?}"
    );
    assert!(!editor.dirty());

    editor.menu("file-menu", "file-close-project");
    editor.open(directory.path());
    bee.read_with(editor.cx, |bee, _| {
        assert!(bee.selected().is_none());
        assert_eq!(bee.state.scene(), &saved.scene);
    });
    image(&mut editor, RenderMode::Raster);
    let cursor = bee.read_with(editor.cx, |bee, _| super::tests::instance_cursor(bee, 1));
    editor.cx.simulate_click(cursor, Modifiers::none());
    editor.draw();
    assert_eq!(
        bee.read_with(editor.cx, |bee, _| bee.selected()),
        Some(Item::Instance(1))
    );
    let rotation = editor.property_text(5).parse::<f32>().unwrap();
    assert!((rotation - 35.0).abs() < 1.0e-4, "rotation Z = {rotation}");
    assert!((editor.property_text(6).parse::<f32>().unwrap() - 1.5).abs() < 1.0e-4);
    assert!((editor.property_text(7).parse::<f32>().unwrap() - 1.0).abs() < 1.0e-4);
    let expected = saved.prepare(None).unwrap().state.snapshot();
    for (mode, button) in [
        (RenderMode::Raster, "raster-mode"),
        (RenderMode::Path, "path-mode"),
    ] {
        editor.click(button);
        let (reopened, region, snapshot) = image(&mut editor, mode);
        assert_eq!(snapshot.scene, expected.scene);
        let (width, height) = region.extent;
        let reference = match mode {
            RenderMode::Raster => render_raster_snapshot(&backend, &expected, width, height),
            RenderMode::Path => PathRenderer::new(&backend)
                .unwrap()
                .render(&backend, &expected, width, height, 1),
        }
        .unwrap();
        let pixels = reopened.as_bytes(0).unwrap();
        assert_eq!(pixels.len(), reference.len());
        assert!(
            pixels
                .iter()
                .zip(reference)
                .all(|(a, b)| a.abs_diff(b) <= 2),
            "{mode:?}"
        );
    }

    editor.type_property("property-position-y", "1.25");
    editor.keys("enter");
    let (_, _, continued) = image(&mut editor, RenderMode::Path);
    assert_eq!(continued.scene.instances[1].transform.m42, 1.25);
    assert!(editor.dirty());
    editor.keys("ctrl-s");
    assert!(!editor.dirty());
    assert!(!editor.cx.simulate_close());
    editor.cx.run_until_parked();
    assert!(editor.cx.cx.update(|cx| cx.windows().is_empty()));
    bee.update(&mut editor.cx.cx, |bee, _| {
        bee.console.drain();
        let errors: Vec<_> = bee
            .console
            .visible()
            .filter(|m| m.level == DiagnosticLevel::Error)
            .collect();
        assert!(errors.is_empty(), "{errors:#?}");
    });
}

#[test]
#[ignore = "requires a ray tracing device and Vulkan validation layer"]
fn saved_blank_scene_renders_and_switches_from_the_workbench() {
    if std::env::var_os("BEE_TEST_PROJECT_VIEWPORT_CHILD").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "viewport::project_acceptance::saved_blank_scene_renders_and_switches_from_the_workbench",
                "--ignored",
                "--nocapture",
            ])
            .env("BEE_TEST_PROJECT_VIEWPORT_CHILD", "1")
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
        print!("{stdout}{stderr}");
        return;
    }

    let directory = tempfile::tempdir().unwrap();
    let mut blank = SceneDocument::blank();
    let environment = [0.17, 0.04, 0.61];
    blank.scene.environment = environment;
    let graph = &mut blank.applied_flow;
    let (path, _) = graph
        .nodes()
        .find(|(_, m)| *m == Module::PathTracing)
        .unwrap();
    let (tone, _) = graph
        .nodes()
        .find(|(_, m)| matches!(m, Module::ToneMapping { .. }))
        .unwrap();
    graph.connect(path, tone).unwrap();
    blank.draft_flow = graph.clone();
    let example = SceneDocument {
        scene: SceneDocument::builtin().scene,
        ..blank.clone()
    };
    let mut project = Project::create(
        ProjectLocation::ExistingEmptyDirectory(directory.path()),
        "Viewport acceptance",
        "Blank",
        &blank,
    )
    .unwrap();
    project.new_scene("Example", &example).unwrap();

    let mut app = TestAppContext::single();
    let view = Bee::with_device(&SceneDocument::blank());
    let report = &view
        .viewport
        .backend
        .as_ref()
        .expect("Vulkan device")
        .report;
    assert_eq!(report.validation, ValidationStatus::Enabled);
    assert!(
        report.ray_tracing_missing.is_empty(),
        "{:?}",
        report.ray_tracing_missing
    );
    let mut editor = ProjectEditor::with_bee(&mut app, None, view);
    editor.cx.simulate_resize(size(px(960.0), px(640.0)));
    editor.draw();
    let bee = editor.bee();
    editor.open(directory.path());
    editor
        .cx
        .update(|_, cx| assert_eq!(bee.read(cx).state.scene(), &blank.scene));

    let frame = |editor: &mut ProjectEditor, mode, samples| {
        editor.draw();
        let image = editor.cx.update(|_, cx| {
            let bee = bee.read(cx);
            let viewport = &bee.viewport;
            assert_eq!(viewport.mode, mode);
            assert_eq!(viewport.samples, samples);
            assert!(viewport.error.is_none(), "{:?}", viewport.error);
            assert_eq!(viewport.image_versions, Some(bee.state.versions()));
            viewport.image.as_ref().unwrap().clone()
        });
        assert_eq!(PAINTED_IMAGES.get().1.unwrap().1, image.id);
        image
    };
    let background = |editor: &mut ProjectEditor, mode, samples, ev| {
        let [r, g, b] = environment;
        let [r, g, b, a] = map_linear_color([r, g, b, 1.0], ev).unwrap();
        let expected = [b, g, r, a].map(|v| (v * 255.0).round() as u8);
        let image = frame(editor, mode, samples);
        let pixels = image.as_bytes(0).unwrap();
        assert!(!pixels.is_empty());
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
                "{mode:?} at {ev} EV: expected {expected:?}, got {pixel:?}"
            );
        }
        image.id
    };

    for (mode, samples, ev) in [(RenderMode::Path, 1, 0.0), (RenderMode::Raster, 0, 0.5)] {
        if mode == RenderMode::Raster {
            editor.click("raster-mode");
        }
        let first = background(&mut editor, mode, samples, ev);
        let camera = editor.cx.update(|_, cx| bee.read(cx).state.camera());
        let position = editor.cx.debug_bounds("scene-canvas").unwrap().center();
        editor.cx.simulate_event(ScrollWheelEvent {
            position,
            delta: ScrollDelta::Lines(point(0.0, 1.0)),
            ..Default::default()
        });
        assert_ne!(background(&mut editor, mode, samples, ev), first);
        editor
            .cx
            .update(|_, cx| assert_ne!(bee.read(cx).state.camera(), camera));
        bee.update_in(editor.cx, |bee, window, cx| {
            *bee.viewport.flow.draft_mut().module_mut(tone).unwrap() = Module::ToneMapping {
                exposure_ev: ev + 0.5,
            };
            bee.viewport.apply_flow(&mut bee.state, window, cx);
        });
        background(&mut editor, mode, samples, ev + 0.5);
        println!("{mode:?}: background, mouse zoom and exposure verified");
    }

    editor.menu("file-menu", "file-close-project");
    editor.respond("Discard");
    editor.open(directory.path());
    background(&mut editor, RenderMode::Path, 1, 0.0);
    editor
        .cx
        .executor()
        .advance_clock(Duration::from_millis(17));
    editor.cx.run_until_parked();
    let old_image = background(&mut editor, RenderMode::Path, 2, 0.0);

    // 先让旧场景的第三个样本提交，再让它早于新场景读回。
    let delay = Duration::from_millis(5);
    bee.update_in(editor.cx, |bee, window, cx| {
        bee.viewport.render_delay = Some(delay);
        bee.viewport.start(&bee.state, window, cx);
    });
    editor.cx.run_until_parked();
    let (versions, old_epoch) = bee.update(editor.cx, |bee, _| {
        assert_eq!(bee.viewport.queue.as_ref().unwrap().in_flight(), 1);
        bee.viewport.render_delay = Some(2 * delay);
        (bee.state.versions(), bee.viewport.history_epoch)
    });
    editor.menu("scene-menu", "open-scene-1");
    let paints_at_switch = PAINTED_IMAGES.get().0;
    let assert_waiting = |editor: &mut ProjectEditor, in_flight| {
        editor.cx.update(|_, cx| {
            let bee = bee.read(cx);
            assert_eq!(bee.state.scene(), &example.scene);
            assert_eq!(bee.state.versions(), versions);
            assert_ne!(bee.viewport.history_epoch, old_epoch);
            assert_eq!(bee.viewport.queue.as_ref().unwrap().in_flight(), in_flight);
            assert!(bee.viewport.image.is_none());
            assert!(bee.viewport.painted.borrow().is_none());
            assert_eq!(bee.viewport.samples, 0);
        });
        assert_eq!(PAINTED_IMAGES.get().0, paints_at_switch);
    };
    assert_waiting(&mut editor, 2);
    editor.cx.executor().advance_clock(delay);
    editor.cx.run_until_parked();
    editor.draw();
    assert_waiting(&mut editor, 1);
    editor.cx.executor().advance_clock(delay);
    editor.cx.run_until_parked();
    let first_example = frame(&mut editor, RenderMode::Path, 1);
    assert_ne!(first_example.id, old_image);

    let (backend, snapshot, (width, height)) = editor.cx.update(|_, cx| {
        let bee = bee.read(cx);
        (
            bee.viewport.backend.as_ref().unwrap().clone(),
            bee.state.snapshot(),
            bee.viewport.extent.unwrap(),
        )
    });
    let expected = PathRenderer::new(&backend)
        .unwrap()
        .render(&backend, &snapshot, width, height, 1)
        .unwrap();
    let actual = first_example.as_bytes(0).unwrap();
    assert_eq!(actual.len(), expected.len());
    assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2));
    println!("Example: delayed blank frame rejected and first sample matches a fresh render");

    assert!(!editor.cx.simulate_close());
    editor.cx.run_until_parked();
    assert!(editor.cx.cx.update(|cx| cx.windows().is_empty()));
}
