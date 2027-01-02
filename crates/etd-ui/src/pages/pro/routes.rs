//! The selected host's route table. A failed refresh can retain the last routes.
use super::network::{
    empty_selection, query_error_for, render_management_unavailable, selected_entry,
};
use crate::{
    i18n::t,
    kit::{
        progress::{empty_state, loading_state},
        table::{Column, LiveTable, Presentation, Row, RowStyle},
        theme_transition::Move,
        ui::{FluentInfoBar, InfoSeverity},
    },
    shell::MainView,
};
use etd_contract::QueryKind;
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    ScrollHandle, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};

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
    let model = view.controller.model.read(cx);
    let store = &model.store;
    let Some(entry) = selected_entry(model) else {
        return empty_selection(cx);
    };
    if !entry.management_available() {
        return render_management_unavailable("page-routes", entry, cx);
    }
    let routes = store
        .watched
        .as_ref()
        .filter(|w| w.id == entry.id)
        .and_then(|w| w.routes.as_deref());
    let error = query_error_for(store, &entry.id, QueryKind::Routes);
    let mut body = div()
        .id("page-routes")
        .test_support()
        .aria_label(t!("UI3-detail.network.routes_page"))
        .flex()
        .flex_col()
        .gap_2();
    if routes.is_some() && (error.is_some() || !super::overview::current(store)) {
        body = body.child(
            FluentInfoBar::new(
                "routes-last-snapshot",
                InfoSeverity::Informational,
                t!("UI3-detail.data.last_snapshot"),
            )
            .status()
            .render(cx),
        );
    }
    let failed = error.is_some();
    if let Some(err) = error {
        body = body.child(
            FluentInfoBar::new(
                "routes-query-error",
                InfoSeverity::Error,
                t!(
                    "UI3-detail.network.routes_query_error_err",
                    err = err.summary
                ),
            )
            .details(err.details)
            .render(cx),
        );
    }
    let Some(routes) = routes.filter(|r| !r.is_empty()) else {
        let hint = if routes.is_some() {
            Some(empty_state(
                "routes-empty",
                "fluent/arrow-right.svg",
                t!("UI3-detail.network.no_routes_reported"),
                "",
                None,
                cx,
            ))
        } else if !failed {
            Some(loading_state(
                "routes-loading",
                t!("UI3-detail.network.waiting_for_route_table"),
                cx,
            ))
        } else {
            None
        };
        return body.children(hint).into_any_element();
    };
    let columns = [
        (t!("UI3-detail.data.destination"), 160.),
        (t!("UI3-detail.data.ipv4"), 140.),
        (t!("UI3-detail.data.proxy"), 150.),
        (t!("UI3-detail.data.next_hop"), 110.),
        (t!("UI3-detail.data.cost"), 76.),
        (t!("UI3-detail.data.path_latency"), 130.),
    ]
    .into_iter()
    .map(|(label, width)| Column {
        label: label.into(),
        width: px(width),
    })
    .collect();
    let mut styles = Vec::with_capacity(routes.len());
    let rows = routes
        .iter()
        .map(|r| {
            styles.push(RowStyle {
                tag: None,
                leaving: None,
                numeric: vec![
                    None,
                    None,
                    None,
                    Some(r.next_hop_peer_id.into()),
                    Some(r.cost.into()),
                    Some(r.path_latency_us.into()),
                ],
            });
            let destination = if r.hostname.is_empty() {
                format!("#{}", r.peer_id)
            } else {
                format!("{} (#{})", r.hostname, r.peer_id)
            };
            let latency = if r.path_latency_us == 0 {
                "—".into()
            } else {
                t!(
                    "UI3-detail.members.latency",
                    ms = format!("{:.2}", f64::from(r.path_latency_us) / 1000.)
                )
            };
            let ipv4: gpui_kit::SharedString = if r.ipv4_cidr.is_empty() {
                "—".into()
            } else {
                r.ipv4_cidr.clone().into()
            };
            let proxy: gpui_kit::SharedString = if r.proxy_cidrs.is_empty() {
                "—".into()
            } else {
                r.proxy_cidrs.join(t!("host.list_separator")).into()
            };
            let next_hop: gpui_kit::SharedString = format!("#{}", r.next_hop_peer_id).into();
            let cost: gpui_kit::SharedString = r.cost.to_string().into();
            let latency: gpui_kit::SharedString = latency.into();
            let dest: gpui_kit::SharedString = destination.into();
            (
                format!("route-row-{}", r.peer_id).into(),
                Row {
                    cells: vec![
                        dest.clone(),
                        ipv4.clone(),
                        proxy.clone(),
                        next_hop.clone(),
                        cost.clone(),
                        latency.clone(),
                    ],
                    details: vec![
                        (t!("UI3-detail.data.destination").into(), dest),
                        (t!("UI3-detail.data.ipv4").into(), ipv4),
                        (t!("UI3-detail.data.proxy").into(), proxy),
                        (t!("UI3-detail.data.next_hop").into(), next_hop),
                        (t!("UI3-detail.data.cost").into(), cost),
                        (t!("UI3-detail.data.path_latency").into(), latency),
                    ],
                },
            )
        })
        .collect();
    body.child(LiveTable {
        on_select: None,
        selected_id: None,
        id: "routes-table",
        scope: entry.id.0.clone().into(),
        columns,
        rows,
        height: if routes.len() <= 80 {
            crate::kit::table::FLOW_HEIGHT
        } else {
            px(420.)
        },
        presentation: Presentation {
            columns: vec![
                "destination",
                "ipv4",
                "proxy",
                "next-hop",
                "cost",
                "latency",
            ],
            rows: styles,
            movement: Move::reposition(0),
        },
        reveal_scroll,
    })
    .into_any_element()
}
