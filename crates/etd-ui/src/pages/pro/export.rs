//! Replace a user-confirmed destination only after a private sibling is complete.
use std::{
    io::{self, Write},
    path::Path,
};

pub(super) fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    #[cfg(windows)]
    let mut file =
        tempfile::Builder::new().make_in(dir, etd_sysfx_os::service::create_private_export)?;
    #[cfg(not(windows))]
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    // Close the exclusive Windows handle before renaming. Never truncate through a link.
    file.into_temp_path().persist(path).map_err(|err| err.error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_does_not_write_through_links() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original");
        let path = dir.path().join("export");
        std::fs::write(&original, b"existing").unwrap();
        std::fs::hard_link(&original, &path).unwrap();
        let sample = "中文\r\n".as_bytes();
        save(&path, sample).unwrap();
        assert_eq!(std::fs::read(&original).unwrap(), b"existing");
        assert_eq!(std::fs::read(&path).unwrap(), sample);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
                0
            );
        }
    }

    #[test]
    fn failed_replacement_cleans_up_staging_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("folder");
        std::fs::create_dir(&path).unwrap();
        assert!(save(&path, b"sample").is_err());
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
