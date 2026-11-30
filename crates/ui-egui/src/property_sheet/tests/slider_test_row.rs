use egui::{Color32, Ui};

use super::{PANEL_WIDTH, swatch};
use crate::property_sheet::{PropertySheet, StackSlider};
use crate::theme::Tokens;

#[derive(Clone, Copy, Debug)]
pub(super) enum SliderTestRow {
    Signed,
    RelativeAngle,
    Factor,
    Captioned,
    HugeRange,
}

impl SliderTestRow {
    /// Draws one slider in isolation so other rows cannot keep its value column wide.
    pub(super) fn show(ui: &mut Ui, (row, value): &mut (Self, f32)) {
        let panel = Tokens::get(ui.ctx()).panel;
        egui::Frame::NONE.fill(panel).show(ui, |ui| {
            ui.set_width(PANEL_WIDTH);
            PropertySheet::show(ui, "value row", |sheet| match row {
                Self::Signed => {
                    sheet.signed_slider("Value", value, -1.0..=1.0, 2);
                }
                Self::RelativeAngle => {
                    sheet.relative_angle("Value", value, -180.0..=180.0);
                }
                Self::Factor => {
                    sheet.factor_slider("Value", value, 4.0, 0.0..=2000.0);
                }
                Self::Captioned => {
                    sheet.picture_sliders(&swatch(Color32::from_gray(128)), &mut [StackSlider::whole("Value", value, -1000.0..=1000.0)]);
                }
                Self::HugeRange => {
                    sheet.slider("Value", value, 0.0..=f32::MAX, 2);
                }
            });
        });
    }
}
