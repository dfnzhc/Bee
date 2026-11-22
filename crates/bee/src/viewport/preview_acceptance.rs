use super::*;
use gpui::{point, size, Modifiers, TestAppContext, VisualTestContext};

#[test]
#[ignore = "requires a ray tracing device and Vulkan validation layer"]
fn delayed_drag_previews_progress_and_converge_in_both_render_modes() {
    let delay = Duration::from_millis(5);
    for mode in [RenderMode::Raster, RenderMode::Path] {
        let tracing = mode == RenderMode::Path;
        let mut app = TestAppContext::single();
        app.update(|cx| {
            gpui_component::init(cx);
            crate::workbench::init_theme(cx);
        });
        let (view, cx) = app.add_window_view(|_, _| Bee::new());
        let dims = size(px(960.), px(540.));
        let draw = |cx: &mut VisualTestContext| {
            cx.draw(point(px(0.), px(0.)), dims, |_, _| view.clone());
            cx.run_until_parked();
        };
        let advance = |cx: &mut VisualTestContext, time| {
            cx.executor().advance_clock(time);
            cx.run_until_parked();
            draw(cx);
        };
        cx.simulate_resize(dims);
        draw(cx);
        if tracing {
            let button = cx.debug_bounds("path-mode").unwrap().center();
            cx.simulate_click(button, Modifiers::none());
            advance(cx, Duration::from_millis(17));
            assert!(view.read_with(cx, |bee, _| bee.viewport.samples > 1));
        }
        let committed = view.update(cx, |bee, cx| {
            let report = &bee.viewport.backend.as_ref().unwrap().report;
            assert_eq!(report.validation, bee_vulkan::ValidationStatus::Enabled);
            assert_eq!(bee.viewport.mode, mode);
            bee.select(bee.viewport.scene_generation, Some(Item::Instance(1)), cx);
            bee.viewport.render_delay = Some(2 * delay);
            bee.state.scene().instances[1].transform
        });
        draw(cx);
        let begin = |cx: &mut VisualTestContext| {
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
            grip
        };
        let move_to = |cx: &mut VisualTestContext, grip, x| {
            cx.simulate_mouse_move(
                grip + point(px(x), px(0.)),
                MouseButton::Left,
                Modifiers::none(),
            );
            view.read_with(cx, |bee, _| {
                bee.viewport.pending_preview().unwrap().transform
            })
        };
        let displayed = |cx: &mut VisualTestContext, matrix, preview| {
            view.read_with(cx, |bee, _| {
                let viewport = &bee.viewport;
                assert!(viewport.error.is_none(), "{:?}", viewport.error);
                let painted = viewport.painted.borrow();
                let frame = painted.as_ref().expect("应有已绘出的图像");
                assert_eq!(frame.scene.preview, preview);
                assert_eq!(frame.scene.snapshot.scene.instances[1].transform, matrix);
                assert_eq!(bee.state.scene().instances[1].transform, committed);
                (viewport.displayed_sequence, viewport.samples)
            })
        };
        let grip = begin(cx);
        let first = move_to(cx, grip, 20.);
        advance(cx, delay);
        let second = move_to(cx, grip, 28.);
        move_to(cx, grip, 34.);
        let last = move_to(cx, grip, 44.);
        assert_eq!(
            view.read_with(cx, |bee, _| bee
                .viewport
                .queue
                .as_ref()
                .unwrap()
                .in_flight()),
            2
        );
        advance(cx, delay);
        let (first_sequence, samples) = displayed(cx, first, true);
        assert_eq!(samples, u32::from(tracing));
        advance(cx, delay);
        let (second_sequence, samples) = displayed(cx, second, true);
        assert!(second_sequence > first_sequence);
        assert_eq!(samples, u32::from(tracing));
        advance(cx, delay);
        let (last_sequence, samples) = displayed(cx, last, true);
        assert!(last_sequence > second_sequence);
        assert_eq!(samples, u32::from(tracing));
        if tracing {
            advance(cx, Duration::from_millis(17));
            advance(cx, 2 * delay);
            assert_eq!(displayed(cx, last, true).1, 2);
        }

        // 旧预览先完成，取消请求后仍不得呈现。
        view.update(cx, |bee, _| bee.viewport.render_delay = Some(delay));
        move_to(cx, grip, 65.);
        view.update(cx, |bee, _| bee.viewport.render_delay = Some(2 * delay));
        cx.simulate_keystrokes("escape");
        advance(cx, delay);
        assert!(view.read_with(cx, |bee, _| bee.viewport.painted.borrow().is_none()));
        advance(cx, delay);
        assert!(displayed(cx, committed, false).0 > last_sequence);

        view.update(cx, |bee, _| bee.viewport.render_delay = Some(delay));
        let grip = begin(cx);
        move_to(cx, grip, 80.);
        view.update_in(cx, |bee, window, cx| {
            bee.viewport.render_delay = Some(2 * delay);
            let blank = bee.viewport.prepare_scene(&SceneDocument::blank()).unwrap();
            bee.load_scene(blank, window, cx);
        });
        advance(cx, delay);
        assert!(view.read_with(cx, |bee, _| bee.viewport.painted.borrow().is_none()));
        advance(cx, delay);
        view.update(cx, |bee, _| {
            assert!(!bee.viewport.is_editing());
            assert!(bee.selected().is_none());
            let painted = bee.viewport.painted.borrow();
            let frame = painted.as_ref().unwrap();
            assert_eq!(frame.scene.generation, bee.viewport.scene_generation);
            assert!(frame.scene.snapshot.scene.instances.is_empty());
            assert!(!frame.scene.preview);
            bee.console.drain();
            assert!(bee
                .console
                .visible()
                .all(|message| message.level != DiagnosticLevel::Error));
        });
        assert!(!cx.simulate_close() || view.read_with(cx, |bee, _| bee.viewport.queue.is_none()));
        cx.run_until_parked();
    }
}
