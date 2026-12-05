use super::{BakeMesh, MergedHigh};
use std::sync::{Arc, OnceLock};
use texturecraft_geom::{Bvh, Mesh};

/// The high-definition meshes and the cage; undo and redo restore them with the document
#[derive(Clone, Debug, Default)]
pub struct BakeMeshes {
    pub(crate) low_base_color: OnceLock<std::result::Result<super::MaterialColors, String>>,
    pub high: Vec<BakeMesh>,
    pub cage: Option<BakeMesh>,
    /// Every high poly appended into one mesh (rebuilt when the list changes).
    pub(crate) merged: Option<MergedHigh>,
}

impl BakeMeshes {
    /// Every high poly appended into one mesh, as bakes see it
    pub fn merged_high(&self) -> Option<&MergedHigh> {
        self.merged.as_ref()
    }

    /// Merge the high polys again; an error (and no merged mesh) when together they hold more
    /// vertices or indices than one mesh can address
    pub(crate) fn rebuild(&mut self) -> Result<(), String> {
        self.merged = None;
        if self.high.is_empty() {
            return Ok(());
        }

        let (mut mesh, mut base_color, mut file_ids) = (Mesh::default(), Vec::new(), Vec::new());
        for (file_index, source) in self.high.iter().enumerate() {
            file_ids.extend(std::iter::repeat_n(file_index as u32, source.mesh.submeshes.len()));
            mesh.try_append(&source.mesh).map_err(|e| format!("the high poly meshes together do not fit: {e}"))?;
            base_color.extend(source.base_color.iter().cloned().chain(std::iter::repeat(None)).take(source.mesh.materials.len()));
        }
        let bvh = Bvh::new(&mesh);
        self.merged = Some(MergedHigh { file_ids: Arc::new(file_ids), mesh: Arc::new(mesh), bvh: Arc::new(bvh), base_color: Arc::new(base_color) });
        Ok(())
    }
}
