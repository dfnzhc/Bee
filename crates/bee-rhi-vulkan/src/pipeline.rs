use crate::{retirement::Retired, vk_error, vk_types::format, VulkanDevice};
use ash::vk;
use bee_rhi::*;
use std::{ffi::CString, io::Cursor};

pub(crate) struct Pipeline {
    pub raw: vk::Pipeline,
    pub point: vk::PipelineBindPoint,
    pub sbt: Option<crate::ray::Sbt>,
}

pub(crate) struct Shader<'a> {
    device: &'a ash::Device,
    module: vk::ShaderModule,
    entry: CString,
    stage: vk::ShaderStageFlags,
}

impl<'a> Shader<'a> {
    pub fn new(
        device: &'a VulkanDevice,
        code: ShaderCode<'_>,
        expected: ShaderStage,
    ) -> Result<Self> {
        if code.stage != expected {
            return Err(Error::Invalid(format!(
                "expected {expected:?} shader, got {:?}",
                code.stage
            )));
        }
        bee_shader::validate_abi(
            code.push_constant_size,
            code.bindings,
            device.capabilities.bindless,
        )
        .map_err(|error| Error::Invalid(error.to_string()))?;
        let entry = CString::new(code.entry)
            .map_err(|_| Error::Invalid("shader entry contains NUL".into()))?;
        let words = ash::util::read_spv(&mut Cursor::new(code.bytes))
            .map_err(|error| Error::Invalid(format!("invalid SPIR-V: {error}")))?;
        let module = unsafe {
            device
                .raw
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
        }
        .map_err(|error| vk_error("vkCreateShaderModule", error))?;
        let stage = match expected {
            ShaderStage::Vertex => vk::ShaderStageFlags::VERTEX,
            ShaderStage::Fragment => vk::ShaderStageFlags::FRAGMENT,
            ShaderStage::Compute => vk::ShaderStageFlags::COMPUTE,
            ShaderStage::RayGeneration => vk::ShaderStageFlags::RAYGEN_KHR,
            ShaderStage::Miss => vk::ShaderStageFlags::MISS_KHR,
            ShaderStage::ClosestHit => vk::ShaderStageFlags::CLOSEST_HIT_KHR,
            ShaderStage::AnyHit => vk::ShaderStageFlags::ANY_HIT_KHR,
            ShaderStage::Intersection => vk::ShaderStageFlags::INTERSECTION_KHR,
            ShaderStage::Callable => vk::ShaderStageFlags::CALLABLE_KHR,
        };
        Ok(Self {
            device: &device.raw,
            module,
            entry,
            stage,
        })
    }

    pub fn info(&self) -> vk::PipelineShaderStageCreateInfo<'_> {
        vk::PipelineShaderStageCreateInfo::default()
            .stage(self.stage)
            .module(self.module)
            .name(&self.entry)
    }
}

impl Drop for Shader<'_> {
    fn drop(&mut self) {
        unsafe { self.device.destroy_shader_module(self.module, None) };
    }
}

pub(crate) fn pipeline_result(
    raw: &ash::Device,
    operation: &str,
    result: std::result::Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)>,
) -> Result<vk::Pipeline> {
    match result {
        Ok(pipelines) => Ok(pipelines[0]),
        Err((pipelines, error)) => {
            for pipeline in pipelines {
                unsafe { raw.destroy_pipeline(pipeline, None) };
            }
            Err(vk_error(operation, error))
        }
    }
}

fn compare(value: CompareOp) -> vk::CompareOp {
    match value {
        CompareOp::Never => vk::CompareOp::NEVER,
        CompareOp::Less => vk::CompareOp::LESS,
        CompareOp::LessEqual => vk::CompareOp::LESS_OR_EQUAL,
        CompareOp::Equal => vk::CompareOp::EQUAL,
        CompareOp::GreaterEqual => vk::CompareOp::GREATER_OR_EQUAL,
        CompareOp::Greater => vk::CompareOp::GREATER,
        CompareOp::NotEqual => vk::CompareOp::NOT_EQUAL,
        CompareOp::Always => vk::CompareOp::ALWAYS,
    }
}

impl VulkanDevice {
    /// # Safety
    /// SPIR-V 必须有效，反射数据必须与字节码相符。
    pub unsafe fn create_pipeline(&mut self, desc: &PipelineDesc<'_>) -> Result<PipelineId> {
        let (raw, point) = match desc {
            PipelineDesc::Graphics(desc) => (
                self.graphics_pipeline(desc)?,
                vk::PipelineBindPoint::GRAPHICS,
            ),
            PipelineDesc::Compute(code) => {
                let shader = Shader::new(self, *code, ShaderStage::Compute)?;
                let info = vk::ComputePipelineCreateInfo::default()
                    .stage(shader.info())
                    .layout(self.bindless().layout);
                let raw = pipeline_result(&self.raw, "vkCreateComputePipelines", unsafe {
                    self.raw
                        .create_compute_pipelines(self.bindless().cache, &[info], None)
                })?;
                (raw, vk::PipelineBindPoint::COMPUTE)
            }
            PipelineDesc::RayTracing(desc) => {
                let pipeline = self.ray_pipeline(desc)?;
                return Ok(self.retirement.pipelines.insert(pipeline));
            }
        };
        Ok(self.retirement.pipelines.insert(Pipeline {
            raw,
            point,
            sbt: None,
        }))
    }

    pub(crate) fn free_pipeline(&mut self, pipeline: Pipeline) {
        unsafe { self.raw.destroy_pipeline(pipeline.raw, None) };
        if let Some(sbt) = pipeline.sbt {
            self.free_private_buffer(sbt.buffer());
        }
    }

    fn graphics_pipeline(&self, desc: &GraphicsPipelineDesc<'_>) -> Result<vk::Pipeline> {
        if desc.colors.len() > self.properties.limits.max_color_attachments as usize
            || desc
                .colors
                .iter()
                .any(|color| crate::vk_types::format_aspects(color.format) != TextureAspect::COLOR)
            || desc.depth.is_some_and(|depth| {
                !crate::vk_types::format_aspects(depth.format).contains(TextureAspect::DEPTH)
            })
        {
            return Err(Error::Invalid(
                "invalid graphics attachment formats or count".into(),
            ));
        }
        let vertex = Shader::new(self, desc.vertex, ShaderStage::Vertex)?;
        let fragment = Shader::new(self, desc.fragment, ShaderStage::Fragment)?;
        let stages = [vertex.info(), fragment.info()];
        let color_formats = desc
            .colors
            .iter()
            .map(|color| format(color.format))
            .collect::<Vec<_>>();
        let mut rendering =
            vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&color_formats);
        let mut depth = vk::PipelineDepthStencilStateCreateInfo::default();
        if let Some(state) = desc.depth {
            rendering = rendering.depth_attachment_format(format(state.format));
            if state.format == Format::D24UnormS8Uint {
                rendering = rendering.stencil_attachment_format(format(state.format));
            }
            depth = depth
                .depth_test_enable(true)
                .depth_write_enable(state.write)
                .depth_compare_op(compare(state.compare));
        }
        let blend = desc
            .colors
            .iter()
            .map(|color| {
                let source = match color.blend {
                    BlendMode::None | BlendMode::Premultiplied => vk::BlendFactor::ONE,
                    BlendMode::Alpha => vk::BlendFactor::SRC_ALPHA,
                };
                vk::PipelineColorBlendAttachmentState::default()
                    .color_write_mask(vk::ColorComponentFlags::RGBA)
                    .blend_enable(color.blend != BlendMode::None)
                    .src_color_blend_factor(source)
                    .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                    .src_alpha_blend_factor(vk::BlendFactor::ONE)
                    .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            })
            .collect::<Vec<_>>();
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend);
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .cull_mode(match desc.cull_mode {
                CullMode::None => vk::CullModeFlags::NONE,
                CullMode::Front => vk::CullModeFlags::FRONT,
                CullMode::Back => vk::CullModeFlags::BACK,
            })
            .front_face(match desc.front_face {
                FrontFace::CounterClockwise => vk::FrontFace::COUNTER_CLOCKWISE,
                FrontFace::Clockwise => vk::FrontFace::CLOCKWISE,
            })
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let dynamic = vk::PipelineDynamicStateCreateInfo::default()
            .dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(self.bindless().layout)
            .push_next(&mut rendering);
        pipeline_result(&self.raw, "vkCreateGraphicsPipelines", unsafe {
            self.raw
                .create_graphics_pipelines(self.bindless().cache, &[info], None)
        })
    }

    pub fn destroy_pipeline(&mut self, pipeline: PipelineId) -> Result<()> {
        let pipeline = self.retirement.pipelines.remove(pipeline)?;
        self.retire(Retired::Pipeline(pipeline));
        self.collect_garbage()
    }
}
