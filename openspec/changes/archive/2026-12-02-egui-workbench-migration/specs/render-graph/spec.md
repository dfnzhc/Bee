# Spec Delta

## REMOVED Requirements

### Requirement: 可视化编辑算法模块
**Reason**: 旧版单端口卡片式流程面板已升级为多端口贝塞尔连线节点画布并归入 `editor-workbench`。
**Migration**: 参见 `editor-workbench` 的保留视口与流程编辑功能规范。

### Requirement: 节点连接驱动实际渲染
**Reason**: 多输入多输出命名端口拓扑降级与执行已统一至 `module-graph` 与 `editor-workbench`。
**Migration**: 使用 `module-graph` 的多端口有向无环编排与 `editor-workbench` 视口联动规范。

### Requirement: 在执行前验证流程
**Reason**: 环检测、命名端口类型校验、必需输入检查与草稿保留回滚已由 `module-graph` 接管。
**Migration**: 参见 `module-graph` 的拒绝非法连接并保留生效流程规范。

### Requirement: 根据依赖执行内部渲染工作
**Reason**: 旧版耦合原生句柄的 `WorkGraph` 已被后端无关的 SSA `render-graph-core` 取代。
**Migration**: 使用 `render-graph-core` 的 SSA 依赖推导、精确同步屏障合批与并行命令录制规范。

### Requirement: 区分资源生命周期
**Reason**: 瞬态、历史与外部资源三分类及瞬态堆显存别名已由 `render-graph-core` 完整定义。
**Migration**: 参见 `render-graph-core` 的区分瞬态、跨帧历史与外部导入资源生命周期规范。

### Requirement: 算法模块可以包含多个渲染工作
**Reason**: 模块向底层渲染图展开为一个或多个内部 Pass 已纳入 `module-graph`。
**Migration**: 参见 `module-graph` 的向底层渲染图多 Pass 降级规范。

### Requirement: 复用生效的渲染执行计划
**Reason**: 结构签名编译计划缓存与稳态/缩放零重编译已由 `render-graph-core` 与 `module-graph` 共同保证。
**Migration**: 参见 `module-graph` 的编译计划复用规范。

### Requirement: 单独执行曝光调整
**Reason**: 双路径纯曝光变动零场景重绘与零新增光追样本已纳入 `modern-render-pipelines`。
**Migration**: 参见 `modern-render-pipelines` 的纯曝光零重绘色调映射规范。

### Requirement: 按场景保存和恢复渲染流程
**Reason**: 多端口生效流程、未应用草稿与节点画布坐标的场景级持久化已并入 `editor-workbench` 与 `project-scenes`。
**Migration**: 参见 `editor-workbench` 的按场景保存和恢复多端口流程规范与 `project-scenes` 的场景保存规范。
