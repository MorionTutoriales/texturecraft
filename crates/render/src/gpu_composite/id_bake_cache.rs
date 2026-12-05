use super::Weak;

pub(super) struct IdBakeCache {
    pub(super) size: [u32; 2],
    pub(super) data: Weak<Vec<f32>>,
    pub(super) view: wgpu::TextureView,
}
