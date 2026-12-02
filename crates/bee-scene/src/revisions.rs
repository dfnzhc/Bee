use crate::{InstanceId, LightId, MaterialId, MeshId, Scene, TextureAssetId};
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::ops::Bound::{Excluded, Unbounded};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct SceneRevisions {
    pub scene_id: u64,
    pub meshes: u64,
    pub textures: u64,
    pub materials: u64,
    pub lights: u64,
    pub instances: u64,
    pub environment: u64,
}

#[derive(Debug, Default)]
pub struct DirtyScene {
    pub meshes: Vec<MeshId>,
    pub textures: Vec<TextureAssetId>,
    pub materials: Vec<MaterialId>,
    pub lights: Vec<LightId>,
    pub instances: Vec<InstanceId>,
    pub environment: bool,
}

pub(crate) fn advance(counter: &mut u64) {
    *counter = counter.checked_add(1).expect("revision exhausted");
}

#[derive(Debug)]
pub(crate) struct Changes<K> {
    revision: u64,
    floor: u64,
    latest: HashMap<K, u64>,
    ordered: BTreeMap<u64, K>,
}

impl<K: Copy + Eq + Hash> Changes<K> {
    fn new() -> Self {
        Self {
            revision: 0,
            floor: 0,
            latest: HashMap::new(),
            ordered: BTreeMap::new(),
        }
    }

    pub(crate) fn mark(&mut self, id: K) {
        advance(&mut self.revision);
        if let Some(old) = self.latest.insert(id, self.revision) {
            self.ordered.remove(&old);
        }
        self.ordered.insert(self.revision, id);
    }

    fn since(&self, watermark: u64) -> Option<Vec<K>> {
        if !(self.floor..=self.revision).contains(&watermark) {
            return None;
        }
        Some(
            self.ordered
                .range((Excluded(watermark), Unbounded))
                .map(|(_, &id)| id)
                .collect(),
        )
    }

    fn discard_through(&mut self, watermark: u64) {
        self.floor = self.floor.max(watermark.min(self.revision));
        while self
            .ordered
            .first_key_value()
            .is_some_and(|(&revision, _)| revision <= self.floor)
        {
            let (_, id) = self.ordered.pop_first().unwrap();
            self.latest.remove(&id);
        }
    }
}

#[derive(Debug)]
pub(crate) struct Tracking {
    id: u64,
    pub meshes: Changes<MeshId>,
    pub textures: Changes<TextureAssetId>,
    pub materials: Changes<MaterialId>,
    pub lights: Changes<LightId>,
    pub instances: Changes<InstanceId>,
    pub environment: u64,
}

impl Default for Tracking {
    fn default() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            meshes: Changes::new(),
            textures: Changes::new(),
            materials: Changes::new(),
            lights: Changes::new(),
            instances: Changes::new(),
            environment: 0,
        }
    }
}

impl Scene {
    pub fn revisions(&self) -> SceneRevisions {
        let revisions = &self.tracking;
        SceneRevisions {
            scene_id: revisions.id,
            meshes: revisions.meshes.revision,
            textures: revisions.textures.revision,
            materials: revisions.materials.revision,
            lights: revisions.lights.revision,
            instances: revisions.instances.revision,
            environment: revisions.environment,
        }
    }

    /// 删除也作为脏句柄返回。水线来自另一个场景或已过期时，返回 `None`，需全量同步。
    pub fn dirty_since(&self, watermark: SceneRevisions) -> Option<DirtyScene> {
        let tracking = &self.tracking;
        if watermark.scene_id != tracking.id || watermark.environment > tracking.environment {
            return None;
        }
        Some(DirtyScene {
            meshes: tracking.meshes.since(watermark.meshes)?,
            textures: tracking.textures.since(watermark.textures)?,
            materials: tracking.materials.since(watermark.materials)?,
            lights: tracking.lights.since(watermark.lights)?,
            instances: tracking.instances.since(watermark.instances)?,
            environment: tracking.environment != watermark.environment,
        })
    }

    /// 丢弃已消费记录。较慢的消费者若落后于保留水线，需要重新全量同步。
    pub fn discard_changes_through(&mut self, watermark: SceneRevisions) {
        let tracking = &mut self.tracking;
        if watermark.scene_id == tracking.id {
            tracking.meshes.discard_through(watermark.meshes);
            tracking.textures.discard_through(watermark.textures);
            tracking.materials.discard_through(watermark.materials);
            tracking.lights.discard_through(watermark.lights);
            tracking.instances.discard_through(watermark.instances);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Environment, Transform3};
    use std::sync::Arc;

    #[test]
    fn dirty_handles_are_coalesced_and_isolated_by_domain() {
        let mut scene = Scene::builtin();
        let initial = scene.revisions();
        let (id, mesh) = scene.meshes().next().unwrap();
        let vertices = Arc::clone(&mesh.vertices);
        let instance = scene.instances().next().unwrap().0;
        scene
            .set_instance_transform(instance, Transform3::translation(1.0, 0.0, 0.0))
            .unwrap();
        let first_move = scene.revisions();
        scene
            .set_instance_transform(instance, Transform3::translation(2.0, 0.0, 0.0))
            .unwrap();
        assert_eq!(scene.revisions().instances, initial.instances + 2);
        scene.discard_changes_through(first_move);
        let dirty = scene.dirty_since(first_move).unwrap();
        assert_eq!(dirty.instances, [instance]);
        assert!(dirty.meshes.is_empty() && dirty.textures.is_empty());
        assert!(dirty.materials.is_empty() && dirty.lights.is_empty() && !dirty.environment);
        assert!(Arc::ptr_eq(&scene.mesh(id).unwrap().vertices, &vertices));
        assert!(scene.dirty_since(initial).is_none());
        let previous = scene.revisions();
        scene.remove_instance(instance).unwrap();
        scene
            .set_environment(Environment::Constant([0.9; 3]))
            .unwrap();
        let dirty = scene.dirty_since(previous).unwrap();
        assert_eq!(dirty.instances, [instance]);
        assert!(dirty.environment);
        assert!(scene.instance(instance).is_none());
        assert!(Scene::builtin().dirty_since(previous).is_none());
    }
}
