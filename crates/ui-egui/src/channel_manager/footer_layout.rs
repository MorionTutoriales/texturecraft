use std::sync::Arc;

use egui::{FontId, Galley, Rect, Sense, Ui, pos2, vec2};
use egui_phosphor::regular as icon;

use super::{BUTTON_GAP, BUTTON_SIZE, CHECK_SIZE, CHECK_TO_LABEL, EDGE_AIR, LEGEND_GAP, LEGEND_GLYPH_TO_TEXT, SMALL_TEXT_SIZE, TEXT_SIZE};
use crate::i18n::tr;
use crate::theme::Tokens;

/// The measured footer, used for both painting and reserving space below the channel list
pub(super) struct FooterLayout {
    pub(super) checkbox_label: &'static str,
    checkbox_text: Arc<Galley>,
    legend_label: &'static str,
    legend_glyph: Arc<Galley>,
    legend_text: Arc<Galley>,
    first_row_height: f32,
    legend_row_height: f32,
    buttons_row_height: f32,
    button_gap: f32,
    button_width: f32,
}

impl FooterLayout {
    pub(super) fn new(ui: &Ui, tokens: &Tokens) -> Self {
        let content_width = (ui.available_width() - 2.0 * EDGE_AIR).max(0.0);
        let checkbox_label = tr("Apply to all Texture Sets");
        let checkbox_text =
            ui.painter().layout(checkbox_label.into(), FontId::proportional(TEXT_SIZE), tokens.text, (content_width - CHECK_SIZE - CHECK_TO_LABEL).max(0.0));
        let legend_label = tr("Not used by the shader");
        let legend_font = FontId::proportional(SMALL_TEXT_SIZE);
        let legend_glyph = ui.painter().layout_no_wrap(icon::PROHIBIT.into(), legend_font.clone(), tokens.text_dim);
        let legend_text_offset = legend_glyph.size().x + LEGEND_GLYPH_TO_TEXT;
        let legend_text = ui.painter().layout(legend_label.into(), legend_font, tokens.text_dim, (content_width - legend_text_offset).max(0.0));

        let left_width = CHECK_SIZE + CHECK_TO_LABEL + checkbox_text.size().x + LEGEND_GAP + legend_text_offset + legend_text.size().x;
        let checkbox_height = BUTTON_SIZE.y.max(checkbox_text.size().y);
        let legend_height = legend_glyph.size().y.max(legend_text.size().y);
        let (first_row_height, legend_row_height) = if left_width > content_width {
            (checkbox_height, BUTTON_GAP + BUTTON_SIZE.y.max(legend_height))
        } else {
            (checkbox_height.max(legend_height), 0.0)
        };
        let buttons_row_height = if left_width + 2.0 * (BUTTON_SIZE.x + BUTTON_GAP) > content_width { BUTTON_GAP + BUTTON_SIZE.y } else { 0.0 };
        let button_gap = BUTTON_GAP.min(content_width);
        let button_width = BUTTON_SIZE.x.min((content_width - button_gap) / 2.0);

        Self {
            checkbox_label,
            checkbox_text,
            legend_label,
            legend_glyph,
            legend_text,
            first_row_height,
            legend_row_height,
            buttons_row_height,
            button_gap,
            button_width,
        }
    }

    pub(super) fn height(&self) -> f32 {
        self.first_row_height + self.legend_row_height + self.buttons_row_height
    }

    pub(super) fn checkbox_rects(&self, row: Rect) -> (Rect, Rect) {
        let left = row.left() + EDGE_AIR;
        let hit = Rect::from_min_size(pos2(left, row.top()), vec2(CHECK_SIZE + CHECK_TO_LABEL + self.checkbox_text.size().x, self.first_row_height));
        let check = Rect::from_center_size(pos2(left + CHECK_SIZE / 2.0, hit.center().y), vec2(CHECK_SIZE, CHECK_SIZE));
        (check, hit)
    }

    pub(super) fn paint_labels(self, ui: &Ui, tokens: &Tokens, row: Rect, check: Rect, hit: Rect) -> (Rect, Rect) {
        let paint = |left, center, galley: Arc<Galley>, color| {
            ui.painter().galley(pos2(left, center - galley.size().y / 2.0), galley, color);
        };
        paint(check.right() + CHECK_TO_LABEL, hit.center().y, self.checkbox_text, tokens.text);

        let (legend_left, legend_center_y) = if self.legend_row_height > 0.0 {
            (check.left(), hit.bottom() + (BUTTON_GAP + self.legend_row_height) / 2.0)
        } else {
            (hit.right() + LEGEND_GAP, hit.center().y)
        };
        let legend_offset = self.legend_glyph.size().x + LEGEND_GLYPH_TO_TEXT;
        let legend_height = self.legend_glyph.size().y.max(self.legend_text.size().y);
        let legend_rect =
            Rect::from_min_size(pos2(legend_left, legend_center_y - legend_height / 2.0), vec2(legend_offset + self.legend_text.size().x, legend_height));
        ui.interact(legend_rect, ui.scope_id().with("legend"), Sense::hover())
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, self.legend_label));
        paint(legend_left, legend_center_y, self.legend_glyph, tokens.text_dim);
        paint(legend_left + legend_offset, legend_center_y, self.legend_text, tokens.text_dim);

        let apply = Rect::from_min_size(pos2(row.right() - EDGE_AIR - self.button_width, row.bottom() - BUTTON_SIZE.y), vec2(self.button_width, BUTTON_SIZE.y));
        let cancel = apply.translate(vec2(-(self.button_width + self.button_gap), 0.0));
        (apply, cancel)
    }
}
