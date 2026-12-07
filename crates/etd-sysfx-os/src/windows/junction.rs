//! Windows NTFS directory junction (`IO_REPARSE_TAG_MOUNT_POINT`) helpers
//! for unprivileged current-user CLI operations.
//!
//! Reparse-point reads, writes, and removals operate on a handle opened with
//! `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`, verifying
//! attributes/tags on that open handle before modifying or deleting it and
//! never following the junction target. Parent directory lookup remains normal
//! user-space path resolution, so this module must not be used by privileged
//! host code on untrusted directories.

use std::{
    ffi::OsString,
    fs, io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
    },
    path::{Path, PathBuf},
};

use ::windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_NOT_A_REPARSE_POINT, HANDLE},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_MODE,
            FILE_SHARE_NONE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
            FileDispositionInfo, GetFileInformationByHandle, OPEN_EXISTING,
            SetFileInformationByHandle,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::{FSCTL_DELETE_REPARSE_POINT, FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT},
            SystemServices::IO_REPARSE_TAG_MOUNT_POINT,
        },
    },
    core::PCWSTR,
};

/// NTFS limit on a reparse point data buffer (`MAXIMUM_REPARSE_DATA_BUFFER_SIZE`
/// in `winnt.h`).
const MAXIMUM_REPARSE_DATA_BUFFER_SIZE: usize = 16 * 1024;

/// Minimum size of a `REPARSE_DATA_BUFFER` with a `MountPointReparseBuffer`
/// header: 4 (tag) + 2 (data_len) + 2 (reserved) + 8 (offsets/lengths).
const MOUNT_POINT_HEADER_LEN: usize = 16;

/// Size of the common `REPARSE_DATA_BUFFER` header preceding `ReparseDataLength`
/// payload bytes: 4 (tag) + 2 (data_len) + 2 (reserved).
const REPARSE_HEADER_LEN: usize = 8;

/// RAII owner for a valid Win32 `HANDLE`.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` was returned by a successful `CreateFileW` call and
        // is owned exclusively by this wrapper.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn wide_nul(path: &Path) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains an interior NUL byte",
        ));
    }
    wide.push(0);
    Ok(wide)
}

fn open_reparse_dir(
    path: &Path,
    desired_access: u32,
    share: FILE_SHARE_MODE,
) -> io::Result<OwnedHandle> {
    let wide = wide_nul(path)?;
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    // SAFETY: `wide` is NUL-terminated and remains alive across `CreateFileW`.
    let handle = unsafe {
        CreateFileW(
            PCWSTR::from_raw(wide.as_ptr()),
            desired_access,
            share,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .map_err(win_to_io)?;
    Ok(OwnedHandle(handle))
}

fn mark_handle_for_deletion(handle: HANDLE) -> io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: `handle` is open with `DELETE` access, and `disposition` is a
    // valid `FILE_DISPOSITION_INFO` struct for the duration of the call.
    unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .map_err(win_to_io)
}

fn handle_is_plain_directory(handle: HANDLE) -> io::Result<bool> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `handle` is an open handle with `FILE_READ_ATTRIBUTES`, and
    // `info` is a valid mutable `BY_HANDLE_FILE_INFORMATION`.
    unsafe { GetFileInformationByHandle(handle, &mut info) }.map_err(win_to_io)?;
    let attrs = info.dwFileAttributes;
    Ok((attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0 && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0)
}

fn win_to_io(error: ::windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(error.code().0)
}

/// Normalize an absolute Windows path into `(substitute_name, print_name)`
/// UTF-16 code units (without trailing NULs) for `IO_REPARSE_TAG_MOUNT_POINT`.
fn mount_point_names(target: &Path) -> io::Result<(Vec<u16>, Vec<u16>)> {
    if !target.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction target must be an absolute path",
        ));
    }
    let raw: Vec<u16> = target.as_os_str().encode_wide().collect();
    if raw.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction target contains an interior NUL byte",
        ));
    }
    // Strip an existing extended-length `\\?\` prefix so we do not double-wrap.
    let prefix_ext: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    let prefix_unc: [u16; 8] = [
        b'\\' as u16,
        b'\\' as u16,
        b'?' as u16,
        b'\\' as u16,
        b'U' as u16,
        b'N' as u16,
        b'C' as u16,
        b'\\' as u16,
    ];
    let (is_unc, stripped): (bool, &[u16]) = if raw.starts_with(&prefix_unc) {
        (true, &raw[prefix_unc.len()..])
    } else if raw.starts_with(&prefix_ext) {
        (false, &raw[prefix_ext.len()..])
    } else if raw.starts_with(&[b'\\' as u16, b'\\' as u16]) {
        (true, &raw[2..])
    } else {
        (false, &raw[..])
    };
    // Trim trailing separators unless this is a drive root like `C:\`.
    let mut trimmed = stripped;
    while trimmed.len() > 3
        && matches!(trimmed.last().copied(), Some(c) if c == b'\\' as u16 || c == b'/' as u16)
    {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    // Normalize forward slashes to backslashes for NT path syntax.
    let normalized: Vec<u16> = trimmed
        .iter()
        .map(|&c| if c == b'/' as u16 { b'\\' as u16 } else { c })
        .collect();
    if normalized.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction target is empty",
        ));
    }
    let mut substitute = Vec::with_capacity(normalized.len() + 8);
    let mut print_name = Vec::with_capacity(normalized.len() + 2);
    if is_unc {
        substitute.extend_from_slice(&[
            b'\\' as u16,
            b'?' as u16,
            b'?' as u16,
            b'\\' as u16,
            b'U' as u16,
            b'N' as u16,
            b'C' as u16,
            b'\\' as u16,
        ]);
        substitute.extend_from_slice(&normalized);
        print_name.extend_from_slice(&[b'\\' as u16, b'\\' as u16]);
        print_name.extend_from_slice(&normalized);
    } else {
        substitute.extend_from_slice(&[b'\\' as u16, b'?' as u16, b'?' as u16, b'\\' as u16]);
        substitute.extend_from_slice(&normalized);
        print_name.extend_from_slice(&normalized);
    }
    Ok((substitute, print_name))
}

fn build_mount_point_buffer(target: &Path) -> io::Result<Vec<u8>> {
    let (substitute, print_name) = mount_point_names(target)?;
    let sub_bytes = substitute
        .len()
        .checked_mul(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target too long"))?;
    let print_bytes = print_name
        .len()
        .checked_mul(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target too long"))?;
    let print_offset = sub_bytes
        .checked_add(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target too long"))?;
    // 8 bytes for offsets/lengths + substitute + NUL + print_name + NUL.
    let reparse_data_len = 8usize
        .checked_add(print_offset)
        .and_then(|n| n.checked_add(print_bytes))
        .and_then(|n| n.checked_add(2))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target too long"))?;
    let total_len = REPARSE_HEADER_LEN + reparse_data_len;
    if total_len > MAXIMUM_REPARSE_DATA_BUFFER_SIZE || reparse_data_len > u16::MAX as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction target exceeds NTFS reparse buffer limit",
        ));
    }

    let mut buf = Vec::with_capacity(total_len);
    buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf.extend_from_slice(&(reparse_data_len as u16).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    buf.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    buf.extend_from_slice(&(sub_bytes as u16).to_le_bytes()); // SubstituteNameLength
    buf.extend_from_slice(&(print_offset as u16).to_le_bytes()); // PrintNameOffset
    buf.extend_from_slice(&(print_bytes as u16).to_le_bytes()); // PrintNameLength
    for code_unit in substitute {
        buf.extend_from_slice(&code_unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    for code_unit in print_name {
        buf.extend_from_slice(&code_unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    debug_assert_eq!(buf.len(), total_len);
    Ok(buf)
}

fn parse_mount_point_buffer(buf: &[u8]) -> io::Result<Option<PathBuf>> {
    if buf.len() < MOUNT_POINT_HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reparse point buffer is shorter than mount-point header",
        ));
    }
    let tag = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if tag != IO_REPARSE_TAG_MOUNT_POINT {
        return Ok(None);
    }
    let data_len = u16::from_le_bytes([buf[4], buf[5]]) as usize;
    if REPARSE_HEADER_LEN + data_len > buf.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reparse point data length exceeds returned buffer",
        ));
    }
    let sub_offset = u16::from_le_bytes([buf[8], buf[9]]) as usize;
    let sub_len = u16::from_le_bytes([buf[10], buf[11]]) as usize;
    if !sub_offset.is_multiple_of(2) || !sub_len.is_multiple_of(2) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reparse point substitute name is not UTF-16 aligned",
        ));
    }
    let start = MOUNT_POINT_HEADER_LEN
        .checked_add(sub_offset)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "reparse point substitute name offset overflow",
            )
        })?;
    let end = start.checked_add(sub_len).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "reparse point substitute name length overflow",
        )
    })?;
    if end > REPARSE_HEADER_LEN + data_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reparse point substitute name exceeds buffer bounds",
        ));
    }
    let wide: Vec<u16> = buf[start..end]
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect();
    let prefix_nt_unc: [u16; 8] = [
        b'\\' as u16,
        b'?' as u16,
        b'?' as u16,
        b'\\' as u16,
        b'U' as u16,
        b'N' as u16,
        b'C' as u16,
        b'\\' as u16,
    ];
    let prefix_nt: [u16; 4] = [b'\\' as u16, b'?' as u16, b'?' as u16, b'\\' as u16];
    let decoded = if wide.starts_with(&prefix_nt_unc) {
        let mut unc = vec![b'\\' as u16, b'\\' as u16];
        unc.extend_from_slice(&wide[prefix_nt_unc.len()..]);
        OsString::from_wide(&unc)
    } else if wide.starts_with(&prefix_nt) {
        OsString::from_wide(&wide[prefix_nt.len()..])
    } else {
        OsString::from_wide(&wide)
    };
    Ok(Some(PathBuf::from(decoded)))
}

fn read_reparse_handle(handle: HANDLE) -> io::Result<Option<PathBuf>> {
    let mut buf = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE];
    let mut returned = 0u32;
    // SAFETY: `handle` is an open directory reparse-point handle, `buf` is
    // writable for `buf.len()` bytes, and `returned` is a valid stack `u32`.
    let call = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_REPARSE_POINT,
            None,
            0,
            Some(buf.as_mut_ptr().cast()),
            buf.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    if let Err(error) = call {
        if error.code() == ERROR_NOT_A_REPARSE_POINT.to_hresult() {
            return Ok(None);
        }
        return Err(io::Error::from_raw_os_error(error.code().0));
    }
    let len = (returned as usize).min(buf.len());
    parse_mount_point_buffer(&buf[..len])
}

pub(crate) fn create(link: &Path, target: &Path) -> io::Result<()> {
    let buf = build_mount_point_buffer(target)?;
    fs::create_dir(link)?;
    // Open exclusively with no write/delete sharing. If opening fails before we
    // hold a verified handle, refuse without deleting anything by pathname.
    let handle = open_reparse_dir(
        link,
        FILE_READ_ATTRIBUTES.0 | FILE_WRITE_ATTRIBUTES.0 | DELETE.0,
        FILE_SHARE_NONE,
    )?;
    if !handle_is_plain_directory(handle.0)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "path identity changed before setting junction reparse point",
        ));
    }
    let mut returned = 0u32;
    // SAFETY: `handle.0` is an exclusively opened plain directory handle,
    // `buf` is a valid `REPARSE_DATA_BUFFER` of `buf.len()` bytes, and
    // `returned` is a valid stack `u32`.
    let set = unsafe {
        DeviceIoControl(
            handle.0,
            FSCTL_SET_REPARSE_POINT,
            Some(buf.as_ptr().cast()),
            buf.len() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
    }
    .map_err(win_to_io);
    if let Err(error) = set {
        // Delete only this exact verified handle (fails safely if non-empty),
        // never deleting by pathname.
        let _ = mark_handle_for_deletion(handle.0);
        return Err(error);
    }
    Ok(())
}

pub(crate) fn read_target(path: &Path) -> io::Result<Option<PathBuf>> {
    let meta = fs::symlink_metadata(path)?;
    let attrs = meta.file_attributes();
    let is_reparse_dir =
        (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 && (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
    if !is_reparse_dir {
        return Ok(None);
    }
    let handle = open_reparse_dir(
        path,
        FILE_READ_ATTRIBUTES.0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
    )?;
    read_reparse_handle(handle.0)
}

pub(crate) fn remove(link: &Path) -> io::Result<()> {
    let handle = open_reparse_dir(
        link,
        FILE_READ_ATTRIBUTES.0 | FILE_WRITE_ATTRIBUTES.0 | DELETE.0,
        FILE_SHARE_NONE,
    )?;
    // Verify on this exact handle that the path is an NTFS directory junction
    // before stripping its reparse tag and marking it for deletion.
    if read_reparse_handle(handle.0)?.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not an NTFS directory junction",
        ));
    }
    let mut delete_header = [0u8; REPARSE_HEADER_LEN];
    delete_header[0..4].copy_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    let mut returned = 0u32;
    // SAFETY: `handle.0` is open with `FILE_WRITE_ATTRIBUTES`, `delete_header`
    // is a valid 8-byte `REPARSE_DATA_BUFFER` header for deleting a Microsoft
    // reparse tag, and `returned` is a valid stack `u32`.
    unsafe {
        DeviceIoControl(
            handle.0,
            FSCTL_DELETE_REPARSE_POINT,
            Some(delete_header.as_ptr().cast()),
            delete_header.len() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
    }
    .map_err(win_to_io)?;
    mark_handle_for_deletion(handle.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_round_trips_drive_and_unc_targets() {
        let drive = Path::new(r"C:\Program Files\Easytier++\skills\edpp-ctl");
        let buf = build_mount_point_buffer(drive).unwrap();
        assert_eq!(
            parse_mount_point_buffer(&buf).unwrap().as_deref(),
            Some(drive)
        );

        let extended = Path::new(r"\\?\C:\Program Files\Easytier++\skills\edpp-ctl\");
        let buf = build_mount_point_buffer(extended).unwrap();
        assert_eq!(
            parse_mount_point_buffer(&buf).unwrap().as_deref(),
            Some(drive)
        );

        let unc = Path::new(r"\\server\share\skills\edpp-ctl");
        let buf = build_mount_point_buffer(unc).unwrap();
        assert_eq!(
            parse_mount_point_buffer(&buf).unwrap().as_deref(),
            Some(unc)
        );
    }

    #[test]
    fn parser_ignores_non_mount_point_tags_and_rejects_truncation() {
        let mut symlink_buf = vec![0u8; MOUNT_POINT_HEADER_LEN];
        // IO_REPARSE_TAG_SYMLINK = 0xA000000C
        symlink_buf[0..4].copy_from_slice(&0xA000_000Cu32.to_le_bytes());
        assert_eq!(parse_mount_point_buffer(&symlink_buf).unwrap(), None);

        assert!(parse_mount_point_buffer(&[0u8; 8]).is_err());

        let mut bad_bounds = build_mount_point_buffer(Path::new(r"C:\a")).unwrap();
        bad_bounds[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(parse_mount_point_buffer(&bad_bounds).is_err());
    }

    #[test]
    fn create_read_and_remove_junction_leaves_target_intact() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("bundle");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("SKILL.md"), "hello").unwrap();

        let link = root.path().join("edpp-ctl");
        create(&link, &target).unwrap();

        assert_eq!(
            read_target(&link).unwrap().as_deref(),
            Some(target.as_path())
        );
        assert_eq!(fs::read_to_string(link.join("SKILL.md")).unwrap(), "hello");

        // Creating again over the existing junction must fail without touching it.
        assert_eq!(
            create(&link, &target).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );

        // Removing the junction removes only the link, never the target files.
        remove(&link).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(
            fs::read_to_string(target.join("SKILL.md")).unwrap(),
            "hello"
        );
    }

    #[test]
    fn broken_junction_still_reads_and_removes_cleanly() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("gone");
        fs::create_dir(&target).unwrap();
        let link = root.path().join("edpp-ctl");
        create(&link, &target).unwrap();
        fs::remove_dir(&target).unwrap();

        assert_eq!(
            read_target(&link).unwrap().as_deref(),
            Some(target.as_path())
        );
        remove(&link).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
    }

    #[test]
    fn real_directory_is_not_treated_as_junction_and_never_removed() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("real-dir");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("keep.txt"), "mine").unwrap();

        assert_eq!(read_target(&dir).unwrap(), None);
        assert_eq!(
            remove(&dir).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(fs::read_to_string(dir.join("keep.txt")).unwrap(), "mine");
    }
}
