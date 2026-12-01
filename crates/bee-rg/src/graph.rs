use crate::access::{AccessInfo, Scope, Usage};
use crate::{BufferAccess, Error, PassEncoder, PassResources, Result, TextureAccess};
use bee_rhi::{
    AcquiredFrame, BufferDesc, BufferId, Format, MemoryLocation, PipelineStage, QueueType,
    ResourceState, TextureDesc, TextureId, TextureLayout, TextureUsage,
};
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Version {
    pub graph: u64,
    pub slot: usize,
    pub number: usize,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RgTexture(pub(crate) Version);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RgBuffer(pub(crate) Version);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PassId {
    pub(crate) graph: u64,
    pub(crate) index: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextureState {
    pub state: ResourceState,
    pub layout: TextureLayout,
}

impl From<TextureState> for Scope {
    fn from(value: TextureState) -> Self {
        Self {
            state: value.state,
            layout: Some(value.layout),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ResourceDesc {
    Texture(TextureDesc),
    Buffer(BufferDesc),
}

impl PartialEq for ResourceDesc {
    fn eq(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Buffer(a), Self::Buffer(b)) => {
                (a.size, a.usage, a.location) == (b.size, b.usage, b.location)
            }
            (Self::Texture(a), Self::Texture(b)) => {
                (a.extent, a.mips, a.layers, a.format, a.usage, a.location)
                    == (b.extent, b.mips, b.layers, b.format, b.usage, b.location)
            }
            _ => false,
        }
    }
}

impl ResourceDesc {
    pub(crate) fn with_usage(self, usage: Usage) -> Self {
        match (self, usage) {
            (Self::Buffer(desc), Usage::Buffer(usage)) => {
                Self::Buffer(BufferDesc { usage, ..desc })
            }
            (Self::Texture(desc), Usage::Texture(usage)) => {
                Self::Texture(TextureDesc { usage, ..desc })
            }
            _ => unreachable!("typed resource and usage"),
        }
    }

    pub(crate) fn location(self) -> MemoryLocation {
        match self {
            Self::Buffer(desc) => desc.location,
            Self::Texture(desc) => desc.location,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Physical {
    Texture(TextureId),
    Buffer(BufferId),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Lifetime {
    Transient,
    History { reset: bool },
    External { resource: Physical, initial: Scope },
}

pub(crate) struct Slot {
    pub name: String,
    pub desc: ResourceDesc,
    pub lifetime: Lifetime,
    pub export: Option<Scope>,
    pub producers: Vec<Option<usize>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Use {
    pub slot: usize,
    pub input: usize,
    pub access: AccessInfo,
}

type Recording<'a> =
    Box<dyn Fn(&mut PassEncoder, &PassResources<'_>) -> Result<()> + Send + Sync + 'a>;

pub(crate) struct Pass<'a> {
    pub name: String,
    pub queue: QueueType,
    pub side_effect: bool,
    pub dependencies: Vec<usize>,
    pub accesses: Vec<Use>,
    pub used: HashMap<usize, usize>,
    pub record: Option<Recording<'a>>,
}

pub struct GraphBuilder<'a> {
    pub(crate) id: u64,
    pub(crate) slots: Vec<Slot>,
    pub(crate) passes: Vec<Pass<'a>>,
    pub(crate) present: Option<(usize, AcquiredFrame)>,
    external: HashSet<Physical>,
    history: HashSet<String>,
}

impl Default for GraphBuilder<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> GraphBuilder<'a> {
    pub fn new() -> Self {
        Self {
            id: NEXT_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("render graph ID exhausted"),
            slots: Vec::new(),
            passes: Vec::new(),
            present: None,
            external: HashSet::new(),
            history: HashSet::new(),
        }
    }

    fn resource(&mut self, name: String, desc: ResourceDesc, lifetime: Lifetime) -> Version {
        let slot = self.slots.len();
        self.slots.push(Slot {
            name,
            desc,
            lifetime,
            export: None,
            producers: vec![None],
        });
        Version {
            graph: self.id,
            slot,
            number: 0,
        }
    }

    pub fn texture(&mut self, name: impl Into<String>, desc: TextureDesc) -> RgTexture {
        RgTexture(self.resource(
            name.into(),
            ResourceDesc::Texture(desc),
            Lifetime::Transient,
        ))
    }

    pub fn buffer(&mut self, name: impl Into<String>, desc: BufferDesc) -> RgBuffer {
        RgBuffer(self.resource(name.into(), ResourceDesc::Buffer(desc), Lifetime::Transient))
    }

    fn history_resource(
        &mut self,
        name: String,
        desc: ResourceDesc,
        reset: bool,
    ) -> Result<Version> {
        if !self.history.insert(name.clone()) {
            return Err(Error::Invalid(format!(
                "history resource {name:?} declared twice"
            )));
        }
        Ok(self.resource(name, desc, Lifetime::History { reset }))
    }

    /// 每帧以相同名称声明历史资源。首帧或重置后的第一个访问必须初始化内容。
    pub fn history_texture(
        &mut self,
        name: impl Into<String>,
        desc: TextureDesc,
        reset: bool,
    ) -> Result<RgTexture> {
        self.history_resource(name.into(), ResourceDesc::Texture(desc), reset)
            .map(RgTexture)
    }

    pub fn history_buffer(
        &mut self,
        name: impl Into<String>,
        desc: BufferDesc,
        reset: bool,
    ) -> Result<RgBuffer> {
        self.history_resource(name.into(), ResourceDesc::Buffer(desc), reset)
            .map(RgBuffer)
    }

    fn external_resource(
        &mut self,
        name: String,
        desc: ResourceDesc,
        resource: Physical,
        initial: Scope,
    ) -> Result<Version> {
        if !self.external.insert(resource) {
            return Err(Error::Invalid(format!(
                "external resource {name:?} imported twice"
            )));
        }
        Ok(self.resource(name, desc, Lifetime::External { resource, initial }))
    }

    pub fn import_texture(
        &mut self,
        name: impl Into<String>,
        desc: TextureDesc,
        texture: TextureId,
        initial: TextureState,
    ) -> Result<RgTexture> {
        self.external_resource(
            name.into(),
            ResourceDesc::Texture(desc),
            Physical::Texture(texture),
            initial.into(),
        )
        .map(RgTexture)
    }

    pub fn import_buffer(
        &mut self,
        name: impl Into<String>,
        desc: BufferDesc,
        buffer: BufferId,
        initial: ResourceState,
    ) -> Result<RgBuffer> {
        self.external_resource(
            name.into(),
            ResourceDesc::Buffer(desc),
            Physical::Buffer(buffer),
            Scope {
                state: initial,
                layout: None,
            },
        )
        .map(RgBuffer)
    }

    pub fn present_target(
        &mut self,
        name: impl Into<String>,
        frame: AcquiredFrame,
        format: Format,
    ) -> Result<RgTexture> {
        if self.present.is_some() {
            return Err(Error::Invalid(
                "a graph can present one acquired frame".into(),
            ));
        }
        let handle = self.import_texture(
            name,
            TextureDesc {
                extent: frame.extent,
                mips: 1,
                layers: 1,
                format,
                usage: TextureUsage::COLOR_ATTACHMENT,
                location: MemoryLocation::GpuOnly,
            },
            frame.texture,
            TextureState {
                state: ResourceState::default(),
                layout: frame.previous_layout,
            },
        )?;
        self.present = Some((handle.0.slot, frame));
        Ok(handle)
    }

    pub fn export_texture(&mut self, texture: RgTexture, target: TextureState) -> Result<()> {
        self.export(texture.0, target.into())
    }

    pub fn export_buffer(&mut self, buffer: RgBuffer, target: ResourceState) -> Result<()> {
        self.export(
            buffer.0,
            Scope {
                state: target,
                layout: None,
            },
        )
    }

    fn export(&mut self, version: Version, target: Scope) -> Result<()> {
        self.validate_resource(version)?;
        let slot = &mut self.slots[version.slot];
        if !matches!(slot.lifetime, Lifetime::External { .. })
            || self
                .present
                .is_some_and(|(present, _)| present == version.slot)
            || version.number + 1 != slot.producers.len()
            || slot.export.is_some()
            || target.layout == Some(TextureLayout::Undefined)
        {
            return Err(Error::Invalid(format!(
                "invalid export of resource {:?}: export the latest external version once",
                slot.name
            )));
        }
        slot.export = Some(target);
        Ok(())
    }

    pub fn add_pass(
        &mut self,
        name: impl Into<String>,
        queue: QueueType,
        side_effect: bool,
    ) -> PassId {
        let id = PassId {
            graph: self.id,
            index: self.passes.len(),
        };
        self.passes.push(Pass {
            name: name.into(),
            queue,
            side_effect,
            dependencies: Vec::new(),
            accesses: Vec::new(),
            used: HashMap::new(),
            record: None,
        });
        id
    }

    pub fn set_recording(
        &mut self,
        pass: PassId,
        record: impl Fn(&mut PassEncoder, &PassResources<'_>) -> Result<()> + Send + Sync + 'a,
    ) -> Result<()> {
        self.validate_pass(pass)?;
        let slot = &mut self.passes[pass.index].record;
        if slot.is_some() {
            return Err(Error::Invalid("pass recording already set".into()));
        }
        *slot = Some(Box::new(record));
        Ok(())
    }

    pub fn depends_on(&mut self, pass: PassId, predecessor: PassId) -> Result<()> {
        self.validate_pass(pass)?;
        self.validate_pass(predecessor)?;
        self.passes[pass.index].dependencies.push(predecessor.index);
        Ok(())
    }

    pub fn read_texture(
        &mut self,
        pass: PassId,
        resource: RgTexture,
        access: TextureAccess,
    ) -> Result<()> {
        self.declare(pass, resource.0, access.info()?, false)
            .map(|_| ())
    }

    pub fn write_texture(
        &mut self,
        pass: PassId,
        resource: RgTexture,
        access: TextureAccess,
    ) -> Result<RgTexture> {
        self.declare(pass, resource.0, access.info()?, true)
            .map(RgTexture)
    }

    pub fn read_buffer(
        &mut self,
        pass: PassId,
        resource: RgBuffer,
        access: BufferAccess,
    ) -> Result<()> {
        self.declare(pass, resource.0, access.info()?, false)
            .map(|_| ())
    }

    pub fn write_buffer(
        &mut self,
        pass: PassId,
        resource: RgBuffer,
        access: BufferAccess,
    ) -> Result<RgBuffer> {
        self.declare(pass, resource.0, access.info()?, true)
            .map(RgBuffer)
    }

    fn validate_pass(&self, id: PassId) -> Result<()> {
        if id.graph != self.id || id.index >= self.passes.len() {
            return Err(Error::Invalid("pass belongs to a different graph".into()));
        }
        Ok(())
    }

    fn validate_resource(&self, version: Version) -> Result<()> {
        if version.graph != self.id
            || self
                .slots
                .get(version.slot)
                .is_none_or(|slot| version.number >= slot.producers.len())
        {
            return Err(Error::Invalid("invalid resource version or graph".into()));
        }
        Ok(())
    }

    fn declare(
        &mut self,
        pass: PassId,
        mut version: Version,
        access: AccessInfo,
        write: bool,
    ) -> Result<Version> {
        self.validate_pass(pass)?;
        self.validate_resource(version)?;
        let pass_data = &mut self.passes[pass.index];
        let slot = &mut self.slots[version.slot];
        let error = |message| {
            Error::Invalid(format!(
                "pass {:?}, resource {:?}: {message}",
                pass_data.name, slot.name
            ))
        };
        if write != access.writes {
            return Err(error("access does not match read/write declaration"));
        }
        if write && (version.number + 1 != slot.producers.len() || slot.export.is_some()) {
            return Err(error("writes require the latest, unexported version"));
        }
        if !queue_stages(pass_data.queue).contains(access.scope.state.stages) {
            return Err(error("access stages are not supported by the pass queue"));
        }
        if pass_data.used.contains_key(&version.slot) {
            return Err(error(
                "resource already accessed by this pass; declare a combined access",
            ));
        }
        pass_data
            .used
            .insert(version.slot, pass_data.accesses.len());
        pass_data.accesses.push(Use {
            slot: version.slot,
            input: version.number,
            access,
        });
        if write {
            slot.producers.push(Some(pass.index));
            version.number += 1;
        }
        Ok(version)
    }
}

fn queue_stages(queue: QueueType) -> PipelineStage {
    use PipelineStage as Stage;
    match queue {
        QueueType::Graphics => Stage::all(),
        QueueType::Compute => {
            Stage::COPY
                | Stage::DRAW_INDIRECT
                | Stage::COMPUTE_SHADER
                | Stage::ACCELERATION_BUILD
                | Stage::RAY_TRACING_SHADER
        }
        QueueType::Transfer => Stage::COPY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bee_rhi::BufferUsage;

    #[test]
    fn graph_versions_and_passes_cannot_be_mixed_or_overwritten_twice() {
        let desc = BufferDesc {
            size: 16,
            usage: BufferUsage::empty(),
            location: MemoryLocation::GpuOnly,
        };
        let mut graph = GraphBuilder::new();
        let mut other = GraphBuilder::new();
        let original = graph.buffer("output", desc);
        let foreign = other.buffer("foreign", desc);
        let first = graph.add_pass("first", QueueType::Graphics, false);
        let second = graph.add_pass("second", QueueType::Graphics, false);
        let foreign_pass = other.add_pass("foreign", QueueType::Graphics, false);

        assert!(graph
            .write_buffer(first, foreign, BufferAccess::CopyDestination)
            .is_err());
        assert!(graph
            .write_buffer(foreign_pass, original, BufferAccess::CopyDestination)
            .is_err());
        let v1 = graph
            .write_buffer(first, original, BufferAccess::CopyDestination)
            .unwrap();
        assert_ne!(v1, original);
        assert!(graph
            .read_buffer(first, v1, BufferAccess::CopySource)
            .is_err());
        assert!(graph
            .write_buffer(second, original, BufferAccess::CopyDestination)
            .is_err());
        let v2 = graph
            .write_buffer(second, v1, BufferAccess::CopyDestination)
            .unwrap();
        assert_eq!(v2.0.number, 2);
    }
}
