# Proposal

## Why

当前的渲染原型将 `ash::vk` 和具体 Vulkan 管线类型直接暴露到 `bee-renderer` 与 `bee` 应用层，且 `crates/vulkan` 存在每帧重建 `ImageView`/`Framebuffer`/`Sampler`/`DescriptorPool`/`Fence`、无显存子分配器、场景数据滞留 `HOST_VISIBLE` 内存、加速结构构建同步阻塞、`glslc` 绑定单 API 且对光追着色器使用 `-O0` 编译，以及未按独显/光追能力打分选卡等问题。为支撑「基于渲染图的多图形 API 高性能渲染器」目标，需要先建立后端无关的自研薄 RHI、跨 API 的 Slang 着色器管线与现代 Vulkan 1.3 后端基础，并通过原生零拷贝 Swapchain 形成独立可验证的底层闭环。

## What Changes

- 新增后端无关的图形硬件抽象层 `crates/bee-rhi`：采用句柄化资源与现代图形 API 公共子集（Dynamic Rendering、Synchronization2/Enhanced Barriers 批量屏障、显式 `Heap` 与 `PlacedResource`、Timeline Semaphore 与多队列提交、全局 Bindless `u32` 句柄 + 128B Push Constants、外部命令流录制的硬件光追加速结构与光追管线接口、GPU 时间戳查询、以及基于 `raw-window-handle` 的原生 `Swapchain`）。
- 新增基于 Slang 的着色器管线 `crates/bee-shader`：通过统一产物结构与反射边界隔离编译器实现，首期使用 `slangc` CLI 将 `.slang` 编译为带优化（`-O2`/`-O3`）的 SPIR-V 并导出反射信息；提供统一的 `bindless.slang` 头文件，约定纹理与缓冲区统一使用 `u32` Bindless 句柄以保证未来向 DX12 SM6.6 与 Metal 3 零修改迁移。
- 新增基于 Vulkan 1.3 的后端实现 `crates/bee-rhi-vulkan`：以 **Vulkan 1.3 为最低基线**（不兼容旧版 1.0/1.2 回退），接入显存子分配器（如 `gpu-allocator`）、Staging 到 `DEVICE_LOCAL` 上传与持久映射动态缓冲、优先独显与硬件光追的物理设备打分选卡、随资源常驻的 `ImageView`/全局 `Sampler` 缓存/每帧槽复用 `CommandPool` 与 `Fence`/基于 Timeline 的延迟资源回收、以及原生零拷贝 Swapchain 呈现。
- 新增极简 `winit` 原生验证示例（与现有 GPUI 应用解耦）：使用 Slang 着色器与 `bee-rhi-vulkan` 完成零拷贝 Swapchain 渲染、索引绘制、Bindless 纹理与缓冲区读取、窗口缩放/最小化恢复及验证层零错误验收。
- 保持既有 `crates/bee`、`crates/renderer`、`crates/vulkan`、`crates/scene` 在本阶段不被破坏，继续共存至后续渲染图、算法与 `egui` 工作台迁移阶段。

## Capabilities

### New Capabilities

- `rhi-core`: 后端无关的现代图形硬件抽象契约，涵盖句柄化资源、显式堆与放置资源、Dynamic Rendering、批量同步屏障、多队列与 Timeline 同步、全局 Bindless 绑定与 Push Constants、硬件光追接口以及原生 Swapchain。
- `shader-pipeline`: 基于 Slang 的跨 API 着色器编译、优化、反射与全局 Bindless ABI 约定管线，并隔离编译器调用边界以支持未来扩展其他目标语言与进程内 C-API。
- `vulkan-rhi-backend`: 面向 Vulkan 1.3 基线的 `rhi-core` 后端实现，提供独显/光追优先选卡、显存子分配、设备本地上传、资源复用与安全延迟回收、原生零拷贝呈现及验证层诊断。

### Modified Capabilities

无。既有 v1 规格在后续阶段迁移完成后再更新或退役。

## Impact

- Workspace 根目录 `Cargo.toml` 新增成员 `crates/bee-rhi`、`crates/bee-shader`、`crates/bee-rhi-vulkan`（以及验证示例二进制或 `examples/`）。
- 依赖边界严格单向：`bee-rhi` 仅依赖 `raw-window-handle` 等纯后端无关 crate，禁止引入 `ash` 或平台图形绑定；`bee-rhi-vulkan` 引入 `ash` 与显存子分配器（如 `gpu-allocator`）；验证示例引入 `winit`。
- 构建与运行环境需要支持 Vulkan 1.3 的驱动/SDK 与可用的 `slangc` 编译器；开发验证继续依赖 `VK_LAYER_KHRONOS_validation` 与 `VK_LAYER_VALIDATE_SYNC=1`。
- 本阶段不交付新的 SSA Render Graph（`bee-rg`）、不迁移完整场景与光栅/路径追踪算法、不重写 `egui` 工作台、不实现 DX12 或 Metal 后端。
