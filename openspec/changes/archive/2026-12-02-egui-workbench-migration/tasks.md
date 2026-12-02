# Tasks

## 1. RHI / 渲染图剪裁混合增强与分级诊断通道

- [x] 1.1 在 `crates/bee-rhi` 中新增 `BlendMode { None, Alpha, Premultiplied }` 替换 `ColorTarget::alpha_blend` 并为 `CommandEncoder` 新增 `set_scissor(rect)`；在 `crates/bee-rg` 的 `PassEncoder` 与 `MockDevice` 中支持录制、重放并记录剪裁指令，在 `crates/bee-rhi-vulkan` 中映射 `cmd_set_scissor` 与预乘混合因子，并扩展 `DiagnosticLog` 支持 `Warning`/`Error` 分级、标准错误同步输出与增量消费游标；编写单测与 Vulkan GPU 测试验证多剪裁框截断、越界剪裁报错、预乘半透明混合及分级诊断增量拉取，运行 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-rhi -p bee-rg -p bee-rhi-vulkan -- --ignored --test-threads=1` 全绿且零验证错误。
- [x] 1.2 在 `crates/bee-renderer` 的 `ModuleGraph` 中补充可序列化的节点参数（如 `ToneMapping` 节点的 `exposure_ev`）与可选二维画布坐标元数据，确保非法参数在校验时被拒绝且单纯改变画布坐标不触发 `bee-rg` 重编译；更新 `ToneMapModule` 与 `Renderer` 使中间视口输出纹理采用 `Format::Rgba8Srgb` 并暴露可供同帧 `UiPass` 串联的单图录制入口，运行 `cargo test -p bee-renderer` 与 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-renderer -- --ignored --test-threads=1` 通过。

## 2. 跨 API 通用 `UiPass` 与零拷贝合成管线（`crates/bee-renderer`）

- [x] 2.1 在 `crates/bee-renderer` 中引入 `egui = { version = "0.37", default-features = false }`（保持零 `ash`/`bee-rhi-vulkan`/`winit` 生产依赖），编写开启 `-O2` 优化的 `shaders/ui.slang` 并实现 `UiPass`：支持按 `frame_slot` 动态上传顶点/索引缓冲、托管纹理全量创建与 `ImageDelta::pos` 子区域增量更新及延迟释放、通过 `egui::TextureId::User` 零拷贝采样同帧 `bee-rg` 3D 视口纹理、物理剪裁矩形钳制与零面积跳过，以及 `*Srgb`/`*Unorm` 目标自适应的线性预乘 Alpha 合成；更新 `crates/bee-renderer/README.md`，运行 `cargo tree -p bee-renderer -e normal` 确认依赖边界，编写真机 GPU 集成测试验证字体图集局部更新、剪裁截断及 3D 视口 + UI 覆盖层同帧零拷贝合成像素准确，运行 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee-renderer -- --ignored --test-threads=1` 与 `cargo doc -p bee-renderer --no-deps` 零告警、零验证错误通过。

## 3. 场景文档 v2 升级、v1 兼容迁移与三维交互数学适配（`crates/bee`）

- [x] 3.1 将 `crates/bee` 的项目与场景持久化（`project.rs`、`scene_document.rs`）迁移至新 `bee-scene` 与 `bee-renderer`：升级正式写出格式为 `format_version = 2`（完整保存 PBR 材质、点光/方向光、Reverse-Z 起始相机及含节点参数和画布坐标的多端口 `applied_flow`/`draft_flow`），同时透明兼容读取并无损迁移 `format_version = 1` 旧 `.beescene` 文件（保留原子写入、`.bak` 备份恢复、锁文件与 `Trash/` 回收语义）；更新单测覆盖 v2 往返读写、v1 旧文件加载与显式保存升级及损坏文件拦截，运行 `cargo test -p bee --lib` 全部通过。
- [x] 3.2 将 `transform.rs`、`picking.rs` 与 `gizmo.rs` 迁移至 `bee_scene::InstanceId`、Reverse-Z 相机矩阵与 `egui` 逻辑坐标/矢量绘制原语（消除全部 `gpui::Pixels`/`Bounds` 依赖）：保留欧拉角连续性与带剪切矩阵仅允许世界轴平移的语义，确保点选最近可见表面与 `Move`/`Rotate`/`Scale` 手柄交互仅增量更新目标 `InstanceId` 矩阵（零整场景克隆、零全量深比较）；编写纯 CPU 单测验证 Reverse-Z 射线拾取遮挡、屏幕缩放/裁剪区命中及单轴/等比/剪切手柄编辑与 `Esc` 取消恢复，运行 `cargo test -p bee` 通过。

## 4. `winit` + `egui_dock` + `egui-snarl` 零拷贝工作台落地

- [x] 4.1 基于 `egui = { version = "0.37", default-features = false, features = ["default_fonts"] }`、`egui_dock = "0.22"`、`egui-snarl = "0.13"` 与可注入文件夹选择接口（生产环境对接 `rfd = "0.18"`）实现统一炭灰深色主题的项目引导页（新建/打开/最近项目定位与移除）及 6 面板停靠工作台：包含顶栏 `File`/`View` 菜单与场景选择器（切换/新建/复制/重命名/删除/设启动场景/设起始视角/未保存拦截与备份恢复对话框）、左 `Scene` 树、右 `Properties` 数值编辑器、底部可折叠抽屉（`Files` 资源根目录边界浏览、`Console` 1000 条有界分级筛选与溢出计数、以及基于 `egui-snarl` 的可缩放平移多端口贝塞尔连线 `Render Flow` 节点画布）及键盘焦点可访问性；编写无头 `egui::Context` 驱动的工作台单测覆盖默认布局占比、面板停靠与 `Reset Layout`、菜单与场景生命周期、`Files` 越界防护、`Console` 筛选及 `Render Flow` 多端口连线/错误回滚，运行 `cargo test -p bee` 通过。
- [x] 4.2 实现 `winit = "0.30"` + `egui-winit = "0.37"` + `VulkanDevice` + `GraphExecutor` + `Renderer` + `UiPass` 的单图零拷贝主窗口循环（双 `frame_slot` 流水线重叠、按视口面板物理区域尺寸渲染 3D 画面、非视口面板操作复用 `History` 视口纹理零 3D 重绘、视口单行工具栏与零遮挡 `Gizmo` 覆盖层绘制、光追不可用时自动光栅预览回退，以及窗口缩放/最小化恢复与退出前未保存确认及 GPU 安全排空），并提供 `--verify` 自动端到端验收模式；编写真机 GPU 集成测试验证停靠工作台零拷贝合成、相机/Gizmo 实时预览及非视口面板操作不重置光追样本，运行 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test -p bee -- --ignored --test-threads=1` 通过且零验证错误。

## 5. 退役全部遗留代码与全仓终态验收

- [x] 5.1 从根 `Cargo.toml` 与文件树彻底删除 `crates/vulkan`、`crates/renderer`（`bee-renderer-legacy`）、`crates/scene`（`bee-scene-legacy`）及 `crates/bee/examples/workbench_probe.rs`，从 `crates/bee/Cargo.toml` 清理全部 `gpui*`、`image`、`async-channel` 与旧 Direct3D 11 依赖；全面更新根目录 `README.md` 为 Bee v2（Vulkan 1.3 + Slang + Render Graph + `egui` 零拷贝工作台）的架构、操作与验证文档。
- [x] 5.2 执行全仓终态回归与真机同步验证：运行 `cargo tree --workspace -e normal` 确认全仓无 `gpui`/`glsl` 残留且 `bee-rhi`/`bee-rg`/`bee-scene`/`bee-renderer` 零后端绑定泄漏；运行 `cargo doc --workspace --no-deps`、`cargo test --workspace`、`$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo test --workspace -- --ignored --test-threads=1` 及 `$env:VK_LAYER_VALIDATE_SYNC = '1'; cargo run -p bee -- --verify` 确认全部通过且 Vulkan 验证层全程零 Error。

## Workflow follow-up

- 完成真机工作台与全仓同步验证验收后，运行归档流程将 `egui-workbench-migration` 移入 `openspec/changes/archive/`，同步更新主规格并自动移除 `vulkan-backend`、`raster-rendering`、`path-tracing`、`render-graph` 四份已退役旧规格。
