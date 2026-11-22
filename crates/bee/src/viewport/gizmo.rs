use super::super::transform::{InstanceKey, TransformEdit, AXES};
use super::picking::CanvasRegion;
use bee_scene::{Camera, Point3, Transform3, Vector3};
use gpui::{point, px, rgb, App, ContentMask, PathBuilder, Pixels, Point, Window};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tool {
    #[default]
    Move,
    Rotate,
    Scale,
}

impl Tool {
    pub fn settings(self, prefer_local: bool, shear: bool) -> (Self, bool) {
        if shear {
            (Self::Move, false)
        } else {
            (self, self == Self::Scale || prefer_local)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HandleId {
    Axis(usize),
    Uniform,
}

pub(super) struct Handle {
    pub id: HandleId,
    pub grip: Point<Pixels>,
    lines: Vec<Vec<Point<Pixels>>>,
    enabled: bool,
}

pub(super) struct Gizmo {
    handles: Vec<Handle>,
    region: CanvasRegion,
    camera: Camera,
    pivot: Point3,
    center: Point<Pixels>,
    tool: Tool,
    local: bool,
    axes: [Vector3; 3],
    world_per_pixel: f32,
}

enum Constraint {
    Move {
        axis: Vector3,
        direction: Point<Pixels>,
        units_per_pixel: f32,
    },
    Rotate {
        index: usize,
        axis: Vector3,
        initial: Vector3,
        pivot: Point3,
        local: bool,
        camera: Camera,
    },
    Scale {
        index: Option<usize>,
        direction: Point<Pixels>,
    },
}

pub(super) struct Drag {
    pub key: InstanceKey,
    pub region: CanvasRegion,
    pub candidate: TransformEdit,
    pub previewed: bool,
    start: Point<Pixels>,
    initial: TransformEdit,
    constraint: Constraint,
}

impl Drag {
    pub fn update(&mut self, cursor: Point<Pixels>) -> bool {
        let offset = cursor - self.start;
        let candidate = match self.constraint {
            Constraint::Move {
                axis,
                direction,
                units_per_pixel,
            } => self.initial.with_position(
                self.initial.position() + axis * (dot(offset, direction) * units_per_pixel),
            ),
            Constraint::Rotate {
                index,
                axis,
                initial,
                pivot,
                local,
                camera,
            } => {
                let Some(current) = ring_direction(self.region, camera, cursor, pivot, axis) else {
                    return false;
                };
                let angle = axis.dot(initial.cross(current)).atan2(initial.dot(current));
                self.initial.rotated(index, angle, local, self.candidate)
            }
            Constraint::Scale { index, direction } => self
                .initial
                .scaled(index, 1.0 + dot(offset, direction) / 80.0),
        };
        if let Ok(candidate) = candidate {
            if candidate.matrix != self.candidate.matrix {
                self.candidate = candidate;
                self.previewed = true;
                return true;
            }
        }
        false
    }
}

impl Gizmo {
    #[cfg(test)]
    pub fn grip(&self, id: HandleId) -> Point<Pixels> {
        self.handles
            .iter()
            .find(|handle| handle.id == id)
            .unwrap()
            .grip
    }

    pub fn new(
        region: CanvasRegion,
        camera: Camera,
        edit: TransformEdit,
        tool: Tool,
        prefer_local: bool,
    ) -> Option<Self> {
        let (tool, local) = tool.settings(prefer_local, edit.components.is_none());
        let axes = if local {
            let rotation = edit.components?.rotation();
            AXES.map(|axis| rotation.transform_vector3d(axis))
        } else {
            AXES
        };
        let pivot = edit.position().to_point();
        let projection = camera.view_projection(region.aspect())?;
        let center = project(region, projection, pivot)?;
        if !region.visible.contains(&center) {
            return None;
        }
        let depth = projection.transform_point3d_homogeneous(pivot).w;
        let world_per_pixel = (2.0 * depth * (camera.vertical_fov * 0.5).tan())
            / f32::from(region.bounds.size.height);
        let mut handles = Vec::with_capacity(4);
        for (index, axis) in axes.into_iter().enumerate() {
            let handle = if tool == Tool::Rotate {
                let radius = world_per_pixel * 47.0;
                let a = axes[(index + 1) % 3] * radius;
                let b = axes[(index + 2) % 3] * radius;
                let points: Option<Vec<_>> = (0..=48)
                    .map(|step| {
                        let (sin, cos) = (step as f32 * (std::f32::consts::TAU / 48.0)).sin_cos();
                        project(region, projection, pivot + a * cos + b * sin)
                    })
                    .collect();
                points.map(|points| Handle {
                    id: HandleId::Axis(index),
                    grip: points[6 + index * 14],
                    lines: vec![points],
                    // 相机接近圆环平面时，弧线的重叠区域无法稳定确定角度。
                    enabled: axis.dot((camera.position() - pivot).normalize()).abs() >= 0.12,
                })
            } else {
                project(region, projection, pivot + axis * (world_per_pixel * 58.0))
                    .and_then(|tip| axis_handle(index, center, tip, tool))
            };
            handles.extend(handle);
        }
        if tool == Tool::Scale {
            let offsets = [
                point(0., -6.),
                point(6., 0.),
                point(0., 6.),
                point(-6., 0.),
                point(0., -6.),
            ];
            handles.push(Handle {
                id: HandleId::Uniform,
                grip: center,
                lines: vec![offsets.map(|p| center + p.map(px)).to_vec()],
                enabled: true,
            });
        }
        Some(Self {
            handles,
            region,
            camera,
            pivot,
            center,
            tool,
            local,
            axes,
            world_per_pixel,
        })
    }

    pub fn hit(&self, cursor: Point<Pixels>) -> Option<&Handle> {
        if !self.region.visible.contains(&cursor) {
            return None;
        }
        if let Some(handle) = self
            .handles
            .iter()
            .find(|handle| handle.id == HandleId::Uniform && length(cursor - handle.grip) <= 8.0)
        {
            return Some(handle);
        }
        self.handles
            .iter()
            .filter(|handle| handle.enabled && handle.id != HandleId::Uniform)
            .filter_map(|handle| {
                let distance = handle
                    .lines
                    .iter()
                    .flat_map(|path| path.windows(2))
                    .map(|edge| segment_distance(cursor, edge[0], edge[1]))
                    .fold(f32::INFINITY, f32::min);
                (distance <= 5.0).then_some((distance, handle))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, handle)| handle)
    }

    pub fn start_drag(
        &self,
        key: InstanceKey,
        initial: TransformEdit,
        cursor: Point<Pixels>,
    ) -> Option<Drag> {
        let handle = self.hit(cursor)?;
        let constraint = match (self.tool, handle.id) {
            (Tool::Move, HandleId::Axis(index)) => {
                let delta = handle.grip - self.center;
                let span = length(delta);
                Constraint::Move {
                    axis: self.axes[index],
                    direction: delta * span.recip(),
                    units_per_pixel: self.world_per_pixel * 58.0 / span,
                }
            }
            (Tool::Rotate, HandleId::Axis(index)) => {
                let axis = self.axes[index];
                Constraint::Rotate {
                    index,
                    axis,
                    initial: ring_direction(self.region, self.camera, cursor, self.pivot, axis)?,
                    pivot: self.pivot,
                    local: self.local,
                    camera: self.camera,
                }
            }
            (Tool::Scale, HandleId::Axis(index)) => {
                let delta = handle.grip - self.center;
                Constraint::Scale {
                    index: Some(index),
                    direction: delta * length(delta).recip(),
                }
            }
            (Tool::Scale, HandleId::Uniform) => Constraint::Scale {
                index: None,
                direction: point(px(1.0), px(0.0)),
            },
            _ => return None,
        };
        Some(Drag {
            key,
            candidate: initial,
            previewed: false,
            initial,
            region: self.region,
            start: cursor,
            constraint,
        })
    }

    pub fn paint(&self, window: &mut Window, cx: &mut App) {
        let hover = self.hit(window.mouse_position()).map(|handle| handle.id);
        window.with_content_mask(
            Some(ContentMask {
                bounds: self.region.visible,
            }),
            |window| {
                for handle in &self.handles {
                    let (label, color) = match handle.id {
                        HandleId::Axis(index) => (
                            ["X", "Y", "Z"][index],
                            [0xf47878, 0x72d987, 0x6ba6ff][index],
                        ),
                        HandleId::Uniform => ("All", 0xf7df9d),
                    };
                    let mut color: gpui::Hsla = rgb(color).into();
                    if !handle.enabled {
                        color.a = 0.30;
                    }
                    let width = if hover == Some(handle.id) { 3.5 } else { 2.0 };
                    for line in &handle.lines {
                        let mut path = PathBuilder::stroke(px(width));
                        path.move_to(line[0]);
                        for &vertex in &line[1..] {
                            path.line_to(vertex);
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                    }
                    let mut run = window.text_style().to_run(label.len());
                    run.color = color;
                    let line =
                        window
                            .text_system()
                            .shape_line(label.into(), px(11.0), &[run], None);
                    let _ = line.paint(
                        handle.grip + point(px(5.0), px(-15.0)),
                        px(14.0),
                        window,
                        cx,
                    );
                }
            },
        );
    }
}

fn ring_direction(
    region: CanvasRegion,
    camera: Camera,
    cursor: Point<Pixels>,
    pivot: Point3,
    axis: Vector3,
) -> Option<Vector3> {
    let (near, ray) = region.ray(camera, cursor)?;
    let denominator = axis.dot(ray);
    if denominator.abs() <= ray.length() * 1.0e-5 {
        return None;
    }
    let t = axis.dot(pivot - near) / denominator;
    let radial = (near - pivot) + ray * t;
    (t >= 0.0 && radial.square_length().is_finite() && radial.square_length() > 1.0e-10)
        .then(|| radial.normalize())
}

fn axis_handle(
    index: usize,
    center: Point<Pixels>,
    tip: Point<Pixels>,
    tool: Tool,
) -> Option<Handle> {
    let delta = tip - center;
    let span = length(delta);
    if span < 12.0 {
        return None;
    }
    let forward = delta * (1.0 / span);
    let side = point(-forward.y, forward.x);
    let marker = if tool == Tool::Move {
        vec![
            tip - forward * 9.0 + side * 4.5,
            tip,
            tip - forward * 9.0 - side * 4.5,
        ]
    } else {
        let offsets = [
            point(-4., -4.),
            point(4., -4.),
            point(4., 4.),
            point(-4., 4.),
            point(-4., -4.),
        ];
        offsets.map(|p| tip + p.map(px)).to_vec()
    };
    Some(Handle {
        id: HandleId::Axis(index),
        grip: tip,
        lines: vec![vec![center + forward * 8.0, tip], marker],
        enabled: true,
    })
}

fn project(region: CanvasRegion, projection: Transform3, world: Point3) -> Option<Point<Pixels>> {
    let clip = projection.transform_point3d_homogeneous(world);
    if clip.w <= 0.0 {
        return None;
    }
    let ndc = clip.to_point3d()?;
    (ndc.x.is_finite() && ndc.y.is_finite() && (0.0..=1.0).contains(&ndc.z))
        .then(|| region.screen(ndc))
}

fn length(vector: Point<Pixels>) -> f32 {
    f32::from(vector.x).hypot(f32::from(vector.y))
}

fn dot(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    f32::from(a.x) * f32::from(b.x) + f32::from(a.y) * f32::from(b.y)
}

fn segment_distance(p: Point<Pixels>, a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let d = b - a;
    let squared = dot(d, d);
    let t = if squared > 0.0 {
        (dot(p - a, d) / squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    length(p - (a + d * t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::Field;
    use gpui::{size, Bounds};

    #[test]
    fn dragging_a_rotated_scale_axis_preserves_the_other_local_axes() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(600.), px(400.)));
        let region = CanvasRegion {
            bounds,
            visible: bounds,
            extent: (600, 400),
        };
        let camera = Camera {
            target: Point3::origin(),
            pitch: 0.,
            ..Camera::default()
        };
        let edit = TransformEdit::from_matrix(Transform3::identity())
            .with_field(Field::Rotation, 2, 90.)
            .unwrap()
            .with_field(Field::Scale, 1, -2.)
            .unwrap();
        let key = InstanceKey {
            generation: 0,
            index: 1,
        };
        let scale = Gizmo::new(region, camera, edit, Tool::Scale, false).unwrap();
        let x = scale.grip(HandleId::Axis(0));
        let mut drag = scale.start_drag(key, edit, x).unwrap();
        assert!(drag.update(x + point(px(0.), px(-80.))));
        let result = drag.candidate;
        assert_eq!(result.components.unwrap().degrees, [0., 0., 90.]);
        assert_eq!(result.components.unwrap().scale, [2., -2., 1.]);
        assert_eq!(
            result.matrix.transform_vector3d(AXES[1]),
            edit.matrix.transform_vector3d(AXES[1])
        );
        assert!(drag.update(x + point(px(0.), px(400.))));
        assert!(drag.candidate.components.unwrap().scale[0] > 0.0);

        let mut all = scale.start_drag(key, edit, bounds.center()).unwrap();
        assert!(all.update(bounds.center() + point(px(80.), px(0.))));
        assert_eq!(all.candidate.components.unwrap().scale, [2., -4., 2.]);
    }

    #[test]
    fn rotation_ring_uses_the_signed_angle_around_the_pivot() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(600.), px(400.)));
        let region = CanvasRegion {
            bounds,
            visible: bounds,
            extent: (600, 400),
        };
        let camera = Camera {
            target: Point3::origin(),
            pitch: 0.,
            ..Camera::default()
        };
        let edit = TransformEdit::from_matrix(Transform3::identity());
        let gizmo = Gizmo::new(region, camera, edit, Tool::Rotate, false).unwrap();
        let mut drag = gizmo
            .start_drag(
                InstanceKey {
                    generation: 0,
                    index: 0,
                },
                edit,
                bounds.center() + point(px(47.), px(0.)),
            )
            .unwrap();
        assert!(drag.update(bounds.center() + point(px(0.), px(-47.))));
        let turn = drag.candidate.components.unwrap().degrees;
        assert!((turn[2] - 90.0).abs() < 0.01, "{turn:?}");
        assert!(!drag.update(bounds.center()), "中心没有稳定的角度");
    }

    #[test]
    fn projection_and_hits_follow_the_tool_axes_and_clip_region() {
        let bounds = Bounds::new(point(px(40.), px(75.)), size(px(600.), px(400.)));
        let mut region = CanvasRegion {
            bounds,
            visible: bounds,
            extent: (750, 500),
        };
        let camera = Camera {
            target: Point3::origin(),
            pitch: 0.,
            ..Camera::default()
        };
        let edit = TransformEdit::from_matrix(Transform3::identity())
            .with_field(Field::Rotation, 2, 90.)
            .unwrap();
        let world = Gizmo::new(region, camera, edit, Tool::Move, false).unwrap();
        let local = Gizmo::new(region, camera, edit, Tool::Move, true).unwrap();
        let east = bounds.center() + point(px(54.), px(0.));
        let north = bounds.center() + point(px(0.), px(-54.));
        assert_eq!(world.hit(east).unwrap().id, HandleId::Axis(0));
        assert_eq!(local.hit(north).unwrap().id, HandleId::Axis(0));
        assert_eq!(world.handles.len(), 2, "视线方向上的手柄应隐藏");
        assert!(world.hit(bounds.center()).is_none());

        let scale = Gizmo::new(region, camera, edit, Tool::Scale, false).unwrap();
        assert_eq!(scale.hit(bounds.center()).unwrap().id, HandleId::Uniform);
        assert_eq!(scale.hit(north).unwrap().id, HandleId::Axis(0));
        let rotate = Gizmo::new(region, camera, edit, Tool::Rotate, false).unwrap();
        assert!(!rotate.handles[0].enabled && !rotate.handles[1].enabled);
        assert_eq!(
            rotate
                .hit(bounds.center() + point(px(47.), px(0.)))
                .unwrap()
                .id,
            HandleId::Axis(2)
        );

        let mut shear = edit.matrix;
        shear.m11 += 0.4;
        let shear = Gizmo::new(
            region,
            camera,
            TransformEdit::from_matrix(shear),
            Tool::Rotate,
            true,
        )
        .unwrap();
        assert_eq!(shear.hit(east).unwrap().id, HandleId::Axis(0));
        region.visible.size.width = px(330.);
        let clipped = Gizmo::new(region, camera, edit, Tool::Move, false).unwrap();
        assert!(clipped.hit(east).is_none());
    }
}
