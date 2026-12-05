use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use texturecraft_engine::compose::{DisplayKind, ThumbImage, ThumbOutput};
use texturecraft_engine::composite_device::{CompositeDevice, CompositeJob};
use texturecraft_engine::gpu_failure::GpuFailure;
use texturecraft_render::gpu_memory::GpuMemoryBudget;
use texturecraft_render::gpu_preview::{PreparedPreview, PreviewCompositor, PreviewFailure, PreviewInputs, PreviewResult, run_until_ready};

use super::{egui_wgpu, wgpu};

/// The viewport's device compositing shelf and orb previews, layer thumbnails and the material
/// overview with a renderer of their own. Each preview compiles its program before taking the
/// compositor, and the compositor compiles new pipelines on worker threads: a worker holds the
/// lock only while it composites.
pub(super) struct PreviewCompositeDevice {
    pub(super) render_state: egui_wgpu::RenderState,
    pub(super) compositor: Mutex<PreviewCompositor>,
    /// The GPU memory budget setting in megabytes (0: automatic), which caps the preview
    /// renderer's cached inputs as it caps the viewport's
    memory_budget_mb: Arc<AtomicU32>,
}

impl PreviewCompositeDevice {
    pub(super) fn new(render_state: egui_wgpu::RenderState, memory_budget_mb: Arc<AtomicU32>) -> PreviewCompositeDevice {
        PreviewCompositeDevice { render_state, compositor: Mutex::new(PreviewCompositor::asynchronous()), memory_budget_mb }
    }

    /// Apply the current budget setting before a preview composites
    fn follow_budget(&self) {
        let budget = GpuMemoryBudget::from_megabytes(self.memory_budget_mb.load(Ordering::Relaxed));
        self.compositor.lock().unwrap_or_else(PoisonError::into_inner).set_memory_budget(budget);
    }
}

impl CompositeDevice for PreviewCompositeDevice {
    fn display_maps(&self, job: &CompositeJob, kinds: &[DisplayKind]) -> Result<texturecraft_engine::composite_device::DisplayMaps, GpuFailure> {
        self.follow_budget();
        display_maps(&self.compositor, (&self.render_state.device, &self.render_state.queue), job, kinds)
    }

    fn thumbnail(&self, job: &CompositeJob, output: ThumbOutput) -> Result<ThumbImage, GpuFailure> {
        self.follow_budget();
        thumbnail(&self.compositor, (&self.render_state.device, &self.render_state.queue), job, output)
    }
}

fn inputs<'a>(job: &CompositeJob<'a>) -> PreviewInputs<'a> {
    let CompositeJob { project, ts, pixels, mesh, gbuf, baked, images, shift, padding, cancel: _ } = *job;
    PreviewInputs { project, ts, pixels, mesh, gbuf, baked, images, shift, padding }
}

fn failure(failure: PreviewFailure) -> GpuFailure {
    match failure {
        PreviewFailure::Refused(reason) => GpuFailure::Refused(reason),
        PreviewFailure::Device(error) => GpuFailure::Device(error),
        PreviewFailure::Cancelled => GpuFailure::Device("the preview was cancelled".into()),
    }
}

/// Run `prepared` on `compositor`, locking it only for each composite, until `job` is cancelled
fn run(
    compositor: &Mutex<PreviewCompositor>,
    (device, queue): (&wgpu::Device, &wgpu::Queue),
    job: &CompositeJob,
    prepared: &PreparedPreview,
) -> Result<PreviewResult, GpuFailure> {
    run_until_ready(prepared, job.cancel, |prepared| compositor.lock().unwrap_or_else(PoisonError::into_inner).run(device, queue, prepared)).map_err(failure)
}

/// [`CompositeDevice::display_maps`] on `compositor`
pub(super) fn display_maps(
    compositor: &Mutex<PreviewCompositor>,
    gpu: (&wgpu::Device, &wgpu::Queue),
    job: &CompositeJob,
    kinds: &[DisplayKind],
) -> Result<texturecraft_engine::composite_device::DisplayMaps, GpuFailure> {
    let prepared = PreparedPreview::maps(&inputs(job), kinds).map_err(failure)?;
    match run(compositor, gpu, job, &prepared)? {
        PreviewResult::Maps(maps) => Ok(maps),
        PreviewResult::Thumbnail(..) => Err(GpuFailure::Refused("the preview is not display maps".into())),
    }
}

/// [`CompositeDevice::thumbnail`] on `compositor`
pub(super) fn thumbnail(
    compositor: &Mutex<PreviewCompositor>,
    gpu: (&wgpu::Device, &wgpu::Queue),
    job: &CompositeJob,
    output: ThumbOutput,
) -> Result<ThumbImage, GpuFailure> {
    let prepared = PreparedPreview::thumbnail(&inputs(job), output).map_err(failure)?;
    match run(compositor, gpu, job, &prepared)? {
        PreviewResult::Thumbnail(width, height, rgba) => Ok(ThumbImage { width, height, rgba }),
        PreviewResult::Maps(_) => Err(GpuFailure::Refused("the preview is not a thumbnail".into())),
    }
}
