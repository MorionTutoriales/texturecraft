/// One pixel of a rendered map
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormalMapTexel {
    /// Unit tangent-space normal, OpenGL (+Y up the image)
    pub normal: [f32; 3],
    /// How much of the pixel the shape covers, 0..1: the map's opacity there
    pub coverage: f32,
}
