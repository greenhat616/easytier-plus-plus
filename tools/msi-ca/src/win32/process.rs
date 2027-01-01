//! Bounded native tools. Only the MSI thread writes diagnostics and both streams are drained.
use super::{Machine, Session, acl, wide};
use crate::{
    Result,
    diagnostic::{Frames, Lines},
    require,
};
use std::{
    fs::File,
    io::{PipeReader, Read},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    System::{
        Com::CoCreateGuid,
        Pipes::PeekNamedPipe,
        Threading::{
            CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
            InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
            TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Cleanup,
    Reclaim,
    Uninstall,
    Version,
    Status,
    #[cfg(feature = "ci-block")]
    Block,
}

impl Tool {
    fn spec(self) -> (&'static str, u64, bool) {
        match self {
            Self::Cleanup => ("cleanup-runtime", 300, false),
            Self::Reclaim => (
                "reclaim --mode elevated-session --all-users --purge",
                120,
                true,
            ),
            Self::Uninstall => ("uninstall", 300, true),
            Self::Version => ("--version", 10, false),
            Self::Status => ("--host service --json --timeout 2 status", 5, false),
            #[cfg(feature = "ci-block")]
            Self::Block => ("", 120, true),
        }
    }
}

struct Attributes(Vec<usize>);
impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: constructed only after successful initialization. The backing allocation is still live.
        unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) }
    }
}

fn start(machine: &Machine, file: &Path, args: &str) -> Result<(OwnedHandle, [PipeReader; 2])> {
    acl::file(file)?;
    let system = &machine.system;
    let windows = system
        .parent()
        .and_then(Path::to_str)
        .ok_or("Invalid Windows path")?;
    let env = wide(format!(
        "ComSpec={}\\cmd.exe\0SystemDrive={}\0SystemRoot={windows}\0windir={windows}\0",
        system.display(),
        &windows[..2]
    ));
    let mut cmd = wide(format!("\"{}\" {args}", file.display()));
    let (out, stdout) = std::io::pipe().map_err(|_| "Cannot open stdout")?;
    let (err, stderr) = std::io::pipe().map_err(|_| "Cannot open stderr")?;
    let stdin = File::open("NUL").map_err(|_| "Cannot open null input")?;
    let handles = [
        stdin.as_raw_handle(),
        stdout.as_raw_handle(),
        stderr.as_raw_handle(),
    ];
    for h in handles {
        // SAFETY: owned standard handles stay live through CreateProcessW.
        require(
            unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } != 0,
            "Cannot redirect stream",
        )?;
    }
    let mut bytes = 0;
    // SAFETY: the first call requests the size, the second fills aligned storage of at least that size.
    let mut attrs = unsafe {
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        require(
            bytes > 0
                && InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 1, 0, &mut bytes)
                    != 0,
            "Cannot prepare process attributes",
        )?;
        Attributes(storage)
    };
    let list = attrs.0.as_mut_ptr().cast();
    // SAFETY: handles and the attribute buffer both outlive process creation and list destruction.
    require(
        unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(&handles),
                null_mut(),
                null(),
            )
        } != 0,
        "Cannot restrict child handles",
    )?;
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: handles[0],
            hStdOutput: handles[1],
            hStdError: handles[2],
            ..Default::default()
        },
        lpAttributeList: list,
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: exact absolute image and cwd, mutable terminated command, double-NUL
    // environment, live handle list, and writable process information.
    unsafe {
        require(
            CreateProcessW(
                wide(file).as_ptr(),
                cmd.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                env.as_ptr().cast(),
                wide(system).as_ptr(),
                &startup.StartupInfo,
                &mut info,
            ) != 0,
            "Cannot launch package tool",
        )?;
        drop(OwnedHandle::from_raw_handle(info.hThread));
        Ok((OwnedHandle::from_raw_handle(info.hProcess), [out, err]))
    }
}

fn available(pipe: &PipeReader) -> Result<Option<usize>> {
    let mut bytes = 0;
    // SAFETY: live pipe reader and one writable count. No data buffer requested.
    if unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut bytes,
            null_mut(),
        )
    } != 0
    {
        Ok(Some(bytes as usize))
    } else if std::io::Error::last_os_error().raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
        Ok(None)
    } else {
        Err("Cannot inspect tool output")
    }
}

pub(super) fn run(
    session: Session,
    machine: &Machine,
    file: &Path,
    tool: Tool,
) -> Result<Option<String>> {
    let (args, seconds, diagnose) = tool.spec();
    let mut guid = windows_sys::core::GUID::default();
    // SAFETY: valid writable GUID. Used only for per-invocation frame grouping.
    require(
        !diagnose || unsafe { CoCreateGuid(&mut guid) } == 0,
        "Cannot identify diagnostics",
    )?;
    let id = (u128::from(guid.data1) << 96)
        | (u128::from(guid.data2) << 80)
        | (u128::from(guid.data3) << 64)
        | u128::from(u64::from_be_bytes(guid.data4));
    let mut frames = Frames::new(id, |line| session.log(line));
    let (child, mut pipes) = start(machine, file, args)?;
    let handle = child.as_raw_handle();
    let mut deadline = Instant::now() + Duration::from_secs(seconds);
    let mut code = None;
    let mut open = [true, true];
    let mut tails = [Lines::default(), Lines::default()];
    let mut stdout = Vec::new();
    let capture = matches!(tool, Tool::Version | Tool::Status);
    let mut lost = false;
    let mut buf = [0; 8192];
    while Instant::now() < deadline {
        let mut progress = false;
        for i in 0..2 {
            if !open[i] {
                continue;
            }
            let count = match available(&pipes[i]) {
                Ok(Some(0)) => continue,
                Ok(Some(n)) => {
                    let cap = n.min(buf.len());
                    pipes[i].read(&mut buf[..cap]).unwrap_or_else(|_| {
                        lost = true;
                        0
                    })
                }
                Ok(None) => 0,
                Err(_) => {
                    lost = true;
                    0
                }
            };
            open[i] = count != 0;
            progress |= count != 0;
            if diagnose {
                frames.feed(
                    ["StandardOutput", "StandardError"][i],
                    &mut tails[i],
                    &buf[..count],
                );
            }
            if capture && i == 0 {
                if stdout.len() + count > 4 * 1024 * 1024 {
                    lost = true;
                } else {
                    stdout.extend_from_slice(&buf[..count]);
                }
            }
        }
        if code.is_none() {
            // SAFETY: process handle is owned until both streams have drained.
            match unsafe { WaitForSingleObject(handle, if progress { 0 } else { 20 }) } {
                WAIT_OBJECT_0 => {
                    let mut status = 0;
                    // SAFETY: the process has terminated and status is writable.
                    require(
                        unsafe { GetExitCodeProcess(handle, &mut status) } != 0,
                        "Cannot query tool result",
                    )?;
                    code = Some(status as i32);
                    deadline = Instant::now() + Duration::from_secs(2);
                }
                WAIT_TIMEOUT => continue,
                _ => break,
            }
        }
        if !open.contains(&true) {
            break;
        }
        if !progress {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if code.is_none() {
        // SAFETY: this handle identifies exactly our child, independent of PID reuse.
        unsafe {
            TerminateProcess(handle, 1);
            WaitForSingleObject(handle, 2000);
        }
    }
    if diagnose {
        frames.end(
            code.unwrap_or(-1),
            code.is_none(),
            lost || open.contains(&true),
        );
    }
    if tool == Tool::Status && matches!(code, None | Some(3)) {
        return Ok(None);
    }
    require(code == Some(0), "Package tool failed or timed out")?;
    if !capture {
        return Ok(None);
    }
    require(!lost && !open[0], "Incomplete package response")?;
    String::from_utf8(stdout)
        .map(Some)
        .map_err(|_| "Invalid package response")
}
