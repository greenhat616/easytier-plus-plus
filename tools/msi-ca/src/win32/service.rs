//! SCM ownership, migration of legacy CLI installs, and the packaged service handshake.
//! MSI ServiceControl owns transactional create/start/delete. Never delete by name here.
use super::{
    Machine, Session, acl, machine,
    process::{Tool, run},
    wide,
};
use crate::{
    Result,
    policy::{Access, service_image},
    require,
};
use std::{
    fs::OpenOptions,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, GetLastError, WAIT_OBJECT_0},
    System::{
        Services::{
            ChangeServiceConfigW, CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW,
            QUERY_SERVICE_CONFIGW, QueryServiceConfigW, QueryServiceStatusEx, SC_HANDLE,
            SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
            SERVICE_CONTROL_STOP, SERVICE_DEMAND_START, SERVICE_DISABLED, SERVICE_NO_CHANGE,
            SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_STATUS, SERVICE_STATUS_PROCESS,
            SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS,
        },
        Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            QueryFullProcessImageNameW, WaitForSingleObject,
        },
    },
};

const HOST: &str = "edpp-host";
const LEGACY: &str = "easytier-desk-host";
const LIMIT: Duration = Duration::from_secs(60);

fn wait(mut ready: impl FnMut() -> Result<bool>) -> Result<()> {
    let start = Instant::now();
    while !ready()? {
        require(start.elapsed() < LIMIT, "Service transition timed out")?;
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

struct Handle(SC_HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: successful OpenSCManager/OpenService transfers ownership.
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

struct Config {
    image: String,
    start: u32,
}

impl Handle {
    fn open(name: &str, rights: u32) -> Result<Option<Self>> {
        // SAFETY: local default SCM and a live terminated service name.
        let manager = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
        require(!manager.is_null(), "Cannot open SCM")?;
        let manager = Handle(manager);
        let key = wide(name);
        // SAFETY: manager stays open through this call. The resulting handle is independent.
        let service =
            unsafe { OpenServiceW(manager.0, key.as_ptr(), SERVICE_QUERY_CONFIG | rights) };
        if !service.is_null() {
            return Ok(Some(Self(service)));
        }
        // SAFETY: read the calling thread's last error immediately after OpenService.
        require(
            unsafe { GetLastError() } == ERROR_SERVICE_DOES_NOT_EXIST
                && !machine::registered(name)?,
            "Cannot verify service registration",
        )?;
        Ok(None)
    }

    fn config(&self) -> Result<Config> {
        // QueryServiceConfigW caps the returned block at 8 KiB. Keep it pointer aligned.
        let mut buf = vec![0usize; 8192 / size_of::<usize>()];
        let p = buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        // SAFETY: the output is aligned and sized for the variable-length block. Both
        // returned strings borrow it and are copied before the allocation is freed.
        let config = unsafe {
            require(
                QueryServiceConfigW(self.0, p, 8192, &mut 0) != 0,
                "Cannot read service registration",
            )?;
            &*p
        };
        let text = |s: *mut u16| -> Result<String> {
            let start = buf.as_ptr() as usize;
            require(
                (start..start + 8192).contains(&(s as usize)) && s.is_aligned(),
                "Invalid SCM field",
            )?;
            // SAFETY: bounded by the same initialized buffer, including the terminator.
            let units = unsafe { std::slice::from_raw_parts(s, (start + 8192 - s as usize) / 2) };
            let n = units
                .iter()
                .position(|&c| c == 0)
                .ok_or("Malformed SCM string")?;
            String::from_utf16(&units[..n]).map_err(|_| "Invalid SCM string")
        };
        let account = text(config.lpServiceStartName)?;
        require(
            config.dwServiceType == SERVICE_WIN32_OWN_PROCESS
                && (account.eq_ignore_ascii_case("LocalSystem")
                    || account.eq_ignore_ascii_case(r"NT AUTHORITY\SYSTEM")),
            "Unexpected service identity",
        )?;
        Ok(Config {
            image: text(config.lpBinaryPathName)?,
            start: config.dwStartType,
        })
    }

    fn verified(&self, file: &Path) -> Result<u32> {
        let config = self.config()?;
        require(
            service_image(&config.image, file),
            "Unexpected service registration",
        )?;
        Ok(config.start)
    }

    fn change(&self, file: &Path, mode: u32) -> Result<()> {
        self.verified(file)?;
        // SAFETY: owned SCM handle, leave every field except the start type unchanged.
        require(
            unsafe {
                ChangeServiceConfigW(
                    self.0,
                    SERVICE_NO_CHANGE,
                    mode,
                    SERVICE_NO_CHANGE,
                    null(),
                    null(),
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    null(),
                )
            } != 0,
            "Cannot configure service",
        )?;
        require(
            self.verified(file)? == mode,
            "Service start policy mismatch",
        )
    }

    fn status(&self) -> Result<SERVICE_STATUS_PROCESS> {
        let mut s = SERVICE_STATUS_PROCESS::default();
        // SAFETY: the output structure matches SC_STATUS_PROCESS_INFO.
        require(
            unsafe {
                QueryServiceStatusEx(
                    self.0,
                    SC_STATUS_PROCESS_INFO,
                    (&raw mut s).cast(),
                    size_of_val(&s) as u32,
                    &mut 0,
                )
            } != 0,
            "Cannot query service",
        )?;
        Ok(s)
    }

    fn disable_stop(name: &str, file: &Path) -> Result<()> {
        let Some(service) = Self::open(
            name,
            SERVICE_QUERY_STATUS | SERVICE_CHANGE_CONFIG | SERVICE_STOP,
        )?
        else {
            return Ok(());
        };
        service.change(file, SERVICE_DISABLED)?;
        let s = service.status()?;
        let process = if s.dwProcessId != 0 {
            Some(verified_process(s.dwProcessId, file)?)
        } else {
            None
        };
        if !matches!(s.dwCurrentState, SERVICE_STOPPED | SERVICE_STOP_PENDING) {
            // SAFETY: handle has stop rights and the output status is writable.
            require(
                unsafe {
                    ControlService(
                        service.0,
                        SERVICE_CONTROL_STOP,
                        &mut SERVICE_STATUS::default(),
                    )
                } != 0,
                "Cannot stop service",
            )?;
        }
        wait(|| {
            Ok(service.status()?.dwCurrentState == SERVICE_STOPPED
                && process.as_ref().is_none_or(|p| {
                    // SAFETY: owned process handle with SYNCHRONIZE. No PID lookup after stop.
                    unsafe { WaitForSingleObject(p.as_raw_handle(), 0) == WAIT_OBJECT_0 }
                }))
        })
    }
}

fn verified_process(pid: u32, file: &Path) -> Result<OwnedHandle> {
    // SAFETY: query and wait access only, returned handle not inheritable.
    let raw = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    require(!raw.is_null(), "Cannot inspect service process")?;
    // SAFETY: successful OpenProcess transferred ownership.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut buf = vec![0; 32768];
    let mut n = buf.len() as u32;
    // SAFETY: live process handle and matching UTF-16 capacity.
    require(
        unsafe { QueryFullProcessImageNameW(raw, 0, buf.as_mut_ptr(), &mut n) } != 0,
        "Cannot query service image",
    )?;
    let path = String::from_utf16(&buf[..n as usize]).map_err(|_| "Invalid service image")?;
    require(
        machine::same(file, Path::new(&path)),
        "Unexpected running image",
    )?;
    Ok(handle)
}

pub(super) fn restore(machine: &Machine, data: &str, rollback: bool) -> Result<()> {
    let mode = match data {
        "#2" => SERVICE_AUTO_START,
        "#3" => SERVICE_DEMAND_START,
        "#4" => SERVICE_DISABLED,
        _ => return Err("Invalid service policy"),
    };
    let Some(service) = Handle::open(HOST, SERVICE_CHANGE_CONFIG)? else {
        return require(rollback, "Service missing");
    };
    if !rollback || service.verified(&machine.host())? == SERVICE_DISABLED {
        service.change(&machine.host(), mode)?;
    }
    Ok(())
}

pub(super) fn check_removal(machine: &Machine) -> Result<()> {
    wait(|| Ok(!machine::pending(HOST)?))?;
    if let Some(service) = Handle::open(HOST, 0)? {
        service.verified(&machine.host())?;
    }
    Ok(())
}

struct Previous {
    name: &'static str,
    file: PathBuf,
    state: PathBuf,
    lifecycle: PathBuf,
    mode: Option<u32>,
    reclaim: bool,
}

impl Previous {
    fn find(machine: &Machine, legacy: bool) -> Result<Option<Self>> {
        let (name, folder, exe) = if legacy {
            (LEGACY, "EasyTierDesk", "etd-host.exe")
        } else {
            (HOST, "EasytierPP", "edpp-host.exe")
        };
        let root = machine.programs.join(folder);
        let file = root.join(exe);
        let state = machine.data.join(folder);
        let lifecycle = machine
            .data
            .join(format!("{folder}.maintenance"))
            .join("lifecycle.json");
        let config = Handle::open(name, 0)?.map(|s| s.config()).transpose()?;
        if let Some(c) = &config {
            if !legacy && service_image(&c.image, &machine.host()) {
                return Ok(None);
            }
            require(
                service_image(&c.image, &file),
                "Unexpected previous service image",
            )?;
        } else if !acl::exists(&root)?
            && !acl::exists(&lifecycle)?
            && !(legacy && acl::exists(&state)?)
        {
            return Ok(None);
        }
        acl::tree(&root)?;
        acl::file(&file)?;
        require(
            !acl::check(&lifecycle, Access::Private)?,
            "Missing lifecycle file",
        )?;
        let mut reclaim = false;
        for part in ["", ".session", ".results"] {
            let path = machine.data.join(format!("{folder}{part}"));
            if acl::exists(&path)? {
                require(
                    acl::check(&path, Access::Private)?,
                    "Invalid state directory",
                )?;
                reclaim |= legacy && !part.is_empty();
            }
        }
        Ok(Some(Self {
            name,
            file,
            state,
            lifecycle,
            mode: config.map(|c| c.start),
            reclaim,
        }))
    }

    fn remove(self, session: Session, machine: &Machine) -> Result<()> {
        let result = Handle::disable_stop(self.name, &self.file).and_then(|_| {
            if self.reclaim {
                run(session, machine, &self.file, Tool::Reclaim)?;
            }
            // The prior host owns both locks and the credentials required for deletion.
            run(session, machine, &self.file, Tool::Uninstall)?;
            let root = self.file.parent().ok_or("Invalid previous root")?;
            wait(|| {
                Ok(!machine::registered(self.name)?
                    && !acl::exists(root)?
                    && !acl::exists(&self.state)?
                    && !acl::exists(&self.lifecycle)?)
            })?;
            require(
                Handle::open(self.name, 0)?.is_none(),
                "Previous service still registered",
            )
        });
        if result.is_err()
            && let Some(mode @ (SERVICE_AUTO_START | SERVICE_DEMAND_START)) = self.mode
            && let Some(s) = Handle::open(self.name, SERVICE_CHANGE_CONFIG)?
            && s.verified(&self.file)? == SERVICE_DISABLED
        {
            s.change(&self.file, mode)?;
        }
        result
    }
}

pub(super) fn prepare(session: Session, machine: &Machine) -> Result<()> {
    #[cfg(feature = "ci-block")]
    {
        session.log(std::hint::black_box("ETD-CI-BLOCK-FIXTURE"));
        let fixture = machine.programs.join("EasytierSetupFixture");
        require(
            acl::parents(&fixture, false)? && acl::check(&fixture, Access::Payload)?,
            "Missing CI fixture",
        )?;
        run(
            session,
            machine,
            &fixture.join("setup-block.exe"),
            Tool::Block,
        )?;
    }
    for name in [HOST, LEGACY] {
        wait(|| Ok(!machine::pending(name)?))?;
    }
    for folder in ["EasyTierDesk.maintenance", "EasytierPP.maintenance"] {
        let dir = machine.data.join(folder);
        if acl::exists(&dir)? {
            require(
                acl::check(&dir, Access::Private)?,
                "Invalid maintenance directory",
            )?;
        }
    }
    // Validate both candidates before modifying either.
    let old = Previous::find(machine, true)?;
    let current = Previous::find(machine, false)?;
    if let Some(old) = old {
        old.remove(session, machine)?;
    }
    if let Some(current) = current {
        current.remove(session, machine)?;
    } else {
        Handle::disable_stop(HOST, &machine.host())?;
    }
    let dir = machine.data.join("EasytierPP.maintenance");
    if acl::exists(&dir)? {
        require(
            acl::check(&dir, Access::Private)?,
            "Invalid maintenance directory",
        )?;
        for name in ["maintenance-command.lock", "host.lock"] {
            let path = dir.join(name);
            if acl::exists(&path)? {
                require(!acl::check(&path, Access::Private)?, "Invalid lock file")?;
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(0)
                    .open(path)
                    .map_err(|_| "Host maintenance busy")?;
            }
        }
    }
    Ok(())
}

pub(super) fn verify(session: Session, machine: &Machine, client: &Path) -> Result<()> {
    let host = machine.host();
    Handle::open(HOST, 0)?
        .ok_or("Missing installed service")?
        .verified(&host)?;
    let expected = run(session, machine, &host, Tool::Version)?.ok_or("Missing version")?;
    let start = Instant::now();
    while start.elapsed() < LIMIT {
        if let Some(text) = run(session, machine, client, Tool::Status)? {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(|_| "Invalid service response")?;
            let reply = &value["host"];
            if reply["phase"] == "serving" {
                let build = reply["build"].as_str().ok_or("Missing service build")?;
                return require(
                    reply["mode"] == "service" && format!("edpp-host {build}") == expected.trim(),
                    "Unexpected service build or mode",
                );
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    session.log("Service did not become ready within 60 seconds");
    Ok(())
}
