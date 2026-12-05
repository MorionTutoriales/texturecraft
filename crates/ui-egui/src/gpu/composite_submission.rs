use std::sync::{Arc, atomic::AtomicBool};

use texturecraft_render::gpu_composite::CompositeProgram;

/// A queued texture-set composite and its feedback to the UI planner.
pub(super) struct CompositeSubmission {
    pub(super) ts: usize,
    pub(super) program: CompositeProgram,
    pub(super) failed: Arc<AtomicBool>,
    pub(super) pending: Arc<AtomicBool>,
    pub(super) underlay_drawn: Option<Arc<AtomicBool>>,
}
