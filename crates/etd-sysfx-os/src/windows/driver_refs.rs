use super::{WinError, registry::Key};
use crate::OsError;
use ::windows::{
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SERVICE_DOES_NOT_EXIST, HANDLE},
        Storage::FileSystem::{
            FILE_ID_INFO, FILE_READ_ATTRIBUTES, FileIdInfo, GetFileInformationByHandleEx,
            GetLogicalDriveStringsW, QueryDosDeviceW,
        },
        System::{
            Registry::{
                HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_READ, REG_DWORD, REG_EXPAND_SZ, REG_SZ,
            },
            Services::*,
            SystemInformation::GetSystemWindowsDirectoryW,
        },
    },
    core::PCWSTR,
};
use std::{
    fs, io,
    os::windows::io::AsRawHandle,
    path::{Component, Path, PathBuf, Prefix},
};

struct ServiceHandle(SC_HANDLE);
impl Drop for ServiceHandle {
    fn drop(&mut self) {
        // SAFETY: this handle is owned by the wrapper.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

fn error(message: impl Into<String>) -> WinError {
    WinError::invalid(message)
}
fn io_error(e: io::Error) -> WinError {
    error(e.to_string())
}
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}
fn decode(value: &[u16]) -> Result<String, WinError> {
    String::from_utf16(value).map_err(|_| error("invalid driver path encoding"))
}
fn nul_string(value: &[u16]) -> Result<String, WinError> {
    decode(
        &value[..value
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(|| error("unterminated driver path"))?],
    )
}

// SCM returns pointers into its caller-owned buffer. Validate bounds and
// alignment before reading them.
fn buffer_string(buf: &[usize], ptr: *const u16) -> Result<String, WinError> {
    let begin = buf.as_ptr() as usize;
    let bytes = std::mem::size_of_val(buf);
    let offset = (ptr as usize)
        .checked_sub(begin)
        .ok_or_else(|| error("invalid SCM string pointer"))?;
    if offset >= bytes || !offset.is_multiple_of(2) {
        return Err(error("invalid SCM string pointer"));
    }
    // SAFETY: the checked pointer/range lies within the initialized buffer.
    let slice = unsafe { std::slice::from_raw_parts(ptr, (bytes - offset) / 2) };
    nul_string(slice)
}

/// The SCM configuration of an open service.
struct ServiceConfig {
    service_type: u32,
    start_type: u32,
    image: String,
}

fn service_config(service: &ServiceHandle) -> Result<ServiceConfig, WinError> {
    let mut needed = 0;
    // SAFETY: documented size query with a valid output pointer.
    let first = unsafe { QueryServiceConfigW(service.0, None, 0, &mut needed) };
    if !first.is_err_and(|e| e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult()) || needed == 0 {
        return Err(error("cannot query driver service configuration size"));
    }
    let mut buffer = vec![0usize; (needed as usize).div_ceil(std::mem::size_of::<usize>())];
    // SAFETY: buffer is aligned, initialized and large enough for the reported size.
    unsafe {
        QueryServiceConfigW(
            service.0,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }
    .map_err(WinError::windows)?;
    // SAFETY: successful query wrote a QUERY_SERVICE_CONFIGW to the aligned buffer.
    let config = unsafe { &*buffer.as_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
    let image = if config.lpBinaryPathName.0.is_null() {
        String::new()
    } else {
        buffer_string(&buffer, config.lpBinaryPathName.0)?
    };
    Ok(ServiceConfig {
        service_type: config.dwServiceType.0,
        start_type: config.dwStartType.0,
        image,
    })
}

/// One registered service as the shared-driver observer reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DriverService {
    pub name: String,
    pub service_type: u32,
    pub start_type: u32,
    /// As registered (may be relative or unexpanded); the file need not
    /// exist.
    pub image: String,
    pub state: u32,
}

impl DriverService {
    /// Canonical detail recorded with the observation.
    pub fn detail(&self) -> String {
        let start = match self.start_type {
            0 => "boot",
            1 => "system",
            2 => "auto",
            3 => "demand",
            4 => "disabled",
            _ => "other",
        };
        let state = match self.state {
            1 => "stopped",
            2 => "start_pending",
            3 => "stop_pending",
            4 => "running",
            5 => "continue_pending",
            6 => "pause_pending",
            7 => "paused",
            _ => "other",
        };
        serde_json::json!({
            "name": self.name,
            "service_type": self.service_type,
            "driver": self.service_type & SERVICE_DRIVER.0 != 0,
            "start_type": start,
            "image_path": self.image,
            "state": state,
        })
        .to_string()
    }
}

/// A service registration by name, from SCM (`OpenServiceW` +
/// `QueryServiceConfigW` + `QueryServiceStatus`), whatever its start type
/// and whether or not its image file exists, cross-checked with
/// `HKLM\SYSTEM\CurrentControlSet\Services\<name>`. Absent from both:
/// `None`. Present in only one, a type that differs, or SCM refusing the
/// query: an error, never `None` (WMI `Win32_SystemDriver` omits disabled
/// drivers without a file, G2 topic#42 msg#1126).
pub(super) fn driver_service(name: &str) -> Result<Option<DriverService>, WinError> {
    // SAFETY: null names select the local active SCM database.
    let manager = ServiceHandle(
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
            .map_err(WinError::windows)?,
    );
    let wide_name = wide(name);
    // SAFETY: the name is NUL-terminated and the manager is live.
    let opened = unsafe {
        OpenServiceW(
            manager.0,
            PCWSTR(wide_name.as_ptr()),
            SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS,
        )
    };
    let scm = match opened {
        Ok(handle) => {
            let service = ServiceHandle(handle);
            let config = service_config(&service)?;
            let mut status = SERVICE_STATUS::default();
            // SAFETY: the handle is live and `status` is a valid output.
            unsafe { QueryServiceStatus(service.0, &mut status) }.map_err(WinError::windows)?;
            Some((config, status.dwCurrentState.0))
        }
        Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => None,
        Err(e) => return Err(WinError::windows(e)),
    };
    let services = Key::open(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Services",
        KEY_READ,
    )?
    .ok_or_else(|| error("SCM registry database unavailable"))?;
    let registered = match Key::open(services.0, name, KEY_QUERY_VALUE)? {
        None => None,
        Some(key) => match key.read("Type")? {
            Some(kind) if kind.ty == REG_DWORD && kind.bytes.len() == 4 => Some(
                u32::from_le_bytes(kind.bytes.try_into().expect("checked size")),
            ),
            _ => {
                return Err(error(format!(
                    "service registration {name} has no valid Type"
                )));
            }
        },
    };
    match (scm, registered) {
        (None, None) => Ok(None),
        (Some((config, state)), Some(kind)) if kind == config.service_type => {
            Ok(Some(DriverService {
                name: name.into(),
                service_type: config.service_type,
                start_type: config.start_type,
                image: config.image,
                state,
            }))
        }
        (Some((config, _)), Some(kind)) => Err(error(format!(
            "service {name}: SCM type {:#x}, registry Type {kind:#x}",
            config.service_type
        ))),
        (Some(_), None) => Err(error(format!(
            "service {name} is known to SCM but has no registry key"
        ))),
        (None, Some(_)) => Err(error(format!(
            "service {name} has a registry key but SCM does not know it (pending deletion or reboot)"
        ))),
    }
}

type ImageResult = Result<Option<String>, WinError>;
fn registry_image(services: &Key, name: &str) -> ImageResult {
    let key = Key::open(services.0, name, KEY_QUERY_VALUE)?
        .ok_or_else(|| error("service registration changed during enumeration"))?;
    let Some(kind) = key.read("Type")? else {
        return Ok(None);
    };
    // When a stale key has a malformed type, still resolve its image path:
    // an image provably outside the bundle poses no risk regardless of type.
    if kind.ty == REG_DWORD && kind.bytes.len() == 4 {
        let kind = u32::from_le_bytes(kind.bytes.try_into().expect("checked size"));
        if kind & SERVICE_DRIVER.0 == 0 {
            return Ok(None);
        }
    }
    let default = || format!(r"System32\Drivers\{name}.sys");
    let path = match key.read("ImagePath")? {
        None => default(),
        Some(value) => {
            if !matches!(value.ty, REG_SZ | REG_EXPAND_SZ) || !value.bytes.len().is_multiple_of(2) {
                return Err(error(format!("invalid driver ImagePath for {name}")));
            }
            let units: Vec<_> = value
                .bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|chunk| u16::from_le_bytes(*chunk))
                .collect();
            // RegQueryValueEx does not promise a terminator, even for REG_SZ.
            let end = units
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(units.len());
            if units[end..].iter().any(|unit| *unit != 0) {
                return Err(error(format!("ambiguous driver ImagePath for {name}")));
            }
            let path = decode(&units[..end])?;
            if path.is_empty() { default() } else { path }
        }
    };
    Ok(Some(path))
}

pub(super) fn windows_dir() -> Result<PathBuf, WinError> {
    let mut buffer = vec![0u16; 32768];
    // SAFETY: buffer is writable.
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if n == 0 || n >= buffer.len() {
        return Err(error("cannot determine Windows directory"));
    }
    Ok(PathBuf::from(decode(&buffer[..n])?))
}

fn strip_prefix_ci<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .filter(|part| part.eq_ignore_ascii_case(prefix))
        .map(|_| &value[prefix.len()..])
}

// Translate NT volume names into mounted DOS drive names when available.
fn device_path(value: &str) -> Result<PathBuf, WinError> {
    let mut drives = vec![0u16; 32768];
    // SAFETY: writable buffer.
    let n = unsafe { GetLogicalDriveStringsW(Some(&mut drives)) } as usize;
    if n == 0 || n >= drives.len() {
        return Err(error("cannot enumerate drive aliases"));
    }
    for drive in drives[..n].split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let drive = decode(drive)?;
        let letter = wide(drive.trim_end_matches('\\'));
        let mut target = vec![0u16; 32768];
        // SAFETY: letter is NUL-terminated, target is writable.
        let n = unsafe { QueryDosDeviceW(PCWSTR(letter.as_ptr()), Some(&mut target)) };
        if n == 0 {
            continue;
        }
        let target = nul_string(&target)?;
        if let Some(tail) = strip_prefix_ci(value, &target).and_then(|tail| tail.strip_prefix('\\'))
        {
            return Ok(PathBuf::from(drive).join(tail));
        }
    }
    // Unmounted volumes still have a global NT namespace. Canonicalization
    // must succeed there; otherwise the caller cannot rule out an alias.
    Ok(PathBuf::from(format!(r"\\?\GLOBALROOT{value}")))
}

fn machine_var(name: &str) -> Result<String, WinError> {
    let environment = Key::open(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        KEY_QUERY_VALUE,
    )?
    .ok_or_else(|| error("machine environment registry unavailable"))?;
    let value = environment
        .read(name)?
        .ok_or_else(|| error(format!("unknown machine environment variable {name}")))?;
    if !matches!(value.ty, REG_SZ | REG_EXPAND_SZ) || !value.bytes.len().is_multiple_of(2) {
        return Err(error(format!(
            "invalid machine environment variable {name}"
        )));
    }
    let units: Vec<_> = value
        .bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|unit| u16::from_le_bytes(*unit))
        .collect();
    let end = units
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(units.len());
    if units[end..].iter().any(|unit| *unit != 0) {
        return Err(error(format!(
            "ambiguous machine environment variable {name}"
        )));
    }
    decode(&units[..end])
}

fn expand_vars(value: &str, system_root: &Path) -> Result<String, WinError> {
    let mut value = value.to_owned();
    // Expand Windows environment syntax (case-insensitive on Windows).
    // Bound recursion to fail closed on a cyclic environment value.
    for _ in 0..16 {
        let Some(start) = value.find('%') else {
            return Ok(value);
        };
        let Some(end) = value[start + 1..].find('%').map(|n| start + 1 + n) else {
            return Ok(value); // an unmatched percent is an ordinary filename character
        };
        let name = &value[start + 1..end];
        let replacement =
            if name.eq_ignore_ascii_case("SystemRoot") || name.eq_ignore_ascii_case("windir") {
                system_root.to_string_lossy().into_owned()
            } else if name.eq_ignore_ascii_case("SystemDrive") {
                system_root
                    .ancestors()
                    .last()
                    .ok_or_else(|| error("invalid Windows directory"))?
                    .to_string_lossy()
                    .trim_end_matches('\\')
                    .to_owned()
            } else {
                machine_var(name)?
            };
        value.replace_range(start..=end, &replacement);
    }
    Err(error("cyclic driver path environment expansion"))
}

fn image_path(raw: &str, system_root: &Path) -> Result<PathBuf, WinError> {
    let raw = raw.trim();
    let raw = if let Some(quoted) = raw.strip_prefix('"') {
        quoted
            .strip_suffix('"')
            .ok_or_else(|| error("ambiguous quoted driver image path"))?
    } else {
        raw
    };
    let value = raw.replace('/', "\\");
    let value = strip_prefix_ci(&value, r"\??\").unwrap_or(&value);
    let path = if let Some(tail) = strip_prefix_ci(value, r"\SystemRoot\") {
        system_root.join(tail)
    } else if strip_prefix_ci(value, r"\Device\").is_some() {
        device_path(value)?
    } else if strip_prefix_ci(value, "Volume{").is_some() {
        PathBuf::from(format!(r"\\?\{value}"))
    } else if let Some(tail) = strip_prefix_ci(value, r"UNC\") {
        PathBuf::from(format!(r"\\{tail}"))
    } else {
        let path = PathBuf::from(value);
        if path.is_absolute() {
            path
        } else if path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_)))
        {
            return Err(error(format!("ambiguous driver image path: {raw}")));
        } else {
            system_root.join(path)
        }
    };
    if !path.is_absolute() {
        return Err(error(format!("cannot normalize driver image path: {raw}")));
    }
    // Canonicalize dot components, without resolving filesystem aliases yet.
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir => {
                if !normalized.pop() || !normalized.is_absolute() {
                    return Err(error(format!("driver path escapes its volume: {raw}")));
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

#[cfg(test)]
fn normalized(path: &Path) -> Result<String, WinError> {
    let path = path
        .to_str()
        .ok_or_else(|| error("non-Unicode driver path"))?;
    let path = if let Some(tail) = strip_prefix_ci(path, r"\\?\UNC\") {
        format!(r"\\{tail}")
    } else {
        strip_prefix_ci(path, r"\\?\").unwrap_or(path).to_owned()
    };
    Ok(path.to_uppercase())
}
#[cfg(test)]
fn inside(path: &str, dir: &str) -> bool {
    path == dir
        || path
            .strip_prefix(dir)
            .is_some_and(|tail| tail.starts_with('\\'))
}

type FileIdentity = (u64, [u8; 16]);

fn identity(path: &Path) -> Result<FileIdentity, WinError> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .open(path)
        .map_err(io_error)?;
    let mut info = FILE_ID_INFO::default();
    // SAFETY: file owns the live handle and info is writable.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .map_err(WinError::windows)?;
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

fn unavailable_volume(path: &Path) -> bool {
    // A local drive or NT volume which no longer exists cannot contain the
    // existing store. Do not classify access denied/network failures as absent.
    let root = match path.components().next() {
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) =>
        {
            path.ancestors().last()
        }
        _ => None,
    };
    root.is_some_and(|root| {
        fs::metadata(root).is_err_and(|e| {
            e.kind() == io::ErrorKind::NotFound || matches!(e.raw_os_error(), Some(15 | 21))
        })
    })
}

// If the image is missing, canonicalize its closest existing ancestor to
// account for directory junctions; any error other than NotFound is ambiguous.
fn canonical_even_missing(
    path: &Path,
    allow_missing_volume: bool,
) -> Result<Option<PathBuf>, WinError> {
    match fs::canonicalize(path) {
        Ok(path) => Ok(Some(path)),
        Err(e)
            if (e.kind() == io::ErrorKind::NotFound
                || matches!(e.raw_os_error(), Some(15 | 21)))
                && unavailable_volume(path) =>
        {
            if allow_missing_volume {
                Ok(None)
            } else {
                Err(error(format!(
                    "loaded driver volume is no longer available: {}",
                    path.display()
                )))
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let parent = path.parent().ok_or_else(|| io_error(e))?;
            let name = path
                .file_name()
                .ok_or_else(|| error("missing driver path name"))?;
            Ok(canonical_even_missing(parent, allow_missing_volume)?
                .map(|parent| parent.join(name)))
        }
        Err(e) => Err(io_error(e)),
    }
}

fn collect_identities(dir: &Path, identities: &mut Vec<FileIdentity>) -> Result<(), WinError> {
    use std::os::windows::fs::MetadataExt;
    let meta = fs::symlink_metadata(dir).map_err(io_error)?;
    if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
        return Err(error("not a plain kernel store directory"));
    }
    for entry in fs::read_dir(dir).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(io_error)?;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(error("reparse point inside kernel store"));
        }
        if meta.is_dir() {
            collect_identities(&path, identities)?;
        } else if meta.is_file() {
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("sys"))
            {
                identities.push(identity(&path)?);
                use std::os::windows::fs::OpenOptionsExt;
                fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(&path)
                    .map_err(io_error)?;
            }
        } else {
            return Err(error("unexpected kernel store file type"));
        }
    }
    Ok(())
}

fn referenced(dir: &Path) -> Result<Option<String>, WinError> {
    let mut identities = Vec::new();
    collect_identities(dir, &mut identities)?;
    if identities.is_empty() {
        return Ok(None);
    }
    let root = windows_dir()?;
    let services = Key::open(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Services",
        KEY_READ,
    )?
    .ok_or_else(|| error("SCM registry database unavailable"))?;
    for name in services.children()? {
        let Ok(Some(raw)) = registry_image(&services, &name) else {
            continue;
        };
        let matches = |value: &str| {
            image_path(value, &root)
                .and_then(|path| identity(&path))
                .is_ok_and(|id| identities.contains(&id))
        };
        if matches(&raw)
            || (raw.contains('%') && expand_vars(&raw, &root).is_ok_and(|v| matches(&v)))
        {
            return Ok(Some(format!("driver service {name}: {raw}")));
        }
    }
    Ok(None)
}

/// Whether a driver service image path (as SCM reports it) lies in the
/// system's driver directory or inside one of `dirs`, by [`path_within`].
/// Unparsable or ambiguous paths are not.
pub(crate) fn driver_image_within(raw: &str, dirs: &[&Path]) -> Result<bool, OsError> {
    let check = || -> Result<bool, WinError> {
        let root = windows_dir()?;
        let image = image_path(raw, &root)?;
        let drivers = root.join("System32").join("drivers");
        Ok(std::iter::once(drivers.as_path())
            .chain(dirs.iter().copied())
            .any(|dir| path_within(&image, dir)))
    };
    check().map_err(|e| OsError::Os {
        code: e.code,
        message: e.message,
    })
}

/// Whether the absolute `path` lies strictly below the existing directory
/// `dir`. Both must be plain local-drive paths (a drive letter, optionally
/// `\\?\`, then non-empty components: no `.` or `..`, no doubled or
/// trailing separator, no stream or device syntax, no component ending in a
/// dot or space). Both are then canonicalised (case, short names, links;
/// for a missing `path` its closest existing ancestor), compared component
/// by component without regard to case, and the ancestor of `path` at
/// `dir`'s depth must be the same file as `dir` (volume serial and file
/// id). Anything ambiguous or unreadable is not inside.
pub(crate) fn path_within(path: &Path, dir: &Path) -> bool {
    let check = || -> Result<bool, WinError> {
        if !plain_local(path) || !plain_local(dir) {
            return Ok(false);
        }
        let Some(path) = canonical_even_missing(path, false)? else {
            return Ok(false);
        };
        let dir = fs::canonicalize(dir).map_err(io_error)?;
        let (Some(inner), Some(outer)) = (components(&path), components(&dir)) else {
            return Ok(false);
        };
        if inner.len() <= outer.len() || inner[..outer.len()] != outer[..] {
            return Ok(false);
        }
        let ancestor = path
            .ancestors()
            .nth(inner.len() - outer.len())
            .ok_or_else(|| error("missing ancestor"))?;
        Ok(directory_identity(ancestor)? == directory_identity(&dir)?)
    };
    check().unwrap_or(false)
}

fn plain_local(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    let body = strip_prefix_ci(text, r"\\?\").unwrap_or(text);
    let bytes = body.as_bytes();
    let drive =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if !drive || body.contains('/') || body.ends_with('\\') {
        return false;
    }
    body[3..].split('\\').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.ends_with('.')
            && !part.ends_with(' ')
            && !part.contains([':', '*', '?', '"', '<', '>', '|'])
    })
}

/// Drive letter and components, upper-cased, of a canonical local path.
fn components(path: &Path) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    out.push(format!("{}:", char::from(letter).to_ascii_uppercase()))
                }
                _ => return None,
            },
            Component::RootDir => (),
            Component::Normal(part) => out.push(part.to_str()?.to_uppercase()),
            Component::CurDir | Component::ParentDir => return None,
        }
    }
    Some(out)
}

fn directory_identity(path: &Path) -> Result<FileIdentity, WinError> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_BACKUP_SEMANTICS opens a directory.
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(0x0200_0000)
        .open(path)
        .map_err(io_error)?;
    let mut info = FILE_ID_INFO::default();
    // SAFETY: file owns the live handle and info is writable.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .map_err(WinError::windows)?;
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

/// Check package drivers for exclusive access and matching service registrations.
pub fn driver_bundle_referenced(dir: &Path) -> Result<bool, OsError> {
    driver_bundle_reference(dir).map(|reference| reference.is_some())
}

/// A diagnostic for the driver reference, including its registered service
/// name when present, and the image path. No driver state is changed.
pub fn driver_bundle_reference(dir: &Path) -> Result<Option<String>, OsError> {
    referenced(dir).map_err(|e| OsError::Os {
        code: e.code,
        message: e.message,
    })
}

#[cfg(feature = "ci-test-fixtures")]
pub fn ci_short_path(path: &Path) -> Result<PathBuf, OsError> {
    use ::windows::{Win32::Storage::FileSystem::GetShortPathNameW, core::HSTRING};
    let mut buffer = vec![0u16; 32768];
    let n =
        unsafe { GetShortPathNameW(&HSTRING::from(path.as_os_str()), Some(&mut buffer)) } as usize;
    if n == 0 || n >= buffer.len() {
        return Err(OsError::Os {
            code: -1,
            message: "cannot query fixture short path".into(),
        });
    }
    use std::os::windows::ffi::OsStringExt;
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&buffer[..n])))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Containment is canonical: spoofed prefixes, `..`, doubled or
    /// trailing separators, device and UNC forms are refused; case and
    /// short names resolve to the same directory.
    #[test]
    fn path_within_compares_canonical_components_and_file_identity() {
        let dir = tempfile::tempdir().unwrap();
        let cores = dir.path().join("cores");
        let spoof = dir.path().join("cores2");
        fs::create_dir_all(cores.join("0a")).unwrap();
        fs::create_dir_all(&spoof).unwrap();
        let kernel = cores.join("0a").join("easytier-core.exe");
        fs::write(&kernel, b"fixture").unwrap();
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        let inside = |path: &str| path_within(Path::new(path), &cores);

        assert!(inside(&text(&kernel)));
        assert!(inside(&text(&cores.join("0a").join("missing.sys"))));
        assert!(inside(&text(&kernel).to_uppercase()));
        assert!(inside(&format!(r"\\?\{}", text(&kernel))));
        assert!(!inside(&text(&cores)), "the directory itself");
        assert!(!inside(&text(&spoof.join("easytier-core.exe"))));
        assert!(!inside(&format!(r"{}\..\cores2\x.exe", text(&cores))));
        assert!(!inside(&format!(r"{}\0a\..\..\cores2\x.exe", text(&cores))));
        assert!(!inside(&format!(r"{}\.\0a\x.exe", text(&cores))));
        assert!(!inside(&format!(r"{}\\0a\x.exe", text(&cores))));
        assert!(!inside(&format!(r"{}\0a\", text(&cores))));
        assert!(!inside(&format!(r"{}\0a\x.exe.", text(&cores))));
        assert!(!inside(&format!(r"{}\0a\x.exe:stream", text(&cores))));
        assert!(!inside(&text(&kernel).replace('\\', "/")));
        assert!(!inside(r"0a\easytier-core.exe"));
        assert!(!inside(r"\\server\share\cores\0a\x.exe"));
        assert!(!inside(&format!(r"\\.\{}", text(&kernel))));

        let mut short = vec![0u16; 32768];
        // SAFETY: a NUL-terminated path and a writable buffer.
        let n = unsafe {
            ::windows::Win32::Storage::FileSystem::GetShortPathNameW(
                &::windows::core::HSTRING::from(kernel.as_os_str()),
                Some(&mut short),
            )
        } as usize;
        if n > 0 && n < short.len() {
            use std::os::windows::ffi::OsStringExt;
            let short = PathBuf::from(std::ffi::OsString::from_wide(&short[..n]));
            assert!(path_within(&short, &cores), "{}", short.display());
        }
    }

    #[test]
    fn registered_missing_volume_is_absent_but_loaded_volume_is_unknown() {
        let missing = (b'A'..=b'Z')
            .map(|letter| PathBuf::from(format!(r"{}:\unused-driver.sys", char::from(letter))))
            .find(|path| unavailable_volume(path));
        if let Some(path) = missing {
            assert_eq!(canonical_even_missing(&path, true).unwrap(), None);
            assert!(canonical_even_missing(&path, false).is_err());
        }
    }

    #[test]
    fn resolves_supported_driver_path_forms_and_rejects_ambiguity() {
        let root = Path::new(r"C:\Windows");
        for raw in [
            r"\SystemRoot\System32\Drivers\Example.sys",
            r"system32\drivers\example.sys",
            r"\??\C:\Windows\System32\Drivers\Example.sys",
            r#""C:\Windows\System32\Drivers\Example.sys""#,
        ] {
            let path = image_path(raw, root).unwrap();
            assert_eq!(
                normalized(&path).unwrap(),
                r"C:\WINDOWS\SYSTEM32\DRIVERS\EXAMPLE.SYS"
            );
        }
        for raw in [
            r"..\..\example.sys",
            r"C:example.sys",
            r#" "C:\example.sys" arguments "#,
        ] {
            assert!(image_path(raw, root).is_err(), "{raw}");
        }
        assert_eq!(
            normalized(&image_path(r"drivers\example.sys", root).unwrap()).unwrap(),
            r"C:\WINDOWS\DRIVERS\EXAMPLE.SYS"
        );
        let variable = r"%SystemRoot%\System32\Drivers\Example.sys";
        assert_eq!(
            normalized(&image_path(variable, root).unwrap()).unwrap(),
            r"C:\WINDOWS\%SYSTEMROOT%\SYSTEM32\DRIVERS\EXAMPLE.SYS"
        );
        let expanded = expand_vars(variable, root).unwrap();
        assert_eq!(
            normalized(&image_path(&expanded, root).unwrap()).unwrap(),
            r"C:\WINDOWS\SYSTEM32\DRIVERS\EXAMPLE.SYS"
        );
        assert!(expand_vars(r"%ETD_CB_UNKNOWN_TEST_ENV_VAR%\example.sys", root).is_err());

        assert!(inside(r"C:\STORE\HASH\DRIVER.SYS", r"C:\STORE\HASH"));
        assert!(!inside(r"C:\STORE\HASH2\DRIVER.SYS", r"C:\STORE\HASH"));
    }

    #[test]
    fn no_driver_needs_no_machine_inventory() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("core.exe"), b"fixture").unwrap();
        assert_eq!(driver_bundle_reference(root.path()).unwrap(), None);
    }
}
