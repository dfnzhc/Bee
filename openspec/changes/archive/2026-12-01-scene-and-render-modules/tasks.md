# Tasks

## 1. Workspace 包名共存脚手架与 RHI 几何朝向补齐

- [x] 1.1 将旧版 `crates/scene` 与 `crates/renderer` 的包名改为 `bee-scene-legacy` 与 `bee-renderer-legacy`，在 `crates/renderer/Cargo.toml` 与 `crates/bee/Cargo.toml` 中通过 Cargo `package` 别名映射回原导包名；在根 `Cargo.toml` 新建 `crates/bee-scene` 与 `crates/bee-renderer` 成员并配置严格依赖边界，运行 `cargo tree -p bee-scene -e normal`、`cargo tree -p bee-renderer -e normal` 确认零 `ash`/`bee-rhi-vulkan`/`winit`/`gpui`/`windows` 生产依赖，并运行 `cargo test --workspace` 确认旧版工作台零源码改动通过测试。
- [x] 1.2 在 `crates/bee-rhi` 中新增 `CullMode` 与 `FrontFace` 并扩展 `GraphicsPipelineDesc` 与 `AccelerationInstance`，同步适配既有调用点、`crates/bee-rg` 的 `MockDevice` 以及 `crates/bee-rhi-vulkan` 的光栅化状态与 `VkAccelerationStructureInstanceKHR` 朝向标志编码；新增 Vulkan GPU 单测验证单面背面剔除、双面不剔除及负行列式镜像实例在图形与光追管线下朝向一致，运行 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-rhi -p bee-rhi-vulkan -p bee-rg -- --ignored --test-threads=1` 全绿且零验证错误。

## 2. 句柄化三维场景与 Reverse-Z 相机基座（`crates/bee-scene`）

- [x] 2.1 实现 `crates/bee-scene` 的 `slotmap` 强类型代际句柄存储（网格、材质、纹理资产、光源、实例）与资产被引用保护，支持保留 `u16`/`u32` 索引三角形拓扑及扩展顶点布局（位置、法线、带手性切线、UV）、金属度-粗糙度 PBR 材质（含自发光、`double_sided`、可选基础色贴图句柄）、多类型光源（点光源、方向光与面光源预留）及环境描述（常量辐射与等距柱状贴图预留），并提供内置示例场景；编写单测验证非法几何/奇异矩阵拒绝、在用资产删除拦截与旧代际句柄失效，运行 `cargo test -p bee-scene` 通过。
- [x] 2.2 实现 `crates/bee-scene` 的分域修订计数、增量脏句柄水线追踪（单实例变换修改零几何拷贝）以及右手系默认 Reverse-Z（近 `1.0`、远 `0.0`，无硬编码裁剪空间 Y 翻转）相机数学与 `WorldState::accumulation_key`；编写单测覆盖近远平面标准设备坐标映射、逆矩阵射线方向重建、分域脏集隔离与纯曝光修订分离，编写 `crates/bee-scene/README.md` 并运行 `cargo test -p bee-scene` 与 `cargo doc -p bee-scene --no-deps` 零告警通过。

## 3. 多端口 `ModuleGraph` 编排与设备本地增量 `GpuScene`（`crates/bee-renderer`）

- [x] 3.1 在 `crates/bee-renderer` 中实现多输入多输出具名强类型端口的 `ModuleGraph`、模块降级特征与 `FlowState`（支持单输出扇出与多路汇合、环检测、端口类型与必需输入校验、`applied`/`draft` 双图事务语义，以及光追不可用时的非破坏性光栅回退）；基于模拟设备编写单测验证多分支汇合节点拓扑排序、未接入输出的悬空模块自动被 `bee-rg` 裁剪、非法草稿回退保持旧生效流程以及稳态参数/缩放更新复用 `bee-rg` 编译计划（`compilation_count` 不增加），运行 `cargo test -p bee-renderer` 通过。
- [x] 3.2 实现纯基于 `bee-rhi` 与 `bee-rg` 的按帧槽持久映射暂存上传环及设备本地 `GpuScene` 增量同步器（将网格顶点/索引、纹理、材质表、光源表、实例表同步至 `GpuOnly` 显存并通过 Bindless `u32` 索引与显式计数访问），集成异步 BLAS/TLAS 维护（持久对齐 `ACCELERATION_SCRATCH`、零 CPU `wait()`、`u64` 总三角形计数校验、仅实例移动时执行 `update_tlas` 且零 BLAS 重建、连续更新达阈值自动触发完整 `build_tlas`）；编写单测与 GPU 测试断言纯相机移动零上传/零加速结构构建、单实例位移零网格重传与零 BLAS 重建、高实例化 `u64` 三角计数不溢出以及周期完整重建计数生效，运行 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-renderer -- --ignored --test-threads=1` 零验证错误通过。

## 4. 现代 Slang 光栅化与色调映射模块

- [x] 4.1 编写开启 `-O2` 优化的 Slang 光栅化与色调映射着色器，在 `crates/bee-renderer` 中实现 `RasterModule` 与 `ToneMapModule`：支持按 `(front_face, double_sided, mesh_id)` 对乱序实例排序合批索引绘制、`PipelineCache` 加载导出、Reverse-Z 深度遮挡（`D32Float` 瞬态附件）、金属度-粗糙度 PBR + 自发光 + 基础色贴图 + 点光/方向光/常量环境光照、双面与镜像法线语义、按 `frame_slot` 独立驻留 `Rgba16Float` 颜色目标，以及纯曝光变化时跳过场景光栅重绘直接重映射最近有效 HDR 结果；编写单测与真机 GPU 测试验证穿插共享网格合批计数、双帧槽交替执行无阻塞及纯曝光零场景绘制，运行 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-renderer -- --ignored --test-threads=1` 零验证错误通过。

## 5. 现代 Slang 硬件路径追踪模块

- [x] 5.1 编写开启 `-O2` 优化的 Slang 路径追踪着色器组（`raygen`、主 `miss`、专用阴影 `miss`、`closesthit`），在 `crates/bee-renderer` 中实现 `PathTraceModule`：实现 Reverse-Z 逆投影射线重建与 PCG 次像素抖动抗锯齿、独立 4B 阴影 Payload（`ACCEPT_FIRST_HIT_AND_END_SEARCH | SKIP_CLOSEST_HIT_SHADER`）、几何面法线自适应起点偏移、点光与方向光随机采样加权、俄罗斯轮盘路径终止、与光栅严格一致的单双面与镜像法线语义、无 `16ms` 休眠限速的 `Rgba32Float` `History` 渐进累积、场景/相机/尺寸变更即时重置以及纯曝光变更跳过光线追踪（保持 `sample_count` 不变）；编写真机 GPU 测试验证直接光遮挡阴影、多次弹射间接光照、双路径单双面/镜像实例朝向一致、连续帧累积收敛与失效清零，编写 `crates/bee-renderer/README.md` 并运行 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-renderer -- --ignored --test-threads=1` 与 `cargo doc -p bee-renderer --no-deps` 零告警、零验证错误通过。

## 6. 原生 Swapchain 双路径实时切换与端到端验收

- [x] 6.1 在 `crates/bee-renderer/examples/` 新增原生 `winit` + `Swapchain` 双路径验证示例，支持实时切换光栅化与路径追踪、相机旋转缩放、实例变换更新、曝光调节、窗口缩放与最小化恢复，并提供 `--verify` 自动验收模式（逐项断言双路径实时切换呈现、仅拖相机 0 缓冲/加速结构重建、仅移物体 0 BLAS 重建、仅改曝光 0 新增光追样本以及稳态帧零新增底层 `ImageView`/`Sampler`/`DescriptorPool`/`Fence`）；运行 `cargo test --workspace`、`$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-rhi -p bee-shader -p bee-rhi-vulkan -p bee-rg -p bee-scene -p bee-renderer -- --ignored --test-threads=1` 与 `cargo run -p bee-renderer --example scene_viewer -- --verify` 全部通过且 Vulkan 验证层零 Error。

## Workflow follow-up

- 完成真机双路径与同步验证验收后，归档 `scene-and-render-modules` 并将增量规格同步至 `openspec/specs/`。
- 基于定型后的 `bee-rhi`、`bee-rg`、`bee-scene` 与 `bee-renderer` 发起 Stage 4 独立提案 `egui-workbench-migration`（实现跨 API 通用 `UiPass`、迁移 `winit` + `egui_dock` + `egui-snarl` 零拷贝工作台，并统一退役旧 GPUI 与 `*-legacy` / `crates/vulkan` 代码）。
