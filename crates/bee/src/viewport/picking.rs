use super::Extent;
use bee_scene::{Camera, Point3, RenderSnapshot, Scene, Vector3};
use gpui::{point, Bounds, Pixels, Point};

#[derive(Clone)]
pub(super) struct FrameScene {
    pub snapshot: RenderSnapshot,
    pub generation: u64,
    pub extent: Extent,
    pub preview: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CanvasRegion {
    pub bounds: Bounds<Pixels>,
    pub visible: Bounds<Pixels>,
    pub extent: Extent,
}

impl CanvasRegion {
    pub fn aspect(self) -> f32 {
        self.extent.0 as f32 / self.extent.1 as f32
    }

    pub fn screen(self, ndc: Point3) -> Point<Pixels> {
        point(
            self.bounds.left() + self.bounds.size.width * ((ndc.x + 1.0) * 0.5),
            self.bounds.top() + self.bounds.size.height * ((ndc.y + 1.0) * 0.5),
        )
    }

    pub fn ray(self, camera: Camera, cursor: Point<Pixels>) -> Option<(Point3, Vector3)> {
        // 纹理按整个 bounds 铺满。裁剪只限制可点区域，系统缩放在比例中抵消。
        let x = 2.0 * f32::from((cursor.x - self.bounds.left()) / self.bounds.size.width) - 1.0;
        let y = 2.0 * f32::from((cursor.y - self.bounds.top()) / self.bounds.size.height) - 1.0;
        let inverse = camera.view_projection(self.aspect())?.inverse()?;
        let near = inverse.transform_point3d(Point3::new(x, y, 0.0))?;
        let far = inverse.transform_point3d(Point3::new(x, y, 1.0))?;
        Some((near, far - near))
    }

    pub fn pick(self, frame: &FrameScene, cursor: Point<Pixels>) -> Option<usize> {
        if !self.visible.contains(&cursor) {
            return None;
        }
        let (origin, segment) = self.ray(frame.snapshot.camera, cursor)?;
        pick_scene(&frame.snapshot.scene, origin, segment)
    }
}

fn pick_scene(scene: &Scene, origin: Point3, segment: Vector3) -> Option<usize> {
    let mut nearest = 1.0;
    let mut hit = None;
    for (index, instance) in scene.instances.iter().enumerate() {
        let Some(mesh) = scene.geometries.get(instance.geometry) else {
            continue;
        };
        let Ok(inverse) = instance.inverse_transform() else {
            continue;
        };
        let inverse = inverse.cast::<f64>();
        let Some(origin) = inverse.transform_point3d(origin.cast()) else {
            continue;
        };
        // 不归一化局部方向，各实例的参数 t 都是同一条世界线段的比例。
        let direction = inverse.transform_vector3d(segment.cast());
        for triangle in mesh.indices.chunks_exact(3) {
            let a = mesh.vertices[triangle[0] as usize].position.cast::<f64>();
            let ab = mesh.vertices[triangle[1] as usize].position.cast() - a;
            let ac = mesh.vertices[triangle[2] as usize].position.cast() - a;
            let p = direction.cross(ac);
            let det = ab.dot(p);
            if det == 0.0 {
                continue;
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
                hit = Some(index);
            }
        }
    }
    hit
}

#[cfg(test)]
mod tests {
    use super::*;
    use bee_scene::{SceneState, Transform3};
    use gpui::{point, px, size};

    #[test]
    fn picking_uses_visible_canvas_and_nearest_triangle_at_the_painted_camera() {
        let mut state = SceneState::default();
        let mut camera = state.camera();
        camera.target = Point3::origin();
        camera.distance = 6.0;
        camera.pitch = 0.0;
        camera.near = 1.0;
        camera.far = 12.0;
        assert!(state.set_camera(camera));
        let mut scene = state.scene().clone();
        let shared = scene.instances.pop().unwrap();
        scene.instances = [
            // 在近平面前、后方、前方和远平面后的实例都共享网格。
            (5.75, 0.2),
            (0.0, 0.25),
            (2.0, 2.0),
            (-7.0, 0.25),
        ]
        .map(|(z, depth)| {
            let mut instance = shared.clone();
            instance.transform =
                Transform3::scale(0.8, 0.6, depth).then_translate(Vector3::new(0.9, 0.1, z));
            instance
        })
        .to_vec();
        assert!(state.set_scene(scene));
        let bounds = Bounds::new(point(px(87.0), px(129.0)), size(px(411.0), px(203.0)));
        let extent = super::super::physical_extent(bounds, 1.25).unwrap();
        assert_eq!(extent, (514, 254));
        let mut region = CanvasRegion {
            bounds,
            visible: bounds,
            extent,
        };
        let frame = FrameScene {
            snapshot: state.snapshot(),
            generation: 0,
            extent,
            preview: false,
        };
        let target = camera
            .view_projection(region.aspect())
            .unwrap()
            .transform_point3d(Point3::new(0.9, 0.1, 2.0))
            .unwrap();
        let cursor = region.screen(target);
        assert_eq!(region.pick(&frame, cursor), Some(2));
        assert_eq!(region.pick(&frame, bounds.origin), None);
        region.visible.size.width = px(200.0);
        assert_eq!(region.pick(&frame, cursor), None);
        region.visible = bounds;

        // 状态已更新，但旧图像仍只用当初的相机与实例矩阵。
        camera.yaw = 1.0;
        assert!(state.set_camera(camera));
        let mut clipped = state.scene().clone();
        clipped.instances.remove(2);
        clipped.instances.remove(1);
        assert!(state.set_scene(clipped));
        assert_eq!(region.pick(&frame, cursor), Some(2));
        let (origin, segment) = region.ray(frame.snapshot.camera, cursor).unwrap();
        assert_eq!(pick_scene(state.scene(), origin, segment), None);
    }
}
