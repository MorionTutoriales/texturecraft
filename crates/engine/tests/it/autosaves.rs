//! `project.autosaves` lists the autosave copies of a folder and says which may hold work their saved project lacks

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use texturecraft_engine::autosave_cmds::record_origin;
use texturecraft_engine::geom::primitives;
use texturecraft_engine::session_marker::SessionMarker;
use texturecraft_engine::{Session, execute};

fn folder(tag: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("tc-autosaves-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// A file at `path` last written `age` ago
fn written(path: &Path, age: Duration) {
    std::fs::write(path, b"project").unwrap();
    std::fs::File::options().write(true).open(path).unwrap().set_modified(SystemTime::now() - age).unwrap();
}

fn session() -> Session {
    Session::new_project("t", primitives::cube(1.0), "builtin:cube", None, 128).unwrap()
}

/// The listed copies by name, with whether each is newer and the project it names
fn listed(session: &mut Session, params: Value) -> Vec<(String, bool, Option<String>)> {
    let result = execute(session, "project.autosaves", &params).unwrap();
    let copies = result["copies"].as_array().unwrap();
    copies
        .iter()
        .map(|copy| {
            let name = copy["name"].as_str().unwrap().to_string();
            (name, copy["newer"].as_bool().unwrap(), copy["savedProject"].as_str().map(str::to_string))
        })
        .collect()
}

#[test]
fn a_copy_is_newer_until_its_project_is_saved_after_it() {
    let folder = folder("newer");
    let hour = Duration::from_secs(3600);
    let (behind, ahead, gone) = (folder.join("behind.saved"), folder.join("ahead.saved"), folder.join("gone.saved"));
    written(&behind, hour * 3);
    written(&ahead, hour / 2);
    for (name, age, saved) in [("behind", 1, Some(&behind)), ("ahead", 2, Some(&ahead)), ("gone", 3, Some(&gone)), ("unsaved", 4, None)] {
        let copy = folder.join(format!("{name}.tcraft"));
        written(&copy, hour * age);
        record_origin(&copy, saved.map(PathBuf::as_path), None).unwrap();
    }
    // A project saved at the very moment of the copy is not known to hold its work
    let (tied, moment) = (folder.join("tied.saved"), SystemTime::now() - hour * 6);
    for path in [&tied, &folder.join("tied.tcraft")] {
        std::fs::write(path, b"project").unwrap();
        std::fs::File::options().write(true).open(path).unwrap().set_modified(moment).unwrap();
    }
    record_origin(&folder.join("tied.tcraft"), Some(&tied), None).unwrap();
    // A copy an earlier version wrote has no record
    written(&folder.join("old.tcraft"), hour * 5);

    let copies = listed(&mut session(), json!({"dir": folder}));

    let states: Vec<(&str, bool, bool)> = copies.iter().map(|(name, newer, saved)| (name.as_str(), *newer, saved.is_some())).collect();
    assert_eq!(
        states,
        [("behind", true, true), ("ahead", false, true), ("gone", true, true), ("unsaved", true, false), ("old", true, false), ("tied", true, true)],
        "newest first; only the project saved after its copy covers it"
    );
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn damaged_records_and_other_files_do_not_hide_a_copy() {
    let folder = folder("damaged");
    written(&folder.join("hero.tcraft"), Duration::ZERO);
    std::fs::write(folder.join("hero.origin.json"), vec![b'['; 200_000]).unwrap();
    std::fs::write(folder.join("notes.txt"), b"x").unwrap();
    std::fs::create_dir(folder.join("folder.tcraft")).unwrap();

    let copies = listed(&mut session(), json!({"dir": folder}));

    assert_eq!(copies, [("hero".to_string(), true, None)]);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn the_apps_folder_is_the_default_and_stays_when_another_project_opens() {
    let folder = folder("default");
    written(&folder.join("hero.tcraft"), Duration::ZERO);
    let mut app = session();
    assert!(execute(&mut app, "project.autosaves", &json!({})).is_err(), "no folder to list");

    app.autosave_dir = Some(folder.clone());
    app.switch_to(session());

    assert_eq!(listed(&mut app, json!({})).len(), 1);
    assert!(listed(&mut app, json!({"dir": folder.join("not-made-yet")})).is_empty());
    for hostile in [json!({"dir": 3}), json!({"dir": ""}), json!({"dir": folder.join("hero.tcraft")})] {
        assert!(execute(&mut app, "project.autosaves", &hostile).is_err(), "{hostile}");
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn only_a_run_that_ended_without_retiring_its_marker_is_claimed_once() {
    let folder = folder("markers");
    let running = SessionMarker::start(&folder).unwrap();
    let quit = SessionMarker::start(&folder).unwrap();
    quit.retire().unwrap();
    let crashed = SessionMarker::start(&folder).unwrap();
    let crashed_id = crashed.id().to_owned();
    drop(crashed);
    // A marker another run is still making, and a file that is no marker
    std::fs::write(folder.join("starting.running"), b"").unwrap();
    std::fs::write(folder.join("notes.txt"), b"x").unwrap();

    let claimed = SessionMarker::claim_interrupted(&folder);

    let ids: Vec<&str> = claimed.iter().map(SessionMarker::id).collect();
    assert_eq!(ids, [crashed_id.as_str()]);
    assert!(SessionMarker::claim_interrupted(&folder).is_empty(), "a second app leaves a claimed marker alone");
    drop(claimed);
    assert_eq!(SessionMarker::claim_interrupted(&folder).len(), 1, "an unresolved marker is offered again");
    running.retire().unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn discard_deletes_only_a_copy_of_the_autosave_folder() {
    let folder = folder("discard");
    let inside = folder.join("autosave");
    std::fs::create_dir(&inside).unwrap();
    let (copy, outside, notes) = (inside.join("hero.tcraft"), folder.join("hero.tcraft"), inside.join("notes.txt"));
    for path in [&copy, &outside, &notes] {
        written(path, Duration::ZERO);
    }
    record_origin(&copy, None, Some("run")).unwrap();
    let mut app = session();
    app.autosave_dir = Some(inside.clone());

    let sideways = inside.join("..").join("hero.tcraft");
    for refused in [json!({}), json!({"path": outside}), json!({"path": notes}), json!({"path": inside}), json!({"path": sideways})] {
        assert!(execute(&mut app, "project.autosave.discard", &refused).is_err(), "{refused}");
    }
    assert!(outside.exists() && notes.exists() && copy.exists());

    execute(&mut app, "project.autosave.discard", &json!({"path": copy})).unwrap();

    assert!(!copy.exists() && !inside.join("hero.origin.json").exists());
    std::fs::remove_dir_all(&folder).unwrap();
}
