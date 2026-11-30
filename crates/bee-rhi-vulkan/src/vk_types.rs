use ash::vk;
use bee_rhi::*;

pub(crate) fn format(value: Format) -> vk::Format {
    match value {
        Format::R8Unorm => vk::Format::R8_UNORM,
        Format::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
        Format::Rgba8Srgb => vk::Format::R8G8B8A8_SRGB,
        Format::Bgra8Unorm => vk::Format::B8G8R8A8_UNORM,
        Format::Bgra8Srgb => vk::Format::B8G8R8A8_SRGB,
        Format::Rgba16Float => vk::Format::R16G16B16A16_SFLOAT,
        Format::R32Float => vk::Format::R32_SFLOAT,
        Format::Rgb32Float => vk::Format::R32G32B32_SFLOAT,
        Format::Rgba32Float => vk::Format::R32G32B32A32_SFLOAT,
        Format::D32Float => vk::Format::D32_SFLOAT,
        Format::D24UnormS8Uint => vk::Format::D24_UNORM_S8_UINT,
    }
}

pub(crate) fn format_aspects(value: Format) -> TextureAspect {
    match value {
        Format::D32Float => TextureAspect::DEPTH,
        Format::D24UnormS8Uint => TextureAspect::DEPTH | TextureAspect::STENCIL,
        _ => TextureAspect::COLOR,
    }
}

pub(crate) fn aspect(value: TextureAspect) -> vk::ImageAspectFlags {
    vk::ImageAspectFlags::from_raw(u32::from(value.bits()))
}

pub(crate) fn layout(value: TextureLayout) -> vk::ImageLayout {
    match value {
        TextureLayout::Undefined => vk::ImageLayout::UNDEFINED,
        TextureLayout::General => vk::ImageLayout::GENERAL,
        TextureLayout::CopySource => vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        TextureLayout::CopyDestination => vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        TextureLayout::ShaderReadOnly => vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        TextureLayout::ColorAttachment => vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        TextureLayout::DepthStencilAttachment => vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
        TextureLayout::DepthStencilReadOnly => vk::ImageLayout::DEPTH_STENCIL_READ_ONLY_OPTIMAL,
        TextureLayout::Present => vk::ImageLayout::PRESENT_SRC_KHR,
    }
}

macro_rules! flags {
    ($value:expr, $source:ident => $target:ident; $($src:ident => $dst:ident),+ $(,)?) => {{
        let mut result = vk::$target::empty();
        $(if $value.contains($source::$src) { result |= vk::$target::$dst; })+
        result
    }};
}

pub(crate) fn buffer_usage(value: BufferUsage) -> vk::BufferUsageFlags {
    let mut usage = flags!(value, BufferUsage => BufferUsageFlags;
        COPY_SRC => TRANSFER_SRC, COPY_DST => TRANSFER_DST, STORAGE => STORAGE_BUFFER,
        INDEX => INDEX_BUFFER, INDIRECT => INDIRECT_BUFFER,
        ACCELERATION_INPUT => ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR,
        ACCELERATION_SCRATCH => STORAGE_BUFFER,
    );
    if value.intersects(BufferUsage::ACCELERATION_INPUT | BufferUsage::ACCELERATION_SCRATCH) {
        usage |= vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS;
    }
    usage
}

pub(crate) fn texture_usage(value: TextureUsage) -> vk::ImageUsageFlags {
    flags!(value, TextureUsage => ImageUsageFlags;
        COPY_SRC => TRANSFER_SRC, COPY_DST => TRANSFER_DST, SAMPLED => SAMPLED,
        STORAGE => STORAGE, COLOR_ATTACHMENT => COLOR_ATTACHMENT,
        DEPTH_STENCIL_ATTACHMENT => DEPTH_STENCIL_ATTACHMENT,
    )
}

pub(crate) fn stages(value: PipelineStage, ray: bool) -> vk::PipelineStageFlags2 {
    let mut stages = flags!(value, PipelineStage => PipelineStageFlags2;
        COPY => COPY, DRAW_INDIRECT => DRAW_INDIRECT, INDEX_INPUT => INDEX_INPUT,
        VERTEX_SHADER => VERTEX_SHADER, FRAGMENT_SHADER => FRAGMENT_SHADER,
        EARLY_DEPTH_STENCIL => EARLY_FRAGMENT_TESTS, LATE_DEPTH_STENCIL => LATE_FRAGMENT_TESTS,
        COLOR_OUTPUT => COLOR_ATTACHMENT_OUTPUT, COMPUTE_SHADER => COMPUTE_SHADER,
        HOST => HOST, ALL_COMMANDS => ALL_COMMANDS,
    );
    if ray {
        stages |= flags!(value, PipelineStage => PipelineStageFlags2;
            ACCELERATION_BUILD => ACCELERATION_STRUCTURE_BUILD_KHR,
            RAY_TRACING_SHADER => RAY_TRACING_SHADER_KHR,
        );
    }
    stages
}

pub(crate) fn access(value: Access) -> vk::AccessFlags2 {
    flags!(value, Access => AccessFlags2;
        COPY_READ => TRANSFER_READ, COPY_WRITE => TRANSFER_WRITE,
        INDIRECT_READ => INDIRECT_COMMAND_READ, INDEX_READ => INDEX_READ,
        SAMPLED_READ => SHADER_SAMPLED_READ, STORAGE_READ => SHADER_STORAGE_READ,
        STORAGE_WRITE => SHADER_STORAGE_WRITE, COLOR_READ => COLOR_ATTACHMENT_READ,
        COLOR_WRITE => COLOR_ATTACHMENT_WRITE, DEPTH_STENCIL_READ => DEPTH_STENCIL_ATTACHMENT_READ,
        DEPTH_STENCIL_WRITE => DEPTH_STENCIL_ATTACHMENT_WRITE,
        ACCELERATION_READ => ACCELERATION_STRUCTURE_READ_KHR,
        ACCELERATION_WRITE => ACCELERATION_STRUCTURE_WRITE_KHR,
        HOST_READ => HOST_READ, HOST_WRITE => HOST_WRITE, MEMORY_READ => MEMORY_READ,
        MEMORY_WRITE => MEMORY_WRITE, SHADER_READ => SHADER_READ,
    )
}
