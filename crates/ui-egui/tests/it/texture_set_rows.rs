//! Picking several texture sets or UV tiles in the Texture Sets list with Ctrl and Shift, and sizing them together

use egui::{Event, Modifiers, PointerButton, Role, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use texturecraft_engine::geom::primitives;
use texturecraft_engine::{Session, execute};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;

const OBJS: &str = "v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\n\
usemtl Leather\nf 1/1 2/2 3/3\nusemtl Metal\nf 1/1 2/2 3/3\nusemtl Glass\nf 1/1 2/2 3/3\nusemtl Rubber\nf 1/1 2/2 3/3\n";

fn app_with(session: Session) -> Harness<'static, TextureCraftApp> {
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 2400.0))
        .with_pixels_per_point(1.0)
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|context| TextureCraftApp::new(context, session));
    harness.state_mut().ui.prefs.language = "en".into();
    harness.run_steps(4);
    harness.state_mut().ui.dock.focus(Panel::TextureSetSettings);
    harness.run_steps(3);
    harness
}

fn four_sets() -> Harness<'static, TextureCraftApp> {
    let session = Session::from_mesh_bytes("rows.obj", OBJS.as_bytes(), 128, "Rows").unwrap();
    assert_eq!(session.set_count(), 4);
    app_with(session)
}

fn names(harness: &Harness<'_, TextureCraftApp>) -> Vec<String> {
    harness.state().session.doc.project.texture_sets.iter().map(|set| set.name.clone()).collect()
}

/// Clicks the row `label` with `modifiers` held, aiming at its name as a person does
fn click_row(harness: &mut Harness<'_, TextureCraftApp>, label: &str, modifiers: Modifiers) {
    let rect = harness.get_by_role_and_label(Role::ListItem, label).rect();
    let at = pos2(rect.left() + rect.width() * 0.25, rect.center().y);
    harness.event(Event::ModifiersChanged(modifiers));
    harness.hover_at(at);
    for pressed in [true, false] {
        harness.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers });
        harness.run_steps(2);
    }
    harness.event(Event::ModifiersChanged(Modifiers::NONE));
    harness.run_steps(3);
}

fn selected_rows(harness: &Harness<'_, TextureCraftApp>, labels: &[String]) -> Vec<bool> {
    labels.iter().map(|label| harness.get_by_role_and_label(Role::ListItem, label).accesskit_node().is_selected() == Some(true)).collect()
}

/// Lets every queued resize finish on its worker and be applied, as the next frames would
fn finish_resizes(harness: &mut Harness<'_, TextureCraftApp>) {
    for _ in 0..12 {
        if let Some(resize) = harness.state_mut().resize.as_mut() {
            let result = resize.rx.recv_timeout(std::time::Duration::from_secs(60)).expect("resize worker did not send a result");
            let (sender, receiver) = std::sync::mpsc::channel();
            assert!(sender.send(result).is_ok(), "resize completion could not be forwarded");
            resize.rx = receiver;
        }
        harness.run_steps(2);
        if harness.state().resize.is_none() {
            return;
        }
    }

    panic!("the resizes did not finish");
}

#[test]
fn ctrl_and_shift_click_pick_several_texture_sets() {
    let mut harness = four_sets();
    let names = names(&harness);

    click_row(&mut harness, &names[0], Modifiers::NONE);
    click_row(&mut harness, &names[2], Modifiers::SHIFT);
    assert_eq!(selected_rows(&harness, &names), [true, true, true, false], "Shift picks the range from the first click");

    click_row(&mut harness, &names[3], Modifiers::COMMAND);
    click_row(&mut harness, &names[1], Modifiers::COMMAND);
    assert_eq!(selected_rows(&harness, &names), [true, false, true, true], "Ctrl adds a row and takes a picked one out");

    click_row(&mut harness, &names[1], Modifiers::NONE);
    assert_eq!(selected_rows(&harness, &names), [false, true, false, false], "a plain click ends the selection");
    assert_eq!(harness.state().session.ts(), 1);
}

#[test]
fn picking_rows_leaves_the_project_and_its_undo_history_alone() {
    let mut harness = four_sets();
    let names = names(&harness);
    let history = harness.state().session.history_labels().len();

    click_row(&mut harness, &names[0], Modifiers::NONE);
    click_row(&mut harness, &names[3], Modifiers::SHIFT);

    assert_eq!(harness.state().session.history_labels().len(), history);
}

#[test]
fn texture_set_settings_counts_the_picked_sets_and_sizes_them_together_in_one_undo_step() {
    let mut harness = four_sets();
    let names = names(&harness);
    click_row(&mut harness, &names[0], Modifiers::NONE);
    click_row(&mut harness, &names[2], Modifiers::SHIFT);
    let before = harness.state().session.undo_label().map(str::to_owned);

    assert!(harness.query_by_label_contains("3 texture sets").is_some(), "the panel says how many are picked");
    // The width and height dropdowns share the label: the first is the width
    harness.get_all_by_role_and_label(Role::ComboBox, "Size").next().expect("the size dropdowns").click();
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::ListBoxOption, "256").click();
    harness.run_steps(3);
    finish_resizes(&mut harness);

    let sizes: Vec<u32> = harness.state().session.doc.project.texture_sets.iter().map(|set| set.resolution).collect();
    assert!(sizes[..3].iter().all(|size| *size == 256), "the three picked sets grew: {sizes:?}");
    assert_eq!(sizes[3], 128, "the set outside the selection kept its size");

    execute(&mut harness.state_mut().session, "edit.undo", &json!({})).unwrap();
    let sizes: Vec<u32> = harness.state().session.doc.project.texture_sets.iter().map(|set| set.resolution).collect();
    assert!(sizes.iter().all(|size| *size == 128), "one undo took every resize back: {sizes:?}");
    assert_eq!(harness.state().session.undo_label().map(str::to_owned), before);
}

#[test]
fn shift_click_on_a_tile_row_picks_the_tiles_between_and_sizes_them_together() {
    let mut harness = app_with(Session::new_project("Tiles", primitives::udim_plane(), "builtin:udim_plane", None, 128).unwrap());
    let tiles = harness.state().session.doc.project.texture_sets[0].uv_tiles.clone();
    assert!(tiles.len() >= 2);
    let label = |tile: u32| format!("UV tile {tile}");

    click_row(&mut harness, &label(tiles[0]), Modifiers::NONE);
    click_row(&mut harness, &label(tiles[1]), Modifiers::SHIFT);
    assert!(harness.query_by_role_and_label(Role::ComboBox, "Size of 2 UV tiles").is_some(), "the panel says how many tiles are picked");

    harness.get_by_role_and_label(Role::ComboBox, "Size of 2 UV tiles").click();
    harness.run_steps(3);
    harness.get_by_role_and_label(Role::ListBoxOption, "256").click();
    harness.run_steps(3);

    let set = &harness.state().session.doc.project.texture_sets[0];
    assert_eq!((set.tile_resolution(tiles[0]), set.tile_resolution(tiles[1])), (256, 256));
    assert_eq!(harness.state().session.undo_label(), Some("UV tile resolution"));

    execute(&mut harness.state_mut().session, "edit.undo", &json!({})).unwrap();
    let set = &harness.state().session.doc.project.texture_sets[0];
    assert_eq!((set.tile_resolution(tiles[0]), set.tile_resolution(tiles[1])), (128, 128), "one undo took both back");
}
