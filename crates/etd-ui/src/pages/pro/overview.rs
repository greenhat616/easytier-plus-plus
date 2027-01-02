//! Overview of the host-reported state and measurements for one network.
use super::{
    network::{empty_selection, selected_entry},
    traffic::format_bytes,
};
use crate::{
    i18n::t,
    kit::{
        chart::measured_throughput,
        description::{description_list, stat_card_content, stat_card_with_note},
        theme_transition::{Arrival, arrive},
        ui::{FluentInfoBar, InfoSeverity},
    },
    model::UiModel,
    shell::MainView,
};
use etd_app::{HostLink, InstanceEntry, StateStore, SyncState};
use etd_contract::{
    Desired, QueryKind, capability,
    v1::{ManagementAccess, NoticeLevel, TrafficStats},
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    component::{ActiveTheme as _, StyledExt as _},
    div, px,
};
use jiff::{Timestamp, tz::TimeZone};

const UNKNOWN: &str = "—";

pub(super) fn current(store: &StateStore) -> bool {
    store.link == HostLink::Connected
        && store.sync == SyncState::Synced
        && store.negotiated.is_some()
        && store.unverified_host.is_none()
        && !store.session_host_exited
}

pub(super) fn timestamp(ms: i64) -> Option<String> {
    calendar_timestamp(ms, TimeZone::system())
}

fn calendar_timestamp(ms: i64, zone: TimeZone) -> Option<String> {
    if ms <= 0 {
        return None;
    }
    let utc_fallback = zone.is_unknown();
    let local = Timestamp::from_millisecond(ms)
        .ok()?
        .to_zoned_datetime(zone);
    let mut date = t!(
        "UI3-detail.data.calendar_time",
        year = local.year(),
        month = local.month(),
        day = local.day(),
        time = local.strftime("%H:%M:%S").to_string()
    );
    if utc_fallback {
        date.push_str(" UTC");
    }
    Some(date)
}

fn state_time(since: i64, now: i64, fresh: bool) -> Option<String> {
    if since <= 0 || since > now {
        return None;
    }
    if !fresh {
        return timestamp(since).map(|at| t!("UI3-detail.data.since", at = at));
    }
    let seconds = (now - since) / 1000;
    Some(match seconds {
        0..60 => t!("UI3-detail.data.elapsed_seconds", seconds = seconds),
        60..3600 => t!("UI3-detail.data.elapsed_minutes", minutes = seconds / 60),
        _ => t!(
            "UI3-detail.data.elapsed_hours",
            hours = seconds / 3600,
            minutes = seconds / 60 % 60
        ),
    })
}

fn last_exit(entry: &InstanceEntry) -> String {
    let event = entry
        .last_exit
        .as_ref()
        .and_then(|event| event.exit.as_ref());
    let snapshot = entry.status.as_ref().and_then(|s| s.last_exit.as_ref());
    let Some(exit) = event
        .into_iter()
        .chain(snapshot)
        .max_by_key(|e| e.at_unix_ms)
    else {
        return UNKNOWN.into();
    };
    let mut fields = vec![
        if exit.abnormal {
            t!("UI3-detail.data.exit_abnormal")
        } else {
            t!("UI3-detail.data.exit_normal")
        }
        .to_owned(),
    ];
    if let Some(code) = exit.code {
        fields.push(t!("UI1-ui.exit_code", code = code));
    }
    if let Some(signal) = exit.signal {
        fields.push(t!("UI3-detail.data.signal", signal = signal));
    }
    fields.extend(timestamp(exit.at_unix_ms));
    fields.join(" · ")
}

fn statistic(id: &'static str, order: usize, min_width: f32, card: AnyElement) -> AnyElement {
    div()
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .flex_basis(px(min_width))
        .min_w_0()
        .max_w_full()
        .child(arrive(
            format!("{id}-entrance"),
            Arrival::Entrance {
                order,
                stagger: true,
            },
            card,
        ))
        .into_any_element()
}

fn address_card(primary: SharedString, note: Option<SharedString>, cx: &App) -> AnyElement {
    let title = t!("UI3-detail.network.addresses");
    let summary = match &note {
        Some(note) => format!("{title} · {primary} · {note}"),
        None => format!("{title} · {primary}"),
    };
    let has_address = primary.as_ref() != UNKNOWN;
    let mut value = div()
        .id("overview-address-value")
        .test_support()
        .aria_label(primary.clone())
        .flex_1()
        .min_w_0()
        .truncate()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(px(18.))
        .line_height(px(24.))
        .font_semibold();
    if has_address {
        value = value
            .tooltip(crate::kit::feedback::fluent_tooltip(primary.clone()))
            .tooltip_show_delay(crate::kit::feedback::TOOLTIP_SHOW_DELAY);
    }
    let copy = has_address.then(|| {
        div()
            .flex_shrink_0()
            .child(crate::kit::feedback::copy_button(
                "overview-address-copy",
                t!("kit.copy_value"),
                t!("UI3-detail.members.copied"),
                primary.clone(),
            ))
    });
    let content = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(value.child(primary))
                .children(copy),
        )
        .children(note.map(|note| {
            // Keep secondary dual-stack addresses (e.g. IPv6 beside primary IPv4)
            // readable without hard truncation, and expose the full note on hover.
            div()
                .id("overview-address-note")
                .test_support()
                .aria_label(note.clone())
                .tooltip(crate::kit::feedback::fluent_tooltip(note.clone()))
                .tooltip_show_delay(crate::kit::feedback::TOOLTIP_SHOW_DELAY)
                .w_full()
                .min_w_0()
                .text_xs()
                .text_color(crate::theme::text_secondary(cx))
                .child(note)
        }));
    stat_card_content("overview-address", title.into(), summary, content, cx)
}

fn traffic_card(
    stats: Option<&TrafficStats>,
    rate: Option<&etd_app::pro::telemetry::ThroughputSample>,
    cx: &App,
) -> AnyElement {
    let title = t!("UI3-detail.data.cumulative");
    let Some(stats) = stats else {
        return stat_card_with_note("overview-traffic", title.into(), UNKNOWN.into(), None, cx);
    };
    let mut summary = title.to_owned();
    let mut content = div().flex().flex_col().gap_1();
    for (id, label, arrow, bytes, per_second) in [
        (
            "overview-traffic-rx",
            t!("kit.received"),
            "↓",
            stats.rx_bytes,
            rate.map(|s| s.rx_bytes_per_second),
        ),
        (
            "overview-traffic-tx",
            t!("kit.sent"),
            "↑",
            stats.tx_bytes,
            rate.map(|s| s.tx_bytes_per_second),
        ),
    ] {
        let total = format_bytes(bytes);
        let measured_rate = per_second.map(rate_label);
        let direction = match &measured_rate {
            Some(rate) => format!("{label} {total} · {rate}"),
            None => format!("{label} {total}"),
        };
        summary.push_str(&format!(" · {direction}"));
        content = content.child(
            div()
                .id(id)
                .test_support()
                .aria_label(direction)
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_2()
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-total")))
                        .test_support()
                        .whitespace_nowrap()
                        .text_size(px(18.))
                        .line_height(px(24.))
                        .font_semibold()
                        .child(format!("{arrow} {total}")),
                )
                .children(measured_rate.map(|rate| {
                    div()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(crate::theme::text_secondary(cx))
                        .child(rate)
                })),
        );
    }
    stat_card_content("overview-traffic", title.into(), summary, content, cx)
}

#[inline(never)]
pub(crate) fn render(view: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let model = view.controller.model.read(cx);
    let store = &model.store;
    let Some(entry) = selected_entry(model) else {
        return empty_selection(cx);
    };
    let status = entry.status.as_ref();
    let spec = entry.desired.as_ref().and_then(|d| d.spec.as_ref());
    let watch = store
        .watched
        .as_ref()
        .filter(|w| w.id == entry.id && entry.management_available());
    let traffic = watch.filter(|_| store.has_capability(capability::QUERY_TRAFFIC));
    let stats = traffic.and_then(|w| w.traffic.as_ref());
    let fresh = current(store);
    let failed = |kind| watch.is_some_and(|w| w.errors.iter().any(|(k, _)| *k == kind));
    let rate = traffic
        .filter(|_| fresh && stats.is_some() && !failed(QueryKind::Traffic))
        .and_then(|w| w.throughput.samples.back());
    let local = watch
        .filter(|_| store.has_capability(capability::QUERY_NODES))
        .and_then(|w| w.nodes.as_ref())
        .and_then(|nodes| nodes.iter().find(|node| node.is_self));
    let condition = UiModel::condition_label(entry.condition());
    let desired = match entry.desired_state() {
        Desired::Running => t!("state.running"),
        Desired::Stopped => t!("state.stopped"),
        Desired::Unspecified => t!("UI3-detail.network.unspecified"),
    };
    let since = status.and_then(|s| {
        state_time(
            s.state_since_unix_ms,
            jiff::Timestamp::now().as_millisecond(),
            fresh,
        )
    });
    let addresses = status.map(|s| s.addresses.as_slice()).unwrap_or_default();
    let iface = status
        .map(|s| s.interface_name.as_str())
        .filter(|s| !s.is_empty());
    let addr_note = iface
        .into_iter()
        .chain(addresses.iter().skip(1).map(String::as_str))
        .collect::<Vec<_>>()
        .join(" · ");
    let cards = div()
        .flex()
        .flex_wrap()
        .gap_3()
        .child(statistic(
            "overview-state",
            0,
            155.,
            stat_card_with_note(
                "overview-state",
                t!("UI3-detail.network.state").into(),
                condition.into(),
                since.map(Into::into),
                cx,
            ),
        ))
        .child(statistic(
            "overview-address",
            1,
            252.,
            address_card(
                addresses
                    .first()
                    .cloned()
                    .unwrap_or_else(|| UNKNOWN.to_owned())
                    .into(),
                (!addr_note.is_empty()).then(|| addr_note.into()),
                cx,
            ),
        ))
        .child(statistic(
            "overview-traffic",
            2,
            196.,
            traffic_card(stats, rate, cx),
        ));
    let management = status.map_or(UNKNOWN, |s| match s.management() {
        ManagementAccess::Available => t!("UI3-detail.network.available"),
        ManagementAccess::Pending => t!("UI3-detail.network.pending"),
        ManagementAccess::DenyAll => t!("UI3-detail.network.deny_all"),
        ManagementAccess::LifecycleOnly => t!("UI3-detail.network.lifecycle_only"),
        _ => t!("UI3-detail.network.unspecified"),
    });
    let endpoint_role = store.negotiated.as_ref().is_some_and(|n| {
        matches!(
            n.role,
            etd_contract::Role::Control | etd_contract::Role::Admin
        )
    });
    let listeners = spec.filter(|_| endpoint_role).map(|s| {
        if s.no_listener {
            t!("UI3-detail.network.disabled").into()
        } else if s.listeners.is_empty() {
            t!("UI3-detail.network.dial_out_only").into()
        } else {
            s.listeners.join(t!("host.list_separator"))
        }
    });
    let fields = [
        (t!("UI3-detail.network.desired"), Some(desired.to_owned())),
        (
            t!("UI3-detail.network.management_access"),
            Some(management.to_owned()),
        ),
        (
            t!("UI3-detail.network.core_version"),
            status
                .map(|s| s.core_version.clone())
                .filter(|s| !s.is_empty()),
        ),
        (
            t!("UI3-detail.network.epoch"),
            status.map(|s| s.epoch.to_string()),
        ),
        (
            t!("UI3-detail.data.restarts"),
            status.map(|s| s.restart_attempt.to_string()),
        ),
        (t!("UI3-detail.data.last_exit"), Some(last_exit(entry))),
        (t!("UI3-editor.listeners"), listeners),
        (
            t!("UI3-detail.data.residues"),
            status.map(|s| s.open_residues.to_string()),
        ),
        (
            t!("UI3-detail.data.nat"),
            local.map(|n| n.nat_type.clone()).filter(|s| !s.is_empty()),
        ),
        (
            t!("UI3-detail.data.peer_id"),
            local.map(|n| n.peer_id.to_string()),
        ),
    ];
    let mut body = div()
        .id("page-overview")
        .test_support()
        .aria_label(SharedString::from(t!(
            "UI3-detail.network.overview_summary",
            condition = condition,
            desired = desired
        )))
        .flex()
        .flex_col()
        .gap_3();
    if !fresh
        || (stats.is_some() && failed(QueryKind::Traffic))
        || (local.is_some() && failed(QueryKind::Nodes))
    {
        body = body.child(
            FluentInfoBar::new(
                "overview-last-snapshot",
                InfoSeverity::Informational,
                t!("UI3-detail.data.last_snapshot"),
            )
            .status()
            .render(cx),
        );
    }
    body = body.child(cards);
    let mut details = div().flex().flex_wrap().items_start().gap_3();
    if entry.management_available() && store.has_capability(capability::QUERY_TRAFFIC) {
        let empty = Default::default();
        let series = traffic.map_or(&empty, |watch| &watch.throughput);
        details = details.child(div().flex_1().min_w(px(280.)).child(measured_throughput(
            "overview-throughput",
            series,
            cx,
        )));
    }
    let mut facts = crate::kit::layout::card("overview-facts", cx)
        .flex_1()
        .min_w(px(260.))
        .child(description_list(
            "overview-fields",
            fields
                .into_iter()
                .chain(
                    entry
                        .notice
                        .is_none()
                        .then_some((t!("UI3-detail.network.latest_notice"), None)),
                )
                .map(|(k, v)| (k.into(), v.unwrap_or_else(|| UNKNOWN.into()).into())),
            cx,
        ));
    if let Some(notice) = &entry.notice {
        let diagnostic = crate::i18n::host::network_notice(notice, store);
        let severity = match notice.level() {
            NoticeLevel::Error => InfoSeverity::Error,
            NoticeLevel::Warning => InfoSeverity::Warning,
            _ => InfoSeverity::Informational,
        };
        facts = facts.child(
            FluentInfoBar::new("overview-notice", severity, diagnostic.summary)
                .title(t!("UI3-detail.network.latest_notice"))
                .details(diagnostic.details)
                .status()
                .render(cx),
        );
    }
    body.child(details.child(facts))
        .child(super::sessions::overview(&view.controller, cx))
        .into_any_element()
}

fn rate_label(bytes: f64) -> String {
    if bytes >= 1_048_576. {
        format!("{:.2} MiB/s", bytes / 1_048_576.)
    } else if bytes >= 1024. {
        format!("{:.2} KiB/s", bytes / 1024.)
    } else {
        format!("{bytes:.2} B/s")
    }
}

/// The saved configuration's main fields as a description list.
pub(super) fn config_list(
    spec: &etd_contract::NetworkSpec,
    live: bool,
    cx: &Context<MainView>,
) -> AnyElement {
    let mut fields: Vec<(SharedString, SharedString)> = vec![(
        t!("UI3-editor.network_name_label").into(),
        spec.network_name.clone().into(),
    )];
    if live {
        fields.push((
            t!("UI3-editor.network_secret").into(),
            if spec.network_secret_set {
                t!("UI3-detail.network.secret_configured")
            } else {
                t!("UI3-detail.network.none")
            }
            .into(),
        ));
    }
    fields.push((
        t!("UI3-editor.peers").into(),
        if spec.peers.is_empty() {
            "—".to_owned()
        } else {
            spec.peers.join(t!("host.list_separator"))
        }
        .into(),
    ));
    fields.push((
        t!("UI3-editor.listeners").into(),
        if spec.no_listener {
            t!("UI3-detail.network.disabled").to_owned()
        } else if spec.listeners.is_empty() {
            t!("UI3-detail.network.dial_out_only").to_owned()
        } else {
            spec.listeners.join(t!("host.list_separator"))
        }
        .into(),
    ));
    description_list("configuration-fields", fields, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_exit_uses_the_local_calendar_date_and_clock() {
        use etd_contract::{
            InstanceId,
            v1::{ExitInfo, InstanceExited},
        };
        let instant = "2026-01-01T22:09:12Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        let east = TimeZone::fixed(jiff::tz::Offset::constant(8));
        assert_eq!(
            calendar_timestamp(instant, east),
            Some(t!(
                "UI3-detail.data.calendar_time",
                year = 2026,
                month = 1,
                day = 2,
                time = "06:09:12"
            ))
        );
        let mut entry = InstanceEntry::new(InstanceId("a".into()));
        entry.last_exit = Some(InstanceExited {
            exit: Some(ExitInfo {
                at_unix_ms: instant,
                ..Default::default()
            }),
            ..Default::default()
        });
        let exit = last_exit(&entry);
        assert!(exit.ends_with(&timestamp(instant).unwrap()));
        assert!(!exit.contains("T22:09:12Z"));
    }

    #[test]
    fn current_state_reports_elapsed_time_and_stale_state_reports_its_timestamp() {
        let since = 1_700_000_000_000;
        let now = since + (2 * 60 + 14) * 60_000;
        assert_eq!(
            state_time(since, now, true),
            Some(t!("UI3-detail.data.elapsed_hours", hours = 2, minutes = 14))
        );
        assert_eq!(
            state_time(since, now, false),
            Some(t!("UI3-detail.data.since", at = timestamp(since).unwrap()))
        );
        assert_eq!(state_time(0, now, true), None);
        assert_eq!(state_time(now + 1000, now, true), None);
    }

    #[gpui_kit::test]
    fn address_card_keeps_ipv4_ipv6_and_narrow_parent_on_single_line(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{
            AppContext as _, Bounds, Render, WindowBounds, WindowOptions, size,
            test::TestWindowExt as _,
        };

        struct AddressCardDemo {
            primary: SharedString,
            note: SharedString,
            container_width: f32,
        }
        impl Render for AddressCardDemo {
            fn render(
                &mut self,
                _: &mut gpui_kit::Window,
                cx: &mut Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                div()
                    .id("address-host")
                    .test_support()
                    .w(px(self.container_width))
                    .flex()
                    .flex_wrap()
                    .child(statistic(
                        "overview-address",
                        1,
                        252.,
                        address_card(self.primary.clone(), Some(self.note.clone()), cx),
                    ))
            }
        }

        let long_ipv6 = "2001:1234:5678:9012:1111:2222:33:444/64";
        let dual_stack_note = format!("etd-10794ec2 · {long_ipv6}");
        let cases: [(&str, &str, f32); 7] = [
            ("10.126.126.232/24", "etd-10794ec2", 252.0),
            ("255.255.255.255/32", "etd-10794ec2", 252.0),
            (long_ipv6, "etd-10794ec2", 252.0),
            (long_ipv6, "etd-10794ec2", 160.0),
            ("255.255.255.255/32", "etd-10794ec2", 160.0),
            ("10.126.126.232/24", dual_stack_note.as_str(), 252.0),
            ("10.126.126.232/24", dual_stack_note.as_str(), 160.0),
        ];

        for (addr, note_text, width) in cases {
            let note_owned: SharedString = note_text.to_owned().into();
            let note_for_window = note_owned.clone();
            let open = cx.update(|cx| {
                gpui_kit::init(cx);
                cx.set_reduce_motion(true);
                crate::theme::install_palette(cx);
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Default::default(),
                            size: size(px(360.), px(240.)),
                        })),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| {
                        cx.new(|_| AddressCardDemo {
                            primary: addr.into(),
                            note: note_for_window,
                            container_width: width,
                        })
                    },
                )
            });
            let (handle, _) = cx.foreground_executor().block_test(open).unwrap();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let host = window.find("address-host").bounds();
                let card = window.find("overview-address");
                let card_bounds = card.bounds();
                assert!(
                    card.label().unwrap().contains(addr),
                    "card aria_label must keep full address {addr}"
                );
                assert!(
                    card_bounds.right() <= host.right() + px(0.5),
                    "card overflowed narrow parent (width={width}): card={card_bounds:?} host={host:?}"
                );
                let value = window.find("overview-address-value");
                let value_bounds = value.bounds();
                assert_eq!(value.label(), Some(addr));
                assert!(
                    value_bounds.size.height <= px(28.),
                    "address {addr} wrapped onto multiple lines at width={width}: {value_bounds:?}"
                );
                let copy_bounds = window.find("overview-address-copy").bounds();
                assert!(
                    value_bounds.right() <= copy_bounds.left() + px(0.5),
                    "address value collided with copy button at width={width}: value={value_bounds:?} copy={copy_bounds:?}"
                );
                assert!(
                    copy_bounds.right() <= card_bounds.right() + px(0.5),
                    "copy button overflowed card at width={width}: copy={copy_bounds:?} card={card_bounds:?}"
                );
                let note = window.find("overview-address-note");
                let note_bounds = note.bounds();
                assert_eq!(note.label(), Some(note_owned.as_ref()));
                assert!(
                    note_bounds.right() <= card_bounds.right() + px(0.5),
                    "address note overflowed card at width={width}: note={note_bounds:?} card={card_bounds:?}"
                );
                if note_owned.contains(long_ipv6) {
                    assert!(
                        note_bounds.size.height > px(20.),
                        "dual-stack note should wrap to keep the secondary IPv6 visible rather than truncating to one line: {note_bounds:?}"
                    );
                }
                window.click("overview-address-copy", cx);
                window.render_frame(cx);
                assert_eq!(
                    cx.read_from_clipboard().and_then(|item| item.text()),
                    Some(addr.to_owned()),
                    "copy button must copy the full untruncated address {addr}"
                );
            })
            .unwrap();
        }
    }
}
