use crate::{
    DisplayTarget, Edge, Error, Fallback, FlowState, GpuScene, ModuleFrame, ModuleGraph,
    ModuleKind, ModuleRegistry, PathTraceModule, RasterModule, Result, SceneWork, ToneMapModule,
};
use bee_rg::{ExecuteOptions, GraphBuilder, GraphExecutor, TextureState};
use bee_rhi::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderWork {
    pub scene: SceneWork,
    pub raster_draws: u32,
    pub raster_hdr_slot: Option<u32>,
    pub trace_dispatches: u32,
    pub sample_count: u32,
}

#[derive(Debug, Default)]
pub struct FrameReport {
    pub work: RenderWork,
    pub fallbacks: Vec<Fallback>,
}

#[derive(Clone, Copy, Debug)]
pub enum FrameTarget {
    Present {
        frame: AcquiredFrame,
        format: Format,
    },
    Texture {
        id: TextureId,
        desc: TextureDesc,
        initial: TextureState,
        after: TextureState,
    },
}

impl FrameTarget {
    fn extent(self) -> [u32; 2] {
        match self {
            Self::Present { frame, .. } => frame.extent,
            Self::Texture { desc, .. } => desc.extent,
        }
    }
}

pub struct Renderer<D: Device> {
    scene: GpuScene,
    registry: ModuleRegistry<D>,
    flow: FlowState,
}

impl<D: Device + 'static> Renderer<D> {
    pub fn new(device: &mut D, cache: Option<&PipelineCache>) -> Result<Self> {
        if let Some(cache) = cache {
            device.load_pipeline_cache(cache)?;
        }
        let mut registry = ModuleRegistry::default();
        registry.register(ModuleKind::Rasterization, RasterModule::default())?;
        registry.register(ModuleKind::PathTracing, PathTraceModule::default())?;
        registry.register(ModuleKind::ToneMapping, ToneMapModule::default())?;
        let mut graph = ModuleGraph::default();
        let scene = graph.add_node(ModuleKind::Rasterization);
        let tone = graph.add_node(ModuleKind::ToneMapping);
        let output = graph.add_node(ModuleKind::Output);
        graph.connect(Edge::new(scene, "color", tone, "color"));
        graph.connect(Edge::new(tone, "display", output, "display"));
        let flow = FlowState::new(graph, &registry)?;
        Ok(Self {
            scene: GpuScene::default(),
            registry,
            flow,
        })
    }

    pub fn export_pipeline_cache(&self, device: &D) -> Result<PipelineCache> {
        Ok(device.export_pipeline_cache()?)
    }

    pub fn flow(&self) -> &FlowState {
        &self.flow
    }

    pub fn flow_mut(&mut self) -> &mut FlowState {
        &mut self.flow
    }

    pub fn apply_flow(&mut self) -> Result<()> {
        self.flow.apply(&self.registry)
    }

    /// 外部纹理只能在图声明的状态及队列所有权与当前状态一致时交给渲染器。
    ///
    /// # Safety
    /// 由调用方同步图外的目标纹理访问，并保证呈现目标来自对应的 `swapchain`。
    pub unsafe fn render(
        &mut self,
        executor: &mut GraphExecutor<'_, D>,
        world: &bee_scene::WorldState,
        target: FrameTarget,
        frame_slot: u32,
        swapchain: Option<&mut D::Swapchain>,
    ) -> Result<FrameReport> {
        let extent = target.extent();
        if extent.contains(&0) {
            return Err(Error::Invalid("render target is empty".into()));
        }
        let result = (|| {
            let (flow, fallbacks) = self
                .flow
                .execution_graph(&executor.device().capabilities().ray_tracing);
            let active = flow.active_nodes();
            let trace = flow
                .nodes()
                .any(|(id, kind)| active.contains(&id) && *kind == ModuleKind::PathTracing);
            let mut graph = GraphBuilder::new();
            let scene = self.scene.record(
                executor.device_mut(),
                &mut graph,
                world.scene(),
                frame_slot,
                trace,
            )?;
            let mut work = RenderWork {
                scene: scene.work,
                ..Default::default()
            };
            let display = match target {
                FrameTarget::Present { frame, format } => DisplayTarget {
                    texture: graph.present_target("display target", frame, format)?,
                    format,
                },
                FrameTarget::Texture {
                    id, desc, initial, ..
                } => DisplayTarget {
                    texture: graph.import_texture("display target", desc, id, initial)?,
                    format: desc.format,
                },
            };
            let output = flow.lower_frame(
                &mut self.registry,
                executor.device_mut(),
                &mut graph,
                ModuleFrame {
                    world: world.snapshot(),
                    extent,
                    frame_slot,
                    gpu_scene: Some(&scene),
                },
                Some(display),
                &mut work,
            )?;
            if let FrameTarget::Texture { after, .. } = target {
                graph.export_texture(output, after)?;
            }
            unsafe {
                executor.execute(
                    &graph,
                    ExecuteOptions {
                        frame_slot,
                        ..Default::default()
                    },
                    swapchain,
                )?;
            }
            Ok(FrameReport { work, fallbacks })
        })();
        self.registry.finish_frame(result.is_ok());
        if result.is_ok() {
            self.scene.commit();
        }
        result
    }

    pub fn close(mut self, device: &mut D) -> Result<()> {
        self.registry.close(device)?;
        self.scene.close(device)?;
        Ok(())
    }
}
