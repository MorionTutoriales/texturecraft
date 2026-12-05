use std::hash::{DefaultHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use super::{create, file_name};

const SNAPSHOT_MAGIC: &[u8] = b"TCPC\x01";

pub(crate) struct DiskPipelineCache {
    pub(crate) cache: wgpu::PipelineCache,
    path: PathBuf,
    /// Pipelines compiled since the file was last written
    unsaved: AtomicBool,
    save_lock: Mutex<()>,
}

impl DiskPipelineCache {
    /// The cache for `device` from its file in `folder`, when the device keeps pipeline caches. A
    /// missing file, or one the device rejects (damaged, from another adapter or driver), starts
    /// an empty cache: pipelines then compile as without one.
    pub(crate) fn open(device: &wgpu::Device, folder: &Path, app_version: &str) -> Option<Self> {
        if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
            return None;
        }

        let path = folder.join(file_name(&device.adapter_info(), app_version)?);
        let file = std::fs::read(&path).ok();
        let snapshot = file.as_deref().and_then(Self::snapshot_payload);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let cache = create(device, snapshot);
        let cache = match pollster::block_on(scope.pop()) {
            None => cache,
            Some(error) => {
                log::info!("the pipeline cache {} does not fit this GPU and starts empty: {error}", path.display());
                create(device, None)
            }
        };
        Some(Self { cache, path, unsaved: AtomicBool::new(false), save_lock: Mutex::new(()) })
    }

    /// A pipeline compiled with the cache: the next save writes the file
    pub(crate) fn mark_changed(&self) {
        self.unsaved.store(true, Ordering::Release);
    }

    /// Write what the driver holds now, when pipelines compiled since the last write. The file is
    /// replaced in one step (a new file renamed over it), so a reader never sees half of it.
    pub(crate) fn save(&self) -> io::Result<()> {
        // Keep publication ordered with snapshots when workers and shutdown save concurrently
        let _saving = self.save_lock.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.unsaved.swap(false, Ordering::AcqRel) {
            return Ok(());
        }

        let Some(data) = self.cache.get_data() else {
            self.mark_changed();
            return Ok(());
        };

        let written = Self::write_snapshot(&self.path, &data);
        if written.is_err() {
            self.mark_changed();
        }

        written
    }

    fn snapshot_checksum(payload: &[u8]) -> [u8; size_of::<u64>()] {
        let mut checksum = DefaultHasher::new();
        checksum.write(payload);
        checksum.finish().to_le_bytes()
    }

    fn snapshot_payload(file: &[u8]) -> Option<&[u8]> {
        // Legacy files lack the integrity prefix and are rebuilt on the next compile
        let (checksum, payload) = file.strip_prefix(SNAPSHOT_MAGIC)?.split_first_chunk::<{ size_of::<u64>() }>()?;

        (*checksum == Self::snapshot_checksum(payload)).then_some(payload)
    }

    #[cfg(test)]
    pub(crate) fn snapshot_matches(path: &Path, expected: &[u8]) -> bool {
        std::fs::read(path).is_ok_and(|file| Self::snapshot_payload(&file) == Some(expected))
    }

    fn write_snapshot(path: &Path, snapshot: &[u8]) -> io::Result<()> {
        let folder = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "pipeline cache path has no directory"))?;
        std::fs::create_dir_all(folder)?;

        let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
        temporary.write_all(SNAPSHOT_MAGIC)?;
        temporary.write_all(&Self::snapshot_checksum(snapshot))?;
        temporary.write_all(snapshot)?;
        temporary.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{DiskPipelineCache, file_name};

    #[test]
    fn a_snapshot_with_a_changed_payload_is_rejected_before_creation() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("snapshot");
        let payload = b"test header and payload";
        DiskPipelineCache::write_snapshot(&path, payload).unwrap();

        let mut snapshot = std::fs::read(&path).unwrap();
        assert_eq!(DiskPipelineCache::snapshot_payload(&snapshot), Some(payload.as_slice()));

        // Change only the final payload byte so the headers and file length still match
        *snapshot.last_mut().unwrap() ^= 1;

        assert_eq!(DiskPipelineCache::snapshot_payload(&snapshot), None, "damaged payload must not reach wgpu");
        assert_eq!(DiskPipelineCache::snapshot_payload(payload), None, "legacy snapshots lack an integrity prefix");
        assert_eq!(DiskPipelineCache::snapshot_payload(super::SNAPSHOT_MAGIC), None, "truncated integrity prefix");
    }

    #[test]
    fn an_earlier_snapshot_of_the_same_size_is_not_ready() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("snapshot");
        let expected = b"prepare";
        DiskPipelineCache::write_snapshot(&path, b"compose").unwrap();

        assert!(!DiskPipelineCache::snapshot_matches(&path, expected), "an earlier round must not satisfy the wait");

        DiskPipelineCache::write_snapshot(&path, expected).unwrap();

        assert!(DiskPipelineCache::snapshot_matches(&path, expected));
    }

    fn info(vendor: u32, device: u32, driver: &str, version: &str) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            vendor,
            device,
            driver: driver.into(),
            driver_info: version.into(),
            ..wgpu::AdapterInfo::new(wgpu::DeviceType::DiscreteGpu, wgpu::Backend::Vulkan)
        }
    }

    /// Each adapter, driver version and app version gets a file of its own; backends without a
    /// pipeline cache in wgpu get none.
    #[test]
    fn the_cache_file_differs_per_adapter_driver_and_app_version() {
        let base = file_name(&info(0x10de, 0x2684, "NVIDIA", "580.95.05"), "0.5.0");
        assert!(base.is_some());
        for other in [
            file_name(&info(0x10de, 0x2704, "NVIDIA", "580.95.05"), "0.5.0"),
            file_name(&info(0x10de, 0x2684, "NVIDIA", "590.10"), "0.5.0"),
            file_name(&info(0x10de, 0x2684, "NVIDIA", "580.95.05"), "0.5.1"),
        ] {
            assert!(other.is_some() && other != base, "{other:?} must differ from {base:?}");
        }

        let parenthesized = file_name(&info(1, 2, "Mesa", "1.0 (OEM)"), "test");
        let bracketed = file_name(&info(1, 2, "Mesa", "1.0 [OEM]"), "test");
        assert_ne!(parenthesized, bracketed, "driver descriptions must keep their distinct cache identities");

        let metal = wgpu::AdapterInfo { backend: wgpu::Backend::Metal, ..info(0x10de, 0x2684, "NVIDIA", "580.95.05") };
        assert_eq!(file_name(&metal, "0.5.0"), None);
    }

    #[test]
    fn a_long_driver_description_produces_a_usable_cache_filename() {
        let folder = tempfile::tempdir().unwrap();
        let adapter = info(1, 2, "Mesa", &"version ".repeat(30));
        let name = file_name(&adapter, "test").unwrap();

        std::fs::File::create_new(folder.path().join(name)).unwrap();
    }

    /// A device with a pipeline cache, or None (the adapter keeps none: the tests then skip)
    fn device() -> Option<crate::headless::Headless> {
        let gpu = crate::headless::Headless::for_required_tests()?;
        gpu.device.features().contains(wgpu::Features::PIPELINE_CACHE).then_some(gpu)
    }

    fn compile(device: &wgpu::Device, cache: &DiskPipelineCache) {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tc_test_module"),
            source: wgpu::ShaderSource::Wgsl("@group(0) @binding(0) var<storage, read_write> v: array<u32>; @compute @workgroup_size(8) fn main(@builtin(global_invocation_id) i: vec3<u32>) { v[i.x] = v[i.x] * 3u + 1u; }".into()),
        });
        let _pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("tc_test_pipeline"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: Some(&cache.cache),
        });
        cache.mark_changed();
    }

    /// What one start compiled is in the file the next start opens
    #[test]
    fn a_saved_cache_comes_back_on_the_next_open() {
        let Some(gpu) = device() else { return };
        let folder = tempfile::tempdir().unwrap();
        let empty = DiskPipelineCache::open(&gpu.device, folder.path(), "test").unwrap();
        let empty_data = empty.cache.get_data().unwrap();
        compile(&gpu.device, &empty);
        let compiled_data = empty.cache.get_data().unwrap();
        empty.save().unwrap();

        assert!(DiskPipelineCache::snapshot_matches(&empty.path, &compiled_data), "the cache file contains the driver snapshot");
        let reopened = DiskPipelineCache::open(&gpu.device, folder.path(), "test").unwrap();
        let reopened_data = reopened.cache.get_data().unwrap();
        if compiled_data.len() > empty_data.len() {
            assert!(reopened_data.len() > empty_data.len(), "the reopened cache holds the compiled pipeline");
        } else {
            eprintln!("adapter did not export a pipeline payload; checked publication and cache reopening only");
            assert_eq!(reopened_data, empty_data);
        }
    }

    /// A damaged file opens as an empty cache that pipelines compile with, and the next save
    /// replaces it
    #[test]
    fn a_damaged_cache_file_compiles_as_without_one() {
        let Some(gpu) = device() else { return };
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(file_name(&gpu.device.adapter_info(), "test").unwrap());
        std::fs::write(&path, b"not a pipeline cache").unwrap();

        let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let cache = DiskPipelineCache::open(&gpu.device, folder.path(), "test").unwrap();
        compile(&gpu.device, &cache);
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");

        cache.save().unwrap();
        assert_ne!(std::fs::read(&path).unwrap(), b"not a pipeline cache", "the save replaced the damaged file");
    }

    #[test]
    fn a_failed_cache_write_cleans_up_and_can_retry() {
        let Some(gpu) = device() else { return };

        let folder = tempfile::tempdir().unwrap();
        let cache = DiskPipelineCache::open(&gpu.device, folder.path(), "test").unwrap();
        std::fs::create_dir(&cache.path).unwrap();
        compile(&gpu.device, &cache);

        for _ in 0..3 {
            assert!(cache.save().is_err(), "a file cannot replace the directory");
            assert_eq!(folder.path().read_dir().unwrap().count(), 1, "failed saves must remove their temporary files");
        }

        std::fs::remove_dir(&cache.path).unwrap();
        cache.save().unwrap();
        assert!(cache.path.is_file(), "the dirty cache is retried without compiling again");
    }
}
