# Proposal

## Why

Stage 1–3 已完成 `bee-rhi`、`bee-shader`、`bee-rhi-vulkan`、`bee-rg`、`bee-scene` 与 `bee-renderer` 的全套现代渲染底座，但桌面应用 `crates/bee` 仍耦合在 GPUI 0.2.2 与旧版 `crates/vulkan` / `crates/renderer` / `crates/scene` 原型之上：由于 GPUI 在 Windows 下缺乏外部零拷贝纹理接口，视口每帧被迫执行 GPU→CPU 像素读回再上传至 GPUI（在 HiDPI 与抽屉收起时像素带宽倍增），Gizmo 拖动触发全窗口多面板重绘及整场景深拷贝/深比较，`Render Flow` 也仅能编辑旧版单端口固定三节点列表。现在需要完成最后阶段的 `winit` + `egui` 零拷贝工作台迁移并彻底退役全部旧版原型代码与遗留规格，闭合 Bee v2 架构演进。

## What Changes

- 新增跨图形 API 通用界面合成模块 `UiPass`（位于 `crates/bee-renderer`，生产依赖仅新增纯算法 UI 库 `egui`，严禁引入 `ash`、`bee-rhi-vulkan` 或 `winit`）：
  - 基于 `bee-rhi` + `bee-rg` + 1 个开启 `-O2` 优化的 Slang 着色器，在同一渲染图末尾直接将 `egui` 裁剪图元与按 `egui::TextureId::User` 注册的 `bee-rg` 3D 视口输出纹理零拷贝合成绘制到 `Swapchain`（或离屏测试纹理）——**0 次 CPU 像素读回、0 Airspace 遮挡、一次编写跨全图形 API**。
  - 支持按 `frame_slot` 动态上传 UI 顶点/索引缓冲、增量更新字体与图标图集子区域（`ImageDelta::pos`）、动态剪裁矩形（Scissor）、预乘 Alpha 混合与精确 sRGB 色彩空间转换。
- 对 `bee-rhi`、`bee-rhi-vulkan`、`bee-rg` 与 `bee-renderer` 做最小配套补齐：
  - 在 `bee-rhi::CommandEncoder`、`bee-rhi-vulkan` 与 `bee-rg::PassEncoder` 中补充动态剪裁矩形 `set_scissor` 与预乘 Alpha 混合模式（`BlendMode::Premultiplied`）；扩展 `bee-rhi-vulkan` 验证诊断日志以区分 `Warning`/`Error`、保留标准错误输出并支持增量拉取。
  - 在 `bee-renderer::ModuleGraph` 中支持节点级参数与画布坐标元数据（如 `ToneMapping` 节点的 `exposure_ev` 与节点位置），使可视化节点图与场景文档直接共享同一份多端口流程模型。
- **BREAKING**：将桌面应用 `crates/bee` 从 GPUI 全面迁移至 `winit 0.30` + `egui 0.37` + `egui-winit 0.37` + `egui_dock 0.22` + `egui-snarl 0.13` + `rfd 0.18`：
  - 重建统一炭灰深色主题的项目引导页（`Bee Projects`）与 6 面板可停靠工作台（左 `Scene`、中 `Viewport`、右 `Properties`，底部默认收起抽屉 `Files`、`Console`、`Render Flow`），完整保留顶栏 `File`/`View` 菜单、场景选择器及键盘可访问性。
  - 使用 `egui-snarl` 将 `Render Flow` 升级为可缩放平移的多输入多输出命名端口贝塞尔连线节点画布，支持节点增删、端口连线/断开、节点参数编辑、`Apply flow` 事务校验与无效草稿错误回滚。
  - 复用并适配至 `bee-scene` 代际句柄体系的资产：项目与场景原子持久化/备份恢复（`project.rs`）、剪切感知变换分解（`transform.rs`）、基于 Reverse-Z 相机与 `InstanceId` 的精确射线拾取（`picking.rs`）及视口矢量覆盖层 `Gizmo`（移动/旋转/缩放，`W`/`E`/`R` 快捷键，拖动期间仅更新单个 `InstanceId` 矩阵，零整场景克隆、零全量深比较）。
  - 将 `.beescene` 升级至 `format_version: 2`（完整持久化 v2 PBR 材质、方向光/点光、Reverse-Z 起始相机及多端口 `ModuleGraph`），同时透明兼容读取并自动迁移旧版 `format_version: 1` `.beescene` 文件。
- **彻底清理遗留代码与旧规格**：移除 `gpui`、`gpui-component`、`gpui-component-assets`、`image`、`async-channel` 读回队列及 `crates/vulkan`、`crates/renderer`（`bee-renderer-legacy`）、`crates/scene`（`bee-scene-legacy`）与 `workbench_probe` 示例；同步更新根目录 `README.md` 并退役已被 v2 规格取代的四份旧版规格。

## Capabilities

### New Capabilities
- `ui-render-pass`: 基于 `rhi-core` 与 `render-graph-core` 的跨图形 API 即时模式界面渲染 Pass，负责动态 UI 网格上传、字体与图集局部增量更新、3D 视口纹理零拷贝采样合成、动态剪裁及预乘 Alpha / sRGB 精确输出。

### Modified Capabilities
- `rhi-core`: 补充动态渲染剪裁矩形指令与图形管线颜色混合模式（含预乘 Alpha）契约。
- `vulkan-rhi-backend`: 实现动态剪裁与预乘 Alpha 混合映射，并支持带级别区分与增量读取的验证诊断通道。
- `render-graph-core`: 在延迟命令流编码器中支持录制并重放动态剪裁矩形命令。
- `module-graph`: 支持在多端口编排图节点上挂载可序列化的节点参数与画布布局元数据。
- `editor-workbench`: 迁移至基于 `egui_dock` 与 `egui-snarl` 的停靠工作台及多端口贝塞尔连线 `Render Flow` 节点画布。
- `interactive-viewport`: 切换为按视口区域渲染并经 `UiPass` 零拷贝直出 `Swapchain` 的低延迟交互视口与零遮挡 Gizmo 覆盖层。
- `project-scenes`: 升级 `.beescene` 至保存完整 v2 场景与多端口节点图的第 2 版格式，并保持对第 1 版 `.beescene` 文件的兼容加载与升级保存。

### Retired Capabilities (via `retire_capabilities`)
- `vulkan-backend`: 已被 `rhi-core` 与 `vulkan-rhi-backend` 完全取代。
- `raster-rendering`: 已被 `modern-render-pipelines` 完全取代。
- `path-tracing`: 已被 `modern-render-pipelines` 完全取代。
- `render-graph`: 已被 `render-graph-core`、`module-graph` 与更新后的 `editor-workbench` 完全取代。

## Impact

- Workspace 最终收敛为干净的 7 个现代成员：`bee-rhi`、`bee-shader`、`bee-rhi-vulkan`、`bee-scene`、`bee-rg`、`bee-renderer`、`bee`；彻底删除 `crates/vulkan`、`crates/renderer`、`crates/scene` 及全部 GPUI / Direct3D 11 测试依赖。
- 严格遵守架构红线：`bee-renderer` 仅引入纯 Rust 的 `egui = { version = "0.37", default-features = false }` 表达裁剪网格与纹素增量，零 `winit` / `ash` / `bee-rhi-vulkan` 生产依赖；仅顶层二进制 `crates/bee` 组装 `winit`、`egui-winit`、`egui_dock`、`egui-snarl`、`rfd` 与 `bee-rhi-vulkan::VulkanDevice`。
- 根目录 `README.md` 全面更新为 Bee v2（Vulkan 1.3 + Slang + Render Graph + `egui` 零拷贝工作台）构建、操作与验证指南。
