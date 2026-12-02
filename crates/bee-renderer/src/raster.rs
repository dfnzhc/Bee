use crate::gpu_scene::InstanceFrame;
use crate::{
    shaders, Error, ModuleBuildContext, NodeId, PortDesc, PortType, PortValue, PortValues,
    RenderModule, Result,
};
use bee_rg::{BufferAccess, TextureAccess};
use bee_rhi::*;
use bee_scene::AccumulationKey;
use bee_shader::CompiledShader;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RasterBatch {
    pub mesh: u32,
    front_face: FrontFace,
    double_sided: bool,
    instances: Range<u32>,
}

pub(crate) fn raster_batches(instances: &[InstanceFrame]) -> (Vec<u32>, Vec<RasterBatch>) {
    let key = |i: u32| {
        let instance = instances[i as usize];
        (
            if instance.mirrored {
                FrontFace::Clockwise
            } else {
                FrontFace::CounterClockwise
            },
            instance.double_sided,
            instance.mesh,
        )
    };
    let mut order: Vec<_> = (0..instances.len() as u32).collect();
    order.sort_unstable_by_key(|&i| (key(i), i));
    let mut batches = Vec::new();
    let mut start = 0;
    for group in order.chunk_by(|&left, &right| key(left) == key(right)) {
        let (front_face, double_sided, mesh) = key(group[0]);
        let end = start + group.len() as u32;
        batches.push(RasterBatch {
            mesh,
            front_face,
            double_sided,
            instances: start..end,
        });
        start = end;
    }
    (order, batches)
}

#[derive(Clone, Copy)]
struct LastColor {
    key: AccumulationKey,
    extent: [u32; 2],
    slot: u32,
    display_exposure_ev: f32,
}

#[derive(Default)]
pub struct RasterModule {
    last: BTreeMap<NodeId, LastColor>,
    pending: BTreeMap<NodeId, LastColor>,
    compiled: Vec<CompiledShader>,
    pipelines: BTreeMap<(FrontFace, bool), PipelineId>,
    sampler: Option<SamplerId>,
}

impl RasterModule {
    fn pipeline(
        &mut self,
        device: &mut impl Device,
        front_face: FrontFace,
        double_sided: bool,
    ) -> Result<PipelineId> {
        let key = (front_face, double_sided);
        if let Some(&id) = self.pipelines.get(&key) {
            return Ok(id);
        }
        if self.compiled.is_empty() {
            self.compiled = shaders::graphics_shaders("raster.slang")?;
        }
        let id = shaders::graphics(
            device,
            [&self.compiled[0], &self.compiled[1]],
            ColorTarget {
                format: Format::Rgba16Float,
                blend: BlendMode::None,
            },
            Some(DepthState {
                format: Format::D32Float,
                compare: CompareOp::GreaterEqual,
                write: true,
            }),
            if double_sided {
                CullMode::None
            } else {
                CullMode::Back
            },
            front_face,
        )?;
        self.pipelines.insert(key, id);
        Ok(id)
    }
}

impl<D: Device> RenderModule<D> for RasterModule {
    fn inputs(&self) -> &[PortDesc] {
        &[]
    }

    fn outputs(&self) -> &[PortDesc] {
        const OUTPUT: &[PortDesc] = &[PortDesc::required("color", PortType::LinearSceneColor)];
        OUTPUT
    }

    fn record_into_graph(&mut self, ctx: &mut ModuleBuildContext<'_, '_, D>) -> Result<PortValues> {
        let graph = &mut ctx.graph;
        let extent = ctx.frame.extent;
        let desc = shaders::hdr_desc(
            extent,
            Format::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
        );
        let world = ctx.frame.world;
        let slot = ctx.frame.frame_slot;
        let node = ctx.node;
        let history_name = |slot| format!("raster HDR node {} slot {slot}", node.0);
        if !ctx.active {
            let unused = graph.texture("unused raster HDR", desc);
            return Ok(BTreeMap::from([(
                "color".into(),
                PortValue::Texture(unused),
            )]));
        }
        if let Some(&last) = self.last.get(&node) {
            if last.key == world.accumulation_key
                && last.extent == extent
                && last.display_exposure_ev != ctx.display_exposure_ev
            {
                self.pending.insert(
                    node,
                    LastColor {
                        display_exposure_ev: ctx.display_exposure_ev,
                        ..last
                    },
                );
                ctx.work.raster_hdr_slot = Some(last.slot);
                let output = graph.history_texture(history_name(last.slot), desc, false)?;
                return Ok(BTreeMap::from([(
                    "color".into(),
                    PortValue::Texture(output),
                )]));
            }
        }
        let gpu = ctx.frame.gpu_scene.ok_or_else(shaders::needs_gpu_scene)?;
        let output = graph.history_texture(history_name(slot), desc, false)?;
        let depth = graph.texture(
            "raster depth",
            shaders::hdr_desc(
                extent,
                Format::D32Float,
                TextureUsage::DEPTH_STENCIL_ATTACHMENT,
            ),
        );
        let pass = graph.add_pass("raster", QueueType::Graphics, false);
        let clear = [
            gpu.environment[0],
            gpu.environment[1],
            gpu.environment[2],
            1.0,
        ];
        let output = graph.write_texture(
            pass,
            output,
            TextureAccess::ColorAttachment {
                load: LoadOp::Clear(clear),
                blend: false,
            },
        )?;
        let depth = graph.write_texture(
            pass,
            depth,
            TextureAccess::DepthStencilWrite {
                load: false,
                test: true,
            },
        )?;

        let mut draws = Vec::new();
        let mut declared = BTreeSet::new();
        let mut words = Vec::new();
        if !gpu.raster_batches.is_empty() {
            let stage = PipelineStage::VERTEX_SHADER | PipelineStage::FRAGMENT_SHADER;
            gpu.read_shading(graph, pass, stage)?;
            let order = gpu
                .draw_order
                .ok_or_else(|| Error::Invalid("missing raster draw order".into()))?;
            graph.read_buffer(
                pass,
                order.buffer,
                BufferAccess::StorageRead(PipelineStage::VERTEX_SHADER),
            )?;
            let sampler = match self.sampler {
                Some(id) => id,
                None => {
                    let id = shaders::surface_sampler(ctx.device)?;
                    self.sampler = Some(id);
                    id
                }
            };
            let matrices = world.camera.matrices(extent[0] as f32 / extent[1] as f32)?;
            words.extend(shaders::transform_words(matrices.view_projection));
            words.extend(
                world
                    .camera
                    .eye
                    .to_array()
                    .into_iter()
                    .chain([0.0])
                    .map(f32::to_bits),
            );
            words.extend(gpu.environment.into_iter().chain([0.0]).map(f32::to_bits));
            words.extend([
                gpu.instance_table.unwrap().index,
                gpu.material_table.unwrap().index,
                gpu.light_table
                    .map_or(BindlessIndex::INVALID.0, |t| t.index),
                gpu.light_count,
                order.index,
                0,
                ctx.device.sampler_index(sampler)?.0,
                gpu.instance_count,
            ]);
            for batch in gpu.raster_batches.iter() {
                let mesh = gpu.meshes[batch.mesh as usize];
                if declared.insert(batch.mesh) {
                    graph.read_buffer(
                        pass,
                        mesh.vertices,
                        BufferAccess::StorageRead(PipelineStage::VERTEX_SHADER),
                    )?;
                    graph.read_buffer(pass, mesh.indices, BufferAccess::Index)?;
                }
                draws.push((
                    mesh,
                    batch.instances.clone(),
                    self.pipeline(ctx.device, batch.front_face, batch.double_sided)?,
                ));
            }
        }
        ctx.work.raster_draws += draws.len() as u32;
        ctx.work.raster_hdr_slot = Some(slot);
        graph.set_recording(pass, move |encoder, resources| {
            let (color, _) = resources.texture(output)?;
            let (depth, _) = resources.texture(depth)?;
            encoder.begin_rendering(&RenderingInfo {
                area: Rect {
                    origin: [0, 0],
                    extent,
                },
                colors: &[ColorAttachment {
                    texture: color,
                    ops: AttachmentOps {
                        load: LoadOp::Clear(clear),
                        store: StoreOp::Store,
                    },
                }],
                depth_stencil: Some(DepthStencilAttachment {
                    texture: depth,
                    depth: Some(AttachmentOps {
                        load: LoadOp::Clear(0.0),
                        store: StoreOp::Discard,
                    }),
                    stencil: None,
                    read_only: false,
                }),
            })?;
            let mut constants = words.clone();
            for (mesh, instances, pipeline) in &draws {
                constants[29] = resources.buffer_index(mesh.vertices)?.0;
                let push = constants
                    .iter()
                    .flat_map(|word| word.to_le_bytes())
                    .collect::<Vec<_>>();
                encoder.bind_pipeline(*pipeline)?;
                encoder.bind_index_buffer(resources.buffer(mesh.indices)?, mesh.format)?;
                encoder.push_constants(0, &push)?;
                encoder.draw_indexed(0..mesh.index_count, 0, instances.clone())?;
            }
            encoder.end_rendering().map_err(Into::into)
        })?;
        self.pending.insert(
            node,
            LastColor {
                key: world.accumulation_key,
                extent,
                slot,
                display_exposure_ev: ctx.display_exposure_ev,
            },
        );
        Ok(BTreeMap::from([(
            "color".into(),
            PortValue::Texture(output),
        )]))
    }

    fn finish_frame(&mut self, submitted: bool) {
        if submitted {
            self.last.append(&mut self.pending);
        } else {
            self.pending.clear();
        }
    }

    fn close(&mut self, device: &mut D) -> Result<()> {
        for pipeline in std::mem::take(&mut self.pipelines).into_values() {
            device.destroy_pipeline(pipeline)?;
        }
        if let Some(sampler) = self.sampler.take() {
            device.destroy_sampler(sampler)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_meshes_are_grouped_with_compatible_facing() {
        let regular = InstanceFrame {
            mesh: 0,
            material: 0,
            mirrored: false,
            double_sided: false,
        };
        let (order, batches) = raster_batches(&[
            regular,
            InstanceFrame { mesh: 1, ..regular },
            InstanceFrame {
                material: 1,
                ..regular
            },
            InstanceFrame {
                mirrored: true,
                ..regular
            },
            InstanceFrame { mesh: 1, ..regular },
            InstanceFrame {
                double_sided: true,
                ..regular
            },
        ]);
        assert_eq!(order, [0, 2, 1, 4, 5, 3]);
        assert_eq!(
            batches
                .iter()
                .map(|batch| batch.instances.len())
                .collect::<Vec<_>>(),
            [2, 2, 1, 1]
        );
    }
}
