# bee-renderer

`bee-renderer` 通过 `bee-rhi`、`bee-rg`、`bee-scene` 与 `bee-shader` 实现后端无关的场景渲染。原生 Vulkan 和 `winit` 仅用于测试与示例。

## 帧编排

`Renderer::new` 创建光栅化、色调映射到输出的默认流程。用 `flow_mut().draft_mut()` 编辑具名端口与节点，再调用 `apply_flow()`。无效草稿会返回校验错误，继续使用已生效流程。将光栅节点改为 `ModuleKind::PathTracing` 即可切换路径。设备缺少光追能力时，`FrameReport::fallbacks` 会报告回退原因，已生效流程仍保留选定的节点。

每帧调用 `Renderer::render`，传入同一 `GraphExecutor`、当前 `WorldState` 和帧槽。`FrameTarget::Present` 直接将色调映射画到交换链图像。`FrameTarget::Texture` 用于应用自有的目标纹理，调用方须声明该纹理的前后状态并同步图外访问。`Renderer::close` 与 `GraphExecutor::close` 显式释放各自资源。`PipelineCache` 可在初始化时载入，在生成管线后导出。

`GpuScene` 依据场景修订同步设备本地数据。复用帧槽时只等待该槽之前的工作，BLAS 与 TLAS 构建直接提交给图形队列。一次实例位移只更新该实例数据及其 TLAS 输入记录。连续 32 次 TLAS 更新后，下一次位移触发完整构建。`FrameReport::work` 提供上传字节、构建、绘制与采样计数。

## 界面合成

`Renderer::record` 返回同一渲染图中的 `Rgba8Srgb` 视口输出。通过 `UiFrame::user_textures` 将该输出绑定至 `egui::TextureId::User`，再调用 `UiPass::record`，由同一次 `GraphExecutor::execute` 完成采样、叠加和呈现。执行后调用 `Renderer::finish_frame` 和 `UiPass::finish_frame`，退出时调用 `UiPass::close`。

`UiPass` 使用物理像素剪裁、分帧槽网格缓冲和增量图集上传。sRGB 目标由硬件在线性空间混合并编码。UNORM 目标在图内的 `Rgba16Float` 瞬态附件混合，再全屏编码。`Load` 模式要求 UNORM 目标支持采样，以便先解码已有背景。`Clear` 接收线性色，也适用于只能作为颜色附件的交换链。

## 渲染语义

- 光栅使用 Reverse-Z 深度和独立帧槽的 `Rgba16Float` 线性颜色。镜像实例切换光栅正面绕序，硬件光追统一使用网格局部空间的 CCW 正面。
- 路径追踪使用 `Rgba32Float` 历史和单样本逐帧平均。相机、场景、追踪设置或尺寸改变时从第一个样本开始。仅曝光改变时通过已提交的线性结果更新显示，绘制和采样计数保持不变。
- 两条路径共用金属度和粗糙度材质、基础色贴图、点光源与方向光。面光源与等距柱状环境贴图保留场景数据契约。

## 运行与验证

安装 Vulkan 验证层并让 `slangc` 位于 `PATH`，或通过 `BEE_SLANGC` 指定其路径。当前着色器在首次创建管线时以 `-O2` 编译。

`cargo run -p bee-renderer --example scene_viewer` 打开内置场景。空格切换渲染路径，左键拖动旋转相机，滚轮缩放，方向键移动选定实例，`+` 和 `-` 调整曝光。

```powershell
$env:VK_LAYER_VALIDATE_SYNC = '1'
cargo test -p bee-renderer -- --ignored --test-threads=1
cargo doc -p bee-renderer --no-deps
cargo run -p bee-renderer --example scene_viewer -- --verify
```
