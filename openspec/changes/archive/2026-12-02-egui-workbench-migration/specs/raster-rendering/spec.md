# Spec Delta

## REMOVED Requirements

### Requirement: 光栅化渲染共享场景
**Reason**: 旧版单端口漫反射光栅化模块已被基于 Slang 与无绑定缓冲索引的 `modern-render-pipelines` 取代。
**Migration**: 使用 `modern-render-pipelines` 的现代索引排序合批光栅化模块与 `scene-foundation` 场景契约。

### Requirement: 正确处理深度遮挡
**Reason**: 旧版正向深度缓冲已被 `scene-foundation` 与 `modern-render-pipelines` 的默认 Reverse-Z 深度遮挡契约取代。
**Migration**: 使用 `modern-render-pipelines` 的 Reverse-Z 瞬态深度附件遮挡。

### Requirement: 计算基础材质与直接光照
**Reason**: 旧版纯漫反射点光源着色已升级为金属度-粗糙度 PBR、贴图、多类型光源及单双面/镜像法线一致契约。
**Migration**: 使用 `modern-render-pipelines` 的 PBR 光栅着色与法线一致性要求。

### Requirement: 输出可供后续模块处理的颜色
**Reason**: 线性场景颜色输出与双帧槽 `Rgba16Float` 隔离已由 `module-graph` 与 `modern-render-pipelines` 完整定义。
**Migration**: 使用 `module-graph` 的 `LinearSceneColor` 命名端口与 `modern-render-pipelines` 的色调映射衔接。
