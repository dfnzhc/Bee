use crate::{shaders, DisplayTarget, Error, Result};
use bee_rg::{BufferAccess, GraphBuilder, RgBuffer, RgTexture, TextureAccess, TextureState};
use bee_rhi::*;
use bee_shader::{CompiledShader, EntryPoint};
use egui::{
    epaint::Primitive, ClippedPrimitive, ImageData, TextureFilter, TextureOptions, TextureWrapMode,
    TexturesDelta,
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

const SAMPLED: TextureAccess = TextureAccess::Sampled(PipelineStage::FRAGMENT_SHADER);
const ATLAS_STATE: TextureState = TextureState {
    state: ResourceState::new(PipelineStage::FRAGMENT_SHADER, Access::SAMPLED_READ),
    layout: TextureLayout::ShaderReadOnly,
};

/// 一帧的逻辑图元和对应物理呈现区域，逻辑坐标原点为目标左上角。
pub struct UiFrame<'a> {
    pub extent: [u32; 2],
    pub pixels_per_point: f32,
    pub primitives: &'a [ClippedPrimitive],
    pub textures: &'a TexturesDelta,
    pub user_textures: &'a [(u64, RgTexture, SamplerDesc)],
}

#[derive(Clone, Copy)]
struct Atlas {
    id: TextureId,
    desc: TextureDesc,
    sampler: SamplerDesc,
}

struct AtlasUpdate {
    atlases: HashMap<u64, Atlas>,
    created: Vec<TextureId>,
    retired: Vec<TextureId>,
}

#[derive(Default)]
struct FrameBuffers {
    vertex: Option<(BufferId, BufferDesc)>,
    index: Option<(BufferId, BufferDesc)>,
    upload: Option<(BufferId, BufferDesc)>,
}

struct Batch {
    clip: Rect,
    texture: RgTexture,
    sampler_index: u32,
    indices: Range<u32>,
}

#[derive(Default)]
struct Meshes {
    vertices: Vec<u8>,
    indices: Vec<u8>,
    batches: Vec<Batch>,
}

/// 使用线性预乘 Alpha 混合将 egui 网格及渲染图纹理合成至显示目标。
#[derive(Default)]
pub struct UiPass {
    slots: HashMap<u32, FrameBuffers>,
    atlases: HashMap<u64, Atlas>,
    pending: Option<AtlasUpdate>,
    samplers: HashMap<SamplerDesc, SamplerId>,
    compiled: Vec<CompiledShader>,
    pipelines: HashMap<(Format, UiShader), PipelineId>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum UiShader {
    Mesh,
    Decode,
    Encode,
}

impl UiPass {
    /// 记录一次合成。`Clear` 接收线性色，UNORM `Load` 要求目标支持采样。
    /// 执行或丢弃图后，调用 [`Self::finish_frame`] 提交或回滚图集更新。
    pub fn record(
        &mut self,
        device: &mut impl Device,
        graph: &mut GraphBuilder<'_>,
        target: DisplayTarget,
        load: LoadOp<[f32; 4]>,
        frame_slot: u32,
        frame: UiFrame<'_>,
    ) -> Result<RgTexture> {
        if self.pending.is_some() {
            return Err(invalid(
                "finish the recorded UI frame before recording another",
            ));
        }
        let srgb = match target.format {
            Format::Bgra8Srgb | Format::Rgba8Srgb => true,
            Format::Bgra8Unorm | Format::Rgba8Unorm => false,
            _ => return Err(invalid("unsupported UI display format")),
        };
        let UiFrame {
            extent,
            pixels_per_point,
            primitives,
            textures,
            user_textures,
        } = frame;
        if extent.contains(&0) || !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
            return Err(invalid("invalid UI extent or scale"));
        }
        if matches!(load, LoadOp::Discard) {
            return Err(invalid(
                "UI composition requires a clear color or retained background",
            ));
        }

        self.pending = Some(AtlasUpdate {
            atlases: self.atlases.clone(),
            created: Vec::new(),
            retired: Vec::new(),
        });
        let mut imports = HashMap::new();
        if !textures.set.is_empty() || !primitives.is_empty() {
            device.wait_frame_slot(frame_slot)?;
        }
        let update = self.pending.as_mut().unwrap();
        upload_atlases(
            device,
            graph,
            update,
            &mut self.slots.entry(frame_slot).or_default().upload,
            &mut imports,
            textures,
        )?;
        let mut meshes = Meshes::default();
        for primitive in primitives {
            let Some(clip) = scissor(primitive.clip_rect, pixels_per_point, extent) else {
                continue;
            };
            let Primitive::Mesh(mesh) = &primitive.primitive else {
                return Err(invalid(
                    "UI paint callbacks are not portable render graph meshes",
                ));
            };
            if mesh.indices.is_empty() {
                continue;
            }
            let (texture, sampler) = match mesh.texture_id {
                egui::TextureId::Managed(id) => {
                    let atlas = update
                        .atlases
                        .get(&id)
                        .ok_or_else(|| invalid(format!("unknown UI atlas {id}")))?;
                    (
                        import_atlas(graph, &mut imports, *atlas, ATLAS_STATE)?,
                        atlas.sampler,
                    )
                }
                egui::TextureId::User(id) => user_textures
                    .iter()
                    .find(|binding| binding.0 == id)
                    .map(|&(_, texture, sampler)| (texture, sampler))
                    .ok_or_else(|| invalid(format!("unknown UI user texture {id}")))?,
            };
            let id = if let Some(&id) = self.samplers.get(&sampler) {
                id
            } else {
                let id = device.create_sampler(&sampler)?;
                self.samplers.insert(sampler, id);
                id
            };
            meshes.push(mesh, clip, texture, device.sampler_index(id)?.0)?;
        }
        for id in &textures.free {
            if let egui::TextureId::Managed(id) = id {
                if let Some(atlas) = update.atlases.remove(id) {
                    update.retired.push(atlas.id);
                }
            }
        }

        if meshes.batches.is_empty() && matches!(load, LoadOp::Load) {
            return Ok(target.texture);
        }
        let (texture, format) = if srgb {
            (target.texture, target.format)
        } else {
            let format = Format::Rgba16Float;
            let linear = graph.texture(
                "ui linear",
                shaders::hdr_desc(
                    extent,
                    format,
                    TextureUsage::SAMPLED | TextureUsage::COLOR_ATTACHMENT,
                ),
            );
            let linear = if matches!(load, LoadOp::Load) {
                let pipeline = self.pipeline(device, format, UiShader::Decode)?;
                fullscreen(graph, "ui decode", extent, pipeline, target.texture, linear)?
            } else {
                linear
            };
            (linear, format)
        };
        let pipeline = if meshes.batches.is_empty() {
            None
        } else {
            Some(self.pipeline(device, format, UiShader::Mesh)?)
        };
        let linear = meshes.record(
            device,
            graph,
            self.slots.entry(frame_slot).or_default(),
            texture,
            load,
            extent,
            pixels_per_point,
            pipeline,
        )?;
        if srgb {
            Ok(linear)
        } else {
            let pipeline = self.pipeline(device, target.format, UiShader::Encode)?;
            fullscreen(graph, "ui encode", extent, pipeline, linear, target.texture)
        }
    }

    /// 完成图集事务。只有已提交的帧才会释放被替换或在该帧末尾释放的纹理。
    pub fn finish_frame(&mut self, device: &mut impl Device, submitted: bool) -> Result<()> {
        if let Some(update) = self.pending.take() {
            let retired = if submitted {
                self.atlases = update.atlases;
                update.retired
            } else {
                update.created
            };
            for id in retired {
                device.destroy_texture(id)?;
            }
        }
        Ok(())
    }

    pub fn close(mut self, device: &mut impl Device) -> Result<()> {
        self.finish_frame(device, false)?;
        for atlas in self.atlases.into_values() {
            device.destroy_texture(atlas.id)?;
        }
        for slot in self.slots.into_values() {
            for (id, _) in [slot.vertex, slot.index, slot.upload].into_iter().flatten() {
                device.destroy_buffer(id)?;
            }
        }
        for id in self.samplers.into_values() {
            device.destroy_sampler(id)?;
        }
        for id in self.pipelines.into_values() {
            device.destroy_pipeline(id)?;
        }
        Ok(())
    }

    fn pipeline(
        &mut self,
        device: &mut impl Device,
        format: Format,
        shader: UiShader,
    ) -> Result<PipelineId> {
        if let Some(&id) = self.pipelines.get(&(format, shader)) {
            return Ok(id);
        }
        if self.compiled.is_empty() {
            self.compiled = shaders::compile(
                "ui.slang",
                &[
                    EntryPoint {
                        name: "vertexMain",
                        stage: ShaderStage::Vertex,
                    },
                    EntryPoint {
                        name: "fragmentMain",
                        stage: ShaderStage::Fragment,
                    },
                    EntryPoint {
                        name: "fullscreenMain",
                        stage: ShaderStage::Vertex,
                    },
                    EntryPoint {
                        name: "decodeMain",
                        stage: ShaderStage::Fragment,
                    },
                    EntryPoint {
                        name: "encodeMain",
                        stage: ShaderStage::Fragment,
                    },
                ],
            )?;
        }
        let (vertex, fragment, blend) = match shader {
            UiShader::Mesh => (0, 1, BlendMode::Premultiplied),
            UiShader::Decode => (2, 3, BlendMode::None),
            UiShader::Encode => (2, 4, BlendMode::None),
        };
        let id = shaders::graphics(
            device,
            [&self.compiled[vertex], &self.compiled[fragment]],
            ColorTarget { format, blend },
            None,
            CullMode::None,
            FrontFace::CounterClockwise,
        )?;
        self.pipelines.insert((format, shader), id);
        Ok(id)
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

fn sampler(options: TextureOptions) -> SamplerDesc {
    let filter = |mode| match mode {
        TextureFilter::Nearest => Filter::Nearest,
        TextureFilter::Linear => Filter::Linear,
    };
    SamplerDesc {
        min: filter(options.minification),
        mag: filter(options.magnification),
        mip: filter(options.mipmap_mode.unwrap_or(TextureFilter::Nearest)),
        address: [match options.wrap_mode {
            TextureWrapMode::ClampToEdge => AddressMode::ClampToEdge,
            TextureWrapMode::Repeat => AddressMode::Repeat,
            TextureWrapMode::MirroredRepeat => AddressMode::MirroredRepeat,
        }; 3],
    }
}

fn scissor(clip: egui::Rect, scale: f32, extent: [u32; 2]) -> Option<Rect> {
    let convert = |point: egui::Pos2| {
        [
            (point.x * scale).round() as u32,
            (point.y * scale).round() as u32,
        ]
    };
    if clip.min.x.is_nan() || clip.min.y.is_nan() || clip.max.x.is_nan() || clip.max.y.is_nan() {
        return None;
    }
    let origin = convert(clip.min);
    let end = convert(clip.max);
    let extent =
        std::array::from_fn(|axis| end[axis].min(extent[axis]).saturating_sub(origin[axis]));
    (!extent.contains(&0)).then_some(Rect { origin, extent })
}

fn mapped(
    device: &mut impl Device,
    graph: &mut GraphBuilder<'_>,
    slot: &mut Option<(BufferId, BufferDesc)>,
    name: &str,
    usage: BufferUsage,
    bytes: &[u8],
) -> Result<RgBuffer> {
    let size = bytes.len() as u64;
    if slot.is_none_or(|(_, desc)| desc.size < size) {
        let desc = BufferDesc {
            size: size
                .checked_next_power_of_two()
                .ok_or_else(|| invalid("UI buffer capacity overflow"))?,
            location: MemoryLocation::CpuToGpu,
            usage,
        };
        let id = device.create_buffer(&desc)?;
        if let Some((old, _)) = slot.replace((id, desc)) {
            device.destroy_buffer(old)?;
        }
    }
    let (buffer, desc) = slot.unwrap();
    unsafe {
        device.write_buffer(
            BufferSlice {
                buffer,
                offset: 0,
                size,
            },
            bytes,
        )?
    };
    Ok(graph.import_buffer(
        name,
        desc,
        buffer,
        ResourceState::new(PipelineStage::HOST, Access::HOST_WRITE),
    )?)
}

fn import_atlas(
    graph: &mut GraphBuilder<'_>,
    imports: &mut HashMap<TextureId, RgTexture>,
    atlas: Atlas,
    state: TextureState,
) -> Result<RgTexture> {
    if let Some(&texture) = imports.get(&atlas.id) {
        return Ok(texture);
    }
    let texture = graph.import_texture("ui atlas", atlas.desc, atlas.id, state)?;
    imports.insert(atlas.id, texture);
    Ok(texture)
}

fn atlas_pixel(color: egui::Color32) -> [u8; 4] {
    if color.a() == 0 || color.a() == 255 {
        return color.to_array();
    }
    // 硬件在线性空间过滤，需在上传前改用 sRGB 编码的线性预乘值。
    let [r, g, b, _] = egui::Rgba::from(color).to_array();
    let encode = egui::ecolor::gamma_u8_from_linear_f32;
    [encode(r), encode(g), encode(b), color.a()]
}

fn upload_atlases(
    device: &mut impl Device,
    graph: &mut GraphBuilder<'_>,
    update: &mut AtlasUpdate,
    slot: &mut Option<(BufferId, BufferDesc)>,
    imports: &mut HashMap<TextureId, RgTexture>,
    delta: &TexturesDelta,
) -> Result<()> {
    let mut bytes = Vec::new();
    let mut copies = Vec::new();
    let mut entries: Vec<_> = delta.set.iter().collect();
    entries.sort_unstable_by_key(|(id, _)| match id {
        egui::TextureId::Managed(id) | egui::TextureId::User(id) => *id,
    });
    for (id, change) in entries
        .into_iter()
        .flat_map(|(id, changes)| changes.iter().map(move |change| (id, change)))
    {
        let egui::TextureId::Managed(id) = *id else {
            return Err(invalid(
                "UI user textures must be produced by the render graph",
            ));
        };
        let ImageData::Color(image) = &change.image;
        let extent = xy(image.size)?;
        if extent.contains(&0)
            || image.size[0].checked_mul(image.size[1]) != Some(image.pixels.len())
        {
            return Err(invalid("invalid UI atlas size"));
        }
        let sampler = sampler(change.options);
        let (atlas, area, state) = if let Some(pos) = change.pos {
            let atlas = update
                .atlases
                .get_mut(&id)
                .ok_or_else(|| invalid(format!("partial update for unknown UI atlas {id}")))?;
            let area = Rect {
                origin: xy(pos)?,
                extent,
            };
            if !(Rect {
                origin: [0, 0],
                extent: atlas.desc.extent,
            })
            .contains(area)
            {
                return Err(invalid("partial UI atlas update exceeds the image"));
            }
            atlas.sampler = sampler;
            (*atlas, area, ATLAS_STATE)
        } else {
            let desc = shaders::hdr_desc(
                extent,
                Format::Rgba8Srgb,
                TextureUsage::SAMPLED | TextureUsage::COPY_DST,
            );
            let texture = device.create_texture(&desc)?;
            update.created.push(texture);
            let atlas = Atlas {
                id: texture,
                desc,
                sampler,
            };
            if let Some(old) = update.atlases.insert(id, atlas) {
                update.retired.push(old.id);
            }
            (
                atlas,
                Rect {
                    origin: [0, 0],
                    extent,
                },
                TextureState {
                    layout: TextureLayout::Undefined,
                    state: ResourceState::default(),
                },
            )
        };
        import_atlas(graph, imports, atlas, state)?;
        copies.push((
            atlas.id,
            BufferTextureCopy {
                buffer_offset: bytes.len() as u64,
                aspect: TextureAspect::COLOR,
                mip: 0,
                layer: 0,
                area,
            },
        ));
        bytes.extend(image.pixels.iter().copied().flat_map(atlas_pixel));
    }
    if copies.is_empty() {
        return Ok(());
    }

    let staging = mapped(
        device,
        graph,
        slot,
        "ui staging",
        BufferUsage::COPY_SRC,
        &bytes,
    )?;
    let mut changed = HashSet::new();
    // 重叠更新使用旧版到新版的依赖边，保证复制顺序和写后写屏障。
    for (id, copy) in copies {
        let pass = graph.add_pass("ui_upload", QueueType::Graphics, true);
        graph.read_buffer(pass, staging, BufferAccess::CopySource)?;
        let output = graph.write_texture(pass, imports[&id], TextureAccess::CopyDestination)?;
        imports.insert(id, output);
        changed.insert(id);
        graph.set_recording(pass, move |encoder, resources| {
            let source = resources.buffer(staging)?;
            let (target, _) = resources.texture(output)?;
            encoder
                .copy_buffer_to_texture(source.buffer, target, copy)
                .map_err(Into::into)
        })?;
    }
    for id in changed {
        graph.export_texture(imports[&id], ATLAS_STATE)?;
    }
    Ok(())
}

fn xy(value: [usize; 2]) -> Result<[u32; 2]> {
    match value.map(u32::try_from) {
        [Ok(x), Ok(y)] => Ok([x, y]),
        _ => Err(invalid("UI texture dimensions exceed u32")),
    }
}

impl Meshes {
    fn push(
        &mut self,
        mesh: &egui::Mesh,
        clip: Rect,
        texture: RgTexture,
        sampler_index: u32,
    ) -> Result<()> {
        let start = self.indices.len() / 4;
        let base = self.vertices.len() / 20;
        if !mesh.is_valid()
            || mesh.indices.len() % 3 != 0
            || base.saturating_add(mesh.vertices.len()) > u32::MAX as usize / 20
            || start.saturating_add(mesh.indices.len()) > u32::MAX as usize
        {
            return Err(invalid("invalid UI mesh or index range"));
        }
        for vertex in &mesh.vertices {
            self.vertices.extend(
                [vertex.pos.x, vertex.pos.y, vertex.uv.x, vertex.uv.y]
                    .into_iter()
                    .flat_map(f32::to_le_bytes),
            );
            self.vertices.extend(vertex.color.to_array());
        }
        self.indices.extend(
            mesh.indices
                .iter()
                .flat_map(|&index| (index + base as u32).to_le_bytes()),
        );
        self.batches.push(Batch {
            clip,
            texture,
            sampler_index,
            indices: start as u32..(self.indices.len() / 4) as u32,
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        self,
        device: &mut impl Device,
        graph: &mut GraphBuilder<'_>,
        slot: &mut FrameBuffers,
        target: RgTexture,
        load: LoadOp<[f32; 4]>,
        extent: [u32; 2],
        scale: f32,
        pipeline: Option<PipelineId>,
    ) -> Result<RgTexture> {
        let pass = graph.add_pass("ui", QueueType::Graphics, false);
        let output = graph.write_texture(
            pass,
            target,
            TextureAccess::ColorAttachment {
                load,
                blend: pipeline.is_some(),
            },
        )?;
        let buffers = if let Some(pipeline) = pipeline {
            let vertex = mapped(
                device,
                graph,
                &mut slot.vertex,
                "ui vertices",
                BufferUsage::STORAGE,
                &self.vertices,
            )?;
            let index = mapped(
                device,
                graph,
                &mut slot.index,
                "ui indices",
                BufferUsage::INDEX,
                &self.indices,
            )?;
            graph.read_buffer(
                pass,
                vertex,
                BufferAccess::StorageRead(PipelineStage::VERTEX_SHADER),
            )?;
            graph.read_buffer(pass, index, BufferAccess::Index)?;
            let mut unique = HashSet::new();
            for batch in &self.batches {
                if unique.insert(batch.texture) {
                    graph.read_texture(pass, batch.texture, SAMPLED)?;
                }
            }
            Some((vertex, index, pipeline))
        } else {
            None
        };
        let screen = extent.map(|size| (2.0 * (scale / size as f32)).to_bits());
        let batches = self.batches;
        graph.set_recording(pass, move |encoder, resources| {
            let (texture, _) = resources.texture(output)?;
            encoder.begin_rendering(&rendering(extent, &[attachment(texture, load)]))?;
            if let Some((vertex, index, pipeline)) = buffers {
                let vertices = resources.buffer_index(vertex)?.0;
                encoder.bind_pipeline(pipeline)?;
                encoder.bind_index_buffer(resources.buffer(index)?, IndexFormat::Uint32)?;
                for batch in &batches {
                    let texture = resources
                        .texture_index(batch.texture, BindlessKind::SampledTexture)?
                        .0;
                    let push = [texture, batch.sampler_index, vertices, screen[0], screen[1]]
                        .map(u32::to_le_bytes);
                    encoder.push_constants(0, push.as_flattened())?;
                    encoder.set_scissor(batch.clip)?;
                    encoder.draw_indexed(batch.indices.clone(), 0, 0..1)?;
                }
            }
            encoder.end_rendering().map_err(Into::into)
        })?;
        Ok(output)
    }
}

fn fullscreen(
    graph: &mut GraphBuilder<'_>,
    name: &str,
    extent: [u32; 2],
    pipeline: PipelineId,
    input: RgTexture,
    target: RgTexture,
) -> Result<RgTexture> {
    let pass = graph.add_pass(name, QueueType::Graphics, false);
    let load = LoadOp::Discard;
    graph.read_texture(pass, input, SAMPLED)?;
    let output = graph.write_texture(
        pass,
        target,
        TextureAccess::ColorAttachment { load, blend: false },
    )?;
    graph.set_recording(pass, move |encoder, resources| {
        let color = resources
            .texture_index(input, BindlessKind::SampledTexture)?
            .0;
        let (texture, _) = resources.texture(output)?;
        encoder.begin_rendering(&rendering(extent, &[attachment(texture, load)]))?;
        encoder.bind_pipeline(pipeline)?;
        encoder.push_constants(0, &color.to_le_bytes())?;
        encoder.draw(0..3, 0..1)?;
        encoder.end_rendering().map_err(Into::into)
    })?;
    Ok(output)
}

fn rendering(extent: [u32; 2], colors: &[ColorAttachment]) -> RenderingInfo<'_> {
    RenderingInfo {
        area: Rect {
            origin: [0, 0],
            extent,
        },
        colors,
        depth_stencil: None,
    }
}

fn attachment(texture: TextureId, load: LoadOp<[f32; 4]>) -> ColorAttachment {
    ColorAttachment {
        texture,
        ops: AttachmentOps {
            load,
            store: StoreOp::Store,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scissors_round_at_hidpi_and_reject_empty_areas() {
        let rect = egui::Rect::from_min_max(egui::pos2(-1.0, 1.2), egui::pos2(20.0, 3.8));
        assert_eq!(
            scissor(rect, 2.0, [24, 16]),
            Some(Rect {
                origin: [0, 2],
                extent: [24, 6]
            }),
        );
        assert_eq!(
            scissor(rect.translate(egui::vec2(30.0, 0.0)), 2.0, [24, 16]),
            None
        );
    }

    #[test]
    fn atlas_encodes_linear_premultiplication_and_keeps_additive_colors() {
        let half_white = egui::Color32::from_rgba_unmultiplied(255, 255, 255, 128);
        assert_eq!(atlas_pixel(half_white), [188, 188, 188, 128]);
        assert_eq!(
            atlas_pixel(egui::Color32::from_rgb_additive(100, 5, 0)),
            [100, 5, 0, 0]
        );
    }
}
