use crate::*;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub struct BufferDesc {
    pub size: u64,
    pub usage: BufferUsage,
    pub location: MemoryLocation,
}

#[derive(Clone, Copy, Debug)]
pub struct BufferSlice {
    pub buffer: BufferId,
    pub offset: u64,
    pub size: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct TextureDesc {
    pub extent: [u32; 2],
    pub mips: u32,
    pub layers: u32,
    pub format: Format,
    pub usage: TextureUsage,
    pub location: MemoryLocation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Filter {
    Nearest,
    Linear,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AddressMode {
    ClampToEdge,
    Repeat,
    MirroredRepeat,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct SamplerDesc {
    pub min: Filter,
    pub mag: Filter,
    pub mip: Filter,
    pub address: [AddressMode; 3],
}

#[derive(Clone, Copy, Debug)]
pub struct MemoryRequirements {
    pub size: u64,
    pub alignment: u64,
    /// 相同设备的资源可按位交集求得公共内存类型。
    pub memory_types: u32,
    pub requires_dedicated: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct HeapDesc {
    pub size: u64,
    pub memory_types: u32,
    pub location: MemoryLocation,
}

#[derive(Clone, Copy, Debug)]
pub enum IndexFormat {
    Uint16,
    Uint32,
}

#[derive(Clone, Copy, Debug)]
pub struct BlasTriangles {
    /// 顶点位置为三个连续的 `f32`。
    pub vertices: BufferSlice,
    pub vertex_stride: u64,
    pub vertex_count: u32,
    pub indices: Option<(BufferSlice, IndexFormat)>,
    pub triangle_count: u32,
    pub opaque: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct BlasDesc<'a> {
    pub triangles: &'a [BlasTriangles],
    pub allow_update: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct AccelerationInstance {
    pub blas: BlasId,
    /// 行优先的仿射变换。
    pub transform: [[f32; 4]; 3],
    pub custom_index: u32,
    pub mask: u8,
    pub hit_group_offset: u32,
    /// 网格局部空间的正面绕序，不随实例镜像变换改变。
    pub front_face: FrontFace,
    /// 允许射线请求对该实例剔除背面。
    pub cull_back_faces: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct TlasDesc {
    pub instances: BufferSlice,
    pub instance_count: u32,
    pub allow_update: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct AccelerationSizes {
    pub structure: u64,
    pub build_scratch: u64,
    pub update_scratch: u64,
    pub scratch_alignment: u64,
}

pub trait Window: HasDisplayHandle + HasWindowHandle {}

impl<T: HasDisplayHandle + HasWindowHandle> Window for T {}

#[derive(Clone, Copy, Debug)]
pub struct SwapchainDesc {
    pub extent: [u32; 2],
    pub frame_slots: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AcquiredFrame {
    /// 图像仅可在本次获取对应的呈现命令中使用，由交换链负责销毁。
    pub texture: TextureId,
    pub extent: [u32; 2],
    pub previous_layout: TextureLayout,
    pub frame_slot: u32,
    /// 交换链负责验证该凭据仍对应当前获取的图像。
    pub serial: u64,
}

#[derive(Clone, Copy, Debug)]
pub enum AcquireResult {
    Ready(AcquiredFrame),
    Minimized,
    Retry,
}

pub trait Swapchain {
    type Device: Device<Swapchain = Self>;

    fn format(&self) -> Format;
    fn resize(&mut self, extent: [u32; 2]);
    fn acquire(&mut self, device: &mut Self::Device, frame_slot: u32) -> Result<AcquireResult>;
    /// 将图像获取与呈现所需的同步附加到本次提交。
    fn present(
        &mut self,
        encoder: <Self::Device as Device>::Encoder<'_>,
        frame: AcquiredFrame,
        info: &SubmitInfo<'_>,
    ) -> Result<()>;
    fn close(self, device: &mut Self::Device) -> Result<()>;
}

pub trait Device: Sized {
    type Encoder<'a>: CommandEncoder
    where
        Self: 'a;
    type Swapchain: Swapchain<Device = Self>;

    fn capabilities(&self) -> &DeviceCapabilities;

    fn buffer_memory_requirements(&self, desc: &BufferDesc) -> Result<MemoryRequirements>;
    fn texture_memory_requirements(&self, desc: &TextureDesc) -> Result<MemoryRequirements>;
    fn create_heap(&mut self, desc: &HeapDesc) -> Result<HeapId>;
    fn destroy_heap(&mut self, heap: HeapId) -> Result<()>;
    fn create_buffer(&mut self, desc: &BufferDesc) -> Result<BufferId>;
    fn create_texture(&mut self, desc: &TextureDesc) -> Result<TextureId>;
    fn create_placed_buffer(
        &mut self,
        heap: HeapId,
        offset: u64,
        desc: &BufferDesc,
    ) -> Result<BufferId>;
    fn create_placed_texture(
        &mut self,
        heap: HeapId,
        offset: u64,
        desc: &TextureDesc,
    ) -> Result<TextureId>;
    fn destroy_buffer(&mut self, buffer: BufferId) -> Result<()>;
    fn destroy_texture(&mut self, texture: TextureId) -> Result<()>;
    /// # Safety
    /// 调用方须保证 GPU 不再访问该范围。
    unsafe fn write_buffer(&mut self, dst: BufferSlice, data: &[u8]) -> Result<()>;
    /// # Safety
    /// 调用方须保证 GPU 对该范围的写入已完成且对主机可见。
    unsafe fn read_buffer(&self, src: BufferSlice, data: &mut [u8]) -> Result<()>;

    fn create_sampler(&mut self, desc: &SamplerDesc) -> Result<SamplerId>;
    fn destroy_sampler(&mut self, sampler: SamplerId) -> Result<()>;
    fn buffer_index(&self, buffer: BufferId) -> Result<BindlessIndex>;
    fn texture_index(&self, texture: TextureId, kind: BindlessKind) -> Result<BindlessIndex>;
    fn sampler_index(&self, sampler: SamplerId) -> Result<BindlessIndex>;
    fn tlas_index(&self, tlas: TlasId) -> Result<BindlessIndex>;

    /// # Safety
    /// 字节码必须有效，且反射数据必须与该字节码相符。
    unsafe fn create_pipeline(&mut self, desc: &PipelineDesc<'_>) -> Result<PipelineId>;
    fn destroy_pipeline(&mut self, pipeline: PipelineId) -> Result<()>;
    fn load_pipeline_cache(&mut self, cache: &PipelineCache) -> Result<()>;
    fn export_pipeline_cache(&self) -> Result<PipelineCache>;

    fn blas_sizes(&self, desc: &BlasDesc<'_>) -> Result<AccelerationSizes>;
    fn tlas_sizes(&self, instance_count: u32, allow_update: bool) -> Result<AccelerationSizes>;
    fn create_blas(&mut self, size: u64) -> Result<BlasId>;
    fn create_tlas(&mut self, size: u64) -> Result<TlasId>;
    fn encode_instances(&self, instances: &[AccelerationInstance]) -> Result<Vec<u8>>;
    fn destroy_blas(&mut self, blas: BlasId) -> Result<()>;
    fn destroy_tlas(&mut self, tlas: TlasId) -> Result<()>;

    fn create_timeline(&mut self, initial_value: u64) -> Result<TimelineId>;
    fn timeline_value(&self, timeline: TimelineId) -> Result<u64>;
    fn wait_timeline(&self, timeline: TimelineId, value: u64, timeout: Duration) -> Result<()>;
    fn destroy_timeline(&mut self, timeline: TimelineId) -> Result<()>;
    fn collect_garbage(&mut self) -> Result<()>;
    fn wait_idle(&mut self) -> Result<()>;

    /// 在开始新一帧前等待该帧槽先前提交的工作。后端默认等待整个设备。
    fn wait_frame_slot(&mut self, _frame_slot: u32) -> Result<()> {
        self.wait_idle()
    }

    /// 返回 `None` 表示设备不支持时间戳查询。
    fn create_timestamp_pool(&mut self, count: u32) -> Result<Option<QueryPoolId>>;
    fn timestamp_duration(
        &self,
        pool: QueryPoolId,
        queue: QueueType,
        start: u32,
        end: u32,
    ) -> Result<Option<Duration>>;
    fn destroy_query_pool(&mut self, pool: QueryPoolId) -> Result<()>;

    /// # Safety
    /// 调用方须提供有效的资源状态、队列所有权和跨提交同步，并确保着色器仅访问
    /// 有效的资源和范围。复用帧槽资源前须通过 [`Self::wait_frame_slot`] 或 Timeline
    /// 确认先前工作完成。加速结构引用的底层结构须存活到最后一次 GPU 使用结束。
    unsafe fn begin_commands(
        &mut self,
        queue: QueueType,
        frame_slot: u32,
    ) -> Result<Self::Encoder<'_>>;

    fn create_swapchain(
        &mut self,
        window: Rc<dyn Window>,
        desc: &SwapchainDesc,
    ) -> Result<Self::Swapchain>;
}
