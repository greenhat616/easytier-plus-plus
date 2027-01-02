//! AI Agents page (shared by Professional mode's footer navigation item and
//! Simple mode's Settings sub-page).
//!
//! All CLI PATH inspection and skill linking is delegated to the bundled
//! `edpp-ctl` binary running with the current user's rights (never elevated,
//! never opening a console window on Windows). Tests inject a fake
//! [`AgentsBackend`] so no child processes are spawned.

use std::{path::PathBuf, process::Command, rc::Rc, sync::Arc};

use etd_contract::HostMode;
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, TestSupportExt as _,
    component::{ActiveTheme as _, Size, button::ButtonVariant},
    div, px,
};
use serde::Deserialize;

use crate::{
    i18n::t,
    kit::{
        controls::{settings_card, settings_card_text, settings_expander, settings_section},
        dialogs::{DialogButtons, DialogResult, content_dialog},
        feedback::{Status, copy_button, status_badge},
        ui::{BtnStyle, FluentInfoBar, InfoSeverity, action_button, progress_ring},
    },
    shell::MainView,
    theme,
};

/// One supported AI agent skill directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentKind {
    Claude,
    Codex,
    Agents,
}

impl AgentKind {
    pub fn cli_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agents => "agents",
        }
    }

    pub fn from_cli_name(name: &str) -> Option<Self> {
        match name {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "agents" => Some(Self::Agents),
            _ => None,
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Agents => t!("agents.universal_dir"),
        }
    }

    fn short_dir_hint(self) -> &'static str {
        match self {
            Self::Claude => "~/.claude/skills",
            Self::Codex => "~/.codex/skills",
            Self::Agents => "~/.agents/skills",
        }
    }

    fn icon_path(self) -> &'static str {
        match self {
            Self::Claude => "fluent/bot.svg",
            Self::Codex => "fluent/developer-board.svg",
            Self::Agents => "fluent/folder.svg",
        }
    }
}

/// The 7 skill slot states reported by `edpp-ctl --json skill status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSkillState {
    NotInstalled,
    Linked,
    CopyCurrent,
    CopyOutdated,
    BrokenLink,
    ForeignLink,
    ConflictDir,
}

impl AgentSkillState {
    fn from_cli_name(name: &str) -> Option<Self> {
        match name {
            "not_installed" => Some(Self::NotInstalled),
            "linked" => Some(Self::Linked),
            "copy_current" => Some(Self::CopyCurrent),
            "copy_outdated" => Some(Self::CopyOutdated),
            "broken_link" => Some(Self::BrokenLink),
            "foreign_link" => Some(Self::ForeignLink),
            "conflict_dir" => Some(Self::ConflictDir),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEntry {
    pub agent: AgentKind,
    pub skills_dir: String,
    pub link_path: String,
    pub state: AgentSkillState,
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliPathInfo {
    pub on_path: bool,
    pub executable: String,
    pub install_dir: String,
    pub resolved: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentsSnapshot {
    pub cli: CliPathInfo,
    pub source: String,
    pub agents: Vec<AgentEntry>,
}

/// Live UI state stored on [`crate::model::UiModel`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentsUiState {
    pub loading: bool,
    pub snapshot: Option<AgentsSnapshot>,
    pub load_error: Option<String>,
    pub busy_agent: Option<AgentKind>,
    pub action_error: Option<(AgentKind, String)>,
}

/// Confirmation state when replacing a link that currently points elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForeignLinkConfirm {
    pub agent: AgentKind,
    pub link_path: String,
    pub target: String,
}

/// Blocking backend executed on GPUI's background executor.
pub trait AgentsBackend: Send + Sync {
    fn load(&self) -> Result<AgentsSnapshot, String>;
    fn install(&self, agent: AgentKind, force: bool) -> Result<AgentsSnapshot, String>;
}

/// Safe default backend for tests that do not test the AI Agents page.
pub struct IdleAgentsBackend;

impl AgentsBackend for IdleAgentsBackend {
    fn load(&self) -> Result<AgentsSnapshot, String> {
        Err("edpp-ctl status is not configured in this test".into())
    }

    fn install(&self, _: AgentKind, _: bool) -> Result<AgentsSnapshot, String> {
        Err("edpp-ctl install is not configured in this test".into())
    }
}

/// Production backend invoking the bundled `edpp-ctl` executable.
pub struct CtlAgentsBackend;

#[derive(Deserialize)]
struct InstallCheckJson {
    on_path: bool,
    executable: String,
    install_dir: String,
    resolved: Option<String>,
}

#[derive(Deserialize)]
struct SkillStatusJson {
    source: String,
    agents: Vec<SkillAgentJson>,
}

#[derive(Deserialize)]
struct SkillAgentJson {
    agent: String,
    skills_dir: String,
    link_path: String,
    state: String,
    target: Option<String>,
}

#[derive(Deserialize)]
struct ErrorEnvelopeJson {
    error: ErrorBodyJson,
}

#[derive(Deserialize)]
struct ErrorBodyJson {
    message: String,
}

fn find_bundled_ctl() -> Result<PathBuf, String> {
    let bin_name = if cfg!(windows) {
        "edpp-ctl.exe"
    } else {
        "edpp-ctl"
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join(bin_name);
        if beside.is_file() {
            return Ok(beside);
        }
    }
    #[cfg(unix)]
    {
        let system = PathBuf::from("/usr/bin/edpp-ctl");
        if system.is_file() {
            return Ok(system);
        }
    }
    Err(format!(
        "bundled `{bin_name}` was not found next to the application executable"
    ))
}

fn run_ctl_json(args: &[&str]) -> Result<Vec<u8>, String> {
    let ctl = find_bundled_ctl()?;
    let mut command = Command::new(&ctl);
    command.arg("--json").args(args);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
    let output = command
        .output()
        .map_err(|error| format!("cannot run {}: {error}", ctl.display()))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    if let Ok(envelope) = serde_json::from_slice::<ErrorEnvelopeJson>(&output.stderr) {
        return Err(envelope.error.message);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if !stderr.is_empty() {
        Err(stderr)
    } else {
        Err(format!("edpp-ctl exited with {}", output.status))
    }
}

fn parse_snapshot(check_bytes: &[u8], status_bytes: &[u8]) -> Result<AgentsSnapshot, String> {
    let check: InstallCheckJson = serde_json::from_slice(check_bytes)
        .map_err(|error| format!("invalid install --check JSON: {error}"))?;
    let status: SkillStatusJson = serde_json::from_slice(status_bytes)
        .map_err(|error| format!("invalid skill status JSON: {error}"))?;
    let mut agents = Vec::with_capacity(status.agents.len());
    for item in status.agents {
        let Some(agent) = AgentKind::from_cli_name(&item.agent) else {
            continue;
        };
        let state = AgentSkillState::from_cli_name(&item.state)
            .ok_or_else(|| format!("unknown skill state {:?}", item.state))?;
        agents.push(AgentEntry {
            agent,
            skills_dir: item.skills_dir,
            link_path: item.link_path,
            state,
            target: item.target,
        });
    }
    Ok(AgentsSnapshot {
        cli: CliPathInfo {
            on_path: check.on_path,
            executable: check.executable,
            install_dir: check.install_dir,
            resolved: check.resolved,
        },
        source: status.source,
        agents,
    })
}

impl AgentsBackend for CtlAgentsBackend {
    fn load(&self) -> Result<AgentsSnapshot, String> {
        let check = run_ctl_json(&["install", "--check"])?;
        let status = run_ctl_json(&["skill", "status"])?;
        parse_snapshot(&check, &status)
    }

    fn install(&self, agent: AgentKind, force: bool) -> Result<AgentsSnapshot, String> {
        let mut args = vec!["skill", "install", "--agent", agent.cli_name()];
        if force {
            args.push("--force");
        }
        let _ = run_ctl_json(&args)?;
        self.load()
    }
}

/// True when `path` looks like a Windows directory path (e.g. `C:\Program Files\...`).
fn is_windows_path(path: &str) -> bool {
    cfg!(windows) || path.contains('\\') || path.as_bytes().get(1) == Some(&b':')
}

/// Single-line PowerShell command that appends `install_dir` to the current
/// user's persistent `PATH` without duplicating an existing entry.
pub(crate) fn powershell_add_path_command(install_dir: &str) -> String {
    let escaped = install_dir.replace('\'', "''");
    format!(
        "$d = '{escaped}'; $p = [Environment]::GetEnvironmentVariable('Path', 'User'); \
         if (($p -split ';') -notcontains $d) {{ \
         [Environment]::SetEnvironmentVariable('Path', $(if ($p) {{ \"$p;$d\" }} else {{ $d }}), 'User') }}"
    )
}

fn unix_export_path_command(install_dir: &str) -> String {
    let escaped = install_dir.replace('\'', "'\\''");
    format!("export PATH='{escaped}':\"$PATH\"")
}

fn active_host_mode(view: &MainView, cx: &App) -> HostMode {
    let store = &view.controller.model.read(cx).store;
    store
        .negotiated
        .as_ref()
        .map(|n| n.host_mode)
        .unwrap_or(HostMode::Service)
}

fn test_command_for(mode: HostMode) -> &'static str {
    match mode {
        HostMode::User => "edpp-ctl --host user status",
        HostMode::ElevatedSession => "edpp-ctl --host elevated-session status",
        _ => "edpp-ctl status",
    }
}

/// A monospace read-only command/prompt line with a trailing [`copy_button`].
#[inline(never)]
fn copyable_code_row(
    id: &'static str,
    copy_id: &'static str,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    code: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let title: SharedString = title.into();
    let code: SharedString = code.into();
    let fg = cx.theme().foreground;
    let secondary = theme::text_secondary(cx);
    let mut block = div()
        .id(id)
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .text_color(fg)
                        .child(title),
                )
                .children(description.map(|desc| {
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(secondary)
                        .child(desc)
                })),
        );
    let code_box = div()
        .w_full()
        .min_w_0()
        .px(px(12.))
        .py(px(8.))
        .rounded(px(4.))
        .border_1()
        .border_color(theme::card_stroke(cx))
        .bg(theme::card_fill(cx))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(fg)
                .child(code.clone()),
        )
        .child(div().flex_shrink_0().child(copy_button(
            copy_id,
            t!("agents.copy"),
            t!("agents.copied"),
            code,
        )));
    block = block.child(code_box);
    block.into_any_element()
}

#[inline(never)]
fn cli_section(view: &MainView, host_mode: HostMode, cx: &mut Context<MainView>) -> AnyElement {
    let agents = &view.controller.model.read(cx).agents;
    let loading = agents.loading && agents.snapshot.is_none();
    let (description, trailing, expanded, items): (
        SharedString,
        AnyElement,
        bool,
        Vec<AnyElement>,
    ) = if loading {
        (
            SharedString::from(t!("agents.loading")),
            progress_ring("agents-cli-loading", t!("control.working"), Size::Small),
            false,
            Vec::new(),
        )
    } else if let Some(snapshot) = &agents.snapshot {
        let on_path = snapshot.cli.on_path;
        let display = snapshot
            .cli
            .resolved
            .as_deref()
            .unwrap_or(&snapshot.cli.executable);
        let desc = if on_path {
            SharedString::from(t!("agents.cli_on_path_desc", path = display))
        } else {
            SharedString::from(t!(
                "agents.cli_not_on_path_desc",
                path = snapshot.cli.executable
            ))
        };
        let badge = if on_path {
            status_badge(
                "agents-cli-status",
                Status::Success,
                t!("agents.cli_on_path"),
                cx,
            )
        } else {
            status_badge(
                "agents-cli-status",
                Status::Caution,
                t!("agents.cli_not_on_path"),
                cx,
            )
        };
        let expanded = view.agents_cli_expanded.unwrap_or(!on_path);
        let mut rows = Vec::new();
        if is_windows_path(&snapshot.cli.install_dir) {
            rows.push(copyable_code_row(
                "agents-path-system",
                "agents-copy-install-dir",
                t!("agents.path_system_title"),
                Some(SharedString::from(t!("agents.path_system_steps"))),
                snapshot.cli.install_dir.clone(),
                cx,
            ));
            rows.push(copyable_code_row(
                "agents-path-powershell",
                "agents-copy-powershell",
                t!("agents.path_powershell_title"),
                Some(SharedString::from(t!("agents.path_powershell_desc"))),
                powershell_add_path_command(&snapshot.cli.install_dir),
                cx,
            ));
        } else if !on_path {
            rows.push(copyable_code_row(
                "agents-path-unix",
                "agents-copy-unix-path",
                t!("agents.path_unix_title"),
                Some(SharedString::from(t!("agents.path_unix_desc"))),
                unix_export_path_command(&snapshot.cli.install_dir),
                cx,
            ));
        }
        rows.push(copyable_code_row(
            "agents-path-try",
            "agents-copy-test-cmd",
            t!("agents.path_try_title"),
            None,
            test_command_for(host_mode),
            cx,
        ));
        (desc, badge, expanded, rows)
    } else {
        let retry = action_button(
            "agents-cli-retry",
            t!("host.retry"),
            BtnStyle::new(ButtonVariant::Default, Size::Small),
            cx.listener(|this, _, _, cx| this.controller.refresh_agents(cx)),
        );
        (
            SharedString::from(t!("agents.cli_error_desc")),
            retry,
            false,
            Vec::new(),
        )
    };

    let has_items = !items.is_empty();
    let on_toggle = Rc::new(cx.listener(move |this, _, _, cx| {
        if !has_items {
            return;
        }
        this.agents_cli_expanded = Some(!expanded);
        cx.notify();
    }));

    settings_expander(
        "agents-cli-card",
        Some("fluent/developer-board.svg"),
        t!("agents.cli_title"),
        Some(description),
        Some(trailing),
        has_items && expanded,
        on_toggle,
        items,
        cx,
    )
}

#[inline(never)]
fn host_target_bar(host_mode: HostMode, cx: &App) -> AnyElement {
    let (severity, message) = match host_mode {
        HostMode::User => (
            InfoSeverity::Warning,
            t!("agents.host_user_warn", flag = "--host user"),
        ),
        HostMode::ElevatedSession => (
            InfoSeverity::Warning,
            t!(
                "agents.host_elevated_warn",
                flag = "--host elevated-session"
            ),
        ),
        _ => (
            InfoSeverity::Informational,
            t!("agents.host_service_info", flag = "--host service"),
        ),
    };
    FluentInfoBar::new("agents-host-target", severity, message)
        .status()
        .render(cx)
}

#[inline(never)]
fn agent_row(
    entry: &AgentEntry,
    busy: Option<AgentKind>,
    cx: &mut Context<MainView>,
) -> AnyElement {
    let agent = entry.agent;
    let id = SharedString::from(format!("agents-row-{}", agent.cli_name()));
    let is_busy = busy == Some(agent);
    let any_busy = busy.is_some();

    let description: SharedString = match entry.state {
        AgentSkillState::NotInstalled => {
            t!("agents.state_not_installed", dir = agent.short_dir_hint()).into()
        }
        AgentSkillState::Linked => t!("agents.state_linked").into(),
        AgentSkillState::CopyCurrent => t!("agents.state_copy_current").into(),
        AgentSkillState::CopyOutdated => t!("agents.state_copy_outdated").into(),
        AgentSkillState::BrokenLink => t!("agents.state_broken_link").into(),
        AgentSkillState::ForeignLink => {
            let target = entry.target.as_deref().unwrap_or("—");
            t!("agents.state_foreign_link", target = target).into()
        }
        AgentSkillState::ConflictDir => {
            t!("agents.state_conflict_dir", path = entry.link_path).into()
        }
    };

    let trailing: Option<AnyElement> = if is_busy {
        Some(progress_ring(
            SharedString::from(format!("agents-busy-{}", agent.cli_name())),
            t!("control.working"),
            Size::Small,
        ))
    } else {
        match entry.state {
            AgentSkillState::NotInstalled => Some(action_button(
                SharedString::from(format!("agents-action-{}", agent.cli_name())),
                t!("agents.action_install"),
                BtnStyle::new(ButtonVariant::Primary, Size::Small).disabled(any_busy),
                cx.listener(move |this, _, _, cx| {
                    this.controller.install_agent_skill(agent, false, cx);
                }),
            )),
            AgentSkillState::Linked | AgentSkillState::CopyCurrent => Some(status_badge(
                SharedString::from(format!("agents-installed-{}", agent.cli_name())),
                Status::Success,
                t!("agents.badge_installed"),
                cx,
            )),
            AgentSkillState::CopyOutdated => Some(action_button(
                SharedString::from(format!("agents-action-{}", agent.cli_name())),
                t!("agents.action_refresh"),
                BtnStyle::new(ButtonVariant::Default, Size::Small).disabled(any_busy),
                cx.listener(move |this, _, _, cx| {
                    this.controller.install_agent_skill(agent, false, cx);
                }),
            )),
            AgentSkillState::BrokenLink => Some(action_button(
                SharedString::from(format!("agents-action-{}", agent.cli_name())),
                t!("agents.action_repair"),
                BtnStyle::new(ButtonVariant::Default, Size::Small).disabled(any_busy),
                cx.listener(move |this, _, _, cx| {
                    this.controller.install_agent_skill(agent, false, cx);
                }),
            )),
            AgentSkillState::ForeignLink => {
                let link_path = entry.link_path.clone();
                let target = entry.target.clone().unwrap_or_default();
                Some(action_button(
                    SharedString::from(format!("agents-action-{}", agent.cli_name())),
                    t!("agents.action_repair"),
                    BtnStyle::new(ButtonVariant::Default, Size::Small).disabled(any_busy),
                    cx.listener(move |this, _, _, cx| {
                        this.agents_confirm_replace = Some(ForeignLinkConfirm {
                            agent,
                            link_path: link_path.clone(),
                            target: target.clone(),
                        });
                        cx.notify();
                    }),
                ))
            }
            AgentSkillState::ConflictDir => Some(status_badge(
                SharedString::from(format!("agents-conflict-{}", agent.cli_name())),
                Status::Caution,
                t!("agents.badge_conflict"),
                cx,
            )),
        }
    };

    settings_card_text(
        id,
        Some(agent.icon_path()),
        agent.display_name(),
        Some(description),
        trailing,
        None,
        cx,
    )
}

#[inline(never)]
fn other_agents_card(source: &str, cx: &App) -> AnyElement {
    let prompt = t!("agents.other_prompt", path = source);
    let stroke = theme::card_stroke(cx);
    let fg = cx.theme().foreground;
    div()
        .id("agents-other-card")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .p(px(16.))
                .rounded_t(px(4.))
                .border_1()
                .border_color(stroke)
                .bg(theme::card_fill(cx))
                .flex()
                .flex_row()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(20.))
                                .text_color(fg)
                                .child(t!("agents.other_title")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(theme::text_secondary(cx))
                                .child(t!("agents.other_desc")),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .px(px(16.))
                .py(px(12.))
                .rounded_b(px(4.))
                .border_1()
                .border_t_0()
                .border_color(stroke)
                .bg(theme::card_fill_secondary(cx))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .id("agents-other-prompt")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(fg)
                        .child(prompt.clone()),
                )
                .child(div().flex_shrink_0().child(copy_button(
                    "agents-copy-prompt",
                    t!("agents.copy"),
                    t!("agents.copied"),
                    prompt,
                ))),
        )
        .into_any_element()
}

/// Shared AI Agents page body (mounted in both Pro mode and Simple mode).
#[inline(never)]
pub(crate) fn render(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let host_mode = active_host_mode(view, cx);
    let agents_state = view.controller.model.read(cx).agents.clone();

    let mut page = div()
        .id("agents-page")
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .text_size(px(14.))
                .line_height(px(20.))
                .text_color(theme::text_secondary(cx))
                .child(t!("agents.subtitle")),
        )
        .child(cli_section(view, host_mode, cx));

    if let Some(error) = &agents_state.load_error {
        let retry = action_button(
            "agents-load-retry",
            t!("host.retry"),
            BtnStyle::new(ButtonVariant::Default, Size::Small),
            cx.listener(|this, _, _, cx| this.controller.refresh_agents(cx)),
        );
        page = page.child(
            FluentInfoBar::new(
                "agents-load-error",
                InfoSeverity::Error,
                t!("agents.load_failed"),
            )
            .details(Some(error.clone()))
            .actions(vec![retry])
            .render(cx),
        );
    }

    page = page.child(host_target_bar(host_mode, cx));

    if let Some((failed_agent, detail)) = &agents_state.action_error {
        page = page.child(
            FluentInfoBar::new(
                "agents-action-error",
                InfoSeverity::Error,
                t!("agents.action_failed", agent = failed_agent.display_name()),
            )
            .details(Some(detail.clone()))
            .render(cx),
        );
    }

    if let Some(snapshot) = &agents_state.snapshot {
        let mut stack = div().flex().flex_col().gap_1();
        for entry in &snapshot.agents {
            stack = stack.child(agent_row(entry, agents_state.busy_agent, cx));
        }
        page = page
            .child(settings_section(
                t!("agents.skills_group"),
                stack.into_any_element(),
                cx,
            ))
            .child(other_agents_card(&snapshot.source, cx));
    }

    page = page.child(settings_card(
        "agents-mcp-card",
        Some("fluent/link.svg"),
        t!("agents.mcp_title"),
        Some(t!("agents.mcp_desc")),
        None,
        None,
        cx,
    ));

    let pending = view.agents_confirm_replace.clone();
    let dialog_body = match &pending {
        Some(confirm) => t!(
            "agents.confirm_replace_body",
            link = confirm.link_path,
            target = confirm.target
        ),
        None => String::new(),
    };
    let weak = cx.entity().downgrade();
    let dialog = content_dialog(
        "agents-replace-confirm",
        pending.is_some(),
        t!("agents.confirm_replace_title"),
        div().child(dialog_body).into_any_element(),
        DialogButtons {
            primary: Some(t!("agents.confirm_replace_button")),
            secondary: None,
            close: t!("UI2-settings.cancel"),
            default: None,
            primary_danger: false,
        },
        Rc::new(move |result, _, cx| {
            let _ = weak.update(cx, |this, cx| {
                let confirmed = this.agents_confirm_replace.take();
                if result == DialogResult::Primary
                    && let Some(confirm) = confirmed
                {
                    this.controller.install_agent_skill(confirm.agent, true, cx);
                }
                cx.notify();
            });
        }),
    );

    page.child(dialog).into_any_element()
}

/// Helper for tests and gallery captures to inject a fake [`AgentsBackend`].
pub fn native_backend() -> Arc<dyn AgentsBackend> {
    Arc::new(CtlAgentsBackend)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_json_snapshot_for_all_seven_states() {
        let check = br#"{
            "on_path": false,
            "executable": "C:\\Program Files\\Easytier++\\edpp-ctl.exe",
            "install_dir": "C:\\Program Files\\Easytier++",
            "resolved": null
        }"#;
        let status = br#"{
            "source": "C:\\Program Files\\Easytier++\\skills\\edpp-ctl",
            "agents": [
                {"agent": "claude", "skills_dir": "C:\\Users\\a\\.claude\\skills", "link_path": "C:\\Users\\a\\.claude\\skills\\edpp-ctl", "state": "linked", "target": "C:\\Program Files\\Easytier++\\skills\\edpp-ctl"},
                {"agent": "codex", "skills_dir": "C:\\Users\\a\\.codex\\skills", "link_path": "C:\\Users\\a\\.codex\\skills\\edpp-ctl", "state": "not_installed", "target": null},
                {"agent": "agents", "skills_dir": "C:\\Users\\a\\.agents\\skills", "link_path": "C:\\Users\\a\\.agents\\skills\\edpp-ctl", "state": "copy_outdated", "target": null}
            ]
        }"#;
        let parsed = parse_snapshot(check, status).unwrap();
        assert!(!parsed.cli.on_path);
        assert_eq!(parsed.cli.install_dir, r"C:\Program Files\Easytier++");
        assert_eq!(parsed.agents.len(), 3);
        assert_eq!(parsed.agents[0].state, AgentSkillState::Linked);
        assert_eq!(parsed.agents[1].state, AgentSkillState::NotInstalled);
        assert_eq!(parsed.agents[2].state, AgentSkillState::CopyOutdated);

        for (raw, expected) in [
            ("not_installed", AgentSkillState::NotInstalled),
            ("linked", AgentSkillState::Linked),
            ("copy_current", AgentSkillState::CopyCurrent),
            ("copy_outdated", AgentSkillState::CopyOutdated),
            ("broken_link", AgentSkillState::BrokenLink),
            ("foreign_link", AgentSkillState::ForeignLink),
            ("conflict_dir", AgentSkillState::ConflictDir),
        ] {
            assert_eq!(AgentSkillState::from_cli_name(raw), Some(expected));
        }
    }

    #[test]
    fn powershell_path_command_escapes_single_quotes() {
        let cmd = powershell_add_path_command(r"C:\Users\O'Neil\Easytier++");
        assert!(cmd.contains(r"'C:\Users\O''Neil\Easytier++'"));
        assert!(cmd.contains("'User'"));
    }
}
