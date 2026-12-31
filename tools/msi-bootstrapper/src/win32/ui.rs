//! Native single-window Fluent wizard aligned with `doc#158`.
//! All controls and GDI resources are owned by the message thread.
use super::{
    Action, Identity, Manifest, Result, current, elevated, require, select,
    session::{self, Command, Update},
    signer, string,
    theme::{CharFormat2W, Palette, ThemeMode, draw_hline, draw_uac_shield, fill_round_rect, rgb},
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
    System::{ApplicationInstallationAndServicing::*, LibraryLoader::*, SystemInformation::*},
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
const BOTTOM: usize = 19;
const RESTART: usize = 20;
// Preview-only toolbar controls (hidden in real installer).
const PV_PREV: usize = 30;
const PV_LABEL: usize = 31;
const PV_NEXT: usize = 32;
const PV_THEME: usize = 33;
const PV_LANG: usize = 34;
const PV_SIM: usize = 35;

const PREVIEW_BAR_H: i32 = 44;

thread_local! {
    static HOVERED_ID: Cell<usize> = const { Cell::new(0) };
}
static ORIG_BTN_PROC: AtomicUsize = AtomicUsize::new(0);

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
    Toolbar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewScenario {
    FreshInstall,
    Upgrade,
    Maintenance,
    Progress,
    CleanupBlocked,
    GenericFailure,
    InstallDone,
    RebootDone,
}

impl PreviewScenario {
    const ALL: [Self; 8] = [
        Self::FreshInstall,
        Self::Upgrade,
        Self::Maintenance,
        Self::Progress,
        Self::CleanupBlocked,
        Self::GenericFailure,
        Self::InstallDone,
        Self::RebootDone,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    fn step(self, delta: isize) -> Self {
        let len = Self::ALL.len() as isize;
        let next = (self.index() as isize + delta).rem_euclid(len) as usize;
        Self::ALL[next]
    }

    fn label(self, zh: bool) -> &'static str {
        match self {
            Self::FreshInstall => {
                if zh {
                    "1/8 首次安装"
                } else {
                    "1/8 Fresh Install"
                }
            }
            Self::Upgrade => {
                if zh {
                    "2/8 版本升级"
                } else {
                    "2/8 Upgrade"
                }
            }
            Self::Maintenance => {
                if zh {
                    "3/8 维护修复"
                } else {
                    "3/8 Maintenance"
                }
            }
            Self::Progress => {
                if zh {
                    "4/8 安装进度"
                } else {
                    "4/8 Progress"
                }
            }
            Self::CleanupBlocked => {
                if zh {
                    "5/8 清理阻塞 ★"
                } else {
                    "5/8 Blocked ★"
                }
            }
            Self::GenericFailure => {
                if zh {
                    "6/8 一般失败"
                } else {
                    "6/8 Failure"
                }
            }
            Self::InstallDone => {
                if zh {
                    "7/8 安装完成"
                } else {
                    "7/8 Completed"
                }
            }
            Self::RebootDone => {
                if zh {
                    "8/8 需重启"
                } else {
                    "8/8 Reboot 3010"
                }
            }
        }
    }
}

struct PreviewState {
    scenario: PreviewScenario,
    sim_step: Option<u32>,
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
    fn new(dpi: u32) -> Self {
        let px = |n: i32| n * dpi as i32 / 96;
        let make = |face: &str, size: i32, weight: i32, underline: u32| -> HFONT {
            // SAFETY: CreateFontW returns a GDI font handle owned by FontSet.
            unsafe {
                CreateFontW(
                    -px(size),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    underline,
                    0,
                    1,
                    0,
                    0,
                    5, // CLEARTYPE_QUALITY
                    0,
                    wide(face).as_ptr(),
                )
            }
        };
        Self {
            body: make("Segoe UI", 13, 400, 0),
            body_bold: make("Segoe UI", 13, 600, 0),
            title: make("Segoe UI", 18, 600, 0),
            small: make("Segoe UI", 12, 400, 0),
            small_bold: make("Segoe UI", 12, 600, 0),
            mono: make("Consolas", 12, 400, 0),
            badge: make("Segoe UI", 20, 700, 0),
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
    icon: HICON,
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
    preview: Option<PreviewState>,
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

fn classify_tone(line: &str) -> LogTone {
    let lower = line.to_ascii_lowercase();
    if lower.contains("blocking:")
        || lower.contains("candidate")
        || lower.contains("conflict")
        || lower.starts_with("msi ")
        || lower.starts_with("session ")
        || (lower.starts_with("result ") && !lower.starts_with("result 0"))
    {
        LogTone::Error
    } else if lower.contains("通过")
        || lower.contains("passed")
        || lower.starts_with("result 0")
        || lower.contains("已就绪")
    {
        LogTone::Success
    } else if line.starts_with("  related")
        || line.starts_with("────")
        || lower.contains("rollback")
    {
        LogTone::Dim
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
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER,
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
    use std::os::windows::process::CommandExt;
    let mut buf = [0; 512];
    // SAFETY: buffer size is in UTF-16 units. Reject an incomplete system path.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), 512) };
    require(n > 0 && n < 512)?;
    let exe = PathBuf::from(string(&buf)).join("shutdown.exe");
    let result = std::process::Command::new(exe)
        .creation_flags(0x08000000)
        .args(["/r", "/t", "0"])
        .status()
        .map_err(|_| 5u32)?;
    require(result.success())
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

impl Window {
    fn t<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.zh { zh } else { en }
    }

    fn c(&self, id: usize) -> HWND {
        control(self.h, id)
    }

    fn px(&self, n: i32) -> i32 {
        n * self.dpi as i32 / 96
    }

    fn top_offset(&self) -> i32 {
        if self.preview.is_some() {
            PREVIEW_BAR_H
        } else {
            0
        }
    }

    fn is_preview(&self) -> bool {
        self.preview.is_some()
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
                    .unwrap_or("0.2.0");
                Some(format!("{prev}  →  {}", self.m.display))
            }
            _ => None,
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
            PV_PREV | PV_LABEL | PV_NEXT | PV_THEME | PV_LANG | PV_SIM => ButtonKind::Toolbar,
            _ => ButtonKind::Secondary,
        }
    }

    fn button_has_shield(&self, id: usize) -> bool {
        if self.is_preview() {
            return match id {
                MAIN => matches!(self.page, Page::Welcome | Page::Failed),
                REMOVE => self.page == Page::Welcome && self.action == Action::Repair,
                _ => false,
            };
        }
        if elevated() {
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
                    if self.zh {
                        format!("升级到 {}", self.m.display)
                    } else {
                        format!("Upgrade to {}", self.m.display)
                    }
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
            BOTTOM => self.t("↓ 回到底部", "↓ Jump to latest").to_owned(),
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
            PV_PREV => "◀".to_owned(),
            PV_NEXT => "▶".to_owned(),
            PV_LABEL => self
                .preview
                .as_ref()
                .map(|p| p.scenario.label(self.zh).to_owned())
                .unwrap_or_default(),
            PV_THEME => match self.theme_mode {
                ThemeMode::System => self.t("主题: 系统", "Theme: Auto").to_owned(),
                ThemeMode::Light => self.t("主题: 浅色", "Theme: Light").to_owned(),
                ThemeMode::Dark => self.t("主题: 深色", "Theme: Dark").to_owned(),
            },
            PV_LANG => {
                if self.zh {
                    "EN".to_owned()
                } else {
                    "中文".to_owned()
                }
            }
            PV_SIM => self.t("模拟演示", "Simulate").to_owned(),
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

    fn render(&mut self) {
        let h = self.h;
        // SAFETY: all HWNDs and GDI handles are confined to the GUI thread.
        unsafe {
            self.dpi = GetDpiForWindow(h).max(96);
            self.resolve_palette();
            let p = self.palette;

            let dark_attr = i32::from(p.dark);
            DwmSetWindowAttribute(h, 20, (&dark_attr as *const i32).cast(), 4);
            DwmSetWindowAttribute(h, 33, (&2i32 as *const i32).cast(), 4);
            if !p.high_contrast {
                let caption = if self.is_preview() { p.foot } else { p.bg };
                DwmSetWindowAttribute(h, 35, (&caption as *const u32).cast(), 4);
            }

            if let Some(old) = self.fonts.replace(FontSet::new(self.dpi)) {
                old.destroy();
            }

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
            let top = self.top_offset();
            let extra = if self.details { 160 } else { 0 };
            let mut rect = RECT {
                right: self.px(480),
                bottom: self.px(360 + top + extra),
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
            if !p.high_contrast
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
                MAIN, CLOSE, REMOVE, DETAILS, COPY, OPEN, LAUNCH, LICENSE, LOG, BOTTOM, RESTART,
                PV_PREV, PV_LABEL, PV_NEXT, PV_THEME, PV_LANG, PV_SIM,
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

            // Preview toolbar at top (y = 0..44)
            if self.is_preview() {
                place(PV_PREV, 12, 8, 26, 28);
                place(PV_LABEL, 42, 8, 128, 28);
                place(PV_NEXT, 174, 8, 26, 28);
                place(PV_THEME, 210, 8, 92, 28);
                place(PV_LANG, 308, 8, 48, 28);
                place(PV_SIM, 362, 8, 106, 28);
            }

            let foot_btn_y = top + 315 + extra;
            let running = self.page == Page::Running;
            let failed = self.page == Page::Failed;
            let done = self.page == Page::Done;

            // Page-specific middle controls
            if self.page == Page::Welcome
                && !self.m.brand.license.is_empty()
                && (!elevated() || self.is_preview())
                && self.action != Action::Repair
            {
                place(LICENSE, 20, top + 258, 136, 28);
            }

            if running {
                place(DETAILS, 20, top + 166, 440, 34);
                if self.details {
                    MoveWindow(
                        log,
                        self.px(22),
                        self.px(top + 212),
                        self.px(436),
                        self.px(236),
                        1,
                    );
                    ShowWindow(log, SW_SHOW);
                    if !self.follow {
                        place(BOTTOM, 352, top + 169, 104, 28);
                    }
                }
            }

            if failed {
                place(DETAILS, 20, top + 206, 440, 32);
                if self.details {
                    MoveWindow(
                        log,
                        self.px(22),
                        self.px(top + 248),
                        self.px(436),
                        self.px(200),
                        1,
                    );
                    ShowWindow(log, SW_SHOW);
                    if !self.follow {
                        place(BOTTOM, 352, top + 208, 104, 28);
                    }
                }
            }

            if done
                && self.code == 0
                && matches!(self.action, Action::Install | Action::Upgrade)
                && (!elevated() || self.is_preview())
                && !self.m.brand.launch.is_empty()
            {
                place(LAUNCH, 20, top + 186, 360, 32);
            }

            // Footer buttons
            if failed {
                place(COPY, 16, foot_btn_y, 118, 34);
            }
            if (failed || done) && (!elevated() || self.is_preview()) {
                place(OPEN, if failed { 140 } else { 16 }, foot_btn_y, 104, 34);
            }
            if self.page == Page::Welcome && self.action == Action::Repair {
                place(CLOSE, 204, foot_btn_y, 70, 34);
                place(REMOVE, 282, foot_btn_y, 72, 34);
            } else if !done {
                let close_w = if running { 86 } else { 76 };
                let close_x = if running {
                    464 - close_w
                } else {
                    let has_primary = !failed
                        || self.is_preview()
                        || (self.commands.is_some() && retryable(self.code));
                    if has_primary {
                        let main_w = self.primary_width();
                        464 - main_w - 8 - close_w
                    } else {
                        464 - close_w
                    }
                };
                place(CLOSE, close_x, foot_btn_y, close_w, 34);
                EnableWindow(self.c(CLOSE), (!running || self.allowed).into());
            }

            if done && self.code == 3010 {
                place(RESTART, 260, foot_btn_y, 96, 34);
            }

            let show_primary = !running
                && (!failed
                    || self.is_preview()
                    || (self.commands.is_some() && retryable(self.code)));
            if show_primary {
                let w = self.primary_width();
                place(MAIN, 464 - w, foot_btn_y, w, 34);
            }

            // Update window title bar text
            let title_text = if self.is_preview() {
                if self.zh {
                    format!("{} 安装程序 · UI 预览 (Dummy)", self.m.brand.name)
                } else {
                    format!("{} Setup · UI Preview (Dummy)", self.m.brand.name)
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

    fn primary_width(&self) -> i32 {
        match self.page {
            Page::Welcome if self.action == Action::Upgrade => 148,
            Page::Welcome if self.action == Action::Repair => 102,
            Page::Welcome => 104,
            Page::Failed => 108,
            Page::Done if self.code == 3010 => 98,
            Page::Done => 96,
            Page::Running => 96,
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

            let top = self.top_offset();
            let extra = if self.details { 160 } else { 0 };

            // 1. Preview toolbar surface
            if self.is_preview() {
                let bar_rect = RECT {
                    left: 0,
                    top: 0,
                    right: cw,
                    bottom: self.px(PREVIEW_BAR_H),
                };
                let bar_brush = CreateSolidBrush(p.foot);
                FillRect(mem, &bar_rect, bar_brush);
                DeleteObject(bar_brush);
                draw_hline(mem, 0, cw, self.px(PREVIEW_BAR_H) - 1, p.border);
            }

            // 2. Hero icon / status badge (44x44 at x=20, y=top+18)
            let ico_x = self.px(20);
            let ico_y = self.px(top + 18);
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
                    if !self.icon.is_null() {
                        DrawIconEx(
                            mem,
                            ico_x,
                            ico_y,
                            self.icon,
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

            // 3. Hero title, subtitle, and optional version pill
            let tx = self.px(76);
            let tr = self.px(460);
            self.draw_text(
                mem,
                &self.hero_title(),
                fonts.title,
                p.fg,
                tx,
                self.px(top + 16),
                tr,
                self.px(top + 40),
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            self.draw_text(
                mem,
                &self.hero_subtitle(),
                fonts.small,
                p.fg2,
                tx,
                self.px(top + 42),
                tr,
                self.px(top + 60),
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
                let py = self.px(top + 64);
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

            // 4. Page-specific middle surface
            match self.page {
                Page::Welcome => self.paint_welcome_body(mem, fonts, top),
                Page::Running => self.paint_running_body(mem, fonts, top),
                Page::Failed => self.paint_failed_body(mem, fonts, top),
                Page::Done => self.paint_done_body(mem, fonts, top),
            }

            // 5. Footer bar surface + subtle left note
            let foot_y = self.px(top + 304 + extra);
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
                Page::Welcome => Some(if self.is_preview() {
                    self.t("预览模式 · 不修改系统", "Preview · Safe dummy mode")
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

    unsafe fn paint_welcome_body(&self, hdc: HDC, fonts: &FontSet, top: i32) {
        let p = self.palette;
        unsafe {
            if self.action == Action::Repair {
                // Two Fluent maintenance tiles (Repair + Uninstall)
                let y1 = self.px(top + 96);
                let y2 = self.px(top + 224);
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
                    draw_uac_shield(
                        hdc,
                        x1 + self.px(12),
                        y1 + self.px(14),
                        self.px(13),
                        !p.dark,
                    );
                    self.draw_text(
                        hdc,
                        heading,
                        fonts.body_bold,
                        p.fg,
                        x1 + self.px(32),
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
                // Fluent KV Info Card
                let x1 = self.px(20);
                let x2 = self.px(460);
                let y1 = self.px(top + 98);
                let y2 = self.px(top + 210);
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

            // Bottom note or UAC-denied callout
            if self.denied {
                let ny1 = self.px(top + 224);
                let ny2 = self.px(top + 260);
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
                    self.px(top + 224),
                    self.px(460),
                    self.px(top + 252),
                    DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
                );
            }
        }
    }

    unsafe fn paint_running_body(&self, hdc: HDC, fonts: &FontSet, top: i32) {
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
                self.px(top + 104),
                self.px(390),
                self.px(top + 126),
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
                self.px(top + 104),
                self.px(460),
                self.px(top + 126),
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
            );

            // Fluent 7px rounded progress track + accent fill
            let tx1 = self.px(20);
            let tx2 = self.px(460);
            let ty1 = self.px(top + 136);
            let ty2 = self.px(top + 144);
            let tw = tx2 - tx1;
            fill_round_rect(hdc, tx1, ty1, tx2, ty2, self.px(4), p.track, None);
            if self.percent > 0 {
                let fw = (tw * self.percent.min(100) as i32 / 100).max(self.px(12));
                fill_round_rect(hdc, tx1, ty1, tx1 + fw, ty2, self.px(4), p.accent, None);
            } else {
                // Smooth indeterminate pill when percent == 0
                let seg = tw / 3;
                let travel = tw - seg;
                let phase = (self.shimmer_tick % 40) as i32;
                let pos = if phase <= 20 { phase } else { 40 - phase };
                let sx = tx1 + travel * pos / 20;
                fill_round_rect(hdc, sx, ty1, sx + seg, ty2, self.px(4), p.accent, None);
            }

            // Log container frame when expanded
            if self.details {
                fill_round_rect(
                    hdc,
                    self.px(20),
                    self.px(top + 210),
                    self.px(460),
                    self.px(top + 450),
                    self.px(6),
                    p.log_bg,
                    Some(p.log_border),
                );
            }
        }
    }

    unsafe fn paint_failed_body(&self, hdc: HDC, fonts: &FontSet, top: i32) {
        let p = self.palette;
        unsafe {
            // Actionable Error Callout Card
            let cx1 = self.px(20);
            let cx2 = self.px(460);
            let cy1 = self.px(top + 82);
            let cy2 = self.px(top + 196);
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
                cy1 + self.px(32),
                cx2 - self.px(12),
                cy2 - self.px(10),
                DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
            );

            // Log container frame when expanded
            if self.details {
                fill_round_rect(
                    hdc,
                    self.px(20),
                    self.px(top + 246),
                    self.px(460),
                    self.px(top + 450),
                    self.px(6),
                    p.log_bg,
                    Some(p.log_border),
                );
            }
        }
    }

    unsafe fn paint_done_body(&self, hdc: HDC, fonts: &FontSet, top: i32) {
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

            let cy1 = self.px(top + 102);
            let cy2 = self.px(top + 168);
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
            // Paint parent surface behind rounded corners so edges look seamless.
            let parent_bg = match kind {
                ButtonKind::Toolbar => p.foot,
                ButtonKind::Primary
                | ButtonKind::Secondary
                | ButtonKind::Danger
                | ButtonKind::Ghost
                    if id != BOTTOM =>
                {
                    p.foot
                }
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
                ButtonKind::Primary
                | ButtonKind::Secondary
                | ButtonKind::Danger
                | ButtonKind::Toolbar => {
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
                        ButtonKind::Toolbar => {
                            let is_sim = id == PV_SIM;
                            let bg = if is_sim {
                                if pressed {
                                    p.accent_pressed
                                } else if hovered {
                                    p.accent_hover
                                } else {
                                    p.accent
                                }
                            } else if pressed {
                                p.btn_pressed
                            } else if hovered {
                                p.btn_hover
                            } else {
                                p.btn_bg
                            };
                            let fg = if is_sim { p.accent_fg } else { p.btn_fg };
                            let bdr = if is_sim { None } else { Some(p.btn_border) };
                            (bg, bdr, fg)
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
                    let font = if kind == ButtonKind::Toolbar {
                        fonts.small_bold
                    } else {
                        fonts.body_bold
                    };
                    let shield = self.button_has_shield(id);
                    if shield {
                        let mut measure = RECT {
                            left: 0,
                            top: 0,
                            right: r.right - r.left,
                            bottom: r.bottom - r.top,
                        };
                        let old_f = SelectObject(hdc, font);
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
                        let s_size = self.px(12);
                        let gap = self.px(6);
                        let total = s_size + gap + text_w;
                        let start_x = r.left + ((r.right - r.left) - total) / 2;
                        let sy = r.top + ((r.bottom - r.top) - (s_size * 11 / 10)) / 2;
                        draw_uac_shield(
                            hdc,
                            start_x,
                            sy,
                            s_size,
                            kind != ButtonKind::Primary || p.dark,
                        );
                        self.draw_text(
                            hdc,
                            &text,
                            font,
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
                            font,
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

            // 2px Fluent focus ring when keyboard focused
            if focused {
                let pen = CreatePen(PS_SOLID, 2, p.focus);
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

    fn clear_log(&mut self) {
        self.entries.clear();
        self.log_raw.clear();
        let log = self.c(LOG);
        send(log, EM_SETREADONLY, 0, 0);
        label(log, "");
        send(log, EM_SETREADONLY, 1, 0);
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
                        self.launch_checked = if self.action == Action::Install {
                            self.m.brand.install_checked
                        } else {
                            self.m.brand.upgrade_checked
                        };
                    }
                    self.append(&format!("Result {n}"));
                    if self.details {
                        self.append(&self.failure_summary_text());
                    }
                }
            },
        }
        self.render();
    }

    fn apply_preview_scenario(&mut self, scenario: PreviewScenario) {
        if let Some(pv) = &mut self.preview {
            pv.scenario = scenario;
            pv.sim_step = None;
        }
        self.status_override = None;
        self.denied = false;
        self.copied = false;
        self.follow = true;
        self.allowed = true;
        self.summary = Summary::default();
        self.error = None;
        self.clear_log();

        let old_id = Identity {
            product: "{11111111-1111-1111-1111-111111111111}".into(),
            package: "{22222222-2222-2222-2222-222222222222}".into(),
            version: "0.2.0-beta.2".into(),
            rank: "v00000200000002".into(),
        };

        match scenario {
            PreviewScenario::FreshInstall => {
                self.page = Page::Welcome;
                self.action = Action::Install;
                self.old = None;
                self.details = false;
                self.percent = 0;
                self.code = 0;
            }
            PreviewScenario::Upgrade => {
                self.page = Page::Welcome;
                self.action = Action::Upgrade;
                self.old = Some(old_id);
                self.details = false;
                self.percent = 0;
                self.code = 0;
            }
            PreviewScenario::Maintenance => {
                self.page = Page::Welcome;
                self.action = Action::Repair;
                self.old = Some(self.m.id.clone());
                self.details = false;
                self.percent = 0;
                self.code = 0;
            }
            PreviewScenario::Progress => {
                self.page = Page::Running;
                self.action = Action::Upgrade;
                self.old = Some(old_id);
                self.details = true;
                self.percent = 62;
                self.code = 1602;
                self.stage = self
                    .t(
                        "正在检查并清理旧版服务…",
                        "Checking and cleaning up legacy service…",
                    )
                    .to_owned();
                for (ts, line, tone) in [
                    (
                        "[00:01]",
                        "校验内嵌 MSI 完整性 (SHA-256) — 通过",
                        LogTone::Success,
                    ),
                    (
                        "[00:02]",
                        "MSI 阶段: CostFinalize — 所需空间 68.4 MB",
                        LogTone::Normal,
                    ),
                    (
                        "[00:03]",
                        "MSI 阶段: StopServices — 正在停止 EasytierPPHost",
                        LogTone::Normal,
                    ),
                    (
                        "[00:04]",
                        "Action: PrepareService → 调用旧版 edpp-host.exe uninstall",
                        LogTone::Normal,
                    ),
                    (
                        "[00:05]",
                        "edpp-host: Reclaim: 1 generations, 2 candidates...",
                        LogTone::Dim,
                    ),
                    ("[00:06]", "正在验证并迁移旧版服务状态…", LogTone::Normal),
                ] {
                    self.push_log_entry(ts.into(), line.into(), tone);
                }
            }
            PreviewScenario::CleanupBlocked => {
                self.page = Page::Failed;
                self.action = Action::Upgrade;
                self.old = Some(old_id);
                self.details = true;
                self.percent = 62;
                self.code = 1603;
                self.stage = "PrepareService".into();
                self.summary = Summary {
                    firewall: 2,
                    other: true,
                    incomplete: false,
                };
                for (ts, line, tone) in [
                    (
                        "[00:04]",
                        "Action: PrepareService — 旧版清理（已先停服）",
                        LogTone::Dim,
                    ),
                    (
                        "[00:05]",
                        "Reclaim: 1 generations, 2 candidates, 2 conflicts",
                        LogTone::Normal,
                    ),
                    (
                        "[00:05]",
                        "blocking: candidate win.firewall_rule EasyTier etd-403c2d4b - TCP Protocol (Inbound) [record 00000000000000000777]",
                        LogTone::Error,
                    ),
                    (
                        "[00:05]",
                        "blocking: candidate win.firewall_rule EasyTier etd-403c2d4b - TCP Protocol (Outbound) [record 00000000000000000778]",
                        LogTone::Error,
                    ),
                    (
                        "[00:05]",
                        "  related open: record 00000000000000000005 / 00000000000000000006 (easytier-core.exe Inbound/Outbound)",
                        LogTone::Dim,
                    ),
                    (
                        "[00:05]",
                        "  related conflict: driver Service WinDivert / wintun (waiting for generation to close)",
                        LogTone::Dim,
                    ),
                    (
                        "[00:05]",
                        "blocking: generation 0b956131... epoch 1 not closed (Quarantined: 2 candidate(s) await confirmation)",
                        LogTone::Error,
                    ),
                    (
                        "[00:06]",
                        "MSI Rollback 完成 (exit 1603) · 旧版服务启动状态未保证恢复",
                        LogTone::Dim,
                    ),
                ] {
                    self.push_log_entry(ts.into(), line.into(), tone);
                }
            }
            PreviewScenario::GenericFailure => {
                self.page = Page::Failed;
                self.action = Action::Install;
                self.old = None;
                self.details = true;
                self.percent = 34;
                self.code = 1603;
                self.error = Some(32);
                self.stage = "InstallFiles".into();
                for (ts, line, tone) in [
                    (
                        "[00:01]",
                        "──── 安装 Easytier++ 0.2.0-beta.5 ────",
                        LogTone::Dim,
                    ),
                    (
                        "[00:02]",
                        "CostFinalize — 所需空间 68.4 MB",
                        LogTone::Normal,
                    ),
                    (
                        "[00:03]",
                        "InstallFiles — 正在写入 edpp-ui.exe",
                        LogTone::Normal,
                    ),
                    (
                        "[00:04]",
                        "MSI 32 — 目标文件正被另一进程占用",
                        LogTone::Error,
                    ),
                    ("[00:05]", "Result 1603", LogTone::Error),
                ] {
                    self.push_log_entry(ts.into(), line.into(), tone);
                }
            }
            PreviewScenario::InstallDone => {
                self.page = Page::Done;
                self.action = Action::Upgrade;
                self.old = Some(old_id);
                self.details = false;
                self.percent = 100;
                self.code = 0;
                self.launch_checked = true;
                self.push_log_entry(
                    "[00:08]".into(),
                    "Result 0 · 升级完成".into(),
                    LogTone::Success,
                );
            }
            PreviewScenario::RebootDone => {
                self.page = Page::Done;
                self.action = Action::Upgrade;
                self.old = Some(old_id);
                self.details = false;
                self.percent = 100;
                self.code = 3010;
                self.launch_checked = false;
                self.push_log_entry(
                    "[00:09]".into(),
                    "Result 3010 · 需要重启以完成驱动替换".into(),
                    LogTone::Normal,
                );
            }
        }
        self.render();
    }

    fn tick_preview_simulation(&mut self) {
        let Some(pv) = &mut self.preview else {
            return;
        };
        let Some(step) = pv.sim_step else {
            return;
        };
        let next = step + 1;
        pv.sim_step = Some(next);
        match next {
            1 => {
                self.stage = self
                    .t("正在校验安装包签名…", "Verifying package…")
                    .to_owned();
                self.percent = 18;
                self.append("校验内嵌 MSI 完整性 (SHA-256) — 通过");
            }
            4 => {
                self.stage = self
                    .t("正在停止旧版后台服务…", "Stopping legacy service…")
                    .to_owned();
                self.percent = 42;
                self.append("MSI 阶段: StopServices — 正在停止 EasytierPPHost");
            }
            7 => {
                self.stage = self
                    .t("正在检查并清理旧版服务…", "Checking legacy cleanup…")
                    .to_owned();
                self.percent = 68;
                self.append("Action: PrepareService → 调用旧版 edpp-host.exe uninstall");
            }
            10 => {
                self.stage = self
                    .t("正在复制新版本文件…", "Copying new files…")
                    .to_owned();
                self.percent = 88;
                self.append("MSI 阶段: InstallFiles — 写入程序与服务组件");
            }
            13 => {
                if let Some(p) = &mut self.preview {
                    p.sim_step = None;
                }
                self.apply_preview_scenario(PreviewScenario::InstallDone);
                return;
            }
            _ => {
                self.percent = (self.percent + 4).min(96);
            }
        }
        // SAFETY: repaint canvas for progress bar animation.
        unsafe {
            InvalidateRect(self.h, null(), 0);
        }
    }

    fn click(&mut self, id: usize) -> bool {
        match id {
            0 => self.render(),
            PV_PREV if self.is_preview() => {
                if let Some(pv) = &self.preview {
                    self.apply_preview_scenario(pv.scenario.step(-1));
                }
            }
            PV_NEXT | PV_LABEL if self.is_preview() => {
                if let Some(pv) = &self.preview {
                    self.apply_preview_scenario(pv.scenario.step(1));
                }
            }
            PV_THEME if self.is_preview() => {
                self.theme_mode = match self.theme_mode {
                    ThemeMode::System => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::Dark,
                    ThemeMode::Dark => ThemeMode::System,
                };
                self.render();
            }
            PV_LANG if self.is_preview() => {
                self.zh = !self.zh;
                if let Some(pv) = &self.preview {
                    self.apply_preview_scenario(pv.scenario);
                } else {
                    self.render();
                }
            }
            PV_SIM if self.is_preview() => {
                self.apply_preview_scenario(PreviewScenario::Progress);
                self.details = true;
                self.percent = 6;
                if let Some(pv) = &mut self.preview {
                    pv.sim_step = Some(0);
                }
                self.render();
            }
            LAUNCH => {
                self.launch_checked = !self.launch_checked;
                // SAFETY: repaint owner-drawn checkbox.
                unsafe {
                    InvalidateRect(self.c(LAUNCH), null(), 0);
                }
            }
            CLOSE if self.page == Page::Running => {
                if self.is_preview() {
                    if let Some(pv) = &mut self.preview {
                        pv.sim_step = None;
                    }
                    self.apply_preview_scenario(PreviewScenario::FreshInstall);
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
                if self.is_preview() {
                    self.status_override = Some(
                        self.t(
                            "预览模式：已拦截真实重启请求（实际安装将确认后重启）。",
                            "Preview mode: system restart intercepted safely.",
                        )
                        .to_owned(),
                    );
                    self.render();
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
                    self.render();
                }
            }
            MAIN if self.page == Page::Done => {
                if self.is_preview() {
                    self.apply_preview_scenario(PreviewScenario::FreshInstall);
                    return false;
                }
                if self.launch_checked && launch(&self.m).is_err() {
                    self.status_override = Some(
                        self.t(
                            "无法核实启动文件。请从开始菜单打开应用。",
                            "Could not verify the application. Use the Start menu.",
                        )
                        .to_owned(),
                    );
                    self.launch_checked = false;
                    self.render();
                    return false;
                }
                return true;
            }
            MAIN | REMOVE
                if self.page == Page::Welcome
                    || self.page == Page::Failed
                        && (self.is_preview()
                            || (retryable(self.code) && self.commands.is_some())) =>
            {
                if self.is_preview() {
                    self.apply_preview_scenario(PreviewScenario::Progress);
                    self.percent = 8;
                    if let Some(pv) = &mut self.preview {
                        pv.sim_step = Some(0);
                    }
                    self.render();
                    return false;
                }
                if self.page == Page::Welcome {
                    if id == REMOVE {
                        self.action = Action::Remove;
                    }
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
                self.render();
            }
            DETAILS if matches!(self.page, Page::Running | Page::Failed) => {
                self.details = !self.details;
                self.render();
            }
            BOTTOM => {
                self.follow = true;
                let end = send(self.c(LOG), WM_GETTEXTLENGTH, 0, 0);
                send(self.c(LOG), EM_SETSEL, end as _, end);
                send(self.c(LOG), EM_SCROLLCARET, 0, 0);
                self.render();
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
            OPEN if self.is_preview() => {
                self.status_override = Some(
                    self.t(
                        "预览模式：不向系统临时目录写入日志文件。",
                        "Preview mode: no temporary log file written.",
                    )
                    .to_owned(),
                );
                self.render();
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
            LICENSE if self.is_preview() => {
                self.status_override = Some(
                    self.t(
                        "预览模式：不打开外部浏览器链接。",
                        "Preview mode: external browser link intercepted.",
                    )
                    .to_owned(),
                );
                self.render();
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
    run_window(m, zh, registration.ok().flatten(), action, None)
}

/// Launch the standalone dummy UI previewer with zero MSI, UAC, or registry side effects.
pub(super) fn show_preview(m: Manifest, zh: bool) -> Result<u32> {
    let initial = PreviewState {
        scenario: PreviewScenario::CleanupBlocked,
        sim_step: None,
    };
    run_window(m, zh, None, Ok(Action::Upgrade), Some(initial))
}

fn run_window(
    m: Manifest,
    zh: bool,
    old: Option<Identity>,
    action: Result<Action>,
    preview: Option<PreviewState>,
) -> Result<u32> {
    // SAFETY: initialized controls live until DestroyWindow; pump handles messages on this thread only.
    unsafe {
        InitCommonControls();
        require(!LoadLibraryW(wide("Msftedit.dll").as_ptr()).is_null())?;
        let instance = GetModuleHandleW(null());
        let class = wide(if preview.is_some() {
            "MsiSetupPreviewWindow"
        } else {
            "MsiSetupWindow"
        });
        let icon = LoadIconW(instance, 1usize as _);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hIcon: icon,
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
            500,
            400,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        require(!h.is_null())?;

        for id in [
            PV_PREV, PV_LABEL, PV_NEXT, PV_THEME, PV_LANG, PV_SIM, LICENSE, LAUNCH, DETAILS,
            BOTTOM, LOG, COPY, OPEN, REMOVE, CLOSE, RESTART, MAIN,
        ] {
            let (name, style) = match id {
                LOG => (
                    "RICHEDIT50W",
                    WS_VSCROLL | WS_TABSTOP | (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32,
                ),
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
            if id != LOG {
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
        let is_preview = preview.is_some();
        let mut w = Window {
            start: std::time::Instant::now(),
            h,
            icon,
            m: Arc::new(m),
            zh,
            old,
            action: action.unwrap_or(Action::Install),
            page: if action.is_err() {
                Page::Failed
            } else {
                Page::Welcome
            },
            code: action.err().unwrap_or(1602),
            percent: 0,
            commands: None,
            updates: None,
            details: action.is_err(),
            allowed: false,
            launch_checked: true,
            copied: false,
            entries: vec![],
            log_raw: String::new(),
            summary: Summary::default(),
            stage: String::new(),
            error: None,
            fonts: None,
            palette: initial_palette,
            theme_mode: ThemeMode::System,
            dpi: 96,
            denied: false,
            follow: true,
            status_override: None,
            animation: None,
            shimmer_tick: 0,
            preview,
        };

        SetWindowLongPtrW(h, GWLP_USERDATA, (&mut w as *mut Window) as isize);
        if is_preview {
            w.apply_preview_scenario(PreviewScenario::CleanupBlocked);
        } else {
            w.render();
        }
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
                    if w.is_preview() {
                        w.tick_preview_simulation();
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
                    } else {
                        if delta > 0 && w.follow {
                            w.follow = false;
                            w.render();
                        }
                        send(w.c(LOG), WM_MOUSEWHEEL, msg.wParam, msg.lParam);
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
    fn preview_scenario_cycles_both_directions() {
        let first = PreviewScenario::FreshInstall;
        assert_eq!(first.step(-1), PreviewScenario::RebootDone);
        assert_eq!(PreviewScenario::RebootDone.step(1), first);
        assert_eq!(PreviewScenario::ALL.len(), 8);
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
        assert_eq!(classify_tone("  related open: record 0005"), LogTone::Dim);
        assert_eq!(classify_tone("CostFinalize"), LogTone::Normal);
    }
}
