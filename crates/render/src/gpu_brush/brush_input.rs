use super::ImageRes;
use super::{Arc, BrushSettings, Bvh, EyeDepth, Mesh, Stencil, TileImage, UvGBuffer};

pub struct BrushInput {
    pub mesh: Arc<Mesh>,
    pub bvh: Arc<Bvh>,
    pub uv: Arc<UvGBuffer>,
    pub material: usize,
    pub depth: Option<Arc<EyeDepth>>,
    pub settings: BrushSettings,
    pub alpha_image: Option<Arc<ImageRes>>,
    pub stencil: Option<Stencil>,
    pub limit: Option<(TileImage, bool)>,
}
