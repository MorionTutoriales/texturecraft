use std::sync::Arc;

use texturecraft_geom::{Bvh, Mesh};

pub(crate) struct ReplayScene<'a> {
    pub(crate) mesh: &'a Arc<Mesh>,
    pub(crate) bvh: &'a Arc<Bvh>,
    pub(crate) material: usize,
}
