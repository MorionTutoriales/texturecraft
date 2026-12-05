use super::{DeviceStroke, GpuState, brush_device, egui_wgpu};

pub(super) struct ViewportBrushDevice(pub(super) egui_wgpu::RenderState);

impl brush_device::BrushDevice for ViewportBrushDevice {
    fn start(&self, surface: brush_device::BrushSurface) -> Result<Box<dyn brush_device::DeviceStroke>, String> {
        let mut renderer = self.0.renderer.write();
        let gpu = renderer.callback_resources.get_mut::<GpuState>().ok_or("GPU renderer unavailable")?;
        DeviceStroke::start(&mut gpu.renderer, &self.0.device, &self.0.queue, surface)
    }
}
