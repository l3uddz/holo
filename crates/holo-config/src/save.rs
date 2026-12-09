//! Safe saves of holo's own files, backed by [`holo_sys::fs`].

use std::path::Path;

use anyhow::Result;
use holo_sys::fs::AtomicWrite;

pub use holo_sys::fs::{parent_dir, sync_dir};

/// Who may read a saved file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Mode 0600, whatever the umask.
    Private,
    /// The process umask applies.
    Default,
}

/// Replaces `path` with `text`, creating its directory when missing, syncing
/// the file, renaming it into place, and syncing its parent directory.
pub(crate) fn replace(path: &Path, text: &str, mode: Mode) -> Result<()> {
    let options = match mode {
        Mode::Private => AtomicWrite::private(),
        Mode::Default => AtomicWrite::durable(),
    };
    holo_sys::fs::replace(path, text.as_bytes(), options)
}
