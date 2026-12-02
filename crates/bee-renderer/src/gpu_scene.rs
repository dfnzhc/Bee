use crate::{
    raster::{raster_batches, RasterBatch},
    Error, Result,
};
use bee_rg::{
    BufferAccess, GraphBuilder, PassId, RgBuffer, RgTexture, TextureAccess, TextureState,
};
use bee_rhi::*;
use bee_scene::{
    DirtyScene, Environment, IndexBuffer, Instance, InstanceId, Light, Mesh, MeshId, Scene,
    SceneRevisions, TextureAssetId, TextureFormat, Transform3,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

mod acceleration;
mod upload;

use acceleration::{Acceleration, AccelerationWork, TlasChange};
use upload::{Buffer, Image, Uploads};

const SCENE_BUFFER_STATE: ResourceState = ResourceState::new(
    PipelineStage::ALL_COMMANDS,
    Access::MEMORY_READ.union(Access::MEMORY_WRITE),
);
const SCENE_TEXTURE_STATE: TextureState = TextureState {
    state: ResourceState::new(PipelineStage::ALL_COMMANDS, Access::SAMPLED_READ),
    layout: TextureLayout::ShaderReadOnly,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneWork {
    pub upload_bytes: u64,
    pub gpu_buffers_created: u32,
    pub meshes_uploaded: u32,
    pub blas_builds: u32,
    pub tlas_builds: u32,
    pub tlas_updates: u32,
    pub instanced_triangles: u64,
}

struct GpuMesh {
    vertices: Buffer,
    indices: Buffer,
    vertex_count: u32,
    index_count: u32,
    format: IndexFormat,
    blas: Option<BlasId>,
}

#[derive(Clone, Copy)]
pub(crate) struct MeshFrame {
    pub vertices: RgBuffer,
    pub indices: RgBuffer,
    pub index_count: u32,
    pub format: IndexFormat,
}

#[derive(Clone, Copy)]
pub(crate) struct InstanceFrame {
    pub mesh: u32,
    pub material: u32,
    pub mirrored: bool,
    pub double_sided: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Table {
    pub buffer: RgBuffer,
    pub index: u32,
}

#[derive(Clone, Copy, Default)]
struct Tables {
    meshes: Option<Buffer>,
    materials: Option<Buffer>,
    lights: Option<Buffer>,
    instances: Option<Buffer>,
    draw_order: Option<Buffer>,
}

pub struct GpuSceneFrame {
    pub work: SceneWork,
    pub instance_count: u32,
    pub light_count: u32,
    pub(crate) meshes: Vec<MeshFrame>,
    pub(crate) textures: Vec<RgTexture>,
    pub(crate) raster_batches: Arc<[RasterBatch]>,
    pub(crate) mesh_table: Option<Table>,
    pub(crate) material_table: Option<Table>,
    pub(crate) light_table: Option<Table>,
    pub(crate) instance_table: Option<Table>,
    pub(crate) draw_order: Option<Table>,
    pub(crate) environment: [f32; 3],
    pub(crate) tlas: Option<u32>,
    pub(crate) tlas_pass: Option<PassId>,
}

#[derive(Default)]
pub struct GpuScene {
    meshes: BTreeMap<MeshId, GpuMesh>,
    textures: BTreeMap<TextureAssetId, Image>,
    tables: Tables,
    material_ids: Vec<bee_scene::MaterialId>,
    instances: Vec<(InstanceId, Instance)>,
    draw_instances: Arc<[InstanceFrame]>,
    raster_batches: Arc<[RasterBatch]>,
    light_count: u32,
    triangles: u64,
    staging: HashMap<u32, Buffer>,
    acceleration: Acceleration,
    revisions: Option<SceneRevisions>,
    pending: Option<SceneRevisions>,
}

impl GpuScene {
    /// 在 Graphics 队列录制场景同步。提交成功后调用 `commit` 推进水线。
    pub fn record(
        &mut self,
        device: &mut impl Device,
        graph: &mut GraphBuilder<'_>,
        scene: &Scene,
        frame_slot: u32,
        trace: bool,
    ) -> Result<GpuSceneFrame> {
        let mut work = SceneWork::default();
        let rt = matches!(
            device.capabilities().ray_tracing,
            RayTracingSupport::Available
        );
        let scene_revisions = scene.revisions();
        let old = self.revisions.take();
        self.pending = None;
        let dirty = old.and_then(|watermark| scene.dirty_since(watermark));
        let full = dirty.is_none();
        let mut dirty = dirty.unwrap_or_else(|| DirtyScene {
            meshes: self
                .meshes
                .keys()
                .copied()
                .chain(scene.meshes().map(|(key, _)| key))
                .collect(),
            textures: self
                .textures
                .keys()
                .copied()
                .chain(scene.textures().map(|(key, _)| key))
                .collect(),
            ..DirtyScene::default()
        });
        let mut uploads = Uploads::default();
        let mesh_keys: Vec<_> = self.meshes.keys().copied().collect();

        for key in dirty.meshes.drain(..).collect::<BTreeSet<_>>() {
            if let Some(previous) = self.meshes.remove(&key) {
                previous.close(device)?;
            }
            if let Some(mesh) = scene.mesh(key).filter(|mesh| !mesh.indices.is_empty()) {
                let geometry = GpuMesh::upload(device, mesh, rt, &mut uploads, &mut work)?;
                self.meshes.insert(key, geometry);
                work.meshes_uploaded += 1;
            }
        }
        let new_mesh_keys: Vec<_> = self.meshes.keys().copied().collect();
        if full || old.is_some_and(|rev| rev.meshes != scene_revisions.meshes) {
            let mut words = Vec::new();
            for mesh in self.meshes.values() {
                words.extend([
                    device.buffer_index(mesh.vertices.id)?.0,
                    device.buffer_index(mesh.indices.id)?.0,
                    matches!(mesh.format, IndexFormat::Uint16) as u32,
                    mesh.index_count / 3,
                ]);
            }
            upload::table(
                device,
                &mut self.tables.meshes,
                &upload::words(words),
                &mut uploads,
                &mut work,
            )?;
            self.acceleration.mark(TlasChange::Build);
        }

        for key in dirty.textures.iter().copied().collect::<BTreeSet<_>>() {
            if let Some(previous) = self.textures.remove(&key) {
                device.destroy_texture(previous.id)?;
            }
            if let Some(texture) = scene.texture(key) {
                let desc = TextureDesc {
                    extent: texture.extent,
                    format: match texture.format {
                        TextureFormat::Rgba8Srgb => Format::Rgba8Srgb,
                        TextureFormat::Rgba8Unorm => Format::Rgba8Unorm,
                        TextureFormat::Rgba32Float => Format::Rgba32Float,
                    },
                    mips: 1,
                    layers: 1,
                    usage: TextureUsage::COPY_DST | TextureUsage::SAMPLED,
                    location: MemoryLocation::GpuOnly,
                };
                let image = Image {
                    id: device.create_texture(&desc)?,
                    desc,
                };
                uploads.texture(image, &texture.pixels);
                self.textures.insert(key, image);
            }
        }

        let materials_changed = full || !dirty.materials.is_empty();
        let mut material_keys_changed = false;
        if materials_changed || !dirty.textures.is_empty() {
            let mut keys = Vec::new();
            let mut data = Vec::new();
            let mut materials = scene.materials().collect::<Vec<_>>();
            materials.sort_unstable_by_key(|&(id, _)| id);
            for (key, material) in materials {
                keys.push(key);
                let texture = match material.base_color_texture {
                    Some(id) => {
                        device.texture_index(self.textures[&id].id, BindlessKind::SampledTexture)?
                    }
                    None => BindlessIndex::INVALID,
                };
                data.extend(upload::words(
                    material
                        .base_color
                        .into_iter()
                        .chain(material.emissive)
                        .chain([material.metallic, material.roughness])
                        .map(f32::to_bits)
                        .chain([texture.0, material.double_sided as u32, 0]),
                ));
            }
            material_keys_changed = keys != self.material_ids;
            self.material_ids = keys;
            upload::table(
                device,
                &mut self.tables.materials,
                &data,
                &mut uploads,
                &mut work,
            )?;
        }
        if full || !dirty.lights.is_empty() {
            let mut lights = Vec::new();
            let mut total = 0.0;
            for (_, light) in scene.lights() {
                let (vector, radiance, kind) = match *light {
                    Light::Point {
                        position,
                        intensity,
                    } => (position, intensity, 0),
                    Light::Directional {
                        direction,
                        radiance,
                    } => (
                        bee_scene::Vector3::from(direction).normalize().to_array(),
                        radiance,
                        1,
                    ),
                    Light::RectArea { .. } => continue,
                };
                let weight = f64::from(radiance[0]) * 0.2126
                    + f64::from(radiance[1]) * 0.7152
                    + f64::from(radiance[2]) * 0.0722;
                total += weight;
                lights.push((vector, radiance, kind, total));
            }
            self.light_count = lights
                .len()
                .try_into()
                .map_err(|_| Error::Invalid("too many lights".into()))?;
            let mut data = Vec::new();
            for (vector, radiance, kind, cumulative) in lights {
                let cdf = if total > 0.0 {
                    (cumulative / total) as f32
                } else {
                    0.0
                };
                data.extend(upload::words(
                    vector
                        .into_iter()
                        .map(f32::to_bits)
                        .chain([kind])
                        .chain(radiance.into_iter().map(f32::to_bits))
                        .chain([cdf.to_bits()]),
                ));
            }
            upload::table(
                device,
                &mut self.tables.lights,
                &data,
                &mut uploads,
                &mut work,
            )?;
        }

        let reconstruct = full
            || material_keys_changed
            || mesh_keys != new_mesh_keys
            || dirty.instances.iter().any(|key| {
                match (
                    self.instances.binary_search_by_key(key, |&(id, _)| id),
                    scene
                        .instance(*key)
                        .filter(|new| self.meshes.contains_key(&new.mesh)),
                ) {
                    (Ok(i), Some(new)) => {
                        let old = self.instances[i].1;
                        old.mesh != new.mesh || old.material != new.material
                    }
                    (Err(_), None) => false,
                    _ => true,
                }
            });
        let mut reorder = reconstruct;
        if reconstruct {
            self.instances = scene
                .instances()
                .filter(|(_, instance)| self.meshes.contains_key(&instance.mesh))
                .map(|(key, value)| (key, *value))
                .collect();
            self.instances.sort_unstable_by_key(|&(id, _)| id);
            let mut data = Vec::new();
            let mut draw_instances = Vec::with_capacity(self.instances.len());
            for &(_, instance) in &self.instances {
                let draw = instance_frame(scene, instance, &new_mesh_keys, &self.material_ids);
                data.extend(instance_data(instance, draw)?);
                draw_instances.push(draw);
            }
            self.draw_instances = draw_instances.into();
            self.acceleration.mark(TlasChange::Build);
            upload::table(
                device,
                &mut self.tables.instances,
                &data,
                &mut uploads,
                &mut work,
            )?;
        } else {
            if materials_changed {
                let draw_instances = Arc::make_mut(&mut self.draw_instances);
                for (draw, &(_, instance)) in draw_instances.iter_mut().zip(&self.instances) {
                    let double_sided = scene.material(instance.material).unwrap().double_sided;
                    if double_sided != draw.double_sided {
                        reorder = true;
                        self.acceleration.mark(TlasChange::Build);
                        draw.double_sided = double_sided;
                    }
                }
            }
            for key in dirty.instances {
                let Ok(i) = self.instances.binary_search_by_key(&key, |&(id, _)| id) else {
                    continue;
                };
                let instance = *scene.instance(key).unwrap();
                if instance.transform == self.instances[i].1.transform {
                    continue;
                }
                self.instances[i].1 = instance;
                let mirrored = instance.transform.determinant() < 0.0;
                if self.draw_instances[i].mirrored != mirrored {
                    reorder = true;
                    Arc::make_mut(&mut self.draw_instances)[i].mirrored = mirrored;
                }
                let data = instance_data(instance, self.draw_instances[i])?;
                uploads.buffer(
                    self.tables.instances.unwrap(),
                    i as u64 * INSTANCE_BYTES,
                    &data,
                );
                self.acceleration.mark_instance(i);
            }
        }
        if reorder {
            let (order, batches) = raster_batches(&self.draw_instances);
            self.raster_batches = batches.into();
            upload::table(
                device,
                &mut self.tables.draw_order,
                &upload::words(order),
                &mut uploads,
                &mut work,
            )?;
        }
        if reconstruct || old.is_some_and(|rev| rev.meshes != scene_revisions.meshes) {
            self.triangles = triangle_count(
                self.instances
                    .iter()
                    .map(|&(_, inst)| self.meshes[&inst.mesh].index_count / 3),
            )?;
        }
        work.instanced_triangles = self.triangles;

        let acceleration = if trace && rt {
            self.acceleration.prepare(
                device,
                &mut self.meshes,
                &self.instances,
                &self.draw_instances,
                &mut uploads,
                &mut work,
            )?
        } else {
            AccelerationWork::default()
        };
        let mut imported =
            uploads.record(device, graph, &mut self.staging, frame_slot, &mut work)?;
        let tlas_pass = acceleration.record(graph, &mut imported)?;
        let meshes = self
            .meshes
            .values()
            .map(|mesh| {
                Ok(MeshFrame {
                    vertices: imported.buffer(graph, mesh.vertices)?,
                    indices: imported.buffer(graph, mesh.indices)?,
                    index_count: mesh.index_count,
                    format: mesh.format,
                })
            })
            .collect::<Result<_>>()?;
        let textures = self
            .textures
            .values()
            .map(|&image| imported.texture(graph, image))
            .collect::<Result<_>>()?;
        let mut table = |buffer: Option<Buffer>| -> Result<Option<Table>> {
            buffer
                .map(|buffer| {
                    Ok(Table {
                        buffer: imported.buffer(graph, buffer)?,
                        index: device.buffer_index(buffer.id)?.0,
                    })
                })
                .transpose()
        };
        let frame = GpuSceneFrame {
            work,
            meshes,
            textures,
            raster_batches: Arc::clone(&self.raster_batches),
            mesh_table: table(self.tables.meshes)?,
            material_table: table(self.tables.materials)?,
            light_table: table(self.tables.lights)?,
            instance_table: table(self.tables.instances)?,
            draw_order: table(self.tables.draw_order)?,
            instance_count: self
                .draw_instances
                .len()
                .try_into()
                .map_err(|_| Error::Invalid("too many instances".into()))?,
            light_count: self.light_count,
            environment: match scene.environment() {
                Environment::Constant(radiance) => radiance,
                Environment::Equirectangular(_) => [0.0; 3],
            },
            tlas: if trace && rt {
                self.acceleration.index(device)?
            } else {
                None
            },
            tlas_pass,
        };
        self.pending = Some(scene_revisions);
        Ok(frame)
    }

    pub fn commit(&mut self) {
        self.revisions = self.pending.take().or(self.revisions);
    }

    pub fn close(self, device: &mut impl Device) -> Result<()> {
        self.acceleration.close(device)?;
        for mesh in self.meshes.into_values() {
            mesh.close(device)?;
        }
        for texture in self.textures.into_values() {
            device.destroy_texture(texture.id)?;
        }
        let Tables {
            meshes,
            materials,
            lights,
            instances,
            draw_order,
        } = self.tables;
        for buffer in [meshes, materials, lights, instances, draw_order]
            .into_iter()
            .flatten()
            .chain(self.staging.into_values())
        {
            device.destroy_buffer(buffer.id)?;
        }
        Ok(())
    }
}

impl GpuSceneFrame {
    pub(crate) fn read_shading(
        &self,
        graph: &mut GraphBuilder<'_>,
        pass: PassId,
        stage: PipelineStage,
    ) -> Result<()> {
        for table in [self.material_table, self.light_table, self.instance_table]
            .into_iter()
            .flatten()
        {
            graph.read_buffer(pass, table.buffer, BufferAccess::StorageRead(stage))?;
        }
        for &texture in &self.textures {
            graph.read_texture(pass, texture, TextureAccess::Sampled(stage))?;
        }
        Ok(())
    }
}

impl GpuMesh {
    fn upload(
        device: &mut impl Device,
        mesh: &Mesh,
        rt: bool,
        uploads: &mut Uploads,
        work: &mut SceneWork,
    ) -> Result<Self> {
        let vertices = upload::words(mesh.vertices.iter().flat_map(|v| {
            v.position
                .into_iter()
                .chain(v.normal)
                .chain(v.tangent)
                .chain(v.uv)
                .map(f32::to_bits)
        }));
        let (mut indices, format) = match &mesh.indices {
            IndexBuffer::U16(values) => (
                values
                    .iter()
                    .flat_map(|i| i.to_le_bytes())
                    .collect::<Vec<u8>>(),
                IndexFormat::Uint16,
            ),
            IndexBuffer::U32(values) => {
                (upload::words(values.iter().copied()), IndexFormat::Uint32)
            }
        };
        indices.resize((indices.len() + 3) & !3, 0);
        let mut usage = BufferUsage::COPY_DST | BufferUsage::STORAGE;
        if rt {
            usage |= BufferUsage::ACCELERATION_INPUT;
        }
        let vertex_buffer = Buffer::new(
            device,
            vertices.len() as u64,
            usage,
            MemoryLocation::GpuOnly,
            work,
        )?;
        let index_buffer = match Buffer::new(
            device,
            indices.len() as u64,
            usage | BufferUsage::INDEX,
            MemoryLocation::GpuOnly,
            work,
        ) {
            Ok(buffer) => buffer,
            Err(error) => {
                device.destroy_buffer(vertex_buffer.id)?;
                return Err(error);
            }
        };
        uploads.buffer(vertex_buffer, 0, &vertices);
        uploads.buffer(index_buffer, 0, &indices);
        Ok(Self {
            vertices: vertex_buffer,
            indices: index_buffer,
            vertex_count: mesh.vertices.len() as u32,
            index_count: mesh.indices.len() as u32,
            format,
            blas: None,
        })
    }

    fn close(self, device: &mut impl Device) -> Result<()> {
        if let Some(blas) = self.blas {
            device.destroy_blas(blas)?;
        }
        device.destroy_buffer(self.vertices.id)?;
        device.destroy_buffer(self.indices.id)?;
        Ok(())
    }

    fn triangles(&self) -> BlasTriangles {
        BlasTriangles {
            vertices: self.vertices.slice(),
            vertex_stride: 48,
            vertex_count: self.vertex_count,
            indices: Some((self.indices.slice(), self.format)),
            triangle_count: self.index_count / 3,
            opaque: true,
        }
    }
}

fn instance_frame(
    scene: &Scene,
    instance: Instance,
    meshes: &[MeshId],
    materials: &[bee_scene::MaterialId],
) -> InstanceFrame {
    InstanceFrame {
        mesh: meshes.binary_search(&instance.mesh).unwrap() as u32,
        material: materials.binary_search(&instance.material).unwrap() as u32,
        mirrored: instance.transform.determinant() < 0.0,
        double_sided: scene.material(instance.material).unwrap().double_sided,
    }
}

const INSTANCE_BYTES: u64 = 112;

fn affine_rows(matrix: Transform3) -> [[f32; 4]; 3] {
    [
        [matrix.m11, matrix.m21, matrix.m31, matrix.m41],
        [matrix.m12, matrix.m22, matrix.m32, matrix.m42],
        [matrix.m13, matrix.m23, matrix.m33, matrix.m43],
    ]
}

fn instance_data(instance: Instance, frame: InstanceFrame) -> Result<Vec<u8>> {
    let inverse = instance.inverse_transform()?;
    let normal = [
        [inverse.m11, inverse.m12, inverse.m13, 0.0],
        [inverse.m21, inverse.m22, inverse.m23, 0.0],
        [inverse.m31, inverse.m32, inverse.m33, 0.0],
    ];
    let data = upload::words(
        affine_rows(instance.transform)
            .into_iter()
            .chain(normal)
            .flatten()
            .map(f32::to_bits)
            .chain([frame.mesh, frame.material, 0, 0]),
    );
    debug_assert_eq!(data.len() as u64, INSTANCE_BYTES);
    Ok(data)
}

fn triangle_count(counts: impl IntoIterator<Item = u32>) -> Result<u64> {
    counts.into_iter().try_fold(0u64, |total, triangles| {
        total
            .checked_add(u64::from(triangles))
            .ok_or_else(|| Error::Invalid("instanced triangle count exceeds u64".into()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instanced_triangle_count_keeps_over_u32() {
        assert_eq!(triangle_count([1_500_000_000; 5]).unwrap(), 7_500_000_000);
    }
}
