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
pub(super) fn load() -> super::Result<Manifest> {
    let m: Manifest = serde_json::from_slice(resource(null_mut(), 102)?).map_err(|_| 1620u32)?;
    require(
        m.valid()
            && m.signer.len() == 64
            && m.length == bytes()?.len() as u64
            && m.hash == hash(bytes()?),
    )?;
    require(signer(&std::env::current_exe().map_err(|_| 2u32)?)? == m.signer)?;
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
    let version_info = super::version::info(&m);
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
