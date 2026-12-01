use crate::{
    access::{Scope, WRITES},
    graph::{Physical, ResourceDesc, Slot},
    transient::{allocate, destroy},
    CompiledPlan, Error, GraphBuilder, Result,
};
use bee_rhi::*;
use std::collections::HashMap;

pub(crate) fn merge(a: ResourceState, b: ResourceState) -> ResourceState {
    ResourceState::new(a.stages | b.stages, a.access | b.access)
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct State {
    pub layout: Option<TextureLayout>,
    unav_write: ResourceState,
    active_readers: PipelineStage,
    last_write: ResourceState,
    published: ResourceState,
}

impl State {
    pub fn new(scope: Scope) -> Self {
        let write = ResourceState::new(scope.state.stages, scope.state.access & WRITES);
        let unav_write = if write.access.is_empty() {
            ResourceState::default()
        } else {
            write
        };
        Self {
            layout: scope.layout,
            unav_write,
            active_readers: if (scope.state.access - WRITES).is_empty() {
                PipelineStage::empty()
            } else {
                scope.state.stages
            },
            last_write: unav_write,
            published: ResourceState::default(),
        }
    }

    pub fn undefined(desc: ResourceDesc) -> Self {
        Self {
            layout: matches!(desc, ResourceDesc::Texture(_)).then_some(TextureLayout::Undefined),
            ..Self::default()
        }
    }

    pub fn source(self) -> ResourceState {
        ResourceState::new(
            self.unav_write.stages | self.active_readers,
            self.unav_write.access,
        )
    }

    pub fn next(
        &mut self,
        target: Scope,
        read_scope: ResourceState,
        writes: bool,
    ) -> Option<(Scope, Scope)> {
        let layout_change = self.layout != target.layout;
        let unpublished_read = !self.last_write.access.is_empty()
            && (!self.published.stages.contains(read_scope.stages)
                || !self.published.access.contains(read_scope.access));
        let newly_visible =
            !writes && !layout_change && self.unav_write.access.is_empty() && unpublished_read;
        let needs_barrier = layout_change
            || !self.unav_write.access.is_empty()
            || (writes && !self.active_readers.is_empty())
            || newly_visible;
        let before = Scope {
            layout: self.layout,
            state: if newly_visible {
                merge(self.source(), self.last_write)
            } else {
                self.source()
            },
        };
        let after = Scope {
            state: if writes { target.state } else { read_scope },
            ..target
        };
        self.layout = target.layout;
        self.unav_write = ResourceState::default();
        if writes {
            self.unav_write = ResourceState::new(target.state.stages, target.state.access & WRITES);
            self.last_write = self.unav_write;
            self.published = ResourceState::default();
            self.active_readers = PipelineStage::empty();
        } else if needs_barrier {
            self.active_readers = PipelineStage::empty();
            self.published = if layout_change {
                read_scope
            } else {
                merge(self.published, read_scope)
            };
        }
        if !writes || !(target.state.access - WRITES).is_empty() {
            self.active_readers |= target.state.stages;
        }
        needs_barrier.then_some((before, after))
    }
}

/// 按组汇总连续只读访问，使首次屏障一次发布到同布局的所有读者。
pub(crate) fn read_scopes(
    graph: &GraphBuilder,
    plan: &CompiledPlan,
    queues: QueueTopology,
) -> Vec<Vec<ResourceState>> {
    type Reading = (u32, Option<TextureLayout>, ResourceState);
    let mut next = vec![None::<Reading>; graph.slots.len()];
    let mut scopes = vec![Vec::new(); graph.passes.len()];
    for &index in plan.order.iter().rev() {
        let pass = &graph.passes[index];
        let group = queues.get(pass.queue).group;
        for usage in &pass.accesses {
            let scope = usage.access.scope;
            let state = if usage.access.writes {
                next[usage.slot] = None;
                scope.state
            } else {
                let state = match next[usage.slot] {
                    Some((other_group, layout, later))
                        if other_group == group && layout == scope.layout =>
                    {
                        merge(scope.state, later)
                    }
                    _ => scope.state,
                };
                next[usage.slot] = Some((group, scope.layout, state));
                state
            };
            scopes[index].push(state);
        }
    }
    scopes
}

#[derive(Default)]
pub(crate) struct Batch {
    pub memory: Vec<MemoryBarrier>,
    pub buffers: Vec<BufferBarrier>,
    pub textures: Vec<TextureBarrier>,
}

impl Batch {
    pub fn record(&self, encoder: &mut impl CommandEncoder) -> Result<()> {
        if !(self.memory.is_empty() && self.buffers.is_empty() && self.textures.is_empty()) {
            encoder.barriers(&BarrierBatch {
                memory: &self.memory,
                buffers: &self.buffers,
                textures: &self.textures,
            })?;
        }
        Ok(())
    }

    pub fn resource(
        &mut self,
        physical: Physical,
        desc: ResourceDesc,
        before: Scope,
        after: Scope,
        queue_transfer: Option<QueueTransfer>,
    ) {
        match (physical, desc) {
            (Physical::Buffer(buffer), ResourceDesc::Buffer(desc)) => {
                self.buffers.push(BufferBarrier {
                    buffer: BufferSlice {
                        buffer,
                        offset: 0,
                        size: desc.size,
                    },
                    before: before.state,
                    after: after.state,
                    queue_transfer,
                })
            }
            (Physical::Texture(texture), ResourceDesc::Texture(desc)) => {
                self.textures.push(TextureBarrier {
                    texture,
                    range: TextureRange {
                        aspects: match desc.format {
                            Format::D32Float => TextureAspect::DEPTH,
                            Format::D24UnormS8Uint => TextureAspect::DEPTH | TextureAspect::STENCIL,
                            _ => TextureAspect::COLOR,
                        },
                        mips: 0..desc.mips,
                        layers: 0..desc.layers,
                    },
                    before: before.state,
                    after: after.state,
                    queue_transfer,
                    old_layout: before.layout.unwrap(),
                    new_layout: after.layout.unwrap(),
                })
            }
            _ => unreachable!("physical resource has matching descriptor"),
        }
    }

    pub fn alias(&mut self, source: ResourceState, target: ResourceState) {
        if !source.stages.is_empty() {
            self.memory.push(MemoryBarrier {
                before: source,
                after: target,
            });
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct History {
    pub physical: Physical,
    desc: ResourceDesc,
    pub state: State,
    pub owner: Option<QueueType>,
    pub initialized: bool,
}

#[derive(Default)]
pub(crate) struct HistoryPool(HashMap<String, History>);

impl HistoryPool {
    pub fn prepare(
        &mut self,
        device: &mut impl Device,
        slot: &Slot,
        reset: bool,
        needs_initial: bool,
    ) -> Result<History> {
        let old = self.0.get(&slot.name);
        let reusable = !reset && old.is_some_and(|entry| entry.desc == slot.desc);
        if needs_initial && (!reusable || !old.unwrap().initialized) {
            return Err(Error::Invalid(format!(
                "history resource {:?} must first be written",
                slot.name
            )));
        }
        if reusable {
            return Ok(*old.unwrap());
        }
        let entry = History {
            physical: allocate(device, slot.desc, None)?,
            desc: slot.desc,
            state: State::undefined(slot.desc),
            owner: None,
            initialized: false,
        };
        if let Some(old) = self.0.insert(slot.name.clone(), entry) {
            destroy(device, old.physical)?;
        }
        Ok(entry)
    }

    pub fn update(&mut self, slot: &Slot, state: State, owner: Option<QueueType>, wrote: bool) {
        let entry = self.0.get_mut(&slot.name).expect("materialized history");
        entry.state = state;
        entry.owner = owner;
        entry.initialized |= wrote;
    }

    pub fn clear(&mut self, device: &mut impl Device) -> Result<()> {
        let mut status = Ok(());
        for (_, entry) in self.0.drain() {
            status = status.and(destroy(device, entry.physical));
        }
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        mock::{Event, MockDevice},
        BufferAccess, GraphCompiler, TextureAccess, TextureState,
    };

    fn texture_desc() -> TextureDesc {
        TextureDesc {
            extent: [2; 2],
            mips: 1,
            layers: 1,
            format: Format::Rgba8Unorm,
            usage: TextureUsage::SAMPLED | TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
            location: MemoryLocation::GpuOnly,
        }
    }

    #[test]
    fn publishes_to_the_whole_read_cohort_and_waits_for_all_readers() {
        use PipelineStage as Stage;
        let mut graph = GraphBuilder::new();
        let texture = graph.texture("image", texture_desc());
        let first = graph.add_pass("clear", QueueType::Graphics, false);
        let v1 = graph
            .write_texture(
                first,
                texture,
                TextureAccess::ColorAttachment {
                    load: LoadOp::Clear([0.0; 4]),
                    blend: true,
                },
            )
            .unwrap();
        let a = graph.add_pass("vertex sample", QueueType::Graphics, false);
        let b = graph.add_pass("ray sample", QueueType::Graphics, false);
        graph
            .read_texture(a, v1, TextureAccess::Sampled(Stage::VERTEX_SHADER))
            .unwrap();
        graph
            .read_texture(b, v1, TextureAccess::Sampled(Stage::RAY_TRACING_SHADER))
            .unwrap();
        let last = graph.add_pass("load", QueueType::Graphics, true);
        graph
            .write_texture(
                last,
                v1,
                TextureAccess::ColorAttachment {
                    load: LoadOp::Load,
                    blend: false,
                },
            )
            .unwrap();
        let mut compiler = GraphCompiler::default();
        let plan = compiler.compile(&graph).unwrap();
        let mut device = MockDevice::new(false);
        let desc = ResourceDesc::Texture(texture_desc());
        let target = allocate(&mut device, desc, None).unwrap();
        let scopes = read_scopes(&graph, plan, device.caps.queues);
        let mut state = State::undefined(desc);
        let mut commands = unsafe { device.begin_commands(QueueType::Graphics, 0) }.unwrap();
        for &index in &plan.order {
            let access = graph.passes[index].accesses[0].access;
            let mut batch = Batch::default();
            if let Some((before, after)) = state.next(access.scope, scopes[index][0], access.writes)
            {
                batch.resource(target, desc, before, after, None);
            }
            batch.record(&mut commands).unwrap();
        }
        commands.submit(&SubmitInfo::default()).unwrap();
        let barriers = device
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Barriers(memory, buffers, textures) => {
                    assert!(memory.is_empty() && buffers.is_empty());
                    assert_eq!(textures.len(), 1);
                    Some(&textures[0])
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(barriers.len(), 3);
        assert_eq!(barriers[0].after.access, Access::COLOR_ATTACHMENT);
        assert_eq!(barriers[1].before.access, Access::COLOR_WRITE);
        let readers = Stage::VERTEX_SHADER | Stage::RAY_TRACING_SHADER;
        assert_eq!(
            barriers[1].after,
            ResourceState::new(readers, Access::SAMPLED_READ)
        );
        assert_eq!(barriers[1].new_layout, TextureLayout::ShaderReadOnly);
        assert_eq!(
            barriers[2].before,
            ResourceState::new(readers, Access::empty())
        );
        assert_eq!(barriers[2].after.access, Access::COLOR_ATTACHMENT);
    }

    #[test]
    fn batches_alias_and_external_layout_changes_and_tracks_history() {
        let mut device = MockDevice::new(false);
        let mut graph = GraphBuilder::new();
        let desc = texture_desc();
        let history = graph.history_texture("history", desc, false).unwrap();
        let slot = &graph.slots[history.0.slot];
        let mut histories = HistoryPool::default();
        assert!(histories.prepare(&mut device, slot, false, true).is_err());
        let fresh = histories.prepare(&mut device, slot, false, false).unwrap();
        let mut state = fresh.state;
        let color = TextureAccess::ColorAttachment {
            load: LoadOp::Discard,
            blend: false,
        }
        .info()
        .unwrap();
        state.next(color.scope, color.scope.state, true).unwrap();
        histories.update(slot, state, Some(QueueType::Graphics), true);
        let mut state = histories
            .prepare(&mut device, slot, false, true)
            .unwrap()
            .state;
        let sampled = TextureAccess::Sampled(PipelineStage::FRAGMENT_SHADER)
            .info()
            .unwrap();
        let (before, after) = state
            .next(sampled.scope, sampled.scope.state, false)
            .unwrap();
        assert_eq!(before.layout, Some(TextureLayout::ColorAttachment));
        assert_eq!(before.state, color.scope.state);
        let copy = TextureAccess::CopySource.info().unwrap();
        let (before_copy, after_copy) = state.next(copy.scope, copy.scope.state, false).unwrap();
        assert_eq!(
            before_copy.state,
            ResourceState::new(PipelineStage::FRAGMENT_SHADER, Access::empty())
        );
        assert_eq!(after_copy.layout, Some(TextureLayout::CopySource));
        let reset = histories.prepare(&mut device, slot, true, false).unwrap();
        assert_ne!(reset.physical, fresh.physical);
        assert_eq!(reset.state.layout, Some(TextureLayout::Undefined));

        let external_start = TextureState {
            state: copy.scope.state,
            layout: TextureLayout::CopySource,
        };
        let external_end = Scope {
            state: ResourceState::default(),
            layout: Some(TextureLayout::Present),
        };
        let mut external = State::new(external_start.into());
        let (from, to) = external
            .next(external_end, external_end.state, false)
            .unwrap();
        assert_eq!(from.layout, Some(external_start.layout));
        let mut batch = Batch::default();
        batch.resource(fresh.physical, slot.desc, before, after, None);
        batch.resource(reset.physical, slot.desc, from, to, None);
        let write = BufferAccess::CopyDestination.info().unwrap().scope.state;
        let buffer_desc = ResourceDesc::Buffer(BufferDesc {
            size: 16,
            usage: BufferUsage::COPY_DST,
            location: MemoryLocation::GpuOnly,
        });
        let buffer = allocate(&mut device, buffer_desc, None).unwrap();
        batch.resource(
            buffer,
            buffer_desc,
            Scope {
                state: ResourceState::default(),
                layout: None,
            },
            Scope {
                state: write,
                layout: None,
            },
            None,
        );
        batch.alias(before_copy.state, write);
        let mut encoder = unsafe { device.begin_commands(QueueType::Graphics, 0) }.unwrap();
        batch.record(&mut encoder).unwrap();
        encoder.submit(&SubmitInfo::default()).unwrap();
        assert_eq!(
            device
                .events
                .iter()
                .filter(|e| matches!(e, Event::Barriers(..)))
                .count(),
            1
        );
        assert!(device
            .events
            .iter()
            .any(|e| matches!(e, Event::Barriers(m, b, t)
            if m.len() == 1 && m[0].before.stages == PipelineStage::FRAGMENT_SHADER
                && b.len() == 1 && t.len() == 2 && t[1].new_layout == TextureLayout::Present)));
        histories.clear(&mut device).unwrap();
    }
}
