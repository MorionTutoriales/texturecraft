//! The autosave copies a folder holds. Beside each copy a small record says which saved project it was made from: a
//! copy's file name cannot tell, and without it nothing can say whether the copy holds work the saved project lacks

use serde_json::Value;

use crate::commands::{CommandSpec, always, bad};
use crate::{Result, Session, cmd};

const CMD: &str = "project.autosaves";

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "project.autosaves",
        "List autosave copies",
        [],
        None,
        "{dir?: the autosave folder (default: the app's own)} → {copies: [{path, name, modified: RFC 3339 UTC, savedProject: the project file it was made from, or null for an unsaved project or an unknown one, newer: true while the copy may hold work that file lacks}]}, newest first",
        always,
        list
    )]
}

#[cfg(target_arch = "wasm32")]
fn list(_: &mut Session, _: &Value) -> Result<Value> {
    Err(bad(CMD, "the browser keeps no autosave copies"))
}

#[cfg(not(target_arch = "wasm32"))]
fn list(session: &mut Session, params: &Value) -> Result<Value> {
    let folder = match params.get("dir") {
        None | Some(Value::Null) => session.autosave_dir.clone().ok_or_else(|| bad(CMD, "no autosave folder here: give `dir`"))?,
        Some(Value::String(folder)) if !folder.is_empty() => folder.into(),
        Some(_) => return Err(bad(CMD, "`dir` is a folder path")),
    };
    let copies = native::copies(&folder).map_err(|error| bad(CMD, format!("cannot read {}: {error}", folder.display())))?;
    Ok(serde_json::json!({ "copies": copies }))
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::record_origin;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    use chrono::{DateTime, SecondsFormat, Utc};
    use serde::{Deserialize, Serialize};
    use texturecraft_core::PROJECT_EXT;

    use crate::{EngineError, Result};

    /// A copy's record is its file name with this extension
    const RECORD_EXT: &str = "origin.json";
    /// The largest record read: it holds one path
    const MAX_RECORD_BYTES: u64 = 64 << 10;
    /// The most folder entries looked at
    const MAX_ENTRIES: usize = 10_000;

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Record {
        saved_project: Option<String>,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    pub(super) struct Listed {
        path: String,
        name: String,
        modified: String,
        saved_project: Option<String>,
        newer: bool,
    }

    /// Record beside the autosave `copy` the project file `saved_project` it was made from (None: never saved). A
    /// project opened from its copy writes back to it, so the record of where it first came from is left as it is
    pub fn record_origin(copy: &Path, saved_project: Option<&Path>) -> Result<()> {
        let saved_project = saved_project.map(absolute);
        if saved_project.as_deref() == Some(absolute(copy).as_path()) {
            return Ok(());
        }

        // A path that is not Unicode cannot be kept in the record: the copy then reads as unsaved, and stays offered
        let record = Record { saved_project: saved_project.and_then(|path| path.to_str().map(str::to_owned)) };
        let bytes = serde_json::to_vec(&record).map_err(|error| EngineError::Other(error.to_string()))?;
        texturecraft_formats::write_atomic(&copy.with_extension(RECORD_EXT), &bytes).map_err(|error| EngineError::Other(error.to_string()))
    }

    /// The project files of `folder`, newest first; a folder not made yet holds none
    pub(super) fn copies(folder: &Path) -> std::io::Result<Vec<Listed>> {
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut found: Vec<(SystemTime, PathBuf)> = entries
            .take(MAX_ENTRIES)
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == PROJECT_EXT))
            .filter_map(|path| Some((file_time(&path)?, path)))
            .collect();
        found.sort_by(|(first_time, first), (second_time, second)| second_time.cmp(first_time).then_with(|| first.cmp(second)));

        Ok(found
            .into_iter()
            .map(|(time, path)| {
                let saved_project = read_record(&path.with_extension(RECORD_EXT)).and_then(|record| record.saved_project);

                // Only a saved project written since the copy was made is known to hold its work
                let newer = saved_project.as_deref().and_then(|saved| file_time(Path::new(saved))).is_none_or(|saved_time| time > saved_time);
                Listed {
                    name: path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default(),
                    path: path.display().to_string(),
                    modified: DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Secs, true),
                    saved_project,
                    newer,
                }
            })
            .collect())
    }

    /// When the regular file at `path` was last written; None for anything else, links included
    fn file_time(path: &Path) -> Option<SystemTime> {
        let metadata = std::fs::symlink_metadata(path).ok()?;
        if metadata.is_file() { metadata.modified().ok() } else { None }
    }

    fn read_record(path: &Path) -> Option<Record> {
        file_time(path)?;
        let mut bytes = Vec::new();
        std::fs::File::open(path).ok()?.take(MAX_RECORD_BYTES).read_to_end(&mut bytes).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn absolute(path: &Path) -> PathBuf {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    }
}
