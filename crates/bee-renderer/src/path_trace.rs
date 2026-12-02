use crate::{
    shaders, ModuleBuildContext, NodeId, PortDesc, PortType, PortValue, PortValues, RenderModule,
    Result,
};
use bee_rg::{BufferAccess, TextureAccess};
use bee_rhi::*;
use bee_scene::AccumulationKey;
use bee_shader::EntryPoint;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
struct Accumulation {
    key: AccumulationKey,
    extent: [u32; 2],
    display_exposure_ev: f32,
    samples: u32,
}

#[derive(Default)]
pub struct PathTraceModule {
    last: BTreeMap<NodeId, Accumulation>,
    pending: BTreeMap<NodeId, Accumulation>,
    pipeline: Option<PipelineId>,
    sampler: Option<SamplerId>,
}

impl PathTraceModule {
    fn pipeline(&mut self, device: &mut impl Device) -> Result<PipelineId> {
        if let Some(pipeline) = self.pipeline {
            return Ok(pipeline);
        }
        let shaders = shaders::compile(
            "path_trace.slang",
            &[
                EntryPoint {
                    name: "rayMain",
                    stage: ShaderStage::RayGeneration,
                },
                EntryPoint {
                    name: "missMain",
                    stage: ShaderStage::Miss,
                },
                EntryPoint {
                    name: "shadowMiss",
                    stage: ShaderStage::Miss,
                },
                EntryPoint {
                    name: "hitMain",
                    stage: ShaderStage::ClosestHit,
                },
            ],
        )?;
        let pipeline = unsafe {
            device.create_pipeline(&PipelineDesc::RayTracing(RayTracingPipelineDesc {
                ray_gen: shaders[0].code(),
                miss: &[shaders[1].code(), shaders[2].code()],
                hit_groups: &[HitGroup {
                    closest_hit: Some(shaders[3].code()),
                    any_hit: None,
                    intersection: None,
                }],
                callable: &[],
                max_recursion_depth: 1,
            }))
        }?;
        self.pipeline = Some(pipeline);
        Ok(pipeline)
    }
}

impl<D: Device> RenderModule<D> for PathTraceModule {
    fn inputs(&self) -> &[PortDesc] {
        &[]
    }

    fn outputs(&self) -> &[PortDesc] {
        const OUTPUT: &[PortDesc] = &[PortDesc::required("color", PortType::LinearSceneColor)];
        OUTPUT
    }

    fn record_into_graph(&mut self, ctx: &mut ModuleBuildContext<'_, '_, D>) -> Result<PortValues> {
        let extent = ctx.frame.extent;
        let world = ctx.frame.world;
        let graph = &mut ctx.graph;
        let desc = shaders::hdr_desc(
            extent,
            Format::Rgba32Float,
            TextureUsage::STORAGE | TextureUsage::SAMPLED,
        );
        if !ctx.active {
            let unused = graph.texture("unused path HDR", desc);
            return Ok(BTreeMap::from([(
                "color".into(),
                PortValue::Texture(unused),
            )]));
        }
        let previous = self
            .last
            .get(&ctx.node)
            .copied()
            .filter(|last| last.extent == extent && last.key == world.accumulation_key);
        let skip = previous.is_some_and(|last| {
            last.display_exposure_ev != ctx.display_exposure_ev || last.samples == u32::MAX
        });
        let reset = previous.is_none();
        let samples = previous.map_or(1, |last| if skip { last.samples } else { last.samples + 1 });
        let next = Accumulation {
            key: world.accumulation_key,
            extent,
            display_exposure_ev: ctx.display_exposure_ev,
            samples,
        };
        let history =
            graph.history_texture(format!("path HDR node {}", ctx.node.0), desc, reset)?;
        ctx.work.sample_count = samples;
        let output = if skip {
            history
        } else {
            let gpu = ctx.frame.gpu_scene.ok_or_else(shaders::needs_gpu_scene)?;
            let pass = graph.add_pass("path tracing", QueueType::Graphics, false);
            let ray = PipelineStage::RAY_TRACING_SHADER;
            let output = graph.write_texture(
                pass,
                history,
                if reset {
                    TextureAccess::StorageWrite(ray)
                } else {
                    TextureAccess::StorageReadWrite(ray)
                },
            )?;
            if let Some(build) = gpu.tlas_pass {
                graph.depends_on(pass, build)?;
            }
            gpu.read_shading(graph, pass, ray)?;
            if let Some(table) = gpu.mesh_table {
                graph.read_buffer(pass, table.buffer, BufferAccess::StorageRead(ray))?;
            }
            for mesh in &gpu.meshes {
                graph.read_buffer(pass, mesh.vertices, BufferAccess::StorageRead(ray))?;
                graph.read_buffer(pass, mesh.indices, BufferAccess::StorageRead(ray))?;
            }
            let sampler = match self.sampler {
                Some(id) => id,
                None => {
                    let id = shaders::surface_sampler(ctx.device)?;
                    self.sampler = Some(id);
                    id
                }
            };
            let pipeline = self.pipeline(ctx.device)?;
            let projection = world.camera.matrices(extent[0] as f32 / extent[1] as f32)?;
            let invalid = BindlessIndex::INVALID.0;
            let mut constants: Vec<_> =
                shaders::transform_words(projection.inverse_view_projection).collect();
            constants.extend(gpu.environment.into_iter().chain([0.0]).map(f32::to_bits));
            constants.extend([
                gpu.tlas.unwrap_or(invalid),
                invalid,
                gpu.mesh_table.map_or(invalid, |table| table.index),
                gpu.material_table.map_or(invalid, |table| table.index),
                gpu.instance_table.map_or(invalid, |table| table.index),
                gpu.instance_count,
                gpu.light_table.map_or(invalid, |table| table.index),
                gpu.light_count,
                ctx.device.sampler_index(sampler)?.0,
                samples,
                world.render.max_path_bounces,
                0,
            ]);
            graph.set_recording(pass, move |encoder, resources| {
                let mut constants = constants.clone();
                constants[21] = resources
                    .texture_index(output, BindlessKind::StorageTexture)?
                    .0;
                let push = constants
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>();
                encoder.bind_pipeline(pipeline)?;
                encoder.push_constants(0, &push)?;
                encoder.trace_rays([extent[0], extent[1], 1])?;
                Ok(())
            })?;
            ctx.work.trace_dispatches += 1;
            output
        };
        self.pending.insert(ctx.node, next);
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
        if let Some(pipeline) = self.pipeline.take() {
            device.destroy_pipeline(pipeline)?;
        }
        if let Some(sampler) = self.sampler.take() {
            device.destroy_sampler(sampler)?;
        }
        Ok(())
    }
}
