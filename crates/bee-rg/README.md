# bee-rg

`bee-rg` 在 `bee-rhi` 之上编译和执行后端无关的渲染图。Pass 声明资源如何访问，每次写入返回新的逻辑版本。编译器从导出、呈现、历史写回和有副作用的 Pass 反向保留依赖，复用拓扑不变的执行计划。

```rust
use bee_rg::{ExecuteOptions, GraphBuilder, GraphExecutor, TextureAccess, TextureState};
use bee_rhi::*;

fn clear<D: Device>(
    executor: &mut GraphExecutor<'_, D>,
    frame_slot: u32,
    texture: TextureId,
    desc: TextureDesc,
    initial: TextureState,
) -> bee_rg::Result<()> {
    let mut graph = GraphBuilder::new();
    let image = graph.import_texture("output", desc, texture, initial)?;
    let pass = graph.add_pass("Clear output", QueueType::Graphics, false);
    let load = LoadOp::Clear([0.0, 0.0, 0.0, 1.0]);
    let image = graph.write_texture(pass, image, TextureAccess::ColorAttachment {
        load, blend: false,
    })?;
    graph.export_texture(image, TextureState {
        state: ResourceState::new(PipelineStage::FRAGMENT_SHADER, Access::SAMPLED_READ),
        layout: TextureLayout::ShaderReadOnly,
    })?;
    graph.set_recording(pass, move |encoder, resources| {
        let (texture, desc) = resources.texture(image)?;
        encoder.begin_rendering(&RenderingInfo {
            area: Rect { origin: [0; 2], extent: desc.extent },
            colors: &[ColorAttachment {
                texture, ops: AttachmentOps { load, store: StoreOp::Store },
            }],
            depth_stencil: None,
        })?;
        encoder.end_rendering()?;
        Ok(())
    })?;
    unsafe { executor.execute(&graph, ExecuteOptions { frame_slot, ..Default::default() }, None)?; }
    Ok(())
}
```

- `texture` / `buffer` 声明瞬态资源。图合并底层 Usage 并按帧槽池化分配。同一物理队列族内生命周期不重叠的兼容资源可以复用堆区间。
- `history_texture` / `history_buffer` 使用名称跨帧关联。历史描述符须声明所有预期 Usage。首次运行、重置或描述符变更后的首个访问须写入初始内容。
- `import_texture` / `import_buffer` 接收外部拥有的资源。调用方负责图外访问及初始队列所有权，并提供正确的初始状态、布局和 Usage。
- `present_target` 接收本帧的 `AcquiredFrame` 及交换链格式。向 `execute` 传入同一交换链，图将使用该图像的末尾图形批次直接交给 `Swapchain::present`。
- `ExecuteOptions::workers` 可传入 `rayon::ThreadPool`，独立 Pass 并行准备和编码，提交顺序由编译计划决定。
- `ExecuteOptions::profile_gpu` 启用时间戳。`execute` 返回上一轮同一帧槽的结果。被裁剪的 Pass 和不支持时间戳的队列返回 `None`。
- `GraphExecutor::close` 释放图拥有的池、历史资源和时间戳等对象。录制前的错误可以修正后重试，后端重放或提交失败后请重新创建执行器。
