# Tasks

## 1. Vulkan 后端边界增强与 Workspace 脚手架

- [x] 1.1 在 `crates/bee-rhi-vulkan/src/commands.rs` 中将单队列单命令槽升级为每 `(queue_family, frame_slot)` 可按需扩容并跨帧复用的主命令缓冲子槽池，避免同帧槽内同一队列二次 `begin_commands` 阻塞等待当帧前序在途批次；新增 GPU 单测验证首批次被未发信 Timeline 挂起时同帧槽次批次仍可立即获取编码器且稳态帧不持续新增命令池，运行 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-rhi-vulkan -- --ignored --test-threads=1` 通过且零验证错误。
- [x] 1.2 在 `crates/bee-rhi-vulkan/src/resources.rs` 中为同时声明 `TextureUsage::SAMPLED` 的 `Format::D24UnormS8Uint` 纹理创建仅含 `VK_IMAGE_ASPECT_DEPTH_BIT` 的独立采样视图注册进全局 Bindless 表，保留 `DEPTH | STENCIL` 视图供 Dynamic Rendering 附件使用并在销毁时同步释放；新增 GPU 单测验证深度模板附件写入后经 Bindless 采样深度值且在 `VK_LAYER_VALIDATE_SYNC=1` 下零验证错误。
- [x] 1.3 在根 `Cargo.toml` 新增 `crates/bee-rg` workspace 成员，配置生产依赖（仅 `bee-rhi`、`bitflags`、`thiserror`、`rayon`）与 `dev-dependencies`（`bee-rhi-vulkan`、`bee-shader`）；运行 `cargo tree -p bee-rg -e normal` 确认零 `ash`/`bee-rhi-vulkan`/`windows`/`winit` 依赖，并运行 `cargo check --workspace` 确认既有 v1 crates 无回归。

## 2. SSA 资源版本、声明式构建器与线性复杂度编译

- [x] 2.1 实现 `bee-rg` 的 SSA 资源版本句柄（`RgTexture`、`RgBuffer` 及跨图混用防护）、高层访问语义（`TextureAccess`、`BufferAccess`）、三类资源生命周期声明（`Transient`、`History`、`External` 含导出布局与 `AcquiredFrame` 呈现目标）及携带 Pass 名称、`QueueType` 与 `side_effect` 元数据的 `GraphBuilder`；运行 `cargo test -p bee-rg` 验证句柄代际/图归属校验与非法重复访问拦截。
- [x] 2.2 实现 $O(V + E)$ 编译管线（SSA RAW/WAW/WAR 依赖边推导、从导出与 `side_effect` 根出发的反向可达性 Dead-Pass Culling 及无引用瞬态资源剔除、队列亲和 Kahn 拓扑排序与环检测、存活瞬态资源硬件 `Usage` 自动聚合以及基于结构签名的编译计划缓存）；编写纯 CPU 单测验证连续读写版本链排序、未写入资源读取报错、环路检测、悬空分支裁剪与计划缓存复用计数，运行 `cargo test -p bee-rg` 全部通过。

## 3. 模拟设备基座与按帧槽隔离的瞬态显存别名

- [x] 3.1 在 `bee-rg` 测试模块中实现纯内存 `MockDevice`（实现 `bee_rhi::Device`、`CommandEncoder` 与虚拟 `Swapchain`，支持切换单队列族/三队列族拓扑、自定义对齐与 `requires_dedicated` 返回值，并完整记录堆分配、放置偏移、屏障批次、时间戳与提交详情）；运行 `cargo test -p bee-rg` 验证模拟后端自检通过。
- [x] 3.2 实现存活瞬态资源活跃区间计算、基于 `MemoryRequirements` 的最佳适配显存堆区间打包器（含 `requires_dedicated` 独立子分配回退与不兼容 `memory_types` 自动分堆）以及按 `frame_slot` 独立驻留物理 `HeapId` 和放置句柄的 `SlotTransientPool`；使用 `MockDevice` 编写单测验证非重叠纹理/缓冲复用同一堆偏移、重叠活跃期互不覆盖、在途双 `frame_slot` 物理池互不串扰、稳态连续帧零新建堆或放置资源以及扩容安全回收，运行 `cargo test -p bee-rg` 通过。

## 4. 精确多读同步状态机与单批次屏障合成

- [x] 4.1 实现追踪 `(layout, unav_write, active_readers)` 的同步状态机与 Aliasing Barrier 合成器（支持连续兼容只读零屏障、后续写入等待全部活跃读取阶段消除 WAR 竞争、只读变布局等待前序读者、`ColorAttachment` 加载或混合自动带 `COLOR_READ | COLOR_WRITE`、光追采样采用 `RAY_TRACING_SHADER + SAMPLED_READ + ShaderReadOnly`、外部资源初末态转换、`History` 跨帧状态继承与重置，以及每 Pass 单次 `BarrierBatch` 合批调用）；基于 `MockDevice` 编写单测逐项断言阶段掩码、访问掩码、图像布局及每 Pass 最多一次 `barriers` 调用，运行 `cargo test -p bee-rg` 通过。

## 5. 并行延迟命令流、通用时间戳与多队列批次执行器

- [x] 5.1 实现实现 `bee_rhi::CommandEncoder` 的 `Send` 延迟命令流 `PassEncoder`（禁止 Pass 内部直接 `submit`）、不可变物理资源与 `BindlessIndex` 快照表 `PassResources`，以及同时支持单线程顺序录制和 `rayon::ThreadPool` 原子前驱计数并行录制的执行骨架；编写多线程单测验证无依赖 Pass 并发执行准备与编码、有依赖分支保序且最终重放指令序列与顺序模式完全一致，运行 `cargo test -p bee-rg` 通过。
- [x] 5.2 实现基于 `QueueTopology` 的多队列批次切分、跨物理队列族成对 `QueueTransfer` 释放/获取屏障与 Timeline Semaphore 串联（同物理队列族自动退化为队列内管线屏障）、按 Pass 声明名称自动包裹的 GPU 时间戳采样与跨帧读回、以及绑定 `AcquiredFrame` 时末尾图形批次直连 `Swapchain::present` 零额外提交；编写 `MockDevice` 单测覆盖独立多队列切分、单队列退化、时间戳不可用/裁剪安全跳过与 `Swapchain::present` 单次提交，补充 `crates/bee-rg/README.md` 文档并运行 `cargo doc -p bee-rg --no-deps` 验证无告警。

## 6. 真机 Vulkan 1.3 与同步验证端到端验收

- [x] 6.1 在 `crates/bee-rg` 中编写基于 `bee-rhi-vulkan` 与 `bee-shader`（`-O2`）的真机 GPU 集成测试，在单图及跨帧场景中覆盖：SSA 多 Pass 连续读写、并发多读后覆写（WAR）、非重叠瞬态缓冲与纹理显存别名复用、`D24UnormS8Uint` 深度模板渲染后采样、`History` 跨帧累积与重置、`Graphics → Compute → Graphics` 跨队列往返、并行 `PassEncoder` 录制、Pass 级 GPU 时间戳非零读回以及稳态多帧零新增 `ImageView`/`Framebuffer`/`Sampler`/`DescriptorPool`/`Fence`；运行 `cargo test --workspace` 与 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-rhi -p bee-shader -p bee-rhi-vulkan -p bee-rg -- --ignored --test-threads=1` 确认全绿且 Vulkan 验证层零 Error。

## Workflow follow-up

- 经代码与真机同步验证验收通过后，归档 `render-graph-core` 并将规格同步至 `openspec/specs/`。
- 基于归档后的 `bee-rhi` + `bee-rg` 真实接口发起 Stage 3 独立提案 `scene-and-render-modules`（重构句柄化 `bee-scene`、多端口 `ModuleGraph` 及 Slang 光栅/路径追踪/色调映射模块）。
