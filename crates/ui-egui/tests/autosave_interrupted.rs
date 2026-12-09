//! After a run that did not quit normally, the app offers what it autosaved. This is a test binary of its own because
//! it points the process's data folder at a temporary one

#![cfg(not(target_arch = "wasm32"))]

use std::path::{Path, PathBuf};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use texturecraft_engine::autosave_cmds::record_origin;
use texturecraft_engine::geom::primitives;
use texturecraft_engine::session_marker::SessionMarker;
use texturecraft_engine::{Session, execute};
use texturecraft_ui_egui::TextureCraftApp;

fn project(name: &str) -> Session {
    Session::new_project(name, primitives::cube(1.0), "builtin:cube", None, 128).unwrap()
}

/// An app that has looked for interrupted runs, as the desktop app does at startup
fn start() -> Harness<'static, TextureCraftApp> {
    let mut harness = Harness::builder()
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, project("untitled")));
    // The buttons are found by their English names, whatever the system's language
    harness.state_mut().ui.prefs.language = "en".into();
    harness.step();
    harness.state_mut().watch_sessions();
    harness.run_steps(3);
    harness
}

fn press(harness: &mut Harness<'_, TextureCraftApp>, name: &str) {
    harness.get_by_label(name).click();
    harness.run_steps(3);
}

fn offers(harness: &Harness<'_, TextureCraftApp>, name: &str) -> bool {
    harness.query_by_label(&format!("Recover: {name}")).is_some()
}

/// The copy a run that ended unexpectedly left in `folder`
fn left_behind(folder: &Path, name: &str, run: &str) -> PathBuf {
    // Named as the app names its copies
    let copy = folder.join(format!("{name}-copy-0123456789abcdef.tcraft"));
    execute(&mut project(name), "file.saveCopy", &serde_json::json!({ "path": copy })).unwrap();
    record_origin(&copy, None, Some(run)).unwrap();
    copy
}

#[test]
fn an_interrupted_runs_copies_are_offered_until_answered() {
    let data = tempfile::tempdir().unwrap();
    texturecraft_ui_egui::set_data_root(data.path().to_path_buf());
    let folder = data.path().join("autosave");

    let crashed = SessionMarker::start(&folder).unwrap();
    let kept = left_behind(&folder, "kept", crashed.id());
    let unwanted = left_behind(&folder, "unwanted", crashed.id());
    drop(crashed);
    let quit = SessionMarker::start(&folder).unwrap();
    left_behind(&folder, "quit", quit.id());
    quit.retire().unwrap();

    let mut first = start();
    assert!(offers(&first, "kept") && offers(&first, "unwanted"));
    assert!(!offers(&first, "quit"), "a run that quit normally left nothing to recover");
    // With no widget holding the keyboard, Escape still closes the dialog, even when a shortcut binds it
    first.state_mut().ui.keymap.insert("ui.hideUi".into(), "Escape".into());
    first.run_steps(2);
    let focused = first.ctx.memory(|memory| memory.focused());
    first.ctx.memory_mut(|memory| memory.surrender_focus(focused.expect("the dialog took the keyboard")));
    first.run_steps(2);
    first.key_press(egui::Key::Escape);
    first.run_steps(3);
    assert!(!offers(&first, "kept"), "Escape closes the dialog");
    assert!(!first.state().ui.hide_ui, "and does not run the command bound to it");
    first.state_mut().finish_session();
    drop(first);

    let mut closed = start();
    press(&mut closed, "Not now");
    assert!(!offers(&closed, "kept"));
    closed.state_mut().finish_session();
    drop(closed);

    let mut second = start();
    let focused = |name: &str| second.get_by_label(&format!("Recover: {name}")).is_focused();
    assert!(focused("kept") || focused("unwanted"), "the dialog takes the keyboard");
    press(&mut second, "Discard: unwanted");
    assert!(unwanted.exists(), "discarding asks first");
    assert!(second.get_by_label("Cancel: unwanted").is_focused(), "the keyboard starts on the answer that keeps the copy");
    second.key_press(egui::Key::Escape);
    second.run_steps(3);
    assert!(offers(&second, "unwanted") && unwanted.exists(), "Escape keeps the copy and the dialog");
    press(&mut second, "Discard: unwanted");
    press(&mut second, "Delete copy: unwanted");
    assert!(!unwanted.exists());
    second.get_by_label("Recover: kept").click();
    // The dialog and the notice a screen reader hears both say so, before the app stops to read the project
    let mut said = false;
    for _ in 0..6 {
        second.step();
        said |= second.query_all_by_label("Recovering kept...").count() >= 2 && second.state().session.doc.project.name != "kept";
    }
    assert!(said, "the dialog said it was opening before the project was read");
    assert_eq!(second.state().session.path, None, "the recovered project is saved wherever the user chooses");
    assert_eq!(second.state().session.doc.project.name, "kept");
    assert!(kept.exists());
    second.state_mut().finish_session();
    drop(second);

    let third = start();
    assert!(!offers(&third, "kept"), "every copy was answered");
}
