//! Native single-window wizard. All controls are owned by the message thread.
use super::{
    Action, Identity, Manifest, Result, current, elevated, require, select,
    session::{self, Command, Update},
    signer, string, wide,
};
use crate::model::{Event, retryable, success};
use std::{
    cell::Cell,
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::{ApplicationInstallationAndServicing::*, LibraryLoader::*},
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};
use windows_sys::Win32::{
    System::SystemServices::{SS_ICON, SS_NOPREFIX},
    UI::Accessibility::HIGHCONTRASTW,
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
const BAR: usize = 19;
const TITLE: usize = 20;
const BODY: usize = 21;
const STAGE: usize = 22;
const ICON: usize = 23;
const BOTTOM: usize = 24;
const RESTART: usize = 25;
thread_local! {static COLORS:Cell<(HBRUSH,u32,u32)>=const{Cell::new((null_mut(),0,0))};}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: dispatch on owning GUI thread. Post input to avoid reentrant mutation of wizard state.
    unsafe {
        match msg {
            WM_COMMAND if w >> 16 == 0 => {
                PostMessageW(hwnd, CLICK, w & 0xffff, 0);
                0
            }
            WM_CLOSE => {
                PostMessageW(hwnd, CLICK, CLOSE, 0);
                0
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORDLG => {
                let (brush, bg, fg) = COLORS.get();
                if !brush.is_null() {
                    SetBkColor(w as _, bg);
                    SetTextColor(w as _, fg);
                    brush as _
                } else {
                    DefWindowProcW(hwnd, msg, w, l)
                }
            }
            WM_ERASEBKGND => {
                let brush = COLORS.get().0;
                let mut rect = RECT::default();
                GetClientRect(hwnd, &mut rect);
                FillRect(w as _, &rect, brush);
                1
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
#[derive(PartialEq)]
enum Page {
    Welcome,
    Running,
    Failed,
    Done,
}
struct Window {
    start: std::time::Instant,
    h: HWND,
    m: Arc<Manifest>,
    zh: bool,
    old: Option<Identity>,
    action: Action,
    page: Page,
    code: u32,
    commands: Option<Sender<Command>>,
    updates: Option<Receiver<Update>>,
    details: bool,
    allowed: bool,
    log: String,
    summary: crate::diagnostic::Summary,
    stage: String,
    error: Option<u32>,
    fonts: Vec<HFONT>,
    denied: bool,
    follow: bool,
    animation: Option<(std::time::Instant, i32, i32, i32)>,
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
    let n = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), 512)
    };
    require(n > 0 && n < 512)?;
    let exe = PathBuf::from(string(&buf)).join("shutdown.exe");
    let result = std::process::Command::new(exe)
        .creation_flags(0x08000000)
        .args(["/r", "/t", "0"])
        .status()
        .map_err(|_| 5u32)?;
    require(result.success())
}
fn open(h: HWND, path: &str) {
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
    fn title(&self) -> &str {
        match self.action {
            Action::Install => self.t("安装", "Install"),
            Action::Upgrade => self.t("升级", "Upgrade"),
            Action::Repair => self.t("修复", "Repair"),
            Action::Remove => self.t("卸载", "Uninstall"),
        }
    }
    fn message(&self) -> String {
        let b = &self.m.brand;
        match self.page {
            Page::Welcome => {
                let note = if self.denied {
                    self.t(
                        "未授予管理员权限，安装尚未开始。",
                        "Permission declined. Nothing was changed.",
                    )
                } else if self.action == Action::Repair {
                    self.t(
                        "可修复已安装的文件，或卸载程序和服务。",
                        "Repair installed files or remove the program and service.",
                    )
                } else if self.action == Action::Upgrade {
                    self.t(
                        "升级将中断连接。继续操作需要管理员权限。",
                        "Connections will be interrupted. Administrator permission is required.",
                    )
                } else {
                    self.t(
                        "继续操作需要管理员权限。",
                        "Administrator permission is required.",
                    )
                };
                let previous = self
                    .old
                    .as_ref()
                    .map(|i| format!("{} → ", i.version))
                    .unwrap_or_default();
                format!(
                    "{}\r\n\r\n{previous}{}  (x64)\r\n\r\n{note}",
                    b.tagline.get(self.zh),
                    self.m.display
                )
            }
            Page::Running => self
                .t(
                    "请勿关闭电脑。取消后请等待安装程序完成收尾。",
                    "Keep your computer on. Cancellation may take time.",
                )
                .into(),
            Page::Done => match self.code {
                3010 => self
                    .t(
                        "请保存工作并重启系统以完成更改。",
                        "Save your work and restart Windows to finish.",
                    )
                    .into(),
                1641 => self.t("系统正在重新启动。", "Restart initiated.").into(),
                _ => format!("{} {}  {}", self.title(), b.name, self.m.display),
            },
            Page::Failed => self
                .summary
                .message(self.zh, b.blocked.get(self.zh), b.advice.get(self.zh))
                .unwrap_or_else(|| self.failure().into()),
        }
    }
    fn failure(&self) -> &str {
        let reason = match self.code {
            1603 => self.error.unwrap_or(self.code),
            n => n,
        };
        match reason {
            109|1460 => self.t("与安装进程的连接已中断，结果未知。请重新打开安装程序核对状态。","Connection lost. The outcome is unknown. Reopen Setup to check the installed version."),
            1602 => self.t("操作已取消。请核对当前安装状态。","Operation cancelled. Check the installed version."),
            1618 => self.t("另一安装正在进行，请待其结束后重试。","Another installation is running. Retry after it finishes."),
            1610|1638|1605 => self.t("已安装版本与此安装包不匹配，或注册信息冲突。请从系统设置核对版本。","A conflicting installation was found. Check Installed apps."),
            5|1303|1925 => self.t("无法访问安装位置。请让管理员检查权限。","Access denied. Ask an administrator to check permissions."),
            112|1307 => self.t("磁盘空间不足，请释放空间后重试。","Free disk space before retrying."),
            32|25|1306 => self.t("文件被占用，请关闭相关应用后重试。","Close applications using the files and retry."),
            1622 => self.t("无法创建安装日志。请检查可写空间。","Cannot create the installation log. Check available storage."),
            1620|577 => self.t("无法核实安装包或会话身份。请重新打开官方签名安装包。","Could not verify the package or session. Reopen a signed copy from the publisher."),
            _ => self.t("操作未完成。请核对下方失败阶段与错误码，复制脱敏详情交给支持人员。回滚和服务状态尚未核实。","Setup did not finish. Check the stage and code below and share sanitized details with support. Rollback and service state are unconfirmed."),
        }
    }
    fn render(&mut self) {
        let h = self.h;
        let b = &self.m.brand;
        // SAFETY: all HWNDs and fonts are confined to this thread and the parent remains live throughout layout.
        unsafe {
            let dpi = GetDpiForWindow(h);
            let px = |n: i32| n * dpi as i32 / 96;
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
            let dark = i32::from(!contrast && light == 0);
            DwmSetWindowAttribute(h, 20, (&dark as *const i32).cast(), 4);
            DwmSetWindowAttribute(h, 33, (&2i32 as *const i32).cast(), 4);
            let (bg, fg, accent) = if contrast {
                (
                    GetSysColor(COLOR_WINDOW),
                    GetSysColor(COLOR_WINDOWTEXT),
                    GetSysColor(COLOR_HIGHLIGHT),
                )
            } else if dark == 1 {
                (0x202020, 0xffffff, b.dark)
            } else {
                (0xf9f9f9, 0x202020, b.light)
            };
            let theme = wide(if dark == 1 {
                "DarkMode_Explorer"
            } else {
                "Explorer"
            });
            for id in [
                MAIN, CLOSE, REMOVE, DETAILS, COPY, OPEN, LICENSE, LAUNCH, BOTTOM, RESTART,
            ] {
                SetWindowTheme(
                    self.c(id),
                    if contrast { null() } else { theme.as_ptr() },
                    null(),
                );
            }
            let prev = COLORS.replace((CreateSolidBrush(bg), bg, fg));
            if !prev.0.is_null() {
                DeleteObject(prev.0);
            }
            let old = std::mem::take(&mut self.fonts);
            for (face, size, weight) in [
                ("Segoe UI", 14, 400),
                ("Segoe UI", 21, 600),
                ("Consolas", 13, 400),
            ] {
                self.fonts.push(CreateFontW(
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
                    5,
                    0,
                    wide(face).as_ptr(),
                ));
            }
            let extra = if self.details { 160 } else { 0 };
            let mut rect = RECT {
                right: px(480),
                bottom: px(360 + extra),
                ..Default::default()
            };
            AdjustWindowRectExForDpi(&mut rect, GetWindowLongW(h, GWL_STYLE) as _, 0, 0, dpi);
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
            if !contrast
                && animate != 0
                && IsWindowVisible(h) != 0
                && old_height.abs_diff(height) == px(160) as u32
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
            for id in MAIN..=RESTART {
                let c = self.c(id);
                ShowWindow(c, SW_HIDE);
                send(
                    c,
                    WM_SETFONT,
                    self.fonts[match id {
                        TITLE => 1,
                        LOG => 2,
                        _ => 0,
                    }] as _,
                    1,
                );
            }
            for font in old {
                DeleteObject(font);
            }
            let place = |id, x, y, w, height, s: &str| {
                let c = self.c(id);
                if !s.is_empty() {
                    label(c, s)
                }
                MoveWindow(c, px(x), px(y), px(w), px(height), 1);
                ShowWindow(c, SW_SHOW);
            };
            let y = 302 + extra;
            let running = self.page == Page::Running;
            let failed = self.page == Page::Failed;
            let done = self.page == Page::Done;
            let title = match self.page {
                Page::Welcome => self.title(),
                Page::Running => self.t("正在处理", "Working"),
                Page::Failed => self.t("操作未完成", "Setup interrupted"),
                Page::Done => self.t("操作完成", "Finished"),
            };
            place(ICON, 22, 22, 44, 44, "");
            place(TITLE, 80, 28, 385, 40, &format!("{title}   {}", b.name));
            place(
                BODY,
                24,
                80,
                432,
                if running {
                    56
                } else if failed {
                    112
                } else {
                    150
                },
                &self.message(),
            );
            if running || failed {
                place(
                    STAGE,
                    24,
                    if running { 150 } else { 196 },
                    432,
                    26,
                    &format!(
                        "{}  {}",
                        self.stage,
                        if failed {
                            self.code.to_string()
                        } else {
                            String::new()
                        }
                    ),
                );
                if running {
                    place(BAR, 24, 188, 432, 10, "");
                    send(self.c(BAR), PBM_SETBARCOLOR, 0, accent as _);
                }
                place(
                    DETAILS,
                    24,
                    232,
                    158,
                    34,
                    if self.details {
                        self.t("收起详细信息", "Hide details")
                    } else {
                        self.t("显示详细信息", "Show details")
                    },
                );
                if self.details {
                    place(LOG, 24, 276, 432, 164, "");
                    send(self.c(LOG), WM_USER + 67, 0, bg as _);
                    if !self.follow {
                        place(
                            BOTTOM,
                            300,
                            232,
                            156,
                            34,
                            self.t("回到底部", "Jump to latest"),
                        )
                    }
                }
            }
            if (failed || done) && !elevated() {
                place(
                    OPEN,
                    if failed { 152 } else { 24 },
                    y,
                    112,
                    36,
                    self.t("打开脱敏日志", "Open log"),
                )
            }
            if failed {
                place(
                    COPY,
                    12,
                    y,
                    134,
                    36,
                    self.t("脱敏复制详情", "Copy sanitized"),
                )
            }
            if self.page == Page::Welcome {
                if !b.license.is_empty() && !elevated() {
                    place(LICENSE, 24, 232, 156, 34, self.t("软件许可协议", "License"))
                }
                if self.action == Action::Repair {
                    place(REMOVE, 126, y, 108, 36, self.t("卸载", "Uninstall"));
                    send(self.c(REMOVE), BCM_SETSHIELD, 0, 1);
                }
            }
            if done && self.code == 3010 {
                place(RESTART, 182, y, 166, 36, self.t("立即重启", "Restart now"));
            }
            if !done {
                place(
                    CLOSE,
                    if running { 350 } else { 270 },
                    y,
                    if running { 108 } else { 84 },
                    36,
                    if failed {
                        self.t("关闭", "Close")
                    } else {
                        self.t("取消", "Cancel")
                    },
                );
                EnableWindow(self.c(CLOSE), (!running || self.allowed).into());
            }
            let primary = !running && (!failed || self.commands.is_some() && retryable(self.code));
            if primary {
                place(
                    MAIN,
                    360,
                    y,
                    108,
                    36,
                    if done && self.code == 3010 {
                        self.t("稍后重启", "Later")
                    } else if done {
                        self.t("完成", "Finish")
                    } else if failed {
                        self.t("重试", "Retry")
                    } else {
                        self.title()
                    },
                );
                send(
                    self.c(MAIN),
                    BCM_SETSHIELD,
                    0,
                    (self.page == Page::Welcome && !elevated()) as _,
                );
            }
            if done
                && self.code == 0
                && matches!(self.action, Action::Install | Action::Upgrade)
                && !elevated()
                && !b.launch.is_empty()
            {
                place(
                    LAUNCH,
                    24,
                    222,
                    430,
                    36,
                    &format!("{} {}", self.t("立即启动", "Launch"), b.name),
                );
                send(
                    self.c(LAUNCH),
                    BM_SETCHECK,
                    if self.action == Action::Install {
                        b.install_checked
                    } else {
                        b.upgrade_checked
                    } as _,
                    0,
                );
            }
            InvalidateRect(h, null(), 1);
            SetFocus(self.c(if primary {
                MAIN
            } else if running {
                DETAILS
            } else {
                CLOSE
            }));
        }
    }
    fn append(&mut self, line: &str) {
        if self.log.len() > 512 * 1024 && self.log.ends_with("[…]\r\n") {
            return;
        }
        let line = if self.log.len() > 512 * 1024 {
            "[…]"
        } else {
            line
        };
        let now = self.start.elapsed().as_secs();
        let s = format!("[{:02}:{:02}] {line}\r\n", now / 60, now % 60);
        self.log.push_str(&s);
        let log = self.c(LOG);
        // SAFETY: read current selection synchronously. Append plain text only, with a bounded total length.
        {
            let mut a = 0u32;
            let mut b = 0u32;
            send(log, EM_GETSEL, &mut a as *mut _ as _, &mut b as *mut _ as _);
            let top = send(log, EM_GETFIRSTVISIBLELINE, 0, 0);
            send(log, EM_SETREADONLY, 0, 0);
            let end = send(log, WM_GETTEXTLENGTH, 0, 0);
            send(log, EM_SETSEL, end as _, end);
            let fg = COLORS.get().2;
            let mut format = [0u32; 32];
            format[0] = 92;
            format[1] = 0x40000001;
            format[2] = u32::from(line.contains("candidate"));
            format[5] = if format[2] == 1 {
                if fg == 0xffffff { 0x80bfff } else { 0x0020ab }
            } else {
                fg
            };
            send(log, WM_USER + 68, 1, format.as_ptr() as _);
            send(log, EM_REPLACESEL, 0, wide(s).as_ptr() as _);
            send(log, EM_SETREADONLY, 1, 0);
            if self.follow {
                send(log, EM_SCROLLCARET, 0, 0);
            } else {
                send(log, EM_SETSEL, a as _, b as _);
                send(
                    log,
                    EM_LINESCROLL,
                    0,
                    top - send(log, EM_GETFIRSTVISIBLELINE, 0, 0),
                );
            }
        }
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
                self.append(&format!("Session {n}"))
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
                            "InstallFiles" => self.t("正在复制文件", "Copying files"),
                            "RemoveFiles" => self.t("正在移除文件", "Removing files"),
                            "StartServices" => self.t("正在启动服务", "Starting services"),
                            "StopServices" => self.t("正在停止服务", "Stopping services"),
                            "InstallFinalize" => self.t("正在完成更改", "Finalizing changes"),
                            "CostFinalize" => self.t("正在检查磁盘空间", "Checking disk space"),
                            "RemoveExistingProducts" => {
                                self.t("正在移除旧版本", "Removing the previous version")
                            }
                            _ => &s,
                        })
                        .to_owned();
                    label(self.c(STAGE), &self.stage);
                    self.append(&s);
                    return;
                }
                Event::Percent(n) => {
                    send(self.c(BAR), PBM_SETPOS, n as _, 0);
                    label(self.c(STAGE), &format!("{}    {n}%", self.stage));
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
                    self.append(&format!("Result {n}"));
                    if self.details {
                        self.append(&self.message())
                    }
                }
            },
        }
        self.render()
    }
    fn click(&mut self, id: usize) -> bool {
        match id {
            0 => self.render(),
            CLOSE if self.page == Page::Running => {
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
                    label(
                        self.c(BODY),
                        self.t(
                            "无法请求重启，请从开始菜单重启。",
                            "Restart from the Start menu to finish.",
                        ),
                    );
                }
            }
            MAIN if self.page == Page::Done => {
                if send(self.c(LAUNCH), BM_GETCHECK, 0, 0) == 1 && launch(&self.m).is_err() {
                    label(
                        self.c(BODY),
                        self.t(
                            "无法核实启动文件。请从开始菜单打开应用。",
                            "Could not verify the application. Use the Start menu.",
                        ),
                    );
                    send(self.c(LAUNCH), BM_SETCHECK, 0, 0);
                    return false;
                }
                return true;
            }
            MAIN | REMOVE
                if self.page == Page::Welcome
                    || self.page == Page::Failed
                        && retryable(self.code)
                        && self.commands.is_some() =>
            {
                if self.page == Page::Welcome {
                    if id == REMOVE {
                        self.action = Action::Remove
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
                self.summary = Default::default();
                self.error = None;
                self.stage.clear();
                self.follow = true;
                self.code = 1602;
                send(self.c(BAR), PBM_SETPOS, 0, 0);
                self.append(&format!(
                    "──── {} {} {} ────",
                    self.title(),
                    self.m.brand.name,
                    self.m.display
                ));
                self.render()
            }
            DETAILS if matches!(self.page, Page::Running | Page::Failed) => {
                self.details = !self.details;
                self.render()
            }
            BOTTOM => {
                self.follow = true;
                let end = send(self.c(LOG), WM_GETTEXTLENGTH, 0, 0);
                send(self.c(LOG), EM_SETSEL, end as _, end);
                send(self.c(LOG), EM_SCROLLCARET, 0, 0);
                self.render()
            }
            COPY => {
                let log = self.c(LOG);
                send(log, EM_SETSEL, 0, -1);
                send(log, WM_COPY, 0, 0);
                label(self.c(COPY), self.t("已脱敏复制", "Copied"))
            }
            OPEN if !elevated() => {
                if let Ok(n) = super::engine::nonce() {
                    let path = std::env::temp_dir().join(format!("Setup-{n}.txt"));
                    if let Ok(mut f) = OpenOptions::new().write(true).create_new(true).open(&path)
                        && f.write_all(self.log.as_bytes()).is_ok()
                    {
                        drop(f);
                        open(self.h, &path.to_string_lossy());
                    }
                }
            }
            LICENSE if !elevated() => open(self.h, &self.m.brand.license),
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
    // SAFETY: initialized controls live until DestroyWindow. Pump handles messages on this thread only.
    unsafe {
        InitCommonControls();
        require(!LoadLibraryW(wide("Msftedit.dll").as_ptr()).is_null())?;
        let instance = GetModuleHandleW(null());
        let class = wide("MsiSetupWindow");
        let icon = LoadIconW(instance, 1usize as _);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..Default::default()
        };
        require(RegisterClassW(&wc) != 0)?;
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            wide(format!("{} Setup", m.brand.name)).as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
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
            ICON, TITLE, BODY, STAGE, BAR, LICENSE, LAUNCH, DETAILS, BOTTOM, LOG, COPY, OPEN,
            REMOVE, CLOSE, RESTART, MAIN,
        ] {
            let (name, style) = match id {
                ICON => ("Static", SS_ICON),
                TITLE | BODY | STAGE => ("Static", SS_NOPREFIX),
                BAR => ("msctls_progress32", 0),
                LOG => (
                    "RICHEDIT50W",
                    WS_VSCROLL | WS_TABSTOP | (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32,
                ),
                LAUNCH => ("Button", WS_TABSTOP | BS_AUTOCHECKBOX as u32),
                MAIN => ("Button", WS_TABSTOP | BS_DEFPUSHBUTTON as u32),
                _ => ("Button", WS_TABSTOP),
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
        }
        send(control(h, ICON), STM_SETICON, icon as _, 0);
        send(control(h, LOG), WM_USER + 91, 0, 0); // EM_AUTOURLDETECT off
        send(control(h, LOG), EM_SETLIMITTEXT, 600000, 0);
        let mut w = Window {
            start: std::time::Instant::now(),
            h,
            m: Arc::new(m),
            zh,
            old: registration.ok().flatten(),
            action: action.unwrap_or(Action::Install),
            page: if action.is_err() {
                Page::Failed
            } else {
                Page::Welcome
            },
            code: action.err().unwrap_or(1602),
            commands: None,
            updates: None,
            details: action.is_err(),
            allowed: false,
            log: String::new(),
            summary: Default::default(),
            stage: String::new(),
            error: None,
            fonts: vec![],
            denied: false,
            follow: true,
            animation: None,
        };
        w.render();
        ShowWindow(h, SW_SHOW);
        SetTimer(h, 1, 60, None);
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
                    for _ in 0..128 {
                        let Some(u) = w.updates.as_ref().and_then(|rx| rx.try_recv().ok()) else {
                            break;
                        };
                        w.update(u)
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
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL if w.details => {
                    let delta = (msg.wParam >> 16) as i16;
                    if msg.message == WM_MOUSEHWHEEL || msg.wParam & 8 != 0 {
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
        if let Some(tx) = w.commands {
            let _ = tx.send(Command::Close);
        }
        DestroyWindow(h);
        for font in w.fonts {
            DeleteObject(font);
        }
        DeleteObject(COLORS.get().0);
        Ok(w.code)
    }
}
