//! Protect the path above a package, state or lock directory on Windows.
use super::{Allocation, denied, is_privileged_owner_sid, other, sid_text};
use ::windows::Win32::{
    Foundation::{GENERIC_EXECUTE, GENERIC_READ, HANDLE, HLOCAL},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, GetAce, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID,
    },
    Storage::FileSystem::{
        FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
        FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_WRITE_ATTRIBUTES, FILE_WRITE_EA,
        GetFinalPathNameByHandleW, READ_CONTROL,
    },
};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};

const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
const READ_AND_TRAVERSE: u32 =
    FILE_GENERIC_READ.0 | FILE_GENERIC_EXECUTE.0 | GENERIC_READ.0 | GENERIC_EXECUTE.0;
// The normal Users grant on ProgramData. These rights can create siblings
// or change attributes, but cannot remove an existing protected entry.
const PROGRAM_DATA_WRITES: u32 = FILE_ADD_FILE.0 | FILE_WRITE_ATTRIBUTES.0 | FILE_WRITE_EA.0;

fn trusted(sid: &str) -> bool {
    is_privileged_owner_sid(sid) || sid == TRUSTED_INSTALLER
}

fn allowed_access(sid: &str, mask: u32, program_data: bool) -> io::Result<bool> {
    if trusted(sid) {
        return Ok(false);
    }
    let mut allowed = READ_AND_TRAVERSE | FILE_ADD_SUBDIRECTORY.0;
    if program_data {
        allowed |= PROGRAM_DATA_WRITES;
    }
    if mask & !allowed != 0 {
        return Err(denied());
    }
    Ok(mask & (FILE_ADD_FILE.0 | FILE_WRITE_ATTRIBUTES.0) != 0)
}

fn open_component(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(READ_CONTROL.0 | FILE_READ_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
        return Err(denied());
    }
    Ok(file)
}

fn open_directory(path: &Path) -> io::Result<File> {
    let file = open_component(path)?;
    if super::super::related_path(&file.metadata()?) {
        return Err(denied());
    }
    Ok(file)
}

/// Check every redirect itself and expand it before walking the suffix.
/// A final canonical name alone loses any intermediate junctions.
fn protect_chain(path: &Path, program_data: Option<&Path>, links: &mut u8) -> io::Result<PathBuf> {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(denied());
    };
    if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        || parts.next() != Some(Component::RootDir)
    {
        return Err(denied());
    }
    let mut physical = path.ancestors().last().ok_or_else(denied)?.to_owned();
    directory_access(&open_directory(&physical)?, true)?;
    let mut logical = physical.clone();
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(denied());
        };
        logical.push(name);
        physical.push(name);
        let directory = open_component(&physical)?;
        let redirect = super::super::related_path(&directory.metadata()?);
        let shared = program_data == Some(logical.as_path());
        if directory_access(&directory, shared && !redirect)? {
            let child = open_directory(&physical.join("Microsoft"))?;
            if final_path(&child)?.parent() != Some(final_path(&directory)?.as_path()) {
                return Err(denied());
            }
            directory_access(&child, false)?;
            if super::super::related_path(&directory.metadata()?) {
                return Err(denied());
            }
        }
        if redirect {
            *links = links.checked_sub(1).ok_or_else(denied)?;
            let target = std::fs::read_link(&physical)?;
            physical.pop();
            let target = physical.join(target);
            physical = protect_chain(&target, shared.then_some(target.as_path()), links)?;
        }
    }
    Ok(physical)
}

/// Read the owner and effective grants from the same directory handle that
/// we checked for reparse points. Return whether ProgramData needs its
/// protected child to rule out a future in-place reparse point.
fn directory_access(file: &File, program_data: bool) -> io::Result<bool> {
    let mut owner = PSID::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the file handle and out pointers are live. The owner and the
    // ACEs returned by GetAce live in descriptor until _allocation is dropped.
    unsafe {
        GetSecurityInfo(
            HANDLE(file.as_raw_handle()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            Some(&mut descriptor),
        )
        .ok()
        .map_err(other)?;
        let _allocation = Allocation(HLOCAL(descriptor.0));
        if owner.0.is_null() || !trusted(&sid_text(owner)?) || dacl.is_null() {
            return Err(denied());
        }
        let mut needs_child = false;
        for index in 0..u32::from((*dacl).AceCount) {
            let mut ptr = std::ptr::null_mut();
            GetAce(dacl, index, &mut ptr).map_err(other)?;
            let header = ptr.cast::<ACE_HEADER>().read_unaligned();
            // Inherit-only ACEs do not apply here. Deny ACEs never grant
            // access; unknown effective ACE types are refused.
            if u32::from(header.AceFlags) & INHERIT_ONLY_ACE.0 != 0 || header.AceType == 1 {
                continue;
            }
            if header.AceType != 0 || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
            {
                return Err(denied());
            }
            let ace = &*ptr.cast::<ACCESS_ALLOWED_ACE>();
            let sid = sid_text(PSID((&raw const ace.SidStart).cast_mut().cast()))?;
            needs_child |= allowed_access(&sid, ace.Mask, program_data)?;
        }
        Ok(needs_child)
    }
}

fn final_path(file: &File) -> io::Result<PathBuf> {
    let mut buffer = vec![0u16; 512];
    loop {
        // SAFETY: the handle and the buffer are live for the duration of the
        // call. The return value is checked before using it as a slice bound.
        let size = unsafe {
            GetFinalPathNameByHandleW(
                HANDLE(file.as_raw_handle()),
                &mut buffer,
                FILE_NAME_NORMALIZED,
            )
        } as usize;
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        if size < buffer.len() {
            return Ok(PathBuf::from(OsString::from_wide(&buffer[..size])));
        }
        buffer.resize(size, 0);
    }
}

pub(super) fn validate_directory(path: &Path) -> io::Result<()> {
    directory_access(&open_directory(path)?, false)?;
    Ok(())
}

pub(super) fn validate_parent(leaf: &Path, program_data: Option<&Path>) -> io::Result<()> {
    let parent = leaf.parent().ok_or_else(denied)?;
    let physical = protect_chain(parent, program_data, &mut 32)?;
    if parent.canonicalize()? != physical.canonicalize()? {
        return Err(denied());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_directory_grants_keep_stock_creation_rights() {
        let users = "S-1-5-32-545";
        let authenticated_users = "S-1-5-11";
        assert!(!allowed_access(users, 0x0012_00a9, false).unwrap());
        assert!(!allowed_access(authenticated_users, FILE_ADD_SUBDIRECTORY.0, false).unwrap());
        assert!(allowed_access(users, 0x0000_0116, true).unwrap());
        assert!(allowed_access(users, 0x0000_0116, false).is_err());
        assert!(!allowed_access(TRUSTED_INSTALLER, 0x001f_01ff, false).unwrap());
        assert!(!trusted("S-1-5-21-1-2-3-1001"));
    }

    #[test]
    fn untrusted_grants_cannot_replace_an_existing_path_component() {
        use ::windows::Win32::{
            Foundation::{GENERIC_ALL, GENERIC_WRITE},
            Storage::FileSystem::{DELETE, FILE_DELETE_CHILD, WRITE_DAC, WRITE_OWNER},
        };
        for right in [
            FILE_DELETE_CHILD.0,
            DELETE.0,
            WRITE_DAC.0,
            WRITE_OWNER.0,
            GENERIC_ALL.0,
            GENERIC_WRITE.0,
        ] {
            let program_data_users = 0x0000_0116 | right;
            assert!(allowed_access("S-1-5-32-545", program_data_users, true).is_err());
            assert!(allowed_access("S-1-1-0", right, false).is_err());
        }
    }
}
