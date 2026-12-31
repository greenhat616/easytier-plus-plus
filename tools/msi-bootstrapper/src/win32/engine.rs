//! One Windows Installer transaction per attempt. Never run product helpers here.
use super::{Action, Manifest, Result, cache::Source, check, require, string, wide};
use crate::{
    diagnostic::Frames,
    model::{Event, MsiEngine, Progress, attempt, success},
};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{ERROR_MORE_DATA, LocalFree},
    Globalization::GetUserDefaultUILanguage,
    Security::{
        Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, SECURITY_ATTRIBUTES,
    },
    System::{ApplicationInstallationAndServicing::*, Com::CoCreateGuid},
    UI::WindowsAndMessaging::{
        IDABORT, IDCANCEL, IDIGNORE, IDOK, MB_ABORTRETRYIGNORE, MB_OK, MB_OKCANCEL, MB_RETRYCANCEL,
        MB_TYPEMASK, MB_YESNOCANCEL,
    },
};

pub(super) fn nonce() -> Result<String> {
    let mut id = windows_sys::core::GUID::default();
    // SAFETY: writable GUID, no allocated output.
    require(unsafe { CoCreateGuid(&mut id) } == 0)?;
    Ok(format!(
        "{:08x}{:04x}{:04x}{:016x}",
        id.data1,
        id.data2,
        id.data3,
        u64::from_le_bytes(id.data4)
    ))
}
pub(super) fn private<T>(sddl: &str, f: impl FnOnce(&SECURITY_ATTRIBUTES) -> T) -> Result<T> {
    let mut ptr = null_mut();
    // SAFETY: the descriptor lives through the synchronous creation call, then LocalFree releases it.
    unsafe {
        require(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                1,
                &mut ptr,
                null_mut(),
            ) != 0,
        )?;
        let result = f(&SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as _,
            lpSecurityDescriptor: ptr,
            bInheritHandle: 0,
        });
        LocalFree(ptr);
        Ok(result)
    }
}
enum Record {
    Action(String),
    Line(String),
    FilesInUse(String),
    Progress([i32; 4]),
    Cancel(bool),
    Error(u32),
}
struct Context<'a> {
    send: SyncSender<Record>,
    allowed: AtomicBool,
    cancel: &'a AtomicBool,
    zh: bool,
}

fn files_in_use(rm: bool, zh: bool, count: u32, text: impl Fn(u32) -> String) -> String {
    let heading = match (rm, zh) {
        (true, true) => "文件占用（重启管理器）",
        (true, false) => "Files in use (Restart Manager)",
        (false, true) => "文件占用（可能需要重启系统）",
        (false, false) => "Files in use (restart may be required)",
    };
    // Bound work in the callback and keep the serialized detail below the
    // 4096-byte pipe limit even with four-byte characters in every name.
    const MAX_FIELDS: u32 = 24;
    let mut apps = Vec::new();
    for i in (1..=count.min(MAX_FIELDS)).step_by(2) {
        let first = text(i);
        let second = if i < count {
            text(i + 1)
        } else {
            String::new()
        };
        // RM supplies PID/name. Legacy FilesInUse can supply file/PID
        // or file/window title. Never export a window title or full path.
        let (pid, name) = if rm { (first, second) } else { (second, first) };
        let mut name = name
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        name.retain(|c| c.is_alphanumeric() || " ._()-+…".contains(c));
        if let Some((end, _)) = name.char_indices().nth(64) {
            name.truncate(end);
            name.push('…');
        }
        match (name.trim(), pid.parse::<u32>().ok().filter(|p| *p != 0)) {
            ("", None) => (),
            ("", Some(p)) => apps.push(format!("PID {p}")),
            (s, None) => apps.push(s.to_owned()),
            (s, Some(p)) => apps.push(format!("{s} (PID {p})")),
        }
    }
    if count > MAX_FIELDS {
        apps.push("…".into());
    }
    if apps.is_empty() {
        heading.into()
    } else {
        format!(
            "{heading}{}{}",
            if zh { "：" } else { ": " },
            apps.join(", ")
        )
    }
}

fn cancel_response(msg: u32) -> i32 {
    // Restart Manager has its own response contract. For ordinary dialogs
    // without a cancel button, leave the request pending for the next callback.
    let kind = msg as i32 & INSTALLMESSAGE_TYPEMASK;
    match kind {
        INSTALLMESSAGE_FILESINUSE
        | INSTALLMESSAGE_ERROR
        | INSTALLMESSAGE_WARNING
        | INSTALLMESSAGE_FATALEXIT
        | INSTALLMESSAGE_INFO
        | INSTALLMESSAGE_USER => match msg & MB_TYPEMASK {
            MB_ABORTRETRYIGNORE => IDABORT,
            MB_OKCANCEL | MB_YESNOCANCEL | MB_RETRYCANCEL => IDCANCEL,
            MB_OK if kind == INSTALLMESSAGE_FILESINUSE => IDCANCEL,
            _ => 0,
        },
        _ => IDCANCEL,
    }
}

unsafe extern "system" fn callback(ptr: *mut std::ffi::c_void, msg: u32, h: u32) -> i32 {
    std::panic::catch_unwind(|| {
        // SAFETY: context is shared, valid until callback removal. The borrowed record is read only in this callback.
        unsafe {
            let ctx = &*ptr.cast::<Context<'_>>();
            let field = |n| MsiRecordGetInteger(h, n);
            let send = |r| {
                let _ = ctx.send.try_send(r);
            };
            let kind = msg as i32 & INSTALLMESSAGE_TYPEMASK;
            let text = |n| {
                let mut buf = [0; 1024];
                match MsiRecordGetStringW(h, n, buf.as_mut_ptr(), &mut 1024) {
                    0 => string(&buf),
                    ERROR_MORE_DATA
                        if matches!(
                            kind,
                            INSTALLMESSAGE_RMFILESINUSE | INSTALLMESSAGE_FILESINUSE
                        ) =>
                    {
                        "…".into()
                    }
                    _ => String::new(),
                }
            };
            let mut response = 0;
            match kind {
                INSTALLMESSAGE_COMMONDATA if field(1) == 2 => {
                    let on = field(2) == 1;
                    ctx.allowed.store(on, Ordering::Release);
                    send(Record::Cancel(on))
                }
                INSTALLMESSAGE_ACTIONSTART => send(Record::Action(text(1))),
                INSTALLMESSAGE_ACTIONDATA => send(Record::Progress([4, 0, 0, 0])),
                INSTALLMESSAGE_PROGRESS => {
                    send(Record::Progress([field(1), field(2), field(3), field(4)]))
                }
                INSTALLMESSAGE_ERROR
                | INSTALLMESSAGE_WARNING
                | INSTALLMESSAGE_FATALEXIT
                | INSTALLMESSAGE_INFO => {
                    if msg >> 24 != 4 && field(1) > 0 {
                        send(Record::Error(field(1) as u32))
                    }
                    for i in 0..=MsiRecordGetFieldCount(h).min(4) {
                        let line = text(i);
                        if line.contains("MSID1|") {
                            send(Record::Line(line))
                        }
                    }
                }
                INSTALLMESSAGE_USER => (),
                // A repair requests the original MSI even when it is already
                // cached. Only Windows Installer may resolve that request.
                INSTALLMESSAGE_RESOLVESOURCE => return 0,
                INSTALLMESSAGE_FILESINUSE | INSTALLMESSAGE_RMFILESINUSE => {
                    let rm = kind == INSTALLMESSAGE_RMFILESINUSE;
                    let count = if h == 0 { 0 } else { MsiRecordGetFieldCount(h) };
                    send(Record::FilesInUse(files_in_use(rm, ctx.zh, count, text)));
                    response = if rm { IDOK } else { IDIGNORE };
                }
                INSTALLMESSAGE_OUTOFDISKSPACE => {
                    send(Record::Error(msg >> 24));
                    return if msg & MB_TYPEMASK == MB_ABORTRETRYIGNORE {
                        IDABORT
                    } else {
                        IDCANCEL
                    };
                }
                _ => return 0,
            }
            if ctx.allowed.load(Ordering::Acquire) && ctx.cancel.load(Ordering::Acquire) {
                cancel_response(msg)
            } else {
                response
            }
        }
    })
    .unwrap_or(-1)
}
fn properties(action: Action, zh: bool, ui_language: u16) -> &'static str {
    match action {
        Action::Repair => "REBOOT=ReallySuppress REINSTALL=ALL REINSTALLMODE=amus",
        // The MSI advertises 2052 in its Template. Let Installer select the
        // embedded transform on zh-CN instead of requesting it a second time.
        Action::Install | Action::Upgrade if zh && ui_language != 2052 => {
            "REBOOT=ReallySuppress TRANSFORMS=:2052"
        }
        _ => "REBOOT=ReallySuppress",
    }
}

pub(super) struct Engine<'a> {
    pub m: &'a Manifest,
    pub zh: bool,
    pub log: Option<&'a str>,
    pub passive: bool,
    pub cancel: &'a AtomicBool,
}
impl Engine<'_> {
    fn transaction(
        &self,
        path: &Path,
        action: Action,
        log: &Path,
        send: SyncSender<Record>,
    ) -> u32 {
        let context = Context {
            send,
            allowed: AtomicBool::new(false),
            cancel: self.cancel,
            zh: self.zh,
        };
        // SAFETY: query the account actually calling MSI, which can differ from the UI's.
        let props = properties(action, self.zh, unsafe { GetUserDefaultUILanguage() });
        let level = if self.passive {
            INSTALLUILEVEL_BASIC | INSTALLUILEVEL_PROGRESSONLY
        } else {
            INSTALLUILEVEL_NONE
        };
        // SAFETY: this worker serialises MSI calls. Callback removed before dropping context, all strings live through their call.
        unsafe {
            let old = MsiSetInternalUI(level, null_mut());
            if old == 0 {
                return 1622;
            }
            let mut code = MsiEnableLogW(0x1fff, wide(log).as_ptr(), 2);
            if code == 0 {
                if !self.passive {
                    code = MsiSetExternalUIRecord(
                        Some(callback),
                        0x02000fff,
                        (&context as *const Context).cast(),
                        None,
                    )
                }
                if code == 0 {
                    code = if self.cancel.load(Ordering::Acquire) {
                        1602
                    } else if action == Action::Remove {
                        MsiConfigureProductExW(
                            wide(&self.m.id.product).as_ptr(),
                            INSTALLLEVEL_DEFAULT,
                            INSTALLSTATE_ABSENT,
                            wide(props).as_ptr(),
                        )
                    } else {
                        MsiInstallProductW(wide(path).as_ptr(), wide(props).as_ptr())
                    };
                    if !self.passive {
                        MsiSetExternalUIRecord(None, 0, null(), None);
                    }
                }
                MsiEnableLogW(0, null(), 0);
            }
            MsiSetInternalUI(old, null_mut());
            code
        }
    }
}
#[derive(Default)]
struct Tail {
    file: Option<File>,
    partial: Vec<u8>,
    used: usize,
}
impl Tail {
    fn read(&mut self, path: &Path, end: bool, mut line: impl FnMut(&str)) {
        if self.file.is_none() {
            self.file = File::open(path).ok()
        }
        let Some(f) = self.file.as_mut() else { return };
        let mut buf = [0; 8192];
        while self.used < 64 * 1024 * 1024 {
            let Ok(n) = f.read(&mut buf) else { break };
            if n == 0 {
                break;
            }
            self.used += n;
            for &b in &buf[..n] {
                match b {
                    0 | 13 => (),
                    10 => {
                        line(&String::from_utf8_lossy(&self.partial));
                        self.partial.clear()
                    }
                    _ if self.partial.len() < 65536 => self.partial.push(b),
                    _ => (),
                }
            }
        }
        if end && !self.partial.is_empty() {
            line(&String::from_utf8_lossy(&self.partial))
        }
    }
}
impl MsiEngine for Engine<'_> {
    fn run(&mut self, action: Action, out: &mut dyn FnMut(Event)) -> u32 {
        let source = match Source::open(self.m) {
            Ok(p) => p,
            Err(c) => return c,
        };
        let path = &source.path;
        let default = &source.log;
        let log = self.log.map(Path::new).unwrap_or(default);
        let (tx, rx) = mpsc::sync_channel(1024);
        let mut progress = Progress::default();
        let mut frames = Frames::default();
        let mut tail = Tail::default();
        let mut last = None;
        let mut active = false;
        let mut log_action = false;
        let code = std::thread::scope(|scope| {
            let task = scope.spawn(|| self.transaction(path, action, log, tx));
            loop {
                let mut done = false;
                match rx.recv_timeout(Duration::from_millis(80)) {
                    Ok(Record::Action(s))
                        if s.len() <= 72
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._".contains(&b)) =>
                    {
                        active = self.m.brand.stages.contains_key(&s);
                        out(Event::Stage(s))
                    }
                    Ok(Record::Progress(p)) => {
                        let value = progress.update(p);
                        if value != last {
                            if let Some(n) = value {
                                out(Event::Percent(n))
                            }
                            last = value
                        }
                    }
                    Ok(Record::Line(s)) if active => {
                        if let Some(line) = frames.line(&s) {
                            out(Event::Detail(line))
                        }
                    }
                    Ok(Record::FilesInUse(s)) => out(Event::Detail(s)),
                    Ok(Record::Error(n)) => out(Event::Error(n)),
                    Ok(Record::Cancel(allowed)) => out(Event::Cancel(allowed)),
                    Err(mpsc::RecvTimeoutError::Disconnected) => done = true,
                    _ => (),
                }
                {
                    tail.read(log, done, |s| {
                        if let Some((_, schedule)) = s.split_once("CustomActionSchedule(Action=") {
                            log_action = schedule.split_once(',').is_some_and(|(action, _)| {
                                self.m.brand.stages.contains_key(action)
                            });
                        }
                        if (log_action
                            || self
                                .m
                                .brand
                                .stages
                                .keys()
                                .any(|k| s.starts_with(&format!("{k}:"))))
                            && let Some(line) = frames.line(s)
                        {
                            out(Event::Detail(line))
                        }
                    });
                }
                if done {
                    break;
                }
            }
            task.join().unwrap_or(1603)
        });
        let mut summary = frames.summary();
        summary.incomplete |= tail.used >= 64 * 1024 * 1024;
        if summary.incomplete {
            out(Event::Detail("incomplete".into()))
        }
        out(Event::Summary(summary));
        drop(tail);
        if success(code) && self.log.is_none() {
            let _ = fs::remove_file(default);
        }
        source.finish(code == 0 && action == Action::Remove);
        code
    }
}
pub(super) fn unattended(
    m: &Manifest,
    action: Action,
    zh: bool,
    log: Option<&str>,
    passive: bool,
) -> Result<u32> {
    check(if log.is_some_and(|s| !Path::new(s).is_absolute()) {
        1639
    } else {
        0
    })?;
    Ok(attempt(
        &mut Engine {
            m,
            zh,
            log,
            passive,
            cancel: &AtomicBool::new(false),
        },
        action,
        |_| {},
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(msg: i32, allowed: bool, cancel: bool) -> (i32, Record) {
        let (send, events) = mpsc::sync_channel(2);
        let context = Context {
            send,
            allowed: AtomicBool::new(allowed),
            cancel: &AtomicBool::new(cancel),
            zh: false,
        };
        // SAFETY: the context outlives this call and zero denotes no record.
        let result = unsafe {
            callback(
                std::ptr::from_ref(&context).cast_mut().cast(),
                msg as u32,
                0,
            )
        };
        let event = events.try_recv().unwrap();
        assert!(events.try_recv().is_err());
        (result, event)
    }

    #[test]
    fn files_in_use_continue_unless_cancelled() {
        for (msg, expected, cancelled) in [
            (INSTALLMESSAGE_RMFILESINUSE, IDOK, IDCANCEL),
            (INSTALLMESSAGE_FILESINUSE, IDIGNORE, IDCANCEL),
            (
                INSTALLMESSAGE_FILESINUSE | MB_ABORTRETRYIGNORE as i32,
                IDIGNORE,
                IDABORT,
            ),
        ] {
            let (result, record) = response(msg, true, false);
            assert_eq!(result, expected);
            assert!(matches!(record, Record::FilesInUse(s) if s.starts_with("Files in use")));
            assert_eq!(response(msg, false, true).0, expected);
            assert_eq!(response(msg, true, true).0, cancelled);
        }
    }

    #[test]
    fn cancellation_respects_dialog_buttons_and_defers_when_unavailable() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_YESNO};
        for kind in [
            INSTALLMESSAGE_ERROR,
            INSTALLMESSAGE_WARNING,
            INSTALLMESSAGE_FATALEXIT,
            INSTALLMESSAGE_INFO,
            INSTALLMESSAGE_USER,
        ] {
            for (buttons, expected) in [
                (MB_ABORTRETRYIGNORE, IDABORT),
                (MB_OKCANCEL, IDCANCEL),
                (MB_YESNOCANCEL, IDCANCEL),
                (MB_RETRYCANCEL, IDCANCEL),
                (MB_YESNO, 0),
                (MB_OK, 0),
            ] {
                assert_eq!(
                    cancel_response(kind as u32 | buttons | MB_ICONWARNING),
                    expected
                );
            }
        }
        assert_eq!(response(INSTALLMESSAGE_ACTIONDATA, true, true).0, IDCANCEL);
    }

    #[test]
    fn files_in_use_log_keeps_pairs_and_bounds_private_fields() {
        let fields = ["42", "编辑器", "", "Viewer", "", "", "99"];
        let line = files_in_use(true, true, fields.len() as u32, |i| {
            fields[i as usize - 1].into()
        });
        assert_eq!(
            line,
            "文件占用（重启管理器）：编辑器 (PID 42), Viewer, PID 99"
        );
        let fields = [
            r"C:\Private\app.exe",
            "window title",
            "other.exe",
            "123",
            "456",
            "private title",
        ];
        let line = files_in_use(false, false, fields.len() as u32, |i| {
            fields[i as usize - 1].into()
        });
        assert_eq!(
            line,
            "Files in use (restart may be required): app.exe, other.exe (PID 123), 456"
        );
        let line = files_in_use(true, false, u32::MAX, |i| {
            if i % 2 == 1 {
                u32::MAX.to_string()
            } else {
                format!("\r\n{}", "𠀀".repeat(512))
            }
        });
        assert!(line.ends_with('…') && !line.contains(char::is_control));
        assert!(serde_json::to_vec(&Event::Detail(line)).unwrap().len() <= 4096);
    }

    #[test]
    fn out_of_disk_space_still_stops_installation() {
        assert!(matches!(
            response(INSTALLMESSAGE_OUTOFDISKSPACE, true, false),
            (2, Record::Error(7))
        ));
        assert!(matches!(
            response(INSTALLMESSAGE_OUTOFDISKSPACE | 2, true, false),
            (3, Record::Error(7))
        ));
    }

    #[test]
    fn only_force_chinese_when_installer_will_not_select_it() {
        for action in [Action::Install, Action::Upgrade] {
            assert_eq!(properties(action, true, 2052), "REBOOT=ReallySuppress");
            for language in [1033, 1028] {
                assert_eq!(
                    properties(action, true, language),
                    "REBOOT=ReallySuppress TRANSFORMS=:2052"
                );
            }
            assert_eq!(properties(action, false, 1033), "REBOOT=ReallySuppress");
        }
        assert_eq!(
            properties(Action::Remove, true, 1033),
            "REBOOT=ReallySuppress"
        );
        assert_eq!(
            properties(Action::Repair, true, 1033),
            "REBOOT=ReallySuppress REINSTALL=ALL REINSTALLMODE=amus"
        );
    }

    #[test]
    fn repair_source_resolution_is_left_to_windows_installer() {
        let (send, events) = mpsc::sync_channel(1);
        let context = Context {
            send,
            allowed: AtomicBool::new(true),
            cancel: &AtomicBool::new(false),
            zh: false,
        };
        // SAFETY: the context lives through this synchronous call. The
        // source request must be passed through without reading a record.
        let response = unsafe {
            callback(
                std::ptr::from_ref(&context).cast_mut().cast(),
                INSTALLMESSAGE_RESOLVESOURCE as u32,
                0,
            )
        };
        assert_eq!(response, 0);
        assert!(events.try_recv().is_err());
    }
}
