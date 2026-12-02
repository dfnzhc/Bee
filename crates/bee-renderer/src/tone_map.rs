use crate::{
    shaders, DisplayTarget, Error, ModuleBuildContext, PortDesc, PortType, PortValue, PortValues,
    RenderModule, Result,
};
use bee_rg::TextureAccess;
use bee_rhi::*;
use bee_shader::CompiledShader;
use std::collections::{BTreeMap, HashMap};

#[derive(Default)]
pub struct ToneMapModule {
    compiled: Vec<CompiledShader>,
    pipelines: HashMap<Format, PipelineId>,
}

impl<D: Device> RenderModule<D> for ToneMapModule {
    fn inputs(&self) -> &[PortDesc] {
        const INPUT: &[PortDesc] = &[PortDesc::required("color", PortType::LinearSceneColor)];
        INPUT
    }

    fn outputs(&self) -> &[PortDesc] {
        const OUTPUT: &[PortDesc] = &[PortDesc::required("display", PortType::DisplayColor)];
        OUTPUT
    }

    fn record_into_graph(&mut self, ctx: &mut ModuleBuildContext<'_, '_, D>) -> Result<PortValues> {
        let Some(&PortValue::Texture(input)) = ctx.inputs.get("color") else {
            return Err(Error::Invalid(
                "tone mapping requires a linear color texture".into(),
            ));
        };
        let extent = ctx.frame.extent;
        let graph = &mut ctx.graph;
        let target = ctx.display_target.unwrap_or_else(|| DisplayTarget {
            texture: graph.texture(
                "tone mapped",
                shaders::hdr_desc(
                    extent,
                    Format::Rgba8Srgb,
                    TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
                ),
            ),
            format: Format::Rgba8Srgb,
        });
        if !ctx.active {
            return Ok(BTreeMap::from([(
                "display".into(),
                PortValue::Texture(target.texture),
            )]));
        }
        let pipeline = if let Some(&id) = self.pipelines.get(&target.format) {
            id
        } else {
            if self.compiled.is_empty() {
                self.compiled = shaders::graphics_shaders("tone_map.slang")?;
            }
            let id = shaders::graphics(
                ctx.device,
                [&self.compiled[0], &self.compiled[1]],
                ColorTarget {
                    format: target.format,
                    blend: BlendMode::None,
                },
                None,
                CullMode::None,
                FrontFace::CounterClockwise,
            )?;
            self.pipelines.insert(target.format, id);
            id
        };
        let pass = graph.add_pass("tone mapping", QueueType::Graphics, false);
        graph.read_texture(
            pass,
            input,
            TextureAccess::Sampled(PipelineStage::FRAGMENT_SHADER),
        )?;
        let output = graph.write_texture(
            pass,
            target.texture,
            TextureAccess::ColorAttachment {
                load: LoadOp::Discard,
                blend: false,
            },
        )?;
        let exposure = ctx.params.exposure_or(ctx.frame.world.display.exposure_ev);
        let encode_srgb = matches!(target.format, Format::Rgba8Unorm | Format::Bgra8Unorm) as u32;
        graph.set_recording(pass, move |encoder, resources| {
            let (texture, _) = resources.texture(output)?;
            let hdr = resources
                .texture_index(input, BindlessKind::SampledTexture)?
                .0;
            let push = [hdr, exposure.to_bits(), encode_srgb]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            encoder.begin_rendering(&RenderingInfo {
                area: Rect {
                    origin: [0, 0],
                    extent,
                },
                colors: &[ColorAttachment {
                    texture,
                    ops: AttachmentOps {
                        load: LoadOp::Discard,
                        store: StoreOp::Store,
                    },
                }],
                depth_stencil: None,
            })?;
            encoder.bind_pipeline(pipeline)?;
            encoder.push_constants(0, &push)?;
            encoder.draw(0..3, 0..1)?;
            encoder.end_rendering().map_err(Into::into)
        })?;
        Ok(BTreeMap::from([(
            "display".into(),
            PortValue::Texture(output),
        )]))
    }

    fn close(&mut self, device: &mut D) -> Result<()> {
        for pipeline in self.pipelines.drain().map(|(_, id)| id) {
            device.destroy_pipeline(pipeline)?;
        }
        Ok(())
    }
}
