use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Counts one cache buffer until its last CPU owner and tracked GPU submission release it.
pub(super) struct CacheBufferCharge {
    pub(super) total: Arc<AtomicU64>,
    bytes: u64,
}

impl CacheBufferCharge {
    pub(super) fn new(total: &Arc<AtomicU64>, bytes: u64) -> Arc<Self> {
        total.fetch_add(bytes, Ordering::Relaxed);
        Arc::new(Self { total: total.clone(), bytes })
    }
}

impl Drop for CacheBufferCharge {
    fn drop(&mut self) {
        self.total.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}
