//! MSI ABI and the immediate-to-deferred handoff. Keep session handles on the calling thread.
mod acl;
mod machine;
mod process;
mod service;

use crate::{
    Result,
    policy::{Target, directory, manifest},
    require,
};
use machine::Machine;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use windows_sys::Win32::Foundation::{ERROR_INSTALL_FAILURE, ERROR_SUCCESS};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
    INSTALLMESSAGE_INFO, MSIHANDLE, MsiCloseHandle, MsiCreateRecord, MsiGetPropertyW,
    MsiGetTargetPathW, MsiProcessMessage, MsiRecordSetStringW, MsiSetPropertyW,
};

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

#[derive(Clone, Copy)]
struct Session(MSIHANDLE);

impl Session {
    fn read(self, name: &str, target: bool) -> Result<String> {
        let mut buf = vec![0u16; 32768];
        let mut n = buf.len() as u32;
        let get = if target {
            MsiGetTargetPathW
        } else {
            MsiGetPropertyW
        };
        // SAFETY: Windows Installer owns the current session. n includes space for the terminator.
        let code = unsafe { get(self.0, wide(name).as_ptr(), buf.as_mut_ptr(), &mut n) };
        require(code == 0 && n < buf.len() as u32, "Cannot read MSI data")?;
        String::from_utf16(&buf[..n as usize]).map_err(|_| "Invalid MSI data")
    }

    fn property(self, name: &str) -> Result<String> {
        self.read(name, false)
    }

    fn set(self, name: &str, value: &str) -> Result<()> {
        // SAFETY: both strings are terminated and live through the synchronous call.
        require(
            unsafe { MsiSetPropertyW(self.0, wide(name).as_ptr(), wide(value).as_ptr()) } == 0,
            "Cannot set MSI data",
        )
    }

    fn log(self, message: &str) -> bool {
        let message = wide(message);
        // SAFETY: record 0 is the literal format field. Only fixed text and safe ASCII frames
        // are written. Release the owned record after the synchronous callback returns.
        unsafe {
            let record = MsiCreateRecord(0);
            if record == 0 {
                return false;
            }
            let ok = MsiRecordSetStringW(record, 0, message.as_ptr()) == 0
                && MsiProcessMessage(self.0, INSTALLMESSAGE_INFO, record) != -1;
            MsiCloseHandle(record);
            ok
        }
    }

    fn inspect(self, machine: &Machine) -> Result<()> {
        let bundle = self.property("EtdBundle")?;
        let (version, _) = manifest(&bundle)?;
        let folder = self.read("INSTALLFOLDER", true)?;
        let path = directory(&folder)?;
        for (id, suffix) in [
            ("CoresFolder", "cores"),
            ("CoreVersionFolder", &format!(r"cores\{version}")),
            ("SkillsFolder", "skills"),
            ("SkillsEdppCtlFolder", r"skills\edpp-ctl"),
            ("SkillsEdppCtlRefsFolder", r"skills\edpp-ctl\references"),
        ] {
            require(
                machine::same(&directory(&self.read(id, true)?)?, &path.join(suffix)),
                "Unexpected MSI child directory",
            )?;
        }
        let prior = !self.property("WIX_UPGRADE_DETECTED")?.is_empty() && machine.claimed(&path)?;
        let target = Target {
            path,
            prior,
            removing: self.property("REMOVE")?.eq_ignore_ascii_case("ALL"),
            bundle,
        };
        machine.validate(&target, true)?;
        let data = target.encode();
        self.set("ValidateTarget", &data)?;
        let images = self.property("EtdImages")?;
        self.set("ProtectPayload", &format!("{images};{data}"))?;
        self.set("VerifyServing", &images)?;
        self.set("CleanupRuntime", &images)
    }
}

struct Images<'a> {
    host: &'a str,
    ctl: &'a str,
}

impl<'a> Images<'a> {
    fn parse(data: &'a str) -> Result<Self> {
        let (host, ctl) = data.split_once('|').ok_or("Missing package digests")?;
        require(
            [host, ctl].iter().all(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            }),
            "Invalid package digests",
        )?;
        Ok(Self { host, ctl })
    }

    fn protection(data: &'a str) -> Result<(Self, Target)> {
        let (images, target) = data.split_once(';').ok_or("Missing payload data")?;
        Ok((Self::parse(images)?, Target::parse(target)?))
    }

    fn check_pair(&self, machine: &Machine) -> Result<(File, File)> {
        let host = check_image(&machine.host(), self.host)?;
        let ctl = check_image(&machine.payload.join("edpp-ctl.exe"), self.ctl)?;
        Ok((host, ctl))
    }
}

// Keep the verified handles open without write/delete sharing across direct launches.
fn check_image(path: &Path, digest: &str) -> Result<File> {
    let mut file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| "Missing package image")?;
    acl::file(path)?;
    check_digest(&mut file, digest)?;
    Ok(file)
}

fn check_digest(mut input: impl Read, digest: &str) -> Result<()> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut buf = [0; 16384];
    loop {
        let n = input
            .read(&mut buf)
            .map_err(|_| "Cannot read package image")?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    require(actual == digest, "Package image mismatch")
}

fn status(outcome: Result<()>) -> u32 {
    if outcome.is_ok() {
        ERROR_SUCCESS
    } else {
        ERROR_INSTALL_FAILURE
    }
}

fn action(session: Session, name: &str) -> Result<()> {
    let machine = Machine::read()?;
    let data = || session.property("CustomActionData");
    match name {
        "InspectTarget" => session.inspect(&machine),
        "ValidateTarget" => machine.validate(&Target::parse(&data()?)?, false),
        "ProtectPayload" => {
            let data = data()?;
            let (images, target) = Images::protection(&data)?;
            machine.protect(&target)?;
            // Vital for every install and repair, even if StartServices is suppressed.
            images.check_pair(&machine)?;
            Ok(())
        }
        "PrepareService" => service::prepare(session, &machine),
        "StopPackage" => service::check_removal(&machine),
        "RollbackAuto" => service::restore(&machine, "#2", true),
        "RollbackManual" => service::restore(&machine, "#3", true),
        "RestoreStart" => service::restore(&machine, &data()?, false),
        "CleanupRuntime" | "VerifyServing" => {
            machine.check_payload()?;
            let images = data()?;
            let images = Images::parse(&images)?;
            if name == "CleanupRuntime" {
                let _host = check_image(&machine.host(), images.host)?;
                process::run(session, &machine, &machine.host(), process::Tool::Cleanup)?;
                Ok(())
            } else {
                let _verified = images.check_pair(&machine)?;
                let client = machine.payload.join("edpp-ctl.exe");
                service::verify(session, &machine, &client)
            }
        }
        _ => Err("Invalid MSI action"),
    }
}

macro_rules! export {
    ($($name:ident),+) => {$(
        #[doc = "Called synchronously by Windows Installer with the current installation handle."]
        #[unsafe(no_mangle)]
        pub extern "system" fn $name(handle:MSIHANDLE)->u32 {
            let session=Session(handle);
            let name=stringify!($name);
            std::panic::catch_unwind(||{
                let outcome=action(session,name);
                if let Err(reason)=outcome {session.log(&format!("{name} failed: {reason}"));}
                status(outcome)
            }).unwrap_or(ERROR_INSTALL_FAILURE)
        }
    )+};
}
export!(
    InspectTarget,
    ValidateTarget,
    PrepareService,
    ProtectPayload,
    StopPackage,
    CleanupRuntime,
    VerifyServing,
    RestoreStart,
    RollbackAuto,
    RollbackManual
);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protect_requires_two_matching_images_before_service_registration() {
        let host = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let ctl = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let target = r"0|0|1234,wintun.dll|D:\Apps\Easytier++";
        let data = format!("{host}|{ctl};{target}");
        let (images, decoded) = Images::protection(&data).unwrap();
        assert_eq!(decoded.encode(), target);
        check_digest(&b"abc"[..], images.host).unwrap();
        check_digest(&b""[..], images.ctl).unwrap();
        for pin in [images.host, images.ctl] {
            assert_eq!(
                check_digest(&b"changed"[..], pin),
                Err("Package image mismatch")
            );
        }
        for bad in [
            target.to_owned(),
            format!("{host};{target}"),
            format!("|{ctl};{target}"),
            format!("{host}|{ctl}|x;{target}"),
            format!("{host}|bad;{target}"),
        ] {
            assert!(Images::protection(&bad).is_err());
        }
    }

    #[test]
    fn failure_stops_checked_actions() {
        assert_eq!(status(Ok(())), 0);
        assert_eq!(status(Err("unsafe")), 1603);
    }
}
