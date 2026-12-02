use super::*;
use egui::vec2;
use bee_scene::{Instance, Material, Mesh, Vertex};

#[test]
fn reverse_z_picks_the_nearest_visible_triangle_in_a_scaled_and_clipped_canvas() {
    let camera = Camera {
        eye: Point3::new(0., 0., 6.),
        target: Point3::origin(),
        near: 1.,
        far: 12.,
        ..Camera::default()
    };
    let bounds = Rect::from_min_size(pos2(87., 129.), vec2(411., 203.));
    let region = CanvasRegion::new(bounds, bounds, 1.25).unwrap();
    assert_eq!(region.extent(), [514, 254]);
    let projection = camera.matrices(region.aspect()).unwrap().view_projection;
    let cursor = region.screen(
        projection
            .transform_point3d(Point3::new(0.72, 0.4, 2.))
            .unwrap(),
    );
    let (near, ray) = region.ray(camera, cursor).unwrap();
    assert!((near.z - 5.).abs() < 1.0e-5);
    assert!((near.z + ray.z + 6.).abs() < 1.0e-5);
    assert!(near.x > 0. && near.y > 0.);

    let mut scene = Scene::default();
    let vertices = [[-0.5, -0.5, 0.], [0.5, -0.5, 0.], [0., 0.6, 0.]].map(|position| Vertex {
        position,
        normal: [0., 0., 1.],
        tangent: [1., 0., 0., 1.],
        uv: [0.; 2],
    });
    let front = scene
        .add_mesh(Mesh {
            vertices: vertices.into(),
            indices: IndexBuffer::U16([0, 1, 2].into()),
        })
        .unwrap();
    let back = scene
        .add_mesh(Mesh {
            vertices: vertices.into(),
            indices: IndexBuffer::U32([2, 1, 0].into()),
        })
        .unwrap();
    let material = scene.add_material(Material::default()).unwrap();
    let back_material = scene.add_material(Material::default()).unwrap();
    let mut add = |mesh, material, z, scale| {
        let distance = (6. - z) / 4.;
        scene
            .add_instance(Instance {
                mesh,
                material,
                transform: Transform3::scale(scale, 0.6, 3.).then_translate(Vector3::new(
                    0.72 * distance,
                    0.4 * distance,
                    z,
                )),
            })
            .unwrap()
    };
    add(front, material, 5.75, 1.);
    let farther = add(front, material, 0., 1.);
    let nearer = add(front, material, 2., -0.8);
    add(front, material, -7., 1.);
    let backside = add(back, back_material, 3., 1.);
    assert_eq!(region.pick(&scene, camera, cursor), Some(nearer));
    assert_eq!(region.pick(&scene, camera, bounds.min), None);
    let clipped = CanvasRegion::new(
        bounds,
        Rect::from_min_size(bounds.min, vec2(200., 203.)),
        1.25,
    )
    .unwrap();
    assert_eq!(clipped.extent(), region.extent());
    assert_eq!(clipped.ray(camera, cursor), Some((near, ray)));
    assert_eq!(clipped.pick(&scene, camera, cursor), None);
    assert!(CanvasRegion::new(bounds, Rect::NOTHING, 1.25).is_none());

    scene.remove_instance(nearer).unwrap();
    assert_eq!(region.pick(&scene, camera, cursor), Some(farther));
    scene
        .set_material(
            back_material,
            Material {
                double_sided: true,
                ..Material::default()
            },
        )
        .unwrap();
    assert_eq!(region.pick(&scene, camera, cursor), Some(backside));
    scene.remove_instance(backside).unwrap();
    scene.remove_instance(farther).unwrap();
    assert_eq!(region.pick(&scene, camera, cursor), None);
}
