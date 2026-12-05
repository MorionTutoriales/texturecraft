use super::CountingStroke;

pub(super) struct CountingBrush(pub(super) std::sync::Arc<std::sync::atomic::AtomicUsize>, pub(super) std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl crate::brush_device::BrushDevice for CountingBrush {
    fn start(&self, _: crate::brush_device::BrushSurface) -> Result<Box<dyn crate::brush_device::DeviceStroke>, crate::gpu_failure::GpuFailure> {
        Ok(Box::new(CountingStroke { appends: self.0.clone(), reads: self.1.clone() }))
    }
}
