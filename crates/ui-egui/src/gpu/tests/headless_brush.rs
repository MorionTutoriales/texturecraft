use super::{DeviceStroke, Headless, Mutex, brush_device};

pub(super) struct HeadlessBrush(pub(super) Mutex<Headless>);

impl brush_device::BrushDevice for HeadlessBrush {
    fn start(&self, surface: brush_device::BrushSurface) -> Result<Box<dyn brush_device::DeviceStroke>, texturecraft_engine::gpu_failure::GpuFailure> {
        let Headless { renderer, device, queue, .. } = &mut *self.0.lock().unwrap();
        DeviceStroke::start(renderer, device, queue, surface, None)
    }
}
