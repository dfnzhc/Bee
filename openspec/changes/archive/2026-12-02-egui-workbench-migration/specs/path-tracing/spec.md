# Spec Delta

## REMOVED Requirements

### Requirement: 使用光追流水线执行路径追踪
**Reason**: 旧版基于未优化 GLSL 与阻塞式构建的光追路径已被开启优化的 Slang `modern-render-pipelines` 取代。
**Migration**: 使用 `modern-render-pipelines` 的现代硬件路径追踪模块。

### Requirement: 计算可见的直接和间接光照
**Reason**: 直接阴影、随机光源采样与多次弹射间接积分已纳入 `modern-render-pipelines`。
**Migration**: 使用 `modern-render-pipelines` 的轻量阴影射线与蒙特卡洛路径积分规范。

### Requirement: 渐进累积静止画面
**Reason**: 无休眠限速的 `Rgba32Float` 跨帧历史渐进累积已纳入 `modern-render-pipelines` 与 `render-graph-core`。
**Migration**: 使用 `modern-render-pipelines` 的静止画面渐进累积规范。

### Requirement: 状态变化后重置累积
**Reason**: 分域累积键失效重置与纯曝光零新增样本重映射已由 `scene-foundation` 与 `modern-render-pipelines` 统一定义。
**Migration**: 使用 `scene-foundation` 的修订键分离与 `modern-render-pipelines` 的曝光零重绘规范。

### Requirement: 允许交互过程中的采样噪点
**Reason**: 无帧间休眠限速的实时渐进追踪与运动首样本即时呈现已纳入 `modern-render-pipelines` 与 `interactive-viewport`。
**Migration**: 参见 `modern-render-pipelines` 与 `interactive-viewport` 的连续预览规范。

### Requirement: 缺少光追能力时安全退出该路径
**Reason**: 无光追设备上的非破坏性光栅化预览回退已纳入 `module-graph` 与 `editor-workbench`。
**Migration**: 使用 `module-graph` 的硬件不支持光追模块预览回退规范。

### Requirement: 按场景变更范围更新加速结构
**Reason**: 渲染图内异步 BLAS/TLAS 维护、单实例局部更新与周期完整重建已由 `module-graph` 与 `modern-render-pipelines` 定义。
**Migration**: 使用 `module-graph` 的增量场景同步与 `modern-render-pipelines` 的异步加速结构维护规范。
