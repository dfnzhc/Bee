use crate::{
    revisions::advance, valid_direction, Error, Point3, Result, Scene, SceneRevisions, Transform3,
    Vector3,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub eye: Point3,
    pub target: Point3,
    pub up: Vector3,
    /// 垂直视场角，单位为弧度。
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            eye: Point3::new(4.0, 2.7, 5.0),
            target: Point3::new(0.0, 0.45, 0.0),
            up: Vector3::new(0.0, 1.0, 0.0),
            fov_y: 50.0_f32.to_radians(),
            near: 0.05,
            far: 1000.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CameraMatrices {
    pub view_projection: Transform3,
    pub inverse_view_projection: Transform3,
}

impl Camera {
    /// 右手系，近平面和远平面分别映射至 NDC 深度 `1`、`0`。
    pub fn matrices(self, aspect: f32) -> Result<CameraMatrices> {
        let forward = self.target - self.eye;
        let right = forward.cross(self.up);
        if !valid_direction(forward.to_array())
            || !valid_direction(right.to_array())
            || !aspect.is_finite()
            || aspect <= 0.0
            || !(0.0 < self.fov_y && self.fov_y < std::f32::consts::PI)
            || !(0.0 < self.near && self.near < self.far && self.far.is_finite())
        {
            return Err(Error::Invalid("camera pose or perspective bounds"));
        }
        let forward = forward.normalize();
        let right = right.normalize();
        let up = right.cross(forward);
        let eye = self.eye.to_vector();
        let view = Transform3::new(
            right.x,
            up.x,
            -forward.x,
            0.0,
            right.y,
            up.y,
            -forward.y,
            0.0,
            right.z,
            up.z,
            -forward.z,
            0.0,
            -right.dot(eye),
            -up.dot(eye),
            forward.dot(eye),
            1.0,
        );
        let focal = 1.0 / (self.fov_y * 0.5).tan();
        let depth = self.near / (self.far - self.near);
        let projection = Transform3::new(
            focal / aspect,
            0.0,
            0.0,
            0.0,
            0.0,
            focal,
            0.0,
            0.0,
            0.0,
            0.0,
            depth,
            -1.0,
            0.0,
            0.0,
            depth * self.far,
            0.0,
        );
        let view_projection = view.then(&projection);
        let inverse_view_projection = view_projection
            .inverse()
            .filter(|matrix| matrix.to_array().into_iter().all(f32::is_finite))
            .ok_or(Error::Invalid("non-invertible camera projection"))?;
        Ok(CameraMatrices {
            view_projection,
            inverse_view_projection,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RenderSettings {
    pub max_path_bounces: u32,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            max_path_bounces: 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DisplaySettings {
    pub exposure_ev: f32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct AccumulationKey {
    pub scene: SceneRevisions,
    pub camera: u64,
    pub render: u64,
}

pub struct WorldState {
    scene: Scene,
    camera: Camera,
    render: RenderSettings,
    display: DisplaySettings,
    camera_revision: u64,
    render_revision: u64,
    display_revision: u64,
}

#[derive(Clone, Copy)]
pub struct WorldSnapshot<'a> {
    pub scene: &'a Scene,
    pub camera: Camera,
    pub render: RenderSettings,
    pub display: DisplaySettings,
    pub accumulation_key: AccumulationKey,
    pub display_revision: u64,
}

impl Default for WorldState {
    fn default() -> Self {
        Self::new(Scene::default())
    }
}

impl WorldState {
    pub fn new(scene: Scene) -> Self {
        Self {
            scene,
            camera: Camera::default(),
            render: RenderSettings::default(),
            display: DisplaySettings::default(),
            camera_revision: 0,
            render_revision: 0,
            display_revision: 0,
        }
    }

    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    pub fn scene_mut(&mut self) -> &mut Scene {
        &mut self.scene
    }

    pub fn camera(&self) -> Camera {
        self.camera
    }

    pub fn set_camera(&mut self, camera: Camera) -> Result<()> {
        if self.camera != camera {
            camera.matrices(1.0)?;
            self.camera = camera;
            advance(&mut self.camera_revision);
        }
        Ok(())
    }

    pub fn set_render_settings(&mut self, render: RenderSettings) -> Result<()> {
        if render.max_path_bounces == 0 {
            return Err(Error::Invalid("zero path bounce limit"));
        }
        if self.render != render {
            self.render = render;
            advance(&mut self.render_revision);
        }
        Ok(())
    }

    pub fn set_display_settings(&mut self, display: DisplaySettings) -> Result<()> {
        if !display.exposure_ev.is_finite() || !display.exposure_ev.exp2().is_finite() {
            return Err(Error::Invalid("non-finite exposure scale"));
        }
        if self.display != display {
            self.display = display;
            advance(&mut self.display_revision);
        }
        Ok(())
    }

    pub fn accumulation_key(&self) -> AccumulationKey {
        AccumulationKey {
            scene: self.scene.revisions(),
            camera: self.camera_revision,
            render: self.render_revision,
        }
    }

    pub fn display_revision(&self) -> u64 {
        self.display_revision
    }

    pub fn snapshot(&self) -> WorldSnapshot<'_> {
        WorldSnapshot {
            scene: &self.scene,
            camera: self.camera,
            render: self.render,
            display: self.display,
            accumulation_key: self.accumulation_key(),
            display_revision: self.display_revision,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_z_and_inverse_project_center_and_off_axis_rays() {
        let camera = Camera {
            eye: Point3::new(0.0, 0.0, 3.0),
            target: Point3::origin(),
            near: 0.25,
            far: 9.0,
            ..Camera::default()
        };
        let matrices = camera.matrices(1.5).unwrap();
        let project = |point| matrices.view_projection.transform_point3d(point).unwrap();
        assert!((project(Point3::new(0.0, 0.0, 2.75)).z - 1.0).abs() < 1.0e-6);
        assert!(project(Point3::new(0.0, 0.0, -6.0)).z.abs() < 1.0e-6);
        assert!(project(Point3::new(0.0, 0.1, 2.75)).y > 0.0);
        let ray = |x, y| {
            let unproject = |z| {
                matrices
                    .inverse_view_projection
                    .transform_point3d(Point3::new(x, y, z))
                    .unwrap()
            };
            (unproject(0.0) - unproject(1.0)).normalize()
        };
        assert!((ray(0.0, 0.0) - Vector3::new(0.0, 0.0, -1.0)).length() < 1.0e-6);
        let upper_right = ray(0.5, 0.5);
        assert!(upper_right.x > 0.0 && upper_right.y > 0.0 && upper_right.z < 0.0);
    }

    #[test]
    fn exposure_revision_does_not_invalidate_accumulation() {
        let mut world = WorldState::new(Scene::builtin());
        let initial = world.accumulation_key();
        world
            .set_display_settings(DisplaySettings { exposure_ev: 2.0 })
            .unwrap();
        assert_eq!(world.snapshot().accumulation_key, initial);
        assert_eq!(world.display_revision(), 1);
        world
            .set_camera(Camera {
                near: 0.15,
                ..world.camera()
            })
            .unwrap();
        assert_eq!(world.accumulation_key().scene, initial.scene);
        assert_ne!(world.accumulation_key().camera, initial.camera);
        world
            .set_render_settings(RenderSettings {
                max_path_bounces: 2,
            })
            .unwrap();
        assert_ne!(world.accumulation_key().render, initial.render);
        assert_eq!(world.display_revision(), 1);
    }
}
