//! Current-user, unprivileged NTFS directory junctions (Windows only).
//!
//! Used exclusively by `edpp-ctl skill` in the signed-in user's own profile
//! directories so agent skills link to the packaged bundle without requiring
//! administrator rights or Windows Developer Mode. Never called by privileged
//! host code on user-controlled paths.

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

/// Verify on the open reparse-point handle that `link` is an NTFS directory
/// junction (`IO_REPARSE_TAG_MOUNT_POINT`) and remove the junction itself
/// without following or modifying its target directory.
///
/// Ancestor path components still resolve via ordinary user-space path lookup;
/// this helper is intended only for unprivileged current-user directories.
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
