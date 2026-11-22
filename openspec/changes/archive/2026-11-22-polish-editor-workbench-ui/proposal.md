# Proposal

## Why

Bee 的工作台仍以深绿色为主，视口按钮、流程编辑器和面板各自设置颜色。已认可的 Figma 设计采用中性炭灰和交互蓝，此变更将这套视觉层级和状态样式落实到实际编辑流程。

## What Changes

- 统一项目选择页、应用内项目和场景对话框、顶栏及六个工作台面板的底色、分隔、文字和控件间距。以三维视口为主要区域，保留默认停靠位置和收起的底部抽屉。
- 区分悬停、选中、键盘焦点和不可用状态。为渲染模式、草稿状态、警告和错误提供可辨识的文字或图标，并让用户能查看实际原因。
- 将现有 Render Flow 卡片、端口、参数和应用控件纳入共用样式。清楚呈现草稿未应用、校验失败及应用成功后的状态，沿用最后一次有效流程继续显示视口。
- 将 Figma 中的节点画布及拖动节点、拖线、缩放等画布操作留给独立变更。

## Capabilities

### New Capabilities

### Modified Capabilities

- `editor-workbench` 定义 Bee 编辑器各页面的共用视觉层级，以及选中、焦点、不可用和异常状态的呈现。

## Impact

- 涉及 `crates/bee/src/workbench.rs`、`crates/bee/src/workbench/`、`crates/bee/src/viewport.rs`、`crates/bee/src/flow_editor.rs` 及相关 GPUI 回归用例。
- 复用现有 GPUI 停靠组件、项目与场景命令、流程校验和视口交帧路径。已有项目继续使用当前文件格式。
