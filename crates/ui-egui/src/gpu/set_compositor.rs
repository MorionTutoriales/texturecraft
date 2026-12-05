#[cfg(not(target_arch = "wasm32"))]
use super::{GpuBrushStroke, LiveBrush, LiveBrushTarget, PaintTarget};

use super::{
    Arc, AtomicBool, CompositeKey, CompositeProgram, CompositeRegion, CompositeSubmission, GPU_COMPOSITE_REFUSED, LayerId, LitEnvironment, NO_COVERED_TEXELS,
    Ordering, Session, n_, view_project,
};

#[derive(Default)]
pub(super) struct SetCompositor {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) underlay: Option<super::underlay::Underlay>,
    pub(super) current: Option<CompositeKey>,
    pub(super) stroke: Option<u64>,
    pub(super) rejected: Option<(CompositeKey, &'static str)>,
    pub(super) failed_key: Option<CompositeKey>,
    pub(super) failed: Arc<AtomicBool>,
    pub(super) reason: &'static str,
    pub(super) neutral: bool,
    pub(super) logged_status: Option<(&'static str, &'static str)>,
    /// The environment the current program lights with, when it reads it (P6's Baked Lighting
    /// Environment): a turned or changed environment compiles the program again
    pub(super) environment: Option<LitEnvironment>,
    /// The GPU reported the program's pipelines still compiling: keep the last result (no CPU
    /// fallback) and plan the program again
    pub(super) pending: Arc<AtomicBool>,
    /// The GPU reported a device error for the last composite, whose dirty tiles were already taken: the next
    /// composite redraws the whole set (no CPU fallback) so what that one missed shows with it
    pub(super) missed: Arc<AtomicBool>,
    /// Whether the renderer has drawn the current hybrid material.
    pub(super) underlay_drawn: Option<Arc<AtomicBool>>,
}

impl SetCompositor {
    pub(super) fn submission(&self, ts: usize, program: CompositeProgram) -> CompositeSubmission {
        CompositeSubmission {
            ts,
            program,
            failed: self.failed.clone(),
            pending: self.pending.clone(),
            missed: self.missed.clone(),
            underlay_drawn: self.underlay_drawn.clone(),
            written: Default::default(),
        }
    }

    pub(super) fn uses_gpu(&self) -> bool {
        self.current.is_some() && !self.failed.load(Ordering::Acquire)
    }

    /// Stop preparing the CPU material under a paint layer: this set does not composite on the GPU, so nothing reads it
    fn drop_underlay(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.underlay = None;
        }
    }

    pub(super) fn uses_underlay(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.underlay.is_some() && self.uses_gpu()
        }

        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    pub(super) fn plan(
        &mut self,
        session: &Session,
        ts: usize,
        shift: u32,
        global_reason: &'static str,
        mask: Option<LayerId>,
        underlay_budget: u64,
    ) -> Result<Option<CompositeProgram>, &'static str> {
        let cache = session.caches.get(ts).ok_or(n_("The texture set is missing."))?;
        let key = CompositeKey { mesh: session.mesh_id, revision: cache.material_revision, size: cache.size, shift };
        if self.failed.load(Ordering::Acquire) {
            self.failed_key = self.current;
            self.failed = Arc::default();
            self.stroke = None;
        }
        if !global_reason.is_empty() {
            self.drop_underlay();
            return Err(global_reason);
        }

        if self.failed_key == Some(key) {
            self.drop_underlay();
            return Err(GPU_COMPOSITE_REFUSED);
        }

        if mask.is_none() && cache.dilation.needs_seam_padding() {
            let reason = n_("Padding across UV seams uses CPU compositing.");
            self.rejected = Some((key, reason));
            self.drop_underlay();
            return Err(reason);
        }

        let edits_view = !session.quick_mask.editing && mask.is_none_or(|id| session.stroke_mask_owner() == Some(session.doc.project.mask_owner(id)));
        let padding = mask.is_none().then(|| cache.dilation.mixed_coverage()).flatten();
        let uncovered = mask.is_none() && !cache.dilation.fully_covered() && padding.is_none();

        // A set fed by another set's stroke that is rejected for its material or coverage shows the stroke on release
        let fed = session.stroke_texture_set() != Some(ts);
        let fed_rejected = fed && (uncovered || self.rejected.is_some_and(|(rejected, _)| rejected == key));
        let stroke = session.pending_display_stroke(ts).filter(|_| edits_view && !fed_rejected);
        if edits_view && session.stroke_texture_set() == Some(ts) && stroke.is_none() {
            return Err(n_("This painting tool uses CPU compositing."));
        }

        if uncovered {
            self.drop_underlay();
            return Err(NO_COVERED_TEXELS);
        }

        let stroke_id = stroke.map(|(id, _)| id);
        #[cfg(not(target_arch = "wasm32"))]
        let underlay_layer = if mask.is_none()
            && ts == session.ts()
            && session.solo.is_none()
            && underlay_budget > 0
            && (self.current != Some(key) || self.underlay.is_some())
        {
            session.selected_layer().and_then(|id| {
                let project = &session.doc.project;
                let stack = &project.texture_sets.get(ts)?.stack;
                let index = stack.iter().position(|layer| *layer == id)?;
                let layer = project.content_layer(id)?;
                if index == 0 || !matches!(layer.kind, texturecraft_engine::core::LayerKind::Paint) {
                    return None;
                }

                let lower = project.render_tree(&stack[..index]);
                let owner = session.stroke_paint_owner().unwrap_or(layer.id);
                (!lower.contains(&owner)).then_some((id, index))
            })
        } else {
            None
        };
        #[cfg(not(target_arch = "wasm32"))]
        let same_underlay = {
            let selected = underlay_layer.map(|(layer, _)| layer);
            let same_selection = self.underlay.as_ref().is_none_or(|underlay| underlay.matches_selection(session, selected));
            if !same_selection {
                self.underlay = None;
            }
            same_selection && self.underlay.as_ref().is_none_or(|underlay| underlay.matches_environment(session))
        };
        #[cfg(target_arch = "wasm32")]
        let same_underlay = {
            let _ = underlay_budget;
            true
        };

        // A program lit by the environment is current only while the environment stays as it was
        let waited = self.pending.swap(false, Ordering::AcqRel);
        let underlay_drawn = self.underlay_drawn.as_ref().is_none_or(|drawn| drawn.load(Ordering::Acquire));

        // If the frame was dropped before drawing, its acknowledgement has only this owner
        let dropped = self.underlay_drawn.as_ref().is_some_and(|drawn| Arc::strong_count(drawn) == 1 && !drawn.load(Ordering::Acquire));
        let current = self.current == Some(key) && !waited && !dropped && same_underlay && self.environment.as_ref().is_none_or(|lit| lit.matches(session));
        let unchanged_stroke = self.stroke == stroke_id;
        if current && unchanged_stroke && stroke.is_none_or(|(_, tiles)| tiles.is_empty()) {
            return Ok(None);
        }

        // A composite that failed on the device left its tiles off the display texture
        let missed = self.missed.swap(false, Ordering::AcqRel);
        let rejected = self.rejected.filter(|(rejected, _)| *rejected == key).map(|(_, reason)| reason);
        #[cfg(not(target_arch = "wasm32"))]
        let can_try_underlay = underlay_layer.is_some();
        #[cfg(target_arch = "wasm32")]
        let can_try_underlay = false;
        if stroke.is_none()
            && !can_try_underlay
            && let Some(reason) = rejected
        {
            return Err(reason);
        }

        let changed_tiles = if current
            && !missed
            && underlay_drawn
            && (unchanged_stroke || self.stroke.is_none())
            && let Some((_, tiles)) = stroke
        {
            Some(tiles)
        } else if stroke.is_none()
            // Only over a preview the renderer accepted: a pending one never wrote its tiles
            && !waited
            && !missed
            && underlay_drawn
            && same_underlay
            && let Some(previous_id) = self.stroke
            && let Some(previous) = self.current.filter(|old| old.mesh == key.mesh && old.size == key.size && old.shift == key.shift)
        {
            session.finished_display_stroke(ts, previous_id, previous.revision)
        } else {
            None
        };
        let region = changed_tiles
            .and_then(|tiles| CompositeRegion::from_tiles(tiles.iter().copied()))
            .map(|r| if padding.is_some() { r.expanded(texturecraft_engine::texel::TILE) } else { r });
        if changed_tiles.is_some() && region.is_none() {
            self.current = Some(key);
            self.stroke = stroke_id;
            return Ok(None);
        }

        let preview = stroke.and_then(|_| {
            // Neighbourhood stages can sample uncommitted sparse dabs beyond the output region
            let project = &session.doc.project;
            let anchors = project
                .texture_sets
                .get(ts)
                .is_some_and(|set| project.render_tree(&set.stack).iter().any(|layer| project.layers.get(layer).is_some_and(|layer| layer.reads_anchor())));
            let bounds = if session.device_stroke().is_none() && (anchors || texturecraft_engine::compose::stack_reads_neighbours(project, ts)) {
                None
            } else {
                region.map(|r| r.expanded(texturecraft_engine::texel::TILE).bounds())
            };
            session.display_stroke_pixels(ts, bounds)
        });
        let pixels = preview.as_ref().unwrap_or(&session.doc.pixels);
        // The stroke's coverage serves every set it feeds, in the same texels
        #[cfg(not(target_arch = "wasm32"))]
        let brush = if let Some(brush) = session.device_stroke().filter(|_| stroke.is_some()) {
            let coverage = brush.stroke.as_any().downcast_ref::<GpuBrushStroke>().ok_or(n_("This painting tool uses CPU compositing."))?;
            let target = match brush.target {
                PaintTarget::Layer(layer) if brush.erase => {
                    // The channels the commit erases; their values are unused
                    let channels = texturecraft_engine::paint::commit::commit_channels(&session.doc.pixels, layer, brush.values, true);
                    LiveBrushTarget::Layer { layer, values: channels.into_iter().map(|channel| (channel, [0.0; 3])).collect() }
                }
                PaintTarget::Layer(layer) => LiveBrushTarget::Layer { layer, values: brush.values.clone() },
                // A clone or smudge paints its carried values, not the tool's mask image
                PaintTarget::Mask(effect) => {
                    let image = brush.mask_image.filter(|_| !brush.pickup).map(str::to_owned);
                    LiveBrushTarget::Mask { effect, value: brush.mask_value, image }
                }
            };
            let carried = coverage.carried();
            if brush.pickup && carried.is_none() {
                return Err(n_("This painting tool uses CPU compositing."));
            }

            Some(LiveBrush { target, opacity: brush.opacity, erase: brush.erase, alpha: coverage.view(), stencil: coverage.stencil(), carried })
        } else {
            None
        };
        #[cfg(target_arch = "wasm32")]
        let brush = None;
        let project = view_project(session, mask.is_some());
        let program = match mask {
            Some(owner) => CompositeProgram::try_compile_mask_preview(&project, pixels, ts, owner, region, brush.clone()),
            None => match rejected.filter(|_| stroke.is_none() || can_try_underlay) {
                Some(reason) => Err(reason),
                None => CompositeProgram::try_compile_with_brush(&project, pixels, ts, region, brush.clone()),
            },
        };
        let mut program = match program {
            Ok(program) => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.underlay = None;
                }
                program
            }
            Err(reason) => {
                if stroke_id.is_none() {
                    self.rejected = Some((key, reason));
                }
                #[cfg(not(target_arch = "wasm32"))]
                if let Some((layer, first)) = underlay_layer {
                    let Ok(mut suffix) = CompositeProgram::try_compile_above(&project, pixels, ts, first, region, brush) else {
                        self.drop_underlay();
                        return Err(reason);
                    };

                    let material = super::underlay::Underlay::material(&mut self.underlay, session, ts, (layer, first), key, underlay_budget).ok_or(reason)?;
                    suffix.set_material_underlay(material)?;
                    suffix
                } else {
                    self.underlay = None;
                    return Err(reason);
                }
                #[cfg(target_arch = "wasm32")]
                return Err(reason);
            }
        };
        if let Some(padding) = padding {
            program.set_coverage(padding, texturecraft_engine::session::DISPLAY_PADDING);
        }
        if let Err(reason) = program.set_surface_inputs(&session.mesh, &cache.gbuf, session.doc.baked.get(&ts)) {
            if stroke_id.is_none() {
                self.rejected = Some((key, reason));
            }
            return Err(reason);
        }

        program.set_tile_images(&session.images);
        self.environment = program.environment().map(|_| LitEnvironment::of(session));
        self.neutral = program.is_neutral();
        if !current {
            self.failed = Arc::default();
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.underlay_drawn = self.underlay.as_ref().map(|_| Arc::default());
            }
        }
        self.current = Some(key);
        self.stroke = stroke_id;
        Ok(Some(program))
    }
}
