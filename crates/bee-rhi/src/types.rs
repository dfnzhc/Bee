use bitflags::bitflags;

macro_rules! handles {
    ($($name:ident),+ $(,)?) => {$(
        #[repr(C)]
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
        pub struct $name {
            index: u32,
            generation: u32,
        }

        impl $name {
            pub const fn from_parts(index: u32, generation: u32) -> Self {
                Self { index, generation }
            }

            pub const fn parts(self) -> (u32, u32) {
                (self.index, self.generation)
            }
        }
    )+};
}

handles!(
    BufferId,
    TextureId,
    SamplerId,
    PipelineId,
    HeapId,
    BlasId,
    TlasId,
    TimelineId,
    QueryPoolId,
);

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct BindlessIndex(pub u32);

impl BindlessIndex {
    pub const INVALID: Self = Self(u32::MAX);
}

pub const PUSH_CONSTANT_BYTES: u32 = 128;

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum BindlessKind {
    Buffer = 0,
    SampledTexture = 1,
    StorageTexture = 2,
    Sampler = 3,
    AccelerationStructure = 4,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Format {
    R8Unorm,
    Rgba8Unorm,
    Rgba8Srgb,
    Bgra8Unorm,
    Bgra8Srgb,
    Rgba16Float,
    R32Float,
    Rgb32Float,
    Rgba32Float,
    D32Float,
    D24UnormS8Uint,
}

bitflags! {
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
    pub struct BufferUsage: u32 {
        const COPY_SRC = 1 << 0;
        const COPY_DST = 1 << 1;
        const STORAGE = 1 << 2;
        const INDEX = 1 << 3;
        const INDIRECT = 1 << 4;
        const ACCELERATION_INPUT = 1 << 5;
        const ACCELERATION_SCRATCH = 1 << 6;
    }

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
    pub struct TextureUsage: u32 {
        const COPY_SRC = 1 << 0;
        const COPY_DST = 1 << 1;
        const SAMPLED = 1 << 2;
        const STORAGE = 1 << 3;
        const COLOR_ATTACHMENT = 1 << 4;
        const DEPTH_STENCIL_ATTACHMENT = 1 << 5;
    }

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
    pub struct PipelineStage: u32 {
        const COPY = 1 << 0;
        const DRAW_INDIRECT = 1 << 1;
        const INDEX_INPUT = 1 << 2;
        const VERTEX_SHADER = 1 << 3;
        const FRAGMENT_SHADER = 1 << 4;
        const EARLY_DEPTH_STENCIL = 1 << 5;
        const LATE_DEPTH_STENCIL = 1 << 6;
        const COLOR_OUTPUT = 1 << 7;
        const COMPUTE_SHADER = 1 << 8;
        const ACCELERATION_BUILD = 1 << 9;
        const RAY_TRACING_SHADER = 1 << 10;
        const HOST = 1 << 11;
        const ALL_COMMANDS = 1 << 12;
        const ALL_SHADERS = Self::VERTEX_SHADER.bits() | Self::FRAGMENT_SHADER.bits()
            | Self::COMPUTE_SHADER.bits() | Self::RAY_TRACING_SHADER.bits();
    }

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
    pub struct Access: u32 {
        const COPY_READ = 1 << 0;
        const COPY_WRITE = 1 << 1;
        const INDIRECT_READ = 1 << 2;
        const INDEX_READ = 1 << 3;
        const SAMPLED_READ = 1 << 4;
        const STORAGE_READ = 1 << 5;
        const STORAGE_WRITE = 1 << 6;
        const COLOR_READ = 1 << 7;
        const COLOR_WRITE = 1 << 8;
        const DEPTH_STENCIL_READ = 1 << 9;
        const DEPTH_STENCIL_WRITE = 1 << 10;
        const ACCELERATION_READ = 1 << 11;
        const ACCELERATION_WRITE = 1 << 12;
        const HOST_READ = 1 << 13;
        const HOST_WRITE = 1 << 14;
        const MEMORY_READ = 1 << 15;
        const MEMORY_WRITE = 1 << 16;
        const SHADER_READ = 1 << 17;
        const COLOR_ATTACHMENT = Self::COLOR_READ.bits() | Self::COLOR_WRITE.bits();
        const DEPTH_STENCIL_ATTACHMENT =
            Self::DEPTH_STENCIL_READ.bits() | Self::DEPTH_STENCIL_WRITE.bits();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TextureLayout {
    Undefined,
    General,
    CopySource,
    CopyDestination,
    ShaderReadOnly,
    ColorAttachment,
    DepthStencilAttachment,
    DepthStencilReadOnly,
    Present,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MemoryLocation {
    GpuOnly,
    CpuToGpu,
    GpuToCpu,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum QueueType {
    Graphics,
    Compute,
    Transfer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueInfo {
    pub group: u32,
    pub timestamp_bits: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueTopology {
    pub graphics: QueueInfo,
    pub compute: QueueInfo,
    pub transfer: QueueInfo,
}

impl QueueTopology {
    pub fn get(&self, queue: QueueType) -> QueueInfo {
        match queue {
            QueueType::Graphics => self.graphics,
            QueueType::Compute => self.compute,
            QueueType::Transfer => self.transfer,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BindlessLimits {
    pub buffers: u32,
    pub sampled_textures: u32,
    pub storage_textures: u32,
    pub samplers: u32,
    pub acceleration_structures: u32,
}

impl BindlessLimits {
    pub const MAX: Self = Self {
        buffers: 65_536,
        sampled_textures: 65_536,
        storage_textures: 16_384,
        samplers: 2_048,
        acceleration_structures: 256,
    };

    pub const fn get(self, kind: BindlessKind) -> u32 {
        match kind {
            BindlessKind::Buffer => self.buffers,
            BindlessKind::SampledTexture => self.sampled_textures,
            BindlessKind::StorageTexture => self.storage_textures,
            BindlessKind::Sampler => self.samplers,
            BindlessKind::AccelerationStructure => self.acceleration_structures,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RayTracingSupport {
    Available,
    Unavailable(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceCapabilities {
    pub adapter_name: String,
    pub api_version: [u32; 3],
    pub device_local_bytes: u64,
    pub queues: QueueTopology,
    pub bindless: BindlessLimits,
    pub ray_tracing: RayTracingSupport,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid RHI operation: {0}")]
    Invalid(String),
    #[error("unsupported RHI operation: {0}")]
    Unsupported(String),
    #[error("graphics backend error: {0}")]
    Backend(String),
    #[error("GPU wait timed out")]
    Timeout,
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn handles_include_generation_in_identity() {
        let old = BufferId::from_parts(42, 1);
        let new = BufferId::from_parts(42, 2);
        assert_eq!(std::mem::size_of::<BufferId>(), 8);
        assert_eq!(new.parts(), (42, 2));
        assert_eq!(HashSet::from([old, new]).len(), 2);
        assert_ne!(BindlessIndex::INVALID, BindlessIndex(0));
    }

    #[test]
    fn masks_keep_attachment_reads_and_shader_stages_distinct() {
        assert!(Access::COLOR_ATTACHMENT.contains(Access::COLOR_READ | Access::COLOR_WRITE));
        assert!(Access::DEPTH_STENCIL_ATTACHMENT.contains(Access::DEPTH_STENCIL_READ));
        assert!(!Access::COLOR_ATTACHMENT.intersects(Access::DEPTH_STENCIL_ATTACHMENT));
        assert!(PipelineStage::ALL_SHADERS
            .contains(PipelineStage::COMPUTE_SHADER | PipelineStage::RAY_TRACING_SHADER));
        assert!((PipelineStage::ALL_SHADERS & PipelineStage::COPY).is_empty());
    }
}
