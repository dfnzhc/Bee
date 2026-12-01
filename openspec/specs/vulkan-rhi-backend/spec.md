# vulkan-rhi-backend Specification

## Purpose

提供面向 Vulkan 1.3 最低基线的 `rhi-core` 后端实现，解决旧版原型中的每帧对象重建、无显存子分配、宿主内存瓶颈与误选核显问题，并以独立原生窗口验证零拷贝 Swapchain 呈现与同步正确性。

## Requirements

### Requirement: 以 Vulkan 1.3 为基线并按能力打分选择物理设备
后端 SHALL 要求选中的设备支持 Vulkan 1.3 核心能力（含 Dynamic Rendering、Synchronization2、Descriptor Indexing、Buffer Device Address 与 Timeline Semaphore），并在多 GPU 环境下按独立显卡优先、硬件光追支持优先的策略打分选卡；无满足 Vulkan 1.3 基线的设备时明确报错。

#### Scenario: 双显卡设备优先选择支持光追的独立显卡
- **WHEN** 系统同时枚举到核显和满足 Vulkan 1.3 且支持硬件光追的独立显卡（无论枚举顺序如何）
- **THEN** 设备选择逻辑优先选中独立显卡并完整报告设备名称、队列拓扑、Bindless 限额与光追能力

#### Scenario: 仅支持 Vulkan 1.3 图形但缺少硬件光追
- **WHEN** 物理设备满足 Vulkan 1.3 核心图形能力但缺少光线追踪扩展或特性
- **THEN** 后端成功初始化基础图形与计算能力，并在能力报告中列出缺失的光追项

#### Scenario: 没有任何设备满足 Vulkan 1.3 基线
- **WHEN** 本机所有 Vulkan 设备均低于 Vulkan 1.3 或缺少必需的 1.3 核心特性
- **THEN** 初始化返回明确错误信息并说明淘汰各设备的原因，不静默降级或假装初始化成功

### Requirement: 显存子分配与设备本地资源上传
后端 SHALL 使用显存子分配器管理常规缓冲区与纹理的显存分配，同时支持显式堆上的放置资源创建；对于声明为设备本地的静态资源，后端 SHALL 通过 Staging 路径上传到 `DEVICE_LOCAL` 显存，对高频 CPU 写入的动态缓冲区使用持久映射。

#### Scenario: 批量创建大量资源不触发逐对象显存分配上限
- **WHEN** 应用创建大量缓冲区与纹理
- **THEN** 这些资源从显存子分配器的内存块中子分配，不逐一调用独立的 `vkAllocateMemory`

#### Scenario: 通过 Staging 路径上传设备本地几何与纹理数据
- **WHEN** 调用方将顶点、索引或纹理像素数据上传到设备本地资源
- **THEN** 后端通过宿主可见的暂存缓冲区录制 GPU 复制命令并插入正确的传输到目标用途屏障，使数据驻留在设备本地显存且对后续着色器可见

### Requirement: 消除每帧重量级对象重建并保证在途资源安全回收
后端 SHALL 将 `ImageView` 与所属纹理生命周期绑定、全局缓存 `Sampler`、按帧槽复用命令池与同步对象（包括支持同一帧槽内对同一队列发起多次独立提交而不阻塞主机等待当帧前序批次完成），并按 Timeline 完成进度延迟回收已销毁的资源句柄与 Bindless 槽位。

#### Scenario: 连续多帧渲染保持稳定对象生命周期
- **WHEN** 应用以固定尺寸连续渲染多帧
- **THEN** 帧循环内不再每帧创建和销毁 `VkImageView`、`VkFramebuffer`、`VkSampler`、`VkDescriptorPool` 或 `VkFence`

#### Scenario: 渲染进行中销毁或替换资源
- **WHEN** 资源在仍有已提交 GPU 工作引用时被请求销毁
- **THEN** 后端保留底层 Vulkan 对象及 Bindless 槽位直至对应 Timeline 值完成，再自动释放并允许槽位复用于后续资源，且 Vulkan 验证层零报错

#### Scenario: 同帧槽内同一队列多批次提交不触发帧内主机等待
- **WHEN** 同一帧槽在同一物理队列族上依次录制并提交多个命令批次（如图形到异步计算再回图形，或单队列族硬件的多队列回退）
- **THEN** 后续批次获取命令编码器时无需阻塞主机等待当帧前序批次在 GPU 完成，且后续稳态帧复用已分配的子槽命令池而不持续新增底层对象

### Requirement: 提供独立的原生零拷贝 Swapchain 验证闭环
后端 SHALL 支持在独立原生窗口中通过 Vulkan Swapchain 直接零拷贝呈现画面，并通过一个最小化的 Slang + Bindless 验证示例验证端到端图形链路、窗口生命周期与同步正确性。

#### Scenario: 原生窗口使用 Slang 与 Bindless 零拷贝绘制
- **WHEN** 运行原生 Swapchain 验证示例
- **THEN** 窗口直接呈现由 Slang 着色器经 Bindless 索引读取设备本地索引网格与纹理绘制出的画面，不经过 CPU 像素读回
- **AND** 在窗口缩放、最小化恢复及正常退出期间不崩溃，退出前等待全部 GPU 工作完成

#### Scenario: 验证层与同步验证全程零错误
- **WHEN** 在开启 `VK_LAYER_KHRONOS_validation` 与 `VK_LAYER_VALIDATE_SYNC=1` 的环境下运行后端 GPU 测试与原生验证示例
- **THEN** 后端如实报告验证层启用状态，且完整生命周期内不产生任何验证错误（ERROR）

### Requirement: 深度模板纹理同时采样时的视图隔离
当包含深度与模板双方面的纹理同时声明动态渲染附件与着色器只读采样用途时，后端 SHALL 为动态渲染保留完整的深度模板附件视图，同时向全局采样纹理描述符表注册仅包含深度方面的视图。

#### Scenario: 同时作为深度模板附件与采样纹理执行验证零错误
- **WHEN** 应用创建同时具备深度模板附件和采样用途的深度模板纹理，在前序图形工作写入深度模板后于后序着色器经 Bindless 索引采样深度值
- **THEN** 绑定与采样全程正常完成，且在开启 `VK_LAYER_KHRONOS_validation` 与 `VK_LAYER_VALIDATE_SYNC=1` 时不产生任何验证错误

### Requirement: 光栅面剔除与光追实例朝向标志映射
Vulkan 后端 SHALL 将图形管线描述符中的面剔除模式与正面绕序配置映射至底层光栅化状态，并在编码顶层加速结构实例时写入对应的三角形剔除禁用与正背面绕序控制位，使同一几何体在常规变换与负行列式镜像变换下的正背面剔除及朝向判定在光栅化与硬件光线追踪间保持一致。

#### Scenario: 单双面与镜像变换实例在光栅与光追下朝向一致且验证零错误
- **WHEN** 应用在开启 `VK_LAYER_KHRONOS_validation` 与 `VK_LAYER_VALIDATE_SYNC=1` 的设备上分别通过图形管线与硬件光线追踪渲染包含背面剔除、双面不剔除及负缩放镜像变换的三角形实例
- **THEN** 两路径的正背面可见性与表面正背面判定结果完全一致，且全程不产生任何验证错误
