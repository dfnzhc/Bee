# bee-scene

与渲染后端无关的三维场景数据。`Scene::builtin()` 提供可直接渲染的示例场景。

- `Scene` 用强类型代际句柄引用网格、材质、纹理、光源和实例。句柄属于创建它的场景。仍被引用的资产必须先解除引用才能删除。
- 网格保留 `u16` 或 `u32` 索引。网格顶点、索引及纹素使用不可变的 `Arc` 切片。更新实例矩阵只修改实例。
- 网格使用右手系和局部逆时针外法线。`Camera::matrices` 生成 Reverse-Z 观察投影及逆矩阵，标准设备坐标的 Y 轴向上。
- `WorldState::snapshot()` 借用场景并复制少量帧参数。`accumulation_key()` 跟踪场景、相机及渲染设置，曝光由 `display_revision()` 单独跟踪。
- 同步方保存成功提交时的 `Scene::revisions()`。`Scene::dirty_since()` 返回此水线之后的脏句柄，已删除的句柄查找时返回 `None`。已消费的记录可用 `discard_changes_through()` 释放。水线落后或场景替换后需要全量同步。
