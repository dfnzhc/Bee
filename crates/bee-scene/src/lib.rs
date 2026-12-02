//! 后端无关的场景与资产模型。

mod assets;
mod builtin;
mod revisions;
mod storage;
mod world;

pub use assets::*;
use revisions::Tracking;
pub use revisions::{DirtyScene, SceneRevisions};
use serde::{Deserialize, Serialize};
use slotmap::{new_key_type, Key, SlotMap};
pub use world::*;

new_key_type! {
    pub struct MeshId;
    pub struct MaterialId;
    pub struct TextureAssetId;
    pub struct LightId;
    pub struct InstanceId;
}

pub type Point3 = euclid::default::Point3D<f32>;
pub type Vector3 = euclid::default::Vector3D<f32>;
pub type Transform3 = euclid::default::Transform3D<f32>;
pub type Angle = euclid::Angle<f32>;
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("invalid vertex at {0}")]
    InvalidVertex(usize),
    #[error("mesh index at {0} references vertex {1} outside the vertex buffer")]
    IndexOutOfBounds(usize, u32),
    #[error("unknown or stale {0} handle")]
    Missing(&'static str),
    #[error("{0} is still referenced")]
    InUse(&'static str),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(transparent)]
struct Asset<T> {
    value: T,
    #[serde(skip)]
    references: usize,
}

impl<T> Asset<T> {
    fn new(value: T) -> Self {
        Self {
            value,
            references: 0,
        }
    }
}

fn remove_asset<K: Key, T>(
    assets: &mut SlotMap<K, Asset<T>>,
    id: K,
    kind: &'static str,
) -> Result<T> {
    if assets.get(id).ok_or(Error::Missing(kind))?.references != 0 {
        return Err(Error::InUse(kind));
    }
    Ok(assets.remove(id).unwrap().value)
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(try_from = "storage::StoredScene")]
pub struct Scene {
    meshes: SlotMap<MeshId, Asset<Mesh>>,
    textures: SlotMap<TextureAssetId, Asset<TextureAsset>>,
    materials: SlotMap<MaterialId, Asset<Material>>,
    lights: SlotMap<LightId, Light>,
    instances: SlotMap<InstanceId, Instance>,
    environment: Environment,
    #[serde(skip)]
    tracking: Tracking,
}

impl Clone for Scene {
    fn clone(&self) -> Self {
        Self {
            meshes: self.meshes.clone(),
            textures: self.textures.clone(),
            materials: self.materials.clone(),
            lights: self.lights.clone(),
            instances: self.instances.clone(),
            environment: self.environment,
            tracking: Tracking::default(),
        }
    }
}

impl Scene {
    pub fn mesh(&self, id: MeshId) -> Option<&Mesh> {
        self.meshes.get(id).map(|asset| &asset.value)
    }

    pub fn meshes(&self) -> impl Iterator<Item = (MeshId, &Mesh)> {
        self.meshes.iter().map(|(id, asset)| (id, &asset.value))
    }

    pub fn add_mesh(&mut self, mesh: Mesh) -> Result<MeshId> {
        mesh.validate()?;
        let id = self.meshes.insert(Asset::new(mesh));
        self.tracking.meshes.mark(id);
        Ok(id)
    }

    pub fn set_mesh(&mut self, id: MeshId, mesh: Mesh) -> Result<()> {
        mesh.validate()?;
        self.meshes.get_mut(id).ok_or(Error::Missing("mesh"))?.value = mesh;
        self.tracking.meshes.mark(id);
        Ok(())
    }

    pub fn remove_mesh(&mut self, id: MeshId) -> Result<Mesh> {
        let mesh = remove_asset(&mut self.meshes, id, "mesh")?;
        self.tracking.meshes.mark(id);
        Ok(mesh)
    }

    pub fn texture(&self, id: TextureAssetId) -> Option<&TextureAsset> {
        self.textures.get(id).map(|asset| &asset.value)
    }

    pub fn textures(&self) -> impl Iterator<Item = (TextureAssetId, &TextureAsset)> {
        self.textures.iter().map(|(id, asset)| (id, &asset.value))
    }

    pub fn add_texture(&mut self, texture: TextureAsset) -> Result<TextureAssetId> {
        texture.validate()?;
        let id = self.textures.insert(Asset::new(texture));
        self.tracking.textures.mark(id);
        Ok(id)
    }

    pub fn set_texture(&mut self, id: TextureAssetId, texture: TextureAsset) -> Result<()> {
        texture.validate()?;
        self.textures
            .get_mut(id)
            .ok_or(Error::Missing("texture"))?
            .value = texture;
        self.tracking.textures.mark(id);
        Ok(())
    }

    pub fn remove_texture(&mut self, id: TextureAssetId) -> Result<TextureAsset> {
        let texture = remove_asset(&mut self.textures, id, "texture")?;
        self.tracking.textures.mark(id);
        Ok(texture)
    }

    pub fn material(&self, id: MaterialId) -> Option<&Material> {
        self.materials.get(id).map(|asset| &asset.value)
    }

    pub fn materials(&self) -> impl Iterator<Item = (MaterialId, &Material)> {
        self.materials.iter().map(|(id, asset)| (id, &asset.value))
    }

    pub fn add_material(&mut self, material: Material) -> Result<MaterialId> {
        material.validate()?;
        self.replace_texture_ref(None, material.base_color_texture)?;
        let id = self.materials.insert(Asset::new(material));
        self.tracking.materials.mark(id);
        Ok(id)
    }

    pub fn set_material(&mut self, id: MaterialId, material: Material) -> Result<()> {
        material.validate()?;
        let old = *self.material(id).ok_or(Error::Missing("material"))?;
        if old != material {
            self.replace_texture_ref(old.base_color_texture, material.base_color_texture)?;
            self.materials[id].value = material;
            self.tracking.materials.mark(id);
        }
        Ok(())
    }

    pub fn remove_material(&mut self, id: MaterialId) -> Result<Material> {
        let material = remove_asset(&mut self.materials, id, "material")?;
        if let Some(texture) = material.base_color_texture {
            self.textures[texture].references -= 1;
        }
        self.tracking.materials.mark(id);
        Ok(material)
    }

    pub fn light(&self, id: LightId) -> Option<&Light> {
        self.lights.get(id)
    }

    pub fn lights(&self) -> impl Iterator<Item = (LightId, &Light)> {
        self.lights.iter()
    }

    pub fn add_light(&mut self, light: Light) -> Result<LightId> {
        light.validate()?;
        let id = self.lights.insert(light);
        self.tracking.lights.mark(id);
        Ok(id)
    }

    pub fn set_light(&mut self, id: LightId, light: Light) -> Result<()> {
        light.validate()?;
        let previous = self.lights.get_mut(id).ok_or(Error::Missing("light"))?;
        if *previous != light {
            *previous = light;
            self.tracking.lights.mark(id);
        }
        Ok(())
    }

    pub fn remove_light(&mut self, id: LightId) -> Result<Light> {
        let light = self.lights.remove(id).ok_or(Error::Missing("light"))?;
        self.tracking.lights.mark(id);
        Ok(light)
    }

    pub fn instance(&self, id: InstanceId) -> Option<&Instance> {
        self.instances.get(id)
    }

    pub fn instances(&self) -> impl Iterator<Item = (InstanceId, &Instance)> {
        self.instances.iter()
    }

    pub fn add_instance(&mut self, instance: Instance) -> Result<InstanceId> {
        self.validate_instance(instance)?;
        self.meshes[instance.mesh].references += 1;
        self.materials[instance.material].references += 1;
        let id = self.instances.insert(instance);
        self.tracking.instances.mark(id);
        Ok(id)
    }

    pub fn set_instance(&mut self, id: InstanceId, instance: Instance) -> Result<()> {
        let previous = *self.instance(id).ok_or(Error::Missing("instance"))?;
        self.validate_instance(instance)?;
        if previous.mesh != instance.mesh {
            self.meshes[previous.mesh].references -= 1;
            self.meshes[instance.mesh].references += 1;
        }
        if previous.material != instance.material {
            self.materials[previous.material].references -= 1;
            self.materials[instance.material].references += 1;
        }
        if previous != instance {
            self.instances[id] = instance;
            self.tracking.instances.mark(id);
        }
        Ok(())
    }

    pub fn set_instance_transform(&mut self, id: InstanceId, transform: Transform3) -> Result<()> {
        let instance = self
            .instances
            .get_mut(id)
            .ok_or(Error::Missing("instance"))?;
        if instance.transform != transform {
            inverse_instance_transform(transform)?;
            instance.transform = transform;
            self.tracking.instances.mark(id);
        }
        Ok(())
    }

    pub fn remove_instance(&mut self, id: InstanceId) -> Result<Instance> {
        let instance = self
            .instances
            .remove(id)
            .ok_or(Error::Missing("instance"))?;
        self.meshes[instance.mesh].references -= 1;
        self.materials[instance.material].references -= 1;
        self.tracking.instances.mark(id);
        Ok(instance)
    }

    pub fn environment(&self) -> Environment {
        self.environment
    }

    pub fn set_environment(&mut self, environment: Environment) -> Result<()> {
        if let Environment::Constant(radiance) = environment {
            check_radiance(radiance)?;
        }
        if self.environment != environment {
            self.replace_texture_ref(self.environment.texture(), environment.texture())?;
            self.environment = environment;
            revisions::advance(&mut self.tracking.environment);
        }
        Ok(())
    }

    fn replace_texture_ref(
        &mut self,
        previous: Option<TextureAssetId>,
        next: Option<TextureAssetId>,
    ) -> Result<()> {
        if previous == next {
            return Ok(());
        }
        if let Some(id) = next {
            self.textures
                .get_mut(id)
                .ok_or(Error::Missing("texture"))?
                .references += 1;
        }
        if let Some(id) = previous {
            self.textures[id].references -= 1;
        }
        Ok(())
    }

    fn validate_instance(&self, instance: Instance) -> Result<()> {
        self.mesh(instance.mesh).ok_or(Error::Missing("mesh"))?;
        self.material(instance.material)
            .ok_or(Error::Missing("material"))?;
        instance.inverse_transform()?;
        Ok(())
    }
}
