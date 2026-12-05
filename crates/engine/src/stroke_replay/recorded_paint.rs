use super::{PaintPlacement, ReplayScene, ReplayVisibility};
use crate::{EngineError, Result, uv_stroke_state::UvStrokeState};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::Ordering::Relaxed},
};
use texturecraft_bake::Progress;
use texturecraft_compose::{MaskGray, PaintTarget, PixelStore};
use texturecraft_core::Channel;
use texturecraft_geom::{UvGBuffer, glam::Vec2};
use texturecraft_paint::{BrushSettings, CommitSource, RasterCtx, Shape, Staging, StrokeCanvas, commit_layer, commit_mask, rasterize, rasterize_uv};

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RecordedPaint {
    pub(crate) settings: Arc<BrushSettings>,
    #[serde(flatten)]
    pub(crate) placement: PaintPlacement,
    pub(crate) values: BTreeMap<Channel, [f32; 3]>,
    pub(crate) mask_value: f32,
    pub(crate) erase: bool,
}

impl RecordedPaint {
    pub(super) fn valid(&self) -> bool {
        self.placement.valid()
            && self.settings.alpha_image.is_none()
            && !self.settings.symmetry.any()
            && *self.settings == self.settings.sanitized()
            && (0.0..=1.0).contains(&self.mask_value)
            && self.values.values().flatten().all(|component| component.is_finite())
    }

    pub(super) fn replay(
        &self,
        target: PaintTarget,
        pixels: &mut PixelStore,
        gbuf: &UvGBuffer,
        scene: &ReplayScene<'_>,
        visibility: &mut Option<ReplayVisibility>,
        progress: &Progress,
    ) -> Result<()> {
        let size = (gbuf.width, gbuf.height);
        let mut canvas = StrokeCanvas::new(size.0, size.1).with_stamp_blending(self.settings.stamp_blending);
        let library = self.settings.library_alpha_image();
        let shape = Shape::new(self.settings.alpha, None, library.as_deref(), self.settings.alpha_params);
        match &self.placement {
            PaintPlacement::Uv { dabs: Some(dabs), .. } => {
                for dab in dabs {
                    if progress.cancel.load(Relaxed) {
                        break;
                    }

                    rasterize_uv(&mut canvas, gbuf, shape, &[dab.stamp()]);
                }
            }
            PaintPlacement::Uv { samples, .. } => {
                let mut stroke = UvStrokeState::default();
                for &[u, v, pressure] in samples {
                    if progress.cancel.load(Relaxed) {
                        break;
                    }

                    stroke.sample(&self.settings, Vec2::new(u, v), pressure, |dabs| {
                        for dab in dabs {
                            if progress.cancel.load(Relaxed) {
                                break;
                            }

                            rasterize_uv(&mut canvas, gbuf, shape, std::slice::from_ref(dab));
                        }
                    });
                }
            }
            PaintPlacement::World { world } => {
                if visibility.as_ref().is_none_or(|cached| cached.view != world.view) {
                    // Release the old depth buffer before rendering the new view
                    let previous = visibility.take().map(|cached| (cached.view, cached.bvh));
                    let (bvh, depth) = world.view.visibility(scene.mesh, scene.bvh, previous.as_ref().map(|(view, bvh)| (view.as_ref(), bvh)))?;
                    *visibility = Some(ReplayVisibility { view: world.view.clone(), bvh, depth });
                }

                let cached = visibility.as_ref().ok_or_else(|| EngineError::Other("World paint visibility could not be recreated".into()))?;
                let context = RasterCtx {
                    mesh: scene.mesh,
                    bvh: &cached.bvh,
                    gbuf,
                    material: scene.material,
                    depth: Some(&cached.depth),
                    eye: world.view.camera.eye(),
                    backface_culling: self.settings.backface_culling,
                    angle_fade: self.settings.angle_fade,
                    shape,
                };
                for dab in &world.dabs {
                    if progress.cancel.load(Relaxed) {
                        break;
                    }

                    rasterize(&mut canvas, &context, std::slice::from_ref(dab));
                }
            }
        }
        if progress.cancel.load(Relaxed) {
            return Err(EngineError::Other("Texture set resize was cancelled".into()));
        }

        if !canvas.dirty.is_empty() {
            let mut staging = Staging::default();
            let source = CommitSource {
                alpha: &canvas.alpha,
                tiles: &canvas.dirty,
                opacity: self.settings.opacity,
                erase: self.erase,
                per_texel: None,
                carried: None,
                carried_alpha: None,
                carried_mask: None,
            };
            match target {
                PaintTarget::Layer(id) => commit_layer(pixels, id, size, &self.values, source, &mut staging),
                PaintTarget::Mask(id) => commit_mask(pixels, id, size, &MaskGray::Value(self.mask_value), source, &mut staging),
            }
        }

        Ok(())
    }
}
