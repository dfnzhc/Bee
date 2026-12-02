# Bee v2

Bee 是三维场景编辑器和渲染工作台。桌面窗口使用 `winit` 和 `egui`，渲染使用 Vulkan 1.3、Slang 和渲染图。视口支持光栅化和渐进路径追踪。

## 构建与启动

在 Windows 上使用 Rust/MSVC 工具链和支持 Vulkan 1.3 的显卡驱动。将 Slang 的 `slangc` 加入 `PATH`，或用 `BEE_SLANGC` 指定其路径。着色器在首次创建管线时以 `-O2` 编译。

```powershell
$env:BEE_SLANGC = "$env:VULKAN_SDK\Bin\slangc.exe"
cargo run -p bee
```

硬件光追需要加速结构和光追流水线支持。设备能力不足时，工作台以光栅化呈现，保留已保存的光追流程和草稿。视口工具栏和 `Console` 显示原因。Debug 构建会尝试启用 Vulkan 验证层。

## 项目与场景

1. 在 `Projects` 中选择 `New Project...`，指定位置和 `Blank` 或 `Example` 模板。默认创建同名子目录，也可明确选择使用已有的空目录。`Open Project...` 打开含 `project.beeproj` 的目录。最近项目可重新定位或移除。
2. 顶栏的场景选择器提供切换、新建、复制已保存内容、重命名、删除、设置启动场景和 `Set Start View`。用 `File > Save Scene` 或 `Ctrl+S` 保存。退出、关闭项目和切换场景前会询问如何处理未保存的变换和流程草稿。
3. 整体移动项目目录即可迁移项目。`project.beeproj` 记录名称、清单和启动场景，`Scenes/` 存放 `.beescene`，`Assets/` 存放共享资源。删除的场景移至 `Trash/`。

显式保存写出 v2 `.beescene`，包含 PBR 材质、光源、Reverse-Z 起始相机、生效流程和草稿。v1 文件可直接打开，并在首次显式保存时升级。每次替换场景文件保留上一份 `.beescene.bak`。正式文件丢失或损坏时，打开对话框可选择其他场景或恢复有效备份。

## 工作台操作

- 默认从左至右显示 `Scene`、`Viewport` 和 `Properties`。底栏展开 `Files`、`Console` 或 `Render Flow`。可拖动标签重新停靠，在 `View` 中恢复面板，或用 `Reset Layout` 恢复默认位置。
- 在视口单击可选中实例，左键拖动环绕相机，滚轮缩放。聚焦视口后用 `W`、`E`、`R` 切换移动、旋转和缩放。手柄拖动实时预览，松开提交，按 `Esc` 或失焦恢复原值。
- `Properties` 显示选中对象的参数。实例的数值字段用 `Enter` 提交，用 `Esc` 或离开字段取消输入。带剪切的矩阵支持沿世界轴移动。
- 在视口工具栏切换 `Raster` 和 `Path tracing`。`Render Flow` 支持平移缩放、节点添加和移除、拖动命名端口连线及编辑曝光。`Apply Flow` 校验草稿。应用失败时，画布保留草稿和原因，视口继续使用上一份有效流程。
- `Files` 浏览当前 `Assets/`，`Browse Folder...` 显式选择外部目录。`Console` 保留最近 1000 条分级消息，并统计溢出条数。

## 架构

| Crate | 职责 |
| --- | --- |
| `bee` | 项目存储、停靠工作台、输入与原生窗口循环 |
| `bee-scene` | 代际句柄、共享网格、材质、光源和场景修订 |
| `bee-renderer` | 模块流程、场景 GPU 同步、光栅化、光追、色调映射和 `UiPass` |
| `bee-rg` | 渲染图编译、资源生命周期、同步、历史纹理和 Pass 时间戳 |
| `bee-rhi` / `bee-rhi-vulkan` | 通用设备接口及 Vulkan 1.3 实现 |
| `bee-shader` | Slang 编译、反射与 Bindless ABI 校验 |

每帧使用两个帧槽之一。3D 画面按视口物理尺寸写入 `Rgba8Srgb` 历史纹理，`UiPass` 在同一张渲染图直接采样并合成到交换链。仅改变其他面板时，视口可复用历史纹理，光追累积继续有效。sRGB 交换链单 Pass 线性混合，UNORM 回退在 `Rgba16Float` 中混合后全屏编码。

## 验证

真机测试需要 Vulkan 验证层和 Slang。下列命令在仓库根目录运行。

```powershell
cargo tree --workspace -e normal
cargo doc --workspace --no-deps
cargo test --workspace
$env:VK_LAYER_VALIDATE_SYNC = '1'
cargo test --workspace -- --ignored --test-threads=1
cargo run -p bee -- --verify
```

`--verify` 使用临时项目和真实窗口，检查相机和 Gizmo 预览、历史纹理复用、窗口调整和最小化恢复，以及关闭时的资源清理。`--profile` 输出视口分辨率、CPU 准备和提交耗时、GPU Pass 时间戳以及上传、绘制和采样计数。
