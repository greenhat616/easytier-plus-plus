//! Machine repair sources. Keep the trusted directory and source pinned while MSI runs.
use super::{
    Manifest, Result, check,
    engine::{nonce, private},
    hash, package, require, string, wide,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        Authorization::{ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT},
        *,
    },
    Storage::FileSystem::*,
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFilesX64, SHGetKnownFolderPath},
};

pub(super) fn folder(programs: bool) -> Result<PathBuf> {
    let mut ptr = null_mut();
    let id = if programs {
        FOLDERID_ProgramFilesX64
    } else {
        FOLDERID_ProgramData
    };
    // SAFETY: successful lookup returns a terminated task-allocator string.
    unsafe {
        require(SHGetKnownFolderPath(&id, 0, null_mut(), &mut ptr) == 0)?;
        let mut n = 0;
        while *ptr.add(n) != 0 {
            n += 1
        }
        let path = PathBuf::from(string(std::slice::from_raw_parts(ptr, n)));
        CoTaskMemFree(ptr.cast());
        Ok(path)
    }
}
fn secure(file: &File, private: bool, folder: bool) -> Result<()> {
    let h = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut sd = null_mut();
    let mut installer = null_mut();
    // SAFETY: kernel returns validated descriptors, ACE pointers and owner remain borrowed
    // until LocalFree. Access only standard allow ACE bodies and reject unknown ACE types.
    unsafe {
        require(
            GetFileInformationByHandle(h, &mut info) != 0
                && info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
                && (folder || info.nNumberOfLinks == 1),
        )?;
        check(GetSecurityInfo(
            h,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        ))?;
        let valid = (|| {
            require(
                ConvertStringSidToSidW(
                    wide("S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464").as_ptr(),
                    &mut installer,
                ) != 0,
            )?;
            let trusted = |sid: PSID| {
                !sid.is_null()
                    && (IsWellKnownSid(sid, WinLocalSystemSid) != 0
                        || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
                        || EqualSid(sid, installer) != 0)
            };
            require(trusted(owner) && !acl.is_null())?;
            for i in 0..(*acl).AceCount {
                let mut ace = null_mut();
                require(GetAce(acl, i.into(), &mut ace) != 0)?;
                let header = &*ace.cast::<ACE_HEADER>();
                if header.AceType == 1 || header.AceFlags & 8 != 0 {
                    continue;
                }
                require(header.AceType == 0)?;
                let allow = &*ace.cast::<ACCESS_ALLOWED_ACE>();
                // On existing ancestors, creation of unrelated children is harmless.
                let dangerous = 0x500d_0040;
                if private || allow.Mask & dangerous != 0 {
                    require(trusted(
                        std::ptr::addr_of!(allow.SidStart).cast_mut().cast(),
                    ))?
                }
            }
            Ok(())
        })();
        LocalFree(sd);
        LocalFree(installer);
        valid
    }
}
fn pin(dir: &Path, private: bool) -> Result<File> {
    let f = OpenOptions::new()
        .access_mode(0x20080)
        .share_mode(3)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)
        .map_err(|_| 5u32)?;
    secure(&f, private, true)?;
    Ok(f)
}
pub(super) struct Source {
    pub path: PathBuf,
    pub log: PathBuf,
    _dirs: Vec<File>,
    _lock: File,
}
impl Source {
    pub fn open(m: &Manifest) -> Result<Self> {
        let mut dir = folder(false)?;
        let mut dirs = vec![];
        for parent in dir.ancestors() {
            dirs.push(pin(parent, false)?)
        }
        dir.push(format!(
            "Setup-{}-{}-{}",
            m.brand.upgrade,
            m.id.package,
            &m.hash[..16]
        ));
        // SAFETY: atomically assign the owner and protected ACL, then verify even existing directories.
        let created = private("O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", |a| unsafe {
            CreateDirectoryW(wide(&dir).as_ptr(), a) != 0 || GetLastError() == ERROR_ALREADY_EXISTS
        })?;
        require(created)?;
        dirs.push(pin(&dir, true)?);
        let path = dir.join("source.msi");
        if !path.try_exists().map_err(|_| 5u32)? {
            let pending = dir.join(format!("source-{}.msi.part", nonce()?));
            // SAFETY: CREATE_NEW inside pinned directory. Transfer the exclusive write handle once.
            let mut out = private("O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)", |a| unsafe {
                let h = CreateFileW(
                    wide(&pending).as_ptr(),
                    0x40000000,
                    0,
                    a,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                );
                if h == INVALID_HANDLE_VALUE {
                    Err(GetLastError())
                } else {
                    Ok(File::from_raw_handle(h))
                }
            })??;
            let result = out
                .write_all(package::bytes()?)
                .and_then(|_| out.sync_all());
            drop(out);
            // SAFETY: MoveFile never replaces a file published by a concurrent worker.
            if result.is_err()
                || unsafe { MoveFileW(wide(&pending).as_ptr(), wide(&path).as_ptr()) } == 0
            {
                let _ = fs::remove_file(&pending);
                return Err(if result.is_err() { 112 } else { 1618 });
            }
        }
        let mut lock = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .map_err(|_| 5u32)?;
        secure(&lock, true, false)?;
        require(lock.metadata().map_err(|_| 5u32)?.len() == m.length)?;
        let mut data = vec![];
        lock.read_to_end(&mut data).map_err(|_| 5u32)?;
        require(hash(&data) == m.hash && super::signer_for_file(&path, &lock)? == m.signer)?;
        Ok(Self {
            path,
            log: dir.join(format!("{}.log", nonce()?)),
            _lock: lock,
            _dirs: dirs,
        })
    }
    /// Only rotate log files in the verified, pinned, administrator-only package directory.
    pub fn finish(self, removed: bool) {
        if let Some(dir) = self.path.parent()
            && let Ok(entries) = fs::read_dir(dir)
        {
            let mut logs: Vec<_> = entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name();
                    let stem = name.to_str()?.strip_suffix(".log")?;
                    if stem.len() != 32
                        || !stem.bytes().all(|c| c.is_ascii_hexdigit())
                        || !entry.file_type().ok()?.is_file()
                    {
                        return None;
                    }
                    Some((entry.metadata().ok()?.modified().ok()?, entry.path()))
                })
                .collect();
            logs.sort_unstable_by_key(|item| std::cmp::Reverse(item.0));
            for (index, (time, path)) in logs.into_iter().enumerate() {
                if index >= 3 || time.elapsed().is_ok_and(|age| age.as_secs() > 7 * 86400) {
                    let _ = fs::remove_file(path);
                }
            }
        }
        if removed {
            drop(self._lock);
            let _ = fs::remove_file(&self.path);
            drop(self._dirs);
            if let Some(dir) = self.path.parent() {
                let _ = fs::remove_dir(dir);
            }
        }
    }
}
