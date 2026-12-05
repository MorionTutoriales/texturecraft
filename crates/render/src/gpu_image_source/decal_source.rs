use super::Decal;

#[derive(Debug, PartialEq)]
pub(super) struct DecalSource {
    pub(super) frame: Decal,
    pub(super) alpha_images: Vec<u32>,
}
