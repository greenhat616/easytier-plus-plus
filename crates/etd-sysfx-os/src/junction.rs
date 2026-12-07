//! Unprivileged NTFS directory junctions (Windows only).
//!
//! Used by `edpp-ctl skill` to link an agent's skill directory to the
//! packaged skill bundle without requiring administrator rights or Windows
//! Developer Mode.

use std::{
    io,
    path::{Path, PathBuf},
};

/// Create an NTFS directory junction at `link` pointing to `target`.
///
/// Fails with `ErrorKind::AlreadyExists` if `link` already exists, and
/// `ErrorKind::InvalidInput` if `target` is not absolute. On non-Windows
/// platforms returns `ErrorKind::Unsupported`.
pub fn create(link: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::windows::junction::create(link, target)
    }
    #[cfg(not(windows))]
    {
        let _ = (link, target);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "NTFS directory junctions are only supported on Windows",
        ))
    }
}

/// If `path` is an NTFS directory junction (`IO_REPARSE_TAG_MOUNT_POINT`),
/// return its target path. Returns `Ok(None)` for ordinary files, ordinary
/// directories, and non-junction reparse points (such as symlinks).
/// Returns `Err(NotFound)` if `path` does not exist.
pub fn read_target(path: &Path) -> io::Result<Option<PathBuf>> {
    #[cfg(windows)]
    {
        crate::windows::junction::read_target(path)
    }
    #[cfg(not(windows))]
    {
        let _ = std::fs::symlink_metadata(path)?;
        Ok(None)
    }
}

/// Atomically verify that `link` is an NTFS directory junction and remove the
/// junction itself without modifying its target directory.
///
/// Fails with `ErrorKind::InvalidInput` if `link` is not an NTFS directory
/// junction. On non-Windows platforms returns `ErrorKind::Unsupported`.
pub fn remove(link: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        crate::windows::junction::remove(link)
    }
    #[cfg(not(windows))]
    {
        let _ = link;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "NTFS directory junctions are only supported on Windows",
        ))
    }
}
