# Design

## Context

动机与范围参见 [proposal.md](proposal.md)，行为契约参见 [specs/render-graph-core/spec.md](specs/render-graph-core/spec.md) 与 [specs/vulkan-rhi-backend/spec.md](specs/vulkan-rhi-backend/spec.md)。

本变更是 Bee v2 演进路线的 **Stage 2（共 4 个独立提案中的第 2 个）**。Stage 1 已交付并归档 `crates/bee-rhi`、`crates/bee-shader` 与 `crates/bee-rhi-vulkan`，提供了代际句柄、显式 `Heap` + `PlacedResource`、`BarrierBatch`（Sync2）、多队列与 `TimelineId`、全局 Bindless `u32` 槽位、`QueryPoolId` 时间戳以及消费 `Encoder<'_>` 的原生 `Swapchain::present`。在此基础上，需要构建完全不依赖 `ash` 的 SSA 渲染图内核 `crates/bee-rg`，同时补齐 `bee-rhi-vulkan` 在同帧槽多批次提交与 `D24UnormS8Uint` 采样视图上的两处边界能力，并保持既有 v1 crates 不变。

## Goals / Non-Goals

**Goals:**
- 将图描述、$O(V + E)$ 编译计划与按帧槽缓存的运行时物理资源池清晰分层，使拓扑不变时可零重编复用计划、稳态多帧零重建底层句柄与视图。
- 基于 `bee-rhi` 的 `MemoryRequirements`、`HeapDesc` 与 `create_placed_buffer`/`create_placed_texture` 实现非重叠瞬态资源显存别名及合规 Sync2 Aliasing Barrier。
- 用精确追踪 `(layout, last_write, active_readers)` 的同步状态机取代旧版逐资源单状态模型，消除冗余只读屏障、根除 WAR 竞争并保证单 Pass 单次 `barriers()` 合批。
- 以纯 `bee-rg` 内的 `Send` 延迟命令流（`PassEncoder`）实现跨线程并行录制骨架，避免污染 `bee-rhi` 并发签名并天然支持纯内存模拟设备（`MockDevice`）确定性单测。
- 支持多队列批次切分、跨队列族 Release/Acquire 所有权转移、Timeline 串联以及末尾图形批次直连 `Swapchain::present`。

**Non-Goals:**
- 不实现面向用户的多端口算法编排层 `ModuleGraph`（归属 Stage 3 `bee-renderer`）。
- 不迁移业务级光栅化、路径追踪或色调映射管线（归属 Stage 3）。
- 不改造 `VulkanDevice` 为跨线程 `Sync` 原生多命令缓冲录制，也不引入 Vulkan 次级命令缓冲（Secondary Command Buffer）。
- 不修改或删除既有 v1 `crates/renderer`、`crates/vulkan`、`crates/bee` 代码。

## Decisions

### 1. Crate 边界与双轨验证架构（`MockDevice` + `bee-rhi-vulkan`）

新增 `crates/bee-rg` 并加入根 `Cargo.toml`：
- **生产依赖**：仅允许 `bee-rhi`、`bitflags`、`thiserror`、`rayon`（复用 Workspace 既有并行库），**严禁依赖 `ash`、`bee-rhi-vulkan`、`windows`、`winit`**。
- **测试依赖（`dev-dependencies`）**：引入 `bee-rhi-vulkan` 与 `bee-shader`。
- **内置轻量模拟后端（测试模块）**：由于 `bee_rhi::Device` 与 `CommandEncoder` 完全基于句柄和值类型描述符，可在 `bee-rg` 测试模块内实现纯内存 `MockDevice`，精确记录每次 `create_heap`、`create_placed_*`、`barriers`、`write_timestamp`、`submit` 与队列拓扑变体（单队列族 vs 三独立队列族），让所有拓扑、裁剪、别名区间、WAR 屏障和跨队列切分逻辑在无 GPU 环境下也能毫秒级精确断言，再辅以 `bee-rhi-vulkan` + `VK_LAYER_VALIDATE_SYNC=1` 真机测试闭环。

替代方案是仅依赖真机 Vulkan 测试验证 `bee-rg`，但真实硬件队列拓扑固定（如本机具备独立三队列族，难以覆盖单队列回退或 `requires_dedicated = true` 分支），且无法直接断言每次 `BarrierBatch` 的内部精确阶段掩码。

### 2. SSA 资源版本模型与 $O(V + E)$ 编译流水线

渲染图将**逻辑资源槽位（Resource Slot）**与**SSA 版本句柄（`RgTexture` / `RgBuffer`）**分离：
- 每个句柄包含 `(graph_id, slot_index: u32, version: u32)`（携带图标识防止跨图混用句柄）：
  - 创建瞬态资源、导入历史资源或导入外部资源产出初始句柄 `version = 0`（未初始化的瞬态/重置历史资源标记版本 0 为不可直接只读，必须在首个写入 Pass 中通过 `write_*` / `render_target` 产出 `version = 1` 后方可被后续 Pass 读取）。
  - 每次 Pass 声明修改或覆写某资源版本 `v` 时，构建器校验 `v` 为当前最新未消费覆写版本（禁止对同一旧版本分叉出两个无序写入分支，或通过将新写入自动串联在版本 `v` 的生产者及全部读者之后形成严格全序），并返回新句柄 `version = v + 1`。
- **$O(V + E)$ 编译四步法**（替代旧版 $O(R \cdot V^4)$ Floyd-Warshall）：
  1. **构建有向无环边集**：对每个资源槽位的版本 `v`，连接生产者 `P(v) -> R`（所有读取版本 `v` 的 Pass，构成 RAW 边）；若存在下一版本 `v + 1` 的生产者 `P(v + 1)`，当 `readers(v)` 非空时连接所有 `R in readers(v) -> P(v + 1)`（构成 WAR 边，同时传递覆盖 `P(v) -> P(v + 1)`），否则直接连接 `P(v) -> P(v + 1)`（构成 WAW 边）；再并入调用方声明的显式前置边。总边数与访问声明数线性相关。
  2. **反向可达性死节点裁剪（Dead-Pass Culling）**：收集所有根目标（导出外部资源、绑定呈现的 `AcquiredFrame`、写回跨帧更新的 `History` 槽位末端生产者、以及显式标记 `side_effect` 的 Pass），沿反向邻接表做一次 $O(V + E)$ 遍历得到 `alive` 掩码。未存活的 Pass 及其零引用的瞬态槽位直接剔除。
  3. **队列亲和 Kahn 拓扑排序与环检测**：统计存活子图入度，使用按 `QueueType` 分桶的就绪队列执行 Kahn 算法——优先连续弹出与当前批次相同 `QueueType` 的就绪 Pass，最大限度减少不必要的跨队列批次切分。若排序完成后已调度数小于存活 Pass 数，立即返回包含环路候选 Pass 名称的环检测错误。
  4. **自动聚合瞬态 `Usage`**：扫描全部存活 Pass 对每个存活瞬态槽位的访问语义，自动合并所需的 `BufferUsage` / `TextureUsage`（例如采样读取置 `SAMPLED`、颜色输出置 `COLOR_ATTACHMENT`、复制源置 `COPY_SRC`），免除上层手工维护底层硬件标志的负担。

同时支持**编译计划缓存**：将拓扑结构、资源类别/格式/访问声明编码为轻量结构签名（`GraphSignature`）。当连续帧仅变化帧常量或兼容尺寸时可跳过拓扑与同步结构重算，仅在尺寸变更时重算物理瞬态堆布局。

### 3. 按帧槽隔离的瞬态显存池与区间别名打包

为兼顾**瞬态显存复用**、**稳态零对象创建**与**多帧在途 GPU 重叠执行**，`bee-rg` 采用「编译期算区间、运行期按 `frame_slot` 驻留物理池」策略：
- **为什么按 `frame_slot` 独立持有瞬态堆与放置句柄**：
  1. 若每帧临时 `create_placed_texture` + `destroy_texture`，每次都会在 Vulkan 后端触发 `vkCreateImage`、`vkCreateImageView` 与全局 Bindless 描述符更新，违背零每帧重量级对象重建原则；
  2. 若两个在途 `frame_slot` 共用同一块瞬态 `Heap`，帧 N+1 的前序 Pass 会覆写帧 N 仍在 GPU 执行的后序别名资源，迫使相邻帧串行化（正是旧版 v1 双槽共用单张 HDR 图的根因）。
  按 `frame_slot` 独立缓存 `SlotTransientPool` 后，当 `device.begin_commands(queue, frame_slot)` 返回时该槽位上一轮 GPU 提交已确认完成，可直接零开销复用该槽位已物化的全部 `HeapId`、`PlacedBuffer`、`PlacedTexture` 及固定 `BindlessIndex`。
- **区间打包与对齐规则**：
  - 对每个存活瞬态资源计算拓扑生命周期闭区间 `[first_pass, last_pass]`（若跨异步队列读取，区间延伸至等待该跨队列信号完成的消费端末尾，确保跨队列并发期间物理内存不被提前复用）。
  - 查询 `device.buffer_memory_requirements` / `texture_memory_requirements`：
    - 若 `requires_dedicated == true`，标记为独立子分配（调用 `create_buffer` / `create_texture` 并同样缓存在当前 `frame_slot` 池中）；
    - 否则按兼容的 `memory_types` 位掩码归入瞬态堆桶（按位与非零即共享同一堆，兼容位为空时自动开启第二个堆桶）。
  - 在每个堆桶内维护字节空闲区间与历史占用记录，按资源大小降序（或 `first_pass` 升序）采用**最佳适配（Best-Fit）**选择满足 `alignment` 且所有重叠字节区间的前任占用者 `prev.last_pass < curr.first_pass`（且处于同队列因果已完成之后）的最小偏移；无合适空洞时在堆尾对齐扩容。
- **Aliasing Barrier 合成**：
  - 若资源 $R$ 复用了前任资源集合 $\{P_i\}$ 的堆字节区间，则在 `first_pass(R)` 的前置屏障批次中插入一条 `MemoryBarrier`：
    - `before.stages` 取所有直接前任 $P_i$ 的末次写入阶段与未屏障化活跃读取阶段的并集，`before.access` 取所有 $P_i$ 未使可见的末次写入访问掩码并集；
    - `after` 取 $R$ 首次访问的 `(stages, access)`；
    - 若 $R$ 为纹理，其首次 `TextureBarrier` 固定使用 `old_layout = TextureLayout::Undefined` 转换至目标布局，丢弃前任残留数据并重初始化压缩元数据。

### 4. 精确多读状态机、语义映射与单次 `BarrierBatch` 合批

定义后端无关的高层访问描述 `TextureAccess` / `BufferAccess`，精确映射为 `bee-rhi` 的 `(PipelineStage, Access, TextureLayout)`，修正旧版全部同步缺陷：
- **关键映射修正**：
  - 颜色附件映射到 `COLOR_OUTPUT` 和 `ColorAttachment`，始终包含 `COLOR_WRITE`。`LoadOp::Load` 和开启混合的 `LoadOp::Clear` 还包含 `COLOR_READ`，只有 `LoadOp::Load` 读取上一版本的内容。`LoadOp::Discard` 与混合不兼容，声明时返回 `Error::Invalid`。
  - 深度模板附件：只读测试映射 `(EARLY_DEPTH_STENCIL | LATE_DEPTH_STENCIL, DEPTH_STENCIL_READ, DepthStencilReadOnly)`；写入映射包含 `DEPTH_STENCIL_WRITE`（保留已有值或比较测试时含 `DEPTH_STENCIL_READ`）与 `DepthStencilAttachment`。
  - 纹理采样：按着色器阶段精确映射 `VERTEX_SHADER` / `FRAGMENT_SHADER` / `COMPUTE_SHADER` / `RAY_TRACING_SHADER` + `Access::SAMPLED_READ` + **`TextureLayout::ShaderReadOnly`**（修复旧版光追采样 `UNDEFINED` 布局错误，且绝不使用 `ALL_COMMANDS`）。
  - 存储图像与加速结构：存储图像统一使用对应着色器阶段 + `STORAGE_READ`/`STORAGE_WRITE` + `TextureLayout::General`；加速结构构建输入与 Scratch 使用 `ACCELERATION_BUILD` 阶段对应读写掩码。
- **单资源同步状态机 `(layout, unav_write: ResourceState, active_readers: PipelineStage)`**：
  - **同队列连续兼容只读**（`is_write == false && layout == target_layout && unav_write.is_empty()`）：不发射任何屏障，仅执行 `active_readers |= dst_stage`——实现真正零开销并发多读。
  - **写转读或只读变布局**：
    - 若 `unav_write` 非空（刚写完首次转读）：发射 `before = unav_write, after = (dst_stage, dst_access), old_layout = layout, new_layout = target_layout`，随后清空 `unav_write` 并设 `active_readers = dst_stage, layout = target_layout`。
    - 若 `unav_write` 为空但 `layout != target_layout`（如 `CopySource` 转 `ShaderReadOnly`）：由于图像布局转换本身会改写底层图像表示，必须等待此前所有只读阶段结束，发射 `before = (active_readers, Access::empty()), after = (dst_stage, dst_access), old_layout = layout, new_layout = target_layout`，随后重置 `active_readers = dst_stage, layout = target_layout`。
  - **写入或读写访问**（含 WAW 与 WAR）：
    - 汇总 `before.stages = unav_write.stages | active_readers`、`before.access = unav_write.access`（纯执行屏障即可满足 WAR，保留未冲洗写入掩码满足 WAW/RAW），发射 `before -> after = (dst_stage, dst_access)` 及 `layout -> target_layout`；
    - 更新状态为 `unav_write = (dst_stage, dst_access & WRITE_ACCESS_MASK)`、`active_readers = dst_stage`（若同时含读取语义则保留或归入 `unav_write`）、`layout = target_layout`。
- **单 Pass 屏障合批**：将当前 Pass 触发的所有 Aliasing `MemoryBarrier`、`BufferBarrier` 与 `TextureBarrier` 收集进同一个切片组，仅在存在至少一条屏障时调用 **1 次** `encoder.barriers(&BarrierBatch { .. })`。

### 5. 多队列批次切分、并行延迟命令流（`PassEncoder`）与 Swapchain 闭环

- **延迟命令流并行录制（方案 A）**：
  - 在 `bee-rg` 内实现 `PassEncoder`，完整实现 `bee_rhi::CommandEncoder` 的录制方法（内部以紧凑枚举追加命令并将字节切片拷入线性字节区；`PassEncoder::submit` 返回明确错误防止 Pass 私自提交）。
  - 执行前主线程将本帧槽所有存活资源的物理 `BufferId`/`TextureId`、尺寸格式及 `BindlessIndex` 快照到不可变表 `PassResources`（实现 `Sync`）。
  - 提供顺序执行与 `rayon::ThreadPool` 并行执行双路径：并行路径基于存活 Pass DAG 的原子前驱计数（每个前置完成后 `fetch_sub` 立即唤醒就绪后继），在工作线程并发运行各 Pass 的 CPU 准备与 `PassEncoder` 命令编码，产出的命令流按拓扑下标槽位归位，最后在主线程按批次确定性重放进 `Device::Encoder<'_>`。
- **多队列批次与 Timeline Semaphore 编排**：
  - 结合 `device.capabilities().queues`（`QueueTopology`）：
    - 若相邻逻辑队列（如 `Compute` 与 `Graphics`）在当前硬件映射到**同一物理 `group`**，编译器自动将跨队列边降级为同批次/同队列管线屏障，避免无意义的信号量提交切分；
    - 若映射到**不同物理 `group`**，按队列切分为独立提交批次：在源批次末尾追加 `QueueTransfer { source, destination }` 释放屏障并 `signal_timelines: &[(rg_timeline, step, src_stages)]`，在目标批次开头 `wait_timelines: &[(rg_timeline, step, dst_stages)]` 并录制配对的 `QueueTransfer` 获取屏障。
- **通用 GPU 时间戳与 Swapchain 呈现**：
  - 每个 `frame_slot` 懒创建容量充足的 `QueryPoolId`（当目标队列 `timestamp_bits > 0` 时），在重放每个存活 Pass 前后自动插入起止时间戳（基于 Pass 声明时自带的标签名，无任何字符串匹配分支），并在该 `frame_slot` 下次复用时安全读取上一轮各 Pass 的 `Duration`。
  - 当导入 `AcquiredFrame` 作为呈现输出时，自动将其初始布局设为 `frame.previous_layout`，在末尾 `Graphics` 批次最后一个 Pass 结束后自动插入到 `TextureLayout::Present` 的屏障，并直接调用 `swapchain.present(encoder, frame, &submit_info)` 完成提交与呈现。

### 6. `bee-rhi-vulkan` 两项定向增强细节

1. **同 `(queue_family, frame_slot)` 多编码器子槽池化（`crates/bee-rhi-vulkan/src/commands.rs`）**：
   - 将原 `Queue::slots: Vec<Slot>` 改为 `Vec<FrameSlot>`，每个 `FrameSlot` 包含 `encoders: Vec<EncoderSubslot>` 与 `cycle_floor: u64`（或子槽状态位）。
   - 每次 `begin_commands(queue, frame_slot)` 查询队列 `timeline` 当前已完成值 `completed`：
     - 优先选取 `subslot.value <= completed` 的空闲子槽，重置其 `CommandPool` 并回收其暂存缓冲；
     - 若不存在已完成的空闲子槽，检查是否存在属于**历史帧轮次**（而非当帧刚刚提交）的子槽：若存在最旧的历史未完成子槽则 `wait` 该历史值后复用；若所有子槽均属于**当前帧槽本轮在途批次**（如 `Graphics` 批次 1 刚提交还未跑完，紧接着录制 `Graphics` 批次 2），则**不阻塞等待**，直接新建一个新的 `EncoderSubslot` 加入该 `FrameSlot` 池中供本帧及后续稳态帧持续复用。
   - 同时在 `ObjectCounts` 或单测断言中验证：经历首帧预热后，连续多帧多批次往返提交不会继续新建 `CommandPool`。
2. **`D24UnormS8Uint` 采样视图隔离（`crates/bee-rhi-vulkan/src/resources.rs`）**：
   - `Texture` 新增 `sampled_view: Option<vk::ImageView>`。仅当 `desc.format == Format::D24UnormS8Uint && desc.usage.contains(TextureUsage::SAMPLED)` 时额外创建一个 `aspect_mask = VK_IMAGE_ASPECT_DEPTH_BIT` 的 `VkImageView` 传给 `bindless.texture(...)`，动态渲染附件仍绑定原有的 `DEPTH | STENCIL` `view`；销毁纹理时一并销毁 `sampled_view`。其余格式保持单 `VkImageView` 零额外开销。

## Risks / Trade-offs

- **[瞬态显存规格频繁抖动（如拖拽缩放窗口）导致重建放置资源]** → 对瞬态堆容量采用向上对齐与适度余量策略（仅当新布局超出当前帧槽 `Heap` 容量或内存类型变化时重建 `Heap`），旧句柄全部走 `Device` 既有的 Timeline 延迟回收队列，绝不在途销毁。
- **[跨异步队列瞬态资源的别名生命周期误判]** → 编译期对参与跨物理队列传输的瞬态资源，将其在源队列堆上的活跃区间保守延长至消费队列同步汇合点（或默认仅在同一物理队列族内部做瞬态显存别名），杜绝跨队列未同步覆写。
- **[延迟命令流 `PassEncoder` 带来一次轻量内存重放开销]** → `CommandEncoder` 仅有十余个定长值类型指令，单帧数十个 Pass 重放耗时在微秒级；换来的是零锁并行 CPU 准备/编码、纯 Rust 跨全图形 API 复用以及 `bee-rhi` 零签名破坏。
- **[历史资源首帧或尺寸重置后被直接读取]** → `History` 资源在注册时要求指定未初始化回退策略（由首帧写入 Pass 初始化，或在首次被读取前自动录制清零/清除转换），并在编译或执行期显式校验，防止读取未定义显存。

## Migration Plan

1. 先在 `crates/bee-rhi-vulkan` 中完成同帧槽多批次命令缓冲子槽池化与 `D24UnormS8Uint` 采样视图隔离，并通过 `VK_LAYER_VALIDATE_SYNC=1` GPU 单测验证。
2. 在根 `Cargo.toml` 新增 `crates/bee-rg`，依次实现资源句柄与构建器、$O(V + E)$ 编译与死节点裁剪、瞬态显存别名规划器、精确多读同步与合批器、`PassEncoder` 并行录制与多队列/时间戳/`Swapchain` 执行器。
3. 完成纯 CPU `MockDevice` 全分支单测与真机 Vulkan 多 Pass（含别名、WAR、深度采样、跨队列往返、原生 Swapchain 呈现）同步验证。
4. 本阶段完全不改动既有 v1 代码；若需回滚，移除 `crates/bee-rg` 并还原 `bee-rhi-vulkan` 两处局部增强即可。归档后进入 Stage 3（`scene-and-render-modules`）。
