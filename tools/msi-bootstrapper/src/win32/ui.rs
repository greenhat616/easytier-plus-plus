//! Native single-window Fluent wizard aligned with `doc#158`.
//! All controls and GDI resources are owned by the message thread.
use super::{
    Action, Identity, Manifest, Result, current, elevated, require, select,
    session::{self, Command, Update},
    signer, string,
    theme::{
        CharFormat2W, Palette, ThemeMode, draw_hline, fill_round_rect, load_native_shield_icon, rgb,
    },
    wide,
};
use crate::diagnostic::Summary;
use crate::model::{Event, retryable, success};
use std::{
    cell::Cell,
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{ApplicationInstallationAndServicing::*, LibraryLoader::*},
    UI::{
        Accessibility::HIGHCONTRASTW, Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*,
        WindowsAndMessaging::*,
    },
};

const CLICK: u32 = WM_APP + 1;
const MAIN: usize = 10;
const CLOSE: usize = 11;
const REMOVE: usize = 12;
const DETAILS: usize = 13;
const COPY: usize = 14;
const OPEN: usize = 15;
const LAUNCH: usize = 16;
const LICENSE: usize = 17;
const LOG: usize = 18;
const RESTART: usize = 20;
// Hidden Static child keeping WM_GETTEXT accessible for screen readers and tier-3 tests.
const BODY: usize = 21;

thread_local! {
    static HOVERED_ID: Cell<usize> = const { Cell::new(0) };
}
static ORIG_BTN_PROC: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DummyScenario {
    /// Default end-to-end flow: Upgrade welcome -> Progress -> Attempt 1 cleanup blocked -> Retry -> Progress -> Done.
    UpgradeBlocked,
    /// Fresh install welcome -> Progress -> Done.
    FreshInstall,
    /// Fresh install welcome -> Progress -> Attempt 1 file-in-use (MSI 32) -> Retry -> Progress -> Done.
    GenericFailure,
    /// Same-version maintenance welcome (Repair / Uninstall) -> Progress -> Done.
    Maintenance,
    /// Upgrade welcome -> Progress -> Done with exit code 3010 (Restart required).
    RebootRequired,
}

impl DummyScenario {
    fn initial_action(self) -> Action {
        match self {
            Self::UpgradeBlocked | Self::RebootRequired => Action::Upgrade,
            Self::FreshInstall | Self::GenericFailure => Action::Install,
            Self::Maintenance => Action::Repair,
        }
    }

    fn fails_on_first_attempt(self) -> bool {
        matches!(self, Self::UpgradeBlocked | Self::GenericFailure)
    }
}

struct DummySession {
    scenario: DummyScenario,
    attempt: u32,
    tick: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Welcome,
    Running,
    Failed,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LogTone {
    Normal,
    Dim,
    Error,
    Success,
}

struct LogEntry {
    prefix: String,
    text: String,
    tone: LogTone,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    Primary,
    Secondary,
    Danger,
    Ghost,
    Link,
    Drawer,
    Checkbox,
}

struct FontSet {
    body: HFONT,
    body_bold: HFONT,
    title: HFONT,
    small: HFONT,
    small_bold: HFONT,
    mono: HFONT,
    badge: HFONT,
}

impl FontSet {
    fn new(dpi: u32, zh: bool) -> Self {
        let px = |n: i32| (n * dpi as i32 + 48) / 96;
        let ui_face = if zh { "Microsoft YaHei UI" } else { "Segoe UI" };
        let bold_weight = if zh { 700 } else { 600 };
        let make = |face: &str, size: i32, weight: i32| -> HFONT {
            // SAFETY: CreateFontW returns a GDI font handle owned by FontSet.
            unsafe {
                CreateFontW(
                    -px(size),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    6, // CLEARTYPE_NATURAL_QUALITY
                    0,
                    wide(face).as_ptr(),
                )
            }
        };
        Self {
            body: make(ui_face, 13, 400),
            body_bold: make(ui_face, 13, bold_weight),
            title: make(ui_face, 18, bold_weight),
            small: make(ui_face, 12, 400),
            small_bold: make(ui_face, 12, bold_weight),
            mono: make("Consolas", 12, 400),
            badge: make(ui_face, 20, 700),
        }
    }

    fn destroy(self) {
        // SAFETY: each handle was created by CreateFontW and is no longer selected.
        unsafe {
            for f in [
                self.body,
                self.body_bold,
                self.title,
                self.small,
                self.small_bold,
                self.mono,
                self.badge,
            ] {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
        }
    }
}

struct Window {
    start: std::time::Instant,
    h: HWND,
    instance: HMODULE,
    hero_icon: HICON,
    hero_icon_dpi: u32,
    shield_icon: HICON,
    shield_icon_dpi: u32,
    failed_card_h: i32,
    m: Arc<Manifest>,
    zh: bool,
    old: Option<Identity>,
    action: Action,
    page: Page,
    code: u32,
    percent: u32,
    commands: Option<Sender<Command>>,
    updates: Option<Receiver<Update>>,
    details: bool,
    allowed: bool,
    launch_checked: bool,
    copied: bool,
    entries: Vec<LogEntry>,
    log_raw: String,
    summary: Summary,
    stage: String,
    error: Option<u32>,
    fonts: Option<FontSet>,
    palette: Palette,
    theme_mode: ThemeMode,
    dpi: u32,
    denied: bool,
    follow: bool,
    status_override: Option<String>,
    animation: Option<(std::time::Instant, i32, i32, i32)>,
    shimmer_tick: u32,
    dummy: Option<DummySession>,
}

fn control(h: HWND, id: usize) -> HWND {
    // SAFETY: IDs name children of the wizard only.
    unsafe { GetDlgItem(h, id as i32) }
}

fn label(h: HWND, s: &str) {
    // SAFETY: synchronous copy from terminated UTF-16.
    unsafe {
        SetWindowTextW(h, wide(s).as_ptr());
    }
}

fn send(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: only used for synchronous control messages and buffers live until return.
    unsafe { SendMessageW(h, msg, w, l) }
}

fn system_dark_and_contrast() -> (bool, bool) {
    // SAFETY: reads system accessibility and current user theme preference only.
    unsafe {
        let mut high = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as _,
            ..Default::default()
        };
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            high.cbSize,
            (&mut high as *mut HIGHCONTRASTW).cast(),
            0,
        );
        let contrast = high.dwFlags & 1 != 0;
        let mut light = 1u32;
        windows_sys::Win32::System::Registry::RegGetValueW(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
            wide("AppsUseLightTheme").as_ptr(),
            16,
            null_mut(),
            (&mut light as *mut u32).cast(),
            &mut 4,
        );
        (!contrast && light == 0, contrast)
    }
}

fn should_offer_launch(
    code: u32,
    action: Action,
    is_elevated: bool,
    is_dummy: bool,
    launch_exe: &str,
) -> bool {
    code == 0
        && matches!(action, Action::Install | Action::Upgrade)
        && (!is_elevated || is_dummy)
        && !launch_exe.is_empty()
}

fn default_launch_checked(
    code: u32,
    action: Action,
    is_elevated: bool,
    is_dummy: bool,
    launch_exe: &str,
    install_checked: bool,
    upgrade_checked: bool,
) -> bool {
    should_offer_launch(code, action, is_elevated, is_dummy, launch_exe)
        && match action {
            Action::Install => install_checked,
            Action::Upgrade => upgrade_checked,
            Action::Repair | Action::Remove => false,
        }
}

fn classify_tone(line: &str) -> LogTone {
    // Application names may contain words used to identify cleanup failures.
    if line.starts_with("Files in use (") || line.starts_with("文件占用（") {
        return LogTone::Normal;
    }
    let lower = line.to_ascii_lowercase();
    if let Some(result) = lower.strip_prefix("result ") {
        return if result.parse().is_ok_and(success) {
            LogTone::Success
        } else {
            LogTone::Error
        };
    }
    let is_msi_error_code = lower
        .strip_prefix("msi ")
        .is_some_and(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_digit));
    if line.starts_with("  related") || line.starts_with("────") || lower.contains("rollback")
    {
        LogTone::Dim
    } else if lower.contains("blocking:")
        || lower.contains("candidate")
        || lower.contains("conflict")
        || is_msi_error_code
        || lower.starts_with("session ")
    {
        LogTone::Error
    } else if lower.contains("通过") || lower.contains("passed") || lower.contains("已就绪") {
        LogTone::Success
    } else {
        LogTone::Normal
    }
}

unsafe extern "system" fn btn_hover_proc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: delegates to the saved original Button WNDPROC; tracks mouse hover on GUI thread.
    unsafe {
        let id = GetDlgCtrlID(hwnd) as usize;
        match msg {
            WM_MOUSEMOVE => {
                if HOVERED_ID.get() != id {
                    HOVERED_ID.set(id);
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            WM_MOUSELEAVE if HOVERED_ID.get() == id => {
                HOVERED_ID.set(0);
                InvalidateRect(hwnd, null(), 0);
            }
            _ => {}
        }
        let orig = ORIG_BTN_PROC.load(Ordering::Relaxed);
        if orig != 0 {
            let func: WNDPROC = std::mem::transmute(orig);
            CallWindowProcW(func, hwnd, msg, w, l)
        } else {
            DefWindowProcW(hwnd, msg, w, l)
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: GWLP_USERDATA points to Window only while the message loop is live on this thread.
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Window;
        match msg {
            WM_COMMAND if w >> 16 == 0 => {
                PostMessageW(hwnd, CLICK, w & 0xffff, 0);
                0
            }
            WM_CLOSE => {
                PostMessageW(hwnd, CLICK, CLOSE, 0);
                0
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !ptr.is_null() {
                    (*ptr).paint(hdc);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_DRAWITEM => {
                if !ptr.is_null() && l != 0 {
                    let dis = &*(l as *const DRAWITEMSTRUCT);
                    (*ptr).draw_button(dis);
                    return 1;
                }
                DefWindowProcW(hwnd, msg, w, l)
            }
            WM_DPICHANGED => {
                let r = &*(l as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                PostMessageW(hwnd, CLICK, 0, 0);
                0
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED => {
                PostMessageW(hwnd, CLICK, 0, 0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
}

fn launch(m: &Manifest) -> Result<()> {
    require(!elevated() && current(m)?.as_ref() == Some(&m.id))?;
    let mut buf = vec![0; 32768];
    // SAFETY: exact machine component with a bounded path buffer.
    require(
        unsafe {
            MsiGetComponentPathExW(
                wide(&m.id.product).as_ptr(),
                wide(&m.component_id).as_ptr(),
                null(),
                MSIINSTALLCONTEXT_MACHINE,
                buf.as_mut_ptr(),
                &mut 32768,
            )
        } == INSTALLSTATE_LOCAL,
    )?;
    let path = PathBuf::from(string(&buf));
    require(
        path.starts_with(super::cache::folder(true)?)
            && path.file_name() == Some(m.brand.launch.as_ref())
            && signer(&path)? == m.signer,
    )?;
    use std::os::windows::process::CommandExt;
    std::process::Command::new(path)
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|_| 5u32)?;
    Ok(())
}

fn request_restart() -> Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Security::{
            AdjustTokenPrivileges, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME,
            TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
        },
        System::{
            Shutdown::{
                EWX_REBOOT, ExitWindowsEx, SHTDN_REASON_FLAG_PLANNED,
                SHTDN_REASON_MAJOR_APPLICATION, SHTDN_REASON_MINOR_INSTALLATION,
            },
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    };

    let mut raw = null_mut();
    let mut request = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        ..Default::default()
    };
    let privilege = &mut request.Privileges[0];
    privilege.Attributes = SE_PRIVILEGE_ENABLED;
    let mut previous = TOKEN_PRIVILEGES::default();
    let reason = SHTDN_REASON_FLAG_PLANNED
        | SHTDN_REASON_MAJOR_APPLICATION
        | SHTDN_REASON_MINOR_INSTALLATION;
    // SAFETY: the output handle is owned on success. Both buffers hold exactly
    // one privilege. Restore its prior state even if Windows refuses the reboot.
    unsafe {
        require(LookupPrivilegeValueW(null(), SE_SHUTDOWN_NAME, &mut privilege.Luid) != 0)?;
        require(
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                &mut raw,
            ) != 0,
        )?;
        let token = OwnedHandle::from_raw_handle(raw);
        let h = token.as_raw_handle();
        require(
            AdjustTokenPrivileges(
                h,
                0,
                &request,
                size_of_val(&previous) as u32,
                &mut previous,
                &mut 0,
            ) != 0
                && GetLastError() == ERROR_SUCCESS,
        )?;
        let initiated = ExitWindowsEx(EWX_REBOOT, reason) != 0;
        require(
            AdjustTokenPrivileges(h, 0, &previous, 0, null_mut(), null_mut()) != 0
                && GetLastError() == ERROR_SUCCESS,
        )?;
        require(initiated)
    }
}

fn open_shell(h: HWND, path: &str) {
    // SAFETY: user-initiated HTTPS or locally generated text file, ordinary token.
    unsafe {
        ShellExecuteW(
            h,
            wide("open").as_ptr(),
            wide(path).as_ptr(),
            null(),
            null(),
            SW_SHOW,
        );
    }
}

fn center_on_monitor(h: HWND, width: i32, height: i32) {
    // SAFETY: queries monitor work area for the live window and repositions it once.
    unsafe {
        let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut info) != 0 {
            let wa = info.rcWork;
            let x = wa.left + ((wa.right - wa.left) - width) / 2;
            let y = wa.top + ((wa.bottom - wa.top) - height) / 2;
            SetWindowPos(
                h,
                null_mut(),
                x.max(wa.left),
                y.max(wa.top),
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

impl Window {
    fn t<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.zh { zh } else { en }
    }

    fn c(&self, id: usize) -> HWND {
        control(self.h, id)
    }

    fn px(&self, n: i32) -> i32 {
        (n * self.dpi as i32 + 48) / 96
    }

    fn is_dummy(&self) -> bool {
        self.dummy.is_some()
    }

    fn can_offer_launch(&self) -> bool {
        should_offer_launch(
            self.code,
            self.action,
            elevated(),
            self.is_dummy(),
            &self.m.brand.launch,
        )
    }

    fn is_blocked_failure(&self) -> bool {
        self.summary.firewall > 0 || self.summary.other || self.summary.incomplete
    }

    fn action_verb(&self) -> &str {
        match self.action {
            Action::Install => self.t("安装", "Install"),
            Action::Upgrade => self.t("升级", "Upgrade"),
            Action::Repair => self.t("修复安装", "Repair"),
            Action::Remove => self.t("卸载", "Uninstall"),
        }
    }

    fn hero_title(&self) -> String {
        let name = &self.m.brand.name;
        let ver = &self.m.display;
        match self.page {
            Page::Welcome => match self.action {
                Action::Install => format!("{} {name}", self.t("安装", "Install")),
                Action::Upgrade => format!("{} {name}", self.t("升级", "Upgrade")),
                Action::Repair => {
                    if self.zh {
                        format!("已安装 {name} {ver}")
                    } else {
                        format!("{name} {ver} is installed")
                    }
                }
                Action::Remove => format!("{} {name}", self.t("卸载", "Uninstall")),
            },
            Page::Running => match self.action {
                Action::Install => format!("{} {name}", self.t("正在安装", "Installing")),
                Action::Upgrade => {
                    if self.zh {
                        format!("正在升级到 {ver}")
                    } else {
                        format!("Upgrading to {ver}")
                    }
                }
                Action::Repair => format!("{} {name}", self.t("正在修复", "Repairing")),
                Action::Remove => format!("{} {name}", self.t("正在卸载", "Uninstalling")),
            },
            Page::Failed => {
                if self.summary.firewall > 0 {
                    if self.zh {
                        format!(
                            "{}受阻：{} 条待确认防火墙规则未关闭",
                            self.action_verb(),
                            self.summary.firewall
                        )
                    } else {
                        format!(
                            "{} blocked: {} pending firewall rule(s)",
                            self.action_verb(),
                            self.summary.firewall
                        )
                    }
                } else if self.summary.other || self.summary.incomplete {
                    if self.zh {
                        format!("{}受阻：存在未关闭的清理阻塞项", self.action_verb())
                    } else {
                        format!("{} blocked by cleanup items", self.action_verb())
                    }
                } else if self.zh {
                    format!("操作未完成 · {name}")
                } else {
                    format!("Setup interrupted · {name}")
                }
            }
            Page::Done => match (self.action, self.code) {
                (_, 3010) => {
                    if self.zh {
                        format!("{name} 需要重启以完成更改")
                    } else {
                        format!("Restart required to finish {name}")
                    }
                }
                (Action::Upgrade, _) => {
                    if self.zh {
                        format!("已成功升级到 {ver}")
                    } else {
                        format!("Upgraded to {ver}")
                    }
                }
                (Action::Remove, _) => {
                    if self.zh {
                        format!("已卸载 {name}")
                    } else {
                        format!("{name} uninstalled")
                    }
                }
                (Action::Repair, _) => {
                    if self.zh {
                        format!("{name} 修复完成")
                    } else {
                        format!("{name} repaired")
                    }
                }
                _ => {
                    if self.zh {
                        format!("{name} 安装完成")
                    } else {
                        format!("{name} installed")
                    }
                }
            },
        }
    }

    fn hero_subtitle(&self) -> String {
        if let Some(msg) = &self.status_override {
            return msg.clone();
        }
        let ver = &self.m.display;
        match self.page {
            Page::Welcome => match self.action {
                Action::Install => self.m.brand.tagline.get(self.zh).to_owned(),
                Action::Upgrade => self
                    .t(
                        "检测到已安装旧版本，将保留现有网络配置",
                        "Previous version detected. Your network configuration will be preserved.",
                    )
                    .to_owned(),
                Action::Repair => self
                    .t(
                        "当前已是此版本，请选择修复损坏文件或彻底卸载",
                        "This version is already installed. Choose Repair or Uninstall.",
                    )
                    .to_owned(),
                Action::Remove => self
                    .t(
                        "将停止并移除后台服务、驱动引用与主程序",
                        "Stops and removes the background service and application files.",
                    )
                    .to_owned(),
            },
            Page::Running => self
                .t(
                    "请勿关闭电脑，安装完成后将自动恢复后台服务",
                    "Keep your computer on. Background services resume automatically.",
                )
                .to_owned(),
            Page::Failed => {
                if self.is_blocked_failure() {
                    self.t(
                        "MSI 事务已回滚；旧版后台服务可能已停用，所有权记录已保留",
                        "MSI rolled back; legacy service may remain stopped with ownership data retained",
                    )
                    .to_owned()
                } else if self.zh {
                    format!("错误码 {} · 请核对下方原因与详情日志", self.code)
                } else {
                    format!("Exit code {} · Review cause and details below", self.code)
                }
            }
            Page::Done => match (self.action, self.code) {
                (_, 3010) => self
                    .t(
                        "请先保存正在进行的工作，再重启系统以完成更新",
                        "Save your work and restart Windows to complete the update",
                    )
                    .to_owned(),
                (_, 1641) => self
                    .t("系统正在重新启动…", "Windows restart initiated…")
                    .to_owned(),
                (Action::Upgrade, _) => self
                    .t(
                        "原配置与虚拟组网记录已完整迁移，后台服务已就绪",
                        "Configuration migrated and background service is ready",
                    )
                    .to_owned(),
                (Action::Remove, _) => self
                    .t(
                        "主程序与后台服务已从本机移除",
                        "Application files and background service have been removed",
                    )
                    .to_owned(),
                _ => {
                    if self.zh {
                        format!("版本 {ver} 已就绪，后台服务已自动启动")
                    } else {
                        format!("Version {ver} is ready and the background service is running")
                    }
                }
            },
        }
    }

    fn version_pill(&self) -> Option<String> {
        match (self.page, self.action) {
            (Page::Welcome, Action::Install) => Some(if self.zh {
                format!("目标版本：{} (x64)", self.m.display)
            } else {
                format!("Target version: {} (x64)", self.m.display)
            }),
            (Page::Welcome | Page::Done, Action::Upgrade) => {
                let prev = self
                    .old
                    .as_ref()
                    .map(|i| i.version.as_str())
                    .unwrap_or("0.2.0-beta.2");
                Some(format!("{prev}  →  {}", self.m.display))
            }
            _ => None,
        }
    }

    fn body_accessible_text(&self) -> String {
        match self.page {
            Page::Failed => self.failure_summary_text(),
            _ => self.hero_subtitle(),
        }
    }

    fn failure_summary_text(&self) -> String {
        let b = &self.m.brand;
        self.summary
            .message(self.zh, b.blocked.get(self.zh), b.advice.get(self.zh))
            .unwrap_or_else(|| self.failure().to_owned())
    }

    fn failure(&self) -> &str {
        let reason = match self.code {
            1603 => self.error.unwrap_or(self.code),
            n => n,
        };
        match reason {
            109 | 1460 => self.t(
                "与安装进程的连接已中断，结果未知。请重新打开安装程序核对状态。",
                "Connection to the installer process was lost. Reopen Setup to verify status.",
            ),
            1602 => self.t(
                "操作已取消。请核对当前安装状态。",
                "Operation cancelled. Check the installed version.",
            ),
            1618 => self.t(
                "另一安装正在进行，请待其结束后直接点击「重试」。",
                "Another installation is in progress. Wait for it to finish, then click Retry.",
            ),
            1610 | 1638 | 1605 => self.t(
                "已安装版本与此安装包不匹配，或注册信息冲突。请从系统「设置 → 应用」核对版本。",
                "A conflicting installation was found. Check Installed apps in Windows Settings.",
            ),
            5 | 1303 | 1925 => self.t(
                "无法访问安装位置。请确认当前账号具备管理员权限后重试。",
                "Access denied. Confirm administrator permissions and retry.",
            ),
            112 | 1307 => self.t(
                "磁盘空间不足，请释放空间后点击「重试」。",
                "Not enough disk space. Free up space and click Retry.",
            ),
            32 | 25 | 1306 => self.t(
                "目标文件被其他程序占用，请关闭相关应用后点击「重试」。",
                "Files are in use by another application. Close them and click Retry.",
            ),
            1622 => self.t(
                "无法创建安装日志。请检查临时目录可写空间。",
                "Cannot create the installation log. Check available disk space.",
            ),
            1620 | 577 => self.t(
                "无法核实安装包或会话身份。请重新下载官方签名安装包后再试。",
                "Could not verify the package or session identity. Reopen a signed installer.",
            ),
            _ => self.t(
                "操作未完成。请核对下方失败阶段与错误码，点击「脱敏复制详情」发送给支持人员（回滚和服务状态请以日志为准）。",
                "Setup did not finish. Review the stage and code below, and use Copy sanitized details to share with support.",
            ),
        }
    }

    fn button_kind(&self, id: usize) -> ButtonKind {
        match id {
            MAIN => ButtonKind::Primary,
            REMOVE => ButtonKind::Danger,
            OPEN => ButtonKind::Ghost,
            LICENSE => ButtonKind::Link,
            DETAILS => ButtonKind::Drawer,
            LAUNCH => ButtonKind::Checkbox,
            _ => ButtonKind::Secondary,
        }
    }

    fn button_has_shield(&self, id: usize) -> bool {
        if !self.is_dummy() && elevated() {
            return false;
        }
        match id {
            MAIN => matches!(self.page, Page::Welcome | Page::Failed),
            REMOVE => self.page == Page::Welcome && self.action == Action::Repair,
            _ => false,
        }
    }

    fn button_label(&self, id: usize) -> String {
        match id {
            MAIN => {
                if self.page == Page::Done && self.code == 3010 {
                    self.t("稍后重启", "Restart later").to_owned()
                } else if self.page == Page::Done {
                    self.t("完成", "Finish").to_owned()
                } else if self.page == Page::Failed {
                    match self.action {
                        Action::Upgrade => self.t("重试升级", "Retry upgrade").to_owned(),
                        Action::Remove => self.t("重试卸载", "Retry uninstall").to_owned(),
                        _ => self.t("重试安装", "Retry").to_owned(),
                    }
                } else if self.action == Action::Upgrade {
                    self.t("立即升级", "Upgrade now").to_owned()
                } else if self.action == Action::Install {
                    self.t("立即安装", "Install now").to_owned()
                } else {
                    self.action_verb().to_owned()
                }
            }
            CLOSE => {
                if self.page == Page::Failed
                    || (self.page == Page::Welcome && self.action == Action::Repair)
                {
                    self.t("关闭", "Close").to_owned()
                } else {
                    self.t("取消", "Cancel").to_owned()
                }
            }
            REMOVE => self.t("卸载", "Uninstall").to_owned(),
            DETAILS => {
                if self.page == Page::Failed {
                    if self.details {
                        self.t("▾ 阻塞详情与实时输出", "▾ Failure details & output")
                            .to_owned()
                    } else {
                        self.t("▸ 展开阻塞详情与实时输出", "▸ Show failure details")
                            .to_owned()
                    }
                } else if self.details {
                    self.t("▾ 收起详细信息", "▾ Hide details").to_owned()
                } else {
                    self.t("▸ 显示详细信息", "▸ Show details").to_owned()
                }
            }
            COPY => {
                if self.copied {
                    self.t("✓ 已脱敏复制", "✓ Copied").to_owned()
                } else {
                    self.t("脱敏复制详情", "Copy sanitized").to_owned()
                }
            }
            OPEN => {
                if self.page == Page::Done {
                    self.t("查看安装日志", "View log").to_owned()
                } else {
                    self.t("打开脱敏日志", "Open log").to_owned()
                }
            }
            LICENSE => self.t("软件许可协议 ↗", "Software License ↗").to_owned(),
            LAUNCH => format!("{} {}", self.t("立即启动", "Launch"), self.m.brand.name),
            RESTART => self.t("立即重启", "Restart now").to_owned(),
            _ => String::new(),
        }
    }

    fn drawer_hint(&self) -> String {
        if self.page == Page::Failed {
            if self.is_blocked_failure() {
                self.t("状态: 阻塞（旧服务已停用）", "Status: Blocked")
                    .to_owned()
            } else if self.zh {
                format!("错误码 {} · Alt+D", self.code)
            } else {
                format!("Code {} · Alt+D", self.code)
            }
        } else if self.details {
            if self.follow {
                self.t("自动跟随最新 · 单轴滚轮", "Auto-follow · Single-axis")
                    .to_owned()
            } else {
                self.t("已暂停吸底", "Scroll paused").to_owned()
            }
        } else if self.zh {
            format!("Alt+D · 已记录 {} 行", self.entries.len())
        } else {
            format!("Alt+D · {} lines", self.entries.len())
        }
    }

    fn resolve_palette(&mut self) {
        let (sys_dark, contrast) = system_dark_and_contrast();
        let dark = match self.theme_mode {
            ThemeMode::System => sys_dark,
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
        };
        let eff_contrast = contrast && self.theme_mode == ThemeMode::System;
        self.palette = Palette::resolve(dark, eff_contrast, self.m.brand.light, self.m.brand.dark);
    }

    fn refresh_icons(&mut self) {
        if self.hero_icon_dpi != self.dpi {
            let size = self.px(44);
            // SAFETY: loads the best-matching icon frame for the current monitor DPI.
            unsafe {
                if !self.hero_icon.is_null() {
                    DestroyIcon(self.hero_icon);
                    self.hero_icon = null_mut();
                }
                let loaded = LoadImageW(
                    self.instance,
                    1usize as _,
                    IMAGE_ICON,
                    size,
                    size,
                    LR_DEFAULTCOLOR,
                );
                self.hero_icon = loaded as HICON;
                self.hero_icon_dpi = self.dpi;
            }
        }
        if self.shield_icon_dpi != self.dpi {
            let s_size = self.px(16);
            // SAFETY: loads the native Windows UAC shield icon scaled to current DPI.
            unsafe {
                if !self.shield_icon.is_null() {
                    DestroyIcon(self.shield_icon);
                    self.shield_icon = null_mut();
                }
                self.shield_icon = load_native_shield_icon(s_size);
                self.shield_icon_dpi = self.dpi;
            }
        }
    }

    fn measure_failed_card_dip(&self) -> i32 {
        let Some(fonts) = &self.fonts else {
            return 114;
        };
        let body = self.failure_summary_text();
        // SAFETY: measures wrapped text height using the window's DC without mutating state.
        let body_px = unsafe {
            let hdc = GetDC(self.h);
            let old = SelectObject(hdc, fonts.small);
            let mut r = RECT {
                left: 0,
                top: 0,
                right: self.px(440 - 24),
                bottom: 0,
            };
            let w = wide(&body);
            DrawTextW(
                hdc,
                w.as_ptr(),
                -1,
                &mut r,
                DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
            ReleaseDC(self.h, hdc);
            r.bottom - r.top
        };
        let body_dip = (body_px * 96 + self.dpi as i32 - 1) / self.dpi as i32;
        // 34 DIP header + body + 16 DIP bottom breathing room, clamped to [114, 220] DIP.
        (34 + body_dip + 16).clamp(114, 220)
    }

    fn failed_extra_dip(&self) -> i32 {
        if self.page == Page::Failed {
            (self.failed_card_h - 114).max(0)
        } else {
            0
        }
    }

    fn measure_button_dip(&self, id: usize, min_w: i32) -> i32 {
        let Some(fonts) = &self.fonts else {
            return min_w;
        };
        let kind = self.button_kind(id);
        let font = match kind {
            ButtonKind::Ghost | ButtonKind::Link => fonts.small_bold,
            _ => fonts.body_bold,
        };
        let text = self.button_label(id);
        // SAFETY: measures single-line button text width using the window DC.
        let text_px = unsafe {
            let hdc = GetDC(self.h);
            let old = SelectObject(hdc, font);
            let mut r = RECT::default();
            let w = wide(&text);
            DrawTextW(
                hdc,
                w.as_ptr(),
                -1,
                &mut r,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
            ReleaseDC(self.h, hdc);
            r.right - r.left
        };
        let text_dip = (text_px * 96 + self.dpi as i32 - 1) / self.dpi as i32;
        let shield_dip = if self.button_has_shield(id) && !self.shield_icon.is_null() {
            16 + 7
        } else {
            0
        };
        let pad_x = match kind {
            ButtonKind::Ghost => 24,
            ButtonKind::Link => 16,
            _ => 40, // >= 20 DIP padding on each side
        };
        (text_dip + shield_dip + pad_x).max(min_w)
    }

    fn render(&mut self, initial_center: bool) {
        let h = self.h;
        // SAFETY: all HWNDs and GDI handles are confined to the GUI thread.
        unsafe {
            self.dpi = GetDpiForWindow(h).max(96);
            self.resolve_palette();
            self.refresh_icons();
            let p = self.palette;

            let dark_attr = i32::from(p.dark);
            DwmSetWindowAttribute(h, 20, (&dark_attr as *const i32).cast(), 4);
            DwmSetWindowAttribute(h, 33, (&2i32 as *const i32).cast(), 4);
            if !p.high_contrast {
                DwmSetWindowAttribute(h, 35, (&p.bg as *const u32).cast(), 4);
            }

            if let Some(old) = self.fonts.replace(FontSet::new(self.dpi, self.zh)) {
                old.destroy();
            }
            self.failed_card_h = if self.page == Page::Failed {
                self.measure_failed_card_dip()
            } else {
                114
            };

            // Update RichEdit font, scrollbar theme, background, and re-apply all line colors.
            let log = self.c(LOG);
            let theme_name = wide(if p.dark {
                "DarkMode_Explorer"
            } else {
                "Explorer"
            });
            SetWindowTheme(
                log,
                if p.high_contrast {
                    null()
                } else {
                    theme_name.as_ptr()
                },
                null(),
            );
            if let Some(f) = &self.fonts {
                send(log, WM_SETFONT, f.mono as _, 1);
            }
            send(log, WM_USER + 67, 0, p.log_bg as _); // EM_SETBKGNDCOLOR
            self.rebuild_log_widget();

            // Window size & smooth height animation on drawer toggle.
            let extra = if self.details { 160 } else { 0 };
            let failed_extra = self.failed_extra_dip();
            let mut rect = RECT {
                right: self.px(480),
                bottom: self.px(360 + failed_extra + extra),
                ..Default::default()
            };
            AdjustWindowRectExForDpi(&mut rect, GetWindowLongW(h, GWL_STYLE) as _, 0, 0, self.dpi);
            let width = rect.right - rect.left;
            let height = rect.bottom - rect.top;
            let mut old_rect = RECT::default();
            GetWindowRect(h, &mut old_rect);
            let old_height = old_rect.bottom - old_rect.top;
            let mut animate = 0i32;
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut animate as *mut i32).cast(),
                0,
            );
            if initial_center {
                self.animation = None;
                KillTimer(h, 2);
                center_on_monitor(h, width, height);
            } else if !p.high_contrast
                && animate != 0
                && IsWindowVisible(h) != 0
                && old_height.abs_diff(height) == self.px(160) as u32
            {
                self.animation = Some((std::time::Instant::now(), old_height, height, width));
                SetTimer(h, 2, 16, None);
            } else {
                self.animation = None;
                KillTimer(h, 2);
                SetWindowPos(
                    h,
                    null_mut(),
                    0,
                    0,
                    width,
                    height,
                    SWP_NOMOVE | SWP_NOZORDER,
                );
            }

            // Hide all interactive controls before laying out current page.
            for id in [
                MAIN, CLOSE, REMOVE, DETAILS, COPY, OPEN, LAUNCH, LICENSE, LOG, RESTART,
            ] {
                ShowWindow(self.c(id), SW_HIDE);
            }

            let place = |id: usize, x: i32, y: i32, w: i32, height: i32| {
                let c = self.c(id);
                let txt = self.button_label(id);
                if !txt.is_empty() {
                    label(c, &txt);
                }
                MoveWindow(c, self.px(x), self.px(y), self.px(w), self.px(height), 1);
                ShowWindow(c, SW_SHOW);
            };

            let foot_btn_h = 36;
            let foot_btn_y = 314 + failed_extra + extra;
            let running = self.page == Page::Running;
            let failed = self.page == Page::Failed;
            let done = self.page == Page::Done;

            // Page-specific middle controls
            if self.page == Page::Welcome
                && !self.m.brand.license.is_empty()
                && (!elevated() || self.is_dummy())
                && self.action != Action::Repair
            {
                let lic_w = self.measure_button_dip(LICENSE, 110);
                place(LICENSE, 20, 258, lic_w, 28);
            }

            if running {
                place(DETAILS, 20, 166, 440, 34);
                if self.details {
                    MoveWindow(
                        log,
                        self.px(30),
                        self.px(218),
                        self.px(424),
                        self.px(224),
                        1,
                    );
                    ShowWindow(log, SW_SHOW);
                }
            }

            if failed {
                let drawer_y = 82 + self.failed_card_h + 10;
                place(DETAILS, 20, drawer_y, 440, 32);
                if self.details {
                    MoveWindow(
                        log,
                        self.px(30),
                        self.px(drawer_y + 48),
                        self.px(424),
                        self.px(188),
                        1,
                    );
                    ShowWindow(log, SW_SHOW);
                }
            }

            if done && self.can_offer_launch() {
                place(LAUNCH, 20, 186, 360, 32);
            }

            // Footer buttons laid out with measured widths + comfortable padding
            let gap = 8;
            let mut left_x = 18;
            if failed {
                let copy_w = self.measure_button_dip(COPY, 108);
                place(COPY, left_x, foot_btn_y, copy_w, foot_btn_h);
                left_x += copy_w + gap;
            }
            if (failed || done) && (!elevated() || self.is_dummy()) {
                let open_w = self.measure_button_dip(OPEN, 88);
                place(OPEN, left_x, foot_btn_y, open_w, foot_btn_h);
            }

            let show_primary = !running
                && (!failed
                    || self.is_dummy()
                    || (self.commands.is_some() && retryable(self.code)));
            let mut right_x = 462;
            if show_primary {
                let main_w = self.measure_button_dip(MAIN, 96);
                right_x -= main_w;
                place(MAIN, right_x, foot_btn_y, main_w, foot_btn_h);
                right_x -= gap;
            }
            if done && self.code == 3010 {
                let restart_w = self.measure_button_dip(RESTART, 92);
                right_x -= restart_w;
                place(RESTART, right_x, foot_btn_y, restart_w, foot_btn_h);
            }
            if self.page == Page::Welcome && self.action == Action::Repair {
                let rem_w = self.measure_button_dip(REMOVE, 80);
                right_x -= rem_w;
                place(REMOVE, right_x, foot_btn_y, rem_w, foot_btn_h);
                right_x -= gap;
                let close_w = self.measure_button_dip(CLOSE, 76);
                right_x -= close_w;
                place(CLOSE, right_x, foot_btn_y, close_w, foot_btn_h);
            } else if !done {
                let close_w = self.measure_button_dip(CLOSE, 78);
                right_x -= close_w;
                place(CLOSE, right_x, foot_btn_y, close_w, foot_btn_h);
                EnableWindow(self.c(CLOSE), (!running || self.allowed).into());
            }

            // Keep hidden BODY (ID 21) synchronized for WM_GETTEXT / UI automation consumers.
            label(self.c(BODY), &self.body_accessible_text());

            // Update window title bar text
            let title_text = if self.is_dummy() {
                if self.zh {
                    format!("{} 安装程序（演示模式）", self.m.brand.name)
                } else {
                    format!("{} Setup (Demo)", self.m.brand.name)
                }
            } else if self.zh {
                format!("{} 安装程序", self.m.brand.name)
            } else {
                format!("{} Setup", self.m.brand.name)
            };
            label(h, &title_text);

            InvalidateRect(h, null(), 1);
            SetFocus(self.c(if show_primary {
                MAIN
            } else if running {
                DETAILS
            } else {
                CLOSE
            }));
        }
    }

    fn paint(&self, hdc: HDC) {
        let Some(fonts) = &self.fonts else {
            return;
        };
        let p = self.palette;
        // SAFETY: double-buffered GDI painting inside WM_PAINT on GUI thread.
        unsafe {
            let mut client = RECT::default();
            GetClientRect(self.h, &mut client);
            let cw = (client.right - client.left).max(1);
            let ch = (client.bottom - client.top).max(1);
            let mem = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, cw, ch);
            let old_bmp = SelectObject(mem, bmp);

            // Fill canvas background
            let bg_brush = CreateSolidBrush(p.bg);
            FillRect(mem, &client, bg_brush);
            DeleteObject(bg_brush);
            SetBkMode(mem, TRANSPARENT as i32);

            let extra = if self.details { 160 } else { 0 };

            // 1. Hero icon / status badge (44x44 at x=20, y=18)
            let ico_x = self.px(20);
            let ico_y = self.px(18);
            let ico_s = self.px(44);
            match self.page {
                Page::Failed => {
                    fill_round_rect(
                        mem,
                        ico_x,
                        ico_y,
                        ico_x + ico_s,
                        ico_y + ico_s,
                        self.px(10),
                        p.err_badge,
                        None,
                    );
                    self.draw_text(
                        mem,
                        "!",
                        fonts.badge,
                        rgb(0xff, 0xff, 0xff),
                        ico_x,
                        ico_y,
                        ico_x + ico_s,
                        ico_y + ico_s,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                }
                Page::Done => {
                    let badge = if self.code == 3010 {
                        p.warn_fg
                    } else {
                        p.ok_badge
                    };
                    fill_round_rect(
                        mem,
                        ico_x,
                        ico_y,
                        ico_x + ico_s,
                        ico_y + ico_s,
                        self.px(10),
                        badge,
                        None,
                    );
                    let glyph = if self.code == 3010 { "↻" } else { "✓" };
                    self.draw_text(
                        mem,
                        glyph,
                        fonts.badge,
                        rgb(0xff, 0xff, 0xff),
                        ico_x,
                        ico_y,
                        ico_x + ico_s,
                        ico_y + ico_s,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                }
                Page::Welcome | Page::Running => {
                    if !self.hero_icon.is_null() {
                        DrawIconEx(
                            mem,
                            ico_x,
                            ico_y,
                            self.hero_icon,
                            ico_s,
                            ico_s,
                            0,
                            null_mut(),
                            DI_NORMAL,
                        );
                    } else {
                        fill_round_rect(
                            mem,
                            ico_x,
                            ico_y,
                            ico_x + ico_s,
                            ico_y + ico_s,
                            self.px(10),
                            p.accent,
                            None,
                        );
                        let abbr = if self.m.brand.name.contains("++") {
                            "E+".to_owned()
                        } else {
                            self.m.brand.name.chars().next().unwrap_or('S').to_string()
                        };
                        self.draw_text(
                            mem,
                            &abbr,
                            fonts.badge,
                            p.accent_fg,
                            ico_x,
                            ico_y,
                            ico_x + ico_s,
                            ico_y + ico_s,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                    }
                }
            }

            // 2. Hero title, subtitle, and optional version pill
            let tx = self.px(76);
            let tr = self.px(460);
            self.draw_text(
                mem,
                &self.hero_title(),
                fonts.title,
                p.fg,
                tx,
                self.px(16),
                tr,
                self.px(40),
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            self.draw_text(
                mem,
                &self.hero_subtitle(),
                fonts.small,
                p.fg2,
                tx,
                self.px(42),
                tr,
                self.px(60),
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            if let Some(pill) = self.version_pill() {
                let mut measure = RECT {
                    left: 0,
                    top: 0,
                    right: self.px(360),
                    bottom: self.px(22),
                };
                let old_f = SelectObject(mem, fonts.small_bold);
                let w_pill = wide(&pill);
                DrawTextW(
                    mem,
                    w_pill.as_ptr(),
                    -1,
                    &mut measure,
                    DT_CALCRECT | DT_SINGLELINE,
                );
                SelectObject(mem, old_f);
                let pw = (measure.right - measure.left + self.px(18)).min(self.px(360));
                let py = self.px(64);
                let ph = self.px(21);
                fill_round_rect(
                    mem,
                    tx,
                    py,
                    tx + pw,
                    py + ph,
                    self.px(10),
                    p.accent_soft,
                    None,
                );
                self.draw_text(
                    mem,
                    &pill,
                    fonts.small_bold,
                    p.accent_ink,
                    tx,
                    py,
                    tx + pw,
                    py + ph,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            // 3. Page-specific middle surface
            match self.page {
                Page::Welcome => self.paint_welcome_body(mem, fonts),
                Page::Running => self.paint_running_body(mem, fonts),
                Page::Failed => self.paint_failed_body(mem, fonts),
                Page::Done => self.paint_done_body(mem, fonts),
            }

            // 4. Footer bar surface + subtle left note
            let foot_y = self.px(304 + self.failed_extra_dip() + extra);
            let foot_rect = RECT {
                left: 0,
                top: foot_y,
                right: cw,
                bottom: ch,
            };
            let foot_brush = CreateSolidBrush(p.foot);
            FillRect(mem, &foot_rect, foot_brush);
            DeleteObject(foot_brush);
            draw_hline(mem, 0, cw, foot_y, p.border);

            let foot_note = match self.page {
                Page::Welcome if self.action == Action::Repair => {
                    Some(self.t("也可从「设置 → 应用」卸载", "Or use Windows Installed apps"))
                }
                Page::Welcome => Some(if self.is_dummy() {
                    self.t(
                        "安全演示包 · 不修改系统",
                        "Safe dummy build · No system changes",
                    )
                } else {
                    self.t("已签名安装包 · 单次 UAC", "Signed package · Single UAC")
                }),
                Page::Running => Some(if self.details {
                    self.t("日志已脱敏 · 仅显示安全事件", "Sanitized live output")
                } else {
                    self.t("正在执行安装步骤…", "Executing installer steps…")
                }),
                Page::Failed | Page::Done => None,
            };
            if let Some(note) = foot_note {
                self.draw_text(
                    mem,
                    note,
                    fonts.small,
                    p.muted,
                    self.px(18),
                    foot_y,
                    self.px(230),
                    ch,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }

            BitBlt(hdc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old_bmp);
            DeleteObject(bmp);
            DeleteDC(mem);
        }
    }

    unsafe fn paint_welcome_body(&self, hdc: HDC, fonts: &FontSet) {
        let p = self.palette;
        unsafe {
            if self.action == Action::Repair {
                let y1 = self.px(96);
                let y2 = self.px(224);
                let tiles = [
                    (
                        self.px(20),
                        self.px(234),
                        p.accent,
                        self.t("修复安装", "Repair installation"),
                        self.t(
                            "重新校验程序文件与后台服务注册，保留个人网络配置",
                            "Verify program files and service registration while keeping settings",
                        ),
                    ),
                    (
                        self.px(246),
                        self.px(460),
                        p.border,
                        self.t("卸载程序", "Uninstall application"),
                        self.t(
                            "停止并移除后台服务、驱动引用与主程序；若受阻将展示详情",
                            "Stop and remove the service and files; blockers are shown clearly",
                        ),
                    ),
                ];
                for (x1, x2, border, heading, desc) in tiles {
                    fill_round_rect(hdc, x1, y1, x2, y2, self.px(7), p.card, Some(border));
                    let s_size = self.px(16);
                    if !self.shield_icon.is_null() {
                        DrawIconEx(
                            hdc,
                            x1 + self.px(12),
                            y1 + self.px(14),
                            self.shield_icon,
                            s_size,
                            s_size,
                            0,
                            null_mut(),
                            DI_NORMAL,
                        );
                    }
                    self.draw_text(
                        hdc,
                        heading,
                        fonts.body_bold,
                        p.fg,
                        x1 + self.px(34),
                        y1 + self.px(12),
                        x2 - self.px(12),
                        y1 + self.px(34),
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    self.draw_text(
                        hdc,
                        desc,
                        fonts.small,
                        p.fg2,
                        x1 + self.px(12),
                        y1 + self.px(42),
                        x2 - self.px(12),
                        y2 - self.px(12),
                        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
                    );
                }
            } else {
                let x1 = self.px(20);
                let x2 = self.px(460);
                let y1 = self.px(98);
                let y2 = self.px(210);
                fill_round_rect(hdc, x1, y1, x2, y2, self.px(7), p.card, Some(p.border));

                let dir_val = format!("C:\\Program Files\\{}\\", self.m.brand.name);
                let rows: [(&str, String); 3] = if self.action == Action::Upgrade {
                    [
                        (self.t("安装位置", "Install folder"), dir_val),
                        (
                            self.t("升级动作", "Upgrade steps"),
                            self.t(
                                "停止旧服务 → 迁移配置 → 安装新服务",
                                "Stop old service → Migrate → Install new",
                            )
                            .to_owned(),
                        ),
                        (
                            self.t("网络提示", "Network note"),
                            self.t(
                                "升级期间短暂断开虚拟组网，完成后恢复",
                                "Brief disconnect during upgrade; resumes after",
                            )
                            .to_owned(),
                        ),
                    ]
                } else {
                    [
                        (self.t("安装位置", "Install folder"), dir_val),
                        (
                            self.t("系统组件", "Components"),
                            self.t(
                                "桌面客户端 + 后台服务",
                                "Desktop client + Background service",
                            )
                            .to_owned(),
                        ),
                        (
                            self.t("权限说明", "Permissions"),
                            self.t(
                                "需要管理员权限（仅提示 1 次 UAC）",
                                "Administrator permission (1 UAC prompt)",
                            )
                            .to_owned(),
                        ),
                    ]
                };

                let row_h = (y2 - y1) / 3;
                for (i, (k, v)) in rows.iter().enumerate() {
                    let ry = y1 + row_h * i as i32;
                    if i > 0 {
                        draw_hline(hdc, x1 + self.px(12), x2 - self.px(12), ry, p.border);
                    }
                    self.draw_text(
                        hdc,
                        k,
                        fonts.small,
                        p.muted,
                        x1 + self.px(14),
                        ry,
                        x1 + self.px(124),
                        ry + row_h,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    self.draw_text(
                        hdc,
                        v,
                        fonts.small_bold,
                        p.fg,
                        x1 + self.px(126),
                        ry,
                        x2 - self.px(14),
                        ry + row_h,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
            }

            if self.denied {
                let ny1 = self.px(224);
                let ny2 = self.px(260);
                fill_round_rect(
                    hdc,
                    self.px(20),
                    ny1,
                    self.px(460),
                    ny2,
                    self.px(6),
                    p.warn_bg,
                    Some(p.warn_border),
                );
                self.draw_text(
                    hdc,
                    self.t(
                        "未授予管理员权限，安装尚未开始。可随时重试。",
                        "Administrator permission was not granted. Nothing was changed.",
                    ),
                    fonts.small_bold,
                    p.warn_fg,
                    self.px(32),
                    ny1,
                    self.px(448),
                    ny2,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            } else if self.action != Action::Repair {
                self.draw_text(
                    hdc,
                    self.t(
                        "继续操作即表示同意以下许可协议。安装过程需要管理员权限。",
                        "By continuing you agree to the license below. Admin permission is required.",
                    ),
                    fonts.small,
                    p.muted,
                    self.px(20),
                    self.px(224),
                    self.px(460),
                    self.px(252),
                    DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
                );
            }
        }
    }

    unsafe fn paint_running_body(&self, hdc: HDC, fonts: &FontSet) {
        let p = self.palette;
        unsafe {
            let stage = if self.stage.is_empty() {
                self.t("正在准备安装环境…", "Preparing installation…")
            } else {
                &self.stage
            };
            self.draw_text(
                hdc,
                stage,
                fonts.body_bold,
                p.fg,
                self.px(20),
                self.px(104),
                self.px(390),
                self.px(126),
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            let pct_str = if self.percent > 0 {
                format!("{}%", self.percent.min(100))
            } else {
                "…".to_owned()
            };
            self.draw_text(
                hdc,
                &pct_str,
                fonts.small_bold,
                p.muted,
                self.px(396),
                self.px(104),
                self.px(460),
                self.px(126),
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
            );

            let tx1 = self.px(20);
            let tx2 = self.px(460);
            let ty1 = self.px(136);
            let ty2 = self.px(144);
            let tw = tx2 - tx1;
            fill_round_rect(hdc, tx1, ty1, tx2, ty2, self.px(4), p.track, None);
            if self.percent > 0 {
                let fw = (tw * self.percent.min(100) as i32 / 100).max(self.px(12));
                fill_round_rect(hdc, tx1, ty1, tx1 + fw, ty2, self.px(4), p.accent, None);
            } else {
                let seg = tw / 3;
                let travel = tw - seg;
                let phase = (self.shimmer_tick % 40) as i32;
                let pos = if phase <= 20 { phase } else { 40 - phase };
                let sx = tx1 + travel * pos / 20;
                fill_round_rect(hdc, sx, ty1, sx + seg, ty2, self.px(4), p.accent, None);
            }

            if self.details {
                fill_round_rect(
                    hdc,
                    self.px(20),
                    self.px(210),
                    self.px(460),
                    self.px(450),
                    self.px(6),
                    p.log_bg,
                    Some(p.log_border),
                );
            }
        }
    }

    unsafe fn paint_failed_body(&self, hdc: HDC, fonts: &FontSet) {
        let p = self.palette;
        unsafe {
            let cx1 = self.px(20);
            let cx2 = self.px(460);
            let cy1 = self.px(82);
            let cy2 = self.px(82 + self.failed_card_h);
            fill_round_rect(
                hdc,
                cx1,
                cy1,
                cx2,
                cy2,
                self.px(7),
                p.err_bg,
                Some(p.err_border),
            );

            let heading = if self.is_blocked_failure() {
                self.t(
                    "原因与安全处理指引（勿按名称盲删规则）",
                    "Cause & safe guidance (never delete rules by name alone)",
                )
            } else {
                self.t("失败原因与处理建议", "Failure cause & next steps")
            };
            self.draw_text(
                hdc,
                heading,
                fonts.small_bold,
                p.err_fg,
                cx1 + self.px(12),
                cy1 + self.px(10),
                cx2 - self.px(12),
                cy1 + self.px(30),
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            let body = self.failure_summary_text();
            self.draw_text(
                hdc,
                &body,
                fonts.small,
                p.fg,
                cx1 + self.px(12),
                cy1 + self.px(34),
                cx2 - self.px(12),
                cy2 - self.px(10),
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );

            if self.details {
                let log_top = 82 + self.failed_card_h + 50;
                fill_round_rect(
                    hdc,
                    self.px(20),
                    self.px(log_top),
                    self.px(460),
                    self.px(log_top + 204),
                    self.px(6),
                    p.log_bg,
                    Some(p.log_border),
                );
            }
        }
    }

    unsafe fn paint_done_body(&self, hdc: HDC, fonts: &FontSet) {
        let p = self.palette;
        unsafe {
            let (bg, border, fg, msg) = if self.code == 3010 {
                (
                    p.warn_bg,
                    p.warn_border,
                    p.warn_fg,
                    self.t(
                        "建议立即重启系统以完成驱动与后台服务更新；也可点击「稍后重启」手动完成。",
                        "Restart Windows to finish updating drivers and services, or choose Restart later.",
                    ),
                )
            } else if self.action == Action::Remove {
                (
                    p.ok_bg,
                    p.ok_border,
                    p.ok_fg,
                    self.t(
                        "卸载已完成，程序文件与系统服务均已安全清理。",
                        "Uninstall complete. Program files and system service were removed cleanly.",
                    ),
                )
            } else {
                (
                    p.ok_bg,
                    p.ok_border,
                    p.ok_fg,
                    self.t(
                        "已创建桌面与开始菜单快捷方式；后续可在「设置 → 应用」中管理或卸载。",
                        "Shortcuts created. You can manage or uninstall anytime in Windows Settings → Apps.",
                    ),
                )
            };

            let cy1 = self.px(102);
            let cy2 = self.px(168);
            fill_round_rect(
                hdc,
                self.px(20),
                cy1,
                self.px(460),
                cy2,
                self.px(7),
                bg,
                Some(border),
            );
            self.draw_text(
                hdc,
                msg,
                fonts.small,
                fg,
                self.px(34),
                cy1 + self.px(12),
                self.px(446),
                cy2 - self.px(12),
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_text(
        &self,
        hdc: HDC,
        text: &str,
        font: HFONT,
        color: u32,
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        flags: u32,
    ) {
        unsafe {
            let old_font = SelectObject(hdc, font);
            SetTextColor(hdc, color);
            let mut r = RECT {
                left,
                top,
                right,
                bottom,
            };
            let w = wide(text);
            DrawTextW(hdc, w.as_ptr(), -1, &mut r, flags);
            SelectObject(hdc, old_font);
        }
    }

    unsafe fn draw_button(&self, dis: &DRAWITEMSTRUCT) {
        let Some(fonts) = &self.fonts else {
            return;
        };
        let p = self.palette;
        let id = dis.CtlID as usize;
        let kind = self.button_kind(id);
        let hdc = dis.hDC;
        let r = dis.rcItem;
        let pressed = (dis.itemState & ODS_SELECTED) != 0;
        let disabled = (dis.itemState & ODS_DISABLED) != 0;
        let focused = (dis.itemState & ODS_FOCUS) != 0;
        let hovered = !disabled && HOVERED_ID.get() == id;
        let text = self.button_label(id);

        // SAFETY: owner-drawn child button DC is valid during WM_DRAWITEM.
        unsafe {
            let parent_bg = match kind {
                ButtonKind::Primary
                | ButtonKind::Secondary
                | ButtonKind::Danger
                | ButtonKind::Ghost => p.foot,
                _ => p.bg,
            };
            let bg_brush = CreateSolidBrush(parent_bg);
            FillRect(hdc, &r, bg_brush);
            DeleteObject(bg_brush);
            SetBkMode(hdc, TRANSPARENT as i32);

            let radius = self.px(5);
            match kind {
                ButtonKind::Checkbox => {
                    let box_s = self.px(16);
                    let bx = r.left + self.px(2);
                    let by = r.top + (r.bottom - r.top - box_s) / 2;
                    if self.launch_checked {
                        let fill = if hovered { p.accent_hover } else { p.accent };
                        fill_round_rect(
                            hdc,
                            bx,
                            by,
                            bx + box_s,
                            by + box_s,
                            self.px(4),
                            fill,
                            None,
                        );
                        self.draw_text(
                            hdc,
                            "✓",
                            fonts.small_bold,
                            p.accent_fg,
                            bx,
                            by,
                            bx + box_s,
                            by + box_s,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                    } else {
                        fill_round_rect(
                            hdc,
                            bx,
                            by,
                            bx + box_s,
                            by + box_s,
                            self.px(4),
                            if hovered { p.btn_hover } else { p.card },
                            Some(if hovered { p.accent } else { p.muted }),
                        );
                    }
                    self.draw_text(
                        hdc,
                        &text,
                        fonts.body,
                        p.fg,
                        bx + box_s + self.px(10),
                        r.top,
                        r.right,
                        r.bottom,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
                ButtonKind::Drawer => {
                    let fill = if pressed {
                        p.btn_pressed
                    } else if hovered {
                        p.btn_hover
                    } else {
                        p.card_alt
                    };
                    fill_round_rect(
                        hdc,
                        r.left,
                        r.top,
                        r.right,
                        r.bottom,
                        radius,
                        fill,
                        Some(p.border),
                    );
                    self.draw_text(
                        hdc,
                        &text,
                        fonts.small_bold,
                        p.accent_ink,
                        r.left + self.px(10),
                        r.top,
                        r.right - self.px(150),
                        r.bottom,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    let hint = self.drawer_hint();
                    self.draw_text(
                        hdc,
                        &hint,
                        fonts.small,
                        p.muted,
                        r.right - self.px(190),
                        r.top,
                        r.right - self.px(10),
                        r.bottom,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
                ButtonKind::Link => {
                    if hovered || pressed {
                        fill_round_rect(
                            hdc,
                            r.left,
                            r.top,
                            r.right,
                            r.bottom,
                            self.px(4),
                            p.accent_soft,
                            None,
                        );
                    }
                    self.draw_text(
                        hdc,
                        &text,
                        fonts.small_bold,
                        p.accent_ink,
                        r.left + self.px(4),
                        r.top,
                        r.right - self.px(4),
                        r.bottom,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
                ButtonKind::Ghost => {
                    if pressed {
                        fill_round_rect(
                            hdc,
                            r.left,
                            r.top,
                            r.right,
                            r.bottom,
                            radius,
                            p.btn_pressed,
                            None,
                        );
                    } else if hovered {
                        fill_round_rect(
                            hdc,
                            r.left,
                            r.top,
                            r.right,
                            r.bottom,
                            radius,
                            p.btn_hover,
                            None,
                        );
                    }
                    self.draw_text(
                        hdc,
                        &text,
                        fonts.small_bold,
                        p.accent_ink,
                        r.left,
                        r.top,
                        r.right,
                        r.bottom,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                }
                ButtonKind::Primary | ButtonKind::Secondary | ButtonKind::Danger => {
                    let (fill, border, fg) = match kind {
                        ButtonKind::Primary => {
                            let bg = if disabled {
                                p.track
                            } else if pressed {
                                p.accent_pressed
                            } else if hovered {
                                p.accent_hover
                            } else {
                                p.accent
                            };
                            (bg, None, if disabled { p.muted } else { p.accent_fg })
                        }
                        ButtonKind::Danger => {
                            let bg = if pressed {
                                p.err_border
                            } else if hovered {
                                super::theme::blend(p.err_bg, p.err_border, 70)
                            } else {
                                p.err_bg
                            };
                            (bg, Some(p.err_border), p.err_fg)
                        }
                        _ => {
                            let bg = if disabled {
                                p.card_alt
                            } else if pressed {
                                p.btn_pressed
                            } else if hovered {
                                p.btn_hover
                            } else {
                                p.btn_bg
                            };
                            (
                                bg,
                                Some(p.btn_border),
                                if disabled { p.muted } else { p.btn_fg },
                            )
                        }
                    };
                    fill_round_rect(hdc, r.left, r.top, r.right, r.bottom, radius, fill, border);
                    let shield = self.button_has_shield(id) && !self.shield_icon.is_null();
                    if shield {
                        let mut measure = RECT {
                            left: 0,
                            top: 0,
                            right: r.right - r.left,
                            bottom: r.bottom - r.top,
                        };
                        let old_f = SelectObject(hdc, fonts.body_bold);
                        let wt = wide(&text);
                        DrawTextW(
                            hdc,
                            wt.as_ptr(),
                            -1,
                            &mut measure,
                            DT_CALCRECT | DT_SINGLELINE,
                        );
                        SelectObject(hdc, old_f);
                        let text_w = measure.right - measure.left;
                        let s_size = self.px(16);
                        let gap = self.px(6);
                        let total = s_size + gap + text_w;
                        let start_x = r.left + ((r.right - r.left) - total) / 2;
                        let sy = r.top + ((r.bottom - r.top) - s_size) / 2;
                        DrawIconEx(
                            hdc,
                            start_x,
                            sy,
                            self.shield_icon,
                            s_size,
                            s_size,
                            0,
                            null_mut(),
                            DI_NORMAL,
                        );
                        self.draw_text(
                            hdc,
                            &text,
                            fonts.body_bold,
                            fg,
                            start_x + s_size + gap,
                            r.top,
                            r.right - self.px(4),
                            r.bottom,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );
                    } else {
                        self.draw_text(
                            hdc,
                            &text,
                            fonts.body_bold,
                            fg,
                            r.left + self.px(4),
                            r.top,
                            r.right - self.px(4),
                            r.bottom,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                    }
                }
            }

            // DPI-scaled 2px Fluent focus ring when keyboard focused
            if focused {
                let ring = self.px(2).max(2);
                let pen = CreatePen(PS_SOLID, ring, p.focus);
                let old_p = SelectObject(hdc, pen);
                let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                RoundRect(
                    hdc,
                    r.left + 1,
                    r.top + 1,
                    r.right - 1,
                    r.bottom - 1,
                    radius * 2,
                    radius * 2,
                );
                SelectObject(hdc, old_b);
                SelectObject(hdc, old_p);
                DeleteObject(pen);
            }
        }
    }

    fn push_log_entry(&mut self, prefix: String, text: String, tone: LogTone) {
        if self.log_raw.len() > 512 * 1024 {
            return;
        }
        let line = if prefix.is_empty() {
            format!("{text}\r\n")
        } else {
            format!("{prefix} {text}\r\n")
        };
        self.log_raw.push_str(&line);
        self.entries.push(LogEntry {
            prefix: prefix.clone(),
            text: text.clone(),
            tone,
        });
        self.append_to_richedit(&prefix, &text, tone);
    }

    fn append(&mut self, line: &str) {
        if self.log_raw.len() > 512 * 1024 && self.log_raw.ends_with("[…]\r\n") {
            return;
        }
        let text = if self.log_raw.len() > 512 * 1024 {
            "[…]"
        } else {
            line
        };
        let now = self.start.elapsed().as_secs();
        let prefix = format!("[{:02}:{:02}]", now / 60, now % 60);
        let tone = classify_tone(text);
        self.push_log_entry(prefix, text.to_owned(), tone);
    }

    fn append_to_richedit(&self, prefix: &str, text: &str, tone: LogTone) {
        let log = self.c(LOG);
        let p = self.palette;
        let mut a = 0u32;
        let mut b = 0u32;
        send(log, EM_GETSEL, &mut a as *mut _ as _, &mut b as *mut _ as _);
        let top_line = send(log, EM_GETFIRSTVISIBLELINE, 0, 0);
        send(log, EM_SETREADONLY, 0, 0);

        if !prefix.is_empty() {
            let end = send(log, WM_GETTEXTLENGTH, 0, 0);
            send(log, EM_SETSEL, end as _, end);
            let cf = CharFormat2W::new(p.log_dim, Some(p.log_bg), false);
            send(log, WM_USER + 68, 1, (&cf as *const CharFormat2W) as _);
            send(
                log,
                EM_REPLACESEL,
                0,
                wide(format!("{prefix} ")).as_ptr() as _,
            );
        }

        let end = send(log, WM_GETTEXTLENGTH, 0, 0);
        send(log, EM_SETSEL, end as _, end);
        let (fg, bg, bold) = match tone {
            LogTone::Error => (p.log_err, Some(p.log_err_bg), true),
            LogTone::Success => (p.log_ok, Some(p.log_bg), false),
            LogTone::Dim => (p.log_dim, Some(p.log_bg), false),
            LogTone::Normal => (p.log_fg, Some(p.log_bg), false),
        };
        let cf = CharFormat2W::new(fg, bg, bold);
        send(log, WM_USER + 68, 1, (&cf as *const CharFormat2W) as _);
        send(
            log,
            EM_REPLACESEL,
            0,
            wide(format!("{text}\r\n")).as_ptr() as _,
        );
        send(log, EM_SETREADONLY, 1, 0);

        if self.follow {
            send(log, EM_SCROLLCARET, 0, 0);
        } else {
            send(log, EM_SETSEL, a as _, b as _);
            send(
                log,
                EM_LINESCROLL,
                0,
                top_line - send(log, EM_GETFIRSTVISIBLELINE, 0, 0),
            );
        }
    }

    fn rebuild_log_widget(&self) {
        let log = self.c(LOG);
        let p = self.palette;
        send(log, EM_SETREADONLY, 0, 0);
        label(log, "");
        let default_cf = CharFormat2W::new(p.log_fg, Some(p.log_bg), false);
        send(
            log,
            WM_USER + 68,
            0, // SCF_DEFAULT
            (&default_cf as *const CharFormat2W) as _,
        );
        for entry in &self.entries {
            self.append_to_richedit(&entry.prefix, &entry.text, entry.tone);
        }
        send(log, EM_SETREADONLY, 1, 0);
    }

    fn update(&mut self, u: Update) {
        match u {
            Update::Denied => {
                self.page = Page::Welcome;
                if self.action == Action::Remove {
                    self.action = Action::Repair;
                }
                self.denied = true;
                self.commands = None;
                self.details = false;
            }
            Update::Lost(n) => {
                self.code = n;
                self.page = Page::Failed;
                self.commands = None;
                self.details = true;
                self.append(&format!("Session {n}"));
            }
            Update::Ready => {
                self.denied = false;
                return;
            }
            Update::Event(e) => match e {
                Event::Stage(s) => {
                    self.stage = self
                        .m
                        .brand
                        .stages
                        .get(&s)
                        .map(|t| t.get(self.zh))
                        .unwrap_or_else(|| match s.as_str() {
                            "InstallFiles" => self.t("正在复制程序文件…", "Copying files…"),
                            "RemoveFiles" => self.t("正在移除旧文件…", "Removing files…"),
                            "StartServices" => self.t("正在启动后台服务…", "Starting services…"),
                            "StopServices" => self.t("正在停止后台服务…", "Stopping services…"),
                            "InstallFinalize" => self.t("正在完成系统配置…", "Finalizing changes…"),
                            "CostFinalize" => self.t("正在检查磁盘空间…", "Checking disk space…"),
                            "RemoveExistingProducts" => {
                                self.t("正在清理旧版本…", "Removing previous version…")
                            }
                            _ => &s,
                        })
                        .to_owned();
                    self.append(&s);
                    // SAFETY: trigger canvas repaint for updated stage text.
                    unsafe {
                        InvalidateRect(self.h, null(), 0);
                    }
                    return;
                }
                Event::Percent(n) => {
                    self.percent = n.min(100);
                    // SAFETY: repaint progress bar & percentage.
                    unsafe {
                        InvalidateRect(self.h, null(), 0);
                    }
                    return;
                }
                Event::Summary(summary) => {
                    self.summary = summary;
                    return;
                }
                Event::Detail(s) => {
                    let text = match s.as_str() {
                        "untracked" => self.t(
                            "待核实的候选项，没有记录号",
                            "Candidate without a record ID",
                        ),
                        "sweep" => {
                            self.t("扫查失败，结果不完整", "Sweep failed, results incomplete")
                        }
                        "conflict" => self.t("对象归属冲突", "Ownership conflict"),
                        "incomplete" => {
                            self.t("部分记录缺失或已隐藏", "Some records missing or withheld")
                        }
                        "disabled" => self.t(
                            "旧版报告服务已禁用，所有权记录已保留",
                            "Previous service reported disabled. Ownership data retained.",
                        ),
                        "generation" => self.t(
                            "仍有实例等待确认",
                            "An instance is still waiting for confirmation.",
                        ),
                        "reclaim" => self.t("正在核对清理记录", "Checking cleanup records"),
                        _ => &s,
                    };
                    self.append(text);
                    return;
                }
                Event::Error(n) => {
                    self.error.get_or_insert(n);
                    self.append(&format!("MSI {n}"));
                    return;
                }
                Event::Cancel(on) => {
                    self.allowed = on;
                    // SAFETY: button is a live child.
                    unsafe {
                        EnableWindow(self.c(CLOSE), on.into());
                        InvalidateRect(self.c(CLOSE), null(), 0);
                    }
                    return;
                }
                Event::Finished(n) => {
                    self.code = n;
                    self.details = !success(n);
                    self.page = if self.details {
                        Page::Failed
                    } else {
                        Page::Done
                    };
                    if success(n) {
                        self.percent = 100;
                        self.launch_checked = default_launch_checked(
                            self.code,
                            self.action,
                            elevated(),
                            self.is_dummy(),
                            &self.m.brand.launch,
                            self.m.brand.install_checked,
                            self.m.brand.upgrade_checked,
                        );
                    } else {
                        self.launch_checked = false;
                    }
                    self.append(&format!("Result {n}"));
                    if self.details {
                        self.append(&self.failure_summary_text());
                    }
                }
            },
        }
        self.render(false);
    }

    fn start_dummy_attempt(&mut self) {
        let attempt = {
            let Some(dummy) = &mut self.dummy else {
                return;
            };
            dummy.attempt += 1;
            dummy.tick = Some(0);
            dummy.attempt
        };
        self.page = Page::Running;
        self.allowed = true;
        self.details = false;
        self.copied = false;
        self.status_override = None;
        self.summary = Summary::default();
        self.error = None;
        self.stage = self
            .t("正在校验安装包完整性…", "Verifying installer integrity…")
            .to_owned();
        self.percent = 6;
        self.follow = true;
        self.code = 1602;
        self.append(&format!(
            "──── {} {} {} (Attempt #{attempt}) ────",
            self.action_verb(),
            self.m.brand.name,
            self.m.display,
        ));
        self.render(false);
    }

    fn tick_dummy_flow(&mut self) {
        let (scenario, attempt, next_tick) = {
            let Some(d) = &mut self.dummy else {
                return;
            };
            let Some(t) = d.tick else {
                return;
            };
            let next = t + 1;
            d.tick = Some(next);
            (d.scenario, d.attempt, next)
        };

        let first_fail = attempt == 1 && scenario.fails_on_first_attempt();
        let should_block = first_fail && scenario == DummyScenario::UpgradeBlocked;
        let should_fail = first_fail && scenario == DummyScenario::GenericFailure;

        match next_tick {
            3 => {
                self.stage = self
                    .t("正在检查磁盘空间…", "Checking disk space…")
                    .to_owned();
                self.percent = 18;
                self.append("校验内嵌 MSI 完整性 (SHA-256) — 通过");
                self.append("MSI 阶段: CostFinalize — 所需空间 68.4 MB");
            }
            8 => {
                if self.action == Action::Upgrade || self.action == Action::Remove {
                    self.stage = self
                        .t("正在停止旧版后台服务…", "Stopping legacy service…")
                        .to_owned();
                    self.append("MSI 阶段: StopServices — 正在停止 EasytierPPHost");
                } else {
                    self.stage = self
                        .t("正在准备安装目录…", "Preparing install folder…")
                        .to_owned();
                    self.append("MSI 阶段: ProtectPayload — 保护安装目录权限");
                }
                self.percent = 36;
            }
            14 => {
                if should_block {
                    self.stage = self
                        .t("正在检查并清理旧版服务…", "Checking legacy cleanup…")
                        .to_owned();
                    self.percent = 58;
                    self.append("Action: PrepareService → 调用旧版 edpp-host.exe uninstall");
                    self.append("edpp-host: Reclaim: 1 generations, 2 candidates, 2 conflicts");
                } else if should_fail {
                    self.stage = self.t("正在复制程序文件…", "Copying files…").to_owned();
                    self.percent = 52;
                    self.append("MSI 阶段: InstallFiles — 正在写入 edpp-ui.exe");
                } else {
                    self.stage = self
                        .t("正在检查并清理旧版服务…", "Checking legacy cleanup…")
                        .to_owned();
                    self.percent = 56;
                    if attempt > 1 {
                        self.append(
                            "Action: PrepareService → Reclaim: 0 candidates, 0 conflicts — 通过",
                        );
                    } else {
                        self.append("Action: PrepareService — 通过");
                    }
                }
            }
            20 if should_block => {
                if let Some(d) = &mut self.dummy {
                    d.tick = None;
                }
                self.code = 1603;
                self.stage = "PrepareService".into();
                self.summary = Summary {
                    firewall: 2,
                    other: true,
                    incomplete: false,
                };
                for line in [
                    "blocking: candidate win.firewall_rule EasyTier etd-403c2d4b - TCP Protocol (Inbound) [record 00000000000000000777]",
                    "blocking: candidate win.firewall_rule EasyTier etd-403c2d4b - TCP Protocol (Outbound) [record 00000000000000000778]",
                    "  related open: record 00000000000000000005 / 00000000000000000006 (easytier-core.exe Inbound/Outbound)",
                    "  related conflict: driver Service WinDivert / wintun (waiting for generation to close)",
                    "blocking: generation 0b956131... epoch 1 not closed (Quarantined: 2 candidate(s) await confirmation)",
                    "MSI Rollback 完成 (exit 1603) · 旧版服务启动状态未保证恢复",
                ] {
                    self.append(line);
                }
                self.page = Page::Failed;
                self.details = true;
                self.render(false);
                return;
            }
            20 if should_fail => {
                if let Some(d) = &mut self.dummy {
                    d.tick = None;
                }
                self.code = 1603;
                self.error = Some(32);
                self.stage = "InstallFiles".into();
                self.append("MSI 32 — 目标文件 edpp-ui.exe 正被另一进程占用");
                self.append("Result 1603");
                self.page = Page::Failed;
                self.details = true;
                self.render(false);
                return;
            }
            22 => {
                self.stage = if self.action == Action::Remove {
                    self.t("正在移除程序文件…", "Removing program files…")
                        .to_owned()
                } else {
                    self.t("正在复制新版本文件…", "Copying program files…")
                        .to_owned()
                };
                self.percent = 76;
                self.append(if self.action == Action::Remove {
                    "MSI 阶段: RemoveFiles — 清理安装目录"
                } else {
                    "MSI 阶段: InstallFiles — 写入客户端与后台服务组件"
                });
            }
            28 => {
                self.stage = if self.action == Action::Remove {
                    self.t("正在完成清理…", "Finalizing removal…").to_owned()
                } else {
                    self.t("正在启动并验证后台服务…", "Starting & verifying service…")
                        .to_owned()
                };
                self.percent = 94;
                self.append(if self.action == Action::Remove {
                    "MSI 阶段: CleanupRuntime — 通过"
                } else {
                    "MSI 阶段: VerifyServing — 后台服务已就绪"
                });
            }
            32 => {
                if let Some(d) = &mut self.dummy {
                    d.tick = None;
                }
                let final_code = if scenario == DummyScenario::RebootRequired {
                    3010
                } else {
                    0
                };
                self.code = final_code;
                self.percent = 100;
                self.details = false;
                self.page = Page::Done;
                self.launch_checked = default_launch_checked(
                    self.code,
                    self.action,
                    false,
                    true,
                    &self.m.brand.launch,
                    self.m.brand.install_checked,
                    self.m.brand.upgrade_checked,
                );
                self.append(&format!("Result {final_code}"));
                self.render(false);
                return;
            }
            _ => {
                self.percent = (self.percent + 2).min(97);
            }
        }

        // SAFETY: repaint canvas for smooth progress bar animation.
        unsafe {
            InvalidateRect(self.h, null(), 0);
        }
    }

    fn click(&mut self, id: usize) -> bool {
        match id {
            0 => self.render(false),
            LAUNCH => {
                self.launch_checked = !self.launch_checked;
                // SAFETY: repaint owner-drawn checkbox.
                unsafe {
                    InvalidateRect(self.c(LAUNCH), null(), 0);
                }
            }
            CLOSE if self.page == Page::Running => {
                if self.is_dummy() {
                    if let Some(d) = &mut self.dummy {
                        d.tick = None;
                    }
                    self.page = Page::Welcome;
                    self.details = false;
                    self.render(false);
                    return false;
                }
                // SAFETY: modal prompt owned by the wizard.
                if self.allowed
                    && unsafe {
                        MessageBoxW(
                            self.h,
                            wide(self.t(
                                "请求取消并等待安装程序收尾？",
                                "Request cancellation and wait for Setup?",
                            ))
                            .as_ptr(),
                            wide(&self.m.brand.name).as_ptr(),
                            MB_YESNO | MB_DEFBUTTON2,
                        )
                    } == IDYES
                    && let Some(tx) = &self.commands
                {
                    let _ = tx.send(Command::Cancel);
                }
            }
            CLOSE => return true,
            RESTART if self.page == Page::Done && self.code == 3010 => {
                if self.is_dummy() {
                    self.status_override = Some(
                        self.t(
                            "演示模式：已安全拦截重启请求，不会重启本机。",
                            "Demo mode: system restart intercepted safely.",
                        )
                        .to_owned(),
                    );
                    self.render(false);
                    return false;
                }
                let confirm = self.t(
                    "请先保存工作。确定现在重启电脑？",
                    "Save your work first. Restart Windows now?",
                );
                // SAFETY: modal confirmation owned by this window. Only explicit Yes requests a restart.
                if unsafe {
                    MessageBoxW(
                        self.h,
                        wide(confirm).as_ptr(),
                        wide(&self.m.brand.name).as_ptr(),
                        MB_YESNO | MB_DEFBUTTON2,
                    )
                } == IDYES
                {
                    if request_restart().is_ok() {
                        return true;
                    }
                    self.status_override = Some(
                        self.t(
                            "无法请求重启，请从开始菜单重启。",
                            "Restart from the Start menu to finish.",
                        )
                        .to_owned(),
                    );
                    self.render(false);
                }
            }
            MAIN if self.page == Page::Done => {
                if self.is_dummy() {
                    return true;
                }
                if self.launch_checked && self.can_offer_launch() && launch(&self.m).is_err() {
                    self.status_override = Some(
                        self.t(
                            "无法核实启动文件。请从开始菜单打开应用。",
                            "Could not verify the application. Use the Start menu.",
                        )
                        .to_owned(),
                    );
                    self.launch_checked = false;
                    self.render(false);
                    return false;
                }
                return true;
            }
            MAIN | REMOVE
                if self.page == Page::Welcome
                    || self.page == Page::Failed
                        && (self.is_dummy()
                            || (retryable(self.code) && self.commands.is_some())) =>
            {
                if self.page == Page::Welcome && id == REMOVE {
                    self.action = Action::Remove;
                }
                if self.is_dummy() {
                    self.start_dummy_attempt();
                    return false;
                }
                if self.page == Page::Welcome {
                    let (tx, commands) = mpsc::channel();
                    let (updates, rx) = mpsc::channel();
                    let (m, a, zh, old) = (self.m.clone(), self.action, self.zh, self.old.clone());
                    if std::thread::Builder::new()
                        .name("setup-session".into())
                        .spawn(move || session::parent(&m, a, zh, old, commands, updates))
                        .is_err()
                    {
                        self.update(Update::Lost(8));
                        return false;
                    }
                    self.commands = Some(tx);
                    self.updates = Some(rx);
                } else if let Some(tx) = &self.commands {
                    let _ = tx.send(Command::Begin);
                }
                self.page = Page::Running;
                self.allowed = false;
                self.details = false;
                self.copied = false;
                self.status_override = None;
                self.summary = Summary::default();
                self.error = None;
                self.stage.clear();
                self.percent = 0;
                self.follow = true;
                self.code = 1602;
                self.append(&format!(
                    "──── {} {} {} ────",
                    self.action_verb(),
                    self.m.brand.name,
                    self.m.display
                ));
                self.render(false);
            }
            DETAILS if matches!(self.page, Page::Running | Page::Failed) => {
                self.details = !self.details;
                if self.details {
                    self.follow = true;
                }
                self.render(false);
            }
            COPY => {
                let log = self.c(LOG);
                send(log, EM_SETSEL, 0, -1);
                send(log, WM_COPY, 0, 0);
                send(log, EM_SETSEL, usize::MAX, -1);
                self.copied = true;
                label(self.c(COPY), &self.button_label(COPY));
                // SAFETY: repaint button to show copied checkmark state.
                unsafe {
                    InvalidateRect(self.c(COPY), null(), 0);
                }
            }
            OPEN if self.is_dummy() => {
                self.status_override = Some(
                    self.t(
                        "演示模式：日志已在窗口中展示，不向磁盘写入临时文件。",
                        "Demo mode: log is shown inline without writing temporary files.",
                    )
                    .to_owned(),
                );
                self.render(false);
            }
            OPEN if !elevated() => {
                if let Ok(n) = super::engine::nonce() {
                    let path = std::env::temp_dir().join(format!("Setup-{n}.txt"));
                    if let Ok(mut f) = OpenOptions::new().write(true).create_new(true).open(&path)
                        && f.write_all(self.log_raw.as_bytes()).is_ok()
                    {
                        drop(f);
                        open_shell(self.h, &path.to_string_lossy());
                    }
                }
            }
            LICENSE if self.is_dummy() => {
                self.status_override = Some(
                    self.t(
                        "演示模式：已拦截外部浏览器链接。",
                        "Demo mode: external browser link intercepted.",
                    )
                    .to_owned(),
                );
                self.render(false);
            }
            LICENSE if !elevated() => open_shell(self.h, &self.m.brand.license),
            _ => (),
        }
        false
    }
}

pub(super) fn show(m: Manifest, zh: bool, remove: bool) -> Result<u32> {
    let registration = current(&m);
    let action = registration
        .as_ref()
        .map_err(|c| *c)
        .and_then(|old| select(&m.id, old.as_ref(), remove));
    run_window(
        m,
        zh,
        registration.ok().flatten(),
        action,
        ThemeMode::System,
        None,
    )
}

/// Launch the standalone dummy installer with realistic end-to-end flow and zero OS side effects.
pub(super) fn show_dummy(
    m: Manifest,
    zh: bool,
    scenario: DummyScenario,
    theme: ThemeMode,
) -> Result<u32> {
    let old = match scenario {
        DummyScenario::UpgradeBlocked | DummyScenario::RebootRequired => Some(Identity {
            product: "{11111111-1111-1111-1111-111111111111}".into(),
            package: "{22222222-2222-2222-2222-222222222222}".into(),
            version: "0.2.0-beta.2".into(),
            rank: "v00000200000002".into(),
        }),
        DummyScenario::Maintenance => Some(m.id.clone()),
        DummyScenario::FreshInstall | DummyScenario::GenericFailure => None,
    };
    let action = Ok(scenario.initial_action());
    let dummy = DummySession {
        scenario,
        attempt: 0,
        tick: None,
    };
    run_window(m, zh, old, action, theme, Some(dummy))
}

fn run_window(
    m: Manifest,
    zh: bool,
    old: Option<Identity>,
    action: Result<Action>,
    theme_mode: ThemeMode,
    dummy: Option<DummySession>,
) -> Result<u32> {
    // SAFETY: initialized controls live until DestroyWindow; pump handles messages on this thread only.
    unsafe {
        InitCommonControls();
        require(!LoadLibraryW(wide("Msftedit.dll").as_ptr()).is_null())?;
        let instance = GetModuleHandleW(null());
        let class = wide(if dummy.is_some() {
            "MsiSetupDummyWindow"
        } else {
            "MsiSetupWindow"
        });
        let win_icon = LoadIconW(instance, 1usize as _);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hIcon: win_icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            wide(format!("{} Setup", m.brand.name)).as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            480,
            360,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        require(!h.is_null())?;

        for id in [
            LICENSE, LAUNCH, DETAILS, LOG, COPY, OPEN, REMOVE, CLOSE, RESTART, MAIN, BODY,
        ] {
            let (name, style) = match id {
                LOG => (
                    "RICHEDIT50W",
                    WS_VSCROLL | WS_TABSTOP | (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32,
                ),
                BODY => ("Static", 0),
                _ => ("Button", WS_TABSTOP | BS_OWNERDRAW as u32),
            };
            let c = CreateWindowExW(
                0,
                wide(name).as_ptr(),
                null(),
                WS_CHILD | style,
                0,
                0,
                0,
                0,
                h,
                id as _,
                instance,
                null(),
            );
            require(!c.is_null())?;
            if id != LOG && id != BODY {
                let prev = SetWindowLongPtrW(c, GWLP_WNDPROC, btn_hover_proc as *const () as isize);
                let _ = ORIG_BTN_PROC.compare_exchange(
                    0,
                    prev as usize,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
            }
        }
        send(control(h, LOG), WM_USER + 91, 0, 0); // EM_AUTOURLDETECT off
        send(control(h, LOG), EM_SETLIMITTEXT, 600_000, 0);

        let initial_palette = Palette::resolve(false, false, m.brand.light, m.brand.dark);
        let mut w = Window {
            start: std::time::Instant::now(),
            h,
            instance,
            hero_icon: null_mut(),
            hero_icon_dpi: 0,
            shield_icon: null_mut(),
            shield_icon_dpi: 0,
            failed_card_h: 114,
            m: Arc::new(m),
            zh,
            old,
            action: action.unwrap_or(Action::Install),
            page: if action.is_err() {
                Page::Failed
            } else {
                Page::Welcome
            },
            code: action.err().unwrap_or(0),
            percent: 0,
            commands: None,
            updates: None,
            details: action.is_err(),
            allowed: false,
            launch_checked: false,
            copied: false,
            entries: vec![],
            log_raw: String::new(),
            summary: Summary::default(),
            stage: String::new(),
            error: None,
            fonts: None,
            palette: initial_palette,
            theme_mode,
            dpi: 96,
            denied: false,
            follow: true,
            status_override: None,
            animation: None,
            shimmer_tick: 0,
            dummy,
        };

        SetWindowLongPtrW(h, GWLP_USERDATA, (&mut w as *mut Window) as isize);
        w.render(true);
        ShowWindow(h, SW_SHOW);
        SetTimer(h, 1, 80, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            match msg.message {
                CLICK => {
                    if w.click(msg.wParam) {
                        break;
                    }
                }
                WM_TIMER if msg.wParam == 2 => {
                    if let Some((start, from, to, width)) = w.animation {
                        let t = (start.elapsed().as_secs_f32() / 0.16).min(1.0);
                        let height = to - ((to - from) as f32 * (1.0 - t).powi(3)).round() as i32;
                        SetWindowPos(
                            h,
                            null_mut(),
                            0,
                            0,
                            width,
                            height,
                            SWP_NOMOVE | SWP_NOZORDER,
                        );
                        if t >= 1.0 {
                            KillTimer(h, 2);
                            w.animation = None;
                        }
                    }
                }
                WM_TIMER => {
                    if w.page == Page::Running && w.percent == 0 {
                        w.shimmer_tick = w.shimmer_tick.wrapping_add(1);
                        InvalidateRect(h, null(), 0);
                    }
                    if w.is_dummy() {
                        w.tick_dummy_flow();
                    } else {
                        for _ in 0..128 {
                            let Some(u) = w.updates.as_ref().and_then(|rx| rx.try_recv().ok())
                            else {
                                break;
                            };
                            w.update(u);
                        }
                    }
                }
                WM_SYSKEYDOWN if msg.wParam == 68 => {
                    w.click(DETAILS);
                }
                WM_KEYDOWN
                    if msg.wParam == 65
                        && GetKeyState(VK_CONTROL as _) < 0
                        && msg.hwnd == w.c(LOG) =>
                {
                    send(w.c(LOG), EM_SETSEL, 0, -1);
                }
                WM_KEYDOWN if msg.wParam == 27 => {
                    if w.click(CLOSE) {
                        break;
                    }
                }
                WM_KEYDOWN if msg.wParam == 13 => {
                    if w.page != Page::Running && w.click(MAIN) {
                        break;
                    }
                }
                // Single-axis scroll rule (channel/ui-controls):
                // Plain wheel = vertical only; horizontal wheel or Ctrl+wheel = horizontal only.
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL if w.details => {
                    let delta = (msg.wParam >> 16) as i16;
                    if msg.message == WM_MOUSEHWHEEL || (msg.wParam & 8) != 0 {
                        send(w.c(LOG), WM_HSCROLL, usize::from(delta < 0), 0);
                    } else if delta != 0 {
                        let lines = if delta > 0 {
                            -(i32::from(delta) / 40).max(1)
                        } else {
                            (-i32::from(delta) / 40).max(1)
                        };
                        send(w.c(LOG), EM_LINESCROLL, 0, lines as isize);
                        if delta > 0 {
                            w.follow = false;
                        }
                    }
                }
                _ => {
                    if IsDialogMessageW(h, &msg) == 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }

        SetWindowLongPtrW(h, GWLP_USERDATA, 0);
        if let Some(tx) = w.commands {
            let _ = tx.send(Command::Close);
        }
        DestroyWindow(h);
        if !w.hero_icon.is_null() {
            DestroyIcon(w.hero_icon);
        }
        if !w.shield_icon.is_null() {
            DestroyIcon(w.shield_icon);
        }
        if let Some(fonts) = w.fonts.take() {
            fonts.destroy();
        }
        Ok(w.code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dummy_scenarios_map_initial_actions_and_first_attempt_behavior() {
        assert_eq!(
            DummyScenario::UpgradeBlocked.initial_action(),
            Action::Upgrade
        );
        assert!(DummyScenario::UpgradeBlocked.fails_on_first_attempt());
        assert_eq!(
            DummyScenario::FreshInstall.initial_action(),
            Action::Install
        );
        assert!(!DummyScenario::FreshInstall.fails_on_first_attempt());
        assert_eq!(
            DummyScenario::GenericFailure.initial_action(),
            Action::Install
        );
        assert!(DummyScenario::GenericFailure.fails_on_first_attempt());
        assert_eq!(DummyScenario::Maintenance.initial_action(), Action::Repair);
        assert_eq!(
            DummyScenario::RebootRequired.initial_action(),
            Action::Upgrade
        );
    }

    #[test]
    fn log_tone_classifies_blockers_and_success_lines() {
        assert_eq!(
            classify_tone("blocking: candidate win.firewall_rule EasyTier [record 000777]"),
            LogTone::Error
        );
        assert_eq!(classify_tone("Result 1603"), LogTone::Error);
        assert_eq!(classify_tone("Session 1620"), LogTone::Error);
        assert_eq!(classify_tone("Result 0"), LogTone::Success);
        assert_eq!(classify_tone("Result 3010"), LogTone::Success);
        assert_eq!(classify_tone("Result 1641"), LogTone::Success);
        assert_eq!(
            classify_tone("Files in use (Restart Manager): Candidate"),
            LogTone::Normal
        );
        assert_eq!(
            classify_tone("文件占用（可能需要重启系统）：Conflict"),
            LogTone::Normal
        );
        assert_eq!(classify_tone("  related open: record 0005"), LogTone::Dim);
        assert_eq!(
            classify_tone("  related conflict: driver Service WinDivert / wintun"),
            LogTone::Dim
        );
        assert_eq!(
            classify_tone("MSI Rollback 完成 (exit 1603) · 旧版服务启动状态未保证恢复"),
            LogTone::Dim
        );
        assert_eq!(classify_tone("CostFinalize"), LogTone::Normal);
        assert_eq!(
            classify_tone("MSI 阶段: CostFinalize — 所需空间 68.4 MB"),
            LogTone::Normal
        );
        assert_eq!(
            classify_tone("MSI 阶段: StopServices — 正在停止 EasytierPPHost"),
            LogTone::Normal
        );
        assert_eq!(classify_tone("MSI 32 — 目标文件正被占用"), LogTone::Error);
    }

    #[test]
    fn body_control_id_and_blocked_summary_match_tier3_contract() {
        assert_eq!(BODY, 21);
        let summary = Summary {
            firewall: 2,
            other: false,
            incomplete: false,
        };
        let msg = summary
            .message(
                false,
                "Service may be stopped. Identified firewall candidates",
                "Check Firewall.",
            )
            .unwrap();
        assert!(msg.contains("Identified firewall candidates 2"));
    }

    #[test]
    fn launch_checkbox_is_disabled_when_elevated_or_not_applicable() {
        // Non-elevated Install/Upgrade with launch exe -> offered and follows brand default.
        assert!(should_offer_launch(
            0,
            Action::Install,
            false,
            false,
            "edpp-ui.exe"
        ));
        assert!(default_launch_checked(
            0,
            Action::Install,
            false,
            false,
            "edpp-ui.exe",
            true,
            false
        ));
        assert!(!default_launch_checked(
            0,
            Action::Install,
            false,
            false,
            "edpp-ui.exe",
            false,
            true
        ));
        assert!(default_launch_checked(
            0,
            Action::Upgrade,
            false,
            false,
            "edpp-ui.exe",
            false,
            true
        ));

        // Elevated real installer -> never offered, never default-checked.
        assert!(!should_offer_launch(
            0,
            Action::Install,
            true,
            false,
            "edpp-ui.exe"
        ));
        assert!(!default_launch_checked(
            0,
            Action::Install,
            true,
            false,
            "edpp-ui.exe",
            true,
            true
        ));
        assert!(!default_launch_checked(
            0,
            Action::Upgrade,
            true,
            false,
            "edpp-ui.exe",
            true,
            true
        ));

        // Non-zero exit (e.g. 3010 reboot), Repair/Remove, or empty launch exe -> never offered.
        assert!(!should_offer_launch(
            3010,
            Action::Upgrade,
            false,
            false,
            "edpp-ui.exe"
        ));
        assert!(!default_launch_checked(
            3010,
            Action::Upgrade,
            false,
            false,
            "edpp-ui.exe",
            true,
            true
        ));
        assert!(!should_offer_launch(
            0,
            Action::Remove,
            false,
            false,
            "edpp-ui.exe"
        ));
        assert!(!should_offer_launch(
            0,
            Action::Repair,
            false,
            false,
            "edpp-ui.exe"
        ));
        assert!(!should_offer_launch(0, Action::Install, false, false, ""));
    }
}
