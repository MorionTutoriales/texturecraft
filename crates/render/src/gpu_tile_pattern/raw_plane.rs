use super::Arc;

/// One exact-f32 plane of the atlas (P1: a projector depth grid), row by row. The atlas keeps a
/// weak pointer to `texels`, so a plane rebuilt for every program rebuilds the atlas.
#[derive(Clone, Debug)]
pub(crate) struct RawPlane {
    pub(crate) size: [u32; 2],
    pub(crate) texels: Arc<Vec<f32>>,
}
