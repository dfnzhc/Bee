use super::*;
use crate::transform::Field;
use egui::{pos2, Context, Event, LayerId, Modifiers, PointerButton, RawInput, Rect};

fn setup() -> (CanvasRegion, Camera, Scene, InstanceId) {
    let bounds = Rect::from_min_size(pos2(40., 75.), vec2(600., 400.));
    let region = CanvasRegion::new(bounds, bounds, 1.25).unwrap();
    let camera = Camera {
        eye: Point3::new(0., 0., 6.),
        target: Point3::origin(),
        ..Camera::default()
    };
    let mut scene = Scene::builtin();
    let id = scene.instances().last().unwrap().0;
    scene
        .set_instance_transform(id, Transform3::identity())
        .unwrap();
    (region, camera, scene, id)
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    }
}

fn input(
    ctx: &Context,
    scene: &mut Scene,
    drag: &mut Drag,
    events: Vec<Event>,
    focused: bool,
) -> DragStatus {
    let mut state = None;
    let mut frame = ctx.run_pass(
        RawInput {
            events,
            focused,
            ..RawInput::default()
        },
        |ctx| {
            state = Some(ctx.input(|input| drag.update(scene, input)).unwrap());
        },
    );
    frame.textures_delta.clear();
    state.unwrap()
}

#[test]
fn world_axis_moves_a_sheared_instance_and_escape_or_focus_loss_restores_it() {
    let (region, camera, mut scene, id) = setup();
    let mut shear = Transform3::identity();
    shear.m12 = 0.35;
    scene.set_instance_transform(id, shear).unwrap();
    let edit = TransformEdit::from_matrix(shear);
    assert!(edit.components.is_none());
    let (other, unchanged) = scene
        .instances()
        .find(|(key, _)| *key != id)
        .map(|(key, instance)| (key, instance.transform))
        .unwrap();
    let gizmo = Gizmo::new(region, camera, edit, Tool::Rotate, true).unwrap();
    assert_eq!((gizmo.tool, gizmo.local), (Tool::Move, false));
    let grip = region.bounds().center() + vec2(54., 0.);
    let cursor = grip + vec2(80., 15.);
    assert_eq!(gizmo.hit(grip), Some(HandleId::Axis(0)));

    for escape in [true, false] {
        let baseline = scene.revisions();
        let ctx = Context::default();
        let mut drag = gizmo.start_drag(&scene, id, grip).unwrap();
        assert!(matches!(
            input(&ctx, &mut scene, &mut drag, vec![button(grip, true)], true),
            DragStatus::Active
        ));
        assert!(matches!(
            input(
                &ctx,
                &mut scene,
                &mut drag,
                vec![Event::PointerMoved(cursor)],
                true
            ),
            DragStatus::Active
        ));
        let preview = scene.instance(id).unwrap().transform;
        assert!(preview.m41 > 0.);
        assert_eq!(
            preview,
            Transform3 {
                m41: preview.m41,
                ..shear
            }
        );
        assert_eq!(scene.instance(other).unwrap().transform, unchanged);
        let dirty = scene.dirty_since(baseline).unwrap();
        assert_eq!(dirty.instances, [id]);
        assert!(dirty.meshes.is_empty() && dirty.materials.is_empty());
        let events = if escape {
            vec![
                Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
                button(cursor, false),
            ]
        } else {
            vec![]
        };
        assert!(matches!(
            input(&ctx, &mut scene, &mut drag, events, escape),
            DragStatus::Cancelled
        ));
        assert_eq!(scene.instance(id).unwrap().transform, shear);
    }

    let mut drag = gizmo.start_drag(&scene, id, grip).unwrap();
    let mut other_scene = scene.clone();
    assert!(matches!(
        drag.preview(&mut other_scene, cursor),
        Err(Error::Missing("drag target"))
    ));
    assert_eq!(other_scene.instance(id).unwrap().transform, shear);
}

#[test]
fn local_scale_and_uniform_scale_preserve_other_axes_and_commit_the_released_edit() {
    let (region, camera, mut scene, id) = setup();
    let edit = TransformEdit::from_matrix(Transform3::identity())
        .with_field(Field::Rotation, 2, 90.)
        .unwrap()
        .with_field(Field::Scale, 1, -2.)
        .unwrap();
    scene.set_instance_transform(id, edit.matrix).unwrap();
    let center = region.bounds().center();
    let world = Gizmo::new(region, camera, edit, Tool::Move, false).unwrap();
    let local = Gizmo::new(region, camera, edit, Tool::Move, true).unwrap();
    assert_eq!(world.hit(center + vec2(54., 0.)), Some(HandleId::Axis(0)));
    assert_eq!(local.hit(center + vec2(0., -54.)), Some(HandleId::Axis(0)));
    let scale = Gizmo::new(region, camera, edit, Tool::Scale, false).unwrap();
    let grip = scale
        .handles
        .iter()
        .find(|handle| handle.id == HandleId::Axis(0))
        .unwrap()
        .grip;
    let mut drag = scale.start_drag(&scene, id, grip).unwrap();
    assert!(drag.preview(&mut scene, grip + vec2(0., -80.)).unwrap());
    let result = drag.edit();
    assert_eq!(result.components.unwrap().degrees, [0., 0., 90.]);
    assert_eq!(result.components.unwrap().scale, [2., -2., 1.]);
    assert_eq!(
        result.matrix.transform_vector3d(AXES[1]),
        edit.matrix.transform_vector3d(AXES[1])
    );
    assert!(drag.preview(&mut scene, grip + vec2(0., 400.)).unwrap());
    assert!(drag.edit().components.unwrap().scale[0] > 0.);
    drag.cancel(&mut scene).unwrap();

    let ctx = Context::default();
    let mut drag = scale.start_drag(&scene, id, center).unwrap();
    assert_eq!(drag.id(), id);
    input(
        &ctx,
        &mut scene,
        &mut drag,
        vec![button(center, true)],
        true,
    );
    let end = center + vec2(80., 0.);
    let DragStatus::Committed(committed) =
        input(&ctx, &mut scene, &mut drag, vec![button(end, false)], true)
    else {
        panic!("primary release did not commit");
    };
    assert_eq!(committed.components.unwrap().scale, [2., -4., 2.]);
    assert_eq!(scene.instance(id).unwrap().transform, committed.matrix);
}

#[test]
fn rotation_remains_continuous_across_a_complete_turn() {
    let (region, camera, mut scene, id) = setup();
    let edit = TransformEdit::from_matrix(Transform3::identity());
    let gizmo = Gizmo::new(region, camera, edit, Tool::Rotate, false).unwrap();
    let center = region.bounds().center();
    let start = center + vec2(RING_RADIUS, 0.);
    assert_eq!(gizmo.hit(start), Some(HandleId::Axis(2)));
    let mut drag = gizmo.start_drag(&scene, id, start).unwrap();
    for (point, degrees) in [
        (center + vec2(0., -RING_RADIUS), 90.),
        (center - vec2(RING_RADIUS, 0.), 180.),
        (center + vec2(0., RING_RADIUS), 270.),
        (start, 360.),
    ] {
        assert!(drag.preview(&mut scene, point).unwrap());
        let actual = drag.edit().components.unwrap().degrees[2];
        assert!((actual - degrees).abs() < 0.01, "{actual} != {degrees}");
    }
    assert_eq!(scene.instance(id).unwrap().transform, edit.matrix);
    assert!(!drag.preview(&mut scene, center).unwrap());
}

#[test]
fn vector_overlay_clips_both_hit_testing_and_paint_at_different_screen_scales() {
    let (region, camera, _, _) = setup();
    let bounds = region.bounds();
    let center = bounds.center();
    let clip = Rect::from_min_max(bounds.min, pos2(center.x + 20., bounds.bottom()));
    let edit = TransformEdit::from_matrix(Transform3::identity());
    let cursor = center + vec2(54., 0.);
    for scale in [1., 2.] {
        let region = CanvasRegion::new(bounds, clip, scale).unwrap();
        let gizmo = Gizmo::new(region, camera, edit, Tool::Move, false).unwrap();
        assert_eq!(gizmo.hit(cursor), None);
        assert_eq!(gizmo.hit(center + vec2(15., 0.)), Some(HandleId::Axis(0)));
        let ctx = Context::default();
        let mut full = ctx.run_pass(RawInput::default(), |ctx| {
            let painter = Painter::new(ctx.clone(), LayerId::background(), bounds);
            gizmo.paint(&painter, Some(cursor));
        });
        full.textures_delta.clear();
        assert!(full
            .shapes
            .iter()
            .any(|shape| matches!(shape.shape, Shape::Path(_))));
        assert!(full.shapes.iter().all(|shape| shape.clip_rect == clip));
    }
}
