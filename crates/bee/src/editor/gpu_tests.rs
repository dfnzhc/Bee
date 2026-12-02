use super::{escape, example_instance, handle, instance_transform, pointer};
use crate::editor::{
    render::{FrameStats, Paint, WorkbenchRenderer},
    Editor, Level, Selection, Template,
};
use bee_renderer::{FrameTarget, ModuleKind};
use bee_rg::{ExecuteOptions, GraphExecutor, TextureState};
use bee_rhi::*;
use bee_rhi_vulkan::{DeviceOptions, ValidationStatus, VulkanDevice};
use egui::{pos2, vec2, Context, Event, Pos2, RawInput};

const EXTENT: [u32; 2] = [960, 640];
const COPY: ResourceState = ResourceState::new(PipelineStage::COPY, Access::COPY_READ);
const READBACK: TextureState = TextureState {
    layout: TextureLayout::CopySource,
    state: COPY,
};

struct Capture {
    renderer: WorkbenchRenderer<VulkanDevice>,
    ctx: Context,
    id: TextureId,
    desc: TextureDesc,
    slot: u32,
    initial: TextureState,
}

impl Capture {
    fn new(device: &mut VulkanDevice, format: Format) -> Self {
        let desc = TextureDesc {
            extent: EXTENT,
            format,
            mips: 1,
            layers: 1,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
            location: MemoryLocation::GpuOnly,
        };
        let ctx = Context::default();
        Editor::theme(&ctx);
        Self {
            id: device.create_texture(&desc).unwrap(),
            desc,
            slot: 0,
            initial: TextureState {
                layout: TextureLayout::Undefined,
                state: ResourceState::default(),
            },
            ctx,
            renderer: WorkbenchRenderer::new(device).unwrap(),
        }
    }

    fn frame(
        &mut self,
        executor: &mut GraphExecutor<'_, VulkanDevice>,
        editor: &mut Editor,
        events: Vec<Event>,
        sample: bool,
    ) -> FrameStats {
        let input = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                vec2(EXTENT[0] as f32, EXTENT[1] as f32),
            )),
            events,
            ..Default::default()
        };
        let mut output = self.ctx.run_ui(input, |ui| {
            editor.update(ui);
        });
        let scale = output.pixels_per_point;
        let primitives = self
            .ctx
            .tessellate(std::mem::take(&mut output.shapes), scale);
        let result = unsafe {
            self.renderer.draw(
                executor,
                editor,
                FrameTarget::Texture {
                    id: self.id,
                    desc: self.desc,
                    initial: self.initial,
                    after: READBACK,
                },
                Paint {
                    pixels_per_point: scale,
                    primitives: &primitives,
                    textures: &output.textures_delta,
                },
                ExecuteOptions {
                    frame_slot: self.slot,
                    profile_gpu: true,
                    ..Default::default()
                },
                sample,
                None,
            )
        };
        output.textures_delta.clear();
        self.initial = READBACK;
        self.slot ^= 1;
        let stats = result.unwrap();
        assert!(!stats.view_error, "{:?}", editor.viewport.error);
        stats
    }

    fn read(&self, executor: &mut GraphExecutor<'_, VulkanDevice>) -> Vec<u8> {
        let device = executor.device_mut();
        let size = u64::from(EXTENT[0]) * u64::from(EXTENT[1]) * 4;
        let buffer = device
            .create_buffer(&BufferDesc {
                size,
                usage: BufferUsage::COPY_DST,
                location: MemoryLocation::GpuToCpu,
            })
            .unwrap();
        let slice = BufferSlice {
            buffer,
            offset: 0,
            size,
        };
        device.wait_frame_slot(self.slot).unwrap();
        // 复制命令排在最后一帧之后，且只在验收测试中读回。
        let mut commands =
            unsafe { device.begin_commands(QueueType::Graphics, self.slot) }.unwrap();
        commands
            .copy_texture_to_buffer(
                self.id,
                buffer,
                BufferTextureCopy {
                    buffer_offset: 0,
                    aspect: TextureAspect::COLOR,
                    mip: 0,
                    layer: 0,
                    area: Rect {
                        origin: [0, 0],
                        extent: EXTENT,
                    },
                },
            )
            .unwrap();
        commands
            .barriers(&BarrierBatch {
                buffers: &[BufferBarrier {
                    buffer: slice,
                    before: ResourceState::new(PipelineStage::COPY, Access::COPY_WRITE),
                    after: ResourceState::new(PipelineStage::HOST, Access::HOST_READ),
                    queue_transfer: None,
                }],
                ..Default::default()
            })
            .unwrap();
        commands.submit(&SubmitInfo::default()).unwrap();
        device.wait_frame_slot(self.slot).unwrap();
        let mut bytes = vec![0u8; size as usize];
        unsafe { device.read_buffer(slice, &mut bytes) }.unwrap();
        device.destroy_buffer(buffer).unwrap();
        bytes
    }
}

fn viewport_pixels(bytes: &[u8], editor: &Editor) -> Vec<u8> {
    let rect = editor.viewport.region.unwrap().visible().shrink(2.0);
    (rect.top() as usize..rect.bottom() as usize)
        .flat_map(|y| {
            let row = y * EXTENT[0] as usize;
            &bytes[(row + rect.left() as usize) * 4..(row + rect.right() as usize) * 4]
        })
        .copied()
        .collect()
}

#[test]
#[ignore = "requires Vulkan 1.3, validation and Slang"]
fn docked_workbench_composites_and_updates_camera_and_gizmo_pixels() {
    exercise(Format::Rgba8Srgb, false);
}

#[test]
#[ignore = "requires Vulkan 1.3, validation and Slang"]
fn panel_only_updates_preserve_path_samples_and_unorm_composites() {
    exercise(Format::Rgba8Unorm, true);
}

fn exercise(format: Format, trace: bool) {
    let mut device = VulkanDevice::new(DeviceOptions {
        validation: true,
        ray_tracing: trace,
        frame_slots: 2,
    })
    .unwrap();
    assert_eq!(device.validation_status(), ValidationStatus::Enabled);
    let diagnostics = device.diagnostics();
    let project = tempfile::tempdir().unwrap();
    let mut editor = Editor::new(None, |_| None);
    editor.log_device(device.capabilities());
    editor
        .create_project(
            "GPU".into(),
            project.path().to_owned(),
            true,
            Template::Example,
        )
        .unwrap();
    let mut capture = Capture::new(&mut device, format);
    let mut executor = GraphExecutor::from_device(device);
    if trace {
        editor.select_source(ModuleKind::PathTracing);
    }
    let first = capture.frame(&mut executor, &mut editor, Vec::new(), true);
    assert!(first
        .scene
        .is_some_and(|work| work.raster_draws > 0 || work.trace_dispatches == 1));
    let second = capture.frame(&mut executor, &mut editor, Vec::new(), true);
    let third = capture.frame(&mut executor, &mut editor, Vec::new(), true);
    let samples = editor.viewport.samples;
    if editor.tracing() {
        assert_eq!(second.viewport, third.viewport);
        assert_eq!(
            samples,
            second.scene.unwrap().sample_count + 1,
            "viewport extents: {:?}, {:?}, {:?}",
            first.viewport,
            second.viewport,
            third.viewport
        );
    }
    let pixels = capture.read(&mut executor);
    let scene = viewport_pixels(&pixels, &editor);
    assert!(scene.chunks_exact(4).all(|pixel| pixel[3] == 255));
    let bright = scene.chunks_exact(4).map(|p| p[0]).max().unwrap();
    let dark = scene.chunks_exact(4).map(|p| p[0]).min().unwrap();
    assert!(
        bright > dark + 30,
        "viewport did not show the rendered scene"
    );
    assert!(
        pixels[0..4] != scene[0..4],
        "UI chrome and viewport were not both composited"
    );

    editor.console.filter = Some(Level::Warning);
    editor.select(Some(Selection::Camera));
    let panel = capture.frame(&mut executor, &mut editor, Vec::new(), false);
    assert!(panel.scene.is_none());
    assert_eq!(editor.viewport.samples, samples);
    assert_eq!(
        viewport_pixels(&capture.read(&mut executor), &editor),
        scene
    );

    let origin = editor.viewport.region.unwrap().visible().center();
    capture.frame(
        &mut executor,
        &mut editor,
        vec![Event::PointerMoved(origin), pointer(origin, true)],
        false,
    );
    let cursor = origin + vec2(40.0, 8.0);
    let orbit = capture.frame(
        &mut executor,
        &mut editor,
        vec![Event::PointerMoved(cursor)],
        false,
    );
    assert_eq!(orbit.scene.unwrap().scene.meshes_uploaded, 0);
    if editor.tracing() {
        assert_eq!(editor.viewport.samples, 1);
    }
    let moved = viewport_pixels(&capture.read(&mut executor), &editor);
    assert_ne!(moved, scene);
    capture.frame(
        &mut executor,
        &mut editor,
        vec![pointer(cursor, false)],
        false,
    );

    let (id, matrix) = example_instance(&editor).unwrap();
    editor.select(Some(Selection::Instance(id)));
    capture.frame(&mut executor, &mut editor, Vec::new(), false);
    let canvas = viewport_pixels(&capture.read(&mut executor), &editor);
    let grip = handle(&mut editor).unwrap();
    capture.frame(
        &mut executor,
        &mut editor,
        vec![Event::PointerMoved(grip), pointer(grip, true)],
        false,
    );
    assert!(editor.viewport.drag.is_some());
    let drag = capture.frame(
        &mut executor,
        &mut editor,
        vec![Event::PointerMoved(grip + vec2(44.0, -10.0))],
        false,
    );
    let work = drag.scene.unwrap();
    assert!(work.scene.upload_bytes > 0 && work.scene.meshes_uploaded == 0);
    assert_ne!(instance_transform(&editor, id).unwrap(), matrix);
    assert_ne!(
        viewport_pixels(&capture.read(&mut executor), &editor),
        canvas
    );
    capture.frame(
        &mut executor,
        &mut editor,
        vec![escape(), pointer(pos2(1.0, 1.0), false)],
        false,
    );
    assert_eq!(instance_transform(&editor, id).unwrap(), matrix);
    assert!(editor.viewport.drag.is_none());

    executor.device_mut().wait_idle().unwrap();
    capture.renderer.close(executor.device_mut()).unwrap();
    executor.device_mut().destroy_texture(capture.id).unwrap();
    executor.close().unwrap();
    assert_eq!(diagnostics.error_count(), 0, "{:?}", diagnostics.messages());
}
