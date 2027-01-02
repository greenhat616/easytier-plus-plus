//! Service status, confirmed uninstallation and the maintenance links.
use crate::{
    i18n::t,
    kit::{
        controls::{settings_card, settings_card_surface},
        dialogs::{DialogButtons, DialogResult, content_dialog},
        feedback::{Status, copy_button, status_badge},
        progress::loading_state,
        ui::{BtnStyle, FluentInfoBar, InfoSeverity, action_button},
    },
    model::{InstallStatus, SettingsPage, UiModel},
    shell::{MainView, platform::DesktopFeature},
};
use etd_app::{HostLink, ui_prefs::UiMode};
use etd_contract::HostMode;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement as _, Styled as _,
    component::{Size, button::ButtonVariant},
    div,
};
use std::rc::Rc;

fn service_status(m: &UiModel) -> (Status, &'static str) {
    if matches!(m.uninstall_status, Some(InstallStatus::Succeeded)) {
        (Status::Neutral, t!("UI2-settings.service_absent"))
    } else if m.store.link == HostLink::Connected
        && m.store.unverified_host.is_none()
        && m.store
            .negotiated
            .as_ref()
            .is_some_and(|n| n.host_mode == HostMode::Service)
    {
        (Status::Success, t!("UI2-settings.service_running"))
    } else if m.service_installed {
        (Status::Informational, t!("UI2-settings.service_installed"))
    } else {
        (Status::Neutral, t!("UI2-settings.service_absent"))
    }
}

#[inline(never)]
pub(super) fn overview(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let m = view.controller.model.read(cx);
    let simple = m.mode == Some(UiMode::Simple);
    let service = settings_card(
        "settings-service",
        None,
        t!("host.system_service"),
        Some(service_status(m).1),
        None,
        simple.then(|| {
            Rc::new(cx.listener(|this, _, _, cx| {
                this.controller.settings_page(SettingsPage::Service, cx)
            })) as crate::kit::controls::Handler
        }),
        cx,
    );
    let count = etd_app::pro::vm::cleanup_count(&m.store);
    let cleanup = (simple && count > 0).then(|| {
        settings_card(
            "settings-cleanup",
            None,
            t!("UI2-settings.cleanup_count", count = count),
            Some(t!("UI2-settings.cleanup_hint")),
            None,
            Some(Rc::new(cx.listener(|this, _, _, cx| {
                this.controller.settings_page(SettingsPage::Cleanup, cx)
            }))),
            cx,
        )
    });
    let logs = view
        .controller
        .desktop_supports(DesktopFeature::RevealFolder);
    let open = action_button(
        "settings-open-logs",
        t!("UI2-settings.open"),
        BtnStyle::new(ButtonVariant::Default, Size::Small)
            .disabled(!logs || m.settings_platform_busy),
        cx.listener(|this, _, _, cx| this.controller.reveal_logs(cx)),
    );
    let log_card = settings_card(
        "settings-logs-card",
        None,
        t!("UI2-settings.open_logs"),
        (!logs).then(|| {
            view.controller
                .desktop_unavailable_hint(DesktopFeature::RevealFolder)
        }),
        Some(open),
        None,
        cx,
    );
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(service)
        .children(cleanup)
        .children(simple.then_some(log_card))
        .into_any_element()
}

#[inline(never)]
pub(crate) fn render(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let m = view.controller.model.read(cx);
    let installing = matches!(m.install_status, Some(InstallStatus::InProgress));
    let removing = matches!(m.uninstall_status, Some(InstallStatus::InProgress));
    let disabled = installing || removing || m.settings_read_only();
    let packaged = view.controller.package_manages_service();
    let (status, text) = service_status(m);
    let badge = status_badge("settings-service-status", status, text, cx);
    let mut uninstall_dialog = None;
    let action = if !packaged && !m.settings_service_installed() {
        Some(action_button(
            "settings-install-service",
            t!("UI2-settings.install_service"),
            BtnStyle::new(ButtonVariant::Primary, Size::Small).disabled(disabled),
            cx.listener(|this, _, _, cx| this.controller.request_service_install(cx)),
        ))
    } else if !packaged {
        let weak = cx.entity().downgrade();
        uninstall_dialog = Some(content_dialog(
            "settings-uninstall-dialog",
            m.confirm_service_uninstall,
            t!("UI2-settings.uninstall_service"),
            div()
                .whitespace_normal()
                .child(t!("UI2-settings.uninstall_confirm"))
                .into_any_element(),
            DialogButtons {
                primary: (!disabled).then(|| t!("UI2-settings.uninstall_service")),
                secondary: None,
                close: t!("UI2-settings.cancel"),
                default: None,
                primary_danger: true,
            },
            std::rc::Rc::new(move |result, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if result == DialogResult::Primary {
                        this.controller.request_service_uninstall(cx);
                    } else {
                        this.controller.confirm_service_removal(false, cx);
                    }
                });
            }),
        ));
        Some(action_button(
            "settings-uninstall-service",
            t!("UI2-settings.uninstall_service"),
            BtnStyle::new(ButtonVariant::Default, Size::Small).disabled(disabled),
            cx.listener(|this, _, _, cx| this.controller.confirm_service_removal(true, cx)),
        ))
    } else {
        None
    };
    let service_card = settings_card_surface(
        "settings-service-action-card",
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(t!("host.system_service"))
                    .child(badge),
            )
            .children(action)
            .into_any_element(),
        cx,
    );
    let mut body = div().flex().flex_col().gap_2().child(service_card);
    if installing || removing {
        let label = if removing {
            t!("UI2-settings.uninstalling")
        } else {
            t!("UI2-settings.installing")
        };
        body = body.child(loading_state("settings-service-progress", label, cx));
    }
    for (id, status, success) in [
        (
            "settings-install-result",
            &m.install_status,
            t!("UI2-settings.install_success"),
        ),
        (
            "settings-uninstall-result",
            &m.uninstall_status,
            t!("UI2-settings.uninstall_success"),
        ),
    ] {
        match status {
            Some(InstallStatus::Succeeded) => {
                body = body.child(FluentInfoBar::new(id, InfoSeverity::Success, success).render(cx))
            }
            Some(InstallStatus::Failed(error)) => {
                body = body.child(
                    FluentInfoBar::new(id, InfoSeverity::Error, error.summary.clone())
                        .details(error.details.clone())
                        .render(cx),
                )
            }
            _ => {}
        }
    }
    body.children(uninstall_dialog)
        .child(package_actions(packaged, disabled, cx))
        .into_any_element()
}

#[inline(never)]
fn package_actions(packaged: bool, disabled: bool, cx: &mut Context<MainView>) -> AnyElement {
    let download = action_button(
        "settings-service-package-download",
        t!("UI2-settings.package_download"),
        BtnStyle::new(ButtonVariant::Default, Size::Small).disabled(disabled),
        cx.listener(|this, _, _, cx| this.controller.open_service_packages(cx)),
    );
    let remove = (cfg!(windows) && packaged).then(|| {
        action_button(
            "settings-service-package-remove",
            t!("UI2-settings.package_open_installed_apps"),
            BtnStyle::new(ButtonVariant::Default, Size::Small).disabled(disabled),
            cx.listener(|_, _, _, cx| cx.open_url("ms-settings:appsfeatures")),
        )
    });
    let note = if packaged {
        if cfg!(windows) {
            t!("UI2-settings.package_managed_windows")
        } else if cfg!(target_os = "macos") {
            t!("UI2-settings.package_managed_macos")
        } else {
            t!("UI2-settings.package_managed")
        }
    } else {
        t!("UI2-settings.package_replaces_old_service")
    };
    let mut body = div().flex().flex_col().gap_2().child(
        FluentInfoBar::new(
            "settings-service-package",
            InfoSeverity::Informational,
            note,
        )
        .actions(std::iter::once(download).chain(remove))
        .render(cx),
    );
    if packaged && let Some(command) = bundled_cli_command() {
        body = body.child(settings_card(
            "settings-service-bundled-cli",
            None,
            t!("UI2-settings.package_cli"),
            Some(t!("UI2-settings.package_cli_hint")),
            Some(copy_button(
                "settings-service-copy-cli",
                t!("UI2-settings.package_cli_copy"),
                t!("UI2-settings.package_cli_copied"),
                command,
            )),
            None,
            cx,
        ));
    }
    body.into_any_element()
}

fn bundled_cli_command() -> Option<String> {
    let binary = etd_sysfx_os::service::packaged_host_dir()
        .ok()?
        .join(format!("edpp-ctl{}", std::env::consts::EXE_SUFFIX));
    if !binary.is_file() {
        return None;
    }
    // Use a fully qualified package path so an older CLI earlier on PATH
    // cannot take the command. The Windows example is for PowerShell.
    let prefix = if cfg!(windows) { "& " } else { "" };
    Some(format!(
        "{prefix}\"{}\" --host service apply -f network.json --instance network-id --start",
        binary.display()
    ))
}
