use crate::{
    access::{Scope, WRITES},
    graph::Lifetime,
    record::{record, PhysicalInfo},
    sync::{merge, read_scopes, Batch, HistoryPool, State},
    transient::SlotTransientPool,
    CompiledPlan, Error, GraphBuilder, GraphCompiler, Result,
};
use bee_rhi::*;
use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    time::Duration,
};

#[derive(Clone, Copy, Default)]
pub struct ExecuteOptions<'a> {
    pub frame_slot: u32,
    pub profile_gpu: bool,
    pub workers: Option<&'a rayon::ThreadPool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassTiming {
    pub name: String,
    pub duration: Option<Duration>,
}

#[derive(Clone, Copy, Default)]
struct ResourceUse {
    state: State,
    owner: Option<QueueType>,
    batch: Option<usize>,
    wrote: bool,
}

struct Submission {
    queue: QueueType,
    passes: Vec<usize>,
    waits: Vec<usize>,
    end: Batch,
}

impl Submission {
    fn new(queue: QueueType) -> Self {
        Self {
            queue,
            passes: Vec::new(),
            waits: Vec::new(),
            end: Batch::default(),
        }
    }
}

struct Schedule {
    batches: Vec<Submission>,
    before: Vec<Batch>,
    resources: Vec<ResourceUse>,
}

fn canonical(queues: QueueTopology, group: u32) -> QueueType {
    if queues.graphics.group == group {
        QueueType::Graphics
    } else if queues.compute.group == group {
        QueueType::Compute
    } else {
        QueueType::Transfer
    }
}

fn schedule(
    graph: &GraphBuilder<'_>,
    plan: &CompiledPlan,
    queues: QueueTopology,
    physical: &[Option<PhysicalInfo>],
    mut resources: Vec<ResourceUse>,
    pool: &SlotTransientPool,
    previous: &[ResourceUse],
) -> Result<Schedule> {
    let group = |queue| queues.get(queue).group;
    let mut batches = Vec::new();
    let mut releases = HashMap::new();
    let mut checked = vec![false; resources.len()];
    for &index in &plan.order {
        let pass = &graph.passes[index];
        for access in &pass.accesses {
            if std::mem::replace(&mut checked[access.slot], true) {
                continue;
            }
            if let Some(owner) = resources[access.slot]
                .owner
                .filter(|&owner| group(owner) != group(pass.queue))
            {
                releases.entry(group(owner)).or_insert_with(|| {
                    let index = batches.len();
                    batches.push(Submission::new(canonical(queues, group(owner))));
                    index
                });
            }
        }
    }
    let first_normal = batches.len();
    let mut pass_batch = vec![None; graph.passes.len()];
    for &index in &plan.order {
        let queue = canonical(queues, group(graph.passes[index].queue));
        if batches.len() == first_normal || batches.last().is_none_or(|last| last.queue != queue) {
            batches.push(Submission::new(queue));
        }
        let batch = batches.len() - 1;
        pass_batch[index] = Some(batch);
        batches[batch].passes.push(index);
    }
    if let Some((target, _)) = graph.present {
        if batches
            .last()
            .is_none_or(|batch| batch.queue != QueueType::Graphics)
        {
            batches.push(Submission::new(QueueType::Graphics));
        }
        let last = batches.len() - 1;
        if plan.order.iter().any(|&index| {
            pass_batch[index] != Some(last)
                && graph.passes[index]
                    .accesses
                    .iter()
                    .any(|access| access.slot == target)
        }) {
            return Err(Error::Invalid(
                "the acquired image must be used in the final graphics batch".into(),
            ));
        }
    }

    let mut before = (0..graph.passes.len())
        .map(|_| Batch::default())
        .collect::<Vec<_>>();
    let scopes = read_scopes(graph, plan, queues);
    for &index in &plan.order {
        let batch = pass_batch[index].unwrap();
        let queue = batches[batch].queue;
        for &predecessor in &plan.incoming[index] {
            let from = pass_batch[predecessor].unwrap();
            if batches[from].queue != queue {
                batches[batch].waits.push(from);
            }
        }
        for (usage, &read_scope) in graph.passes[index].accesses.iter().zip(&scopes[index]) {
            let slot = usage.slot;
            let info = physical[slot].unwrap();
            let access = usage.access;
            let prior = resources[slot];
            let mut state = prior.state;
            let first = prior.batch.is_none();
            let mut alias_source = ResourceState::default();
            if first && matches!(graph.slots[slot].lifetime, Lifetime::Transient) {
                if prior.owner.is_none_or(|owner| group(owner) == group(queue)) {
                    state.layout = State::undefined(info.desc).layout;
                }
                for &previous_slot in &pool.aliases[slot] {
                    alias_source = merge(alias_source, resources[previous_slot].state.source());
                }
                if !previous.is_empty() {
                    for &previous_slot in &pool.frame_aliases[slot] {
                        if previous_slot != slot {
                            alias_source =
                                merge(alias_source, previous[previous_slot].state.source());
                        }
                    }
                }
                before[index].alias(alias_source, access.scope.state);
            }
            if let Some(owner) = prior.owner.filter(|&owner| group(owner) != group(queue)) {
                let from = prior.batch.unwrap_or_else(|| releases[&group(owner)]);
                let transfer = Some(QueueTransfer {
                    source: owner,
                    destination: queue,
                });
                let source = Scope {
                    state: state.source(),
                    layout: state.layout,
                };
                let destination = Scope {
                    state: if access.writes {
                        access.scope.state
                    } else {
                        read_scope
                    },
                    layout: access.scope.layout,
                };
                batches[from]
                    .end
                    .resource(info.id, info.desc, source, destination, transfer);
                before[index].resource(info.id, info.desc, source, destination, transfer);
                batches[batch].waits.push(from);
                state = State::undefined(info.desc);
                state.next(access.scope, read_scope, access.writes);
            } else if let Some((mut source, target)) =
                state.next(access.scope, read_scope, access.writes)
            {
                if source.layout == Some(TextureLayout::Undefined) {
                    // 旧别名上的访问也须先于图像布局转换本身结束。
                    source.state = merge(source.state, alias_source);
                }
                before[index].resource(info.id, info.desc, source, target, None);
            }
            resources[slot] = ResourceUse {
                state,
                owner: Some(queue),
                batch: Some(batch),
                wrote: prior.wrote || access.writes,
            };
        }
    }

    for (slot, logical) in graph.slots.iter().enumerate() {
        let present = graph.present.is_some_and(|(target, _)| slot == target);
        let target = if present {
            Some(Scope {
                state: ResourceState::default(),
                layout: Some(TextureLayout::Present),
            })
        } else {
            logical.export
        };
        if let Some(target) = target {
            let state = &mut resources[slot].state;
            if let Some((source, destination)) =
                state.next(target, target.state, target.state.access.intersects(WRITES))
            {
                let info = physical[slot].unwrap();
                let batch = if present {
                    batches.len() - 1
                } else if let Some(batch) = resources[slot].batch {
                    batch
                } else if let Some(index) = batches
                    .iter()
                    .rposition(|batch| batch.queue == QueueType::Graphics)
                {
                    index
                } else {
                    let index = batches.len();
                    batches.push(Submission::new(QueueType::Graphics));
                    index
                };
                batches[batch]
                    .end
                    .resource(info.id, info.desc, source, destination, None);
            }
        }
    }
    Ok(Schedule {
        batches,
        before,
        resources,
    })
}

#[derive(Default)]
struct Slot {
    pool: SlotTransientPool,
    previous: Vec<ResourceUse>,
    queries: Option<(QueryPoolId, u32)>,
    samples: Vec<Sample>,
}

struct Sample {
    name: String,
    pair: Option<(QueueType, u32)>,
}

impl Slot {
    fn read_timings(&mut self, device: &impl Device) -> Result<Vec<PassTiming>> {
        std::mem::take(&mut self.samples)
            .into_iter()
            .map(|sample| {
                let duration = match (self.queries, sample.pair) {
                    (Some((pool, _)), Some((queue, index))) => {
                        device.timestamp_duration(pool, queue, index, index + 1)?
                    }
                    _ => None,
                };
                Ok(PassTiming {
                    name: sample.name,
                    duration,
                })
            })
            .collect()
    }

    fn prepare_queries(
        &mut self,
        device: &mut impl Device,
        count: u32,
    ) -> Result<Option<QueryPoolId>> {
        if count == 0 {
            return Ok(None);
        }
        if self.queries.is_none_or(|(_, capacity)| count > capacity) {
            let capacity = count.checked_next_power_of_two().unwrap_or(count);
            let pool = device
                .create_timestamp_pool(capacity)?
                .map(|pool| (pool, capacity));
            if let Some((old, _)) = std::mem::replace(&mut self.queries, pool) {
                device.destroy_query_pool(old)?;
            }
        }
        Ok(self.queries.map(|(pool, _)| pool))
    }
}

enum ExecutorDevice<'a, D> {
    Borrowed(&'a mut D),
    Owned(Box<D>),
}

impl<D> Deref for ExecutorDevice<'_, D> {
    type Target = D;

    fn deref(&self) -> &D {
        match self {
            Self::Borrowed(device) => device,
            Self::Owned(device) => device,
        }
    }
}

impl<D> DerefMut for ExecutorDevice<'_, D> {
    fn deref_mut(&mut self) -> &mut D {
        match self {
            Self::Borrowed(device) => device,
            Self::Owned(device) => device,
        }
    }
}

/// 执行器持有帧槽池、历史资源和 GPU 剖析对象，可借用或持有设备。
pub struct GraphExecutor<'a, D: Device> {
    device: ExecutorDevice<'a, D>,
    compiler: GraphCompiler,
    slots: HashMap<u32, Slot>,
    history: HistoryPool,
    timelines: HashMap<u32, (TimelineId, u64)>,
    ready: bool,
}

impl<'a, D: Device> GraphExecutor<'a, D> {
    pub fn new(device: &'a mut D) -> Self {
        Self::with_device(ExecutorDevice::Borrowed(device))
    }

    pub fn from_device(device: D) -> Self {
        Self::with_device(ExecutorDevice::Owned(Box::new(device)))
    }

    fn with_device(device: ExecutorDevice<'a, D>) -> Self {
        Self {
            device,
            compiler: GraphCompiler::default(),
            slots: HashMap::new(),
            history: HistoryPool::default(),
            timelines: HashMap::new(),
            ready: true,
        }
    }

    pub fn device(&self) -> &D {
        &self.device
    }

    pub fn device_mut(&mut self) -> &mut D {
        &mut self.device
    }

    pub fn compilation_count(&self) -> usize {
        self.compiler.compilation_count()
    }

    /// 提交本帧并返回同一帧槽上一轮的 GPU 采样结果。
    ///
    /// # Safety
    /// Pass 的实际 GPU 访问须与声明一致，直接录制的 RHI 命令同样须遵守其同步、队列
    /// 所有权和着色器边界契约。外部资源的初态与用途须与底层资源一致，且首次访问队列
    /// 已有所有权。调用方须同步图外访问，并提供与 `AcquiredFrame` 对应的交换链。
    pub unsafe fn execute(
        &mut self,
        graph: &GraphBuilder<'_>,
        options: ExecuteOptions<'_>,
        mut swapchain: Option<&mut D::Swapchain>,
    ) -> Result<Vec<PassTiming>> {
        if !self.ready {
            return Err(Error::Invalid(
                "executor cannot continue after a replay or submission error".into(),
            ));
        }
        let frame_slot = options.frame_slot;
        let frame = graph.present.map(|(_, frame)| frame);
        if frame.is_some() != swapchain.is_some()
            || frame.is_some_and(|frame| frame.frame_slot != frame_slot)
        {
            return Err(Error::Invalid(
                "acquired frame, swapchain or frame slot does not match".into(),
            ));
        }
        let plan = self.compiler.compile(graph)?;
        let device = &mut *self.device;
        let queues = device.capabilities().queues;
        device.wait_frame_slot(frame_slot)?;
        let slot = self.slots.entry(frame_slot).or_default();
        let previous_timings = slot.read_timings(device)?;
        if slot.pool.prepare(device, graph, plan)? {
            slot.previous.clear();
        }

        let mut needs_initial = vec![false; graph.slots.len()];
        for &index in &plan.order {
            for usage in &graph.passes[index].accesses {
                needs_initial[usage.slot] |= usage.input == 0 && usage.access.reads_previous;
            }
        }
        let mut resources = vec![ResourceUse::default(); graph.slots.len()];
        let mut physical = vec![None; resources.len()];
        for (index, logical) in graph.slots.iter().enumerate() {
            let Some(usage) = plan.usage[index] else {
                continue;
            };
            let desc = logical.desc.with_usage(usage);
            let (id, state, owner) = match logical.lifetime {
                Lifetime::Transient => {
                    let previous = slot.previous.get(index);
                    (
                        slot.pool.resources[index].unwrap(),
                        previous.map_or_else(|| State::undefined(desc), |resource| resource.state),
                        previous.and_then(|resource| resource.owner),
                    )
                }
                Lifetime::External { resource, initial } => (resource, State::new(initial), None),
                Lifetime::History { reset } => {
                    let history =
                        self.history
                            .prepare(device, logical, reset, needs_initial[index])?;
                    (history.physical, history.state, history.owner)
                }
            };
            physical[index] = Some(PhysicalInfo::new(device, id, desc)?);
            resources[index] = ResourceUse {
                state,
                owner,
                ..Default::default()
            };
        }
        let schedule = schedule(
            graph,
            plan,
            queues,
            &physical,
            resources,
            &slot.pool,
            &slot.previous,
        )?;
        let mut streams = record(graph, plan, &physical, options.workers)?;

        let mut samples = Vec::new();
        let mut sample_indices = vec![None; graph.passes.len()];
        let mut query_count = 0u32;
        if options.profile_gpu {
            samples = graph
                .passes
                .iter()
                .map(|pass| Sample {
                    name: pass.name.clone(),
                    pair: None,
                })
                .collect();
            for batch in &schedule.batches {
                if queues.get(batch.queue).timestamp_bits != 0 {
                    for &pass in &batch.passes {
                        samples[pass].pair = Some((batch.queue, query_count));
                        sample_indices[pass] = Some(query_count);
                        query_count = query_count
                            .checked_add(2)
                            .ok_or_else(|| Error::Invalid("too many timestamp samples".into()))?;
                    }
                }
            }
        }
        let timestamps = slot.prepare_queries(device, query_count)?;

        let mut signals = vec![None; schedule.batches.len()];
        let mut signals_needed = vec![false; signals.len()];
        for batch in &schedule.batches {
            for &source in &batch.waits {
                signals_needed[source] = true;
            }
        }
        for (index, batch) in schedule.batches.iter().enumerate() {
            if signals_needed[index] {
                let group = queues.get(batch.queue).group;
                let timeline = match self.timelines.entry(group) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert((device.create_timeline(0)?, 0))
                    }
                };
                timeline.1 = timeline
                    .1
                    .checked_add(1)
                    .ok_or_else(|| Error::Invalid("graph timeline exhausted".into()))?;
                signals[index] = Some((timeline.0, timeline.1, PipelineStage::ALL_COMMANDS));
            }
        }

        // 任一提交失败后不能假定已有的所有权转移或历史写入均已执行。
        self.ready = false;
        for (index, batch) in schedule.batches.iter().enumerate() {
            let mut waits: Vec<(TimelineId, u64, PipelineStage)> = Vec::new();
            for &source in &batch.waits {
                let point = signals[source].unwrap();
                if let Some(wait) = waits.iter_mut().find(|wait| wait.0 == point.0) {
                    wait.1 = wait.1.max(point.1);
                } else {
                    waits.push(point);
                }
            }
            let submit = SubmitInfo {
                wait_timelines: &waits,
                signal_timelines: signals[index].as_slice(),
            };
            let mut encoder = unsafe { device.begin_commands(batch.queue, frame_slot) }?;
            let indices = || batch.passes.iter().filter_map(|&pass| sample_indices[pass]);
            if let (Some(pool), Some(start), Some(end)) =
                (timestamps, indices().next(), indices().last())
            {
                encoder.reset_timestamps(pool, start..end + 2)?;
            }
            for &pass in &batch.passes {
                schedule.before[pass].record(&mut encoder)?;
                let timestamp = timestamps.zip(sample_indices[pass]);
                if let Some((pool, index)) = timestamp {
                    encoder.write_timestamp(pool, index, PipelineStage::ALL_COMMANDS)?;
                }
                streams[pass].take().unwrap().replay(&mut encoder)?;
                if let Some((pool, index)) = timestamp {
                    encoder.write_timestamp(pool, index + 1, PipelineStage::ALL_COMMANDS)?;
                }
            }
            batch.end.record(&mut encoder)?;
            if let Some(frame) = frame.filter(|_| index + 1 == schedule.batches.len()) {
                swapchain.take().unwrap().present(encoder, frame, &submit)?;
            } else {
                encoder.submit(&submit)?;
            }
        }

        for (index, resource) in schedule.resources.iter().enumerate() {
            if matches!(graph.slots[index].lifetime, Lifetime::History { .. })
                && physical[index].is_some()
            {
                self.history.update(
                    &graph.slots[index],
                    resource.state,
                    resource.owner,
                    resource.wrote,
                );
            }
        }
        slot.previous = schedule.resources;
        slot.samples = samples;
        self.ready = true;
        Ok(previous_timings)
    }

    pub fn close(mut self) -> Result<()> {
        self.clear()
    }

    fn clear(&mut self) -> Result<()> {
        let mut status = self.history.clear(&mut *self.device);
        for (_, mut slot) in self.slots.drain() {
            status = status.and(slot.pool.clear(&mut *self.device));
            if let Some((query, _)) = slot.queries {
                status = status.and(self.device.destroy_query_pool(query).map_err(Error::from));
            }
        }
        for (_, (timeline, _)) in self.timelines.drain() {
            status = status.and(self.device.destroy_timeline(timeline).map_err(Error::from));
        }
        status
    }
}

impl<D: Device> Drop for GraphExecutor<'_, D> {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}

#[cfg(test)]
#[path = "gpu_tests.rs"]
mod gpu_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        mock::{Event, MockDevice, MockSwapchain},
        BufferAccess, TextureAccess,
    };

    fn chain() -> GraphBuilder<'static> {
        let mut graph = GraphBuilder::new();
        let a = graph.add_pass("graphics writes", QueueType::Graphics, false);
        let b = graph.add_pass("compute modifies", QueueType::Compute, false);
        let c = graph.add_pass("graphics reads", QueueType::Graphics, true);
        graph.add_pass("dead timestamp", QueueType::Graphics, false);
        let buffer = graph.buffer(
            "storage",
            BufferDesc {
                size: 16,
                usage: BufferUsage::empty(),
                location: MemoryLocation::GpuOnly,
            },
        );
        let first = graph
            .write_buffer(
                a,
                buffer,
                BufferAccess::StorageWrite(PipelineStage::FRAGMENT_SHADER),
            )
            .unwrap();
        let second = graph
            .write_buffer(
                b,
                first,
                BufferAccess::StorageReadWrite(PipelineStage::COMPUTE_SHADER),
            )
            .unwrap();
        graph
            .read_buffer(
                c,
                second,
                BufferAccess::StorageRead(PipelineStage::FRAGMENT_SHADER),
            )
            .unwrap();
        graph
            .set_recording(b, move |encoder, resources| {
                encoder.push_constants(0, &resources.buffer_index(second)?.0.to_le_bytes())?;
                encoder.dispatch([1; 3])?;
                Ok(())
            })
            .unwrap();
        graph
    }

    #[test]
    fn transfers_ownership_and_times_supported_live_passes_on_slot_reuse() {
        let mut device = MockDevice::new(true);
        device.caps.queues.compute.timestamp_bits = 0;
        let mut executor = GraphExecutor::new(&mut device);
        let graph = chain();
        let options = ExecuteOptions {
            frame_slot: 1,
            profile_gpu: true,
            workers: None,
        };
        assert!(unsafe { executor.execute(&graph, options, None) }
            .unwrap()
            .is_empty());
        let events = &executor.device().events;
        assert!(matches!(events.first(), Some(Event::WaitSlot(1))));
        let submits = events
            .iter()
            .filter_map(|event| match event {
                Event::Submit {
                    queue,
                    slot: 1,
                    waits,
                    signals,
                    ..
                } => Some((*queue, waits, signals)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            submits
                .iter()
                .map(|(queue, _, _)| *queue)
                .collect::<Vec<_>>(),
            [QueueType::Graphics, QueueType::Compute, QueueType::Graphics]
        );
        assert!(submits[0].1.is_empty());
        assert_eq!(submits[1].1, submits[0].2);
        assert_eq!(submits[2].1, submits[1].2);
        assert_ne!(submits[0].2[0].0, submits[1].2[0].0);
        let transfers = events
            .iter()
            .filter_map(|event| match event {
                Event::Barriers(_, buffers, _) => Some(buffers.iter().filter_map(|barrier| {
                    barrier
                        .queue_transfer
                        .map(|transfer| (transfer.source, transfer.destination))
                })),
                _ => None,
            })
            .flatten()
            .collect::<Vec<_>>();
        assert_eq!(
            transfers,
            [
                (QueueType::Graphics, QueueType::Compute),
                (QueueType::Graphics, QueueType::Compute),
                (QueueType::Compute, QueueType::Graphics),
                (QueueType::Compute, QueueType::Graphics),
            ]
        );
        let queries = events
            .iter()
            .filter_map(|event| match event {
                Event::Timestamp(pool, index, PipelineStage::ALL_COMMANDS) => Some((*pool, *index)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let pool = queries[0].0;
        assert_eq!(queries, [(pool, 0), (pool, 1), (pool, 2), (pool, 3)]);
        assert!(events.iter().any(|event| matches!(
            event, Event::ResetQueries(id, range) if *id == pool && *range == (2..4)
        )));
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Dispatch([1, 1, 1]))));
        let timing = unsafe { executor.execute(&graph, options, None) }.unwrap();
        assert_eq!(
            timing
                .iter()
                .map(|t| t.duration.is_some())
                .collect::<Vec<_>>(),
            [true, false, true, false]
        );
        assert_eq!(timing[0].name, "graphics writes");
    }

    #[test]
    fn merges_shared_queue_batches_without_ownership_transfers() {
        let mut device = MockDevice::new(false);
        let mut executor = GraphExecutor::new(&mut device);
        unsafe { executor.execute(&chain(), ExecuteOptions::default(), None) }.unwrap();
        let events = &executor.device().events;
        let begin = events
            .iter()
            .filter_map(|event| match event {
                Event::Begin(queue, slot) => Some((*queue, *slot)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(begin, [(QueueType::Graphics, 0)]);
        assert!(!events.iter().any(|e| matches!(e, Event::Barriers(_, buffers, _) if buffers.iter().any(|barrier| barrier.queue_transfer.is_some()))));
        assert!(events.iter().any(|e| matches!(e, Event::Submit { waits, signals, .. } if waits.is_empty() && signals.is_empty())));
    }

    #[test]
    fn independent_physical_queues_submit_without_waiting_on_each_other() {
        let mut device = MockDevice::new(true);
        let mut executor = GraphExecutor::new(&mut device);
        let mut graph = GraphBuilder::new();
        for queue in [QueueType::Graphics, QueueType::Compute, QueueType::Transfer] {
            graph.add_pass(format!("{queue:?}"), queue, true);
        }
        unsafe { executor.execute(&graph, ExecuteOptions::default(), None) }.unwrap();
        let queues = executor
            .device()
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Submit {
                    queue,
                    waits,
                    signals,
                    ..
                } => {
                    assert!(waits.is_empty() && signals.is_empty());
                    Some(*queue)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            queues,
            [QueueType::Graphics, QueueType::Compute, QueueType::Transfer]
        );
    }

    #[test]
    fn presents_the_acquired_target_in_its_only_batch() {
        let mut device = MockDevice::new(true);
        let mut executor = GraphExecutor::new(&mut device);
        let mut swapchain = MockSwapchain::new([4; 2]);
        let AcquireResult::Ready(frame) = swapchain.acquire(executor.device_mut(), 0).unwrap()
        else {
            panic!()
        };
        let mut graph = GraphBuilder::new();
        let render = graph.add_pass("present", QueueType::Graphics, false);
        let target = graph
            .present_target("backbuffer", frame, swapchain.format())
            .unwrap();
        let clear = LoadOp::Clear([0.0; 4]);
        let target = graph
            .write_texture(
                render,
                target,
                TextureAccess::ColorAttachment {
                    load: clear,
                    blend: false,
                },
            )
            .unwrap();
        graph
            .set_recording(render, move |encoder, resources| {
                let (texture, desc) = resources.texture(target)?;
                encoder.begin_rendering(&RenderingInfo {
                    area: Rect {
                        origin: [0; 2],
                        extent: desc.extent,
                    },
                    colors: &[ColorAttachment {
                        texture,
                        ops: AttachmentOps {
                            load: clear,
                            store: StoreOp::Store,
                        },
                    }],
                    depth_stencil: None,
                })?;
                encoder.end_rendering()?;
                Ok(())
            })
            .unwrap();
        unsafe { executor.execute(&graph, ExecuteOptions::default(), Some(&mut swapchain)) }
            .unwrap();
        let events = &executor.device().events;
        let submits = events
            .iter()
            .filter(|e| matches!(e, Event::Submit { .. }))
            .collect::<Vec<_>>();
        assert!(
            matches!(&submits[..], [Event::Submit { present: Some(found), .. }] if *found == frame)
        );
        assert!(events.iter().any(|e| matches!(e, Event::Barriers(_, _, textures) if textures
            .iter().any(|barrier| barrier.old_layout == frame.previous_layout && barrier.new_layout == TextureLayout::ColorAttachment))));
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Barriers(_, _, textures) if textures
            .iter().any(|barrier| barrier.new_layout == TextureLayout::Present))));
        swapchain.close(executor.device_mut()).unwrap();
    }
}
