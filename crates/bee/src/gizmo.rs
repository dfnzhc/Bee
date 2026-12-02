use crate::picking::CanvasRegion;
use crate::transform::{TransformEdit, AXES};
use egui::{vec2, Align2, Color32, FontId, InputState, Key, Painter, Pos2, Shape, Stroke, Vec2};
use bee_scene::{Camera, Error, InstanceId, Point3, Result, Scene, Transform3, Vector3};

const AXIS_LENGTH: f32 = 58.0;
const RING_RADIUS: f32 = 47.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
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
pub enum HandleId {
    Axis(usize),
    Uniform,
}

struct Handle {
    id: HandleId,
    grip: Pos2,
    lines: Vec<Vec<Pos2>>,
    enabled: bool,
}

pub struct Gizmo {
    handles: Vec<Handle>,
    region: CanvasRegion,
    inverse: Transform3,
    edit: TransformEdit,
    pivot: Point3,
    center: Pos2,
    tool: Tool,
    local: bool,
    axes: [Vector3; 3],
    world_per_point: f32,
}

impl Gizmo {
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
        let matrices = camera.matrices(region.aspect()).ok()?;
        let project = |world| {
            let clip = matrices
                .view_projection
                .transform_point3d_homogeneous(world);
            if clip.w <= 0.0 {
                return None;
            }
            let ndc = clip.to_point3d()?;
            let point = region.screen(ndc);
            ((0.0..=1.0).contains(&ndc.z) && point.x.is_finite() && point.y.is_finite())
                .then_some(point)
        };
        let center = project(pivot)?;
        if !region.visible().contains(center) {
            return None;
        }
        let depth = matrices
            .view_projection
            .transform_point3d_homogeneous(pivot)
            .w;
        let world_per_point = 2.0 * depth * (camera.fov_y * 0.5).tan() / region.bounds().height();
        if !world_per_point.is_finite() || world_per_point <= 0.0 {
            return None;
        }
        let mut handles = Vec::with_capacity(4);
        for (index, axis) in axes.into_iter().enumerate() {
            let handle = match tool {
                Tool::Rotate => {
                    let radius = world_per_point * RING_RADIUS;
                    let a = axes[(index + 1) % 3] * radius;
                    let b = axes[(index + 2) % 3] * radius;
                    let points: Option<Vec<_>> = (0..=48)
                        .map(|step| {
                            let (sin, cos) =
                                (step as f32 * (std::f32::consts::TAU / 48.0)).sin_cos();
                            project(pivot + a * cos + b * sin)
                        })
                        .collect();
                    points.map(|points| Handle {
                        id: HandleId::Axis(index),
                        grip: points[6 + index * 14],
                        lines: vec![points],
                        // 近乎侧视的圆环无法稳定确定拖动角度。
                        enabled: axis.dot((camera.eye - pivot).normalize()).abs() >= 0.12,
                    })
                }
                _ => project(pivot + axis * (world_per_point * AXIS_LENGTH))
                    .and_then(|tip| axis_handle(index, center, tip, tool)),
            };
            handles.extend(handle);
        }
        if tool == Tool::Scale {
            handles.push(Handle {
                id: HandleId::Uniform,
                grip: center,
                lines: vec![[(0., -6.), (6., 0.), (0., 6.), (-6., 0.), (0., -6.)]
                    .map(|(x, y)| center + vec2(x, y))
                    .to_vec()],
                enabled: true,
            });
        }
        Some(Self {
            handles,
            region,
            inverse: matrices.inverse_view_projection,
            edit,
            pivot,
            center,
            tool,
            local,
            axes,
            world_per_point,
        })
    }

    pub fn hit(&self, cursor: Pos2) -> Option<HandleId> {
        self.hit_handle(cursor).map(|handle| handle.id)
    }

    fn hit_handle(&self, cursor: Pos2) -> Option<&Handle> {
        if !self.region.visible().contains(cursor) {
            return None;
        }
        if let Some(uniform) = self
            .handles
            .iter()
            .find(|handle| handle.id == HandleId::Uniform && cursor.distance(handle.grip) <= 8.0)
        {
            return Some(uniform);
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

    pub fn paint(&self, painter: &Painter, cursor: Option<Pos2>) {
        let painter = painter.with_clip_rect(self.region.visible());
        let hover = cursor.and_then(|cursor| self.hit(cursor));
        for handle in &self.handles {
            let (label, mut color) = match handle.id {
                HandleId::Axis(index) => (
                    ["X", "Y", "Z"][index],
                    [
                        Color32::from_rgb(244, 120, 120),
                        Color32::from_rgb(114, 217, 135),
                        Color32::from_rgb(107, 166, 255),
                    ][index],
                ),
                HandleId::Uniform => ("All", Color32::from_rgb(247, 223, 157)),
            };
            if !handle.enabled {
                color = color.gamma_multiply(0.3);
            }
            let width = if hover == Some(handle.id) { 3.5 } else { 2.0 };
            for line in &handle.lines {
                painter.add(Shape::line(line.clone(), Stroke::new(width, color)));
            }
            painter.text(
                handle.grip + vec2(5.0, -4.0),
                Align2::LEFT_BOTTOM,
                label,
                FontId::proportional(11.0),
                color,
            );
        }
    }

    pub fn start_drag(&self, scene: &Scene, id: InstanceId, cursor: Pos2) -> Option<Drag> {
        if scene.instance(id)?.transform != self.edit.matrix {
            return None;
        }
        let handle = self.hit_handle(cursor)?;
        let delta = handle.grip - self.center;
        let constraint = match (self.tool, handle.id) {
            (Tool::Move, HandleId::Axis(index)) => Constraint::Move {
                axis: self.axes[index],
                direction: delta.normalized(),
                units_per_point: self.world_per_point * AXIS_LENGTH / delta.length(),
            },
            (Tool::Rotate, HandleId::Axis(index)) => {
                let axis = self.axes[index];
                Constraint::Rotate {
                    index,
                    axis,
                    initial: ring_direction(self.region, self.inverse, cursor, self.pivot, axis)?,
                    pivot: self.pivot,
                    local: self.local,
                    inverse: self.inverse,
                }
            }
            (Tool::Scale, HandleId::Axis(index)) => Constraint::Scale {
                index: Some(index),
                direction: delta.normalized(),
            },
            (Tool::Scale, HandleId::Uniform) => Constraint::Scale {
                index: None,
                direction: Vec2::X,
            },
            _ => return None,
        };
        Some(Drag {
            id,
            scene_id: scene.revisions().scene_id,
            region: self.region,
            candidate: self.edit,
            initial: self.edit,
            start: cursor,
            constraint,
        })
    }
}

enum Constraint {
    Move {
        axis: Vector3,
        direction: Vec2,
        units_per_point: f32,
    },
    Rotate {
        index: usize,
        axis: Vector3,
        initial: Vector3,
        pivot: Point3,
        local: bool,
        inverse: Transform3,
    },
    Scale {
        index: Option<usize>,
        direction: Vec2,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum DragStatus {
    Active,
    Committed(TransformEdit),
    Cancelled,
}

pub struct Drag {
    id: InstanceId,
    scene_id: u64,
    region: CanvasRegion,
    candidate: TransformEdit,
    start: Pos2,
    initial: TransformEdit,
    constraint: Constraint,
}

impl Drag {
    pub fn id(&self) -> InstanceId {
        self.id
    }

    pub fn edit(&self) -> TransformEdit {
        self.candidate
    }

    pub(crate) fn initial_matrix(&self) -> Transform3 {
        self.initial.matrix
    }

    fn is_current(&self, scene: &Scene) -> bool {
        scene.revisions().scene_id == self.scene_id
            && scene
                .instance(self.id)
                .is_some_and(|instance| instance.transform == self.candidate.matrix)
    }

    pub fn preview(&mut self, scene: &mut Scene, cursor: Pos2) -> Result<bool> {
        if !self.is_current(scene) {
            return Err(Error::Missing("drag target"));
        }
        let offset = cursor - self.start;
        let candidate = match self.constraint {
            Constraint::Move {
                axis,
                direction,
                units_per_point,
            } => self.initial.with_position(
                self.initial.position() + axis * (offset.dot(direction) * units_per_point),
            ),
            Constraint::Rotate {
                index,
                axis,
                initial,
                pivot,
                local,
                inverse,
            } => {
                let Some(current) = ring_direction(self.region, inverse, cursor, pivot, axis)
                else {
                    return Ok(false);
                };
                let angle = axis.dot(initial.cross(current)).atan2(initial.dot(current));
                self.initial.rotated(index, angle, local, self.candidate)
            }
            Constraint::Scale { index, direction } => self
                .initial
                .scaled(index, 1.0 + offset.dot(direction) / 80.0),
        };
        let Ok(candidate) = candidate else {
            return Ok(false);
        };
        let changed = candidate.matrix != self.candidate.matrix;
        if changed {
            scene.set_instance_transform(self.id, candidate.matrix)?;
        }
        self.candidate = candidate;
        Ok(changed)
    }

    pub fn cancel(&mut self, scene: &mut Scene) -> Result<()> {
        if self.is_current(scene) && self.candidate.matrix != self.initial.matrix {
            scene.set_instance_transform(self.id, self.initial.matrix)?;
        }
        self.candidate = self.initial;
        Ok(())
    }

    /// 调用者须在收到提交或取消状态后结束本次拖动。
    pub fn update(&mut self, scene: &mut Scene, input: &InputState) -> Result<DragStatus> {
        if !self.is_current(scene) {
            return Ok(DragStatus::Cancelled);
        }
        if !input.focused
            || input.key_pressed(Key::Escape)
            || !(input.pointer.primary_down() || input.pointer.primary_released())
        {
            self.cancel(scene)?;
            return Ok(DragStatus::Cancelled);
        }
        if let Some(cursor) = input.pointer.interact_pos() {
            self.preview(scene, cursor)?;
        }
        Ok(if input.pointer.primary_released() {
            DragStatus::Committed(self.candidate)
        } else {
            DragStatus::Active
        })
    }
}

fn ring_direction(
    region: CanvasRegion,
    inverse: Transform3,
    cursor: Pos2,
    pivot: Point3,
    axis: Vector3,
) -> Option<Vector3> {
    let (near, ray) = region.ray_from_inverse(inverse, cursor)?;
    let denominator = axis.dot(ray);
    if denominator.abs() <= ray.length() * 1.0e-5 {
        return None;
    }
    let t = axis.dot(pivot - near) / denominator;
    let radial = (near - pivot) + ray * t;
    (t >= 0.0 && radial.square_length().is_finite() && radial.square_length() > 1.0e-10)
        .then(|| radial.normalize())
}

fn axis_handle(index: usize, center: Pos2, tip: Pos2, tool: Tool) -> Option<Handle> {
    let delta = tip - center;
    let span = delta.length();
    if span < 12.0 {
        return None;
    }
    let forward = delta / span;
    let side = vec2(-forward.y, forward.x);
    let marker = if tool == Tool::Move {
        vec![
            tip - forward * 9.0 + side * 4.5,
            tip,
            tip - forward * 9.0 - side * 4.5,
        ]
    } else {
        [(-4., -4.), (4., -4.), (4., 4.), (-4., 4.), (-4., -4.)]
            .map(|(x, y)| tip + vec2(x, y))
            .to_vec()
    };
    Some(Handle {
        id: HandleId::Axis(index),
        grip: tip,
        lines: vec![vec![center + forward * 8.0, tip], marker],
        enabled: true,
    })
}

fn segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let delta = b - a;
    let length_squared = delta.length_sq();
    let t = if length_squared > 0.0 {
        ((p - a).dot(delta) / length_squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    p.distance(a + delta * t)
}

#[cfg(test)]
mod tests;
