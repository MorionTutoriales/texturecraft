//! The autosave copies a folder holds. Beside each copy a small record says which saved project it was made from: a
//! copy's file name cannot tell, and without it nothing can say whether the copy holds work the saved project lacks

use serde_json::Value;

use crate::commands::{CommandSpec, always, bad};
use crate::{Result, Session, cmd};

const CMD: &str = "project.autosaves";
const DISCARD: &str = "project.autosave.discard";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "project.autosaves",
            "List autosave copies",
            [],
            None,
            "{dir?: the autosave folder (default: the app's own)} → {copies: [{path, name, modified: RFC 3339 UTC, savedProject: the project file it was made from, or null for an unsaved project or an unknown one, newer: true while the copy may hold work that file lacks, session: the app run that wrote it, or null}]}, newest first",
            always,
            list
        ),
        cmd!(
            "project.autosave.discard",
            "Discard autosave copy",
            [],
            None,
            "{path: a copy in the autosave folder, dir?: that folder (default: the app's own)}: delete the copy and its record",
            always,
            discard
        ),
    ]
}

#[cfg(target_arch = "wasm32")]
fn list(_: &mut Session, _: &Value) -> Result<Value> {
    Err(bad(CMD, "the browser keeps no autosave copies"))
}

#[cfg(target_arch = "wasm32")]
fn discard(_: &mut Session, _: &Value) -> Result<Value> {
    Err(bad(DISCARD, "the browser keeps no autosave copies"))
}

#[cfg(not(target_arch = "wasm32"))]
fn list(session: &mut Session, params: &Value) -> Result<Value> {
    let folder = folder_of(session, params, CMD)?;
    let copies = native::copies(&folder).map_err(|error| bad(CMD, format!("cannot read {}: {error}", folder.display())))?;
    Ok(serde_json::json!({ "copies": copies }))
}

#[cfg(not(target_arch = "wasm32"))]
fn discard(session: &mut Session, params: &Value) -> Result<Value> {
    let folder = folder_of(session, params, DISCARD)?;
    let path = params.get("path").and_then(Value::as_str).filter(|path| !path.is_empty()).ok_or_else(|| bad(DISCARD, "`path` is the copy to delete"))?;
    native::discard(&folder, std::path::Path::new(path)).map_err(|error| bad(DISCARD, format!("cannot delete {path}: {error}")))?;
    Ok(serde_json::json!({ "discarded": path }))
}

/// `dir`, or the app's autosave folder
#[cfg(not(target_arch = "wasm32"))]
fn folder_of(session: &Session, params: &Value, command: &str) -> Result<std::path::PathBuf> {
    match params.get("dir") {
        None | Some(Value::Null) => session.autosave_dir.clone().ok_or_else(|| bad(command, "no autosave folder here: give `dir`")),
        Some(Value::String(folder)) if !folder.is_empty() => Ok(folder.into()),
        Some(_) => Err(bad(command, "`dir` is a folder path")),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use crate::autosave_copy::AutosaveCopy;
#[cfg(not(target_arch = "wasm32"))]
pub use native::{copies, held_by_another_run, record_origin};

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    use chrono::{DateTime, SecondsFormat, Utc};
    use texturecraft_core::PROJECT_EXT;

    use crate::autosave_copy::AutosaveCopy;
    use crate::autosave_record::AutosaveRecord;
    use crate::session_marker::SessionMarker;
    use crate::{EngineError, Result};

    /// A copy's record is its file name with this extension
    const RECORD_EXT: &str = "origin.json";
    /// The largest record read: it holds one path
    const MAX_RECORD_BYTES: u64 = 64 << 10;
    /// The most copies listed
    const MAX_COPIES: usize = 10_000;

    /// Record beside the autosave `copy` the project file `saved_project` it was made from (None: never saved) and the
    /// app run `session` that wrote it
    pub fn record_origin(copy: &Path, saved_project: Option<&Path>, session: Option<&str>) -> Result<()> {
        let saved_project = saved_project.map(absolute);

        // A path that is not Unicode cannot be kept in the record: the copy then reads as unsaved, and stays offered
        let record = AutosaveRecord { saved_project: saved_project.and_then(|path| path.to_str().map(str::to_owned)), session: session.map(str::to_owned) };
        let bytes = serde_json::to_vec(&record).map_err(|error| EngineError::Other(error.to_string()))?;
        texturecraft_formats::write_atomic(&copy.with_extension(RECORD_EXT), &bytes).map_err(|error| EngineError::Other(error.to_string()))
    }

    /// Whether `copy` belongs to a run other than `own` that is still running or ended unexpectedly: writing over it
    /// could lose work nobody has answered for
    pub fn held_by_another_run(copy: &Path, own: Option<&str>) -> bool {
        let run = match read_record(&copy.with_extension(RECORD_EXT)) {
            Ok(record) => record.and_then(|record| record.session),
            // Nobody can tell whose copy this is, so it is left alone
            Err(_) => return file_time(copy).is_some(),
        };
        let Some(run) = run else { return false };

        let Some(folder) = copy.parent() else { return false };
        own != Some(run.as_str()) && file_time(copy).is_some() && SessionMarker::remains(folder, &run)
    }

    /// The project files of `folder`, newest first; a folder not made yet holds none
    pub fn copies(folder: &Path) -> std::io::Result<Vec<AutosaveCopy>> {
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut found: Vec<(SystemTime, PathBuf)> = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|extension| extension == PROJECT_EXT)
                && let Some(time) = written(&path)?
            {
                found.push((time, path));
            }
        }

        // A listing that left copies out would look complete
        if found.len() > MAX_COPIES {
            return Err(std::io::Error::other(format!("more than {MAX_COPIES} autosave copies")));
        }
        found.sort_by(|(first_time, first), (second_time, second)| second_time.cmp(first_time).then_with(|| first.cmp(second)));

        found
            .into_iter()
            .map(|(time, path)| {
                let (saved_project, session) =
                    read_record(&path.with_extension(RECORD_EXT))?.map_or((None, None), |record| (record.saved_project, record.session));

                // Only a saved project written after the copy was made is known to hold its work
                let newer = saved_project.as_deref().and_then(|saved| file_time(Path::new(saved))).is_none_or(|saved_time| time >= saved_time);
                Ok(AutosaveCopy {
                    name: path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default(),
                    path: path.display().to_string(),
                    modified: DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Secs, true),
                    saved_project,
                    newer,
                    session,
                })
            })
            .collect()
    }

    /// Delete the autosave copy at `path` and its record. Only a project file directly inside `folder` is deleted
    pub(super) fn discard(folder: &Path, path: &Path) -> std::io::Result<()> {
        let refuse = |reason: &str| std::io::Error::new(std::io::ErrorKind::InvalidInput, reason.to_owned());
        if path.extension().is_none_or(|extension| extension != PROJECT_EXT) {
            return Err(refuse("not a project file"));
        }

        let parent = path.parent().ok_or_else(|| refuse("not in the autosave folder"))?;
        if std::fs::canonicalize(parent)? != std::fs::canonicalize(folder)? {
            return Err(refuse("not in the autosave folder"));
        }

        if !std::fs::symlink_metadata(path)?.is_file() {
            return Err(refuse("not a regular file"));
        }

        std::fs::remove_file(path)?;
        match std::fs::remove_file(path.with_extension(RECORD_EXT)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// When the regular file at `path` was last written; None when there is none, as for a link or a folder
    fn written(path: &Path) -> std::io::Result<Option<SystemTime>> {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => metadata.modified().map(Some),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// [`written`], with a file that cannot be looked at read as none
    fn file_time(path: &Path) -> Option<SystemTime> {
        written(path).ok().flatten()
    }

    /// The record at `path`; None when there is none or its content is damaged, an error when it cannot be read
    fn read_record(path: &Path) -> std::io::Result<Option<AutosaveRecord>> {
        if written(path)?.is_none() {
            return Ok(None);
        }

        let mut bytes = Vec::new();
        std::fs::File::open(path)?.take(MAX_RECORD_BYTES).read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes).ok())
    }

    fn absolute(path: &Path) -> PathBuf {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    }
}
