//! Local one-client channel. Both peers independently bind process and package.
use super::{
    Action, Identity, Manifest, Result, current, elevated,
    engine::{Engine, nonce, private},
    package, require, select, wide,
};
use crate::model::{Event, attempt, retryable};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{Pipes::*, RemoteDesktop::ProcessIdToSessionId, Threading::*},
    UI::{Shell::*, WindowsAndMessaging::SW_NORMAL},
};

#[derive(Serialize, Deserialize, PartialEq, Debug)]
pub(super) enum Command {
    Begin,
    Cancel,
    Close,
}
#[derive(Serialize, Deserialize)]
struct Plan {
    action: Action,
    zh: bool,
    current: Option<Identity>,
    digest: String,
}
pub(super) enum Update {
    Ready,
    Event(Event),
    Denied,
    Lost(u32),
}
struct Channel {
    file: File,
    tx: u32,
    rx: u32,
}
impl Channel {
    fn send(&mut self, id: u32, value: &impl Serialize) -> Result<()> {
        let bytes = serde_json::to_vec(value).map_err(|_| 13u32)?;
        require(bytes.len() <= 4096)?;
        self.tx = self.tx.checked_add(1).ok_or(13u32)?;
        let mut frame = Vec::new();
        for n in [1, id, self.tx, bytes.len() as u32] {
            frame.extend(n.to_le_bytes())
        }
        frame.extend(bytes);
        self.file.write_all(&frame).map_err(|_| 109)
    }
    fn receive<T: DeserializeOwned>(&mut self, id: u32) -> Result<Option<T>> {
        let mut available = 0;
        // SAFETY: query the amount available without consuming a partial frame.
        if unsafe {
            PeekNamedPipe(
                self.file.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            return Err(109);
        }
        if available < 16 {
            return Ok(None);
        }
        let mut header = [0; 16];
        self.file.read_exact(&mut header).map_err(|_| 109u32)?;
        let mut words = header
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
        self.rx = self.rx.checked_add(1).ok_or(13u32)?;
        for n in [1, id, self.rx] {
            require(words.next() == Some(n))?
        }
        let size = words.next().ok_or(13u32)?;
        require(size <= 4096 && available >= 16 + size)?;
        let mut buf = vec![0; size as usize];
        self.file.read_exact(&mut buf).map_err(|_| 109u32)?;
        serde_json::from_slice(&buf).map(Some).map_err(|_| 13)
    }
}
fn session_id(pid: u32) -> Result<u32> {
    let mut local = 0;
    // SAFETY: the output is writable for one session ID.
    require(unsafe { ProcessIdToSessionId(pid, &mut local) } != 0)?;
    Ok(local)
}

// The shell can return only limited query and synchronize access across UAC.
// Use the connected client's session instead of reopening the elevated PID.
fn check_worker(
    process: &OwnedHandle,
    pid: u32,
    session: u32,
    exe: &Path,
    pinned: &File,
) -> Result<()> {
    let h = process.as_raw_handle();
    // SAFETY: process owns the shell's handle throughout validation.
    require(pid != 0 && unsafe { GetProcessId(h) } == pid)?;
    require(session_id(std::process::id())? == session)?;
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: len gives the writable capacity in UTF-16 units.
    require(unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) } != 0)?;
    let image = PathBuf::from(OsString::from_wide(&buf[..len as usize]));
    require(
        image.canonicalize().map_err(|_| 1620u32)? == exe.canonicalize().map_err(|_| 1620u32)?,
    )?;
    package::check_image_path(&image, pinned)?;
    // SAFETY: zero timeout probes liveness on the same handle.
    require(unsafe { WaitForSingleObject(h, 0) } == WAIT_TIMEOUT)
}

fn check_parent(process: &OwnedHandle, pid: u32) -> Result<()> {
    let h = process.as_raw_handle();
    // SAFETY: worker holds a query handle for the pipe server.
    require(unsafe { GetProcessId(h) } == pid)?;
    require(session_id(pid)? == session_id(std::process::id())?)?;
    package::check_peer(h)?;
    // SAFETY: the handle has SYNCHRONIZE access.
    require(unsafe { WaitForSingleObject(h, 0) } == WAIT_TIMEOUT)
}
fn pipe(id: &str) -> String {
    format!(r"\\.\pipe\Setup-{id}")
}
fn connect() -> Result<(Channel, OwnedHandle)> {
    let id = nonce()?;
    let name = wide(pipe(&id));
    // SAFETY: local pipe with one instance, anonymous users excluded, handle transferred once.
    unsafe {
        let raw = private("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)", |a| {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
                1,
                65536,
                65536,
                0,
                a,
            )
        })?;
        if raw == INVALID_HANDLE_VALUE {
            return Err(GetLastError());
        }
        let file = File::from_raw_handle(raw);
        let path = std::env::current_exe().map_err(|_| 2u32)?;
        let pinned = package::pinned_image()?;
        package::check_image_path(&path, pinned)?;
        let exe = wide(&path);
        let args = wide(format!("--worker {id} {}", std::process::id()));
        let verb = wide("runas");
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as _,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: verb.as_ptr(),
            lpFile: exe.as_ptr(),
            lpParameters: args.as_ptr(),
            nShow: SW_NORMAL,
            ..Default::default()
        };
        if ShellExecuteExW(&mut info) == 0 {
            return Err(GetLastError());
        }
        require(!info.hProcess.is_null())?;
        let process = OwnedHandle::from_raw_handle(info.hProcess);
        let start = Instant::now();
        loop {
            if ConnectNamedPipe(raw, null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED {
                break;
            }
            if start.elapsed() > Duration::from_secs(90)
                || WaitForSingleObject(info.hProcess, 25) != WAIT_TIMEOUT
            {
                return Err(109);
            }
        }
        let mut pid = 0;
        require(GetNamedPipeClientProcessId(raw, &mut pid) != 0)?;
        let mut session = 0;
        require(GetNamedPipeClientSessionId(raw, &mut session) != 0)?;
        check_worker(&process, pid, session, &path, pinned)?;
        require(SetNamedPipeHandleState(raw, &PIPE_WAIT, null(), null()) != 0)?;
        Ok((Channel { file, tx: 0, rx: 0 }, process))
    }
}
pub(super) fn parent(
    m: &Manifest,
    action: Action,
    zh: bool,
    old: Option<Identity>,
    rx: Receiver<Command>,
    tx: Sender<Update>,
) {
    let run = || -> Result<()> {
        let plan = Plan {
            action,
            zh,
            current: old,
            digest: m.hash.clone(),
        };
        if elevated() {
            tx.send(Update::Ready).map_err(|_| 109u32)?;
            return serve(m, plan, Link::Local(&rx, &tx)).map(|_| ());
        }
        let (mut channel, _process) = connect()?;
        channel.send(0, &plan)?;
        let mut id = 1;
        channel.send(id, &Command::Begin)?;
        tx.send(Update::Ready).map_err(|_| 109u32)?;
        let mut waiting = false;
        loop {
            if let Some(event) = channel.receive::<Event>(id)? {
                let mut finished = false;
                if let Event::Finished(code) = event {
                    waiting = true;
                    finished = !retryable(code)
                }
                tx.send(Update::Event(event)).map_err(|_| 109u32)?;
                if finished {
                    return Ok(());
                }
                continue;
            }
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(Command::Begin) if waiting => {
                    id += 1;
                    waiting = false;
                    channel.send(id, &Command::Begin)?
                }
                Ok(Command::Cancel) if !waiting => channel.send(id, &Command::Cancel)?,
                Ok(Command::Close) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                _ => (),
            }
        }
    };
    if let Err(code) = run() {
        let _ = tx.send(if code == 1223 {
            Update::Denied
        } else {
            Update::Lost(code)
        });
    }
}
pub(super) fn worker(m: &Manifest, args: &[String]) -> Result<u32> {
    let [id, parent] = args else { return Err(1639) };
    require(elevated() && id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(pipe(id))
        .map_err(|_| 109u32)?;
    let mut pid = 0;
    // SAFETY: PID comes from this connected pipe. Hold the peer open until worker exit.
    let process = unsafe {
        require(
            GetNamedPipeServerProcessId(file.as_raw_handle(), &mut pid) != 0
                && pid.to_string() == *parent,
        )?;
        let raw = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
        require(!raw.is_null())?;
        OwnedHandle::from_raw_handle(raw)
    };
    check_parent(&process, pid)?;
    let mut channel = Channel { file, tx: 0, rx: 0 };
    let start = Instant::now();
    let plan: Plan = loop {
        if let Some(p) = channel.receive(0)? {
            break p;
        }
        if start.elapsed() > Duration::from_secs(90) {
            return Err(1460);
        }
        std::thread::park_timeout(Duration::from_millis(20));
    };
    serve(m, plan, Link::Pipe(channel))
}

// An already elevated UI uses the same validation and retry loop without a
// second launch. The first Begin is the click that created the local session.
enum Link<'a> {
    Pipe(Channel),
    Local(&'a Receiver<Command>, &'a Sender<Update>),
}
impl Link<'_> {
    fn command(&mut self, id: u32) -> Result<Option<Command>> {
        match self {
            Self::Pipe(c) => c.receive(id),
            Self::Local(rx, _) => match rx.try_recv() {
                Ok(cmd) => Ok(Some(cmd)),
                Err(mpsc::TryRecvError::Empty) => Ok(None),
                Err(mpsc::TryRecvError::Disconnected) => Err(109),
            },
        }
    }
    fn event(&mut self, id: u32, event: Event) -> Result<()> {
        match self {
            Self::Pipe(c) => c.send(id, &event),
            Self::Local(_, tx) => tx.send(Update::Event(event)).map_err(|_| 109),
        }
    }
}
fn serve(m: &Manifest, plan: Plan, mut link: Link<'_>) -> Result<u32> {
    for id in 1..=32 {
        let start = Instant::now();
        while id != 1 || matches!(link, Link::Pipe(_)) {
            match link.command(id)? {
                Some(Command::Begin) => break,
                Some(_) => return Err(1602),
                None if start.elapsed() > Duration::from_secs(600) => return Err(1460),
                _ => std::thread::park_timeout(Duration::from_millis(30)),
            }
        }
        let old = current(m)?;
        require(
            plan.digest == m.hash
                && plan.current == old
                && select(&m.id, old.as_ref(), plan.action == Action::Remove)? == plan.action,
        )?;
        let cancel = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel(512);
        let code = std::thread::scope(|scope| -> Result<u32> {
            let flag = &cancel;
            scope.spawn(move || {
                attempt(
                    &mut Engine {
                        m,
                        zh: plan.zh,
                        log: None,
                        passive: false,
                        cancel: flag,
                    },
                    plan.action,
                    |e| {
                        let _ = tx.send(e);
                    },
                )
            });
            loop {
                match link.command(id) {
                    Ok(None) => (),
                    Ok(Some(Command::Cancel)) => cancel.store(true, Ordering::Release),
                    _ => {
                        cancel.store(true, Ordering::Release);
                        drop(rx);
                        return Err(109);
                    }
                }
                match rx.recv_timeout(Duration::from_millis(30)) {
                    Ok(e) => {
                        let result = if let Event::Finished(n) = &e {
                            Some(*n)
                        } else {
                            None
                        };
                        if link.event(id, e).is_err() {
                            cancel.store(true, Ordering::Release);
                            drop(rx);
                            return Err(109);
                        }
                        if let Some(code) = result {
                            return Ok(code);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(109),
                    _ => (),
                }
            }
        })?;
        if !retryable(code) {
            return Ok(code);
        }
    }
    Err(1460)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own_process(access: u32) -> OwnedHandle {
        // SAFETY: open only this test process and transfer the new handle once.
        unsafe {
            let handle = OpenProcess(access, 0, std::process::id());
            assert!(!handle.is_null());
            OwnedHandle::from_raw_handle(handle)
        }
    }

    #[test]
    fn worker_accepts_limited_query_and_synchronize() {
        let process = own_process(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE);
        let pid = std::process::id();
        let session = session_id(pid).unwrap();
        let exe = std::env::current_exe().unwrap();
        let pinned = File::open(&exe).unwrap();
        assert_eq!(check_worker(&process, pid, session, &exe, &pinned), Ok(()));
        assert_eq!(
            check_worker(&process, pid + 1, session, &exe, &pinned),
            Err(1620)
        );
        assert_eq!(
            check_worker(&process, pid, session ^ 1, &exe, &pinned),
            Err(1620)
        );
        assert_eq!(
            check_worker(&process, pid, session, exe.parent().unwrap(), &pinned),
            Err(1620)
        );
        for access in [PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE] {
            assert_eq!(
                check_worker(&own_process(access), pid, session, &exe, &pinned),
                Err(1620)
            );
        }
    }
}
