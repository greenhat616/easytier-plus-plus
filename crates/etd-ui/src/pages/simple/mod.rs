//! Pages hosted by the narrow simple-mode window.
pub(crate) mod create;
pub(crate) mod diagnose;
pub(crate) mod invite;
pub(crate) mod lobby;
pub(crate) mod members;
pub(crate) mod recent;
pub(crate) mod server_list;
pub(crate) mod servers;
pub(crate) mod settings;
pub(crate) mod settings_appearance;
pub(crate) mod settings_connection;
pub(crate) mod settings_identity;
pub(crate) mod settings_service;
pub(crate) use lobby::room_address;

const _: &[crate::pages::PageRenderer] = &[
    create::render,
    diagnose::render,
    invite::render,
    recent::render,
    servers::render,
    settings_appearance::render,
    settings_connection::render,
    settings_identity::render,
    settings_service::render,
    settings::render,
];

use crate::{
    i18n::t,
    kit::{
        layout::{ScrollSize, page_header, scroll_handle, scroll_viewer_area},
        menus::{BarCommand, command_bar},
        page_transition::{PageTransition, page_frame},
        ui::{BtnStyle, FluentInfoBar, InfoSeverity, action_button},
    },
    model::SettingsPage,
    pages::onboarding,
    shell::{MainView, banners},
};
use etd_app::{
    simple::{
        address::{AddressMode, RoomAddress},
        tray_model::SimpleTrayModel,
        vm::{self, SimplePhase, SimplePick},
    },
    window_tray::ExitReason,
};
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, TestSupportExt as _, Window,
    component::{ActiveTheme as _, Size, button::ButtonVariant},
    div,
};

const MODE: usize = 0;
const PRIVILEGE: usize = 1;
const PICK: usize = 2;
const LOBBY: usize = 3;
const SETTINGS: usize = 4;
const SETTINGS_NAME: usize = 5;
const SETTINGS_SERVERS: usize = 6;
const SETTINGS_SERVICE: usize = 7;
const SETTINGS_CLEANUP: usize = 8;
const DIAGNOSE: usize = 9;
const DIAGNOSE_CLEANUP: usize = 10;
const PUBLIC_NODES: usize = 11;
const SETTINGS_AGENTS: usize = 12;

fn settings_route(page: usize) -> Option<SettingsPage> {
    Some(match page {
        SETTINGS => SettingsPage::Root,
        SETTINGS_AGENTS => SettingsPage::Agents,
        SETTINGS_NAME => SettingsPage::Name,
        SETTINGS_SERVERS => SettingsPage::Servers,
        SETTINGS_SERVICE => SettingsPage::Service,
        SETTINGS_CLEANUP => SettingsPage::Cleanup,
        _ => return None,
    })
}

fn page_motion(
    previous: Option<usize>,
    page: usize,
    settings_back: bool,
    diagnosis_back: bool,
    servers_back: bool,
) -> (PageTransition, bool) {
    let returning_to_lobby =
        page == LOBBY && (diagnosis_back || previous.and_then(settings_route).is_some());
    let returning_from_picker = servers_back && matches!(page, LOBBY | SETTINGS_SERVERS);
    let back = returning_to_lobby
        || returning_from_picker
        || (page == MODE && previous == Some(PRIVILEGE))
        || (page == SETTINGS && settings_back)
        || (page == DIAGNOSE && diagnosis_back);
    let transition = if matches!(
        page,
        MODE | PRIVILEGE | DIAGNOSE | DIAGNOSE_CLEANUP | PUBLIC_NODES
    ) || settings_route(page).is_some()
        || returning_to_lobby
        || returning_from_picker
    {
        PageTransition::SlideFromRight
    } else {
        PageTransition::Entrance
    };
    (transition, back)
}

pub(crate) fn frame(view: &mut MainView, cx: &mut Context<MainView>) -> AnyElement {
    let returning_from_diagnosis = std::mem::take(&mut view.diagnosis.returning);
    let returning_from_servers = std::mem::take(&mut view.simple_form.public_nodes_returning);
    let m = view.controller.model.read(cx);
    let page = if m.choosing_privilege {
        PRIVILEGE
    } else if m.mode.is_none() {
        MODE
    } else if view.simple_form.public_nodes_open && MainView::public_nodes_available(cx) {
        PUBLIC_NODES
    } else if m.simple_settings {
        match m.settings_page {
            SettingsPage::Root => SETTINGS,
            SettingsPage::Agents => SETTINGS_AGENTS,
            SettingsPage::Name => SETTINGS_NAME,
            SettingsPage::Servers => SETTINGS_SERVERS,
            SettingsPage::Service => SETTINGS_SERVICE,
            SettingsPage::Cleanup => SETTINGS_CLEANUP,
        }
    } else if view.diagnosis.route == diagnose::Route::Results {
        DIAGNOSE
    } else if view.diagnosis.route == diagnose::Route::Cleanup {
        DIAGNOSE_CLEANUP
    } else if m.pick_on_entry
        && m.store.sync == etd_app::SyncState::Synced
        && matches!(
            vm::pick_simple_instance(&m.store, m.simple_instance.as_ref()),
            SimplePick::Choose(_)
        )
    {
        PICK
    } else {
        LOBBY
    };
    let (transition, back) = page_motion(
        view.last_simple_page.replace(page),
        page,
        m.settings_returning,
        returning_from_diagnosis,
        returning_from_servers,
    );
    let entity = cx.entity();
    let frame = page_frame(
        "simple-frame",
        page,
        transition,
        back,
        move |page, window, cx| entity.update(cx, |view, cx| render_page(page, view, window, cx)),
    );
    crate::i18n::root()
        .id("simple-shell")
        .test_support()
        .size_full()
        .flex()
        .flex_col()
        .bg(crate::theme::chrome_fill(cx, cx.theme().background))
        .text_color(cx.theme().foreground)
        .children(banners::render_background_stopped(view, cx))
        .children(banners::render_preferences_banner(cx))
        .children(banners::render_profile_error(
            m.store.profile_error.as_deref(),
            cx,
        ))
        .child(frame)
        .child(server_list::dialog(view, cx))
        .into_any_element()
}

#[inline(never)]
fn render_page(
    page: usize,
    view: &mut MainView,
    window: &mut Window,
    cx: &mut Context<MainView>,
) -> AnyElement {
    let id = SharedString::from(format!("simple-scroll-{page}"));
    let handle = scroll_handle(id.clone(), window, cx);
    let content = match page {
        MODE => onboarding::mode(view, cx),
        PRIVILEGE => onboarding::privilege(view, cx),
        SETTINGS => settings::render(view, cx),
        SETTINGS_AGENTS => crate::pages::agents::render(view, cx),
        SETTINGS_NAME => settings_identity::render_for(view, SettingsPage::Name, cx),
        SETTINGS_SERVERS => settings_identity::render_for(view, SettingsPage::Servers, cx),
        SETTINGS_SERVICE => settings_service::render(view, cx),
        SETTINGS_CLEANUP | DIAGNOSE_CLEANUP => crate::pages::reclaim::render_compact(
            view,
            handle.clone(),
            (page == DIAGNOSE_CLEANUP).then(|| cx.weak_entity()),
        ),
        DIAGNOSE => diagnose::render(view, cx),
        PUBLIC_NODES => servers::render(view, cx),
        PICK => picker(view, cx),
        _ => lobby::render(view, window, cx),
    };
    let content = crate::kit::layout::page_column(window)
        .id("simple-content")
        .test_support()
        .gap_3()
        .child(content);
    let mut outer = div().size_full().flex().flex_col().min_h_0().min_w_0();
    if matches!(
        page,
        LOBBY | PICK | DIAGNOSE | DIAGNOSE_CLEANUP | PUBLIC_NODES
    ) || settings_route(page).is_some()
    {
        let header = if page == PUBLIC_NODES {
            page_header(
                "simple-page-header",
                back("public-nodes-back", servers::close, cx),
                t!("UI2-nodes.title"),
                None,
                window,
                cx,
            )
        } else if matches!(page, DIAGNOSE | DIAGNOSE_CLEANUP) {
            page_header(
                "simple-page-header",
                back(
                    "diagnose-back",
                    move |this, cx| diagnose::back(this, page == DIAGNOSE_CLEANUP, cx),
                    cx,
                ),
                if page == DIAGNOSE {
                    t!("UI2-diag.title")
                } else {
                    t!("UI2-settings.cleanup")
                },
                None,
                window,
                cx,
            )
        } else if let Some(settings_page) = settings_route(page) {
            page_header(
                "simple-page-header",
                back(
                    "simple-settings-back",
                    move |this, cx| {
                        if settings_page == SettingsPage::Root {
                            this.controller.simple_settings(false, cx);
                        } else {
                            this.controller.settings_page(SettingsPage::Root, cx);
                        }
                    },
                    cx,
                ),
                settings::title(settings_page),
                None,
                window,
                cx,
            )
        } else {
            let mut commands = Vec::new();
            if page == LOBBY {
                commands.push(BarCommand::Button {
                    id: "simple-diagnose".into(),
                    label: t!("UI2-diag.open").into(),
                    icon: "fluent/network-check.svg",
                    toggled: None,
                    disabled: false,
                    on_click: std::rc::Rc::new(cx.listener(
                        |this, _: &gpui_kit::ClickEvent, _, cx| diagnose::run_now(this, cx),
                    )),
                });
            }
            commands.push(BarCommand::Button {
                id: "simple-settings".into(),
                label: t!("UI2-settings.settings").into(),
                icon: "fluent/settings.svg",
                toggled: None,
                disabled: false,
                on_click: std::rc::Rc::new(cx.listener(|this, _: &gpui_kit::ClickEvent, _, cx| {
                    this.controller.simple_settings(true, cx)
                })),
            });
            page_header(
                "simple-page-header",
                None,
                t!("UI1-ui.lobby_title"),
                Some(command_bar(
                    "simple-header-commands",
                    commands,
                    None,
                    false,
                    cx,
                )),
                window,
                cx,
            )
        };
        outer = outer.child(header);
    }
    if view.controller.model.read(cx).keep_window_notice {
        let quit = action_button(
            "simple-quit",
            t!("host.exit"),
            BtnStyle::new(ButtonVariant::Default, Size::Small),
            cx.listener(|this, _, _, cx| this.controller.request_exit(ExitReason::AppMenu, cx)),
        );
        outer = outer.child(
            div().p_2().child(
                FluentInfoBar::new(
                    "simple-no-tray",
                    InfoSeverity::Informational,
                    t!("UI1-ui.no_tray"),
                )
                .actions(vec![quit])
                .status()
                .render(cx),
            ),
        );
    }
    outer
        .child(
            scroll_viewer_area(id, ScrollSize::Fill, &handle, div().child(content), cx)
                .bg(crate::theme::content_layer_fill(cx)),
        )
        .into_any_element()
}

/// A page header's back button.
fn back(
    id: &'static str,
    on_back: impl Fn(&mut MainView, &mut Context<MainView>) + 'static,
    cx: &mut Context<MainView>,
) -> Option<(gpui_kit::SharedString, crate::kit::controls::Handler)> {
    let listener = cx.listener(move |this, _: &gpui_kit::ClickEvent, _, cx| on_back(this, cx));
    Some((id.into(), std::rc::Rc::new(listener)))
}

#[inline(never)]
fn picker(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let m = view.controller.model.read(cx);
    let weak = cx.entity().downgrade();
    let items = m
        .store
        .instances
        .iter()
        .map(|(id, entry)| {
            let id = id.clone();
            let name = entry.display_name();
            let mode = entry
                .desired
                .as_ref()
                .and_then(|d| d.spec.as_ref())
                .map(|spec| address_mode_label(RoomAddress::from_spec(spec).mode()));
            let label = mode.map_or_else(
                || name.to_owned(),
                |mode| t!("UI2-lobby.room_address_mode", room = name, mode = mode),
            );
            let weak = weak.clone();
            crate::kit::list::InvokeItem {
                id: gpui_kit::SharedString::from(format!("simple-pick-{}", id.0)).into(),
                label: label.into(),
                content: div()
                    .flex()
                    .flex_col()
                    .child(name.to_owned())
                    .children(mode.map(|mode| {
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(mode)
                    }))
                    .into_any_element(),
                on_invoke: std::rc::Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.controller.pick_instance(id.clone(), cx);
                    });
                }),
            }
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_lg().child(t!("UI1-ui.pick")))
        .child(crate::kit::list::invoke_list(
            "simple-pick",
            t!("UI1-ui.pick"),
            items,
        ))
        .into_any_element()
}

fn address_mode_label(mode: AddressMode) -> &'static str {
    match mode {
        AddressMode::Automatic => t!("UI2-lobby.ip_auto"),
        AddressMode::Fixed => t!("UI2-lobby.ip_fixed"),
        AddressMode::Disabled => t!("UI2-lobby.ip_disabled"),
    }
}

pub(crate) fn tray_status(tray: &SimpleTrayModel) -> String {
    let state = match tray.phase {
        SimplePhase::Lobby => t!("UI1-ui.tray_idle"),
        SimplePhase::Connecting => t!("host.connecting"),
        SimplePhase::Connected => t!("UI2-lobby.connected"),
        SimplePhase::Disconnecting => t!("UI2-lobby.disconnecting"),
        SimplePhase::Failed => t!("UI1-ui.tray_failed"),
        SimplePhase::GaveUp => t!("UI1-ui.tray_paused"),
    };
    match &tray.room_name {
        Some(room) => t!("UI1-ui.tray_room", status = state, room = room),
        None => state.to_owned(),
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;

    #[test]
    fn public_nodes_slides_in_and_returns_to_each_entry_page() {
        for entry in [LOBBY, SETTINGS_SERVERS] {
            assert_eq!(
                page_motion(Some(entry), PUBLIC_NODES, false, false, false),
                (PageTransition::SlideFromRight, false)
            );
            assert_eq!(
                page_motion(Some(PUBLIC_NODES), entry, false, false, true),
                (PageTransition::SlideFromRight, true)
            );
        }
    }

    #[test]
    fn lobby_returns_from_settings_but_is_forward_from_onboarding() {
        for previous in [SETTINGS, SETTINGS_SERVICE, DIAGNOSE] {
            assert_eq!(
                page_motion(Some(previous), LOBBY, false, previous == DIAGNOSE, false),
                (PageTransition::SlideFromRight, true)
            );
        }
        for previous in [MODE, PRIVILEGE, PICK] {
            assert_eq!(
                page_motion(Some(previous), LOBBY, false, false, false),
                (PageTransition::Entrance, false)
            );
        }
    }
}
