use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use texturecraft_engine::brush_device::{BrushDevice, BrushSurface, DeviceStroke};

pub(super) struct BrushStartCounter(pub(super) Arc<AtomicUsize>);

impl BrushDevice for BrushStartCounter {
    fn start(&self, _: BrushSurface) -> Result<Box<dyn DeviceStroke>, String> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Err("test brush does not rasterize".into())
    }
}
