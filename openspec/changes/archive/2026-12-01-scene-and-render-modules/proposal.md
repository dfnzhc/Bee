# Proposal

## Why

Stage 1 与 Stage 2 已完成后端无关的 `bee-rhi`、Slang 编译管线、Vulkan 1.3 后端与 SSA 渲染图 `bee-rg`，但当前场景与渲染算法仍停留在旧版原型（`crates/scene` 与 `crates/renderer`）：场景使用单 `Arc<Scene>` 深拷贝与深比较并硬编码 Vulkan 相机投影，CPU 侧展开丢弃索引缓冲且所有几何/材质/实例数据滞留 `HOST_VISIBLE` 内存；旧 `ModuleGraph` 仅支持单输入单输出的固定 3 节点链；光栅化缺乏按网格排序合批、独立双帧槽 HDR 目标与一致的双面法线语义；路径追踪仍存在同步 `wait()` 阻塞构建加速结构、TLAS 长期仅 Refit 退化、`u32` 三角计数溢出、无优化着色器、缺次像素抖动与俄罗斯轮盘、重阴影 Payload 及 `16ms` 采样限速等瓶颈。现在需要在新底座之上重构句柄化场景库、多端口算法编排图与三大核心 Slang 渲染模块，打通高性能光栅与路径追踪双路径闭环。

## What Changes

- 新增句柄化场景与资产库 `crates/bee-scene`（与旧版 `crates/scene` 隔离共存，旧包改用 `*-legacy` 包名并通过 Cargo `package` 别名保持旧工作台零源码改动编译）：
  - 以强类型代际句柄（网格、材质、纹理资产、光源、实例）和共享不可变几何/纹素载荷替代整场景 `Arc<Scene>` 深拷贝与逐顶点深比较，提供按域划分的版本号与细粒度脏集追踪，移动单个实例零几何复制。
  - 保留索引三角形缓冲（`u32` / `u16`），扩展顶点布局（位置、法线、带手性的切线、UV）、材质模型（金属度-粗糙度 PBR、自发光、`double_sided` 双面标志、可选基础色纹理句柄）与光源/环境契约（点光源、方向光、常量环境光，并预留面光源与 HDRI 环境贴图结构），相机数学采用右手系与默认 **Reverse-Z**（近平面 `1.0`、远平面 `0.0`）且不硬编码特定图形 API 的裁剪空间 Y 翻转。
- 新增多端口算法编排图与三大基础渲染模块 `crates/bee-renderer`（零 `ash`、`bee-rhi-vulkan` 或窗口框架生产依赖）：
  - **多端口 `ModuleGraph`**：基于模块 Trait 与注册表支持多输入、多输出命名类型端口的有向无环图（支持任意分支与多路汇合），提供环路与端口类型校验、生效图与草稿图分离、光追不可用时的无损光栅预览回退，并将拓扑节点自动降级注册为 `bee-rg` 的一个或多个内部 Pass，在拓扑兼容时跨帧与跨缩放复用 `bee-rg` 编译计划。
  - **设备本地增量 `GpuScene`**：通过 `bee-rhi` 持久映射上传缓冲与 `bee-rg` 传输复制 Pass 将静态/动态网格、材质、纹理、光源及实例数据同步至 `DEVICE_LOCAL` 显存，按场景脏集增量更新缓冲与加速结构。
  - **现代光栅化模块（Slang `-O2`/`-O3`）**：采用索引绘制、Bindless 顶点/实例/材质/纹理/光源读取、按网格与管线状态排序合批、`PipelineCache` 复用、Reverse-Z 深度遮挡、与路径追踪严格一致的单/双面及负缩放镜像法线语义，以及按 `frame_slot` 隔离的 `Rgba16Float` HDR 颜色目标（消除双帧槽串行化并支持纯曝光重映射复用）。
  - **现代路径追踪模块（Slang `-O2`/`-O3`）**：将 BLAS/TLAS 构建与更新纳入 `bee-rg` 命令流并复用持久对齐 Scratch 缓冲（零 CPU `wait()` 阻塞），支持 TLAS 按阈值周期性完整重建与 `u64` 总三角形上限校验；着色器实现次像素抖动抗锯齿、PCG/哈希随机数、俄罗斯轮盘、独立轻量 4B 阴影射线 Payload 与专用 Shadow Miss、基于几何法线的自适应射线偏移、点光/方向光随机采样加权及 `Rgba32Float` 跨帧渐进累积，彻底移除 `16ms` 采样休眠限速。
  - **色调映射与原生验证闭环**：实现支持纯曝光变动时跳过场景光栅/光追重算直接复用有效 HDR 结果的色调映射模块，并提供独立 `winit` 原生 Swapchain 示例支持实时切换光栅/路径追踪、交互浏览、实例变换与 `--verify` 自动验收。
- 对 `crates/bee-rhi` 与 `crates/bee-rhi-vulkan` 做最小非破坏性补齐：为图形管线补充面剔除与正面绕序配置，为 TLAS 实例补充背面剔除禁用与三角形绕序翻转标志，确保单/双面材质与负行列式镜像实例在光栅与硬件光追下行为一致。

## Capabilities

### New Capabilities
- `scene-foundation`: 后端无关的句柄化三维场景与资产模型，涵盖代际句柄存储、细粒度增量脏追踪、索引几何、可扩展 PBR 材质与多类型光源契约，以及默认 Reverse-Z 的解耦相机数学。
- `module-graph`: 构建于 `render-graph-core` 之上的多输入多输出命名端口渲染模块编排图与增量设备本地场景同步机制，支持任意 DAG 分支汇合、草稿校验回退及跨帧执行计划复用。
- `modern-render-pipelines`: 基于 Slang 优化管线与全局 Bindless 契约的现代光栅化、硬件路径追踪与色调映射渲染模块实现，保证双路径视觉与法线语义一致、增量加速结构无阻塞更新及纯曝光零重绘响应。

### Modified Capabilities
- `rhi-core`: 为图形管线描述符补充面剔除与正面绕序配置，并为顶层加速结构实例补充背面剔除开关与绕序翻转标志契约。
- `vulkan-rhi-backend`: 将新增的图形管线面剔除/正面绕序状态与加速结构实例朝向标志映射至底层 Vulkan 1.3 光栅化与 KHR 光追实例编码。

## Impact

- Workspace `Cargo.toml` 新增成员 `crates/bee-scene` 与 `crates/bee-renderer`；旧版 `crates/scene` 与 `crates/renderer` 包名调整为 `bee-scene-legacy` 与 `bee-renderer-legacy`，旧版 `crates/bee` 通过 Cargo `package` 别名继续无改动编译与测试，留待 Stage 4 统一退役。
- 严格守住依赖红线：`bee-scene` 与 `bee-renderer` 的生产依赖绝不引入 `ash`、`bee-rhi-vulkan`、`gpui` 或 `winit`；`bee-renderer` 仅在 `dev-dependencies` 引入 `bee-rhi-vulkan` 与 `winit` 用于 GPU 集成测试与原生窗口验证示例。
- `crates/bee-rhi` 与 `crates/bee-rhi-vulkan`（及 `bee-rg` 测试中的 `MockDevice`）同步适配图形管线剔除与光追实例标志字段。
- 本阶段不实现 `egui` 通用 `UiPass`、不迁移 `egui_dock` / `egui-snarl` 桌面工作台，也不删除旧 GPUI 应用（均归属 Stage 4）。
