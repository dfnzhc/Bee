# Tasks

## 1. Workspace 脚手架与工具链核验

- [x] 1.1 在目标构建环境核验 `rustc`、`VULKAN_SDK`、`slangc` 与 Vulkan 1.3 设备可用性；在根 `Cargo.toml` 中新增 `crates/bee-rhi`、`crates/bee-shader`、`crates/bee-rhi-vulkan` 三个 workspace 成员（不改动既有 v1 crates 的实现），运行 `cargo check --workspace` 确认空脚手架可编译且既有测试保持通过。

## 2. 后端无关 RHI 契约（`crates/bee-rhi`）

- [x] 2.1 定义强类型代际句柄（`BufferId`、`TextureId`、`SamplerId`、`PipelineId`、`HeapId`、`BlasId`、`TlasId`、`TimelineId`、`QueryPoolId`）、`BindlessIndex(u32)` 及哨兵值、后端无关格式/用途/内存位置/队列类型/管线阶段/访问掩码/纹理布局枚举、`DeviceCapabilities` 与错误类型；添加单元测试验证代际句柄语义与状态掩码，并用 `cargo tree -p bee-rhi` 确认不包含 `ash`、`windows` 或 `winit` 依赖。
- [x] 2.2 定义核心抽象接口与描述符：`Device`、`CommandEncoder`、`Swapchain`、`HeapDesc`/`MemoryRequirements`/放置资源创建、`RenderingInfo`（Dynamic Rendering）、`BarrierBatch`（批量同步屏障）、`SubmitInfo`（Timeline 同步与多队列）、`PipelineDesc`（Graphics/Compute/RayTracing + `PipelineCache`）、外部命令流录制的加速结构构建/更新与 `trace_rays` 接口、以及 GPU 时间戳查询接口；运行 `cargo test -p bee-rhi` 与 `cargo doc -p bee-rhi --no-deps` 验证编译与接口完整性。

## 3. Slang 着色器编译与 Bindless ABI 管线（`crates/bee-shader`）

- [x] 3.1 实现后端无关的 `ShaderCompiler` 抽象、`ShaderCompileRequest`、`CompiledShader` 与 `ShaderReflection`，并完成首期基于 `slangc` CLI（按 `BEE_SLANGC` → `SLANGC` → `PATH` 解析，默认 Vulkan 1.3 SPIR-V、启用 `-O2` 优化与 `-reflection-json`）的编译器实现；编写单元测试覆盖正常编译、缺失 `slangc` 报错以及语法错误返回源文件路径与行号。
- [x] 3.2 提供公共 `bindless.slang` 头文件（按 Set 0 槽位 0..4 暴露基于 `u32` 索引的缓冲区、采样纹理、存储图像、采样器与加速结构访问辅助，业务缓冲不使用 Vulkan 专属 64 位 BDA 裸指针），实现反射 ABI 校验（拒绝超过 128 字节的 Push Constants 或越界/冲突的描述符绑定）；编写测试编译典型图形、计算与光追 `.slang` 测试着色器，验证反射断言、错误拒绝并在 `spirv-val` 可用时通过 SPIR-V 合法性校验。
- [x] 3.3 实现构建期着色器编译与头文件依赖跟踪（`rerun-if-changed`）及开发期按路径重编接口，编写修改被包含头文件后产出同步更新的测试，并补充 `crates/bee-shader/README.md` 说明 `slangc` 配置方式与全局 Bindless 约定。

## 4. Vulkan 1.3 后端核心实现（`crates/bee-rhi-vulkan`）

- [x] 4.1 实现 Vulkan 1.3 实例、验证层与有界诊断回调及物理设备过滤打分选卡（强制要求 Vulkan 1.3 核心特性 `dynamicRendering`、`synchronization2`、`timelineSemaphore`、`bufferDeviceAddress`、`descriptorIndexing`，按独显优先、光追优先、专用队列与显存容量打分，无可用 1.3 设备时汇总淘汰原因报错）；编写纯逻辑单测覆盖双显卡枚举顺序无关性、无光追回退和低于 1.3 拒绝，并运行 GPU 测试验证真实设备能力报告。
- [x] 4.2 接入 `gpu-allocator` 实现常规 `Buffer`/`Texture` 子分配（`Texture` 创建时即绑定默认 `ImageView`）、`CpuToGpu`/`GpuToCpu` 缓冲持久映射（拒绝映射 `GpuOnly`）、显式 `Heap` 与严格偏移/对齐检查的 `PlacedBuffer`/`PlacedTexture`，以及将复制与传输屏障录进命令流的 `StagingUploader`；编写 GPU 测试在 `VK_LAYER_VALIDATE_SYNC=1` 下验证批量创建资源、Staging 上传设备本地缓冲与纹理、非法偏移拒绝以及显式堆别名复用零错误。
- [x] 4.3 实现全局 Bindless 描述符池/集与全引擎共享的单一 `PipelineLayout`（Set 0 + 128B Push Constants，按硬件 `maxDescriptorSetUpdateAfterBind*` 限额动态钳制容量）、`Device` 级 `Sampler` 去重缓存、`VkPipelineCache` 加载/导出，以及按 Timeline 完成进度延迟回收底层 Vulkan 对象与 `BindlessIndex` 槽位；编写 GPU 测试验证在途销毁资源不会提前释放且槽位在完成后安全复用。
- [x] 4.4 实现多队列拓扑映射（缺失专用队列时安全映射并报告）、按帧槽复用的可重置 `CommandPool`/主命令缓冲、`BarrierBatch` 单次 `vkCmdPipelineBarrier2` 合批、Dynamic Rendering、Graphics/Compute 管线、索引绘制与 Bindless 顶点拉取、以及 GPU 时间戳查询采样；编写 GPU 测试验证 Compute + Graphics Dynamic Rendering 协同、时间戳非零读回，并断言稳态多帧渲染期间每帧新增创建 `ImageView`/`Framebuffer`/`Sampler`/`DescriptorPool`/`Fence` 计数均为零。
- [x] 4.5 在支持硬件光追的设备上实现外部 `CommandEncoder` 录制的 BLAS/TLAS 构建与更新（调用方管理 Scratch，禁止内部 `submit().wait()`，三角计数若统计使用 `u64`）、设备本地 SBT 与光追管线创建及 `trace_rays`；编写 GPU 测试在 `VK_LAYER_VALIDATE_SYNC=1` 下验证单命令流内「构建加速结构 → 批量 Sync2 屏障 → 光追写入存储图像」结果正确，以及隐藏光追扩展时安全拒绝光追创建但保留图形与计算能力。

## 5. 原生零拷贝 Swapchain 与端到端验收

- [x] 5.1 基于 `raw-window-handle`、`ash::khr::surface` 与 `ash::khr::swapchain` 实现 `Swapchain`（每帧槽独立 `image_available` 信号量、每 Swapchain 图像独立 `render_finished` 信号量、Timeline 同步帧槽回收、零尺寸最小化暂停、`OUT_OF_DATE`/`SUBOPTIMAL` 安全重建与关闭前排空 GPU），验证相关逻辑与同步策略满足验证层约束。
- [x] 5.2 实现独立的 `winit` 原生验证示例（`crates/bee-rhi-vulkan/examples/native_swapchain.rs`），通过 Slang（`-O2`）与 `bindless.slang` 读取设备本地索引网格、棋盘格纹理与全局采样器，并用 Push Constants 驱动零拷贝 Swapchain 绘制；验证示例可正常启动、响应窗口缩放与最小化恢复并干净退出。
- [x] 5.3 完成全量集成验收：运行 `cargo test --workspace` 与 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-rhi -p bee-shader -p bee-rhi-vulkan -- --ignored --test-threads=1`，并在开启验证层时运行 `cargo run -p bee-rhi-vulkan --example native_swapchain`，确认全程零 Vulkan 验证 Error 且既有 v1 工作台编译与单测均未回归。

## Workflow follow-up

- 验收通过并经项目负责人确认后，执行 `openspec archive rhi-and-slang-foundation` 归档本阶段变更与规格。
- 归档完成后，基于 Stage 1 的实际 `bee-rhi` 接口起草下一阶段独立提案 `render-graph-core`（在纯 `bee-rhi` 上实现 SSA 声明式 `bee-rg`）。
