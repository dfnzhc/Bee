use crate::*;
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ResourceState {
    pub stages: PipelineStage,
    pub access: Access,
}

impl ResourceState {
    pub const fn new(stages: PipelineStage, access: Access) -> Self {
        Self { stages, access }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MemoryBarrier {
    pub before: ResourceState,
    pub after: ResourceState,
}

#[derive(Clone, Copy, Debug)]
pub struct QueueTransfer {
    pub source: QueueType,
    pub destination: QueueType,
}

#[derive(Clone, Copy, Debug)]
pub struct BufferBarrier {
    pub buffer: BufferSlice,
    pub before: ResourceState,
    pub after: ResourceState,
    pub queue_transfer: Option<QueueTransfer>,
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub struct TextureAspect: u8 {
        const COLOR = 1;
        const DEPTH = 2;
        const STENCIL = 4;
    }
}

#[derive(Clone, Debug)]
pub struct TextureRange {
    pub aspects: TextureAspect,
    pub mips: Range<u32>,
    pub layers: Range<u32>,
}

#[derive(Clone, Debug)]
pub struct TextureBarrier {
    pub texture: TextureId,
    pub range: TextureRange,
    pub before: ResourceState,
    pub after: ResourceState,
    pub old_layout: TextureLayout,
    pub new_layout: TextureLayout,
    pub queue_transfer: Option<QueueTransfer>,
}

/// 显存别名可用全局内存屏障衔接，纹理另需声明新布局。
#[derive(Clone, Copy, Debug, Default)]
pub struct BarrierBatch<'a> {
    pub memory: &'a [MemoryBarrier],
    pub buffers: &'a [BufferBarrier],
    pub textures: &'a [TextureBarrier],
}

#[derive(Clone, Copy, Debug)]
pub enum LoadOp<T> {
    Load,
    Clear(T),
    Discard,
}

#[derive(Clone, Copy, Debug)]
pub enum StoreOp {
    Store,
    Discard,
}

#[derive(Clone, Copy, Debug)]
pub struct AttachmentOps<T> {
    pub load: LoadOp<T>,
    pub store: StoreOp,
}

#[derive(Clone, Copy, Debug)]
pub struct ColorAttachment {
    pub texture: TextureId,
    pub ops: AttachmentOps<[f32; 4]>,
}

#[derive(Clone, Copy, Debug)]
pub struct DepthStencilAttachment {
    pub texture: TextureId,
    pub depth: Option<AttachmentOps<f32>>,
    pub stencil: Option<AttachmentOps<u32>>,
    pub read_only: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub origin: [u32; 2],
    pub extent: [u32; 2],
}

impl Rect {
    /// 判断非空子矩形是否完全位于此区域内。
    pub fn contains(self, rect: Self) -> bool {
        (0..2).all(|axis| {
            let Some(offset) = rect.origin[axis].checked_sub(self.origin[axis]) else {
                return false;
            };
            rect.extent[axis] > 0 && rect.extent[axis] <= self.extent[axis].saturating_sub(offset)
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RenderingInfo<'a> {
    pub area: Rect,
    pub colors: &'a [ColorAttachment],
    pub depth_stencil: Option<DepthStencilAttachment>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SubmitInfo<'a> {
    pub wait_timelines: &'a [(TimelineId, u64, PipelineStage)],
    /// 完成阶段应覆盖该时间点保护的所有 GPU 访问。
    pub signal_timelines: &'a [(TimelineId, u64, PipelineStage)],
}

#[derive(Clone, Copy, Debug)]
pub struct BufferTextureCopy {
    pub buffer_offset: u64,
    pub aspect: TextureAspect,
    pub mip: u32,
    pub layer: u32,
    pub area: Rect,
}

/// 命令遵守 [`Device::begin_commands`] 的状态与同步约定。
pub trait CommandEncoder: Sized {
    fn barriers(&mut self, batch: &BarrierBatch<'_>) -> Result<()>;
    fn copy_buffer(&mut self, src: BufferSlice, dst: BufferSlice) -> Result<()>;
    fn copy_buffer_to_texture(
        &mut self,
        src: BufferId,
        dst: TextureId,
        copy: BufferTextureCopy,
    ) -> Result<()>;
    fn copy_texture_to_buffer(
        &mut self,
        src: TextureId,
        dst: BufferId,
        copy: BufferTextureCopy,
    ) -> Result<()>;
    fn begin_rendering(&mut self, info: &RenderingInfo<'_>) -> Result<()>;
    /// 在当前渲染区域内设置非空裁剪矩形，仅影响后续绘制。
    fn set_scissor(&mut self, rect: Rect) -> Result<()>;
    fn end_rendering(&mut self) -> Result<()>;
    fn bind_pipeline(&mut self, pipeline: PipelineId) -> Result<()>;
    fn push_constants(&mut self, offset: u32, bytes: &[u8]) -> Result<()>;
    fn bind_index_buffer(&mut self, buffer: BufferSlice, format: IndexFormat) -> Result<()>;
    fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) -> Result<()>;
    fn draw_indexed(
        &mut self,
        indices: Range<u32>,
        vertex_offset: i32,
        instances: Range<u32>,
    ) -> Result<()>;
    fn dispatch(&mut self, groups: [u32; 3]) -> Result<()>;
    fn build_blas(&mut self, dst: BlasId, desc: &BlasDesc<'_>, scratch: BufferSlice) -> Result<()>;
    fn update_blas(&mut self, dst: BlasId, desc: &BlasDesc<'_>, scratch: BufferSlice)
        -> Result<()>;
    fn build_tlas(&mut self, dst: TlasId, desc: &TlasDesc, scratch: BufferSlice) -> Result<()>;
    fn update_tlas(&mut self, dst: TlasId, desc: &TlasDesc, scratch: BufferSlice) -> Result<()>;
    fn trace_rays(&mut self, extent: [u32; 3]) -> Result<()>;
    fn reset_timestamps(&mut self, pool: QueryPoolId, indices: Range<u32>) -> Result<()>;
    fn write_timestamp(
        &mut self,
        pool: QueryPoolId,
        index: u32,
        stage: PipelineStage,
    ) -> Result<()>;
    fn submit(self, info: &SubmitInfo<'_>) -> Result<()>;
}
