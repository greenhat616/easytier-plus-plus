//! Read-only MSI metadata and fixed, language-neutral PE resources.
use super::{check, hash, require, signer, string, wide};
use crate::model::{Brand, Identity, Manifest};
use std::{
    fs,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::System::{ApplicationInstallationAndServicing::*, LibraryLoader::*};
type Error = Box<dyn std::error::Error>;
struct Handle(u32);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: owns one database, view, record or summary handle.
        unsafe {
            MsiCloseHandle(self.0);
        }
    }
}
fn status(n: u32) -> Result<(), Error> {
    check(n).map_err(|c| format!("MSI status {c}").into())
}
fn metadata(
    msi: &Path,
    brand: Brand,
    display: String,
    version: String,
    rank: String,
    bytes: &[u8],
) -> Result<Manifest, Error> {
    let mut db = Handle(0);
    // SAFETY: input strings are terminated. The read-only database outlives all views and records.
    unsafe {
        status(MsiOpenDatabaseW(wide(msi).as_ptr(), null(), &mut db.0))?;
        let query = |sql: &str| -> Result<Vec<String>, Error> {
            let mut view = Handle(0);
            status(MsiDatabaseOpenViewW(db.0, wide(sql).as_ptr(), &mut view.0))?;
            status(MsiViewExecute(view.0, 0))?;
            let mut rows = vec![];
            loop {
                let mut row = Handle(0);
                let rc = MsiViewFetch(view.0, &mut row.0);
                if rc == 259 {
                    break;
                }
                status(rc)?;
                let mut buf = [0; 512];
                status(MsiRecordGetStringW(row.0, 1, buf.as_mut_ptr(), &mut 512))?;
                rows.push(string(&buf));
            }
            Ok(rows)
        };
        let one = |sql: &str| -> Result<String, Error> {
            let rows = query(sql)?;
            if rows.len() != 1 {
                return Err(format!("expected one result for {sql}").into());
            }
            Ok(rows[0].clone())
        };
        let property = |key: &str| {
            one(&format!(
                "SELECT `Value` FROM `Property` WHERE `Property` = '{key}'"
            ))
        };
        let mut summary = Handle(0);
        status(MsiGetSummaryInformationW(db.0, null(), 0, &mut summary.0))?;
        let read = |id| -> Result<String, Error> {
            let mut buf = [0; 256];
            status(MsiSummaryInfoGetPropertyW(
                summary.0,
                id,
                &mut 0,
                &mut 0,
                null_mut(),
                buf.as_mut_ptr(),
                &mut 256,
            ))?;
            Ok(string(&buf))
        };
        let media = query("SELECT `Cabinet` FROM `Media`")?;
        if media.is_empty()
            || media.iter().any(|m| !m.starts_with('#'))
            || !read(7)?.starts_with("x64;")
            || property("ALLUSERS")? != "1"
            || property("ProductName")? != brand.name
            || property("ProductVersion")? != version
            || property("UpgradeCode")? != brand.upgrade
        {
            return Err("MSI metadata mismatch or external media".into());
        }
        let actions = query("SELECT `Action` FROM `CustomAction`")?;
        if !brand.stages.keys().all(|s| actions.contains(s)) {
            return Err("unknown stage".into());
        }
        let component_id = if brand.launch.is_empty() {
            String::new()
        } else {
            if !brand
                .component
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return Err("invalid component".into());
            }
            one(&format!(
                "SELECT `ComponentId` FROM `Component` WHERE `Component` = '{}'",
                brand.component
            ))?
        };
        let m = Manifest {
            brand,
            id: Identity {
                product: property("ProductCode")?,
                package: read(9)?,
                version,
                rank,
            },
            display,
            component_id,
            hash: hash(bytes),
            length: bytes.len() as u64,
            signer: signer(msi).unwrap_or_default(),
        };
        if !m.valid() {
            return Err("invalid manifest".into());
        }
        Ok(m)
    }
}
fn resource(module: *mut std::ffi::c_void, id: usize) -> super::Result<&'static [u8]> {
    // SAFETY: caller keeps the resource module mapped until process exit. Numeric RCDATA, neutral language.
    unsafe {
        let r = FindResourceExW(module, 10usize as _, id as _, 0);
        require(!r.is_null())?;
        let size = SizeofResource(module, r);
        let ptr = LockResource(LoadResource(module, r));
        require(!ptr.is_null() && size > 0)?;
        Ok(std::slice::from_raw_parts(ptr.cast(), size as usize))
    }
}
pub(super) fn bytes() -> super::Result<&'static [u8]> {
    resource(null_mut(), 101)
}
// A pathname in Downloads is only a locator. Pin one file before reading the
// mapped resources and retain it across elevation, MSI attempts and retries.
static IMAGE: std::sync::OnceLock<fs::File> = std::sync::OnceLock::new();

fn matches_mapping(
    process: windows_sys::Win32::Foundation::HANDLE,
    file: &fs::File,
) -> super::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessImageFileMapping};
    let mut handle = file.as_raw_handle();
    // SAFETY: class 44 takes a pointer to an input HANDLE. The process and
    // executable file handles stay open during the kernel's section comparison.
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            ProcessImageFileMapping,
            std::ptr::from_mut(&mut handle).cast(),
            size_of_val(&handle) as u32,
            null_mut(),
        )
    };
    require(status == 0)
}

pub(super) fn check_peer(process: windows_sys::Win32::Foundation::HANDLE) -> super::Result<()> {
    matches_mapping(process, pinned_image()?)
}

pub(super) fn pinned_image() -> super::Result<&'static fs::File> {
    IMAGE.get().ok_or(577u32)
}

fn file_id(file: &fs::File) -> super::Result<(u64, [u8; 16])> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_ID_INFO::default();
    // SAFETY: the borrowed handle stays open and FileIdInfo writes one FILE_ID_INFO.
    require(unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of_val(&info) as u32,
        ) != 0
    })?;
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

// The shell's limited worker handle only permits a path query. Bind that
// path to the verified file as well. This cannot replace matches_mapping:
// a path can point elsewhere by the time a process starts checking it.
pub(super) fn check_image_path(path: &Path, pinned: &fs::File) -> super::Result<()> {
    require(file_id(&open_image(path)?)? == file_id(pinned)?)
}

fn open_image(path: &Path) -> super::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::{GENERIC_EXECUTE, GENERIC_READ};
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    fs::OpenOptions::new()
        .access_mode(GENERIC_READ | GENERIC_EXECUTE)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .map_err(|_| 577u32)
}
pub(super) fn load() -> super::Result<Manifest> {
    let path = std::env::current_exe().map_err(|_| 2u32)?;
    let image = open_image(&path)?;
    // SAFETY: borrowed pseudo-handle always denotes this process.
    matches_mapping(
        unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() },
        &image,
    )?;
    let publisher = super::signer_for_file(&path, &image)?;
    let m: Manifest = serde_json::from_slice(resource(null_mut(), 102)?).map_err(|_| 1620u32)?;
    require(
        m.valid()
            && publisher == m.signer
            && m.length == bytes()?.len() as u64
            && m.hash == hash(bytes()?),
    )?;
    IMAGE.set(image).map_err(|_| 577u32)?;
    Ok(m)
}
fn icons(
    icon: &[u8],
    mut write: impl FnMut(usize, usize, &[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    if !icon.starts_with(&[0, 0, 1, 0]) || icon.len() < 6 {
        return Err("invalid icon".into());
    }
    let mut group = icon[..6].to_vec();
    let count = u16::from_le_bytes([icon[4], icon[5]]);
    if !(1..=64).contains(&count) {
        return Err("invalid icon count".into());
    }
    for i in 0..count {
        let start = 6 + 16 * usize::from(i);
        let entry = icon.get(start..start + 16).ok_or("short icon")?;
        let len = u32::from_le_bytes(entry[8..12].try_into()?) as usize;
        let pos = u32::from_le_bytes(entry[12..].try_into()?) as usize;
        write(
            3,
            usize::from(i + 1),
            icon.get(pos..pos + len).ok_or("invalid icon offset")?,
        )?;
        group.extend(&entry[..12]);
        group.extend((i + 1).to_le_bytes());
    }
    write(14, 1, &group)
}
/// Pack an unsigned stub copy, or compare its signed resource against the input.
pub fn pack() -> Result<(), Error> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [stub, msi, output, config, display, version, rank] = args.as_slice() else {
        return Err("pack STUB MSI OUTPUT CONFIG DISPLAY VERSION RANK".into());
    };
    let bytes = fs::read(msi)?;
    let brand: Brand = toml::from_str(&fs::read_to_string(config)?)?;
    let icon = fs::read(
        Path::new(config)
            .parent()
            .ok_or("config")?
            .join(&brand.icon),
    )?;
    let m = metadata(
        Path::new(msi),
        brand,
        display.clone(),
        version.clone(),
        rank.clone(),
        &bytes,
    )?;
    let verifying = matches!(stub.as_str(), "--verify" | "--verify-signed");
    if stub == "--verify-signed" && m.signer.is_empty() {
        return Err("MSI signature is not trusted".into());
    }
    if verifying && !m.signer.is_empty() && signer(Path::new(output)).as_ref() != Ok(&m.signer) {
        return Err("Setup and MSI must have the same trusted publisher".into());
    }
    let filename = Path::new(output)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("invalid Setup filename")?;
    let version_info = super::version::info(&m, filename);
    let json = serde_json::to_vec(&m)?;
    if !verifying {
        fs::copy(stub, output)?;
        // SAFETY: the resource update handle is consumed exactly once. Payload buffers remain valid during each call.
        unsafe {
            let h = BeginUpdateResourceW(wide(output).as_ptr(), 0);
            if h.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let write = |kind: usize, id: usize, b: &[u8]| -> Result<(), Error> {
                if UpdateResourceW(
                    h,
                    kind as _,
                    id as _,
                    0,
                    b.as_ptr().cast(),
                    b.len().try_into()?,
                ) == 0
                {
                    return Err(std::io::Error::last_os_error().into());
                }
                Ok(())
            };
            let result = write(10, 101, &bytes)
                .and_then(|_| write(10, 102, &json))
                .and_then(|_| write(16, 1, &version_info))
                .and_then(|_| icons(&icon, write));
            let ok = EndUpdateResourceW(h, result.is_err().into());
            result?;
            if ok == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
    }
    // SAFETY: map only as resource data, never execute the packaged image. Process exits after comparison.
    unsafe {
        let module = LoadLibraryExW(
            wide(std::path::absolute(output)?).as_ptr(),
            null_mut(),
            LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        );
        if module.is_null()
            || resource(module, 101) != Ok(bytes.as_slice())
            || resource(module, 102) != Ok(json.as_slice())
        {
            return Err("resource mismatch".into());
        }
    }
    println!(
        "MSI SHA-256 {}, setup overhead {} bytes",
        m.hash,
        fs::metadata(output)?.len() - m.length
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_mapping_rejects_byte_identical_replacement() {
        let exe = std::env::current_exe().unwrap();
        let copy = std::env::temp_dir().join(super::super::engine::nonce().unwrap());
        let mut file = fs::File::create_new(&copy).unwrap();
        std::io::copy(&mut fs::File::open(&exe).unwrap(), &mut file).unwrap();
        drop(file);
        // SAFETY: current-process pseudo-handle for a read-only mapping query.
        let process = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() };
        let same = matches_mapping(process, &open_image(&exe).unwrap());
        let different = matches_mapping(process, &open_image(&copy).unwrap());
        let pinned = open_image(&exe).unwrap();
        let same_id = check_image_path(&exe, &pinned);
        let different_id = check_image_path(&copy, &pinned);
        fs::remove_file(copy).unwrap();
        assert_eq!(same, Ok(()));
        assert_eq!(different, Err(1620));
        assert_eq!(same_id, Ok(()));
        assert_eq!(different_id, Err(1620));
    }
}
