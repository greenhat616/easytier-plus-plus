//! Full node projection shared by the Professional tab and floating window.

use super::network::{query_error_for, render_management_unavailable, selected_entry};
use crate::kit::theme_transition::Move;
use crate::{
    UiController,
    i18n::t,
    kit::{
        controls::dropdown_button,
        menus::{MenuCheck, MenuEntry, MenuItem, menu_flyout},
        progress::{empty_state, loading_state},
        table::{self, LiveTable, Presentation, RowStyle},
        ui::{FluentInfoBar, InfoSeverity},
    },
    pages::simple::members,
    shell::MainView,
};
use etd_contract::{QueryKind, capability, v1::Node};
use gpui_kit::{
    AnyElement, App, Context, ElementId, Entity, InteractiveElement as _, IntoElement as _,
    ParentElement as _, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};
use std::collections::BTreeSet;

#[inline(never)]
pub(crate) fn render(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    render_with_scroll(view, None, cx)
}

#[inline(never)]
pub(crate) fn render_with_scroll(
    view: &MainView,
    reveal_scroll: Option<ScrollHandle>,
    cx: &mut Context<MainView>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(panel(&view.controller, reveal_scroll, cx))
        .child(super::sessions::connections(&view.controller, cx))
        .into_any_element()
}

#[inline(never)]
pub(crate) fn panel(
    controller: &UiController,
    reveal_scroll: Option<ScrollHandle>,
    cx: &App,
) -> AnyElement {
    panel_with_flow(controller, reveal_scroll, false, cx)
}

#[inline(never)]
pub(crate) fn panel_flow(
    controller: &UiController,
    reveal_scroll: Option<ScrollHandle>,
    cx: &App,
) -> AnyElement {
    panel_with_flow(controller, reveal_scroll, true, cx)
}

#[inline(never)]
fn panel_with_flow(
    controller: &UiController,
    reveal_scroll: Option<ScrollHandle>,
    flow: bool,
    cx: &App,
) -> AnyElement {
    let model = controller.model.read(cx);
    let page = div()
        .id("page-nodes")
        .test_support()
        .aria_label(t!("UI3-detail.network.nodes_page"))
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2();
    let store = &model.store;
    let Some(entry) = selected_entry(model) else {
        return page
            .child(
                FluentInfoBar::new(
                    "nodes-select-hint",
                    InfoSeverity::Informational,
                    t!("UI3-detail.network.select_hint"),
                )
                .status()
                .render(cx),
            )
            .into_any_element();
    };
    if store.unverified_host.is_some() {
        return page
            .child(
                FluentInfoBar::new(
                    "nodes-unverified-host",
                    InfoSeverity::Warning,
                    t!("host.unverified_endpoint"),
                )
                .status()
                .render(cx),
            )
            .into_any_element();
    }
    if store.session_host_exited {
        return page
            .child(
                FluentInfoBar::new(
                    "nodes-service-stopped",
                    InfoSeverity::Warning,
                    t!("UI3-detail.nodes.service_stopped"),
                )
                .status()
                .render(cx),
            )
            .into_any_element();
    }
    if !store.has_capability(capability::QUERY_NODES) {
        return page
            .child(
                FluentInfoBar::new(
                    "nodes-unsupported",
                    InfoSeverity::Informational,
                    t!("UI3-detail.members.unsupported"),
                )
                .status()
                .render(cx),
            )
            .into_any_element();
    }
    if !entry.management_available() {
        return render_management_unavailable("page-nodes", entry, cx);
    }
    let mut page = page;
    if store.is_reconnecting() {
        page = page.child(
            FluentInfoBar::new(
                "pro-members-stale",
                InfoSeverity::Warning,
                t!("UI3-detail.members.stale"),
            )
            .status()
            .render(cx),
        );
    }
    if let Some(err) = query_error_for(store, &entry.id, QueryKind::Nodes) {
        page = page.child(
            FluentInfoBar::new(
                "nodes-query-error",
                InfoSeverity::Error,
                t!(
                    "UI3-detail.network.nodes_query_error_err",
                    err = err.summary
                ),
            )
            .details(err.details)
            .render(cx),
        );
    }
    match store
        .watched
        .as_ref()
        .filter(|w| w.id == entry.id)
        .and_then(|w| w.nodes.as_deref())
    {
        Some(nodes) => page
            .child(members::full_rows_with_flow(
                entry.id.as_str(),
                nodes,
                reveal_scroll,
                flow,
                controller.clone(),
            ))
            .into_any_element(),
        None => page
            .child(loading_state(
                "nodes-loading",
                t!("UI3-detail.network.waiting_for_node_data"),
                cx,
            ))
            .into_any_element(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Column {
    Name,
    Ipv4,
    Ipv6,
    Latency,
    Loss,
    Path,
    Tunnels,
    Nat,
    Traffic,
    Version,
    Id,
}
use Column::*;

const COLUMNS: [Column; 11] = [
    Name, Ipv4, Ipv6, Latency, Loss, Path, Tunnels, Nat, Traffic, Version, Id,
];

impl Column {
    fn metadata(self) -> (&'static str, &'static str, f32) {
        match self {
            Name => ("name", t!("UI3-detail.nodes.name"), 176.),
            Ipv4 => ("ipv4", t!("UI3-detail.nodes.ipv4"), 150.),
            Ipv6 => ("ipv6", t!("UI3-detail.nodes.ipv6"), 92.),
            Latency => ("latency", t!("UI3-detail.nodes.latency"), 100.),
            Loss => ("loss", t!("UI3-detail.nodes.loss"), 54.),
            Path => ("path", t!("UI3-detail.nodes.path"), 112.),
            Tunnels => ("tunnels", t!("UI3-detail.nodes.tunnels"), 68.),
            Nat => ("nat", t!("UI3-detail.nodes.nat"), 88.),
            Traffic => ("traffic", t!("UI3-detail.nodes.traffic"), 230.),
            Version => ("version", t!("UI3-detail.nodes.version"), 64.),
            Id => ("id", t!("UI3-detail.nodes.id"), 80.),
        }
    }

    fn numeric(self, n: &Node) -> Option<u64> {
        Some(match self {
            Latency => n.latency_us.into(),
            Loss => n.loss_rate.clamp(0., 1.).to_bits(),
            Path => n.cost.into(),
            Traffic => n.rx_bytes,
            Id => n.peer_id.into(),
            _ => return None,
        })
    }

    fn value(self, n: &Node) -> String {
        match self {
            Name => {
                return if let Some(owner) = n.overlay_owner_peer_id {
                    t!("UI3-detail.nodes.overlay", id = owner)
                } else if n.hostname.is_empty() {
                    t!("UI3-detail.members.peer", id = n.peer_id)
                } else {
                    n.hostname.clone()
                };
            }
            Ipv4 if !n.ipv4_cidr.is_empty() => return n.ipv4_cidr.clone(),
            Ipv6 if !n.ipv6_cidr.is_empty() => return n.ipv6_cidr.clone(),
            Latency if n.latency_us > 0 => {
                return t!(
                    "UI3-detail.members.latency",
                    ms = format!("{:.1}", f64::from(n.latency_us) / 1000.)
                );
            }
            Loss if (!n.tunnels.is_empty() || n.loss_rate != 0.)
                && (0.0..=1.).contains(&n.loss_rate) =>
            {
                return t!(
                    "UI3-detail.nodes.percent",
                    value = format!("{:.1}", n.loss_rate * 100.)
                );
            }
            Path if n.cost == 1 => return t!("UI3-detail.members.direct").to_owned(),
            Path if n.cost > 1 => return t!("UI3-detail.nodes.relay_cost", cost = n.cost),
            Tunnels if !n.tunnels.is_empty() => return n.tunnels.join(t!("host.list_separator")),
            Nat if !n.nat_type.is_empty() => return n.nat_type.clone(),
            Traffic if n.rx_bytes != 0 || n.tx_bytes != 0 || !n.tunnels.is_empty() => {
                return t!(
                    "UI3-detail.nodes.byte_pair",
                    rx = super::traffic::format_bytes(n.rx_bytes),
                    tx = super::traffic::format_bytes(n.tx_bytes)
                );
            }
            Version if !n.version.is_empty() => return n.version.clone(),
            Id => return n.peer_id.to_string(),
            _ => {}
        }
        t!("UI3-detail.nodes.missing").to_owned()
    }
}

struct TableState {
    columns_open: bool,
    visible: BTreeSet<Column>,
}

impl Default for TableState {
    fn default() -> Self {
        Self {
            columns_open: false,
            visible: [Name, Ipv4, Latency, Path, Traffic].into_iter().collect(),
        }
    }
}

/// The room scopes expansion and transient row state. Each surface owns its
/// viewport and column preferences, even if both are displaying the same poll.
pub(crate) struct NodeTable {
    room: SharedString,
    state: Entity<TableState>,
    visible: Vec<Column>,
    flow: bool,
}

impl NodeTable {
    pub(crate) fn new(room: &SharedString, flow: bool, window: &mut Window, cx: &mut App) -> Self {
        let state =
            window.use_keyed_state((ElementId::Name(room.clone()), "node-table"), cx, |_, _| {
                TableState::default()
            });
        let prefs = state.read(cx);
        let visible = COLUMNS
            .into_iter()
            .filter(|col| prefs.visible.contains(col))
            .collect();
        Self {
            room: room.clone(),
            state,
            visible,
            flow,
        }
    }

    #[inline(never)]
    pub(crate) fn render(
        &self,
        snapshots: &[members::MemberRow],
        controller: Option<&UiController>,
        movement: Move,
        reveal_scroll: Option<ScrollHandle>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let mut rows = Vec::with_capacity(snapshots.len());
        let mut styles = Vec::with_capacity(snapshots.len());
        for row in snapshots {
            let node = &row.node;
            let cells = self
                .visible
                .iter()
                .map(|c| SharedString::from(c.value(node)))
                .collect();
            let mut fields = COLUMNS
                .iter()
                .map(|c| {
                    let mut val = c.value(node);
                    if *c == Name && node.is_self {
                        val.push_str(t!("UI3-detail.network.self"));
                    }
                    (SharedString::from(c.metadata().1), SharedString::from(val))
                })
                .collect::<Vec<_>>();
            if let Some(controller) = controller {
                fields.extend(super::sessions::node_details(controller, node.peer_id, cx));
            }
            rows.push((
                format!("node-row-{}", node.peer_id).into(),
                table::Row {
                    cells,
                    details: fields,
                },
            ));
            styles.push(RowStyle {
                tag: node
                    .is_self
                    .then(|| SharedString::from(t!("UI3-detail.network.self_tag"))),
                leaving: row.left_at,
                numeric: self.visible.iter().map(|c| c.numeric(node)).collect(),
            });
        }
        let columns = self
            .visible
            .iter()
            .enumerate()
            .map(|(ix, c)| {
                let (_, label, min_width) = c.metadata();
                let mut width = px(min_width);
                if matches!(c, Name | Ipv4 | Ipv6 | Latency | Traffic) {
                    for ((_, row), style) in rows.iter().zip(&styles) {
                        let measured = table::padded_text_width(&row.cells[ix], window);
                        // The first column also carries the own-node tag pill
                        // when present. Bound long hostnames so they cannot
                        // displace the address columns.
                        let needed = if *c == Name {
                            let tag_extra = style
                                .tag
                                .as_ref()
                                .map(|tag| table::padded_text_width(tag, window) + px(6.))
                                .unwrap_or(px(0.));
                            (measured + tag_extra).min(px(300.))
                        } else {
                            measured
                        };
                        width = width.max(needed);
                    }
                }
                table::Column {
                    label: label.into(),
                    width,
                }
            })
            .collect();
        let height = if self.flow && snapshots.len() <= 80 {
            table::FLOW_HEIGHT
        } else {
            (window.viewport_size().height - px(120.))
                .clamp(px(90.), px(430.))
                .min(px(40. + snapshots.len().min(12) as f32 * 36.))
                .max(px(60.))
        };
        let table = LiveTable {
            on_select: controller.and_then(|c| super::sessions::node_selection(c, snapshots, cx)),
            selected_id: controller.and_then(|c| super::sessions::selected_node_row_id(c, cx)),
            id: "nodes-table",
            scope: self.room.clone(),
            columns,
            rows,
            height,
            presentation: Presentation {
                columns: self.visible.iter().map(|c| c.metadata().0).collect(),
                rows: styles,
                movement,
            },
            reveal_scroll,
        };
        self.layout(table.into_any_element(), snapshots.is_empty(), cx)
    }

    #[inline(never)]
    fn layout(&self, table: AnyElement, empty: bool, cx: &App) -> AnyElement {
        let state = self.state.clone();
        let prefs = state.read(cx);
        let show_cols = prefs.columns_open;
        let mut entries = Vec::new();
        for col in COLUMNS.into_iter().filter(|c| *c != Name) {
            let (id, label, _) = col.metadata();
            let shown = prefs.visible.contains(&col);
            let state = self.state.clone();
            // The menu stays open so several columns can be chosen in a row.
            entries.push(MenuEntry::Item(
                MenuItem::new(SharedString::from(format!("nodes-toggle-{id}")), label)
                    .check(MenuCheck::Toggle(shown))
                    .on_click(move |_, window, cx| {
                        state.update(cx, |s, _| {
                            if !s.visible.remove(&col) {
                                s.visible.insert(col);
                            }
                        });
                        window.refresh();
                    }),
            ));
        }
        let dismiss = state.clone();
        let menu = menu_flyout(
            "node-column-options",
            show_cols,
            entries,
            None,
            move |window, cx| {
                dismiss.update(cx, |s, _| s.columns_open = false);
                window.refresh();
            },
            cx,
        );
        let toolbar = dropdown_button(
            "nodes-columns",
            t!("UI3-detail.nodes.columns"),
            show_cols,
            move |_, window, cx| {
                state.update(cx, |s, _| s.columns_open = !s.columns_open);
                window.refresh();
            },
            Some(menu),
            cx,
        );
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(toolbar)
            .child(table)
            .children(empty.then(|| {
                empty_state(
                    "nodes-empty",
                    "fluent/people-community.svg",
                    t!("UI3-detail.network.no_peer_nodes_reported"),
                    "",
                    None,
                    cx,
                )
            }))
            .into_any_element()
    }
}
