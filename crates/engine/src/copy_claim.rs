//! A running app's hold on an autosave copy name. Two apps with one project open would otherwise pick the same name
//! before either had written its record

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

/// A copy's claim is its file name with this extension. It stays on disk: only the lock on it means anything
const CLAIM_EXT: &str = "claim";

/// The lock on one copy name, held for as long as this value lives
pub struct CopyClaim {
    _file: File,
    copy: PathBuf,
}

impl CopyClaim {
    /// Claim the name of `copy`, making its folder if needed; None while another holder has it
    pub fn take(copy: &Path) -> io::Result<Option<Self>> {
        if let Some(folder) = copy.parent() {
            std::fs::create_dir_all(folder)?;
        }

        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(copy.with_extension(CLAIM_EXT))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file, copy: copy.to_path_buf() })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// Whether this is the claim on `copy`
    pub fn is_for(&self, copy: &Path) -> bool {
        self.copy == copy
    }
}
