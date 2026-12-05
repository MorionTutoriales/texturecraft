use super::{Channel, GpuStencil, LayerId, LiveBrushTarget};

/// The active stroke's GPU alpha, sampled in the corresponding paint layer or mask effect.
#[derive(Clone)]
pub struct LiveBrush {
    pub target: LiveBrushTarget,
    pub opacity: f32,
    /// The Eraser: the stroke scales the target's paint and coverage down. A layer target then
    /// lists the channels the commit erases, with unused values.
    pub erase: bool,
    pub alpha: wgpu::TextureView,
    /// Supplies opacity modulation and Base Color for a projection stroke.
    pub stencil: Option<GpuStencil>,
}

impl LiveBrush {
    pub(super) fn validate(&self, size: (u32, u32)) -> Result<(), &'static str> {
        let alpha = self.alpha.texture();
        if (alpha.width(), alpha.height()) != size || alpha.format() != wgpu::TextureFormat::R16Uint {
            return Err("The live brush alpha does not match the texture set.");
        }

        let valid = match &self.target {
            LiveBrushTarget::Layer { values, .. } => values.values().flatten().all(|v| v.is_finite()),
            LiveBrushTarget::Mask { value, .. } => value.is_finite(),
        };
        if !valid || !self.opacity.is_finite() {
            return Err("The live brush has invalid paint values.");
        }

        Ok(())
    }

    /// The live paint of `channel` on paint layer or content paint effect `id`: its value, the
    /// stroke opacity and whether it erases.
    pub(super) fn value_for_layer(&self, id: LayerId, channel: Channel) -> Option<([f32; 3], f32, bool)> {
        let LiveBrushTarget::Layer { layer, values } = &self.target else { return None };
        if *layer != id {
            return None;
        }

        values.get(&channel).map(|&value| (value, self.opacity.clamp(0.0, 1.0), self.erase))
    }
}
