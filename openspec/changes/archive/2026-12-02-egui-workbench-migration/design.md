# Design

## Context

动机与变更总览见 `proposal.md`，外部契约见 `specs/` 下 12 份增量规格。当前工作区已完成 Stage 1–3，需要对全栈界面合成、停靠工作台、场景文件版本升级与旧代码退役锁定以下关键工程约束：

1. **已核实的依赖版本对齐矩阵**：在当前 `rustc 1.100.0` 下，`egui = "0.37"`、`egui-winit = "0.37"`、`egui_dock = "0.22"`、`egui-snarl = "0.13"`、`winit = "0.30"` 与 `rfd = "0.18"` 均原生共享同一套 `egui 0.37`、`winit 0.30`、`raw-window-handle 0.6` 与 `windows-sys 0.61` 版本，无多版本重名冲突。注意 `egui 0.37` 默认特性集为空（`default = []`），顶层 `crates/bee` 必须显式启用 `egui` 的 `default_fonts` 特性以加载内置字体，而后端无关的 `crates/bee-renderer` 仅使用 `default-features = false`。
2. **动态剪裁与预乘混合缺口**：`bee-rhi-vulkan` 图形管线已启用 `VK_DYNAMIC_STATE_SCISSOR`，但 `bee-rhi::CommandEncoder` 与 `bee-rg::PassEncoder` 尚未暴露 `set_scissor`；同时 `ColorTarget` 当前仅支持直通 Alpha（`SRC_ALPHA, ONE_MINUS_SRC_ALPHA`），而 `egui` 顶点颜色（`Color32`）与字形图集均为预乘 Alpha（`ONE, ONE_MINUS_SRC_ALPHA`）。
3. **跨格式零重伽马色彩空间约束**：`VulkanSwapchain` 优先选择 `Bgra8Srgb` / `Rgba8Srgb`（回退 `*Unorm`），而离屏 GPU 测试亦可能使用 `Rgba8Unorm` 或 `Rgba8Srgb`。`ToneMapModule` 与 `UiPass` 必须在硬件 sRGB 与线性采样之间严格对齐，杜绝双重 sRGB 变亮或遗漏 sRGB 变暗。

## Goals / Non-Goals

**Goals:**
- 在 `bee-renderer` 内交付零 `ash`/`winit` 依赖的跨 API `UiPass`，与 3D `ModuleGraph` 共用同帧 `bee-rg::GraphBuilder` 直接呈现至 `Swapchain`。
- 在 `crates/bee` 内基于 `winit` + `egui_dock` + `egui-snarl` 完整落地项目引导页与 6 面板工作台，消除 CPU 像素读回、Gizmo 全窗口重绘扩散及整场景深拷贝。
- 实现 `.beescene` `format_version = 2` 持久化与 `format_version = 1` 透明无损迁移。
- 彻底删除 `gpui*`、`image`、`crates/vulkan`、`crates/renderer`、`crates/scene` 及旧版遗留测试，提供确定性的无头 `egui` + 真机 Vulkan 离屏与 `--verify` 端到端测试体系。

**Non-Goals:**
- 不实现外部三维模型（如 glTF/OBJ）导入器或材质纹理资产编辑器（`Files` 面板保持既有只读目录浏览边界）。
- 不实现 Direct3D 12 或 Metal 后端实现（但 `UiPass` 与工作台渲染接口严格面向 `bee-rhi` 泛型 `Device`）。

## Decisions

### 1. RHI 与 Render Graph 最小配套增强（`set_scissor`、`BlendMode`、分级增量诊断）

- **方案**：
  - 在 `bee-rhi` 中将 `ColorTarget::alpha_blend: bool` 升级为 `blend: BlendMode`（`None`、`Alpha`、`Premultiplied`）：`Premultiplied` 在 `bee-rhi-vulkan` 映射为 `src_color = ONE, dst_color = ONE_MINUS_SRC_ALPHA, src_alpha = ONE, dst_alpha = ONE_MINUS_SRC_ALPHA`。
  - 在 `bee-rhi::CommandEncoder` 新增 `fn set_scissor(&mut self, rect: Rect) -> Result<()>`：要求当前处于 `begin_rendering` 激活态且 `rect` 非空并完全落在 `RenderingInfo::area` 内；`bee-rg::PassEncoder` 新增 `Command::Scissor(Rect)` 保序重放；`VulkanEncoder` 调用 `cmd_set_scissor`。
  - 在 `bee-rhi-vulkan::DiagnosticLog` 中扩展 `DiagnosticSeverity { Warning, Error }`，在调试回调中将消息同步输出至 `eprintln!`（满足控制台与标准错误双路可见），并新增增量消费游标/拉取接口及溢出计数，供工作台 `Console` 每帧非阻塞拉取。
- **备选与取舍**：若每次切换 `egui` 剪裁框都结束并重启 `begin_rendering(LoadOp::Load)`，每帧会产生数十次冗余渲染通道切换；单次 `begin_rendering` 内调用动态 `set_scissor` 最契合现代图形 API。

### 2. 跨 API `UiPass` 与精确预乘 sRGB 色彩管线

- **方案**：
  - **数据边界**：`crates/bee-renderer` 新增 `UiPass`，输入为 `egui::TexturesDelta`、`Vec<egui::ClippedPrimitive>`、逻辑尺寸与 `pixels_per_point`、用户纹理绑定表 `&[(u64, RgTexture, SamplerDesc)]` 以及目标 `DisplayTarget`（附带清屏或保留背景策略）。
  - **动态网格与图集增量更新**：
    - 按 `frame_slot` 维护持久映射 `MemoryLocation::CpuToGpu` 的 UI 顶点缓冲（`STORAGE`，每顶点 20B：`pos: [f32; 2]`、`uv: [f32; 2]`、`color: u32`）与 `u32` 索引缓冲（`INDEX`），不足时按 2 的幂扩容。
    - 托管纹理（`egui::TextureId::Managed`）驻留为 `GpuOnly` `Format::Rgba8Srgb`（`COPY_DST | SAMPLED`）并按 `TextureOptions` 缓存 `SamplerId`：全量更新（`pos: None`）创建或替换纹理并整图复制；局部更新（`pos: Some([x, y])`）将既有纹理导入 `bee-rg` 的 `ui_upload` Pass，通过 `BufferTextureCopy { area: Rect { origin: [x, y], extent }, .. }` 仅更新变动子矩形；`TexturesDelta::free` 在帧录制后调用 `device.destroy_texture` 交由后端延迟回收。
  - **零拷贝视口纹理绑定**：对 `ClippedPrimitive` 引用的 `egui::TextureId::User(id)`，`UiPass` 在 `ui` Pass 上直接调用 `graph.read_texture(pass, rg_texture, TextureAccess::Sampled(FRAGMENT_SHADER))`，由 `bee-rg` 自动插入从前序色调映射附件写入到着色器只读采样的精确屏障，录制闭包通过 `PassResources::texture_index` 填入 Push Constants。
  - **统一预乘 sRGB 数学**：
    - 当 `ToneMapModule` 不直接连接最终交换链（即输出给 `UiPass` 采样的视口纹理）时，分配 `Format::Rgba8Srgb` 颜色纹理（`encode_srgb = 0`，硬件写出 sRGB8 并在 `UiPass` 采样时硬件解码回线性空间）。
    - `egui` 托管图集同样采用 `Format::Rgba8Srgb`（采样时硬件将预乘 sRGB 纹素解码至线性空间）。
    - `shaders/ui.slang`（`-O2` 编译）将顶点 `Color32` 的 `rgb` 分量从 sRGB 解码到线性空间（`a` 保持线性），与采样得到的线性纹素相乘得到线性预乘 `float4`：
      - 当 `UiPass` 目标格式为 `*Srgb`（如主流 `Bgra8Srgb` / `Rgba8Srgb` 交换链）时，单 Pass 直接写入目标附件，由硬件在线性空间执行预乘混合并自动编码为 sRGB（零中间纹理、零额外 Pass）。
      - 当 `UiPass` 目标格式为 `*Unorm`（如 `Bgra8Unorm` / `Rgba8Unorm` 交换链回退或 sRGB 编码语义的 `*Unorm` 离屏测试目标）时，因 `*Unorm` 硬件混合不会将背景从 sRGB 解码至线性空间，在同一 `GraphBuilder` 内先在线性瞬态纹理（`Format::Rgba16Float`，由 `bee-rg` 瞬态堆管理；若目标选择保留已有 `*Unorm` 背景则在首步先解码载入，清屏模式则直接在线性空间清屏）中完成线性预乘混合，再经同提交流内的全屏编码 Pass（入口点同置于 `shaders/ui.slang`）编码为 sRGB 写入最终 `*Unorm` 目标。

### 3. 单图同帧编排、视口尺寸自适应与非视口面板零重绘隔离

- **方案**：
  - 每帧在 `winit` 重绘事件中先运行 `egui::Context::run` 生成工作台 UI，获取 `Viewport` 面板画布区的逻辑矩形与物理像素尺寸 `viewport_extent`（被折叠、隐藏或宽高为 `0` 时跳过三维录制）。
  - **面板更新隔离**：维护一张持久 `History` 视口显示纹理（`Format::Rgba8Srgb`，`COLOR_ATTACHMENT | SAMPLED`）：
    - 当处于路径追踪持续采样，或 `accumulation_key`、`display_revision`、生效 `ModuleGraph`、`viewport_extent` 任一发生变化时，向当前 `GraphBuilder` 录制 `GpuScene` 与 3D `ModuleGraph`（输出写入该 `History` 视口纹理）；
    - 当仅发生非视口面板交互（如选中对象切换、控制台筛选、文件浏览、`Render Flow` 草稿编辑且光栅画面已就绪）时，直接以 `history_texture(..., reset = false)` 引用上一帧已就绪的视口纹理送入 `UiPass`，**0 次场景上传、0 次 3D 绘制/光追分发**。
  - `UiPass` 紧接在同一 `GraphBuilder` 末尾读取该视口纹理并绘制全部停靠面板、视口工具栏与矢量 `Gizmo` 覆盖层至 `Swapchain::present_target`，整帧仅调用一次 `GraphExecutor::execute`。

### 4. `ModuleGraph` 节点元数据、`egui_dock` 停靠工作台与 `egui-snarl` 节点画布

- **方案**：
  - **节点参数与布局元数据**：在 `bee-renderer::ModuleGraph` 中为节点增加可序列化的 `ModuleParams`（如 `ToneMapping { exposure_ev: f32 }`，在 `validate_structure` / `topological_order` 中校验 `exposure_ev.is_finite()` 且 `exp2()` 有限，并在 `lower_frame` 时供 `ToneMapModule` 读取）与可选 `position: [f32; 2]` 画布坐标；修改 `position` 不改变 `bee-rg` 编译签名。
  - **停靠与抽屉状态机**：使用 `egui_dock::DockState<PanelKind>` 管理 `Scene`、`Viewport`、`Properties`、`Files`、`Console`、`Render Flow` 六个面板。默认布局为左 `Scene`（约 18%）、中 `Viewport`（约 62%，保证 `1200×800` 下可见渲染面积远超 50%）、右 `Properties`（约 20%）；底部保留固定抽屉栏，展开时在主树下方挂载单活动面板抽屉节点，收起时记住所选标签并释放空间给中央区域；若用户将某抽屉面板拖至上方停靠区，点击底部入口直接定位聚焦该标签而不重复创建。
  - **`egui-snarl` 多端口画布**：`Render Flow` 面板将 `FlowState::draft_mut()` 映射至 `egui-snarl` 画布，按 `ModuleRegistry` 查询各节点的具名输入/输出端口与 `PortType` 配色渲染引脚与贝塞尔连线，支持缩放平移、右键/工具栏增删节点、拖拽连线/断线、节点内编辑 `exposure_ev` 及点击 `Apply flow` 提交事务校验；视口顶栏 `Raster` / `Path tracing` 快捷按钮同步更新源节点类型并触发 `Apply flow`。
  - **代际句柄拾取与 Gizmo**：将 `transform.rs`、`picking.rs`、`gizmo.rs` 从旧索引迁移至 `bee_scene::InstanceId` 与 Reverse-Z 相机矩阵（近 `z = 1.0`、远 `z = 0.0`）：Gizmo 通过 `egui::Painter` 在视口画布裁剪区内直接绘制抗锯齿轴线/圆环/缩放柄；拖动期间仅调用 `world.scene_mut().set_instance_transform(selected_id, preview_matrix)` 更新单个槽位，松开左键记录已提交矩阵，按 `Esc` 或失焦回写拖动前起始矩阵。

### 5. `.beescene` 第 2 版格式与第 1 版自动兼容迁移

- **方案**：
  - `project.rs` 允许加载 `format_version == 1` 或 `format_version == 2` 的 `.beescene` 文件（`format_version > 2` 或 `0` 仍明确报 `UnsupportedVersion`），显式保存统一写出 `format_version = 2` 并保留原文件的 `.beescene.bak` 备份。
  - 针对 `format_version == 1`：反序列化旧版 JSON 结构后，自动为旧网格补齐正交切线与零 UV、将 `DiffuseMaterial { albedo }` 映射为 `Material { base_color: [r, g, b, 1.0], metallic: 0.0, roughness: 1.0, double_sided: true, .. }`、将旧轨道相机参数换算为等效 `eye`/`target`/`fov_y`/`near`/`far`、并将旧单端口连接转换为命名端口边（`color -> color`、`display -> display`）及默认横向节点坐标。

### 6. 无头 UI + 真机 GPU 验收体系与旧代码退役

- **方案**：
  - 将工作台核心状态与 `egui::Context` 更新封装为独立于操作系统窗口消息循环的可测控制器：单测通过向 `egui::Context::run` 注入合成指针/键盘事件驱动面板、菜单、属性输入、`egui-snarl` 与 `Gizmo`，并在真机 GPU 集成测试中配合离屏 `FrameTarget::Texture` + `UiPass` 端到端验证三维视口与 UI 零拷贝合成像素。
  - 同时为 `bee` 二进制提供 `--verify`（或集成测试引导）模式，在真实 `winit` + `VulkanSwapchain` 窗口上自动跑完打开项目、切换光栅/光追、Gizmo 预览、缩放与最小化恢复及安全关闭全链路（`VK_LAYER_VALIDATE_SYNC=1` 零 Error）。
  - 迁移验收后一次性移除 `crates/vulkan`、`crates/renderer`、`crates/scene`、`workbench_probe.rs` 及 `gpui*`/`image`/`async-channel`/`windows`（D3D11 测试）依赖。

## Risks / Trade-offs

- **[路径追踪持续累积期间的 UI 响应性]** → 单帧仅累积 1 个样本且着色器经 `-O2` 编译并在同一交换链呈现节拍内推进（双 `frame_slot` 流水线重叠），不在主线程插入任何 `wait_idle` 或 `sleep`，既保持高帧率交互又持续推高样本数。
- **[窗口缩放或最小化时的剪裁边界]** → 当窗口最小化或视口折叠使宽高为 `0` 时，`Swapchain::acquire` 返回 `Minimized` 或视口跳过 3D Pass，`UiPass` 对所有 `clip_rect` 执行与目标尺寸的交集钳制并跳过零面积矩形，防止产生非法 Vulkan 剪裁区。
- **[旧版 v1 场景升级后的未保存标记判定]** → 打开 `format_version == 1` 场景时，将转换后的运行时文档快照作为当前会话的已保存基线（仅浏览相机或切换选择不标为 `Unsaved`）；当用户实际提交编辑或显式保存时，再原子写出第 2 版文件并保留第 1 版 `.bak`。

## Migration Plan

1. 先落地 `bee-rhi` / `bee-rhi-vulkan` / `bee-rg` 的动态剪裁、预乘混合与分级增量诊断，以及 `bee-renderer` 的 `ModuleGraph` 节点参数与通用 `UiPass`（通过独立真机 GPU 合成测试）。
2. 将 `crates/bee` 的 `project.rs`、`scene_document.rs`（含 v2 格式与 v1 迁移）、`transform.rs`、`picking.rs`、`gizmo.rs` 切换至新 `bee-scene` 与 `bee-renderer`。
3. 基于 `winit` + `egui` + `egui_dock` + `egui-snarl` + `rfd` 重建项目引导页与 6 面板工作台，接通单图零拷贝 `Swapchain` 主循环。
4. 删除 `crates/vulkan`、`crates/renderer`、`crates/scene` 与全部 GPUI 相关依赖，更新根 `README.md`，运行全工作区单测与真机同步验证闭环。
