# Spec Delta

## REMOVED Requirements

### Requirement: 使用自研 Vulkan 后端渲染三维场景
**Reason**: 旧版 `crates/vulkan` 单体原型已被后端无关的 `rhi-core` 与现代 `vulkan-rhi-backend` 取代。
**Migration**: 通过 `rhi-core` 契约与 `vulkan-rhi-backend` 驱动三维场景与界面统一渲染。

### Requirement: 报告设备及渲染能力
**Reason**: 设备能力打分、队列拓扑、Bindless 限额与硬件光追能力报告已统一至 `rhi-core` 与 `vulkan-rhi-backend`。
**Migration**: 使用 `rhi-core` 设备能力报告与 `vulkan-rhi-backend` 选卡诊断。

### Requirement: 报告 Vulkan 初始化失败
**Reason**: Vulkan 1.3 基线检查与设备淘汰原因报告已纳入 `vulkan-rhi-backend`。
**Migration**: 参见 `vulkan-rhi-backend` 的 Vulkan 1.3 基线初始化错误规范。

### Requirement: 保护在途图形资源的生命周期
**Reason**: 基于 Timeline 信号量与按帧槽命令子槽的延迟回收已由 `rhi-core` 与 `vulkan-rhi-backend` 统一提供。
**Migration**: 使用 `vulkan-rhi-backend` 的在途资源与 Bindless 槽位延迟回收机制。

### Requirement: 提供开发期验证信息
**Reason**: 验证层状态报告与分级增量诊断回调已并入 `vulkan-rhi-backend`。
**Migration**: 使用 `vulkan-rhi-backend` 的验证状态与分级诊断日志接口。
