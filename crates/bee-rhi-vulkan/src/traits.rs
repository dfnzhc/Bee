use crate::{VulkanDevice, VulkanEncoder, VulkanSwapchain};
use bee_rhi::*;
use std::{ops::Range, rc::Rc, time::Duration};

macro_rules! forward {
    ($(fn $name:ident($this:ident: $receiver:ty $(, $arg:ident: $ty:ty)*) -> $output:ty;)*) => {
        $(fn $name($this: $receiver, $($arg: $ty),*) -> $output {
            Self::$name($this, $($arg),*)
        })*
    };
}

impl Device for VulkanDevice {
    type Encoder<'a> = VulkanEncoder<'a>;
    type Swapchain = VulkanSwapchain;

    forward! {
        fn capabilities(self: &Self) -> &DeviceCapabilities;
        fn buffer_memory_requirements(self: &Self, desc: &BufferDesc) -> Result<MemoryRequirements>;
        fn texture_memory_requirements(self: &Self, desc: &TextureDesc) -> Result<MemoryRequirements>;
        fn create_heap(self: &mut Self, desc: &HeapDesc) -> Result<HeapId>;
        fn destroy_heap(self: &mut Self, heap: HeapId) -> Result<()>;
        fn create_buffer(self: &mut Self, desc: &BufferDesc) -> Result<BufferId>;
        fn create_texture(self: &mut Self, desc: &TextureDesc) -> Result<TextureId>;
        fn create_placed_buffer(self: &mut Self, heap: HeapId, offset: u64, desc: &BufferDesc) -> Result<BufferId>;
        fn create_placed_texture(self: &mut Self, heap: HeapId, offset: u64, desc: &TextureDesc) -> Result<TextureId>;
        fn destroy_buffer(self: &mut Self, buffer: BufferId) -> Result<()>;
        fn destroy_texture(self: &mut Self, texture: TextureId) -> Result<()>;
        fn create_sampler(self: &mut Self, desc: &SamplerDesc) -> Result<SamplerId>;
        fn destroy_sampler(self: &mut Self, sampler: SamplerId) -> Result<()>;
        fn buffer_index(self: &Self, buffer: BufferId) -> Result<BindlessIndex>;
        fn texture_index(self: &Self, texture: TextureId, kind: BindlessKind) -> Result<BindlessIndex>;
        fn sampler_index(self: &Self, sampler: SamplerId) -> Result<BindlessIndex>;
        fn tlas_index(self: &Self, tlas: TlasId) -> Result<BindlessIndex>;
        fn destroy_pipeline(self: &mut Self, pipeline: PipelineId) -> Result<()>;
        fn load_pipeline_cache(self: &mut Self, cache: &PipelineCache) -> Result<()>;
        fn export_pipeline_cache(self: &Self) -> Result<PipelineCache>;
        fn blas_sizes(self: &Self, desc: &BlasDesc<'_>) -> Result<AccelerationSizes>;
        fn tlas_sizes(self: &Self, instance_count: u32, allow_update: bool) -> Result<AccelerationSizes>;
        fn create_blas(self: &mut Self, size: u64) -> Result<BlasId>;
        fn create_tlas(self: &mut Self, size: u64) -> Result<TlasId>;
        fn encode_instances(self: &Self, instances: &[AccelerationInstance]) -> Result<Vec<u8>>;
        fn destroy_blas(self: &mut Self, blas: BlasId) -> Result<()>;
        fn destroy_tlas(self: &mut Self, tlas: TlasId) -> Result<()>;
        fn create_timeline(self: &mut Self, initial_value: u64) -> Result<TimelineId>;
        fn timeline_value(self: &Self, timeline: TimelineId) -> Result<u64>;
        fn wait_timeline(self: &Self, timeline: TimelineId, value: u64, timeout: Duration) -> Result<()>;
        fn destroy_timeline(self: &mut Self, timeline: TimelineId) -> Result<()>;
        fn collect_garbage(self: &mut Self) -> Result<()>;
        fn wait_idle(self: &mut Self) -> Result<()>;
        fn wait_frame_slot(self: &mut Self, frame_slot: u32) -> Result<()>;
        fn create_timestamp_pool(self: &mut Self, count: u32) -> Result<Option<QueryPoolId>>;
        fn timestamp_duration(self: &Self, pool: QueryPoolId, queue: QueueType, start: u32, end: u32) -> Result<Option<Duration>>;
        fn destroy_query_pool(self: &mut Self, pool: QueryPoolId) -> Result<()>;
        fn create_swapchain(self: &mut Self, window: Rc<dyn Window>, desc: &SwapchainDesc) -> Result<VulkanSwapchain>;
    }

    unsafe fn write_buffer(&mut self, dst: BufferSlice, data: &[u8]) -> Result<()> {
        unsafe { Self::write_buffer(self, dst, data) }
    }

    unsafe fn read_buffer(&self, src: BufferSlice, data: &mut [u8]) -> Result<()> {
        unsafe { Self::read_buffer(self, src, data) }
    }

    unsafe fn create_pipeline(&mut self, desc: &PipelineDesc<'_>) -> Result<PipelineId> {
        unsafe { Self::create_pipeline(self, desc) }
    }

    unsafe fn begin_commands(
        &mut self,
        queue: QueueType,
        frame_slot: u32,
    ) -> Result<Self::Encoder<'_>> {
        unsafe { Self::begin_commands(self, queue, frame_slot) }
    }
}

impl CommandEncoder for VulkanEncoder<'_> {
    forward! {
        fn barriers(self: &mut Self, batch: &BarrierBatch<'_>) -> Result<()>;
        fn copy_buffer(self: &mut Self, src: BufferSlice, dst: BufferSlice) -> Result<()>;
        fn copy_buffer_to_texture(self: &mut Self, src: BufferId, dst: TextureId, copy: BufferTextureCopy) -> Result<()>;
        fn copy_texture_to_buffer(self: &mut Self, src: TextureId, dst: BufferId, copy: BufferTextureCopy) -> Result<()>;
        fn begin_rendering(self: &mut Self, info: &RenderingInfo<'_>) -> Result<()>;
        fn set_scissor(self: &mut Self, rect: Rect) -> Result<()>;
        fn end_rendering(self: &mut Self) -> Result<()>;
        fn bind_pipeline(self: &mut Self, pipeline: PipelineId) -> Result<()>;
        fn push_constants(self: &mut Self, offset: u32, bytes: &[u8]) -> Result<()>;
        fn bind_index_buffer(self: &mut Self, buffer: BufferSlice, format: IndexFormat) -> Result<()>;
        fn draw(self: &mut Self, vertices: Range<u32>, instances: Range<u32>) -> Result<()>;
        fn draw_indexed(self: &mut Self, indices: Range<u32>, vertex_offset: i32, instances: Range<u32>) -> Result<()>;
        fn dispatch(self: &mut Self, groups: [u32; 3]) -> Result<()>;
        fn build_blas(self: &mut Self, dst: BlasId, desc: &BlasDesc<'_>, scratch: BufferSlice) -> Result<()>;
        fn update_blas(self: &mut Self, dst: BlasId, desc: &BlasDesc<'_>, scratch: BufferSlice) -> Result<()>;
        fn build_tlas(self: &mut Self, dst: TlasId, desc: &TlasDesc, scratch: BufferSlice) -> Result<()>;
        fn update_tlas(self: &mut Self, dst: TlasId, desc: &TlasDesc, scratch: BufferSlice) -> Result<()>;
        fn trace_rays(self: &mut Self, extent: [u32; 3]) -> Result<()>;
        fn reset_timestamps(self: &mut Self, pool: QueryPoolId, indices: Range<u32>) -> Result<()>;
        fn write_timestamp(self: &mut Self, pool: QueryPoolId, index: u32, stage: PipelineStage) -> Result<()>;
        fn submit(self: Self, info: &SubmitInfo<'_>) -> Result<()>;
    }
}
