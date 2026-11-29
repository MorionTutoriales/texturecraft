use egui::{
    Context, FullOutput, Id, Plugin, Ui, ViewportId, ViewportIdMap,
    cache::{CacheTrait, FramePublisher},
};

use super::sheet_measure::SheetMeasure;

/// A sheet's previous measurements survive redraws of other native windows.
#[derive(Default)]
pub(super) struct SheetMeasurements {
    by_viewport: ViewportIdMap<FramePublisher<Id, SheetMeasure>>,
}

impl SheetMeasurements {
    pub(super) fn get(&self, viewport: ViewportId, sheet: Id) -> Option<SheetMeasure> {
        self.by_viewport.get(&viewport)?.get(&sheet).copied()
    }

    pub(super) fn set(&mut self, viewport: ViewportId, sheet: Id, measure: SheetMeasure) {
        self.by_viewport.entry(viewport).or_default().set(sheet, measure);
    }
}

impl Plugin for SheetMeasurements {
    fn debug_name(&self) -> &'static str {
        "Properties sheet measurements"
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        if let Some(sheets) = self.by_viewport.get_mut(&ui.ctx().viewport_id()) {
            sheets.evict_cache();
        }
    }

    fn output_hook(&mut self, _context: &Context, output: &mut FullOutput) {
        self.by_viewport.retain(|viewport, sheets| sheets.len() > 0 && output.viewport_output.contains_key(viewport));
    }
}
