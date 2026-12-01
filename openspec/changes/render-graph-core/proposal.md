# Proposal

## Why

Stage 1 已建立后端无关的 `bee-rhi`、Slang 编译管线与 Vulkan 1.3 后端，但当前仓库中的旧版 `WorkGraph`（`crates/renderer/src/work.rs`）仍直接耦合 `ash::vk`，且存在每推导一条边重跑 $O(V^3)$ 传递闭包（最坏 $O(R \cdot V^4)$）、编译期屏障死代码、逐资源单独下发 `ALL_COMMANDS` 屏障、单状态槽位无法兼顾并发多读与 WAR 安全、遗漏 `ColorAttachment` 读取掩码与光追采样布局、缺乏瞬态显存别名以及按字符串名硬编码 GPU 时间戳和次级缓冲切分等缺陷。在进入 Stage 3 算法模块与场景重构前，需要先在纯 `bee-rhi` 之上建立现代 SSA 声明式渲染图内核 `crates/bee-rg`，为多 Pass 自由组合、瞬态显存复用与跨队列精确同步提供统一底座。

## What Changes

- 新增纯基于 `bee-rhi` 的 SSA 声明式渲染图 `crates/bee-rg`（零 `ash`、`bee-rhi-vulkan` 或平台图形绑定依赖）：
  - **SSA 资源版本句柄模型**：每次 Pass 写入或修改资源均产出新的强类型逻辑版本句柄，天然表达多 Pass 连续读写同一底层资源（如 Opaque → Transparent → Post → UI），将依赖构图与拓扑排序复杂度降至 $O(V + E)$ 并显式拒绝未定义读取或环依赖。
  - **三类资源生命周期管理**：统一支持声明式瞬态资源（`Transient`，仅传 `TextureDesc` / `BufferDesc`）、跨帧历史资源（`History`，自动衔接跨帧读写状态与重置语义）与外部导入/导出资源（`External`，如原生 `Swapchain` 的 `AcquiredFrame` 图像或持久 GPU 场景缓冲）。
  - **Dead-Pass Culling（死 Pass 裁剪）**：从最终导出目标与显式副作用 Pass 反向可达遍历，自动裁剪未贡献结果的 Pass 与未被引用的瞬态资源。
  - **按帧槽池化的瞬态显存别名（Transient Aliasing）**：基于编译出的资源活跃区间在 `bee-rhi` 显式 `Heap` 上打包复用生命周期不重叠的瞬态缓冲区与纹理，自动插入衔接前后物理内存占用的 Aliasing Barrier 与纹理 `Undefined` 初始布局转换，并按 `frame_slot` 缓存物理堆与放置资源句柄以保证稳态零对象重建及相邻在途帧 GPU 并行重叠。
  - **精准同步状态机与 Sync2 屏障合批**：按物理资源追踪 `(layout, last_write, active_readers)`，实现连续只读（Read-Read）零冗余屏障并在后续写入前完整等待全部前序活跃读取阶段以消除 WAR 冒险；修正 `ColorAttachment` 读写掩码与光线追踪纹理采样布局，将每个 Pass 前的所有屏障合批为单次 `CommandEncoder::barriers` 调用。
  - **通用 GPU 时间戳、多队列提交与并行录制骨架**：Pass 声明自带剖析名称与目标 `QueueType`（彻底移除字符串名硬编码）；提供实现 `bee_rhi::CommandEncoder` 的 `Send` 延迟命令流录制器与并行 DAG 调度骨架，允许工作线程并发准备并编码独立 Pass，随后按队列批次自动生成 Timeline Semaphore 等待/发信依赖，并支持将末尾图形批次直接交由 `Swapchain::present` 零额外提交呈现。
- 针对渲染图多队列往返与深度采样场景，定向增强 `crates/bee-rhi-vulkan` 两处边界行为：
  - 支持同一 `(queue_family, frame_slot)` 在单帧内分配并跨帧复用多个主命令缓冲槽位，消除 `Graphics → Compute → Graphics` 跨队列往返及单队列族硬件回退时的帧内 CPU 等待停顿。
  - 为同时声明 `DEPTH_STENCIL_ATTACHMENT | SAMPLED` 的 `D24UnormS8Uint` 纹理分离动态渲染附件视图（`DEPTH | STENCIL`）与全局 Bindless 采样视图（仅 `DEPTH`），消除 Vulkan 验证层 `VUID-VkDescriptorImageInfo-imageView-01976` 错误。
- 保持既有 v1 crates（`crates/bee`、`crates/renderer`、`crates/scene`、`crates/vulkan`）及既有 `render-graph` 规格在本阶段不被修改或破坏，待后续阶段完成模块与 `egui` 工作台迁移后统一退役。

## Capabilities

### New Capabilities
- `render-graph-core`: 纯构建于 `rhi-core` 之上的后端无关 SSA 声明式渲染图内核，负责三类资源生命周期管理、$O(V + E)$ 拓扑编译与死 Pass 裁剪、瞬态显存堆别名复用、精确多读 WAR 同步与屏障合批、Pass 级通用 GPU 时间戳剖析、多队列 Timeline 批次调度及并行命令录制。

### Modified Capabilities
- `vulkan-rhi-backend`: 补充同帧槽同队列族多批次命令缓冲无停顿复用能力，以及 `D24UnormS8Uint` 深度模板纹理同时用于附件渲染与 Bindless 着色器采样时的视图 Aspect 分离要求。

## Impact

- Workspace 根目录 `Cargo.toml` 新增成员 `crates/bee-rg`。
- 依赖边界严格单向：`bee-rg` 生产依赖仅限 `bee-rhi` 及纯 Rust 基础库（禁止依赖 `ash`、`bee-rhi-vulkan`、`windows`、`winit`）；`bee-rg` 的 `dev-dependencies` 引入 `bee-rhi-vulkan` 与 `bee-shader` 以运行真机多 Pass / 多队列 / 显存别名 GPU 同步测试。
- `crates/bee-rhi` 公共契约保持无破坏性兼容；`crates/bee-rhi-vulkan` 更新命令槽位池化与深度模板采样视图内部实现，并补充对应 GPU 验证测试。
- 本阶段不迁移完整业务光栅化/路径追踪着色器、不重构 `bee-scene` 或多端口 `ModuleGraph`（归属 Stage 3），也不改动现有 GPUI 工作台（归属 Stage 4）。
