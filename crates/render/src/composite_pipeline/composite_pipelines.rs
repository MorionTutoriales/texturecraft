use std::collections::BTreeMap;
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
        Ok(result) => result.map_err(|error| format!("GPU pipeline {label} failed to compile: {error}")),
        Err(panic) => {
            let message = panic.downcast_ref::<String>().cloned().or_else(|| panic.downcast_ref::<&str>().map(|text| text.to_string()));
            Err(format!("GPU pipeline {label} failed to compile: {}", message.unwrap_or_default()))
        }
    }
}

impl CompositePipelines {
    pub(in crate::gpu_composite) fn new(supports_curvature: bool, supports_id: bool, supports_fields: bool) -> Self {
        Self { supports_curvature, supports_id, supports_fields, variants: BTreeMap::new() }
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
        let features = PipelineFeatures::of(program);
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

            let pipeline = compile();
            compiles.compiled();
            PipelineSlot::Ready(pipeline)
        };

        let grouped = program.groups.depth != 0;
        let render = variants.render[usize::from(grouped)].get_or_insert_with(|| pipeline("compose", "tc_gpu_composite", grouped)).ready(!asynchronous)?;

        // Only material anchors need the group structure in the prepare pass
        let grouped_capture = grouped && features.material_anchors;
        let prepare = match features.spatial {
            true => match variants.prepare[usize::from(grouped_capture)]
                .get_or_insert_with(|| pipeline("prepare_filter", "tc_spatial_source", grouped_capture))
                .ready(!asynchronous)?
            {
                Some(prepare) => Some(prepare),
                None => return Ok(None),
            },
            false => None,
        };
        Ok(render.map(|render| (render, prepare)))
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use super::compile_checked;
    use crate::headless::Headless;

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
