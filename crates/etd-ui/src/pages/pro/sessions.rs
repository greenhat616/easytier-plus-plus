//! Read-only connection diagnostics for the professional network pages.
mod rows;

use crate::{
    UiController, UiModel,
    i18n::t,
    kit::{
        controls::{RichComboOption, combo_box_disabled, dropdown_button, rich_combo_box},
        feedback::{Status, status_badge},
        menus::{MenuCheck, MenuEntry, MenuItem, menu_flyout},
        navigation::InfoBadge,
        progress::{empty_state, loading_state},
        ui::{BtnStyle, FluentInfoBar, InfoSeverity, action_button},
    },
    model::DetailTab,
    theme,
};
use etd_app::{
    StateStore, UserCommand,
    pro::diagnostics::{
        DiagnosticError, DiagnosticGuard, DiagnosticKind as Kind, DiagnosticPayload,
        DiagnosticState as State, DiagnosticUnavailable as Why, DiagnosticWatch,
        diagnostic_available,
    },
};
use etd_contract::{InstanceId, Role, v1::Node};
use gpui_kit::{
    AnyElement, App, AppContext as _, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window,
    component::{ActiveTheme as _, Size, StyledExt as _, button::ButtonVariant, input::InputState},
    div, px,
};
use rows::ConnectionColumn;
use std::{collections::BTreeSet, rc::Rc};

/// Connections availability is a capability-level check, independent of peer ID.
/// Only a peer explicitly selected from the current node list may enter a watch.
pub(crate) const CONNECTIONS_PROBE: Kind = Kind::Connections(0);

/// A queued selection from an old frame cannot authorize a query on a new network or run.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PeerSelection {
    instance: InstanceId,
    epoch: u64,
    generation: u64,
    stream: String,
    core: String,
    role: Role,
    peer: u32,
}
impl PeerSelection {
    fn capture(model: &UiModel, id: &InstanceId, peer: u32) -> Option<Self> {
        let store = &model.store;
        let status = store.instance(id)?.status.as_ref()?;
        let welcome = store.negotiated.as_ref()?;
        Some(Self {
            instance: id.clone(),
            epoch: status.epoch,
            generation: store.connection_generation?,
            stream: welcome.stream_id.clone(),
            core: status.core_version.clone(),
            role: welcome.role,
            peer,
        })
    }
    pub(crate) fn current(&self, m: &UiModel) -> bool {
        m.detail_tab == DetailTab::Nodes
            && m.selected_instance.as_ref() == Some(&self.instance)
            && Self::capture(m, &self.instance, self.peer).as_ref() == Some(self)
            && diagnostic_available(&m.store, &self.instance, Kind::Connections(self.peer)).is_ok()
            && peers(&m.store, &self.instance).any(|p| p.peer_id == self.peer)
    }
}

fn peers<'a>(store: &'a StateStore, id: &InstanceId) -> impl Iterator<Item = &'a Node> {
    store
        .watched
        .as_ref()
        .filter(|w| &w.id == id)
        .and_then(|w| w.nodes.as_deref())
        .unwrap_or_default()
        .iter()
        .filter(|n| !n.is_self)
}

fn peer_title(node: &Node) -> SharedString {
    if let Some(owner) = node.overlay_owner_peer_id {
        t!("UI3-detail.nodes.overlay", id = owner).into()
    } else if node.hostname.is_empty() {
        t!("UI3-detail.members.peer", id = node.peer_id).into()
    } else {
        node.hostname.clone().into()
    }
}

fn peer_path_status(node: &Node) -> (Status, SharedString) {
    if node.cost == 1 {
        (Status::Success, t!("UI3-detail.members.direct").into())
    } else if node.cost > 1 {
        (
            Status::Caution,
            t!("UI3-detail.nodes.relay_cost", cost = node.cost).into(),
        )
    } else {
        (Status::Neutral, t!("UI3-detail.nodes.missing").into())
    }
}

fn peer_latency_text(node: &Node) -> Option<SharedString> {
    (node.latency_us > 0).then(|| {
        t!(
            "UI3-detail.members.latency",
            ms = format!("{:.1}", f64::from(node.latency_us) / 1000.)
        )
        .into()
    })
}

pub(crate) fn watch(
    m: &UiModel,
    id: &InstanceId,
    selected: Option<&PeerSelection>,
) -> Option<DiagnosticWatch> {
    let mut watch = DiagnosticWatch::new(id.clone());
    let allowed = |kind| diagnostic_available(&m.store, id, kind).is_ok();
    match m.detail_tab {
        DetailTab::Overview => {
            watch.local_node = allowed(Kind::LocalNode);
            watch.acl_hits = allowed(Kind::AclHits);
            watch.portal_devices = allowed(Kind::PortalDevices);
            watch.proxy_sessions = allowed(Kind::ProxySessions);
        }
        DetailTab::Nodes => watch.connections = selected.filter(|s| s.current(m)).map(|s| s.peer),
        _ => return None,
    }
    let any = watch.kinds().next().is_some();
    any.then_some(watch)
}

fn reason(why: Why) -> &'static str {
    match why {
        Why::HostNotReady => t!("CC-ui.host_not_ready"),
        Why::OlderHost => t!("CC-ui.older_host"),
        Why::Role => t!("CC-ui.role"),
        Why::HostUnsupported => t!("CC-ui.host_unsupported"),
        Why::NotRunning => t!("CC-ui.not_running"),
    }
}

fn unavailable(why: Why, id: &'static str, cx: &App) -> AnyElement {
    status_line(
        id,
        "reason",
        InfoSeverity::Informational,
        reason(why).into(),
        None,
        cx,
    )
}

fn status_line(
    id: &'static str,
    state: &'static str,
    severity: InfoSeverity,
    text: String,
    action: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let mut bar = FluentInfoBar::new((gpui_kit::ElementId::from(id), state), severity, text);
    if let Some(btn) = action {
        bar = bar.actions(vec![btn]);
    }
    if severity != InfoSeverity::Error {
        bar = bar.status();
    }
    bar.render(cx)
}

fn failure(error: &DiagnosticError) -> String {
    match error {
        DiagnosticError::SessionChanged => t!("POLISH.session_changed").into(),
        DiagnosticError::InvalidResponse => t!("CC-ui.invalid").to_owned(),
        DiagnosticError::Request(err)
            if err.code() == Some(etd_contract::ErrorCode::InstanceBusy) =>
        {
            t!("POLISH.busy").into()
        }
        DiagnosticError::Request(err) => crate::i18n::host::failure(err).summary,
    }
}

fn card(
    id: &'static str,
    title: &'static str,
    cx: &App,
) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    crate::kit::layout::card(id, cx)
        .aria_label(title)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .id(SharedString::from(format!("{id}-heading")))
                .role(gpui_kit::Role::Heading)
                .text_size(px(14.))
                .line_height(px(20.))
                .font_semibold()
                .child(title),
        )
}

pub(crate) fn overview(controller: &UiController, cx: &App) -> AnyElement {
    let m = controller.model.read(cx);
    let Some(id) = m.selected_instance.as_ref() else {
        return div().into_any_element();
    };
    let mut body = div()
        .id("cc-overview")
        .test_support()
        .aria_label(t!("CC-ui.title"))
        .flex()
        .flex_col()
        .gap_2();
    let kinds = [
        Kind::LocalNode,
        Kind::AclHits,
        Kind::ProxySessions,
        Kind::PortalDevices,
    ];
    if let Err(why) = diagnostic_available(&m.store, id, kinds[0])
        && kinds[1..]
            .iter()
            .all(|k| diagnostic_available(&m.store, id, *k) == Err(why))
    {
        return body
            .child(card("cc-status", t!("CC-ui.title"), cx).child(unavailable(
                why,
                "cc-status",
                cx,
            )))
            .into_any_element();
    }
    for kind in kinds {
        // A viewer's read-only summary contains just counts and virtual device status.
        if kind.exposes_endpoints()
            && m.store
                .negotiated
                .as_ref()
                .is_some_and(|n| n.role == Role::Viewer)
        {
            continue;
        }
        body = body.child(section(controller, id, kind, cx));
    }
    body.into_any_element()
}

fn retry_button(
    controller: &UiController,
    id: &InstanceId,
    key: &'static str,
    kind: Kind,
    state: Option<&State>,
    cx: &App,
) -> Option<AnyElement> {
    let store = &controller.model.read(cx).store;
    state.filter(|s| s.can_retry()).and_then(|_| {
        let intent = watch(
            controller.model.read(cx),
            id,
            controller.diagnostic_peer().as_ref(),
        )?;
        let guard = DiagnosticGuard::capture(store, &intent)?;
        let ctrl = controller.clone();
        Some(action_button(
            (gpui_kit::ElementId::from(key), "retry"),
            t!("CC-ui.retry"),
            BtnStyle::new(ButtonVariant::Default, Size::Small),
            move |_, _, cx| {
                let model = ctrl.model.read(cx);
                if ctrl.pro_page_visible(crate::model::Section::Instances, cx)
                    && model.selected_instance.as_ref() == Some(&guard.instance)
                    && watch(model, &guard.instance, ctrl.diagnostic_peer().as_ref())
                        .and_then(|intent| DiagnosticGuard::capture(&model.store, &intent))
                        .as_ref()
                        == Some(&guard)
                {
                    ctrl.try_send_command(UserCommand::RetryDiagnostics(
                        Box::new(guard.clone()),
                        kind,
                    ));
                }
            },
        ))
    })
}

fn section(controller: &UiController, id: &InstanceId, kind: Kind, cx: &App) -> AnyElement {
    let store = &controller.model.read(cx).store;
    let (key, title) = match kind {
        Kind::LocalNode => ("cc-local", t!("CC-ui.local")),
        Kind::Connections(_) => ("cc-connections", t!("CC-ui.connections")),
        Kind::ProxySessions => ("cc-proxy", t!("CC-ui.sessions")),
        Kind::AclHits => ("cc-acl", t!("CC-ui.rules")),
        Kind::PortalDevices => ("cc-devices", t!("CC-ui.devices")),
    };
    let mut body = card(key, title, cx);
    if let Err(why) = diagnostic_available(store, id, kind) {
        return body.child(unavailable(why, key, cx)).into_any_element();
    }
    let epoch = store
        .instance(id)
        .and_then(|e| e.status.as_ref())
        .map(|s| s.epoch);
    let state = store
        .diagnostics
        .as_ref()
        .filter(|s| &s.instance == id && Some(s.epoch) == epoch)
        .and_then(|s| s.states.get(&kind));
    let retry = retry_button(controller, id, key, kind, state, cx);
    let sample = match state {
        Some(State::Ready(sample)) if Some(sample.epoch) == epoch => sample,
        Some(State::Stale { sample, error }) if Some(sample.epoch) == epoch => {
            body = body.child(status_line(
                key,
                "stale",
                InfoSeverity::Warning,
                t!("CC-ui.stale", reason = failure(error)),
                retry,
                cx,
            ));
            sample
        }
        Some(State::Failed(error)) => {
            return body
                .child(status_line(
                    key,
                    "failed",
                    InfoSeverity::Error,
                    failure(error),
                    retry,
                    cx,
                ))
                .into_any_element();
        }
        _ => {
            return body
                .child(loading_state(
                    SharedString::from(format!("{key}-loading")),
                    t!("CC-ui.loading"),
                    cx,
                ))
                .into_any_element();
        }
    };
    if sample.truncated {
        body = body.child(
            FluentInfoBar::new(
                (gpui_kit::ElementId::from(key), "truncated"),
                InfoSeverity::Warning,
                t!("CC-ui.truncated"),
            )
            .status()
            .render(cx),
        );
    }
    let viewer = store
        .negotiated
        .as_ref()
        .is_none_or(|n| n.role == Role::Viewer);
    let scope = format!(
        "{}-{}-{}-{:?}-{:?}",
        id.as_str(),
        sample.epoch,
        store.connection_generation.unwrap_or_default(),
        kind,
        store.negotiated.as_ref().map(|n| n.role)
    );
    body.child(rows::contents(kind, sample, viewer, scope.into(), cx))
        .into_any_element()
}

pub(super) fn node_details(
    controller: &UiController,
    peer: u32,
    cx: &App,
) -> Vec<(SharedString, SharedString)> {
    let m = controller.model.read(cx);
    let Some(choice) = controller
        .diagnostic_peer()
        .filter(|s| s.peer == peer && s.current(m))
    else {
        return vec![];
    };
    let Some(snapshot) = m
        .store
        .diagnostics
        .as_ref()
        .filter(|s| s.instance == choice.instance && s.epoch == choice.epoch)
    else {
        return vec![];
    };
    let Some(State::Ready(sample)) = snapshot.states.get(&Kind::Connections(peer)) else {
        return vec![];
    };
    let DiagnosticPayload::Connections(list) = &sample.payload else {
        return vec![];
    };
    list.items
        .iter()
        .filter(|r| r.peer_id == peer && sample.epoch == choice.epoch)
        .map(|r| {
            let bytes = |n: Option<u64>| n.map_or_else(|| "—".into(), super::traffic::format_bytes);
            let latency = r.latency_us.map_or_else(
                || "—".into(),
                |us| {
                    t!(
                        "CC-ui.latency_ms",
                        value = format!("{:.1}", us as f64 / 1000.)
                    )
                },
            );
            (
                r.protocol.clone().into(),
                format!(
                    "{} → {} · {} · ↓ {} ↑ {}",
                    rows::socket(r.local.as_ref()),
                    rows::socket(r.remote.as_ref()),
                    latency,
                    bytes(r.rx_bytes),
                    bytes(r.tx_bytes)
                )
                .into(),
            )
        })
        .collect()
}

pub(super) fn node_selection(
    controller: &UiController,
    rows: &[crate::pages::simple::members::MemberRow],
    cx: &App,
) -> Option<crate::kit::table::RowSelected> {
    let m = controller.model.read(cx);
    let id = m.selected_instance.as_ref()?;
    diagnostic_available(&m.store, id, CONNECTIONS_PROBE).ok()?;
    let choices: Vec<_> = rows
        .iter()
        .map(|row| PeerSelection::capture(m, id, row.node.peer_id))
        .collect();
    let controller = controller.clone();
    Some(Rc::new(move |index, cx| {
        if let Some(Some(choice)) = choices.get(index)
            && choice.current(controller.model.read(cx))
        {
            controller.select_diagnostic_peer(choice.clone(), cx);
        }
    }))
}

/// Stable row ID (`node-row-{peer_id}`) matching the currently selected
/// diagnostic peer so `NodeTable` stays synchronized when the user switches
/// peers via `cc-peer-picker`.
pub(super) fn selected_node_row_id(controller: &UiController, cx: &App) -> Option<SharedString> {
    let m = controller.model.read(cx);
    let sel = controller.diagnostic_peer().filter(|s| s.current(m))?;
    Some(SharedString::from(format!("node-row-{}", sel.peer)))
}

pub(crate) fn connections(controller: &UiController, cx: &App) -> AnyElement {
    let m = controller.model.read(cx);
    let Some(id) = m.selected_instance.as_ref() else {
        return div().into_any_element();
    };
    let peer = controller.diagnostic_peer().filter(|s| s.current(m));
    let kind = peer
        .as_ref()
        .map_or(CONNECTIONS_PROBE, |s| Kind::Connections(s.peer));
    if diagnostic_available(&m.store, id, kind).is_err() {
        return section(controller, id, kind, cx);
    }
    ConnectionsCard {
        controller: controller.clone(),
        instance: id.clone(),
    }
    .into_any_element()
}

struct ConnectionsUiState {
    combo_open: bool,
    columns_open: bool,
    visible_columns: BTreeSet<ConnectionColumn>,
    search: Entity<InputState>,
}

/// Unified Fluent card merging the peer selector `ComboBox`, selected peer
/// context strip, column picker, and connections `TableView`.
#[derive(IntoElement)]
struct ConnectionsCard {
    controller: UiController,
    instance: InstanceId,
}

impl RenderOnce for ConnectionsCard {
    #[inline(never)]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let ui_state = window.use_keyed_state(
            SharedString::from(format!("cc-connections-ui-{}", self.instance.0)),
            cx,
            |window, cx| {
                let search =
                    cx.new(|cx| InputState::new(window, cx).placeholder(t!("kit.search_hint")));
                cx.subscribe_in(
                    &search,
                    window,
                    |_, _, event: &gpui_kit::component::input::InputEvent, window, _| {
                        if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                            window.refresh();
                        }
                    },
                )
                .detach();
                ConnectionsUiState {
                    combo_open: false,
                    columns_open: false,
                    visible_columns: ConnectionColumn::defaults(),
                    search,
                }
            },
        );

        let search = ui_state.read(cx).search.clone();
        let peer_count = peers(&self.controller.model.read(cx).store, &self.instance)
            .filter(|n| {
                PeerSelection::capture(self.controller.model.read(cx), &self.instance, n.peer_id)
                    .is_some()
            })
            .count();
        if peer_count < 8 && !search.read(cx).value().is_empty() {
            search.update(cx, |input, cx| input.set_value(String::new(), window, cx));
        }

        let m = self.controller.model.read(cx);
        let id = &self.instance;
        let store = &m.store;
        let mut peer_nodes: Vec<Node> = Vec::new();
        let mut choices: Vec<PeerSelection> = Vec::new();
        let mut options: Vec<RichComboOption> = Vec::new();
        for node in peers(store, id) {
            if let Some(choice) = PeerSelection::capture(m, id, node.peer_id) {
                let (status, path_label) = peer_path_status(node);
                let meta = match peer_latency_text(node) {
                    Some(ms) => SharedString::from(format!("{path_label} · {ms}")),
                    None => path_label,
                };
                options.push(RichComboOption {
                    title: peer_title(node),
                    secondary: node.ipv4_cidr.clone().into(),
                    status: Some(status),
                    meta,
                });
                choices.push(choice);
                peer_nodes.push(node.clone());
            }
        }

        let current_peer = self.controller.diagnostic_peer().filter(|s| s.current(m));
        let selected_ix = current_peer
            .as_ref()
            .and_then(|sel| choices.iter().position(|c| c == sel));
        let selected_node = selected_ix.and_then(|ix| peer_nodes.get(ix));

        let epoch = store
            .instance(id)
            .and_then(|e| e.status.as_ref())
            .map(|s| s.epoch);
        let diag_kind = current_peer.as_ref().map(|s| Kind::Connections(s.peer));
        let diag_state = diag_kind.and_then(|kind| {
            store
                .diagnostics
                .as_ref()
                .filter(|s| &s.instance == id && Some(s.epoch) == epoch)
                .and_then(|s| s.states.get(&kind))
        });

        let conn_count = match (current_peer.as_ref(), diag_state) {
            (Some(sel), Some(State::Ready(sample) | State::Stale { sample, .. }))
                if Some(sample.epoch) == epoch =>
            {
                match &sample.payload {
                    DiagnosticPayload::Connections(list) => {
                        Some(rows::connection_count(sel.peer, list))
                    }
                    _ => None,
                }
            }
            _ => None,
        };

        let combo_open = ui_state.read(cx).combo_open;
        let columns_open = ui_state.read(cx).columns_open;
        let visible_columns = ui_state.read(cx).visible_columns.clone();

        let picker = if options.is_empty() {
            combo_box_disabled("cc-peer-picker", None, t!("CC-ui.no_peers"), 240., cx)
        } else {
            let toggle_state = ui_state.clone();
            let select_state = ui_state.clone();
            let dismiss_state = ui_state.clone();
            let ctrl = self.controller.clone();
            rich_combo_box(
                "cc-peer-picker",
                t!("CC-ui.choose_peer"),
                t!("CC-ui.choose_peer"),
                &options,
                selected_ix,
                combo_open,
                260.,
                Some((&search, t!("kit.search_hint"), t!("kit.no_matches"))),
                move |_, window, cx| {
                    toggle_state.update(cx, |s, _| {
                        s.combo_open = !s.combo_open;
                        s.columns_open = false;
                    });
                    window.refresh();
                },
                move |ix, window, cx| {
                    if let Some(choice) = choices.get(ix) {
                        ctrl.select_diagnostic_peer(choice.clone(), cx);
                    }
                    select_state.update(cx, |s, cx| {
                        s.combo_open = false;
                        s.search
                            .update(cx, |input, cx| input.set_value(String::new(), window, cx));
                    });
                    window.refresh();
                },
                move |window, cx| {
                    dismiss_state.update(cx, |s, _| s.combo_open = false);
                    window.refresh();
                },
                cx,
            )
        };

        let title_group = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("cc-connections-heading")
                    .role(gpui_kit::Role::Heading)
                    .text_size(px(16.))
                    .line_height(px(22.))
                    .font_semibold()
                    .child(t!("CC-ui.connections")),
            )
            .children(conn_count.map(|n| {
                InfoBadge::Count(n).render(
                    "cc-connections-count",
                    t!("CC-ui.peer_count_badge", count = n).into(),
                    cx,
                )
            }));

        let header = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(title_group)
            .child(picker);

        let mut card = crate::kit::layout::card("cc-connections", cx)
            .aria_label(t!("CC-ui.connections"))
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(header);

        if options.is_empty() {
            return card
                .child(empty_state(
                    "cc-peer-picker-empty",
                    "fluent/people-community.svg",
                    t!("CC-ui.no_peers"),
                    t!("CC-ui.no_peers_hint"),
                    None,
                    cx,
                ))
                .into_any_element();
        }

        let (Some(sel), Some(node)) = (current_peer, selected_node) else {
            return card
                .child(empty_state(
                    "cc-peer-unselected",
                    "fluent/link.svg",
                    t!("CC-ui.select_peer_title"),
                    t!("CC-ui.select_peer_hint"),
                    None,
                    cx,
                ))
                .into_any_element();
        };

        // Context strip tying the table directly to the selected peer + column picker.
        let mono = cx.theme().mono_font_family.clone();
        let (path_status, path_text) = peer_path_status(node);
        let mut meta_row = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(theme::text_secondary(cx))
            .child(
                div()
                    .font_semibold()
                    .text_color(cx.theme().foreground)
                    .child(peer_title(node)),
            );
        if !node.ipv4_cidr.is_empty() {
            meta_row = meta_row.child(
                div()
                    .font_family(mono.clone())
                    .child(node.ipv4_cidr.clone()),
            );
        }
        if !node.ipv6_cidr.is_empty() {
            meta_row = meta_row.child(
                div()
                    .font_family(mono.clone())
                    .child(node.ipv6_cidr.clone()),
            );
        }
        meta_row = meta_row.child(status_badge(
            "cc-peer-path-badge",
            path_status,
            path_text,
            cx,
        ));
        if let Some(ms) = peer_latency_text(node) {
            meta_row = meta_row.child(div().font_family(mono).child(ms));
        }
        if !node.nat_type.is_empty() {
            meta_row = meta_row.child(node.nat_type.clone());
        }

        let mut col_entries = Vec::new();
        for col in ConnectionColumn::ALL
            .into_iter()
            .filter(|c| *c != ConnectionColumn::Protocol)
        {
            let (slug, label, _) = col.metadata();
            let shown = visible_columns.contains(&col);
            let st = ui_state.clone();
            col_entries.push(MenuEntry::Item(
                MenuItem::new(SharedString::from(format!("cc-conn-col-{slug}")), label)
                    .check(MenuCheck::Toggle(shown))
                    .on_click(move |_, window, cx| {
                        st.update(cx, |s, _| {
                            if !s.visible_columns.remove(&col) {
                                s.visible_columns.insert(col);
                            }
                        });
                        window.refresh();
                    }),
            ));
        }
        let dismiss_cols = ui_state.clone();
        let col_menu = menu_flyout(
            "cc-conn-column-options",
            columns_open,
            col_entries,
            None,
            move |window, cx| {
                dismiss_cols.update(cx, |s, _| s.columns_open = false);
                window.refresh();
            },
            cx,
        );
        let toggle_cols = ui_state.clone();
        let col_btn = dropdown_button(
            "cc-conn-columns",
            t!("UI3-detail.nodes.columns"),
            columns_open,
            move |_, window, cx| {
                toggle_cols.update(cx, |s, _| {
                    s.columns_open = !s.columns_open;
                    s.combo_open = false;
                });
                window.refresh();
            },
            Some(col_menu),
            cx,
        );

        let context_strip = div()
            .w_full()
            .min_w_0()
            .px(px(12.))
            .py(px(8.))
            .rounded(px(4.))
            .border_1()
            .border_color(theme::divider_stroke(cx))
            .bg(theme::card_fill_secondary(cx))
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(meta_row)
            .child(col_btn);
        card = card.child(context_strip);

        let kind = Kind::Connections(sel.peer);
        let retry = retry_button(&self.controller, id, "cc-connections", kind, diag_state, cx);
        let sample = match diag_state {
            Some(State::Ready(sample)) if Some(sample.epoch) == epoch => sample,
            Some(State::Stale { sample, error }) if Some(sample.epoch) == epoch => {
                card = card.child(status_line(
                    "cc-connections",
                    "stale",
                    InfoSeverity::Warning,
                    t!("CC-ui.stale", reason = failure(error)),
                    retry,
                    cx,
                ));
                sample
            }
            Some(State::Failed(error)) => {
                return card
                    .child(status_line(
                        "cc-connections",
                        "failed",
                        InfoSeverity::Error,
                        failure(error),
                        retry,
                        cx,
                    ))
                    .into_any_element();
            }
            _ => {
                return card
                    .child(loading_state(
                        "cc-connections-loading",
                        t!("CC-ui.loading"),
                        cx,
                    ))
                    .into_any_element();
            }
        };

        if sample.truncated {
            card = card.child(
                FluentInfoBar::new(
                    "cc-connections-truncated",
                    InfoSeverity::Warning,
                    t!("CC-ui.truncated"),
                )
                .status()
                .render(cx),
            );
        }

        let viewer = store
            .negotiated
            .as_ref()
            .is_none_or(|n| n.role == Role::Viewer);
        let scope = format!(
            "{}-{}-{}-{:?}-{:?}",
            id.as_str(),
            sample.epoch,
            store.connection_generation.unwrap_or_default(),
            kind,
            store.negotiated.as_ref().map(|n| n.role)
        );
        let table = match &sample.payload {
            DiagnosticPayload::Connections(list) if !viewer => {
                rows::connections_table(sel.peer, list, &visible_columns, scope.into(), cx)
            }
            _ => div().child(t!("CC-ui.invalid")).into_any_element(),
        };
        card.child(table).into_any_element()
    }
}
