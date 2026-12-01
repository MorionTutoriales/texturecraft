//! A running app's marker in its autosave folder. The app holds a lock on its own marker and deletes it when it quits
//! normally, so a marker nobody holds was left by a run that ended some other way

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A marker is its session's id with this extension
const MARKER_EXT: &str = "running";
/// What a marker holds once its owner has locked it
const MARKER_TEXT: &[u8] = b"running\n";
/// The most folder entries looked at
const MAX_ENTRIES: usize = 10_000;

/// One run's marker, locked for as long as this value lives. Dropping it leaves the file, as an unexpected exit would
pub struct SessionMarker {
    file: File,
    path: PathBuf,
    id: String,
}

impl SessionMarker {
    /// Mark this run in `folder`, making the folder if needed
    pub fn start(folder: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);

        std::fs::create_dir_all(folder)?;
        let started = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
        let id = format!("{:x}-{started:x}-{:x}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = folder.join(format!("{id}.{MARKER_EXT}"));
        let mut file = OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
        file.try_lock()?;

        // Written under the lock: an empty marker is one still being made, which no other run may claim
        file.write_all(MARKER_TEXT)?;
        file.sync_all()?;
        Ok(Self { file, path, id })
    }

    /// Take the markers in `folder` that no running app holds. Each stays locked while the returned value lives, so a
    /// second app starting now leaves it alone
    pub fn claim_interrupted(folder: &Path) -> Vec<Self> {
        let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
        entries.take(MAX_ENTRIES).flatten().filter_map(|entry| Self::claim(entry.path())).collect()
    }

    fn claim(path: PathBuf) -> Option<Self> {
        if path.extension()? != MARKER_EXT || !std::fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }

        let id = path.file_stem()?.to_str()?.to_owned();
        let file = OpenOptions::new().read(true).write(true).open(&path).ok()?;
        file.try_lock().ok()?;
        if file.metadata().ok()?.len() == 0 {
            return None;
        }

        Some(Self { file, path, id })
    }

    /// Whether the run `id` still has its marker in `folder`: it is running, or it ended unexpectedly and is not
    /// finished with
    pub(crate) fn remains(folder: &Path, id: &str) -> bool {
        // Read from a record on disk, so only what an id is made of may name a file
        let named = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-');
        named && folder.join(format!("{id}.{MARKER_EXT}")).is_file()
    }

    /// The id this run's autosave records carry
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Delete the marker: its run needs no more attention
    pub fn retire(self) -> io::Result<()> {
        // Removed while still locked, so no other run can claim it in between
        let removed = std::fs::remove_file(&self.path);
        drop(self.file);
        removed
    }
}
