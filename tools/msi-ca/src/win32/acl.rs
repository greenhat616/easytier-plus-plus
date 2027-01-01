//! Inspect the opened object, including its link count, before trusting its owner and DACL.
use super::wide;
use crate::{
    Result,
    policy::{Access, trusted},
    require,
};
use std::{
    ffi::c_void,
    fs::OpenOptions,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SetSecurityInfo,
        },
        DACL_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
        GetSecurityDescriptorOwner, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, GetFileInformationByHandle, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
    },
    System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, MAXIMUM_ALLOWED},
};

struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the SID/descriptor conversion APIs and GetSecurityInfo return LocalAlloc buffers.
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn security(directory: bool) -> Result<Local> {
    let flags = if directory { "OICI" } else { "" };
    let text = wide(format!(
        "O:SYD:P(A;{flags};FA;;;SY)(A;{flags};FA;;;BA)(A;{flags};FRFX;;;BU)(A;{flags};RC;;;OW)"
    ));
    let mut sd = null_mut();
    // SAFETY: fixed terminated SDDL, writable output, optional length omitted.
    require(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        } != 0,
        "Cannot create security descriptor",
    )?;
    Ok(Local(sd))
}

pub(super) fn create(path: &Path) -> Result<()> {
    let sd = security(true)?;
    let attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    // SAFETY: descriptor and path outlive this call. A competing creation must fail.
    require(
        unsafe { CreateDirectoryW(wide(path).as_ptr(), &attrs) } != 0,
        "Cannot create protected directory",
    )?;
    let (dir, protected) = inspect(path, Access::Payload, false)?;
    require(
        dir && protected
            && std::fs::read_dir(path)
                .map_err(|_| "Cannot inspect new directory")?
                .next()
                .is_none(),
        "Cannot secure dedicated directory",
    )
}

fn sid(p: PSID) -> Result<String> {
    let mut raw = null_mut();
    // SAFETY: the owner or allowed ACE SID is inside the live OS-provided descriptor.
    require(
        !p.is_null() && unsafe { ConvertSidToStringSidW(p, &mut raw) } != 0,
        "Invalid SID",
    )?;
    let _guard = Local(raw.cast());
    // SAFETY: the successful conversion guarantees a terminated UTF-16 string.
    unsafe {
        let mut n = 0;
        while *raw.add(n) != 0 {
            n += 1;
        }
        String::from_utf16(std::slice::from_raw_parts(raw, n)).map_err(|_| "Invalid SID text")
    }
}

fn inspect(path: &Path, access: Access, protect: bool) -> Result<(bool, bool)> {
    // SetSecurityInfo documents MAXIMUM_ALLOWED as suppressing inheritance
    // propagation to unrelated children. Protect each known payload item explicitly.
    let rights = if protect
        && std::fs::symlink_metadata(path)
            .map_err(|_| "Missing payload")?
            .is_dir()
    {
        MAXIMUM_ALLOWED
    } else if protect {
        FILE_READ_ATTRIBUTES | READ_CONTROL | WRITE_OWNER | WRITE_DAC
    } else {
        FILE_READ_ATTRIBUTES | READ_CONTROL
    };
    let file = OpenOptions::new()
        .access_mode(rights)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| "Cannot open protected path")?;
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: borrowed file handle and a correctly sized output.
    require(
        unsafe { GetFileInformationByHandle(handle, &mut info) } != 0,
        "Cannot query path",
    )?;
    let directory = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    require(
        info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && (directory || info.nNumberOfLinks == 1),
        "Refusing linked path",
    )?;
    let (mut owner, mut acl, mut sd) = (null_mut(), null_mut(), null_mut());
    let fields = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    // SAFETY: the handle has READ_CONTROL. Owner and DACL borrow the returned descriptor.
    require(
        unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                fields,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut sd,
            )
        } == 0,
        "Cannot read permissions",
    )?;
    let _guard = Local(sd);
    require(!acl.is_null(), "Missing DACL")?;
    let mut restricted = false;
    // SAFETY: GetSecurityInfo returned this non-null ACL. Only read the concrete ACE
    // after checking the type. The descriptor stays live throughout enumeration.
    unsafe {
        for index in 0..(*acl).AceCount {
            let mut ptr = null_mut();
            require(
                GetAce(acl, index.into(), &mut ptr) != 0,
                "Invalid permission",
            )?;
            let header = &*ptr.cast::<ACE_HEADER>();
            if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0
                || u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE
            {
                continue;
            }
            require(
                u32::from(header.AceType) == ACCESS_ALLOWED_ACE_TYPE
                    && header.AceSize as usize >= size_of::<ACCESS_ALLOWED_ACE>(),
                "Unknown permission",
            )?;
            let ace = &*ptr.cast::<ACCESS_ALLOWED_ACE>();
            let who = sid((&raw const ace.SidStart).cast_mut().cast())?;
            if trusted(&who) {
                continue;
            }
            if who == "S-1-3-4" && ace.Mask == READ_CONTROL {
                restricted = true;
                continue;
            }
            require(access.permits(ace.Mask), "Unsafe permissions")?;
        }
    }
    require(
        access.owner(&sid(owner)?, directory, restricted),
        "Unsafe owner",
    )?;
    let mut control = 0;
    // SAFETY: live descriptor and writable control and revision.
    require(
        unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut 0) } != 0,
        "Cannot query descriptor",
    )?;
    if protect {
        let policy = security(directory)?;
        let mut present = 0;
        // SAFETY: both outputs borrow the local SDDL descriptor until SetSecurityInfo
        // returns. The file handle has WRITE_OWNER and WRITE_DAC.
        unsafe {
            require(
                GetSecurityDescriptorOwner(policy.0, &mut owner, &mut 0) != 0
                    && GetSecurityDescriptorDacl(policy.0, &mut present, &mut acl, &mut 0) != 0
                    && present != 0
                    && !acl.is_null(),
                "Invalid payload security",
            )?;
            require(
                SetSecurityInfo(
                    handle,
                    SE_FILE_OBJECT,
                    fields | PROTECTED_DACL_SECURITY_INFORMATION,
                    owner,
                    null_mut(),
                    acl,
                    null(),
                ) == 0,
                "Cannot protect payload",
            )?;
        }
    }
    Ok((directory, control & SE_DACL_PROTECTED != 0))
}

pub(super) fn check(path: &Path, access: Access) -> Result<bool> {
    Ok(inspect(path, access, false)?.0)
}
pub(super) fn file(path: &Path) -> Result<()> {
    require(!check(path, Access::Payload)?, "Expected a regular file")
}
pub(super) fn protect(path: &Path) -> Result<()> {
    inspect(path, Access::Payload, true).map(|_| ())
}

pub(super) fn parents(path: &Path, create_missing: bool) -> Result<bool> {
    let parents: Vec<_> = path.ancestors().skip(1).collect();
    for parent in parents.into_iter().rev() {
        if !exists(parent)? {
            if !create_missing {
                return Ok(false);
            }
            create(parent)?;
        }
        let access = if parent.parent().is_none() {
            Access::Root
        } else {
            Access::Parent
        };
        require(check(parent, access)?, "Expected parent directory")?;
    }
    Ok(true)
}

pub(super) fn exists(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err("Cannot inspect machine path"),
    }
}

pub(super) fn tree(root: &Path) -> Result<()> {
    require(
        parents(root, false)? && check(root, Access::Payload)?,
        "Missing legacy directory",
    )?;
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).map_err(|_| "Cannot enumerate legacy directory")? {
            let path = entry.map_err(|_| "Cannot read legacy entry")?.path();
            if check(&path, Access::PreviousChild)? {
                dirs.push(path);
            }
        }
    }
    Ok(())
}
