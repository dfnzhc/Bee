//! 构建于 `bee-rhi` 的后端无关渲染图。

mod access;
mod compile;
mod execute;
mod graph;
mod record;
mod sync;
mod transient;

#[cfg(any(test, feature = "test-support"))]
pub mod mock;

pub use access::{BufferAccess, TextureAccess};
pub use compile::{CompiledPlan, GraphCompiler};
pub use execute::{ExecuteOptions, GraphExecutor, PassTiming};
pub use graph::{GraphBuilder, PassId, RgBuffer, RgTexture, TextureState};
pub use record::{PassEncoder, PassResources};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Rhi(#[from] bee_rhi::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
