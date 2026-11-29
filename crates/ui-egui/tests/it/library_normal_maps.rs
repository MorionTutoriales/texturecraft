//! Library normal maps in the Assets panel: a click or a drop on the 3D view places one as a decal on the Normal channel

use egui::{Event, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_engine::core::Channel;
use texturecraft_engine::geom::glam::Vec2;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::shelf::{Asset, ShelfDrag};

/// The Textures type's place in the shelf's type row
const TEXTURES_TYPE: usize = 6;
/// Distance between the view points searched for a set or the background
const SEARCH_STEP: f32 = 8.0;

/// The sample project (Ball = set 0, Base = set 1) with the Ball selected, the shelf searching `filter` among the textures
fn shelf_searching(filter: &str) -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.state_mut().ui.shelf_tab = TEXTURES_TYPE;
    harness.state_mut().ui.shelf_filter = filter.into();
    harness.run_steps(4);
    harness
}

/// The first point of the 3D view showing texture set `set`, or the background when `None`
fn point_over(harness: &Harness<'_, TextureCraftApp>, set: Option<usize>) -> Pos2 {
    let app = harness.state();
    let rect = app.viewport_rect;
    let steps = |length: f32| (1..(length / SEARCH_STEP) as usize).map(|step| step as f32 * SEARCH_STEP);

    steps(rect.height())
        .flat_map(|y| steps(rect.width()).map(move |x| (x, y)))
        .find(|&(x, y)| app.session.texture_set_at(Vec2::new(x, y), app.session.viewport) == set)
        .map(|(x, y)| rect.min + egui::vec2(x, y))
        .unwrap()
}

/// Drop the library normal map `id` at `position`, as a drag from the shelf ends there
fn drop_normal_map(harness: &mut Harness<'_, TextureCraftApp>, id: &'static str, position: Pos2) {
    egui::DragAndDrop::set_payload(&harness.ctx, ShelfDrag { asset: Asset::NormalMap(id), label: "Dragged".into(), thumb: None });
    harness.hover_at(position);
    harness.run_steps(2);

    harness.event(Event::PointerButton { pos: position, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    harness.run_steps(2);
}

/// Top-level layer count of each texture set
fn stack_sizes(harness: &Harness<'_, TextureCraftApp>) -> Vec<usize> {
    harness.state().session.doc.project.texture_sets.iter().map(|set| set.stack.len()).collect()
}

/// The channels the selected layer fills
fn filled_channels(harness: &Harness<'_, TextureCraftApp>) -> Vec<Channel> {
    let session = &harness.state().session;
    let layer = session.selected_layer().and_then(|id| session.doc.project.layer(id).ok()).unwrap();
    layer.channels.keys().copied().collect()
}

#[test]
fn a_click_on_a_library_normal_map_places_it_on_the_normal_channel() {
    let mut harness = shelf_searching("Washer rivet");
    let before = stack_sizes(&harness);

    harness.get_by_label("Washer rivet").click();
    harness.run_steps(3);

    assert_eq!(stack_sizes(&harness), vec![before[0] + 1, before[1]]);
    assert_eq!(filled_channels(&harness), [Channel::Normal]);
}

#[test]
fn a_library_normal_map_dropped_on_another_set_is_placed_there_without_asking() {
    let mut harness = shelf_searching("");
    let before = stack_sizes(&harness);

    let base = point_over(&harness, Some(1));
    drop_normal_map(&mut harness, "capsule", base);

    assert_eq!(harness.state().session.ts(), 1, "the set under the drop point is selected");
    assert_eq!(stack_sizes(&harness), vec![before[0], before[1] + 1]);
    assert_eq!(filled_channels(&harness), [Channel::Normal]);
}

#[test]
fn a_library_normal_map_dropped_on_the_background_changes_nothing() {
    let mut harness = shelf_searching("");
    let (stacks, history) = (stack_sizes(&harness), harness.state().session.history_labels().len());

    let background = point_over(&harness, None);
    drop_normal_map(&mut harness, "capsule", background);

    assert_eq!(stack_sizes(&harness), stacks);
    assert_eq!(harness.state().session.history_labels().len(), history);
}
