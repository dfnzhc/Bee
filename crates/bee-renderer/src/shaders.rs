use crate::{Error, Result};
use bee_rhi::*;
use bee_shader::{CompiledShader, EntryPoint, ShaderCompileRequest, ShaderCompiler, SlangCompiler};
use std::path::Path;

pub(crate) fn compile(file: &str, entries: &[EntryPoint<'_>]) -> Result<Vec<CompiledShader>> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("shaders")
        .join(file);
    Ok(SlangCompiler::default().compile(&ShaderCompileRequest::new(&source, entries))?)
}

pub(crate) fn graphics(
    device: &mut impl Device,
    shaders: &[CompiledShader],
    format: Format,
    depth: Option<DepthState>,
    cull_mode: CullMode,
    front_face: FrontFace,
) -> Result<PipelineId> {
    Ok(unsafe {
        device.create_pipeline(&PipelineDesc::Graphics(GraphicsPipelineDesc {
            vertex: shaders[0].code(),
            fragment: shaders[1].code(),
            colors: &[ColorTarget {
                format,
                blend: BlendMode::None,
            }],
            depth,
            cull_mode,
            front_face,
        }))
    }?)
}

pub(crate) fn graphics_shaders(file: &str) -> Result<Vec<CompiledShader>> {
    compile(
        file,
        &[
            EntryPoint {
                name: "vertexMain",
                stage: ShaderStage::Vertex,
            },
            EntryPoint {
                name: "fragmentMain",
                stage: ShaderStage::Fragment,
            },
        ],
    )
}

pub(crate) fn surface_sampler(device: &mut impl Device) -> Result<SamplerId> {
    Ok(device.create_sampler(&SamplerDesc {
        min: Filter::Linear,
        mag: Filter::Linear,
        mip: Filter::Nearest,
        address: [AddressMode::Repeat; 3],
    })?)
}

pub(crate) fn hdr_desc(extent: [u32; 2], format: Format, usage: TextureUsage) -> TextureDesc {
    TextureDesc {
        extent,
        mips: 1,
        layers: 1,
        format,
        usage,
        location: MemoryLocation::GpuOnly,
    }
}

pub(crate) fn needs_gpu_scene() -> Error {
    Error::Invalid("scene render modules require a synchronized GPU scene".into())
}

pub(crate) fn transform_words(matrix: bee_scene::Transform3) -> impl Iterator<Item = u32> {
    // 每个着色器向量与原坐标点积，得到一个变换后的分量。
    [
        matrix.m11, matrix.m21, matrix.m31, matrix.m41, matrix.m12, matrix.m22, matrix.m32,
        matrix.m42, matrix.m13, matrix.m23, matrix.m33, matrix.m43, matrix.m14, matrix.m24,
        matrix.m34, matrix.m44,
    ]
    .into_iter()
    .map(f32::to_bits)
}
