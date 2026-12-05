use super::{BrushInput, GpuBrushStroke, Renderer, Stamp, TileImage, UvStamp, brush_device, wgpu};

pub(super) struct DeviceStroke(pub(super) GpuBrushStroke);

impl DeviceStroke {
    pub(super) fn start(
        renderer: &mut Renderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: brush_device::BrushSurface,
    ) -> Result<Box<dyn brush_device::DeviceStroke>, String> {
        let brush_device::BrushSurface { mesh, bvh, uv, material, depth, settings, alpha_image, stencil, limit } = surface;
        let stroke = renderer.start_gpu_brush(device, queue, BrushInput { mesh, bvh, uv, material, depth, settings, alpha_image, stencil, limit })?;
        Ok(Box::new(Self(stroke)))
    }
}

impl brush_device::DeviceStroke for DeviceStroke {
    fn append_world(&mut self, stamps: &[Stamp]) -> Result<brush_device::BrushTiles, String> {
        self.0.append_world(stamps)
    }

    fn append_uv(&mut self, stamps: &[UvStamp]) -> Result<brush_device::BrushTiles, String> {
        self.0.append_uv(stamps)
    }

    fn read_alpha(&self, tiles: &brush_device::BrushTiles) -> Result<TileImage, String> {
        self.0.read_alpha(tiles)
    }

    fn read_projection(&self, tiles: &brush_device::BrushTiles) -> Result<brush_device::ProjectedTiles, String> {
        self.0.read_projection(tiles)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        &self.0
    }
}
