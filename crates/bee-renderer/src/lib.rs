//! 基于抽象设备与渲染图的算法模块。

mod gpu_scene;
mod modules;
mod path_trace;
mod raster;
mod renderer;
mod shaders;
mod tone_map;
mod ui;

pub use gpu_scene::{GpuScene, GpuSceneFrame, SceneWork};
pub use modules::*;
pub use path_trace::PathTraceModule;
pub use raster::RasterModule;
pub use renderer::{FrameReport, FrameTarget, RenderWork, Renderer};
pub use tone_map::ToneMapModule;
pub use ui::{UiFrame, UiPass};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Graph(#[from] bee_rg::Error),
    #[error(transparent)]
    Rhi(#[from] bee_rhi::Error),
    #[error(transparent)]
    Scene(#[from] bee_scene::Error),
    #[error(transparent)]
    Shader(#[from] bee_shader::ShaderError),
}

pub type Result<T> = std::result::Result<T, Error>;
