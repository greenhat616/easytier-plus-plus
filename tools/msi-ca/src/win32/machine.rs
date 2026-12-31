//! Resolve machine paths without consulting the caller's environment, profile or registry hive.
use super::{acl, wide};
use crate::{
    Result,
    policy::{Access, Target, account, directory},
    require,
};
use std::{
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND},
    Globalization::{CSTR_EQUAL, CompareStringOrdinal},
    System::{
        Registry::{
            HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, RRF_NOEXPAND, RRF_RT_REG_DWORD,
            RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
        },
        SystemInformation::GetSystemDirectoryW,
    },
};

const PACKAGE: &str = r"SOFTWARE\EasytierPP.Package";
const APP: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\edpp-ctl.exe";

pub(super) fn same(a: &Path, b: &Path) -> bool {
    // SAFETY: both absolute paths are terminated and remain alive during comparison.
    unsafe { CompareStringOrdinal(wide(a).as_ptr(), -1, wide(b).as_ptr(), -1, 1) == CSTR_EQUAL }
}

fn value(key: &str, name: &str) -> Result<Option<String>> {
    let mut buf = vec![0u16; 32768];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: the buffer size is in bytes. Expansion is disabled even for REG_EXPAND_SZ.
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if matches!(code, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    require(
        code == 0 && size >= 2 && size.is_multiple_of(2),
        "Cannot read machine registration",
    )?;
    let text = &buf[..size as usize / 2 - 1];
    require(!text.contains(&0), "Unexpected registry string")?;
    Ok(Some(
        String::from_utf16(text).map_err(|_| "Invalid registry string")?,
    ))
}

fn service_key(name: &str) -> Vec<u16> {
    wide(format!(r"SYSTEM\CurrentControlSet\Services\{name}"))
}

pub(super) fn registered(name: &str) -> Result<bool> {
    let mut key = null_mut();
    // SAFETY: fixed machine key, valid output handle closed on success.
    unsafe {
        match RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            service_key(name).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        ) {
            0 => {
                RegCloseKey(key);
                Ok(true)
            }
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(false),
            _ => Err("Cannot inspect service key"),
        }
    }
}

pub(super) fn pending(name: &str) -> Result<bool> {
    let mut flag = 0u32;
    // SAFETY: the requested value must be one DWORD and the output is four bytes.
    match unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            service_key(name).as_ptr(),
            wide("DeleteFlag").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut flag).cast(),
            &mut 4,
        )
    } {
        0 => Ok(flag != 0),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(false),
        _ => Err("Cannot inspect service deletion"),
    }
}

pub(super) struct Machine {
    pub system: PathBuf,
    pub programs: PathBuf,
    pub data: PathBuf,
    pub payload: PathBuf,
    installed: bool,
}

impl Machine {
    pub fn read() -> Result<Self> {
        let mut buf = vec![0u16; 32768];
        // SAFETY: writable UTF-16 buffer and matching capacity in characters.
        let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        require(n > 0 && n < buf.len(), "Missing system directory")?;
        let text = String::from_utf16(&buf[..n]).map_err(|_| "Invalid system directory")?;
        let system = directory(&text)?;
        let location = |key, name| {
            let raw = value(key, name)?.ok_or("Missing machine location")?;
            if raw
                .get(..13)
                .is_some_and(|s| s.eq_ignore_ascii_case("%SystemDrive%"))
            {
                directory(&format!("{}{}", &text[..2], &raw[13..]))
            } else {
                directory(&raw)
            }
        };
        let programs = location(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion",
            "ProgramFilesDir",
        )?;
        let data = location(
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList",
            "ProgramData",
        )?;
        let registration = value(PACKAGE, "InstallDir")?;
        let installed = registration.is_some();
        let payload = match registration {
            Some(p) => directory(&p)?,
            None => programs.join("Easytier++"),
        };
        Ok(Self {
            system,
            programs,
            data,
            payload,
            installed,
        })
    }
    pub fn host(&self) -> PathBuf {
        self.payload.join("edpp-host.exe")
    }

    pub fn claimed(&self, path: &Path) -> Result<bool> {
        if !same(path, &self.payload) {
            return Ok(false);
        }
        if self.installed {
            return Ok(true);
        }
        Ok(
            value(APP, "")?.is_some_and(|p| same(Path::new(&p), &path.join("edpp-ctl.exe")))
                && value(APP, "Path")?.is_some_and(|p| {
                    same(Path::new(&p), path) || same(Path::new(&p), &path.join(""))
                }),
        )
    }

    pub fn validate(&self, target: &Target, inspect: bool) -> Result<()> {
        let path = &target.path;
        require(
            !self.installed || same(path, &self.payload),
            "Unexpected registered target",
        )?;
        let create = !inspect && !target.removing;
        if !acl::parents(path, create)? {
            return Ok(());
        }
        if !acl::exists(path)? {
            if create {
                acl::create(path)?;
            }
            return Ok(());
        }
        require(
            self.installed || target.prior,
            "Select a new dedicated installation directory",
        )?;
        require(
            acl::check(path, Access::Payload)?,
            "Expected installation directory",
        )?;
        for item in target.paths()?.into_iter().chain([path.join("allow-user")]) {
            if acl::exists(&item)? {
                acl::check(&item, Access::Payload)?;
            }
        }
        Ok(())
    }

    pub fn check_payload(&self) -> Result<()> {
        require(
            self.installed
                && acl::parents(&self.payload, false)?
                && acl::check(&self.payload, Access::Payload)?,
            "Missing package registration",
        )?;
        acl::file(&self.host())?;
        let marker = self.payload.join("package-managed-service");
        acl::file(&marker)?;
        require(
            std::fs::metadata(marker)
                .map_err(|_| "Missing marker")?
                .len()
                == 0,
            "Invalid package marker",
        )
    }

    pub fn protect(&self, target: &Target) -> Result<()> {
        require(same(&target.path, &self.payload), "Unexpected package path")?;
        self.check_payload()?;
        let items = target.paths()?;
        for item in &items {
            acl::check(item, Access::Payload)?;
        }
        acl::protect(&self.payload)?;
        for item in items {
            acl::protect(&item)?;
        }
        if let Some(user) = value(PACKAGE, "InitialUser")?.filter(|s| !s.is_empty()) {
            require(account(&user), "Invalid initial account")?;
            let path = self.payload.join("allow-user");
            if acl::exists(&path)? {
                acl::file(&path)?;
            }
            std::fs::write(&path, user).map_err(|_| "Cannot write initial account")?;
            acl::protect(&path)?;
        }
        Ok(())
    }
}
