//! S4 settings overview; leaf pages own the controls of each group.
use super::{settings_appearance, settings_connection, settings_identity, settings_service};
use crate::{
    i18n::t,
    kit::{
        controls::{settings_card, settings_card_surface},
        description::description_list,
        ui::{FluentInfoBar, InfoSeverity},
    },
    model::SettingsPage,
    shell::MainView,
};
use etd_app::{HostLink, StateStore, SyncState, ui_prefs::UiMode};
use gpui_kit::{AnyElement, Context, IntoElement, ParentElement as _, Styled as _, div};
use std::rc::Rc;

pub(super) fn title(page: SettingsPage) -> &'static str {
    match page {
        SettingsPage::Root => t!("UI2-settings.settings"),
        SettingsPage::Agents => t!("agents.nav_title"),
        SettingsPage::Name => t!("UI2-settings.my_name"),
        SettingsPage::Servers => t!("UI2-settings.servers"),
        SettingsPage::Service => t!("host.system_service"),
        SettingsPage::Cleanup => t!("UI2-settings.cleanup"),
    }
}

pub(crate) fn group(title: &'static str, content: AnyElement, cx: &gpui_kit::App) -> AnyElement {
    crate::kit::controls::settings_section(title, content, cx)
}

/// The host's default can change, so never present a cached value as current
/// when the session is disconnected, unverified or not yet synchronised.
fn default_core(store: &StateStore) -> &str {
    if store.link == HostLink::Connected
        && store.sync == SyncState::Synced
        && store.unverified_host.is_none()
        && !store.session_host_exited
        && !store.default_core_version.is_empty()
    {
        &store.default_core_version
    } else {
        "—"
    }
}

#[inline(never)]
pub(crate) fn about(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let store = &view.controller.model.read(cx).store;
    let time = env!("ETD_UI_BUILD_SECONDS")
        .parse()
        .ok()
        .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
        .map(|stamp| stamp.strftime("%F %T UTC").to_string())
        .unwrap_or_else(|| "—".into());
    let commit = env!("ETD_UI_COMMIT");
    let fields = [
        (
            t!("UI2-settings.app_version"),
            concat!("Easytier++ ", env!("ETD_UI_VERSION")),
        ),
        (
            t!("UI2-settings.git_commit"),
            if commit.is_empty() { "—" } else { commit },
        ),
        (t!("UI2-settings.build_time"), time.as_str()),
        (t!("UI2-settings.build_target"), env!("ETD_UI_TARGET")),
        (t!("UI3-admin.settings.default_core"), default_core(store)),
    ];
    group(
        t!("UI2-settings.about"),
        settings_card_surface(
            "settings-about-card",
            description_list(
                "settings-about-build",
                fields
                    .into_iter()
                    .map(|(label, value)| (label.into(), value.to_owned().into())),
                cx,
            ),
            cx,
        ),
        cx,
    )
}

#[inline(never)]
pub(crate) fn render(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let simple = view.controller.model.read(cx).mode == Some(UiMode::Simple);
    let error = view
        .controller
        .model
        .read(cx)
        .settings_platform_error
        .clone();
    let mut body = div().flex().flex_col().gap_3();
    if let Some(error) = error {
        body = body.child(
            FluentInfoBar::new(
                "settings-platform-error",
                InfoSeverity::Error,
                error.summary,
            )
            .details(error.details)
            .render(cx),
        );
    }
    if simple {
        body = body.child(settings_card(
            "settings-agents",
            Some("fluent/bot.svg"),
            t!("agents.nav_title"),
            Some(t!("agents.entry_description")),
            None,
            Some(Rc::new(cx.listener(|this, _, _, cx| {
                this.controller.settings_page(SettingsPage::Agents, cx)
            }))),
            cx,
        ));
        body = body.child(group(
            t!("UI2-settings.identity_group"),
            settings_identity::overview(view, cx),
            cx,
        ));
        body = body.child(group(
            t!("UI2-settings.startup_group"),
            settings_connection::render(view, cx),
            cx,
        ));
    }
    body = body.child(group(
        t!("UI2-settings.appearance_group"),
        settings_appearance::render(view, cx),
        cx,
    ));
    body.child(group(
        t!("UI2-settings.maintenance_group"),
        settings_service::overview(view, cx),
        cx,
    ))
    .child(about(view, cx))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_uses_only_the_current_synced_kernel_default() {
        let mut store = StateStore {
            default_core_version: "2.7.1".into(),
            link: HostLink::Connected,
            sync: SyncState::Synced,
            ..StateStore::default()
        };
        assert_eq!(default_core(&store), "2.7.1");
        store.default_core_version = "2.8.0".into();
        assert_eq!(default_core(&store), "2.8.0");
        store.sync = SyncState::Stale;
        assert_eq!(default_core(&store), "—");
        store.sync = SyncState::Synced;
        store.link = HostLink::Reconnecting { attempt: 1 };
        assert_eq!(default_core(&store), "—");
        store.link = HostLink::Connected;
        store.session_host_exited = true;
        assert_eq!(default_core(&store), "—");
    }
}
