//! Vulkan 1.3 图形硬件抽象后端。

mod arena;
mod bindless;
mod commands;
mod device;
mod diagnostics;
mod pipeline;
mod query;
mod ray;
mod rendering;
mod resources;
mod retirement;
mod swapchain;
mod traits;
mod vk_types;

pub use commands::{BufferUpload, StagingUploader, TextureUpload, VulkanEncoder};
pub use device::{DeviceOptions, ObjectCounts, VulkanDevice};
pub use diagnostics::{Diagnostic, DiagnosticLog, DiagnosticSeverity, ValidationStatus};
pub use swapchain::VulkanSwapchain;

use ash::vk;
use bee_rhi::Error;

fn vk_error(operation: &str, error: vk::Result) -> Error {
    Error::Backend(format!("{operation}: {error:?}"))
}
