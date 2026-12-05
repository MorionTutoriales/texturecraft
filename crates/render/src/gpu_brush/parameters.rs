use super::{Pod, Zeroable};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Parameters {
    pub(super) camera: [[f32; 4]; 4],
    pub(super) eye: [f32; 4],
    pub(super) view_scale: [f32; 4],
    pub(super) mesh: [f32; 4],
    pub(super) ortho: [f32; 4],
    pub(super) shape: [f32; 4],
    pub(super) alpha_rotation: [f32; 4],
    pub(super) flags: [u32; 4],
    pub(super) stamp_blending: u32,
    pub(super) padding: [u32; 3],
}
