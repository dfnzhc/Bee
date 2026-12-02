pub use crate::graph::Physical;
use bee_rhi::*;
use std::{collections::HashMap, ops::Range, rc::Rc, time::Duration};

pub type TimelinePoint = (TimelineId, u64, PipelineStage);

#[derive(Debug)]
pub enum Event {
    Heap(HeapId, HeapDesc),
    DropHeap(HeapId),
    Allocate(Physical),
    Place(Physical, HeapId, u64),
    Destroy(Physical),
    WaitSlot(u32),
    Begin(QueueType, u32),
    Barriers(Vec<MemoryBarrier>, Vec<BufferBarrier>, Vec<TextureBarrier>),
    Constants(u32, Vec<u8>),
    Scissor(Rect),
    DrawIndexed(Range<u32>, i32, Range<u32>),
    Dispatch([u32; 3]),
    ResetQueries(QueryPoolId, Range<u32>),
    Timestamp(QueryPoolId, u32, PipelineStage),
    Submit {
        queue: QueueType,
        slot: u32,
        waits: Vec<TimelinePoint>,
        signals: Vec<TimelinePoint>,
        present: Option<AcquiredFrame>,
    },
}

pub struct MockDevice {
    pub caps: DeviceCapabilities,
    pub events: Vec<Event>,
    pub buffer_req: Option<MemoryRequirements>,
    pub texture_req: Option<MemoryRequirements>,
    next: u32,
    timelines: HashMap<TimelineId, u64>,
    queries: HashMap<QueryPoolId, Vec<Option<u64>>>,
    ticks: u64,
}

impl MockDevice {
    pub fn new(separate_queues: bool) -> Self {
        let queue = |group| QueueInfo {
            group: if separate_queues { group } else { 0 },
            timestamp_bits: 64,
        };
        Self {
            caps: DeviceCapabilities {
                adapter_name: "Mock".into(),
                api_version: [0; 3],
                device_local_bytes: u64::MAX,
                queues: QueueTopology {
                    graphics: queue(0),
                    compute: queue(1),
                    transfer: queue(2),
                },
                bindless: BindlessLimits::MAX,
                ray_tracing: RayTracingSupport::Available,
            },
            events: Vec::new(),
            buffer_req: None,
            texture_req: None,
            next: 0,
            timelines: HashMap::new(),
            queries: HashMap::new(),
            ticks: 0,
        }
    }

    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next
    }
}

fn unsupported<T>() -> Result<T> {
    Err(Error::Unsupported(
        "operation not simulated by MockDevice".into(),
    ))
}

impl Device for MockDevice {
    type Encoder<'a> = MockEncoder<'a>;
    type Swapchain = MockSwapchain;

    fn capabilities(&self) -> &DeviceCapabilities {
        &self.caps
    }

    fn buffer_memory_requirements(&self, desc: &BufferDesc) -> Result<MemoryRequirements> {
        Ok(self.buffer_req.unwrap_or(MemoryRequirements {
            size: desc.size,
            alignment: 16,
            memory_types: 1,
            requires_dedicated: false,
        }))
    }

    fn texture_memory_requirements(&self, desc: &TextureDesc) -> Result<MemoryRequirements> {
        Ok(self.texture_req.unwrap_or(MemoryRequirements {
            size: desc.extent.into_iter().map(u64::from).product::<u64>() * 4,
            alignment: 16,
            memory_types: 1,
            requires_dedicated: false,
        }))
    }

    fn create_heap(&mut self, desc: &HeapDesc) -> Result<HeapId> {
        let id = HeapId::from_parts(self.id(), 1);
        self.events.push(Event::Heap(id, *desc));
        Ok(id)
    }

    fn destroy_heap(&mut self, heap: HeapId) -> Result<()> {
        self.events.push(Event::DropHeap(heap));
        Ok(())
    }

    fn create_buffer(&mut self, _: &BufferDesc) -> Result<BufferId> {
        let id = BufferId::from_parts(self.id(), 1);
        self.events.push(Event::Allocate(Physical::Buffer(id)));
        Ok(id)
    }

    fn create_texture(&mut self, _: &TextureDesc) -> Result<TextureId> {
        let id = TextureId::from_parts(self.id(), 1);
        self.events.push(Event::Allocate(Physical::Texture(id)));
        Ok(id)
    }

    fn create_placed_buffer(
        &mut self,
        heap: HeapId,
        offset: u64,
        _: &BufferDesc,
    ) -> Result<BufferId> {
        let id = BufferId::from_parts(self.id(), 1);
        self.events
            .push(Event::Place(Physical::Buffer(id), heap, offset));
        Ok(id)
    }

    fn create_placed_texture(
        &mut self,
        heap: HeapId,
        offset: u64,
        _: &TextureDesc,
    ) -> Result<TextureId> {
        let id = TextureId::from_parts(self.id(), 1);
        self.events
            .push(Event::Place(Physical::Texture(id), heap, offset));
        Ok(id)
    }

    fn destroy_buffer(&mut self, id: BufferId) -> Result<()> {
        self.events.push(Event::Destroy(Physical::Buffer(id)));
        Ok(())
    }

    fn destroy_texture(&mut self, id: TextureId) -> Result<()> {
        self.events.push(Event::Destroy(Physical::Texture(id)));
        Ok(())
    }

    fn buffer_index(&self, buffer: BufferId) -> Result<BindlessIndex> {
        Ok(BindlessIndex(buffer.parts().0))
    }

    fn texture_index(&self, texture: TextureId, _: BindlessKind) -> Result<BindlessIndex> {
        Ok(BindlessIndex(texture.parts().0))
    }

    fn create_timeline(&mut self, initial: u64) -> Result<TimelineId> {
        let id = TimelineId::from_parts(self.id(), 1);
        self.timelines.insert(id, initial);
        Ok(id)
    }

    fn timeline_value(&self, timeline: TimelineId) -> Result<u64> {
        Ok(self.timelines[&timeline])
    }

    fn wait_timeline(&self, timeline: TimelineId, value: u64, _: Duration) -> Result<()> {
        if self.timeline_value(timeline)? < value {
            Err(Error::Timeout)
        } else {
            Ok(())
        }
    }

    fn destroy_timeline(&mut self, timeline: TimelineId) -> Result<()> {
        self.timelines.remove(&timeline);
        Ok(())
    }

    fn collect_garbage(&mut self) -> Result<()> {
        Ok(())
    }
    fn wait_idle(&mut self) -> Result<()> {
        Ok(())
    }

    fn wait_frame_slot(&mut self, slot: u32) -> Result<()> {
        self.events.push(Event::WaitSlot(slot));
        Ok(())
    }

    fn create_timestamp_pool(&mut self, count: u32) -> Result<Option<QueryPoolId>> {
        if [
            self.caps.queues.graphics,
            self.caps.queues.compute,
            self.caps.queues.transfer,
        ]
        .iter()
        .all(|queue| queue.timestamp_bits == 0)
        {
            return Ok(None);
        }
        let id = QueryPoolId::from_parts(self.id(), 1);
        self.queries.insert(id, vec![None; count as usize]);
        Ok(Some(id))
    }

    fn timestamp_duration(
        &self,
        pool: QueryPoolId,
        _: QueueType,
        start: u32,
        end: u32,
    ) -> Result<Option<Duration>> {
        let timestamps = &self.queries[&pool];
        Ok(timestamps[start as usize]
            .zip(timestamps[end as usize])
            .map(|(start, end)| Duration::from_nanos(end - start)))
    }

    fn destroy_query_pool(&mut self, pool: QueryPoolId) -> Result<()> {
        self.queries.remove(&pool);
        Ok(())
    }

    unsafe fn begin_commands(&mut self, queue: QueueType, slot: u32) -> Result<MockEncoder<'_>> {
        self.events.push(Event::Begin(queue, slot));
        Ok(MockEncoder {
            device: self,
            queue,
            slot,
            render_area: None,
        })
    }

    fn create_swapchain(
        &mut self,
        _: Rc<dyn Window>,
        desc: &SwapchainDesc,
    ) -> Result<MockSwapchain> {
        Ok(MockSwapchain::new(desc.extent))
    }

    unsafe fn write_buffer(&mut self, _: BufferSlice, _: &[u8]) -> Result<()> {
        unsupported()
    }
    unsafe fn read_buffer(&self, _: BufferSlice, _: &mut [u8]) -> Result<()> {
        unsupported()
    }
    fn create_sampler(&mut self, _: &SamplerDesc) -> Result<SamplerId> {
        unsupported()
    }
    fn destroy_sampler(&mut self, _: SamplerId) -> Result<()> {
        unsupported()
    }
    fn sampler_index(&self, _: SamplerId) -> Result<BindlessIndex> {
        unsupported()
    }
    fn tlas_index(&self, _: TlasId) -> Result<BindlessIndex> {
        unsupported()
    }
    unsafe fn create_pipeline(&mut self, _: &PipelineDesc<'_>) -> Result<PipelineId> {
        unsupported()
    }
    fn destroy_pipeline(&mut self, _: PipelineId) -> Result<()> {
        unsupported()
    }
    fn load_pipeline_cache(&mut self, _: &PipelineCache) -> Result<()> {
        unsupported()
    }
    fn export_pipeline_cache(&self) -> Result<PipelineCache> {
        unsupported()
    }
    fn blas_sizes(&self, _: &BlasDesc<'_>) -> Result<AccelerationSizes> {
        unsupported()
    }
    fn tlas_sizes(&self, _: u32, _: bool) -> Result<AccelerationSizes> {
        unsupported()
    }
    fn create_blas(&mut self, _: u64) -> Result<BlasId> {
        unsupported()
    }
    fn create_tlas(&mut self, _: u64) -> Result<TlasId> {
        unsupported()
    }
    fn encode_instances(&self, _: &[AccelerationInstance]) -> Result<Vec<u8>> {
        unsupported()
    }
    fn destroy_blas(&mut self, _: BlasId) -> Result<()> {
        unsupported()
    }
    fn destroy_tlas(&mut self, _: TlasId) -> Result<()> {
        unsupported()
    }
}

pub struct MockEncoder<'a> {
    device: &'a mut MockDevice,
    queue: QueueType,
    slot: u32,
    render_area: Option<Rect>,
}

impl MockEncoder<'_> {
    fn finish(self, info: &SubmitInfo<'_>, present: Option<AcquiredFrame>) -> Result<()> {
        for &(timeline, value, _) in info.wait_timelines {
            self.device.wait_timeline(timeline, value, Duration::ZERO)?;
        }
        for &(timeline, value, _) in info.signal_timelines {
            assert!(value > self.device.timeline_value(timeline)?);
            *self.device.timelines.get_mut(&timeline).unwrap() = value;
        }
        self.device.events.push(Event::Submit {
            queue: self.queue,
            slot: self.slot,
            waits: info.wait_timelines.to_vec(),
            signals: info.signal_timelines.to_vec(),
            present,
        });
        Ok(())
    }
}

impl CommandEncoder for MockEncoder<'_> {
    fn barriers(&mut self, batch: &BarrierBatch<'_>) -> Result<()> {
        self.device.events.push(Event::Barriers(
            batch.memory.to_vec(),
            batch.buffers.to_vec(),
            batch.textures.to_vec(),
        ));
        Ok(())
    }

    fn push_constants(&mut self, offset: u32, bytes: &[u8]) -> Result<()> {
        self.device
            .events
            .push(Event::Constants(offset, bytes.to_vec()));
        Ok(())
    }

    fn dispatch(&mut self, groups: [u32; 3]) -> Result<()> {
        self.device.events.push(Event::Dispatch(groups));
        Ok(())
    }

    fn reset_timestamps(&mut self, pool: QueryPoolId, range: Range<u32>) -> Result<()> {
        self.device.queries.get_mut(&pool).unwrap()[range.start as usize..range.end as usize]
            .fill(None);
        self.device.events.push(Event::ResetQueries(pool, range));
        Ok(())
    }

    fn write_timestamp(
        &mut self,
        pool: QueryPoolId,
        index: u32,
        stages: PipelineStage,
    ) -> Result<()> {
        self.device.ticks += 1;
        self.device.queries.get_mut(&pool).unwrap()[index as usize] = Some(self.device.ticks);
        self.device
            .events
            .push(Event::Timestamp(pool, index, stages));
        Ok(())
    }

    fn submit(self, info: &SubmitInfo<'_>) -> Result<()> {
        self.finish(info, None)
    }

    fn copy_buffer(&mut self, _: BufferSlice, _: BufferSlice) -> Result<()> {
        Ok(())
    }
    fn copy_buffer_to_texture(
        &mut self,
        _: BufferId,
        _: TextureId,
        _: BufferTextureCopy,
    ) -> Result<()> {
        Ok(())
    }
    fn copy_texture_to_buffer(
        &mut self,
        _: TextureId,
        _: BufferId,
        _: BufferTextureCopy,
    ) -> Result<()> {
        Ok(())
    }
    fn begin_rendering(&mut self, info: &RenderingInfo<'_>) -> Result<()> {
        self.render_area = Some(info.area);
        Ok(())
    }
    fn set_scissor(&mut self, rect: Rect) -> Result<()> {
        if !self.render_area.is_some_and(|area| area.contains(rect)) {
            return Err(Error::Invalid(
                "scissor must be non-empty and inside the current render area".into(),
            ));
        }
        self.device.events.push(Event::Scissor(rect));
        Ok(())
    }
    fn end_rendering(&mut self) -> Result<()> {
        self.render_area = None;
        Ok(())
    }
    fn bind_pipeline(&mut self, _: PipelineId) -> Result<()> {
        Ok(())
    }
    fn bind_index_buffer(&mut self, _: BufferSlice, _: IndexFormat) -> Result<()> {
        Ok(())
    }
    fn draw(&mut self, _: Range<u32>, _: Range<u32>) -> Result<()> {
        Ok(())
    }
    fn draw_indexed(&mut self, indices: Range<u32>, base: i32, instances: Range<u32>) -> Result<()> {
        self.device
            .events
            .push(Event::DrawIndexed(indices, base, instances));
        Ok(())
    }
    fn build_blas(&mut self, _: BlasId, _: &BlasDesc<'_>, _: BufferSlice) -> Result<()> {
        unsupported()
    }
    fn update_blas(&mut self, _: BlasId, _: &BlasDesc<'_>, _: BufferSlice) -> Result<()> {
        unsupported()
    }
    fn build_tlas(&mut self, _: TlasId, _: &TlasDesc, _: BufferSlice) -> Result<()> {
        unsupported()
    }
    fn update_tlas(&mut self, _: TlasId, _: &TlasDesc, _: BufferSlice) -> Result<()> {
        unsupported()
    }
    fn trace_rays(&mut self, _: [u32; 3]) -> Result<()> {
        unsupported()
    }
}

pub struct MockSwapchain {
    extent: [u32; 2],
    texture: Option<TextureId>,
    serial: u64,
    frame: Option<AcquiredFrame>,
}

impl MockSwapchain {
    pub fn new(extent: [u32; 2]) -> Self {
        Self {
            extent,
            texture: None,
            serial: 0,
            frame: None,
        }
    }
}

impl Swapchain for MockSwapchain {
    type Device = MockDevice;

    fn format(&self) -> Format {
        Format::Rgba8Unorm
    }
    fn resize(&mut self, extent: [u32; 2]) {
        self.extent = extent;
    }

    fn acquire(&mut self, device: &mut MockDevice, frame_slot: u32) -> Result<AcquireResult> {
        assert!(self.frame.is_none());
        if self.extent.contains(&0) {
            return Ok(AcquireResult::Minimized);
        }
        let previous_layout = if self.texture.is_some() {
            TextureLayout::Present
        } else {
            TextureLayout::Undefined
        };
        if self.texture.is_none() {
            self.texture = Some(device.create_texture(&TextureDesc {
                extent: self.extent,
                mips: 1,
                layers: 1,
                format: self.format(),
                usage: TextureUsage::COLOR_ATTACHMENT,
                location: MemoryLocation::GpuOnly,
            })?);
        }
        self.serial += 1;
        let frame = AcquiredFrame {
            texture: self.texture.unwrap(),
            extent: self.extent,
            previous_layout,
            frame_slot,
            serial: self.serial,
        };
        self.frame = Some(frame);
        Ok(AcquireResult::Ready(frame))
    }

    fn present(
        &mut self,
        encoder: MockEncoder<'_>,
        frame: AcquiredFrame,
        info: &SubmitInfo<'_>,
    ) -> Result<()> {
        assert_eq!(self.frame.take(), Some(frame));
        assert_eq!(encoder.slot, frame.frame_slot);
        assert_eq!(encoder.queue, QueueType::Graphics);
        encoder.finish(info, Some(frame))
    }

    fn close(self, device: &mut MockDevice) -> Result<()> {
        if let Some(texture) = self.texture {
            device.destroy_texture(texture)?;
        }
        Ok(())
    }
}

#[test]
fn mock_records_owned_batches_and_submits_a_virtual_frame() {
    let mut device = MockDevice::new(true);
    assert_ne!(
        device.caps.queues.compute.group,
        device.caps.queues.graphics.group
    );
    assert_eq!(MockDevice::new(false).caps.queues.transfer.group, 0);
    let mut swapchain = MockSwapchain::new([2; 2]);
    let AcquireResult::Ready(frame) = swapchain.acquire(&mut device, 1).unwrap() else {
        panic!()
    };
    let pool = device.create_timestamp_pool(2).unwrap().unwrap();
    let timeline = device.create_timeline(0).unwrap();
    let mut encoder = unsafe { device.begin_commands(QueueType::Graphics, 1) }.unwrap();
    encoder.reset_timestamps(pool, 0..2).unwrap();
    encoder
        .write_timestamp(pool, 0, PipelineStage::COPY)
        .unwrap();
    encoder.barriers(&BarrierBatch::default()).unwrap();
    encoder
        .write_timestamp(pool, 1, PipelineStage::COPY)
        .unwrap();
    swapchain
        .present(
            encoder,
            frame,
            &SubmitInfo {
                signal_timelines: &[(timeline, 1, PipelineStage::ALL_COMMANDS)],
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(device.timeline_value(timeline).unwrap(), 1);
    assert_eq!(
        device
            .timestamp_duration(pool, QueueType::Graphics, 0, 1)
            .unwrap(),
        Some(Duration::from_nanos(1))
    );
    assert!(
        matches!(device.events.last(), Some(Event::Submit { slot: 1, present: Some(f), .. }) if *f == frame)
    );
}
