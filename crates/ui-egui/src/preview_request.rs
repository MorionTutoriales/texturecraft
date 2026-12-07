//! Shelf preview work submitted to [`crate::preview_worker::PreviewWorker`]

use std::path::Path;

use egui::ColorImage;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use texturecraft_engine::composite_device::CompositeDevice;
use texturecraft_engine::orb_preview::MaterialPreviewPixel;

use crate::mask_preview_image::mask_preview_image;
use crate::material_preview_image::material_preview_image;
use crate::orb_shape::OrbShape;
use crate::shelf_preview::ShelfPreview;

/// Largest user smart material file previewed; a bigger one keeps its plain list entry
#[cfg(not(target_arch = "wasm32"))]
const MAX_MATERIAL_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// Render `preview` at `size_px²`; the answer comes back under `key`
pub struct PreviewRequest {
    pub key: String,
    pub preview: ShelfPreview,
    pub size_px: usize,
    /// A hover preview: the worker renders the newest of these before anything else
    // The web renders each request at once, so nothing is reordered there
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub hover: bool,
}

impl PreviewRequest {
    /// Render the asset, baking the orb on first use for smart masks, generators and smart materials
    /// Unknown assets and failed bakes return None
    pub(super) fn render(
        &self,
        shape: &mut OrbShape,
        device: impl FnOnce() -> Option<Arc<dyn CompositeDevice>>,
        cancel: Option<&AtomicBool>,
    ) -> Option<ColorImage> {
        match &self.preview {
            ShelfPreview::SmartMask(id) => Some(mask_preview_image(self.size_px, &shape.get()?.mask(id, self.size_px)?)),
            ShelfPreview::Generator(kind) => Some(mask_preview_image(self.size_px, &shape.get()?.generator(*kind, self.size_px)?)),
            ShelfPreview::Curvature { mode, solo } => {
                let generator = ShelfPreview::curvature_generator(*mode, *solo);
                Some(mask_preview_image(self.size_px, &shape.get()?.generator_of(generator, self.size_px)?))
            }
            ShelfPreview::GeneratorSet { generator, images } => {
                Some(mask_preview_image(self.size_px, &shape.get()?.generator_reading(generator.as_ref().clone(), images, self.size_px)?))
            }
            ShelfPreview::Filter(id) => crate::shelf_preview::filter_image(id, self.size_px, device().as_deref(), cancel),
            ShelfPreview::SmartMaterial(id) => {
                let orb = shape.get()?;
                orb.set_composite_device(device());
                let pixels = orb.material_with_cancel(id, self.size_px, cancel);
                self.material_image(id, pixels, cancel)
            }
            ShelfPreview::UserMaterial(path) => {
                let bytes = material_file_bytes(path)?;
                let orb = shape.get()?;
                orb.set_composite_device(device());
                let pixels = orb.material_from_bytes_with_cancel(&bytes, self.size_px, cancel);
                self.material_image(&path.file_name()?.to_string_lossy(), pixels, cancel)
            }
            preview => preview.image(self.size_px),
        }
    }

    /// The picture of the orb wearing material `name`; a GPU error is reported unless the shelf closed
    fn material_image(&self, name: &str, pixels: Result<Option<Vec<Option<MaterialPreviewPixel>>>, String>, cancel: Option<&AtomicBool>) -> Option<ColorImage> {
        match pixels {
            Ok(pixels) => Some(material_preview_image(self.size_px, &pixels?)),
            Err(error) => {
                if !cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                    crate::preview_device::report_error(name, &error);
                }

                None
            }
        }
    }
}

/// The bytes of the `.tcmat` file at `path`, or None for other files, unreadable ones and ones too large to preview
#[cfg(not(target_arch = "wasm32"))]
fn material_file_bytes(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;

    if path.extension()? != texturecraft_engine::material_lib::SMART_MATERIAL_EXT {
        return None;
    }

    // Opening a FIFO blocks until a writer appears, and the worker answers its requests in order: only regular files are opened
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }

    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_MATERIAL_FILE_BYTES {
        return None;
    }

    // The limit holds even if the file grows while it is read
    let mut bytes = Vec::new();
    file.take(MAX_MATERIAL_FILE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_MATERIAL_FILE_BYTES).then_some(bytes)
}

/// The web has no library folder, so no file to read
#[cfg(target_arch = "wasm32")]
fn material_file_bytes(_: &Path) -> Option<Vec<u8>> {
    None
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn only_regular_tcmat_files_are_read() {
        let folder = std::env::temp_dir().join(format!("tc-material-bytes-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("folder.tcmat")).unwrap();
        let file = folder.join("steel.tcmat");
        std::fs::write(&file, b"contents").unwrap();
        std::fs::write(folder.join("steel.txt"), b"contents").unwrap();

        assert_eq!(material_file_bytes(&file).as_deref(), Some(&b"contents"[..]));
        assert!(material_file_bytes(&folder.join("steel.txt")).is_none(), "other extensions");
        assert!(material_file_bytes(&folder.join("folder.tcmat")).is_none(), "a folder named like a material");
        assert!(material_file_bytes(&folder.join("missing.tcmat")).is_none());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// Opening a FIFO blocks until a writer appears, which would stop every later preview request
    #[cfg(unix)]
    #[test]
    fn a_fifo_named_like_a_material_is_refused_without_opening_it() {
        let folder = std::env::temp_dir().join(format!("tc-material-fifo-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let fifo = folder.join("pipe.tcmat");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status().is_ok_and(|status| status.success());
        assert!(made, "mkfifo is available on Unix");

        let (answer, answered) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let _ = answer.send(material_file_bytes(&path));
        });
        let result = answered.recv_timeout(std::time::Duration::from_secs(10));
        assert!(matches!(result, Ok(None)), "the read returned without blocking: {result:?}");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
