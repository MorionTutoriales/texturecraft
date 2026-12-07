use super::{DeviceExt, Layout, Zeroable, texture};

#[derive(Clone, Debug)]
pub(crate) struct CurvatureLevels {
    pub(crate) image: wgpu::TextureView,
    pub(crate) layout: wgpu::Buffer,
}

impl CurvatureLevels {
    pub(super) fn new(device: &wgpu::Device, extent: [u32; 2], data: &Layout) -> Self {
        Self {
            image: texture(device, "tc_curvature_levels", extent),
            layout: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("tc_curvature_layout"),
                contents: bytemuck::bytes_of(data),
                usage: wgpu::BufferUsages::UNIFORM,
            }),
        }
    }

    pub(crate) fn bytes(&self) -> u64 {
        let atlas = self.image.texture();
        atlas.format().theoretical_memory_footprint(atlas.size()) + self.layout.size()
    }

    pub(crate) fn empty(device: &wgpu::Device) -> Self {
        Self::new(device, [1, 1], &Layout::zeroed())
    }
}
