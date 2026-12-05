use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc;

use super::super::CompositeProgram;
use super::pipeline_features::PipelineFeatures;
use super::pipeline_slot::PipelineSlot;
use super::pipeline_variants::PipelineVariants;
use crate::PipelineCompiles;

pub(in crate::gpu_composite) struct CompositePipelines {
    pub(super) supports_curvature: bool,
    pub(super) supports_id: bool,
    pub(super) supports_fields: bool,
    variants: BTreeMap<PipelineFeatures, PipelineVariants>,
    /// The features and grouping of each texture set's last viewport program
    composited: BTreeMap<usize, (PipelineFeatures, bool)>,
    /// Pickup variants whose pre-warm ran out of GPU memory: they are not pre-warmed again until
    /// another compile of them starts (a stroke's own composite, which frees cached inputs and
    /// retries) or the remembered variants are forgotten
    pickup_out_of_memory: BTreeSet<(PipelineFeatures, bool)>,
    /// Viewport variants retrying a compile after releasing inputs
    viewport_oom_retries: BTreeSet<(PipelineFeatures, bool)>,
}

/// The pipelines a compositor uses: its own, or when `shared` (a compositor on the device tests
/// share, [`crate::headless::Headless::for_tests`]) one set for every such compositor, so a test
/// does not compile the variants an earlier one compiled (llvmpipe keeps what it compiled until
/// the process ends, and compiling dominates its tests' time).
pub(in crate::gpu_composite) fn shared(shared: bool, supports_curvature: bool, supports_id: bool, supports_fields: bool) -> Arc<Mutex<CompositePipelines>> {
    #[cfg(all(any(test, feature = "test-support"), not(target_arch = "wasm32")))]
    if shared {
        static SHARED: std::sync::OnceLock<Arc<Mutex<CompositePipelines>>> = std::sync::OnceLock::new();
        return SHARED.get_or_init(|| Arc::new(Mutex::new(CompositePipelines::new(supports_curvature, supports_id, supports_fields)))).clone();
    }

    #[cfg(not(all(any(test, feature = "test-support"), not(target_arch = "wasm32"))))]
    let _ = shared;
    Arc::new(Mutex::new(CompositePipelines::new(supports_curvature, supports_id, supports_fields)))
}

/// Run a pipeline compile on a worker thread and report how it went. wgpu keeps error scopes per
/// thread and the app's uncaptured-error handler only logs, so without a scope here an invalid
/// pipeline (a driver compile failure, a layout mismatch) would come back as a usable `Ok` and the
/// slot would be Ready instead of Failed. Panics from a default handler are failures as well.
#[cfg(not(target_arch = "wasm32"))]
fn compile_checked(device: &wgpu::Device, label: &str, compile: impl FnOnce() -> wgpu::ComputePipeline) -> Result<wgpu::ComputePipeline, String> {
    let scoped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::gpu_trace::scoped(device, label, compile)));
    match scoped {
        Ok(result) => result.map_err(|error| compile_error(label, error)),
        Err(panic) => {
            let message = panic.downcast_ref::<String>().cloned().or_else(|| panic.downcast_ref::<&str>().map(|text| text.to_string()));
            Err(format!("GPU pipeline {label} failed to compile: {}", message.unwrap_or_default()))
        }
    }
}

/// A compile's error as the caller sees it: a lack of GPU memory stays as the device reported it,
/// so callers free their caches and retry; other errors name the pipeline.
#[cfg(not(target_arch = "wasm32"))]
fn compile_error(label: &str, error: String) -> String {
    if crate::gpu_memory::is_out_of_memory(&error) { error } else { format!("GPU pipeline {label} failed to compile: {error}") }
}

impl CompositePipelines {
    pub(in crate::gpu_composite) fn new(supports_curvature: bool, supports_id: bool, supports_fields: bool) -> Self {
        Self {
            supports_curvature,
            supports_id,
            supports_fields,
            variants: BTreeMap::new(),
            composited: BTreeMap::new(),
            pickup_out_of_memory: BTreeSet::new(),
            viewport_oom_retries: BTreeSet::new(),
        }
    }

    /// Start compiling `program`'s pipelines without waiting (`get` returns them once ready).
    pub(in crate::gpu_composite) fn prewarm(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        program: &CompositeProgram,
        compiles: &Arc<PipelineCompiles>,
    ) {
        let _ = self.get(device, layout, program, !cfg!(target_arch = "wasm32"), compiles);
    }

    /// Remember the variant of texture set `ts`'s viewport program `program`
    pub(in crate::gpu_composite) fn remember(&mut self, ts: usize, program: &CompositeProgram) {
        self.composited.insert(ts, (PipelineFeatures::of(program), program.groups.depth != 0));
    }

    /// Forget the remembered variants of all sets
    pub(in crate::gpu_composite) fn forget(&mut self) {
        self.composited.clear();
        self.pickup_out_of_memory.clear();
        self.viewport_oom_retries.clear();
    }

    /// Start compiling, without waiting, the variant a live clone or smudge stroke on texture
    /// set `ts` composites with: its last viewport program's with the full brush package. True
    /// once it is compiled.
    pub(in crate::gpu_composite) fn prewarm_pickup(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        ts: usize,
        compiles: &Arc<PipelineCompiles>,
    ) -> bool {
        let Some(&(features, grouped)) = self.composited.get(&ts) else { return false };
        let key = (features.with_brush(), grouped);

        // Wait for a foreground compile of whichever pass ran out of memory
        let grouped_capture = grouped && key.0.material_anchors;
        let started = self.variants.get(&key.0).is_some_and(|variants| {
            variants.render[usize::from(grouped)].is_some() && (!key.0.spatial || variants.prepare[usize::from(grouped_capture)].is_some())
        });
        if !started && self.pickup_out_of_memory.contains(&key) {
            return false;
        }

        self.pickup_out_of_memory.remove(&key);

        match self.variant(device, layout, key.0, grouped, !cfg!(target_arch = "wasm32"), compiles) {
            Ok(Some(_)) => true,
            Ok(None) => false,
            Err(error) => {
                if crate::gpu_memory::is_out_of_memory(&error) {
                    self.pickup_out_of_memory.insert(key);
                }
                false
            }
        }
    }

    /// Whether the live clone or smudge variant of texture set `ts`'s last viewport program has
    /// started compiling
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(in crate::gpu_composite) fn has_pickup_variant(&self, ts: usize) -> bool {
        self.composited.get(&ts).is_some_and(|(features, _)| self.variants.contains_key(&features.with_brush()))
    }

    /// The program's compose and prepare pipelines; None while one still compiles (new ones
    /// compile on worker threads when `asynchronous`: the viewport keeps its last result), an
    /// error when a worker's compile failed.
    pub(in crate::gpu_composite) fn get(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        program: &CompositeProgram,
        asynchronous: bool,
        compiles: &Arc<PipelineCompiles>,
    ) -> Result<Option<(wgpu::ComputePipeline, Option<wgpu::ComputePipeline>)>, String> {
        self.variant(device, layout, PipelineFeatures::of(program), program.groups.depth != 0, asynchronous, compiles)
    }

    /// Request one retry on a compile OOM and keep that decision while the worker compiles
    pub(in crate::gpu_composite) fn retry_viewport_compile(&mut self, program: &CompositeProgram, result: &Result<bool, String>) -> bool {
        let out_of_memory = result.as_ref().is_err_and(|error| crate::gpu_memory::is_out_of_memory(error));
        if matches!(result, Ok(false)) || (!out_of_memory && self.viewport_oom_retries.is_empty()) {
            return false;
        }

        let key = (PipelineFeatures::of(program), program.groups.depth != 0);
        if out_of_memory && self.viewport_oom_retries.insert(key) {
            return true;
        }

        self.viewport_oom_retries.remove(&key);
        false
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(in crate::gpu_composite) fn simulate_viewport_compile_oom(&mut self, program: &CompositeProgram) -> Option<()> {
        let variants = self.variants.get_mut(&PipelineFeatures::of(program))?;
        let (sender, compiled) = mpsc::sync_channel(1);
        let error = crate::gpu_memory::out_of_memory_error("viewport pipeline", "simulated");
        sender.send(Err(error)).ok()?;
        variants.render[usize::from(program.groups.depth != 0)] = Some(PipelineSlot::Compiling(compiled));
        Some(())
    }

    fn variant(
        &mut self,
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        features: PipelineFeatures,
        grouped: bool,
        asynchronous: bool,
        compiles: &Arc<PipelineCompiles>,
    ) -> Result<Option<(wgpu::ComputePipeline, Option<wgpu::ComputePipeline>)>, String> {
        let supports_curvature = self.supports_curvature;
        let supports_id = self.supports_id;
        let supports_fields = self.supports_fields;
        let variants = self.variants.entry(features).or_insert_with(|| PipelineVariants {
            module: device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("tc_gpu_composite"),
                source: wgpu::ShaderSource::Wgsl(features.source(supports_curvature, supports_id, supports_fields).into()),
            }),
            render: [None, None],
            prepare: [None, None],
        });

        let module = &variants.module;
        let pipeline = |entry: &'static str, label: &'static str, grouped: bool| {
            let compile = {
                let (device, layout, module, compiles) = (device.clone(), layout.clone(), module.clone(), compiles.clone());
                move || {
                    #[cfg(not(target_arch = "wasm32"))]
                    let started = std::time::Instant::now();
                    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some(label),
                        layout: Some(&layout),
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: wgpu::PipelineCompilationOptions { constants: &features.constants(grouped), ..Default::default() },
                        cache: compiles.cache(),
                    });
                    #[cfg(not(target_arch = "wasm32"))]
                    log::debug!("GPU pipeline {label} compiled in {:.1} ms ({:?})", started.elapsed().as_secs_f64() * 1000.0, device.adapter_info().backend);
                    pipeline
                }
            };
            #[cfg(not(target_arch = "wasm32"))]
            if asynchronous {
                let (sender, compiled) = mpsc::sync_channel(1);
                let (device, compiles) = (device.clone(), compiles.clone());
                compiles.start();
                rayon::spawn(move || {
                    let compiled = compile_checked(&device, label, compile);
                    if compiled.is_ok() {
                        compiles.compiled();
                    }

                    // The viewport can use the pipeline while the cache snapshot is written
                    let round_finished = compiles.finish();
                    let _ = sender.send(compiled);
                    if round_finished {
                        compiles.save();
                    }
                });
                return PipelineSlot::Compiling(compiled);
            }

            // Cache a pipeline only after its validation and allocation scopes succeed
            #[cfg(not(target_arch = "wasm32"))]
            let pipeline = match compile_checked(device, label, compile) {
                Ok(pipeline) => pipeline,
                Err(error) => return PipelineSlot::Failed(error),
            };
            #[cfg(target_arch = "wasm32")]
            let pipeline = compile();
            compiles.compiled();
            PipelineSlot::Ready(pipeline)
        };

        let render = ready_slot(&mut variants.render[usize::from(grouped)], || pipeline("compose", "tc_gpu_composite", grouped), !asynchronous)?;

        // Only material anchors need the group structure in the prepare pass
        let grouped_capture = grouped && features.material_anchors;
        let prepare = match features.spatial {
            true => match ready_slot(
                &mut variants.prepare[usize::from(grouped_capture)],
                || pipeline("prepare_filter", "tc_spatial_source", grouped_capture),
                !asynchronous,
            )? {
                Some(prepare) => Some(prepare),
                None => return Ok(None),
            },
            false => None,
        };
        Ok(render.map(|render| (render, prepare)))
    }
}

/// The pipeline of `slot`, compiling it with `compile` when it has none yet (see
/// [`PipelineSlot::ready`]). A compile that ran out of GPU memory leaves the slot empty, so the
/// retry after the caller freed its cached inputs compiles again; other failures stay.
fn ready_slot(slot: &mut Option<PipelineSlot>, compile: impl FnOnce() -> PipelineSlot, wait: bool) -> Result<Option<wgpu::ComputePipeline>, String> {
    let result = slot.get_or_insert_with(compile).ready(wait);
    if result.as_ref().is_err_and(|error| crate::gpu_memory::is_out_of_memory(error)) {
        *slot = None;
    }
    result
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::{CompositePipelines, PipelineFeatures, PipelineSlot, PipelineVariants, compile_checked, compile_error, ready_slot};
    use crate::headless::Headless;

    /// A compile that ran out of GPU memory is compiled again on the next request; any other
    /// failure stays failed
    #[test]
    fn a_compile_out_of_memory_compiles_again_on_retry() {
        let oom = crate::gpu_memory::out_of_memory_error("tc_test_pipeline", "allocation failed");
        let mut slot = Some(PipelineSlot::Failed(oom));
        assert!(ready_slot(&mut slot, || PipelineSlot::Failed("not compiled: the slot holds a failure".into()), true).is_err());
        assert!(slot.is_none(), "the next request compiles again");

        let mut slot = Some(PipelineSlot::Failed("validation".into()));
        assert!(ready_slot(&mut slot, || PipelineSlot::Failed("not compiled: the slot holds a failure".into()), true).is_err());
        assert!(slot.is_some(), "a validation failure stays");
    }

    #[test]
    fn pickup_prewarm_waits_for_a_foreground_retry_after_a_prepare_oom() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let device = &gpu.device;
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor::default());
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl("@compute @workgroup_size(1) fn ready() {}".into()),
        });
        let ready = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: Some(&layout),
            module: &module,
            entry_point: Some("ready"),
            compilation_options: Default::default(),
            cache: None,
        });
        let features = PipelineFeatures { spatial: true, ..Default::default() };
        let pickup_features = features.with_brush();
        let mut pipelines = CompositePipelines::new(false, false, false);
        pipelines.composited.insert(0, (features, false));
        let oom = crate::gpu_memory::out_of_memory_error("pickup prepare", "simulated");
        pipelines.variants.insert(
            pickup_features,
            PipelineVariants { module, render: [Some(PipelineSlot::Ready(ready.clone())), None], prepare: [Some(PipelineSlot::Failed(oom)), None] },
        );
        let compiles = Default::default();

        assert!(!pipelines.prewarm_pickup(device, &layout, 0, &compiles));
        assert!(!pipelines.prewarm_pickup(device, &layout, 0, &compiles));
        let variant = pipelines.variants.get_mut(&pickup_features).unwrap();
        assert!(variant.prepare[0].is_none(), "prewarm must leave the failed prepare slot to the foreground");

        variant.prepare[0] = Some(PipelineSlot::Ready(ready));
        assert!(pipelines.prewarm_pickup(device, &layout, 0, &compiles), "prewarm can observe the foreground retry");
    }

    /// A compile that runs out of GPU memory keeps the device's error, so the renderer frees its
    /// cached inputs and retries instead of treating it as a refusal.
    #[test]
    fn a_compile_out_of_memory_stays_an_out_of_memory_error() {
        let oom = crate::gpu_memory::out_of_memory_error("tc_test_pipeline", "allocation failed");
        assert!(crate::gpu_memory::is_out_of_memory(&compile_error("tc_test_pipeline", oom)));
        let other = compile_error("tc_test_pipeline", "validation".into());
        assert!(other.contains("tc_test_pipeline") && !crate::gpu_memory::is_out_of_memory(&other));
    }

    /// A pipeline the device rejects (an entry point the module lacks) must come back from the
    /// worker-side compile as an error, even though the app's uncaptured-error handler only logs:
    /// without an error scope on the worker the slot would be Ready with an invalid pipeline.
    #[test]
    fn a_pipeline_the_device_rejects_fails_the_compile() {
        let Ok(gpu) = Headless::new() else { return };
        gpu.device.on_uncaptured_error(std::sync::Arc::new(|_| {}));
        let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tc_test_module"),
            source: wgpu::ShaderSource::Wgsl("@compute @workgroup_size(1) fn main() {}".into()),
        });
        let create = |entry: &'static str| {
            let device = gpu.device.clone();
            let module = module.clone();
            move || {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("tc_test_pipeline"),
                    layout: None,
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            }
        };

        let rejected = compile_checked(&gpu.device, "tc_test_pipeline", create("missing"));
        assert!(rejected.as_ref().is_err_and(|error| error.contains("tc_test_pipeline")), "a missing entry point must fail: {:?}", rejected.map(|_| ()));
        assert!(compile_checked(&gpu.device, "tc_test_pipeline", create("main")).is_ok(), "a valid pipeline must compile");
    }
}
