use super::{Arc, ENTRY_WORDS, ProjectorDepth, RawPlane, Vec2};

/// One projector depth grid as the shader reads it: its plane (per cell, row by row from the
/// lower corner: the nearest surface's nearness and its slope across and up) and the numbers
/// `ProjectorDepth::cover` reads it with.
#[derive(Clone, Debug)]
pub(crate) struct DepthGrid {
    pub(crate) plane: RawPlane,
    pub(super) origin: Vec2,
    pub(super) cell: Vec2,
    pub(super) side: u32,
    pub(super) unit: f32,
    pub(super) bias: f32,
    pub(super) max_slope_bias: f32,
    pub(super) fade: f32,
}

impl DepthGrid {
    pub(super) fn of(depth: &ProjectorDepth) -> Self {
        let grid = depth.grid();
        let side = grid.grid_side as u32;
        let texels: Vec<f32> = grid.front.iter().flatten().copied().collect();
        Self {
            plane: RawPlane { size: [side * 3, side], texels: Arc::new(texels) },
            origin: grid.origin,
            cell: grid.cell,
            side,
            unit: grid.nearness_unit,
            bias: grid.bias,
            max_slope_bias: grid.max_slope_bias,
            fade: grid.fade,
        }
    }

    /// The grid's directory entry with its plane at atlas descriptor `plane`
    /// (composite_projection.wgsl `p1_depth_cover`).
    pub(crate) fn entry(&self, plane: u32) -> [u32; ENTRY_WORDS] {
        [
            plane,
            self.origin.x.to_bits(),
            self.origin.y.to_bits(),
            self.cell.x.to_bits(),
            self.cell.y.to_bits(),
            self.side,
            self.unit.to_bits(),
            self.bias.to_bits(),
            self.max_slope_bias.to_bits(),
            self.fade.to_bits(),
        ]
    }
}
