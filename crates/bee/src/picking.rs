use bee_scene::{
    inverse_instance_transform, Camera, IndexBuffer, InstanceId, Point3, Scene, Transform3, Vector3,
};
use egui::{pos2, Pos2, Rect};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasRegion {
    bounds: Rect,
    visible: Rect,
    extent: [u32; 2],
}

impl CanvasRegion {
    pub fn new(bounds: Rect, clip: Rect, pixels_per_point: f32) -> Option<Self> {
        let visible = bounds.intersect(clip);
        if !bounds.is_finite() || !visible.is_positive() || pixels_per_point <= 0.0 {
            return None;
        }
        let scaled_size = (bounds.max.to_vec2() * pixels_per_point).round()
            - (bounds.min.to_vec2() * pixels_per_point).round();
        let extent = [scaled_size.x, scaled_size.y];
        extent
            .iter()
            .all(|&size| (1.0..u32::MAX as f32).contains(&size))
            .then(|| Self {
                bounds,
                visible,
                extent: extent.map(|size| size as u32),
            })
    }

    pub fn bounds(self) -> Rect {
        self.bounds
    }

    pub fn visible(self) -> Rect {
        self.visible
    }

    pub fn extent(self) -> [u32; 2] {
        self.extent
    }

    pub fn aspect(self) -> f32 {
        self.extent[0] as f32 / self.extent[1] as f32
    }

    pub(crate) fn screen(self, ndc: Point3) -> Pos2 {
        pos2(
            self.bounds.left() + self.bounds.width() * (ndc.x + 1.0) * 0.5,
            self.bounds.top() + self.bounds.height() * (1.0 - ndc.y) * 0.5,
        )
    }

    pub fn ray(self, camera: Camera, cursor: Pos2) -> Option<(Point3, Vector3)> {
        self.ray_from_inverse(
            camera.matrices(self.aspect()).ok()?.inverse_view_projection,
            cursor,
        )
    }

    pub(crate) fn ray_from_inverse(
        self,
        inverse: Transform3,
        cursor: Pos2,
    ) -> Option<(Point3, Vector3)> {
        // 纹理映射使用完整画布。裁剪只限制拖动的起点及拾取范围。
        let x = 2.0 * (cursor.x - self.bounds.left()) / self.bounds.width() - 1.0;
        let y = 1.0 - 2.0 * (cursor.y - self.bounds.top()) / self.bounds.height();
        let near = inverse.transform_point3d(Point3::new(x, y, 1.0))?;
        let far = inverse.transform_point3d(Point3::new(x, y, 0.0))?;
        let segment = far - near;
        near.to_array()
            .into_iter()
            .chain(segment.to_array())
            .all(f32::is_finite)
            .then_some((near, segment))
    }

    pub fn pick(self, scene: &Scene, camera: Camera, cursor: Pos2) -> Option<InstanceId> {
        self.pick_with(scene, camera, cursor, |_| None)
    }

    pub(crate) fn pick_with(
        self,
        scene: &Scene,
        camera: Camera,
        cursor: Pos2,
        displayed_transform: impl Fn(InstanceId) -> Option<Transform3>,
    ) -> Option<InstanceId> {
        if !self.visible.contains(cursor) {
            return None;
        }
        let (origin, segment) = self.ray(camera, cursor)?;
        let mut nearest = 1.0;
        let mut hit = None;
        for (id, instance) in scene.instances() {
            let mesh = scene.mesh(instance.mesh).unwrap();
            let double_sided = scene.material(instance.material).unwrap().double_sided;
            let matrix = displayed_transform(id).unwrap_or(instance.transform);
            let Ok(inverse) = inverse_instance_transform(matrix) else {
                continue;
            };
            let inverse = inverse.cast::<f64>();
            let Some(origin) = inverse.transform_point3d(origin.cast()) else {
                continue;
            };
            // 局部方向不归一化，使各实例共享同一世界空间线段比例。
            let direction = inverse.transform_vector3d(segment.cast());
            let mut test = |indices: [u32; 3]| {
                let [a, b, c] = indices.map(|index| {
                    Point3::from(mesh.vertices[index as usize].position).cast::<f64>()
                });
                let ab = b - a;
                let ac = c - a;
                let p = direction.cross(ac);
                let det = ab.dot(p);
                if det == 0.0 || (!double_sided && det < 0.0) {
                    return;
                }
                let offset = origin - a;
                let u = offset.dot(p) / det;
                let q = offset.cross(ab);
                let v = direction.dot(q) / det;
                let t = ac.dot(q) / det;
                if u >= 0.0
                    && v >= 0.0
                    && u + v <= 1.0
                    && (0.0..=nearest).contains(&t)
                    && (hit.is_none() || t < nearest)
                {
                    nearest = t;
                    hit = Some(id);
                }
            };
            match &mesh.indices {
                IndexBuffer::U16(indices) => indices
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .for_each(|i| test(i.map(u32::from))),
                IndexBuffer::U32(indices) => {
                    indices.as_chunks::<3>().0.iter().copied().for_each(test)
                }
            }
        }
        hit
    }
}

#[cfg(test)]
mod tests;
