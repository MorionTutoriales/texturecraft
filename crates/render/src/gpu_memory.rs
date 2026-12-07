//! How much GPU memory TextureCraft's cached GPU inputs may hold, and how a lack of it is told apart.
//!
//! The operating system's budget applies where wgpu reads it (Vulkan with `VK_EXT_memory_budget`,
//! D3D12): wgpu refuses an allocation past [`OS_BUDGET_PERCENT`] of it with an out-of-memory error,
//! after which the compositor frees its caches and tries once more. Reading that budget's size
//! directly needs `unsafe` access to the backend, which the workspace forbids. In Auto the cached
//! inputs therefore grow until the GPU refuses an allocation (that threshold on Vulkan and D3D12,
//! a real out-of-memory error elsewhere); a megabyte setting additionally evicts the least
//! recently used texture sets' inputs past [`GpuMemoryBudget::bytes`].

mod gpu_memory_budget;
mod staging_budget;
pub(crate) use staging_budget::StagingBudget;
pub(crate) mod upload_budget;

pub use gpu_memory_budget::GpuMemoryBudget;

/// Percent of the operating system's GPU memory budget at which wgpu starts refusing new
/// allocations, leaving the rest to the system and other apps
pub const OS_BUDGET_PERCENT: u8 = 90;

/// How an error caused by a lack of GPU memory starts
const OUT_OF_MEMORY: &str = "Not enough GPU memory";

/// The thresholds an instance gives wgpu, so allocations past the system's budget fail cleanly
pub fn instance_thresholds() -> wgpu::MemoryBudgetThresholds {
    wgpu::MemoryBudgetThresholds { for_resource_creation: Some(OS_BUDGET_PERCENT), for_device_loss: None }
}

/// Discrete Vulkan adapters can have a small host-visible heap even with plenty of free VRAM.
pub fn configure_device_memory(adapter: &wgpu::Adapter, descriptor: &mut wgpu::DeviceDescriptor<'_>) {
    let info = adapter.get_info();
    if info.backend == wgpu::Backend::Vulkan && info.device_type == wgpu::DeviceType::DiscreteGpu {
        descriptor.memory_hints = wgpu::MemoryHints::MemoryUsage;
    }
}

/// The error for a lack of GPU memory while doing `what`
pub(crate) fn out_of_memory_error(what: &str, cause: &str) -> String {
    format!("{OUT_OF_MEMORY} for {what}. Close other GPU programs or lower the texture resolution. ({cause})")
}

/// Whether `error` comes from a lack of GPU memory
pub fn is_out_of_memory(error: &str) -> bool {
    error.starts_with(OUT_OF_MEMORY)
}

/// How an error the GPU device reported (other than a lack of memory) starts
const DEVICE_ERROR: &str = "The GPU reported an error";

/// The error the GPU device reported while doing `what`
pub(crate) fn device_error(what: &str, cause: &str) -> String {
    format!("{DEVICE_ERROR} in {what}: {cause}")
}

/// Whether `error` is one the GPU device reported (out of memory included), not a refusal to run
/// work on the GPU. Such work is not redone on the CPU: callers show the error.
pub fn is_device_error(error: &str) -> bool {
    // Pipeline compiles wrap the device's error in their own message
    is_out_of_memory(error) || error.contains(DEVICE_ERROR)
}
