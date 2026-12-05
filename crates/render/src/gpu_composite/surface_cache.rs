use super::{UvGBuffer, Weak};

pub(super) struct SurfaceCache {
    pub(super) gbuf: Weak<UvGBuffer>,
    pub(super) view: wgpu::TextureView,
    pub(super) vertices: Option<wgpu::Buffer>,
}
