use crate::*;

impl Scene {
    pub fn builtin() -> Self {
        let mut scene = Self::default();
        let mesh = scene.add_mesh(cube()).unwrap();
        let neutral = scene
            .add_material(Material {
                base_color: [0.65, 0.68, 0.7, 1.0],
                ..Material::default()
            })
            .unwrap();
        let red = scene
            .add_material(Material {
                base_color: [0.75, 0.14, 0.1, 1.0],
                roughness: 0.3,
                ..Material::default()
            })
            .unwrap();
        let gold = scene
            .add_material(Material {
                base_color: [0.92, 0.58, 0.24, 1.0],
                metallic: 0.8,
                roughness: 0.36,
                ..Material::default()
            })
            .unwrap();
        for (material, scale, position) in [
            (red, [0.65, 0.65, 0.65], [-0.8, 0.65, 0.0]),
            (gold, [-0.45, 0.45, 0.45], [0.7, 0.45, -0.55]),
            (neutral, [3.0, 0.05, 3.0], [0.0, -0.05, 0.0]),
        ] {
            scene
                .add_instance(Instance {
                    mesh,
                    material,
                    transform: Transform3::scale(scale[0], scale[1], scale[2])
                        .then_translate(Vector3::from(position)),
                })
                .unwrap();
        }
        scene
            .add_light(Light::Point {
                position: [-1.5, 2.8, 2.0],
                intensity: [14.0, 12.0, 10.0],
            })
            .unwrap();
        scene
            .add_light(Light::Directional {
                direction: [-1.0, -2.0, -1.0],
                radiance: [0.55, 0.65, 0.85],
            })
            .unwrap();
        scene
            .set_environment(Environment::Constant([0.08, 0.09, 0.12]))
            .unwrap();
        scene
    }
}

fn cube() -> Mesh {
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (normal, tangent) in [
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
        ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0]),
    ] {
        let offset = vertices.len() as u16;
        let u = Vector3::from(tangent);
        let v = Vector3::from(normal).cross(u);
        for (x, y, uv) in [
            (-1.0, -1.0, [0.0, 1.0]),
            (1.0, -1.0, [1.0, 1.0]),
            (1.0, 1.0, [1.0, 0.0]),
            (-1.0, 1.0, [0.0, 0.0]),
        ] {
            vertices.push(Vertex {
                position: (Vector3::from(normal) + u * x + v * y).to_array(),
                normal,
                tangent: [tangent[0], tangent[1], tangent[2], -1.0],
                uv,
            });
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|index| offset + index));
    }
    Mesh {
        vertices: vertices.into(),
        indices: IndexBuffer::U16(indices.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn validates_indexed_meshes_and_transforms_before_mutation() {
        let mut scene = Scene::builtin();
        let (id, mesh) = scene.meshes().next().unwrap();
        let mesh = mesh.clone();
        assert_eq!(std::mem::size_of::<Vertex>(), 48);
        assert_eq!(mesh.triangle_count(), 12);
        let invalid = Mesh {
            indices: IndexBuffer::U32(Arc::from([0, 1, 24])),
            ..mesh.clone()
        };
        assert_eq!(
            scene.set_mesh(id, invalid),
            Err(Error::IndexOutOfBounds(2, 24))
        );
        let mut invalid = mesh.clone();
        Arc::make_mut(&mut invalid.vertices)[0].normal = [0.0; 3];
        assert_eq!(scene.set_mesh(id, invalid), Err(Error::InvalidVertex(0)));
        let mut invalid = mesh.clone();
        Arc::make_mut(&mut invalid.vertices)[2].uv[0] = f32::NAN;
        assert_eq!(scene.set_mesh(id, invalid), Err(Error::InvalidVertex(2)));
        assert!(Arc::ptr_eq(
            &scene.mesh(id).unwrap().vertices,
            &mesh.vertices
        ));
        let (instance_id, instance) = scene
            .instances()
            .next()
            .map(|(id, value)| (id, *value))
            .unwrap();
        for invalid in [
            Transform3::scale(1.0, 0.0, 1.0),
            Transform3::perspective(2.0),
        ] {
            assert!(scene.set_instance_transform(instance_id, invalid).is_err());
            assert_eq!(scene.instance(instance_id), Some(&instance));
        }
    }

    #[test]
    fn references_prevent_removal_and_stale_keys_never_alias_reused_slots() {
        let mut scene = Scene::default();
        let mesh = scene.add_mesh(cube()).unwrap();
        let data = TextureAsset {
            extent: [1, 1],
            format: TextureFormat::Rgba8Srgb,
            pixels: Arc::from([255; 4]),
        };
        let texture = scene.add_texture(data.clone()).unwrap();
        let material = scene
            .add_material(Material {
                base_color_texture: Some(texture),
                ..Material::default()
            })
            .unwrap();
        let instance = Instance {
            mesh,
            material,
            transform: Transform3::identity(),
        };
        let id = scene.add_instance(instance).unwrap();
        assert!(matches!(scene.remove_mesh(mesh), Err(Error::InUse("mesh"))));
        assert_eq!(
            scene.remove_material(material),
            Err(Error::InUse("material"))
        );
        assert!(matches!(
            scene.remove_texture(texture),
            Err(Error::InUse("texture"))
        ));
        scene.remove_instance(id).unwrap();
        assert_ne!(scene.add_instance(instance).unwrap(), id);
        assert_eq!(scene.remove_instance(id), Err(Error::Missing("instance")));

        scene
            .set_environment(Environment::Equirectangular(texture))
            .unwrap();
        scene.set_material(material, Material::default()).unwrap();
        assert!(matches!(
            scene.remove_texture(texture),
            Err(Error::InUse("texture"))
        ));
        scene.set_environment(Environment::default()).unwrap();
        scene.remove_texture(texture).unwrap();
        assert_ne!(scene.add_texture(data).unwrap(), texture);
        assert_eq!(
            scene.set_material(
                material,
                Material {
                    base_color_texture: Some(texture),
                    ..Material::default()
                }
            ),
            Err(Error::Missing("texture"))
        );
        assert_eq!(scene.material(material).unwrap().base_color_texture, None);
    }
}
