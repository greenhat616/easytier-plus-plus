//! Diagnostic payloads already authorized for this network, run and role.
use crate::{
    i18n::t,
    kit::{
        controls::settings_expander,
        description::{PropertyRow, description_list, property_list},
        feedback::copy_button,
        navigation::InfoBadge,
        progress::empty_state,
        table::{Column, FLOW_HEIGHT, LiveTable, Presentation, Row, RowStyle, padded_text_width},
        theme_transition::Move,
        ui::{BtnStyle, action_button},
    },
    pages::pro::{overview::timestamp, traffic::format_bytes},
    theme,
};
use etd_app::pro::diagnostics::{
    DiagnosticKind as Kind, DiagnosticPayload as Payload, DiagnosticSample,
};
use etd_contract::v1::{
    AclHitList, ConnectionDetail, ConnectionList, LocalNode, NatClass, PortalState,
    PortalStatusList, ProxySessionList, ProxySide, ProxyState, ProxyTransport, SocketEndpoint,
};
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    SharedString, Styled as _, TestSupportExt as _, Window,
    component::{ActiveTheme as _, Size, StyledExt as _, button::ButtonVariant},
    div, px,
};
use std::{
    collections::{BTreeSet, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
    net::{IpAddr, SocketAddr},
    rc::Rc,
};

pub(super) fn socket(endpoint: Option<&SocketEndpoint>) -> String {
    endpoint
        .and_then(|e| {
            Some(SocketAddr::new(
                e.ip.parse().ok()?,
                u16::try_from(e.port).ok()?,
            ))
        })
        .map_or_else(|| "—".into(), |s| s.to_string())
}

/// Semantic priority tier for local interface / public IP lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum IpTier {
    /// Routable private or global IPv4 addresses.
    Ipv4,
    /// Global unicast IPv6 addresses.
    GlobalIpv6,
    /// Low-priority link-local (`169.254.0.0/16`, `fe80::/10`), ULA (`fc00::/7`),
    /// Teredo (`2001::/32`), loopback, or unspecified addresses.
    LowPriority,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GroupedIps {
    pub ipv4: Vec<String>,
    pub global_ipv6: Vec<String>,
    pub low_priority: Vec<String>,
}

impl GroupedIps {
    pub(super) fn total(&self) -> usize {
        self.ipv4.len() + self.global_ipv6.len() + self.low_priority.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.total() == 0
    }

    pub(super) fn ordered_all(&self) -> Vec<String> {
        self.ipv4
            .iter()
            .chain(&self.global_ipv6)
            .chain(&self.low_priority)
            .cloned()
            .collect()
    }

    /// Up to two representative high-priority addresses for collapsed summaries.
    pub(super) fn summary_sample(&self) -> String {
        let mut picks = Vec::new();
        if let Some(first_v4) = self.ipv4.first() {
            picks.push(first_v4.as_str());
        }
        if let Some(first_v6) = self.global_ipv6.first() {
            picks.push(first_v6.as_str());
        }
        if picks.len() < 2 {
            for addr in self
                .ipv4
                .iter()
                .skip(1)
                .chain(self.global_ipv6.iter().skip(1))
                .chain(&self.low_priority)
            {
                if picks.len() >= 2 {
                    break;
                }
                picks.push(addr.as_str());
            }
        }
        picks.join(" · ")
    }
}

pub(super) fn classify_ip(ip: IpAddr) -> IpTier {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_link_local()
                || v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
            {
                IpTier::LowPriority
            } else {
                IpTier::Ipv4
            }
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            let is_link_local = (seg[0] & 0xffc0) == 0xfe80;
            let is_ula = (seg[0] & 0xfe00) == 0xfc00;
            let is_teredo = seg[0] == 0x2001 && seg[1] == 0x0000;
            if v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_link_local
                || is_ula
                || is_teredo
            {
                IpTier::LowPriority
            } else {
                IpTier::GlobalIpv6
            }
        }
    }
}

/// Parses, deduplicates, and groups IP addresses by semantic priority.
pub(super) fn group_ips(values: &[String]) -> GroupedIps {
    let mut seen = BTreeSet::new();
    let mut out = GroupedIps {
        ipv4: Vec::new(),
        global_ipv6: Vec::new(),
        low_priority: Vec::new(),
    };
    for raw in values {
        let Ok(ip) = raw.parse::<IpAddr>() else {
            continue;
        };
        let normalized = ip.to_string();
        if !seen.insert(normalized.clone()) {
            continue;
        }
        match classify_ip(ip) {
            IpTier::Ipv4 => out.ipv4.push(normalized),
            IpTier::GlobalIpv6 => out.global_ipv6.push(normalized),
            IpTier::LowPriority => out.low_priority.push(normalized),
        }
    }
    out
}

fn source(proto: ProxyTransport, side: ProxySide) -> String {
    let proto = match proto {
        ProxyTransport::Tcp => "TCP",
        ProxyTransport::Quic => "QUIC",
        ProxyTransport::Kcp => "KCP",
        _ => "—",
    };
    let side = match side {
        ProxySide::Client => t!("CC-ui.client"),
        ProxySide::Server => t!("CC-ui.server"),
        ProxySide::Native => t!("CC-ui.native"),
        _ => "—",
    };
    t!("CC-ui.source", protocol = proto, side = side)
}

fn nat(value: NatClass) -> &'static str {
    match value {
        NatClass::Open => t!("CC-ui.nat_open"),
        NatClass::NoPat => t!("CC-ui.nat_no_pat"),
        NatClass::FullCone => t!("CC-ui.nat_full"),
        NatClass::Restricted => t!("CC-ui.nat_restricted"),
        NatClass::PortRestricted => t!("CC-ui.nat_port"),
        NatClass::Symmetric => t!("CC-ui.nat_sym"),
        NatClass::SymUdpFirewall => t!("CC-ui.nat_firewall"),
        NatClass::EasyInc => t!("CC-ui.nat_inc"),
        NatClass::EasyDec => t!("CC-ui.nat_dec"),
        _ => "—",
    }
}

pub(super) fn contents(
    kind: Kind,
    sample: &DiagnosticSample,
    viewer: bool,
    scope: SharedString,
    cx: &App,
) -> AnyElement {
    match (kind, &sample.payload) {
        (Kind::LocalNode, Payload::LocalNode(n)) if !viewer => local_node(n, cx),
        (Kind::Connections(peer), Payload::Connections(v)) if !viewer => {
            let defaults = ConnectionColumn::defaults();
            connections_table(peer, v, &defaults, scope, cx)
        }
        (Kind::ProxySessions, Payload::ProxySessions(v)) if !viewer => proxy_sessions(v, scope, cx),
        (Kind::AclHits, Payload::AclHits(v)) => acl_hits(v, viewer, scope, cx),
        (Kind::PortalDevices, Payload::PortalDevices(v)) => portal_devices(v, viewer, scope, cx),
        _ => div().child(t!("CC-ui.invalid")).into_any_element(),
    }
}

fn ip_copy_row(id: SharedString, addr: String, cx: &App) -> AnyElement {
    let mono = cx.theme().mono_font_family.clone();
    div()
        .id(id.clone())
        .test_support()
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(mono)
                .text_size(px(13.))
                .line_height(px(18.))
                .child(addr.clone()),
        )
        .child(copy_button(
            SharedString::from(format!("{id}-copy")),
            t!("kit.copy_value"),
            t!("kit.log_copied"),
            addr,
        ))
        .into_any_element()
}

#[derive(Default)]
struct IpExpanderState {
    expanded: bool,
    show_low: bool,
}

#[derive(IntoElement)]
struct IpListExpander {
    id: &'static str,
    title: &'static str,
    grouped: GroupedIps,
}

impl RenderOnce for IpListExpander {
    #[inline(never)]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(
            SharedString::from(format!("{}-ip-exp", self.id)),
            cx,
            |_, _| IpExpanderState::default(),
        );
        let snap = state.read(cx);
        let expanded = snap.expanded;
        let show_low = snap.show_low;
        let total = self.grouped.total();
        let all_joined = self.grouped.ordered_all().join("\n");
        let description = t!(
            "CC-ui.ip_summary_more",
            sample = self.grouped.summary_sample(),
            count = total
        );
        let badge = InfoBadge::Count(total).render(
            SharedString::from(format!("{}-count", self.id)),
            SharedString::from(total.to_string()),
            cx,
        );
        let copy_all = copy_button(
            SharedString::from(format!("{}-copy-all", self.id)),
            t!("CC-ui.copy_all"),
            t!("kit.log_copied"),
            all_joined,
        );
        let header_content = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(badge)
            .child(copy_all)
            .into_any_element();

        let mut items: Vec<AnyElement> = Vec::new();
        let mut push_group = |slug: &'static str, heading: String, addrs: &[String]| {
            if addrs.is_empty() {
                return;
            }
            let mut block = div().w_full().min_w_0().flex().flex_col().gap_1().child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_semibold()
                    .text_color(theme::text_secondary(cx))
                    .child(heading),
            );
            for (ix, addr) in addrs.iter().enumerate() {
                block = block.child(ip_copy_row(
                    SharedString::from(format!("{}-{slug}-{ix}", self.id)),
                    addr.clone(),
                    cx,
                ));
            }
            items.push(block.into_any_element());
        };

        push_group(
            "ipv4",
            t!("CC-ui.ip_group_ipv4", count = self.grouped.ipv4.len()),
            &self.grouped.ipv4,
        );
        push_group(
            "ipv6",
            t!(
                "CC-ui.ip_group_ipv6",
                count = self.grouped.global_ipv6.len()
            ),
            &self.grouped.global_ipv6,
        );

        if !self.grouped.low_priority.is_empty() {
            let low_count = self.grouped.low_priority.len();
            let toggle_state = state.clone();
            let toggle_label = if show_low {
                t!("CC-ui.ip_hide_low").to_owned()
            } else {
                t!("CC-ui.ip_show_low", count = low_count)
            };
            let mut low_block = div().w_full().min_w_0().flex().flex_col().gap_1().child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_semibold()
                            .text_color(theme::text_secondary(cx))
                            .child(t!("CC-ui.ip_group_low", count = low_count)),
                    )
                    .child(action_button(
                        SharedString::from(format!("{}-toggle-low", self.id)),
                        toggle_label,
                        BtnStyle::new(ButtonVariant::Ghost, Size::Small),
                        move |_, window, cx| {
                            toggle_state.update(cx, |s, _| s.show_low = !s.show_low);
                            window.refresh();
                        },
                    )),
            );
            if show_low {
                for (ix, addr) in self.grouped.low_priority.iter().enumerate() {
                    low_block = low_block.child(ip_copy_row(
                        SharedString::from(format!("{}-low-{ix}", self.id)),
                        addr.clone(),
                        cx,
                    ));
                }
            }
            items.push(low_block.into_any_element());
        }

        let toggle_exp = state.clone();
        settings_expander(
            self.id,
            Some("fluent/globe.svg"),
            self.title,
            Some(description.into()),
            Some(header_content),
            expanded,
            Rc::new(move |_, window, cx| {
                toggle_exp.update(cx, |s, _| s.expanded = !s.expanded);
                window.refresh();
            }),
            items,
            cx,
        )
    }
}

fn ip_section(
    id: &'static str,
    title: &'static str,
    grouped: GroupedIps,
    cx: &App,
) -> Option<AnyElement> {
    if grouped.is_empty() {
        return None;
    }
    if grouped.total() <= 3 {
        let all = grouped.ordered_all();
        let mut rows = div().flex_1().min_w(px(140.)).flex().flex_col().gap(px(2.));
        for (ix, addr) in all.into_iter().enumerate() {
            rows = rows.child(ip_copy_row(
                SharedString::from(format!("{id}-short-{ix}")),
                addr,
                cx,
            ));
        }
        return Some(
            div()
                .id(id)
                .test_support()
                .w_full()
                .min_w_0()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap_x(px(16.))
                .gap_y(px(2.))
                .py(px(3.))
                .text_size(px(14.))
                .line_height(px(20.))
                .child(
                    div()
                        .w(px(168.))
                        .flex_shrink_0()
                        .text_color(theme::text_secondary(cx))
                        .child(title),
                )
                .child(rows)
                .into_any_element(),
        );
    }
    Some(IpListExpander { id, title, grouped }.into_any_element())
}

fn local_node(n: &LocalNode, cx: &App) -> AnyElement {
    let listeners = n
        .listeners
        .iter()
        .filter_map(|s| {
            let (protocol, address) = s.split_once("://")?;
            let address: SocketAddr = address.parse().ok()?;
            protocol
                .chars()
                .all(|c| c.is_ascii_alphanumeric())
                .then(|| format!("{protocol}://{address}"))
        })
        .collect::<Vec<_>>();
    let public_grouped = group_ips(&n.public_ips);
    let iface_grouped = group_ips(&n.interface_ips);

    let mut summary_lines = vec![format!("{}: {}", t!("UI3-detail.data.peer_id"), n.peer_id)];
    if !public_grouped.is_empty() {
        summary_lines.push(format!(
            "{}: {}",
            t!("UI3-detail.data.public_address"),
            public_grouped.ordered_all().join(", ")
        ));
    }
    if !iface_grouped.is_empty() {
        summary_lines.push(format!(
            "{}: {}",
            t!("CC-ui.interfaces"),
            iface_grouped.ordered_all().join(", ")
        ));
    }
    if !listeners.is_empty() {
        summary_lines.push(format!(
            "{}: {}",
            t!("UI3-editor.listeners"),
            listeners.join(", ")
        ));
    }
    summary_lines.push(format!("{}: {}", t!("CC-ui.udp_nat"), nat(n.udp_nat())));
    summary_lines.push(format!("{}: {}", t!("CC-ui.tcp_nat"), nat(n.tcp_nat())));

    let mut core_fields = vec![PropertyRow {
        label: t!("UI3-detail.data.peer_id").into(),
        value: n.peer_id.to_string().into(),
        mono: true,
    }];
    if public_grouped.is_empty() {
        core_fields.push(PropertyRow {
            label: t!("UI3-detail.data.public_address").into(),
            value: "—".into(),
            mono: false,
        });
    }
    if iface_grouped.is_empty() {
        core_fields.push(PropertyRow {
            label: t!("CC-ui.interfaces").into(),
            value: "—".into(),
            mono: false,
        });
    }
    core_fields.push(PropertyRow {
        label: t!("UI3-editor.listeners").into(),
        value: if listeners.is_empty() {
            "—".into()
        } else {
            listeners.join("\n").into()
        },
        mono: !listeners.is_empty(),
    });
    core_fields.push(PropertyRow {
        label: t!("CC-ui.udp_nat").into(),
        value: nat(n.udp_nat()).into(),
        mono: false,
    });
    core_fields.push(PropertyRow {
        label: t!("CC-ui.tcp_nat").into(),
        value: nat(n.tcp_nat()).into(),
        mono: false,
    });

    let copy_summary = copy_button(
        "cc-local-copy-all",
        t!("CC-ui.copy_local_summary"),
        t!("kit.log_copied"),
        summary_lines.join("\n"),
    );

    div()
        .id("cc-local-fields")
        .test_support()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_row()
                .items_start()
                .gap_2()
                .child(div().flex_1().min_w_0().child(property_list(
                    "cc-local-core",
                    core_fields,
                    cx,
                )))
                .child(copy_summary),
        )
        .children(ip_section(
            "cc-local-public-ips",
            t!("UI3-detail.data.public_address"),
            public_grouped,
            cx,
        ))
        .children(ip_section(
            "cc-local-interface-ips",
            t!("CC-ui.interfaces"),
            iface_grouped,
            cx,
        ))
        .into_any_element()
}

/// Real columns of [`ConnectionDetail`] in the Connections `TableView`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ConnectionColumn {
    Protocol,
    Local,
    Remote,
    Latency,
    State,
    Side,
    Loss,
    Received,
    Sent,
}

impl ConnectionColumn {
    pub(super) const ALL: [Self; 9] = [
        Self::Protocol,
        Self::Local,
        Self::Remote,
        Self::Latency,
        Self::State,
        Self::Side,
        Self::Loss,
        Self::Received,
        Self::Sent,
    ];

    pub(super) fn defaults() -> BTreeSet<Self> {
        [
            Self::Protocol,
            Self::Local,
            Self::Remote,
            Self::Latency,
            Self::State,
            Self::Side,
        ]
        .into_iter()
        .collect()
    }

    pub(super) fn metadata(self) -> (&'static str, &'static str, f32) {
        match self {
            Self::Protocol => ("protocol", t!("CC-ui.protocol"), 76.),
            Self::Local => ("local", t!("CC-ui.local_address"), 224.),
            Self::Remote => ("remote", t!("CC-ui.remote_address"), 224.),
            Self::Latency => ("latency", t!("UI3-detail.nodes.latency"), 96.),
            Self::State => ("conn-state", t!("UI3-detail.network.state"), 104.),
            Self::Side => ("side", t!("CC-ui.side"), 84.),
            Self::Loss => ("loss", t!("UI3-detail.nodes.loss"), 78.),
            Self::Received => ("rx", t!("CC-ui.received"), 100.),
            Self::Sent => ("tx", t!("CC-ui.sent"), 100.),
        }
    }

    fn value(self, r: &ConnectionDetail) -> String {
        match self {
            Self::Protocol => r.protocol.clone(),
            Self::Local => socket(r.local.as_ref()),
            Self::Remote => socket(r.remote.as_ref()),
            Self::Latency => r.latency_us.map_or_else(
                || "—".into(),
                |us| {
                    t!(
                        "CC-ui.latency_ms",
                        value = format!("{:.1}", us as f64 / 1000.)
                    )
                },
            ),
            Self::State => if r.closed {
                t!("CC-ui.closed")
            } else {
                t!("CC-ui.connected")
            }
            .into(),
            Self::Side => if r.is_client {
                t!("CC-ui.client")
            } else {
                t!("CC-ui.server")
            }
            .into(),
            Self::Loss => r
                .loss_ratio
                .filter(|v| v.is_finite())
                .map_or_else(|| "—".into(), |v| format!("{:.1}%", 100. * v)),
            Self::Received => r.rx_bytes.map_or_else(|| "—".into(), format_bytes),
            Self::Sent => r.tx_bytes.map_or_else(|| "—".into(), format_bytes),
        }
    }

    fn numeric(self, r: &ConnectionDetail) -> Option<u64> {
        match self {
            Self::Latency => Some(r.latency_us.unwrap_or(u64::MAX)),
            Self::Loss => Some(
                r.loss_ratio
                    .filter(|v| v.is_finite())
                    .map_or(u64::MAX, |v| v.clamp(0., 1.).to_bits()),
            ),
            Self::Received => Some(r.rx_bytes.unwrap_or(0)),
            Self::Sent => Some(r.tx_bytes.unwrap_or(0)),
            _ => None,
        }
    }
}

pub(super) fn connection_count(peer: u32, v: &ConnectionList) -> usize {
    v.items.iter().filter(|r| r.peer_id == peer).count()
}

pub(super) fn connections_table(
    peer: u32,
    v: &ConnectionList,
    visible: &BTreeSet<ConnectionColumn>,
    scope: SharedString,
    cx: &App,
) -> AnyElement {
    let active_cols: Vec<ConnectionColumn> = ConnectionColumn::ALL
        .into_iter()
        .filter(|col| *col == ConnectionColumn::Protocol || visible.contains(col))
        .collect();
    let matching: Vec<&ConnectionDetail> = v.items.iter().filter(|r| r.peer_id == peer).collect();
    if matching.is_empty() {
        return empty_state(
            "cc-connection-rows-empty",
            "fluent/document-text.svg",
            t!("CC-ui.empty"),
            t!("CC-ui.empty_connections_hint"),
            None,
            cx,
        );
    }

    let mut occurrences = HashMap::new();
    let mut rows = Vec::with_capacity(matching.len());
    let mut styles = Vec::with_capacity(matching.len());
    for r in matching {
        let mut hash = DefaultHasher::new();
        r.id.hash(&mut hash);
        let key = hash.finish();
        let duplicate = occurrences.entry(key).or_insert(0usize);
        let row_id = format!("cc-connection-rows-{key:x}-{duplicate}");
        *duplicate += 1;

        let cells = active_cols
            .iter()
            .map(|c| SharedString::from(c.value(r)))
            .collect();
        // Clicking any connection row opens details_pane with all 9 real fields
        // completely untruncated and copy buttons on endpoints.
        let details = ConnectionColumn::ALL
            .into_iter()
            .map(|c| {
                (
                    SharedString::from(c.metadata().1),
                    SharedString::from(c.value(r)),
                )
            })
            .collect();
        rows.push((row_id.into(), Row { cells, details }));
        styles.push(RowStyle {
            tag: None,
            leaving: None,
            numeric: active_cols.iter().map(|c| c.numeric(r)).collect(),
        });
    }

    let columns = active_cols
        .iter()
        .map(|c| {
            let (_, label, width) = c.metadata();
            Column {
                label: label.into(),
                width: px(width),
            }
        })
        .collect();
    let height = if rows.len() <= 80 {
        FLOW_HEIGHT
    } else {
        px(420.)
    };
    LiveTable {
        on_select: None,
        selected_id: None,
        id: "cc-connection-rows",
        scope,
        height,
        rows,
        columns,
        presentation: Presentation {
            columns: active_cols.iter().map(|c| c.metadata().0).collect(),
            rows: styles,
            movement: Move::make_room(),
        },
        reveal_scroll: None,
    }
    .into_any_element()
}

fn proxy_sessions(v: &ProxySessionList, scope: SharedString, cx: &App) -> AnyElement {
    let rows = v
        .items
        .iter()
        .map(|r| {
            let from = socket(r.source.as_ref());
            let to = socket(r.destination.as_ref());
            let name = source(r.transport(), r.side());
            let status = match r.state() {
                ProxyState::SynReceived => t!("CC-ui.requested"),
                ProxyState::Connecting => t!("CC-ui.connecting"),
                ProxyState::Connected => t!("CC-ui.connected"),
                ProxyState::Closed => t!("CC-ui.closed"),
                ProxyState::ClosingSource => t!("CC-ui.closing_source"),
                ProxyState::ClosingDestination => t!("CC-ui.closing_destination"),
                _ => "—",
            };
            (
                format!(
                    "{}:{}:{from}:{to}:{}",
                    r.transport, r.side, r.started_unix_ms
                ),
                vec![
                    name,
                    from,
                    to,
                    status.into(),
                    timestamp(r.started_unix_ms).unwrap_or_else(|| "—".into()),
                ],
            )
        })
        .chain(v.unavailable.iter().map(|s| {
            (
                format!("unavailable:{}:{}", s.transport, s.side),
                vec![
                    source(s.transport(), s.side()),
                    "—".into(),
                    "—".into(),
                    t!("CC-ui.source_unavailable").into(),
                    "—".into(),
                ],
            )
        }));
    table(
        "cc-session-rows",
        scope,
        &[
            ("service", t!("CC-ui.service")),
            ("local", t!("CC-ui.from")),
            ("remote", t!("CC-ui.to")),
            ("state", t!("UI3-detail.network.state")),
            ("started", t!("CC-ui.started")),
        ],
        rows,
        cx,
    )
}

fn acl_hits(v: &AclHitList, viewer: bool, scope: SharedString, cx: &App) -> AnyElement {
    if viewer {
        return description_list(
            "cc-rule-counts",
            [
                (t!("CC-ui.rules").into(), v.items.len().to_string().into()),
                (
                    t!("CC-ui.packets").into(),
                    v.items
                        .iter()
                        .map(|r| r.packets)
                        .fold(0u64, u64::saturating_add)
                        .to_string()
                        .into(),
                ),
                (
                    t!("CC-ui.bytes").into(),
                    format_bytes(
                        v.items
                            .iter()
                            .map(|r| r.bytes)
                            .fold(0u64, u64::saturating_add),
                    )
                    .into(),
                ),
            ],
            cx,
        );
    }
    let rows = v.items.iter().map(|r| {
        (
            format!("{}:{}", r.priority, r.rule_name),
            vec![
                r.rule_name.clone(),
                r.priority.to_string(),
                r.packets.to_string(),
                format_bytes(r.bytes),
            ],
        )
    });
    table(
        "cc-rule-rows",
        scope,
        &[
            ("rule", t!("CC-ui.rule")),
            ("priority", t!("CC-ui.priority")),
            ("packets", t!("CC-ui.packets")),
            ("bytes", t!("CC-ui.bytes")),
        ],
        rows,
        cx,
    )
}

fn portal_devices(v: &PortalStatusList, viewer: bool, scope: SharedString, cx: &App) -> AnyElement {
    let rows = v.devices.iter().map(|r| {
        let status = match r.state() {
            PortalState::Online => t!("CC-ui.online"),
            PortalState::Offline => t!("CC-ui.offline"),
            PortalState::Connecting => t!("CC-ui.connecting"),
            PortalState::Error => t!("CC-ui.device_error"),
            _ => "—",
        };
        let cells = if viewer {
            vec![r.virtual_ipv4_cidr.clone(), status.into()]
        } else {
            vec![r.name.clone(), r.virtual_ipv4_cidr.clone(), status.into()]
        };
        (
            format!("{}:{}", r.name, r.peer_id.unwrap_or_default()),
            cells,
        )
    });
    let mut cols = vec![
        ("virtual_address", t!("CC-ui.virtual_address")),
        ("state", t!("UI3-detail.network.state")),
    ];
    if !viewer {
        cols.insert(0, ("device", t!("CC-ui.device")));
    }
    table("cc-device-rows", scope, &cols, rows, cx)
}

fn indexed_rows(
    id: &'static str,
    values: impl Iterator<Item = (String, Vec<String>)>,
) -> Vec<(SharedString, Row)> {
    let mut occurrences = HashMap::new();
    values
        .map(|(identity, cells)| {
            let mut hash = DefaultHasher::new();
            identity.hash(&mut hash);
            let key = hash.finish();
            // Index within matching sessions so an unrelated insertion preserves this key.
            let duplicate_row_index = occurrences.entry(key).or_insert(0usize);
            let row_id = format!("{id}-{key:x}-{duplicate_row_index}");
            *duplicate_row_index += 1;
            (
                row_id.into(),
                Row {
                    cells: cells.into_iter().map(Into::into).collect(),
                    details: Vec::new(),
                },
            )
        })
        .collect()
}

fn table(
    id: &'static str,
    scope: SharedString,
    columns_meta: &[(&'static str, &'static str)],
    values: impl Iterator<Item = (String, Vec<String>)>,
    cx: &App,
) -> AnyElement {
    let rows = indexed_rows(id, values);
    if rows.is_empty() {
        return empty_state(
            format!("{id}-empty"),
            "fluent/document-text.svg",
            t!("CC-ui.empty"),
            "",
            None,
            cx,
        );
    }
    let styles = rows
        .iter()
        .map(|_| RowStyle {
            tag: None,
            leaving: None,
            numeric: vec![],
        })
        .collect();
    let height = if rows.len() <= 80 {
        FLOW_HEIGHT
    } else {
        px(420.)
    };
    DiagnosticTable(LiveTable {
        on_select: None,
        selected_id: None,
        id,
        scope,
        // Flow tabs own the page's single vertical scrollbar; diagnostic tables
        // expand to natural row height up to 80 rows, falling back to a bounded
        // virtualized list for very large payloads.
        height,
        rows,
        columns: columns_meta
            .iter()
            .map(|&(_, label)| Column {
                label: label.into(),
                width: px(108.),
            })
            .collect(),
        presentation: Presentation {
            columns: columns_meta.iter().map(|&(slug, _)| slug).collect(),
            rows: styles,
            movement: Move::make_room(),
        },
        reveal_scroll: None,
    })
    .into_any_element()
}

/// Fit the payload to the scrollable table while capping long endpoints so
/// trailing columns remain reachable on desktop widths.
#[derive(IntoElement)]
struct DiagnosticTable(LiveTable);

impl RenderOnce for DiagnosticTable {
    fn render(mut self, window: &mut Window, _: &mut App) -> impl IntoElement {
        for (ix, column) in self.0.columns.iter_mut().enumerate() {
            let slug = self.0.presentation.columns.get(ix).copied();
            let cap = if matches!(slug, Some("local" | "remote")) {
                px(240.)
            } else {
                px(360.)
            };
            column.width = self
                .0
                .rows
                .iter()
                .map(|(_, row)| padded_text_width(&row.cells[ix], window).min(cap))
                .fold(column.width, |width, measured| width.max(measured));
        }
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_session_tuples_have_distinct_stable_row_indices() {
        let keys = |tuples: &[&str]| {
            indexed_rows(
                "cc-session-rows",
                tuples.iter().map(|tuple| (tuple.to_string(), vec![])),
            )
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
        };
        let original = keys(&["tcp:same", "tcp:same"]);
        assert_ne!(original[0], original[1]);
        assert_eq!(original, keys(&["quic:other", "tcp:same", "tcp:same"])[1..]);
    }

    #[test]
    fn group_ips_prioritizes_ipv4_and_global_ipv6_over_link_local_and_tunnels() {
        let raw: Vec<String> = [
            "169.254.142.240",
            "2001:0:2851:782c:1042:3a1f:a1b2:888b",
            "192.168.123.104",
            "2409:8a20:5040:c61:db8e:9f8a:b1e1:a199",
            "fe80::1",
            "fd7a:115c:a1e0::3101:5b66",
            "10.101.21.1",
            "192.168.123.104",
            "not-an-ip",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let grouped = group_ips(&raw);
        assert_eq!(grouped.ipv4, vec!["192.168.123.104", "10.101.21.1"]);
        assert_eq!(
            grouped.global_ipv6,
            vec!["2409:8a20:5040:c61:db8e:9f8a:b1e1:a199"]
        );
        assert_eq!(
            grouped.low_priority,
            vec![
                "169.254.142.240",
                "2001:0:2851:782c:1042:3a1f:a1b2:888b",
                "fe80::1",
                "fd7a:115c:a1e0::3101:5b66",
            ]
        );
        assert_eq!(grouped.total(), 7);
        assert_eq!(
            grouped.summary_sample(),
            "192.168.123.104 · 2409:8a20:5040:c61:db8e:9f8a:b1e1:a199"
        );
    }
}
