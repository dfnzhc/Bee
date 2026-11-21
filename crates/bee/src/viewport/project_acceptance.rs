use super::*;
use crate::workbench::ProjectEditor;
use bee::project::{Project, ProjectLocation};
use bee_renderer::{map_linear_color, PathRenderer};
use bee_vulkan::ValidationStatus;
use gpui::{point, size, ScrollDelta, ScrollWheelEvent, TestAppContext};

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
