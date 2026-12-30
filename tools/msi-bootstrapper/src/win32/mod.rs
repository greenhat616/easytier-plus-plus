//! Native adapters. No OS handles escape this module.
mod cache;
mod engine;
mod package;
mod session;
mod ui;
mod version;
use crate::model::{Action, Identity, Manifest, select};
use std::ptr::{null, null_mut};
use std::{os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::{
    Security::WinTrust::*,
    System::{ApplicationInstallationAndServicing::*, LibraryLoader::*, Registry::*},
};

pub use package::pack;
type Result<T> = std::result::Result<T, u32>;
fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
fn string(buf: &[u16]) -> String {
    String::from_utf16_lossy(buf.split(|c| *c == 0).next().unwrap_or_default())
}
fn check(code: u32) -> Result<()> {
    if code == 0 { Ok(()) } else { Err(code) }
}
fn require(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(1620) }
}
fn hash(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(data))
}

fn signer(path: &Path) -> Result<String> {
    signer_for_file(path, &std::fs::File::open(path).map_err(|_| 5u32)?)
}
fn signer_for_file(path: &Path, handle: &std::fs::File) -> Result<String> {
    use std::os::windows::io::AsRawHandle;
    let name = wide(path);
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as _,
        pcwszFilePath: name.as_ptr(),
        hFile: handle.as_raw_handle(),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as _,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
        ..Default::default()
    };
    data.Anonymous.pFile = &mut file;
    let mut policy = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: file and path live until CLOSE. Only traverse successful, non-null provider results before releasing state.
    unsafe {
        let rc = WinVerifyTrust(
            -1isize as _,
            &mut policy,
            (&mut data as *mut WINTRUST_DATA).cast(),
        );
        let result = (|| {
            if rc != 0 {
                return None;
            }
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData).as_mut()?;
            let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0).as_mut()?;
            let cert = WTHelperGetProvCertFromChain(signer, 0)
                .as_ref()?
                .pCert
                .as_ref()?;
            Some(hash(std::slice::from_raw_parts(
                cert.pbCertEncoded,
                cert.cbCertEncoded as usize,
            )))
        })();
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(
            -1isize as _,
            &mut policy,
            (&mut data as *mut WINTRUST_DATA).cast(),
        );
        result.ok_or(577)
    }
}
fn current(m: &Manifest) -> Result<Option<Identity>> {
    let mut found = None;
    // SAFETY: ProductCode buffers include the terminating NUL. Sizes are characters for MSI and bytes for registry.
    unsafe {
        for i in 0..256 {
            let mut code = [0; 39];
            let status =
                MsiEnumRelatedProductsW(wide(&m.brand.upgrade).as_ptr(), 0, i, code.as_mut_ptr());
            if status == 259 {
                return Ok(found);
            }
            check(status)?;
            let property = |key: &str| -> Result<String> {
                let mut buf = [0; 128];
                let mut len = 128;
                check(MsiGetProductInfoExW(
                    code.as_ptr(),
                    null(),
                    MSIINSTALLCONTEXT_MACHINE,
                    wide(key).as_ptr(),
                    buf.as_mut_ptr(),
                    &mut len,
                ))?;
                Ok(string(&buf))
            };
            let version = match property("VersionString") {
                Err(1605) => continue,
                r => r?,
            };
            if found.is_some() {
                return Err(1638);
            }
            let mut buf = [0u16; 64];
            let mut bytes = 128;
            check(RegGetValueW(
                HKEY_LOCAL_MACHINE,
                wide(&m.brand.rank_key).as_ptr(),
                wide(&m.brand.rank_value).as_ptr(),
                RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            ))?;
            found = Some(Identity {
                product: string(&code),
                package: property("PackageCode")?,
                version,
                rank: string(&buf),
            });
        }
    }
    Err(1610)
}
fn elevated() -> bool {
    use windows_sys::Win32::{Foundation::CloseHandle, Security::*, System::Threading::*};
    // SAFETY: the returned process token is closed once after querying a fixed sized structure.
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&mut e as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as _,
            &mut 0,
        );
        CloseHandle(token);
        ok != 0 && e.TokenIsElevated != 0
    }
}
/// Run one invocation. Invalid packages and unsupported switches never reach MSI.
pub fn run() -> Result<u32> {
    // SAFETY: restrict subsequent dynamic loads before invoking any shell or MSI operations.
    require(unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } != 0)?;
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let quiet = args.iter().any(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "/qn" | "/quiet" | "/s" | "--silent"
        )
    });
    if quiet && !elevated() {
        return Err(740);
    }
    // SAFETY: reads only the calling user's language.
    let mut zh =
        unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() } & 1023 == 4;
    let mut remove = false;
    let mut log = None;
    let mut passive = false;
    let m = package::load().inspect_err(|_| {
        if !quiet && !args.iter().any(|s| s=="--worker"||s.eq_ignore_ascii_case("/passive")){
            let reason=if zh{"无法验证安装程序的签名或内容。请重新下载官方签名版本。"}else{"Setup could not verify the signature or package contents. Download a signed copy from the publisher."};
            // SAFETY: synchronous dialog only in the interactive parent.
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(null_mut(),wide(reason).as_ptr(),wide("Setup").as_ptr(),16); }
        }
    })?;
    if args.first().is_some_and(|s| s == "--worker") {
        return session::worker(&m, &args[1..]);
    }
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.to_ascii_lowercase().as_str() {
            "/qn" | "/quiet" | "/s" | "--silent" | "/norestart" => (),
            "/uninstall" => remove = true,
            "/passive" => passive = true,
            "/l*v" if quiet => log = Some(it.next().ok_or(1639u32)?.as_str()),
            "--lang" => {
                zh = match it.next().map(String::as_str) {
                    Some("zh-CN") => true,
                    Some("en-US") => false,
                    _ => return Err(1639),
                }
            }
            _ => return Err(1639),
        }
    }
    if quiet || passive {
        if !elevated() {
            return Err(740);
        }
        let action = select(&m.id, current(&m)?.as_ref(), remove)?;
        return engine::unattended(&m, action, zh, log, passive && !quiet);
    }
    ui::show(m, zh, remove)
}
