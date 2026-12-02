use super::*;

#[derive(Deserialize)]
pub(super) struct StoredScene {
    meshes: SlotMap<MeshId, Asset<Mesh>>,
    textures: SlotMap<TextureAssetId, Asset<TextureAsset>>,
    materials: SlotMap<MaterialId, Asset<Material>>,
    lights: SlotMap<LightId, Light>,
    instances: SlotMap<InstanceId, Instance>,
    environment: Environment,
}

impl TryFrom<StoredScene> for Scene {
    type Error = Error;

    fn try_from(data: StoredScene) -> Result<Self> {
        let mut scene = Self {
            meshes: data.meshes,
            textures: data.textures,
            materials: data.materials,
            lights: data.lights,
            instances: data.instances,
            environment: Environment::default(),
            tracking: Tracking::default(),
        };
        // 引用计数与修订记录属于运行时，从经过校验的句柄重新建立。
        for (_, mesh) in scene.meshes() {
            mesh.validate()?;
        }
        for (_, texture) in scene.textures() {
            texture.validate()?;
        }
        for (_, material) in &scene.materials {
            material.value.validate()?;
            if let Some(id) = material.value.base_color_texture {
                scene
                    .textures
                    .get_mut(id)
                    .ok_or(Error::Missing("texture"))?
                    .references += 1;
            }
        }
        for (_, light) in scene.lights() {
            light.validate()?;
        }
        for (_, instance) in &scene.instances {
            scene.validate_instance(*instance)?;
            scene.meshes[instance.mesh].references += 1;
            scene.materials[instance.material].references += 1;
        }
        scene.set_environment(data.environment)?;
        Ok(scene)
    }
}
