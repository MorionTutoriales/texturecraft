//! The app's own pipeline cache on disk. Vulkan drivers hand out what they compiled for a
//! [`wgpu::PipelineCache`]; kept in a file per adapter, driver and app version, the next start
//! reads it back instead of compiling the composite pipelines again. Other backends have no such
//! cache in wgpu and keep relying on the driver's own.
//!
//! The one module of the workspace with `unsafe`: wgpu marks creating a pipeline cache from data
//! unsafe, since the data reaches the driver.

mod disk_pipeline_cache;

use std::hash::{DefaultHasher, Hash, Hasher};

pub(crate) use disk_pipeline_cache::DiskPipelineCache;

/// The cache file's name for an adapter and app version: wgpu's key (the backend, vendor and
/// device), the driver and its version, and the app version, so an update of either starts a new
/// file instead of reading one that no longer fits. None where wgpu keeps no pipeline cache.
pub fn file_name(info: &wgpu::AdapterInfo, app_version: &str) -> Option<String> {
    let key = wgpu::util::pipeline_cache_key(info)?;
    let mut identity = DefaultHasher::new();
    (info.driver.as_str(), info.driver_info.as_str(), app_version).hash(&mut identity);

    // Bound the filename length while keeping punctuation in the driver identity
    Some(format!("{key}_{:016x}.bin", identity.finish()))
}

#[allow(unsafe_code)]
fn create(device: &wgpu::Device, data: Option<&[u8]>) -> wgpu::PipelineCache {
    // SAFETY: The app trusts its per-user cache directory and writes only snapshots from get_data
    // The disk reader checks snapshot integrity before passing these bytes here
    // wgpu checks adapter compatibility and the cache header before forwarding the snapshot
    unsafe { device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor { label: Some("tc_pipeline_cache"), data, fallback: true }) }
}
