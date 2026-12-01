# Design

## Context

动机与范围见 `proposal.md`，外部行为契约见 `specs/` 下五个能力增量规格。当前工作区已完成 Stage 1（`bee-rhi`、`bee-shader`、`bee-rhi-vulkan`）与 Stage 2（`bee-rg`），但现有 `crates/scene` 与 `crates/renderer` 仍占用 `bee-scene` 和 `bee-renderer` 包名并被旧版 GPUI 应用 `crates/bee` 直接依赖。同时在代码审查中确认了三项必须在设计层锁定的底层约束：

1. **绑定与存储图像约束**：`bee-shader` 的 `bindless.slang` 对每个编译单元绑定单一存储图像格式（默认 `rgba32f`，且 `VulkanDevice` 未强依赖 `shaderStorageImageWriteWithoutFormat`），但采样纹理 `Texture2D<float4>`（`SampledTexture`）对 `Rgba16Float` 与 `Rgba32Float` 格式完全通用。
2. **光栅与硬件光追朝向差异**：`bee-rhi` 当前固定 `CullMode = None` 且 `AccelerationInstance` 实例标志恒为 `0`。在 Vulkan 1.3 规范中，光栅化在二维帧缓冲空间判定面积符号（负行列式镜像变换会反转屏幕绕序），而硬件光追将射线变换回**局部空间（Object Space）**判定面积符号：右手系局部空间中的逆时针（CCW）三角形在默认 `flags = 0` 下即为正面（`a < 0`），仅顺时针（CW）网格才需置位 `VK_GEOMETRY_INSTANCE_TRIANGLE_FLIP_FACING_BIT_KHR`（`0x2`，历史别名 `TRIANGLE_FRONT_COUNTERCLOCKWISE` 源于左手系约定），且实例变换的负行列式不会改变局部空间绕序。
3. **后端无关上传约束**：`StagingUploader` 位于 `bee-rhi-vulkan` 内部，后端无关的 `bee-renderer` 必须仅通过 `bee-rhi` 与 `bee-rg` 完成 `CpuToGpu -> GpuOnly` 增量传输。

## Goals / Non-Goals

**Goals:**
- 在不改动任何旧版 `.rs` 源码的前提下，让新 `crates/bee-scene` 与 `crates/bee-renderer` 直接使用最终包名并与旧工作台共存编译。
- 以代际句柄 + 不可变共享载荷 + 分域脏追踪实现 $O(1)$ 快照与局部场景同步。
- 构建支持任意多端口分支与汇合的 `ModuleGraph`，无缝降级至 `bee-rg` 并保持稳态零重编译。
- 打通光栅化（双帧槽 `Rgba16Float`）、路径追踪（图内异步 BLAS/TLAS + `-O2` Slang + `Rgba32Float` 渐进累积）与色调映射（含纯曝光零重绘快路径），保证单/双面与镜像实例在双路径严格一致。

**Non-Goals:**
- 不实现 `egui` 通用 `UiPass`、`egui_dock` 面板或 `egui-snarl` 节点编辑器 UI（归属 Stage 4）。
- 面光源采样与 HDRI 环境贴图重要性采样在本阶段仅于 `bee-scene` 中建立完整数据契约与校验，GPU 着色器聚焦点光源、方向光与常量环境辐射。
- 不实现实时降噪器、阴影贴图或延迟 G-Buffer 光照模块（但 `ModuleGraph` 多端口架构须原生支持此类拓扑）。

## Decisions

### 1. Workspace 新旧包名共存策略：旧包改名 `*-legacy` + Cargo `package` 别名

- **方案**：将旧 `crates/scene/Cargo.toml` 与 `crates/renderer/Cargo.toml` 的 `[package].name` 改为 `bee-scene-legacy` 与 `bee-renderer-legacy`；在 `crates/renderer/Cargo.toml` 与 `crates/bee/Cargo.toml` 中通过 `bee-scene = { path = "../scene", package = "bee-scene-legacy" }`（及 `bee-renderer` 同理）映射原 crate 标识符。新建 `crates/bee-scene` 与 `crates/bee-renderer` 直接占用最终名称。
- **备选与取舍**：若将新包临时命名为 `*-v2`，Stage 4 需跨全仓批量替换依赖与导包名；利用 Cargo 原生包重命名可在旧代码零行修改的前提下一步到位定型新包名。

### 2. RHI 最小朝向扩展与单双面 / 镜像实例统一数学

- **方案**：
  - 在 `bee-rhi` 中新增 `CullMode { None, Front, Back }` 与 `FrontFace { CounterClockwise, Clockwise }`：
    - `GraphicsPipelineDesc` 增加 `cull_mode: CullMode` 与 `front_face: FrontFace`（默认 `CullMode::None`、`FrontFace::CounterClockwise` 以兼容既有调用点）。
    - `AccelerationInstance` 增加 `front_face: FrontFace` 与 `cull_back_faces: bool`。
  - 在 `bee-rhi-vulkan` 中：
    - `graphics_pipeline` 将 `cull_mode` 与 `front_face` 映射至 `vk::PipelineRasterizationStateCreateInfo`。
    - `encode_instances` 在 `VkAccelerationStructureInstanceKHR` 第 52..56 字节的高 8 位写入 `vk::GeometryInstanceFlagsKHR`：当 `!cull_back_faces` 时置位 `TRIANGLE_FACING_CULL_DISABLE`（`0x1`）；右手系局部空间默认（`0`）已将逆时针（CCW）判为正面（`a < 0`），故仅当局部空间 `front_face == FrontFace::Clockwise` 时置位 `TRIANGLE_FLIP_FACING`（`0x2`）。
  - **相机与镜像一致性**：`bee-scene` 网格采用右手系局部空间逆时针（CCW）外法线约定，`Camera` 输出标准右手系 NDC（`+Y` 向上，Reverse-Z 近 `1.0` / 远 `0.0`）。
    - **光栅化**：顶点着色器写入 `SV_Position` 时翻转裁剪空间 `Y`（适配正高度视口）；当实例变换满足 `det(M_3x3) > 0` 时屏幕面积为正（选用 `FrontFace::CounterClockwise`），当 `det(M_3x3) < 0`（镜像负缩放）时二维投影绕序反转，光栅管线将该实例切换为 `FrontFace::Clockwise`（单面材质配 `CullMode::Back`，双面配 `CullMode::None`）。
    - **硬件光追**：光线遍历将射线经 `M^-1` 变换至局部空间求交，几何与射线同步镜像使局部空间绕序保持不变，故右手系 CCW 网格无论 `det(M_3x3)` 正负均保持 `AccelerationInstance::front_face = FrontFace::CounterClockwise` 与 `cull_back_faces = !double_sided`，并在 `TraceRay` 中传入 `RAY_FLAG_CULL_BACK_FACING_TRIANGLES`（双面实例由 `TRIANGLE_FACING_CULL_DISABLE` 自动豁免剔除）。
    - **法线一致性**：两路径统一以逆转置矩阵 `transpose(inverse(M_3x3))` 将局部顶点法线与局部几何面法线 `(p1 - p0) x (p2 - p0)` 变换到世界空间（若由世界空间边叉乘求几何法线则乘以 `sign(det(M_3x3))`），保证外法线方向不受负行列式翻转；如此 `SV_IsFrontFace` 与光追 `HitKind() == HIT_KIND_TRIANGLE_FRONT_FACE` 恒等价于“视线/光线位于外法线同侧”，双面材质仅需在背面命中时翻转法线即可在双路径完全一致。
- **备选与取舍**：若不在 RHI 暴露管线剔除与光追实例朝向控制位，单双面材质与镜像实例无法同时在硬件背面剔除开启时保持双路径一致；按“光栅翻转镜像绕序、光追保留局部绕序”分别映射 `FrontFace` 完全契合硬件求交空间定义。

### 3. `bee-scene` 句柄存储、分域版本与细粒度脏追踪

- **方案**：
  - 采用 `slotmap` 强类型句柄：`MeshId`、`MaterialId`、`TextureAssetId`、`LightId`、`InstanceId`，资产内部维护被引用计数，拒绝删除仍被存活实例或材质引用的资产。
  - 几何数据采用 `Mesh { vertices: Arc<[Vertex]>, indices: IndexBuffer }`（支持 `U16(Arc<[u16]>)` 与 `U32(Arc<[u32]>)`），`Vertex` 采用 48 字节对齐友好布局（`position: [f32; 3]`, `normal: [f32; 3]`, `tangent: [f32; 4]`, `uv: [f32; 2]`）。
  - 材质 `Material` 包含 `base_color: [f32; 4]`、`emissive: [f32; 3]`、`metallic: f32`、`roughness: f32`、`double_sided: bool`、`base_color_texture: Option<TextureAssetId>`；光源 `Light` 枚举涵盖 `Point`、`Directional` 与预留 `RectArea`；环境 `Environment` 涵盖常量辐射颜色与预留 `Equirectangular(TextureAssetId)`。
  - `Scene` 维护单调递增的分域修订号（`meshes`、`textures`、`materials`、`lights`、`instances`、`environment`）与自上次消费水线以来的脏句柄集合；`WorldState` 组合 `Scene`、`Camera`、`RenderSettings`、`DisplaySettings`，分别暴露 `accumulation_key()`（含场景内容、相机、渲染设置）与 `display_revision`。
- **备选与取舍**：相比整场景 `Arc<Scene>` 写时克隆，槽位表 + 分域水线使单实例拖动仅产生 1 条脏实例记录与常数级内存写入。

### 4. 多端口 `ModuleGraph` 与向 `bee-rg` 的零重编译降级

- **方案**：
  - 定义 `PortType`（`LinearSceneColor`、`DisplayColor`、`Depth`、`Normal`、`Custom(&'static str)`）、`PortDesc { name, port_type }` 及可序列化的有向边 `Edge { from_node, from_port, to_node, to_port }`。
  - 定义后端无关的 `RenderModule<D: Device>` 特征（或基于枚举/注册表的多态节点处理器），节点声明 `inputs() -> &[PortDesc]` 与 `outputs() -> &[PortDesc]`，在 `record_into_graph(&mut self, ctx: &mut ModuleBuildContext<'_, D>) -> Result<PortValues>` 中读取上游 `RgTexture` / `RgBuffer` 并向 `bee_rg::GraphBuilder` 注册一或多个内部 Pass。
  - `FlowState` 管理 `applied` 与 `draft` 两份 `ModuleGraph`：结构校验允许草稿暂缺输入，生效校验执行端口唯一性、类型一致性、精确单输出汇点与 Kahn 拓扑排序环检测；当生效图含 `PathTracing` 而 `device.capabilities().ray_tracing` 不可用时，执行期在克隆的运行图上将该节点替换为 `Rasterization` 并附带回退原因，不污染已保存图。
  - **跨帧计划复用**：`GpuScene` 仅在实际存在待上传字节或待构建 BLAS 时注册上传/构建 Pass；稳态帧（如连续旋转相机或渐进累积）生成的 `GraphBuilder` 拓扑与签名恒定，直接命中 `bee-rg::GraphExecutor` 内置的 `GraphCompiler` 缓存。

### 5. `GpuScene` 纯 RHI 增量上传与异步加速结构管理

- **方案**：
  - **纯 RHI 暂存环**：`GpuScene` 按 `frame_slot` 持有持久映射的 `MemoryLocation::CpuToGpu` 上传缓冲（`BufferUsage::COPY_SRC`，容量不足时扩容并延迟释放旧缓冲）。当帧存在脏网格、脏纹理、脏材质/光源或脏 TLAS 实例表时，在构图前将字节打包写入当前 `frame_slot` 的上传缓冲，导入 `GraphBuilder` 并添加单个 `scene_upload` Pass（`CopySource -> CopyDestination`）完成到 `GpuOnly` 资源的复制，由 `bee-rg` 自动合成后续着色器或加速结构构建屏障。
  - **GPU 缓冲紧凑表**：材质表、光源表、网格元数据表（记录每个网格的顶点/索引 Bindless `u32` 槽位与格式）及实例表（含世界矩阵、法线矩阵、网格槽位、材质槽位）均常驻 `GpuOnly` `STORAGE` 缓冲并通过 Bindless `u32` 索引访问，Push Constants 中显式传递实例数、光源数等计数（彻底消除空缓冲越界隐患）。
  - **异步 BLAS / TLAS 与周期重建**：
    - 每个网格在首次用于光追时创建 `BlasId`，在 `bee-rg` 的 `blas_build` Pass 中调用 `encoder.build_blas`；多个待建 BLAS 按 `scratch_alignment` 对齐切分持久 `ACCELERATION_SCRATCH` 缓冲区间并行录制，无任何 CPU `wait()`。
    - 顶层加速结构使用 `u64` 累计校验场景总三角形数；当实例集合或网格/朝向标志变化，或连续 `update_tlas` 次数达到阈值（默认 `32` 次）时，录制完整 `build_tlas` 并清零计数；当仅实例矩阵变化且未达阈值时，录制轻量 `update_tlas`（Refit），保证拖动变换期间 0 BLAS 重建且长期移动不发生 BVH 退化。

### 6. 双帧槽 HDR 隔离、高质量路径追踪与纯曝光零重绘快路径

- **方案**：
  - **采样纹理统一承接 `LinearSceneColor` 端口**：`ToneMapping` 模块始终以 `TextureAccess::Sampled(FRAGMENT_SHADER)`（通过 `Load` 精确读取像素或采样器读取）消费 `LinearSceneColor` 端口，因此天然兼容光栅产出的 `Rgba16Float` 与路径追踪产出的 `Rgba32Float`，无需格式转换拷贝。
  - **光栅化模块**：
    - 在 CPU 准备阶段按 `(front_face, double_sided, mesh_id)` 对实例索引排序，相同管线状态与网格的实例合并参数或连续发起索引绘制，彻底解决 `chunk_by` 在穿插实例下失效的问题；创建并复用 `PipelineCache`。
    - 为每个 `frame_slot` 维护独立的持久 `Rgba16Float` 颜色纹理（`COLOR_ATTACHMENT | SAMPLED`），瞬态深度纹理（`D32Float`，Reverse-Z 清零为 `0.0`，比较操作 `CompareOp::GreaterEqual`）交由 `bee-rg` 瞬态池管理并参与显存别名。
    - 记录最近一次完成录制的有效 HDR 槽位及其 `(accumulation_key, extent)`；当仅 `exposure_ev` 变化时，跳过光栅几何 Pass，直接将该有效 HDR 纹理以只读采样状态导入并交给 `ToneMapping`。
  - **路径追踪模块**：
    - Slang 着色器统一以 `Optimization::O2` 编译。射线由逆观察投影矩阵从 Reverse-Z 近平面（`z = 1.0`）指向远平面（`z = 0.0`）并叠加每帧 PCG 次像素抖动生成。
    - 管线绑定 2 个 Miss 着色器（`0`: 主光线环境未命中，`1`: 阴影未命中）与 1 个三角形 HitGroup，最大递归深度设为 `1`（主循环迭代弹射 + 单次阴影射线调用）：阴影射线使用独立 4 字节 `ShadowPayload` 与 `RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_SKIP_CLOSEST_HIT_SHADER`；起点沿着朝向入射半球的几何面法线做与坐标幅值自适应的偏移；每次弹射按权重随机抽取单盏点光源或方向光发射 1 条阴影射线并乘以选择概率倒数；从第 2 次弹射起启用俄罗斯轮盘终止；末次弹射跳过无用下一跳切空间构造。
    - 使用 `bee-rg` 的 `History` `Rgba32Float` 纹理（`STORAGE | SAMPLED`）保存渐进平均辐射度：`accumulation_key` 或尺寸变化时 `reset = true` 并将 `sample_count` 置为 `1`；静止帧 `reset = false` 递增 `sample_count` 且无任何休眠限速；仅 `exposure_ev` 变化时跳过光追 Pass，直接将 `History` 纹理（`reset = false`）作为 `LinearSceneColor` 交由 `ToneMapping` 重映射，`sample_count` 保持不变。

## Risks / Trade-offs

- **[多存储图像格式限制]** → 路径追踪仅对 `Rgba32Float` 累积图执行 `RWTexture2D` 读写，并直接将其作为只读 `SampledTexture` 暴露给下游 `ToneMapping`，避免在同一着色器内混用多种存储图像格式且省去额外复制纹理。
- **[多 BLAS 同帧构建 Scratch 竞争]** → 若单帧新建多个网格，按各网格 `build_scratch` 与 `scratch_alignment` 向上对齐分配不重叠的 `BufferSlice` 子区间（单帧总需求过大时分批或扩容持久 Scratch 缓冲），确保单 Pass 内无写写冲突。
- **[双帧槽下光栅纯曝光切换的在途同步]** → 若上一帧刚在 `slot 0` 渲染了新场景而下一帧在 `slot 1` 仅改曝光，跨物理队列无需转移（光栅与色调映射同在 `Graphics` 队列，硬件按提交序保序），且只读 `Sampled` 访问与 `slot 0` 已提交的末尾 `ShaderReadOnly` 导出状态完全一致，无读写竞争。

## Migration Plan

1. 先调整旧 `crates/scene` 与 `crates/renderer` 包名为 `*-legacy` 并在 `crates/bee` 中配置 Cargo `package` 别名，验证旧工作区测试零回归。
2. 补齐 `bee-rhi` 与 `bee-rhi-vulkan` 的 `CullMode` / `FrontFace` 与光追实例朝向标志，更新 `bee-rg` 的 `MockDevice` 并通过真机正背面一致性测试。
3. 依次落地 `crates/bee-scene` 与 `crates/bee-renderer`（含 `ModuleGraph`、`GpuScene`、三大渲染模块及原生 `winit` 双路径验证示例）。
4. 旧版 `crates/scene`、`crates/renderer`、`crates/vulkan` 保持不动，待 Stage 4 切换 `egui` 工作台后一次性清理。
