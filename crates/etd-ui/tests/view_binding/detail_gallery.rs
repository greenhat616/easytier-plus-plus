//! F1/F2 product captures from one redacted fake host snapshot.
use super::harness::{connected_store, make_entry};
use etd_app::{InstanceEntry, StateStore, WatchedInstance};
use etd_contract::{
    EventCursor, InstanceId, InstanceState, capability,
    v1::{ExitInfo, InstanceExited, ManagementAccess, Node, PeerTraffic, Route, TrafficStats},
};
use etd_ui::UiController;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, HeadlessAppContext, ScrollDelta, point, px,
    test::TestWindowExt as _,
};
use std::{
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const NETWORK: &str = "98c28cc1-1ecf-454a-881c-59907ef347aa";
const LOCAL: u32 = 1_029_384;
const DESKTOP: u32 = 5_837_261;
const LAPTOP: u32 = 7_720_011;
const RELAY: u32 = 3_001;
const EPOCH: u64 = 4;

fn weekend_network(captured_at_ms: i64) -> InstanceEntry {
    let mut entry = make_entry(
        NETWORK,
        "Weekend LAN",
        InstanceState::ReadyFull,
        ManagementAccess::Available,
        false,
    );
    let spec = entry.desired.as_mut().unwrap().spec.as_mut().unwrap();
    spec.network_name = "weekend-lan".into();
    spec.hostname = "my-desktop".into();
    spec.listeners = vec!["tcp://0.0.0.0:11010".into(), "udp://0.0.0.0:11010".into()];
    let status = entry.status.as_mut().unwrap();
    status.epoch = EPOCH;
    status.interface_name = "et_weekend".into();
    status.addresses = vec!["10.144.144.2/24".into(), "fd00::2/64".into()];
    // The product shows elapsed time against the current wall clock.
    status.state_since_unix_ms = captured_at_ms - 134 * 60_000;
    status.last_exit = Some(ExitInfo {
        code: Some(0),
        at_unix_ms: status.state_since_unix_ms - 60_000,
        ..Default::default()
    });
    entry.last_exit = Some(InstanceExited {
        instance_id: NETWORK.into(),
        epoch: EPOCH - 1,
        exit: status.last_exit.clone(),
        ..Default::default()
    });
    entry
}

fn nodes() -> Vec<Node> {
    vec![
        Node {
            peer_id: LOCAL,
            hostname: "my-desktop".into(),
            ipv4_cidr: "10.144.144.2/24".into(),
            ipv6_cidr: "fd00::2/64".into(),
            nat_type: "FullCone".into(),
            version: "2.7.1".into(),
            is_self: true,
            ..Default::default()
        },
        Node {
            peer_id: DESKTOP,
            hostname: "gaming-pc".into(),
            ipv4_cidr: "10.144.144.3/24".into(),
            ipv6_cidr: "2001:db8:1234:5678:9abc:def0:1234:5678/128".into(),
            latency_us: 18_000,
            cost: 1,
            tunnels: vec!["udp".into()],
            nat_type: "PortRestricted".into(),
            version: "2.7.1".into(),
            rx_bytes: 1_200_000_000,
            tx_bytes: 300_000_000,
            ..Default::default()
        },
        Node {
            peer_id: LAPTOP,
            hostname: "laptop-01".into(),
            ipv4_cidr: "10.144.144.5/24".into(),
            cost: 2,
            latency_us: 64_000,
            version: "2.7.0".into(),
            rx_bytes: 580_000_000,
            tx_bytes: 90_000_000,
            ..Default::default()
        },
        Node {
            peer_id: RELAY,
            hostname: "public-relay".into(),
            cost: 1,
            latency_us: 32_000,
            tunnels: vec!["tcp".into()],
            loss_rate: 0.012,
            version: "2.7.1".into(),
            rx_bytes: 30_000_000,
            tx_bytes: 22_000_000,
            ..Default::default()
        },
    ]
}

fn watched(captured_at_ms: i64) -> WatchedInstance {
    let nodes = nodes();
    let mut watched = WatchedInstance::new(InstanceId(NETWORK.into()));
    watched.routes = Some(
        nodes
            .iter()
            .filter(|n| !n.is_self)
            .map(|n| Route {
                peer_id: n.peer_id,
                hostname: n.hostname.clone(),
                ipv4_cidr: n.ipv4_cidr.clone(),
                next_hop_peer_id: if n.peer_id == LAPTOP {
                    RELAY
                } else {
                    n.peer_id
                },
                cost: n.cost,
                path_latency_us: n.latency_us,
                proxy_cidrs: if n.peer_id == LAPTOP {
                    vec!["192.0.2.0/24".into()]
                } else {
                    Vec::new()
                },
            })
            .collect(),
    );
    let totals = TrafficStats {
        rx_bytes: nodes.iter().map(|n| n.rx_bytes).sum(),
        tx_bytes: nodes.iter().map(|n| n.tx_bytes).sum(),
        rx_packets: 1_602_465,
        tx_packets: 357_640,
        peers: nodes
            .iter()
            .filter(|n| !n.is_self)
            .map(|n| PeerTraffic {
                peer_id: n.peer_id,
                rx_bytes: n.rx_bytes,
                tx_bytes: n.tx_bytes,
            })
            .collect(),
    };
    // Feed cumulative counters through the same sample calculation as the actor.
    // Each rate pair is KiB/s for one thirty-second interval, ending at totals.
    let rates: [(u64, u64); 10] = [
        (16, 8),
        (48, 12),
        (80, 24),
        (36, 16),
        (52, 18),
        (120, 36),
        (84, 25),
        (40, 16),
        (68, 20),
        (96, 32),
    ];
    let scale = 30 * 1024;
    let mut counters = TrafficStats {
        rx_bytes: totals.rx_bytes - rates.iter().map(|p| p.0 * scale).sum::<u64>(),
        tx_bytes: totals.tx_bytes - rates.iter().map(|p| p.1 * scale).sum::<u64>(),
        ..Default::default()
    };
    let start = Instant::now() - Duration::from_secs(300);
    let host_start = captured_at_ms - 300_000;
    watched
        .throughput
        .observe(EPOCH, host_start, start, &counters);
    for (i, (rx, tx)) in rates.into_iter().enumerate() {
        let elapsed = Duration::from_secs((i as u64 + 1) * 30);
        counters.rx_bytes += rx * scale;
        counters.tx_bytes += tx * scale;
        watched.throughput.observe(
            EPOCH,
            host_start + elapsed.as_millis() as i64,
            start + elapsed,
            &counters,
        );
    }
    watched.traffic = Some(totals);
    watched.nodes = Some(nodes);
    watched
}

pub(super) fn store() -> StateStore {
    let mut store = connected_store(&[
        capability::INSTANCES,
        capability::QUERY_NODES,
        capability::QUERY_ROUTES,
        capability::QUERY_TRAFFIC,
        capability::LOGS,
        capability::RECLAIM,
        capability::ADMIN_CORES,
        capability::ADMIN_ALLOW_LIST,
    ]);
    store.connection_generation = Some(1);
    store.cursor = Some(EventCursor {
        stream_id: "stream-1".into(),
        seq: 1,
    });
    let captured_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    for entry in [
        weekend_network(captured_at_ms),
        make_entry(
            "office",
            "Office",
            InstanceState::Waiting,
            ManagementAccess::Pending,
            false,
        ),
        make_entry(
            "home",
            "Home NAS",
            InstanceState::Stopped,
            ManagementAccess::Pending,
            false,
        ),
    ] {
        store.instances.insert(entry.id.clone(), entry);
    }
    store.watched = Some(watched(captured_at_ms));
    store
}

pub(super) fn select_network(
    app: &mut HeadlessAppContext,
    main: AnyWindowHandle,
    controller: &UiController,
) {
    app.update(|cx| {
        controller.model.update(cx, |m, cx| {
            m.simple_instance = Some(InstanceId(NETWORK.into()));
            cx.notify();
        })
    });
    app.update_window(main, |_, w, cx| {
        w.render_frame(cx);
        w.click(
            gpui_kit::SharedString::from(format!("btn-select-instance-{NETWORK}")),
            cx,
        );
        assert!(w.find("tab-overview").visible());
    })
    .unwrap();
}

pub(super) fn capture(
    app: &mut HeadlessAppContext,
    main: AnyWindowHandle,
    controller: &UiController,
    output: &Path,
    theme: &str,
) {
    for locale in ["en", "zh-CN"] {
        etd_ui::i18n::init(Some(locale));
        app.update(|cx| cx.refresh_windows());
        for (page, tab, marker) in [
            ("overview", "tab-overview", "overview-throughput"),
            ("nodes", "tab-nodes", "node-row-5837261"),
            ("routes", "tab-routes", "route-row-7720011"),
            ("traffic", "tab-traffic", "traffic-totals"),
        ] {
            app.update_window(main, |_, w, cx| {
                w.render_frame(cx);
                w.click(tab, cx);
                assert!(w.find(marker).visible(), "{locale} {theme} {page}");
            })
            .unwrap();
            app.capture_screenshot(main)
                .unwrap()
                .save(output.join(format!("pro-detail-{page}-{locale}-{theme}.png")))
                .unwrap();
            if page == "nodes" {
                app.update_window(main, |_, w, cx| w.click("pro-open-members", cx))
                    .unwrap();
                let popup = controller
                    .members_window()
                    .expect("professional nodes window opened");
                app.run_until_parked();
                app.update_window(popup, |_, w, cx| {
                    w.render_frame(cx);
                    let title = w.find("pro-members-window");
                    assert!(
                        title
                            .label()
                            .is_some_and(|label| label.starts_with("Weekend LAN · "))
                    );
                    for column in ["name", "ipv4", "latency", "path", "traffic"] {
                        assert!(w.find(format!("nodes-table-header-{column}")).visible());
                    }
                    assert!(w.find(marker).visible());
                })
                .unwrap();
                app.capture_screenshot(popup)
                    .unwrap()
                    .save(output.join(format!("pro-detail-nodes-window-{locale}-{theme}.png")))
                    .unwrap();
                // Preserve the default-window capture, then exercise the optional
                // address column against a full-length IPv6 CIDR in the same window.
                app.update_window(popup, |_, w, cx| {
                    assert!(w.try_find("nodes-table-header-ipv6").is_none());
                    w.click("nodes-columns", cx);
                    w.click("nodes-toggle-ipv6", cx);
                    w.click("nodes-columns", cx);
                    w.render_frame(cx);
                    assert!(w.find("node-row-5837261-ipv6").visible());
                })
                .unwrap();
                app.capture_screenshot(popup)
                    .unwrap()
                    .save(output.join(format!("pro-detail-nodes-addresses-{locale}-{theme}.png")))
                    .unwrap();
                app.update_window(popup, |_, w, _| w.remove_window())
                    .unwrap();
                app.run_until_parked();
            }
        }
        // A selected node with its details pane, a selected route with its
        // details pane, the host log page and the new-network editor, each
        // beside the pane.
        app.update_window(main, |_, w, cx| {
            w.click("tab-nodes", cx);
            w.render_frame(cx);
            w.click("node-row-5837261-name", cx);
            w.render_frame(cx);
            assert!(w.find("node-row-5837261-details").visible());
        })
        .unwrap();
        app.capture_screenshot(main)
            .unwrap()
            .save(output.join(format!("pro-detail-nodes-expanded-{locale}-{theme}.png")))
            .unwrap();
        if locale == "en" {
            // Mid-transition and post-scroll Nodes captures with animations on:
            // rows stay locked to the table header rather than drifting.
            if theme == "light" {
                app.update_window(main, |_, w, cx| {
                    w.click("tab-overview", cx);
                    w.render_frame(cx);
                    cx.set_reduce_motion(false);
                    w.render_frame(cx);
                    w.click("tab-nodes", cx);
                    w.render_frame(cx);
                })
                .unwrap();
                for _ in 0..11 {
                    app.advance_clock(Duration::from_millis(20));
                    app.run_until_parked();
                    app.update_window(main, |_, w, cx| w.render_frame(cx))
                        .unwrap();
                }
                app.update_window(main, |_, w, _| {
                    let hdr = w.find("nodes-table-header-name").bounds();
                    let row = w.find("node-row-5837261").bounds();
                    assert!((row.left() - hdr.left()).abs() < px(1.));
                })
                .unwrap();
                app.capture_screenshot(main)
                    .unwrap()
                    .save(output.join("pro-detail-nodes-switch-motion-light.png"))
                    .unwrap();
                for _ in 0..15 {
                    app.advance_clock(Duration::from_millis(20));
                    app.run_until_parked();
                    app.update_window(main, |_, w, cx| w.render_frame(cx))
                        .unwrap();
                }
                app.update_window(main, |_, w, cx| {
                    w.click("node-row-5837261-name", cx);
                    w.render_frame(cx);
                    assert!(w.find("node-row-5837261-details").visible());
                    w.scroll(
                        "detail-scroll-1",
                        ScrollDelta::Pixels(point(px(0.), px(-40.))),
                        cx,
                    );
                    w.render_frame(cx);
                })
                .unwrap();
                app.advance_clock(Duration::from_millis(50));
                app.run_until_parked();
                app.update_window(main, |_, w, cx| {
                    w.render_frame(cx);
                    let hdr = w.find("nodes-table-header-name").bounds();
                    let row = w.find("node-row-5837261").bounds();
                    assert!((row.left() - hdr.left()).abs() < px(1.));
                })
                .unwrap();
                app.capture_screenshot(main)
                    .unwrap()
                    .save(output.join("pro-detail-nodes-scroll-motion-light.png"))
                    .unwrap();
                app.update_window(main, |_, w, cx| {
                    cx.set_reduce_motion(true);
                    w.render_frame(cx);
                })
                .unwrap();
            }
            // Scrolled overview, nodes and saved-profile captures so the
            // auto-hiding scroll bar is visible on the pane's right edge.
            app.update_window(main, |_, w, cx| {
                w.scroll(
                    "detail-scroll-1",
                    ScrollDelta::Pixels(point(px(0.), px(-40.))),
                    cx,
                );
                w.render_frame(cx);
            })
            .unwrap();
            app.capture_screenshot(main)
                .unwrap()
                .save(output.join(format!("pro-detail-nodes-scroll-{theme}.png")))
                .unwrap();
            app.update_window(main, |_, w, cx| {
                w.click("tab-routes", cx);
                w.render_frame(cx);
                w.click("route-row-7720011", cx);
                w.render_frame(cx);
                assert!(w.find("route-row-7720011-details").visible());
            })
            .unwrap();
            app.capture_screenshot(main)
                .unwrap()
                .save(output.join(format!("pro-detail-routes-selected-{theme}.png")))
                .unwrap();
            app.update_window(main, |_, w, cx| {
                w.click("tab-overview", cx);
                w.render_frame(cx);
                w.scroll(
                    "detail-scroll-0",
                    ScrollDelta::Pixels(point(px(0.), px(-40.))),
                    cx,
                );
                w.render_frame(cx);
            })
            .unwrap();
            app.capture_screenshot(main)
                .unwrap()
                .save(output.join(format!("pro-detail-overview-scroll-{theme}.png")))
                .unwrap();
            let mut profile_store = store();
            profile_store.profiles.push(etd_app::Profile {
                instance_id: InstanceId("saved-profile".into()),
                spec: etd_contract::v1::NetworkSpec {
                    display_name: "Lab Profile".into(),
                    network_name: "lab-mesh".into(),
                    hostname: "lab-host".into(),
                    listeners: (11010..11040)
                        .map(|p| format!("tcp://0.0.0.0:{p}"))
                        .collect(),
                    peers: (1..=20)
                        .map(|i| format!("tcp://peer-{i}.example.invalid:11010"))
                        .collect(),
                    ..Default::default()
                },
                updated_at: Default::default(),
            });
            app.update(|cx| controller.apply_store(profile_store, cx));
            app.update_window(main, |_, w, cx| {
                w.render_frame(cx);
                w.click("btn-select-instance-saved-profile", cx);
                w.render_frame(cx);
                w.click("tab-configuration", cx);
                w.render_frame(cx);
                w.scroll(
                    "detail-scroll-5",
                    ScrollDelta::Pixels(point(px(0.), px(-20.))),
                    cx,
                );
                w.render_frame(cx);
            })
            .unwrap();
            app.capture_screenshot(main)
                .unwrap()
                .save(output.join(format!("pro-detail-profile-scroll-{theme}.png")))
                .unwrap();
            let restored = store();
            app.update(|cx| controller.apply_store(restored, cx));
        }
        for (page, item) in [
            ("host-logs", "nav-host-logs"),
            ("new-network", "btn-new-network"),
        ] {
            app.update_window(main, |_, w, cx| {
                w.render_frame(cx);
                w.click(item, cx);
                w.render_frame(cx);
                assert_eq!(w.find(item).selected(), Some(true), "{page}");
            })
            .unwrap();
            app.capture_screenshot(main)
                .unwrap()
                .save(output.join(format!("pro-{page}-{locale}-{theme}.png")))
                .unwrap();
        }
        select_network(app, main, controller);
    }
    etd_ui::i18n::init(Some("en"));
    app.update(|cx| cx.refresh_windows());
    app.update_window(main, |_, w, cx| {
        w.render_frame(cx);
        w.click("tab-overview", cx);
    })
    .unwrap();
}
