use bee_rhi::{Result as RhiResult, *};
use bee_rhi_vulkan::{
    BufferUpload, DeviceOptions, StagingUploader, TextureUpload, ValidationStatus, VulkanDevice,
    VulkanSwapchain,
};
use bee_shader::{CompiledShader, EntryPoint, ShaderCompileRequest, ShaderCompiler, SlangCompiler};
use std::{
    error::Error,
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::{Window, WindowId},
};

type AppResult<T> = std::result::Result<T, Box<dyn Error>>;

const FRAME_SLOTS: u32 = 2;
const RESIZE_TO: [u32; 2] = [720, 480];

struct Graphics {
    window: Rc<Window>,
    device: VulkanDevice,
    swapchain: VulkanSwapchain,
    shaders: Vec<CompiledShader>,
    pipeline: PipelineId,
    format: Format,
    indices: BufferSlice,
    push: Vec<u8>,
    slot: u32,
    presented: u64,
    last_extent: [u32; 2],
}

fn create_pipeline(
    device: &mut VulkanDevice,
    shaders: &[CompiledShader],
    format: Format,
) -> RhiResult<PipelineId> {
    unsafe {
        device.create_pipeline(&PipelineDesc::Graphics(GraphicsPipelineDesc {
            vertex: shaders[0].code(),
            fragment: shaders[1].code(),
            colors: &[ColorTarget {
                format,
                blend: BlendMode::None,
            }],
            depth: None,
            cull_mode: Default::default(),
            front_face: Default::default(),
        }))
    }
}

fn mesh_buffer(device: &mut VulkanDevice, size: u64, usage: BufferUsage) -> RhiResult<BufferSlice> {
    let buffer = device.create_buffer(&BufferDesc {
        size,
        usage: usage | BufferUsage::COPY_DST,
        location: MemoryLocation::GpuOnly,
    })?;
    Ok(BufferSlice {
        buffer,
        offset: 0,
        size,
    })
}

fn window_extent(window: &Window) -> [u32; 2] {
    if window.is_minimized() == Some(true) {
        return [0, 0];
    }
    let size = window.inner_size();
    [size.width, size.height]
}

impl Graphics {
    fn new(window: Rc<Window>) -> AppResult<Self> {
        let mut device = VulkanDevice::for_window(
            DeviceOptions {
                validation: true,
                ray_tracing: false,
                frame_slots: FRAME_SLOTS,
            },
            window.as_ref(),
        )?;
        if device.validation_status() != ValidationStatus::Enabled {
            return Err(format!(
                "Vulkan validation unavailable: {:?}",
                device.validation_status()
            )
            .into());
        }
        let swapchain = Device::create_swapchain(
            &mut device,
            window.clone(),
            &SwapchainDesc {
                extent: window_extent(&window),
                frame_slots: FRAME_SLOTS,
            },
        )?;
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/shaders/native_swapchain.slang");
        let shaders = SlangCompiler::default().compile(&ShaderCompileRequest::new(
            &source,
            &[
                EntryPoint {
                    name: "vertexMain",
                    stage: ShaderStage::Vertex,
                },
                EntryPoint {
                    name: "fragmentMain",
                    stage: ShaderStage::Fragment,
                },
            ],
        ))?;
        let format = swapchain.format();
        let pipeline = create_pipeline(&mut device, &shaders, format)?;

        let vertices = [
            [-0.65_f32, -0.72, 0.0, 0.0],
            [0.65, -0.72, 4.0, 0.0],
            [0.65, 0.72, 4.0, 4.0],
            [-0.65, 0.72, 0.0, 4.0],
        ]
        .into_iter()
        .flatten()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
        let mesh = [0_u16, 1, 2, 0, 2, 3]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let vertex = mesh_buffer(&mut device, vertices.len() as u64, BufferUsage::STORAGE)?;
        let indices = mesh_buffer(&mut device, mesh.len() as u64, BufferUsage::INDEX)?;
        let checker = [[245_u8, 227, 179, 255], [33, 117, 105, 255]];
        let texels = [checker[0], checker[1], checker[1], checker[0]];
        let texture = device.create_texture(&TextureDesc {
            extent: [2, 2],
            mips: 1,
            layers: 1,
            format: Format::Rgba8Srgb,
            usage: TextureUsage::SAMPLED | TextureUsage::COPY_DST,
            location: MemoryLocation::GpuOnly,
        })?;
        let sampler = device.create_sampler(&SamplerDesc {
            min: Filter::Nearest,
            mag: Filter::Nearest,
            mip: Filter::Nearest,
            address: [AddressMode::Repeat; 3],
        })?;
        let push = [
            device.buffer_index(vertex.buffer)?.0,
            device
                .texture_index(texture, BindlessKind::SampledTexture)?
                .0,
            device.sampler_index(sampler)?.0,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let upload = vertices
            .into_iter()
            .chain(mesh)
            .chain(texels.into_iter().flatten())
            .collect::<Vec<_>>();
        let mut commands = unsafe { device.begin_commands(QueueType::Graphics, 0) }?;
        StagingUploader {
            data: &upload,
            buffers: &[
                BufferUpload {
                    source_offset: 0,
                    destination: vertex,
                    after: ResourceState::new(PipelineStage::VERTEX_SHADER, Access::STORAGE_READ),
                },
                BufferUpload {
                    source_offset: vertex.size,
                    destination: indices,
                    after: ResourceState::new(PipelineStage::INDEX_INPUT, Access::INDEX_READ),
                },
            ],
            textures: &[TextureUpload {
                destination: texture,
                copy: BufferTextureCopy {
                    buffer_offset: vertex.size + indices.size,
                    aspect: TextureAspect::COLOR,
                    mip: 0,
                    layer: 0,
                    area: Rect {
                        origin: [0, 0],
                        extent: [2, 2],
                    },
                },
                after: ResourceState::new(PipelineStage::FRAGMENT_SHADER, Access::SAMPLED_READ),
                layout: TextureLayout::ShaderReadOnly,
            }],
        }
        .record(&mut commands)?;
        commands.submit(&SubmitInfo::default())?;
        Ok(Self {
            window,
            device,
            swapchain,
            shaders,
            pipeline,
            format,
            indices,
            push,
            slot: 0,
            presented: 0,
            last_extent: [0, 0],
        })
    }

    fn draw(&mut self) -> RhiResult<()> {
        self.swapchain.resize(window_extent(&self.window));
        let AcquireResult::Ready(frame) = self.swapchain.acquire(&mut self.device, self.slot)?
        else {
            return Ok(());
        };
        let format = self.swapchain.format();
        if self.format != format {
            let pipeline = create_pipeline(&mut self.device, &self.shaders, format)?;
            self.device.destroy_pipeline(self.pipeline)?;
            self.pipeline = pipeline;
            self.format = format;
        }
        let mut commands = unsafe { self.device.begin_commands(QueueType::Graphics, self.slot) }?;
        let color = ResourceState::new(PipelineStage::COLOR_OUTPUT, Access::COLOR_WRITE);
        let mut image = TextureBarrier {
            texture: frame.texture,
            range: TextureRange {
                aspects: TextureAspect::COLOR,
                mips: 0..1,
                layers: 0..1,
            },
            before: ResourceState::default(),
            old_layout: frame.previous_layout,
            after: color,
            new_layout: TextureLayout::ColorAttachment,
            queue_transfer: None,
        };
        commands.barriers(&BarrierBatch {
            textures: std::slice::from_ref(&image),
            ..Default::default()
        })?;
        commands.begin_rendering(&RenderingInfo {
            area: Rect {
                origin: [0, 0],
                extent: frame.extent,
            },
            colors: &[ColorAttachment {
                texture: frame.texture,
                ops: AttachmentOps {
                    load: LoadOp::Clear([0.015, 0.020, 0.026, 1.0]),
                    store: StoreOp::Store,
                },
            }],
            depth_stencil: None,
        })?;
        commands.bind_pipeline(self.pipeline)?;
        commands.bind_index_buffer(self.indices, IndexFormat::Uint16)?;
        commands.push_constants(0, &self.push)?;
        commands.draw_indexed(0..6, 0, 0..1)?;
        commands.end_rendering()?;
        image.before = color;
        image.old_layout = TextureLayout::ColorAttachment;
        image.after = ResourceState::default();
        image.new_layout = TextureLayout::Present;
        commands.barriers(&BarrierBatch {
            textures: &[image],
            ..Default::default()
        })?;
        self.window.pre_present_notify();
        self.swapchain
            .present(commands, frame, &SubmitInfo::default())?;
        self.presented += 1;
        self.last_extent = frame.extent;
        self.slot = (self.slot + 1) % FRAME_SLOTS;
        Ok(())
    }

    fn close(mut self) -> AppResult<()> {
        let log = self.device.diagnostics();
        let result = self.swapchain.close(&mut self.device);
        drop(self.device);
        let errors = log.error_count();
        if errors != 0 {
            return Err(format!("{errors} Vulkan validation errors: {:?}", log.messages()).into());
        }
        result?;
        println!(
            "Presented {} frames with zero Vulkan validation errors",
            self.presented
        );
        Ok(())
    }
}

enum Check {
    Initial,
    Resize(u64),
    Minimize,
    Restore(u64),
}

struct Verification {
    check: Check,
    deadline: Instant,
}

impl Verification {
    fn advance(&mut self, graphics: &mut Graphics) -> AppResult<bool> {
        let window = &graphics.window;
        if Instant::now() >= self.deadline {
            return Err(format!(
                "native window verification timed out after {} frames at {:?}",
                graphics.presented, graphics.last_extent
            )
            .into());
        }
        match self.check {
            Check::Initial if graphics.presented >= 4 => {
                let _ = window.request_inner_size(PhysicalSize::new(RESIZE_TO[0], RESIZE_TO[1]));
                self.check = Check::Resize(graphics.presented);
            }
            Check::Resize(previous)
                if graphics.last_extent == RESIZE_TO && graphics.presented >= previous + 4 =>
            {
                println!(
                    "Resized to {}x{} and presented again",
                    RESIZE_TO[0], RESIZE_TO[1]
                );
                window.set_minimized(true);
                self.check = Check::Minimize;
            }
            Check::Minimize if window.is_minimized() == Some(true) => {
                graphics.swapchain.resize(window_extent(window));
                if !matches!(
                    graphics
                        .swapchain
                        .acquire(&mut graphics.device, graphics.slot)?,
                    AcquireResult::Minimized
                ) {
                    return Err("swapchain acquired an image while minimized".into());
                }
                println!("Minimized window returned AcquireResult::Minimized");
                window.set_minimized(false);
                self.check = Check::Restore(graphics.presented);
            }
            Check::Restore(previous)
                if graphics.last_extent == RESIZE_TO && graphics.presented >= previous + 4 =>
            {
                println!("Restored window and presented again");
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}

#[derive(Default)]
struct App {
    graphics: Option<Graphics>,
    verification: Option<Verification>,
    error: Option<Box<dyn Error>>,
}

impl App {
    fn stop(&mut self, event_loop: &ActiveEventLoop, error: Option<Box<dyn Error>>) {
        self.error = error;
        if let Some(graphics) = self.graphics.take() {
            if let Err(error) = graphics.close() {
                eprintln!("{error}");
                self.error.get_or_insert(error);
            }
        }
        event_loop.exit();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.graphics.is_some() {
            return;
        }
        let start = || {
            let window = event_loop.create_window(
                Window::default_attributes()
                    .with_title("Bee RHI | Native Vulkan Swapchain")
                    .with_inner_size(PhysicalSize::new(960, 640)),
            )?;
            Graphics::new(Rc::new(window))
        };
        match start() {
            Ok(graphics) => self.graphics = Some(graphics),
            Err(error) => self.stop(event_loop, Some(error)),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(graphics) = &mut self.graphics else {
            return;
        };
        if graphics.window.id() != id {
            return;
        }
        match event {
            WindowEvent::CloseRequested => self.stop(event_loop, None),
            WindowEvent::RedrawRequested => {
                if let Err(error) = graphics.draw() {
                    self.stop(event_loop, Some(error.into()));
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(graphics) = &mut self.graphics else {
            return;
        };
        if let Some(verification) = &mut self.verification {
            match verification.advance(graphics) {
                Ok(false) => event_loop.set_control_flow(ControlFlow::WaitUntil(
                    Instant::now() + Duration::from_millis(16),
                )),
                Ok(true) => return self.stop(event_loop, None),
                Err(error) => return self.stop(event_loop, Some(error)),
            }
        }
        if !window_extent(&graphics.window).contains(&0) {
            graphics.window.request_redraw();
        }
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        if self.graphics.is_some() {
            self.stop(event_loop, None);
        }
    }
}

fn main() -> AppResult<()> {
    let event_loop = EventLoop::new()?;
    let mut app = App::default();
    if std::env::args().any(|argument| argument == "--verify") {
        app.verification = Some(Verification {
            check: Check::Initial,
            deadline: Instant::now() + Duration::from_secs(20),
        });
    }
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}
