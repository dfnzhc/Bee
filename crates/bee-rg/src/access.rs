use crate::{Error, Result};
use bee_rhi::{
    Access, BufferUsage, LoadOp, PipelineStage, ResourceState, TextureLayout, TextureUsage,
};

#[derive(Clone, Copy, Debug)]
pub enum TextureAccess {
    Sampled(PipelineStage),
    StorageRead(PipelineStage),
    StorageWrite(PipelineStage),
    StorageReadWrite(PipelineStage),
    ColorAttachment { load: LoadOp<[f32; 4]>, blend: bool },
    DepthStencilRead,
    DepthStencilWrite { load: bool, test: bool },
    CopySource,
    CopyDestination,
}

#[derive(Clone, Copy, Debug)]
pub enum BufferAccess {
    StorageRead(PipelineStage),
    StorageWrite(PipelineStage),
    StorageReadWrite(PipelineStage),
    CopySource,
    CopyDestination,
    Index,
    Indirect,
    AccelerationInput,
    AccelerationScratch,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Usage {
    Texture(TextureUsage),
    Buffer(BufferUsage),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Scope {
    pub state: ResourceState,
    pub layout: Option<TextureLayout>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AccessInfo {
    pub scope: Scope,
    pub usage: Usage,
    pub reads_previous: bool,
    pub writes: bool,
}

pub(crate) const WRITES: Access = Access::from_bits_retain(
    Access::COPY_WRITE.bits()
        | Access::STORAGE_WRITE.bits()
        | Access::COLOR_WRITE.bits()
        | Access::DEPTH_STENCIL_WRITE.bits()
        | Access::ACCELERATION_WRITE.bits()
        | Access::HOST_WRITE.bits()
        | Access::MEMORY_WRITE.bits(),
);

fn shader(stages: PipelineStage) -> Result<PipelineStage> {
    if stages.is_empty() || !PipelineStage::ALL_SHADERS.contains(stages) {
        return Err(Error::Invalid(
            "access requires nonempty shader stages".into(),
        ));
    }
    Ok(stages)
}

fn storage(read: bool, write: bool) -> Access {
    let mut access = Access::empty();
    access.set(Access::STORAGE_READ, read);
    access.set(Access::STORAGE_WRITE, write);
    access
}

impl TextureAccess {
    pub(crate) fn info(self) -> Result<AccessInfo> {
        use PipelineStage as Stage;
        use TextureLayout as Layout;
        use TextureUsage as UsageFlag;

        let storage = |stages, read, write| {
            (
                stages,
                storage(read, write),
                Layout::General,
                UsageFlag::STORAGE,
                read,
            )
        };
        let depth = Stage::EARLY_DEPTH_STENCIL | Stage::LATE_DEPTH_STENCIL;
        let (stages, access, layout, usage, reads_previous) = match self {
            Self::Sampled(stages) => (
                shader(stages)?,
                Access::SAMPLED_READ,
                Layout::ShaderReadOnly,
                UsageFlag::SAMPLED,
                true,
            ),
            Self::StorageRead(stages) => storage(shader(stages)?, true, false),
            Self::StorageWrite(stages) => storage(shader(stages)?, false, true),
            Self::StorageReadWrite(stages) => storage(shader(stages)?, true, true),
            Self::ColorAttachment { load, blend } => {
                if blend && matches!(load, LoadOp::Discard) {
                    return Err(Error::Invalid(
                        "color attachment LoadOp::Discard is incompatible with blending".into(),
                    ));
                }
                let load = matches!(load, LoadOp::Load);
                let mut access = Access::COLOR_WRITE;
                access.set(Access::COLOR_READ, load || blend);
                (
                    Stage::COLOR_OUTPUT,
                    access,
                    Layout::ColorAttachment,
                    UsageFlag::COLOR_ATTACHMENT,
                    load,
                )
            }
            Self::DepthStencilRead => (
                depth,
                Access::DEPTH_STENCIL_READ,
                Layout::DepthStencilReadOnly,
                UsageFlag::DEPTH_STENCIL_ATTACHMENT,
                true,
            ),
            Self::DepthStencilWrite { load, test } => {
                let mut access = Access::DEPTH_STENCIL_WRITE;
                access.set(Access::DEPTH_STENCIL_READ, load || test);
                (
                    depth,
                    access,
                    Layout::DepthStencilAttachment,
                    UsageFlag::DEPTH_STENCIL_ATTACHMENT,
                    load,
                )
            }
            Self::CopySource => (
                Stage::COPY,
                Access::COPY_READ,
                Layout::CopySource,
                UsageFlag::COPY_SRC,
                true,
            ),
            Self::CopyDestination => (
                Stage::COPY,
                Access::COPY_WRITE,
                Layout::CopyDestination,
                UsageFlag::COPY_DST,
                false,
            ),
        };
        Ok(AccessInfo {
            scope: Scope {
                state: ResourceState::new(stages, access),
                layout: Some(layout),
            },
            usage: Usage::Texture(usage),
            reads_previous,
            writes: access.intersects(WRITES),
        })
    }
}

impl BufferAccess {
    pub(crate) fn info(self) -> Result<AccessInfo> {
        use BufferUsage as UsageFlag;
        use PipelineStage as Stage;

        let storage =
            |stages, read, write| (stages, storage(read, write), UsageFlag::STORAGE, read);
        let (stages, access, usage, reads_previous) = match self {
            Self::StorageRead(stages) => storage(shader(stages)?, true, false),
            Self::StorageWrite(stages) => storage(shader(stages)?, false, true),
            Self::StorageReadWrite(stages) => storage(shader(stages)?, true, true),
            Self::CopySource => (Stage::COPY, Access::COPY_READ, UsageFlag::COPY_SRC, true),
            Self::CopyDestination => (Stage::COPY, Access::COPY_WRITE, UsageFlag::COPY_DST, false),
            Self::Index => (
                Stage::INDEX_INPUT,
                Access::INDEX_READ,
                UsageFlag::INDEX,
                true,
            ),
            Self::Indirect => (
                Stage::DRAW_INDIRECT,
                Access::INDIRECT_READ,
                UsageFlag::INDIRECT,
                true,
            ),
            Self::AccelerationInput => (
                Stage::ACCELERATION_BUILD,
                Access::SHADER_READ,
                UsageFlag::ACCELERATION_INPUT,
                true,
            ),
            Self::AccelerationScratch => (
                Stage::ACCELERATION_BUILD,
                Access::ACCELERATION_READ | Access::ACCELERATION_WRITE,
                UsageFlag::ACCELERATION_SCRATCH,
                false,
            ),
        };
        Ok(AccessInfo {
            scope: Scope {
                state: ResourceState::new(stages, access),
                layout: None,
            },
            usage: Usage::Buffer(usage),
            reads_previous,
            writes: access.intersects(WRITES),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GraphBuilder, GraphCompiler};
    use bee_rhi::{Format, MemoryLocation, QueueType, TextureDesc};

    #[test]
    fn validates_color_attachment_load_and_blending() {
        let color = |load, blend| TextureAccess::ColorAttachment { load, blend };
        let mut graph = GraphBuilder::new();
        let texture = graph.texture(
            "color",
            TextureDesc {
                extent: [1, 1],
                mips: 1,
                layers: 1,
                format: Format::Rgba8Unorm,
                usage: TextureUsage::empty(),
                location: MemoryLocation::GpuOnly,
            },
        );
        let pass = graph.add_pass("clear and blend", QueueType::Graphics, true);
        let discarded = graph.write_texture(pass, texture, color(LoadOp::Discard, true));
        assert!(
            matches!(&discarded, Err(Error::Invalid(message))
                if message.contains("Discard") && message.contains("blending")),
            "{discarded:?}"
        );

        let clear = color(LoadOp::Clear([0.0; 4]), true);
        for (access, mask, reads_previous) in [
            (clear, Access::COLOR_ATTACHMENT, false),
            (color(LoadOp::Load, false), Access::COLOR_ATTACHMENT, true),
            (color(LoadOp::Load, true), Access::COLOR_ATTACHMENT, true),
            (color(LoadOp::Discard, false), Access::COLOR_WRITE, false),
        ] {
            let info = access.info().unwrap();
            assert_eq!(info.scope.state.access, mask, "{access:?}");
            assert_eq!(info.reads_previous, reads_previous, "{access:?}");
        }

        graph.write_texture(pass, texture, clear).unwrap();
        GraphCompiler::default().compile(&graph).unwrap();
    }
}
