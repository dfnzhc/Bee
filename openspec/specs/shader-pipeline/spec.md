# shader-pipeline Specification

## Purpose

提供基于 Slang 的跨图形 API 着色器编译、优化、反射与全局 Bindless ABI 约定管线，隔离编译器实现细节，为多后端渲染器与多算法 Pass 组合提供可复现、可诊断且高性能的着色器产物。

## Requirements

### Requirement: 通过隔离的编译器边界编译 Slang 着色器
系统 SHALL 提供独立的着色器编译抽象与统一产物结构（包含阶段、入口名、目标字节码与反射信息），使上层 RHI 与渲染模块不直接依赖具体编译器调用方式；首期实现 SHALL 通过 `slangc` CLI 完成编译，并支持后续在不改动上层接口和 `.slang` 源码的前提下切换至进程内 C-API。

#### Scenario: 编译有效的 Slang 着色器并产出优化的 SPIR-V
- **WHEN** 使用有效的 `.slang` 源文件、入口点和目标配置（Vulkan 1.3 / SPIR-V）调用编译器
- **THEN** 系统生成启用优化（非 `-O0`）的有效 SPIR-V 字节码与对应反射数据
- **AND** 同样应用于图形、计算与光线追踪全部着色器阶段

#### Scenario: 编译器缺失或着色器存在语法与类型错误
- **WHEN** 运行环境缺少 `slangc` 可执行文件，或 `.slang` 源码存在语法/类型错误
- **THEN** 系统返回可辨识的错误信息，包含缺失工具的定位说明或着色器源文件路径、行号与错误详情

### Requirement: 统一的跨 API Bindless 着色器约定
系统 SHALL 提供公共的 Slang Bindless 头文件与资源访问约定，要求业务着色器统一使用 `u32` Bindless 句柄索引访问缓冲区与纹理，并通过不超过 128 字节的 Push Constants 传递句柄与帧参数。

#### Scenario: 使用公共 Bindless 约定编写图形着色器
- **WHEN** 顶点和片元着色器引入公共 Bindless 头文件，通过 Push Constants 中的 `u32` 索引读取顶点/索引缓冲、采样纹理和采样器
- **THEN** 着色器能够无告警编译并通过 SPIR-V 合法性校验
- **AND** 着色器源码不依赖 Vulkan 专属的原始 64 位设备指针语法访问常规业务缓冲区

### Requirement: 导出着色器反射信息并校验 ABI 契约
着色器管线 SHALL 在编译时导出反射元数据（包括入口点、着色器阶段、Push Constants 字节大小与全局 Bindless 绑定槽位），并在加载阶段校验其是否满足 RHI 的全局布局约束。

#### Scenario: 拒绝超出约束的 Push Constants 或不兼容绑定
- **WHEN** 某个着色器声明的 Push Constants 大小超过 128 字节或声明了与全局 Bindless 约定冲突的描述符绑定
- **THEN** 反射校验明确拒绝该着色器并指出冲突项，而不是在 GPU 执行期触发未定义行为或验证错误

### Requirement: 支持可复现构建与开发期重新编译
着色器管线 SHALL 支持在构建期编译内置着色器并跟踪头文件依赖，同时允许在开发期以独立接口重新编译指定着色器源文件以便快速迭代验证。

#### Scenario: 修改公共头文件触发关联着色器重编
- **WHEN** 公共 Bindless 头文件或被包含的 `.slang` 模块内容发生变化
- **THEN** 构建系统或重编流程能够检测到依赖变更并重新产出更新后的字节码与反射信息
