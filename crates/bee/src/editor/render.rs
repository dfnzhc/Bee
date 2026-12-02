use super::{flow, viewport::VIEWPORT_TEXTURE, Editor, Level};
use bee_renderer::{DisplayTarget, FrameTarget, ModuleKind, RenderWork, Renderer, UiFrame, UiPass};
use bee_rg::{ExecuteOptions, GraphBuilder, GraphExecutor, PassTiming, RgTexture};
use bee_rhi::*;
use bee_scene::AccumulationKey;
use std::{
    error::Error,
    time::{Duration, Instant},
};

pub(super) type Result<T> = std::result::Result<T, Box<dyn Error>>;

const VIEWPORT_FORMAT: Format = Format::Rgba8Srgb;
const SAMPLER: SamplerDesc = SamplerDesc {
    min: Filter::Linear,
    mag: Filter::Linear,
    mip: Filter::Nearest,
    address: [AddressMode::ClampToEdge; 3],
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct ViewportKey {
    extent: [u32; 2],
    accumulation: AccumulationKey,
    display: u64,
}

pub(super) struct WorkbenchRenderer<D: Device> {
    renderer: Renderer<D>,
    ui: UiPass,
    previous: Option<ViewportKey>,
}

pub(super) struct FrameStats {
    pub extent: [u32; 2],
    pub viewport: Option<[u32; 2]>,
    pub scene: Option<RenderWork>,
    pub prepare: Duration,
    pub execute: Duration,
    pub timings: Vec<PassTiming>,
    pub view_error: bool,
}

pub(super) struct Paint<'a> {
    pub pixels_per_point: f32,
    pub primitives: &'a [egui::ClippedPrimitive],
    pub textures: &'a egui::TexturesDelta,
}

impl<D: Device + 'static> WorkbenchRenderer<D> {
    pub fn new(device: &mut D) -> Result<Self> {
        Ok(Self {
            renderer: Renderer::new(device, None)?,
            ui: UiPass::default(),
            previous: None,
        })
    }

    pub fn close(self, device: &mut D) -> Result<()> {
        self.ui.close(device).and(self.renderer.close(device))?;
        Ok(())
    }

    pub fn invalidate_viewport(&mut self) {
        self.previous = None;
    }

    fn viewport(
        &mut self,
        device: &mut D,
        graph: &mut GraphBuilder<'_>,
        editor: &Editor,
        slot: u32,
        advance_samples: bool,
    ) -> Result<Option<(RgTexture, ViewportKey, Option<RenderWork>)>> {
        let Some((region, session)) = editor.viewport.region.zip(editor.session.as_ref()) else {
            return Ok(None);
        };
        if editor.viewport.error.is_some() {
            return Ok(None);
        }
        let content = &session.content;
        let applied = content.flow.applied();
        let flow_changed = !self.renderer.flow().applied().same_execution(applied);
        if flow_changed {
            *self.renderer.flow_mut() = content.flow.clone();
        }
        let extent = region.extent();
        let key = ViewportKey {
            extent,
            accumulation: content.world.accumulation_key(),
            display: content.world.display_revision(),
        };
        let history = graph.history_texture(
            "workbench viewport",
            TextureDesc {
                extent,
                mips: 1,
                layers: 1,
                format: VIEWPORT_FORMAT,
                usage: TextureUsage::SAMPLED | TextureUsage::COLOR_ATTACHMENT,
                location: MemoryLocation::GpuOnly,
            },
            false,
        )?;
        if flow_changed || self.previous != Some(key) || advance_samples && editor.tracing() {
            let (display, report) = self.renderer.record(
                device,
                graph,
                &content.world,
                extent,
                slot,
                Some(DisplayTarget {
                    texture: history,
                    format: VIEWPORT_FORMAT,
                }),
            )?;
            return Ok(Some((display, key, Some(report.work))));
        }
        Ok(Some((history, key, None)))
    }

    /// 调用方保证外部目标处于声明的初始状态，并已等待当前帧槽可用。
    pub unsafe fn draw(
        &mut self,
        executor: &mut GraphExecutor<'_, D>,
        editor: &mut Editor,
        target: FrameTarget,
        paint: Paint<'_>,
        options: ExecuteOptions<'_>,
        advance_samples: bool,
        swapchain: Option<&mut D::Swapchain>,
    ) -> Result<FrameStats> {
        let start = Instant::now();
        let mut graph = GraphBuilder::new();
        let view = self.viewport(
            executor.device_mut(),
            &mut graph,
            editor,
            options.frame_slot,
            advance_samples,
        );
        let view_error = view.is_err();
        let image = match view {
            Ok(image) => image,
            Err(error) => {
                self.renderer.finish_frame(false);
                let error = format!("Viewport render failed: {error}");
                editor.log(Level::Error, &error);
                editor.viewport.error = Some(error);
                graph = GraphBuilder::new();
                None
            }
        };
        let without_viewport = |primitive: &&egui::ClippedPrimitive| !matches!(&primitive.primitive, egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == egui::TextureId::User(VIEWPORT_TEXTURE));
        // 对话框可能在绘制停靠区之后切换场景，此时旧画面不能进入新会话。
        let filtered;
        let primitives = if image.is_none()
            && paint
                .primitives
                .iter()
                .any(|primitive| !without_viewport(&primitive))
        {
            filtered = paint
                .primitives
                .iter()
                .filter(without_viewport)
                .cloned()
                .collect::<Vec<_>>();
            filtered.as_slice()
        } else {
            paint.primitives
        };
        let binding = image.map(|(texture, _, _)| (VIEWPORT_TEXTURE, texture, SAMPLER));
        let (extent, prepare, execute, timings) = (|| -> Result<_> {
            let (display, extent) = match target {
                FrameTarget::Present { frame, format } => (
                    DisplayTarget {
                        texture: graph.present_target("workbench window", frame, format)?,
                        format,
                    },
                    frame.extent,
                ),
                FrameTarget::Texture {
                    id, desc, initial, ..
                } => (
                    DisplayTarget {
                        texture: graph.import_texture("workbench offscreen", desc, id, initial)?,
                        format: desc.format,
                    },
                    desc.extent,
                ),
            };
            let output = self.ui.record(
                executor.device_mut(),
                &mut graph,
                display,
                LoadOp::Clear([0.006, 0.006, 0.006, 1.0]),
                options.frame_slot,
                UiFrame {
                    extent,
                    pixels_per_point: paint.pixels_per_point,
                    primitives,
                    textures: paint.textures,
                    user_textures: binding.as_slice(),
                },
            )?;
            if let FrameTarget::Texture { after, .. } = target {
                graph.export_texture(output, after)?;
            }
            let prepare = start.elapsed();
            let submit = Instant::now();
            let timings = unsafe { executor.execute(&graph, options, swapchain) }?;
            Ok((extent, prepare, submit.elapsed(), timings))
        })()
        .map_or_else(
            |error| {
                self.renderer.finish_frame(false);
                let _ = self.ui.finish_frame(executor.device_mut(), false);
                Err(error)
            },
            Ok,
        )?;
        self.renderer.finish_frame(true);
        self.ui.finish_frame(executor.device_mut(), true)?;
        self.previous = image.map(|(_, key, _)| key);
        let scene = image.and_then(|(_, _, work)| work);
        if let Some(work) = scene {
            editor.viewport.samples = work.sample_count;
        }
        if let Some((region, session)) = editor
            .viewport
            .region
            .zip(editor.session.as_ref())
            .filter(|_| image.is_some())
        {
            let world = &session.content.world;
            editor.viewport.mark_presented(region, world);
        } else {
            editor.viewport.presented = None;
            editor.viewport.samples = 0;
        }
        Ok(FrameStats {
            extent,
            viewport: self.previous.map(|key| key.extent),
            scene,
            prepare,
            execute,
            timings,
            view_error,
        })
    }
}

impl Editor {
    pub(super) fn tracing(&self) -> bool {
        self.viewport.unavailable.is_none()
            && self.session.as_ref().is_some_and(|session| {
                let applied = session.content.flow.applied();
                flow::source(applied)
                    .is_some_and(|id| applied.node(id).unwrap().kind == ModuleKind::PathTracing)
            })
    }

    pub(super) fn log_device(&mut self, capabilities: &DeviceCapabilities) {
        self.log(
            Level::Info,
            format!(
                "Vulkan {}.{}.{} on {}",
                capabilities.api_version[0],
                capabilities.api_version[1],
                capabilities.api_version[2],
                capabilities.adapter_name
            ),
        );
        self.viewport.unavailable = match &capabilities.ray_tracing {
            RayTracingSupport::Available => {
                self.log(Level::Info, "Hardware path tracing available");
                None
            }
            RayTracingSupport::Unavailable(reasons) => {
                let reason = reasons.join(", ");
                self.log(
                    Level::Warning,
                    format!("Path tracing unavailable. Raster preview: {reason}"),
                );
                Some(reason)
            }
        };
    }
}
