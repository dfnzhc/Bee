# Spec Delta

## ADDED Requirements

### Requirement: 深度模板纹理同时采样时的视图隔离
当包含深度与模板双方面的纹理同时声明动态渲染附件与着色器只读采样用途时，后端 SHALL 为动态渲染保留完整的深度模板附件视图，同时向全局采样纹理描述符表注册仅包含深度方面的视图。

#### Scenario: 同时作为深度模板附件与采样纹理执行验证零错误
- **WHEN** 应用创建同时具备深度模板附件和采样用途的深度模板纹理，在前序图形工作写入深度模板后于后序着色器经 Bindless 索引采样深度值
- **THEN** 绑定与采样全程正常完成，且在开启 `VK_LAYER_KHRONOS_validation` 与 `VK_LAYER_VALIDATE_SYNC=1` 时不产生任何验证错误

## MODIFIED Requirements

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
