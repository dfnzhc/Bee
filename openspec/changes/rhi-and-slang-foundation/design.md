# Design

## Context

参见 [proposal.md](proposal.md) 了解本次重构的背景与动机。当前仓库包含四个既有 crate（`crates/bee`、`crates/renderer`、`crates/scene`、`crates/vulkan`），采用 GPUI + 旧版 Vulkan 1.0/1.2 封装 + CPU 读回呈现，其中 `bee-renderer` 直接依赖 `ash::vk` 与 `bee-vulkan`。

本变更是 Bee v2 架构演进的 **Stage 1（共 4 个独立提案中的第 1 个）**，为后续 Stage 2（纯基于 `bee-rhi` 的 SSA 声明式 Render Graph `bee-rg`）、Stage 3（句柄化场景与多端口光栅/路径追踪迁移）和 Stage 4（基于 `bee-rhi` + `bee-rg` 的通用 `egui` `UiPass` 与工作台切换）建立稳定、跨 API 友好且高性能的底层基础。本阶段保持既有 v1 crates 不被破坏，允许新旧代码在 Workspace 中安全共存。

## Goals / Non-Goals

**Goals:**
- 建立后端无关、句柄化、零传统包袱的薄抽象 `crates/bee-rhi`，并提前把 Stage 2 `bee-rg` 所需的全部底层原语（显式 `Heap`/`PlacedResource`、批量 Sync2 屏障、Timeline Semaphore、多队列、外部命令流加速结构构建、时间戳查询）设计到位。
- 建立以 Slang 为核心的 `crates/bee-shader`，通过统一产物与反射结构解耦编译器调用方式，首期用 `slangc` CLI 编译带优化的 SPIR-V，并定义兼顾 Vulkan 1.3 / DX12 SM6.6 / Metal 3 的统一 Bindless `u32` ABI。
- 建立以 **Vulkan 1.3 为最低基线** 的 `crates/bee-rhi-vulkan`，彻底解决 v1 的每帧对象重建、无显存子分配、宿主内存瓶颈、同步阻塞式加速结构更新与双显卡误选核显问题。
- 通过一个独立的 `winit` 原生 Swapchain 验证示例，在不依赖 GPUI 的前提下端到端跑通 `Slang + Bindless + Staging + Dynamic Rendering + Sync2 + Swapchain`，并经由 `VK_LAYER_KHRONOS_validation` 与 `VK_LAYER_VALIDATE_SYNC=1` 零错误验收。

**Non-Goals:**
- 不在本阶段实现 `bee-rg`（Render Graph）、`ModuleGraph` 多端口编排、完整光栅/路径追踪渲染模块或场景库重构。
- 不在本阶段实现 DirectX 12 或 Metal 后端代码（但用二者的硬件约束审查 `bee-rhi` 与 `bindless.slang` 的每一项接口）。
- 不在本阶段重写或修改 `crates/bee`（GPUI 工作台）或删除旧 `crates/vulkan` / `crates/renderer`。
- 不在本阶段接入 Slang C-API（预留隔离边界，待未来出现动态材质节点图需求再平滑切换）。

## Decisions

### 1. Workspace 分层与单向依赖守门规则

新增三个基础 crate 并加入根 `Cargo.toml` 的 workspace members：
- `crates/bee-rhi`：纯抽象接口与值类型，仅允许依赖 `raw-window-handle`、`bitflags`（或手写位标志）、`thiserror`、`serde`（可选）等无平台图形绑定的基础依赖，**严禁依赖 `ash`、`windows`、`winit`**。
- `crates/bee-shader`：负责调用 `slangc` CLI、管理头文件搜索路径、解析反射 JSON、产出后端无关的 `CompiledShader` 与校验 Bindless ABI 契约；可选作为构建期依赖与运行期热重编库复用。
- `crates/bee-rhi-vulkan`：依赖 `bee-rhi`、`bee-shader`、`ash`、`gpu-allocator`、`raw-window-handle`；其原生验证示例（`examples/native_swapchain.rs`）以 dev-dependency 引入 `winit`，不污染库本身依赖。

替代方案是在现有 `crates/vulkan` 上直接渐进修补。但旧 `crates/vulkan` 的公共 API 与 `crates/renderer`、`crates/bee` 强绑定（如 `Frame::rasterize`、`Frame::trace_paths`、`ReadbackBuffer`、`GraphImage`），原地大改会破坏既有工作台与测试，且难以一次剥离 `ash::vk` 泄露。并行新建干净的 v2 底层 crate 并在 Stage 4 整体切换退役旧层风险最低。

### 2. 句柄化薄 `bee-rhi` 接口模型与 Stage 2 预留契约

`bee-rhi` 采用**代际句柄（Generational Handle）+ SlotMap** 模式，而非为每个资源封装 `Arc<dyn Trait>`：
- 资源标识：`BufferId`、`TextureId`、`SamplerId`、`PipelineId`、`HeapId`、`BlasId`、`TlasId`、`TimelineId`、`QueryPoolId`，均为 `Copy + Eq + Hash` 的轻量 64 位（`index: u32, generation: u32`）值类型，消除命令录制热路径上的堆分配、原子引用计数和虚表分发。
- 显式 `Heap` 与 `PlacedResource`：
  - `Device` 暴露 `buffer_memory_requirements(&BufferDesc) -> MemoryRequirements`、`texture_memory_requirements(&TextureDesc) -> MemoryRequirements`、`create_heap(&HeapDesc) -> Result<HeapId>` 以及 `create_placed_buffer(HeapId, offset, &BufferDesc)` / `create_placed_texture(HeapId, offset, &TextureDesc)`。
  - 在 Vulkan 1.3 中对应分配独立 `VkDeviceMemory` 堆块并在其上以指定偏移执行 `vkBindBufferMemory` / `vkBindImageMemory`（允许偏移区间重叠以实现显存别名，对应 DX12 `CreatePlacedResource` 与 Metal `MTLHeap`）。常规持久资源则走 `gpu-allocator` 自动子分配。
- 现代渲染与 Sync2 批量屏障：
  - 去除 `RenderPass` / `Framebuffer` 对象，采用 `RenderingInfo`（颜色附件、可选深度模板附件、Load/Store/Clear、渲染区域）直接映射 `vkCmdBeginRendering` / `vkCmdEndRendering`。
  - 统一 `BarrierBatch`（包含 `&[MemoryBarrier]`、`&[BufferBarrier]`、`&[TextureBarrier]`），每个屏障显式指定 `src_stage`/`src_access`、`dst_stage`/`dst_access`（及纹理 `old_layout`/`new_layout`、`subresource_range`、可选队列族转移），单次调用翻译为单条 `vkCmdPipelineBarrier2`。
  - 枚举涵盖完整的读写语义（例如 `ColorAttachment` 支持读写掩码区分，纹理采样区分 `FragmentRead` / `ComputeRead` / `RayTracingRead` / `AllShaderRead`，彻底杜绝滥用 `ALL_COMMANDS`）。
- 多队列与 Timeline Semaphore：
  - `QueueType` 定义 `Graphics`、`Compute`、`Transfer`。设备初始化时探测是否存在专用计算/传输队列族，不存在时记录队列族映射并透明回退到兼容队列，同时在 `DeviceCapabilities` 中如实暴露。
  - `TimelineSemaphore` 驱动所有跨提交同步与资源回收，提交接口支持 `wait_timelines: &[(TimelineId, u64, PipelineStage)]` 与 `signal_timelines: &[(TimelineId, u64, PipelineStage)]`，以及 Swapchain 二进制信号量挂接。
- 硬件光追外部命令流契约：
  - `CommandEncoder` 暴露 `build_blas`、`build_tlas`、`update_tlas` 与 `trace_rays`，由调用方提供 Scratch Buffer 并通过 `BarrierBatch` 衔接前后依赖；后端不得在构建接口内部偷偷 `submit().wait()`。
  - 加速结构大小查询、实例描述符写入与 SBT 区域构建由独立辅助接口提供，实例三角计数（若统计）使用 `u64` 避免高实例化场景溢出。

### 3. 全局 Bindless + 128B Push Constants 的跨 API 统一 ABI

全引擎的图形、计算与光追管线共享同一套全局 `PipelineLayout`（由 `bee-rhi-vulkan` 在设备初始化时创建一次并全局复用），彻底消除按 Pass/Mesh 分配与切换 `DescriptorSet`：

| 绑定位置 | 描述符类型（Vulkan 1.3） | Slang 抽象用途 | 未来 DX12 / Metal 映射 |
| :--- | :--- | :--- | :--- |
| `set = 0, binding = 0` | `STORAGE_BUFFER` 数组 | 通用只读/读写结构化与字节缓冲（网格顶点、索引、实例、材质、灯光、帧参数等） | DX12 `ResourceDescriptorHeap` (`ByteAddressBuffer` / `RWByteAddressBuffer`)；Metal Argument Buffer |
| `set = 0, binding = 1` | `SAMPLED_IMAGE` 数组 | 只读采样纹理（2D 纹理、HDR 颜色、G-Buffer 等） | DX12 `ResourceDescriptorHeap` (`Texture2D`)；Metal Argument Buffer |
| `set = 0, binding = 2` | `STORAGE_IMAGE` 数组 | 计算与光追读写图像（如路径追踪累积图、后处理中间图） | DX12 `ResourceDescriptorHeap` (`RWTexture2D`)；Metal Argument Buffer |
| `set = 0, binding = 3` | `SAMPLER` 数组 | 全局缓存采样器 | DX12 `SamplerDescriptorHeap`；Metal Argument Buffer |
| `set = 0, binding = 4` | `ACCELERATION_STRUCTURE_KHR` 数组（仅光追可用时启用） | 顶层加速结构 TLAS | DX12 `ResourceDescriptorHeap` (`RaytracingAccelerationStructure`)；Metal Instance Acceleration Structure |
| Push Constants | 128 字节（所有活跃阶段可见） | 传入本 Draw/Dispatch 所需的 `u32` Bindless 索引、偏移量与小型高频常量 | DX12 Root Constants（≤ 32 DWORDs）；Metal `setBytes` |

关键工程细节：
- 各 Bindless 数组的容量在设备初始化时按「目标上限（如缓冲/采样纹理各 65536、存储图像 16384、采样器 2048、加速结构 256）与硬件 `maxDescriptorSetUpdateAfterBind*` 限额取最小值」确定，并记录到 `DeviceCapabilities`，确保跨不同显卡驱动稳定运行。
- 描述符集启用 `DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT` 与 `DESCRIPTOR_BINDING_UPDATE_AFTER_BIND_BIT`，在资源创建时通过空闲表分配 `BindlessIndex(u32)` 并执行一次 `vkUpdateDescriptorSets`，之后渲染循环内只读不写；销毁资源时将其底层对象与 `BindlessIndex` 一同推入按 Timeline 值排序的延迟回收队列，待 GPU 完成对应 Timeline 后才释放对象并将索引归还空闲表。
- **跨 API 硬约束**：公共 `bindless.slang` 头文件对外只暴露基于 `u32` 索引的缓冲区与纹理访问函数，不在业务着色器中使用 Vulkan 专属的 64 位 BDA 裸指针（BDA 仅限 `bee-rhi-vulkan` 内部用于 BLAS/TLAS/SBT 地址传递），确保同一份 `.slang` 着色器将来可直接编译出 DXIL 与 MSL。
- 考虑到 Vulkan 下 `vkCmdDrawIndexed` 仍可直接绑定硬件索引缓冲以享受顶点缓存复用，RHI 同时提供标准 `bind_index_buffer` + `draw_indexed` 与 Bindless 顶点拉取（Vertex Pulling，通过 `u32` 缓冲索引 + `SV_VertexID` 读取顶点）组合——兼顾硬件后变换顶点缓存命中率与极简零 `VkVertexInputAttributeDescription` 管线状态。

### 4. Slang 着色器管线（先 `slangc` CLI，预留 C-API 边界）

- `bee-shader` 定义统一的 `ShaderCompiler` Trait / 入口、`ShaderCompileRequest`（源路径、入口列表、包含目录、宏定义、优化级别、目标格式）和 `CompiledShader`（阶段、入口名、字节码、反射结构 `ShaderReflection`）。
- 编译器定位顺序：`BEE_SLANGC` / `SLANGC` 环境变量 → 系统 `PATH` 中的 `slangc` / `slangc.exe`；缺失时返回包含明确安装与配置指引的错误，不写死任何本机绝对路径。
- 编译参数：默认输出 Vulkan 1.3 / SPIR-V 1.5（或目标 SDK 支持的 1.4/1.5）并启用 `-O2`（或 `-O3`）优化，覆盖图形、计算和光追全部阶段；开启 `-reflection-json` 输出反射文件并解析校验 Push Constants ≤ 128 字节以及所有绑定均落在全局 Set 0 约定之内。当 `VULKAN_SDK` 中存在 `spirv-val` 时，测试套件额外执行 SPIR-V 合法性校验。
- 替代方案是首期直接绑定 `libslang` C-API，但会引入跨平台 C++ 动态库打包和 FFI 维护成本，而当前及近中期属于 Pass 级组合渲染，CLI 在构建期与开发期已完全满足需求；因 `CompiledShader` 边界已独立，未来引入动态材质图时只需替换 `bee-shader` 内部实现即可。

### 5. Vulkan 1.3 设备选卡、显存管理与对象生命周期

- **物理设备打分**：遍历所有物理设备，先硬性过滤满足 Vulkan 1.3 核心特性（`synchronization2`、`dynamicRendering`、`timelineSemaphore`、`bufferDeviceAddress`、必需的 `descriptorIndexing` update-after-bind 与 partially-bound 特性、以及至少一个图形队列）的候选设备；若请求支持窗口呈现，则同时检查 Surface 呈现支持。对通过过滤的候选设备打分：`DISCRETE_GPU` (+1000) > `INTEGRATED_GPU` (+200) > 其他；支持完整硬件光追 (+500)；支持专用计算/传输队列加分；按最大显存容量打破平局。若无候选设备，返回汇总每张卡淘汰原因的清晰错误。
- **显存与上传**：
  - 集成 `gpu-allocator`（Vulkan 后端）统一管理常规 `Buffer` 与 `Texture` 显存，禁用逐对象直接 `vkAllocateMemory`。
  - 显式 `Heap`（供 Stage 2 瞬态别名）直接管理大块对齐 `VkDeviceMemory` 或专用堆块，保证严格遵循设备内存类型与对齐要求。
  - `CpuToGpu` / `GpuToCpu` 缓冲保持**持久映射（Persistent Mapping）**，避免热路径反复 `vkMapMemory`/`vkUnmapMemory`。
  - `StagingUploader` 提供从 CPU 切片向 `GpuOnly`（`DEVICE_LOCAL`）缓冲区和 2D 纹理的批量暂存复制，将复制与目标屏障直接录进命令流，由调用方按帧提交。
- **零每帧对象重建**：
  - 每个 `Texture` 创建时即创建默认 `VkImageView` 并随纹理一起延迟回收；
  - `Sampler` 按描述符哈希去重缓存于 `Device` 内；
  - 每个 Frame-in-Flight 槽位持有独立可重置 `VkCommandPool` 和预分配主命令缓冲，每帧仅做 `vkResetCommandPool`，同步全部走 Timeline Semaphore（不再每帧 `vkCreateFence`/`vkDestroyFence`）；
  - `PipelineCache` 在 `Device` 创建时初始化，并支持外部加载/保存缓存字节流。
- **原生 Swapchain 同步**：
  - 使用 `ash::khr::surface` + `ash::khr::swapchain` + `raw-window-handle` 创建与重建 Swapchain。
  - 遵循 Vulkan 验证层严格的信号量生命周期约定：每帧槽持有独立 `image_available` 二进制信号量，**每张 Swapchain 图像持有独立 `render_finished` 二进制信号量**（避免复用到仍在呈现队列中的信号量），并通过 Timeline 值确认该帧槽上次提交已完全结束再复用其命令池与 `image_available` 信号量。
  - 窗口尺寸为 `0×0` 时直接返回 `AcquireResult::Minimized` 跳过本帧渲染；遇到 `ERROR_OUT_OF_DATE_KHR` 或 `SUBOPTIMAL_KHR` 时按新物理尺寸安全重建 Swapchain（借助 `old_swapchain` 并等待相关提交完成后回收旧资源）。

## Risks / Trade-offs

- **[不同驱动的 Descriptor Indexing 限额差异]** → Bindless 数组大小严格按硬件 `PhysicalDeviceDescriptorIndexingProperties` 动态钳制并在初始化报告中公开，避免硬编码超过驱动上限导致创建描述符布局失败。
- **[Slang SPIR-V 反射与 Bindless 布局映射存在版本差异]** → 在 `bee-shader` 单元测试中固化 `bindless.slang` 与典型图形/计算/光追着色器的反射断言与 `spirv-val` 校验，及时暴露编译器升级带来的 ABI 偏移。
- **[新环境尚未安装 `slangc` 或驱动版本低于 Vulkan 1.3]** → 在实现前由执行方先做环境探测；工具链或驱动不满足时给出精确诊断信息，不回退到隐式未优化路径或残缺功能。
- **[新旧两套 Vulkan 代码在 Stage 1–3 并存导致 Workspace 编译变慢]** → `bee-rhi`、`bee-shader`、`bee-rhi-vulkan` 彼此解耦且可单独 `cargo test -p bee-rhi-vulkan` 迭代，日常开发不必每次重编旧 GPUI `crates/bee`。
- **[显式 `Heap` 与 `PlacedResource` 在 Stage 1 尚无 Render Graph 真实消费者，易过度设计或遗漏字段]** → Stage 1 只暴露最小闭环原语（内存需求查询、堆创建/销毁、按偏移放置创建、Aliasing 屏障），并编写真实 GPU 别名复用单元测试确保可用。

## Migration Plan

1. 在 Workspace 根目录 `Cargo.toml` 中将 `crates/bee-rhi`、`crates/bee-shader`、`crates/bee-rhi-vulkan` 加入 `members`，不修改既有 `crates/bee`、`crates/renderer`、`crates/vulkan`、`crates/scene` 的功能与测试。
2. 依次完成 `bee-rhi` 契约、`bee-shader` Slang 管线与 `bee-rhi-vulkan` Vulkan 1.3 后端，并在独立原生 `winit` 示例和 GPU 验证测试中通过 `VK_LAYER_KHRONOS_validation` + `VK_LAYER_VALIDATE_SYNC=1` 验收。
3. 本提案归档后，按以下顺序开启后续独立提案：
   - Stage 2 (`render-graph-core`)：在 `bee-rhi` 之上构建 `bee-rg`；
   - Stage 3 (`scene-and-render-modules`)：重构句柄化 `bee-scene`、多端口 `ModuleGraph` 并迁入新光栅与路径追踪；
   - Stage 4 (`egui-workbench-migration`)：构建通用 `UiPass` 与 `egui` 工作台，退役 GPUI 与旧 `crates/vulkan`。
4. 若本阶段方案需要回退，由于未触碰既有 v1 代码，直接移除新增的三个 crate 及 workspace 注册项即可无损恢复原状。
