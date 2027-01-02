//! Real diagnostic pages driven by an in-memory host snapshot.
use super::harness::{FakeInstaller, FakeTray, TestHarness, connected_store, make_entry};
use etd_app::{
    StateStore, UserCommand, WatchedInstance,
    pro::{
        diagnostics::{
            DiagnosticKind as Kind, DiagnosticPayload as Payload, DiagnosticSample,
            DiagnosticSnapshot, DiagnosticState,
        },
        telemetry::LoadState,
    },
};
use etd_contract::{
    EventCursor, InstanceId, InstanceState, Role, capability,
    v1::{
        AclHit, AclHitList, ConnectionDetail, ConnectionList, CoreEntry, CoreSupport,
        ListCoresResponse, LocalNode, ManagementAccess, NatClass, Node, PortalState, PortalStatus,
        PortalStatusList, ProxySession, ProxySessionList, ProxySide, ProxySource, ProxyState,
        ProxyTransport, SocketEndpoint,
    },
};
use etd_ui::model::DetailTab;
use gpui_kit::test::TestQueryExt as _;
use gpui_kit::{
    App, AppContext as _, ScrollDelta, TestAppContext, Window, point, px, test::TestWindowExt as _,
};

const STREAM: &str = "stream-1";
const EPOCH: u64 = 3;
const PEER: u32 = 7;
const QUERIES: [&str; 5] = [
    capability::QUERY_LOCAL_NODE,
    capability::QUERY_CONNECTIONS,
    capability::QUERY_PROXY_SESSIONS,
    capability::QUERY_ACL_HITS,
    capability::QUERY_PORTAL_DEVICES,
];

#[derive(Clone, Copy)]
enum Scene {
    Busy,
    SessionChanged,
    Available,
    Partial,
    Viewer,
    Unavailable,
}

fn id() -> InstanceId {
    InstanceId("office".into())
}
fn endpoint(ip: &str, port: u32) -> Option<SocketEndpoint> {
    Some(SocketEndpoint {
        ip: ip.into(),
        port,
    })
}

fn fixture(scene: Scene) -> StateStore {
    let mut caps = vec![
        capability::INSTANCES,
        capability::ADMIN_CORES,
        capability::QUERY_NODES,
    ];
    caps.extend(QUERIES);
    let mut store = connected_store(&caps);
    if matches!(scene, Scene::Viewer) {
        store.negotiated.as_mut().unwrap().role = Role::Viewer;
    }
    store.cursor = Some(EventCursor {
        stream_id: STREAM.into(),
        seq: 1,
    });
    store.connection_generation = Some(1);
    let capabilities = if matches!(scene, Scene::Unavailable) {
        vec![]
    } else {
        QUERIES.map(str::to_string).into()
    };
    store.cores = LoadState::Loaded(ListCoresResponse {
        cores: vec![CoreEntry {
            version: "2.7.1".into(),
            support: CoreSupport::Profiled as i32,
            operation_capabilities: capabilities,
            ..Default::default()
        }],
        default_version: "2.7.1".into(),
    });
    let entry = make_entry(
        "office",
        "Office mesh",
        InstanceState::ReadyFull,
        ManagementAccess::Available,
        false,
    );
    store.instances.insert(id(), entry);
    let mut watched = WatchedInstance::new(id());
    watched.nodes = Some(vec![Node {
        peer_id: PEER,
        hostname: "Gateway".into(),
        ipv4_cidr: "10.43.0.7/24".into(),
        cost: 1,
        latency_us: 5200,
        ..Default::default()
    }]);
    store.watched = Some(watched);
    let unavailable = if matches!(scene, Scene::Partial) {
        vec![ProxySource {
            transport: ProxyTransport::Quic as i32,
            side: ProxySide::Server as i32,
        }]
    } else {
        vec![]
    };
    let samples = [
        (
            Kind::LocalNode,
            Payload::LocalNode(LocalNode {
                peer_id: 2,
                public_ips: vec!["203.0.113.10".into()],
                interface_ips: vec!["192.0.2.10".into()],
                listeners: vec!["tcp://192.0.2.10:11010".into()],
                udp_nat: NatClass::FullCone as i32,
                tcp_nat: NatClass::Restricted as i32,
            }),
        ),
        (
            Kind::Connections(PEER),
            Payload::Connections(ConnectionList {
                items: vec![ConnectionDetail {
                    id: "gateway-tcp".into(),
                    peer_id: PEER,
                    protocol: "TCP".into(),
                    local: endpoint("192.0.2.10", 11010),
                    remote: endpoint("2001:db8::7", 11010),
                    latency_us: Some(5200),
                    loss_ratio: Some(0.),
                    is_client: true,
                    rx_bytes: Some(890100),
                    tx_bytes: Some(42000),
                    ..Default::default()
                }],
            }),
        ),
        (
            Kind::ProxySessions,
            Payload::ProxySessions(ProxySessionList {
                items: vec![ProxySession {
                    transport: ProxyTransport::Tcp as i32,
                    side: ProxySide::Client as i32,
                    source: endpoint("192.0.2.10", 443),
                    destination: endpoint("198.51.100.7", 8443),
                    state: ProxyState::Connected as i32,
                    started_unix_ms: 1796169600000,
                }],
                unavailable,
            }),
        ),
        (
            Kind::AclHits,
            Payload::AclHits(AclHitList {
                items: vec![AclHit {
                    rule_name: "Office web".into(),
                    priority: 10,
                    packets: 1842,
                    bytes: 224091,
                }],
            }),
        ),
        (
            Kind::PortalDevices,
            Payload::PortalDevices(PortalStatusList {
                devices: vec![PortalStatus {
                    name: "Office tablet".into(),
                    virtual_ipv4_cidr: "10.43.0.9/32".into(),
                    peer_id: Some(9),
                    state: PortalState::Online as i32,
                }],
            }),
        ),
    ];
    store.diagnostics = Some(DiagnosticSnapshot {
        instance: id(),
        epoch: EPOCH,
        states: samples
            .into_iter()
            .map(|(kind, payload)| {
                (
                    kind,
                    DiagnosticState::Ready(DiagnosticSample {
                        epoch: EPOCH,
                        at_unix_ms: 1796169610000,
                        truncated: false,
                        payload,
                    }),
                )
            })
            .collect(),
    });
    if matches!(scene, Scene::Busy) {
        store.diagnostics.as_mut().unwrap().states.insert(
            Kind::LocalNode,
            DiagnosticState::Failed(etd_app::pro::diagnostics::DiagnosticError::Request(
                etd_app::Failure::Call(etd_client::CallError::Rejected(
                    etd_contract::ErrorDetail {
                        code: etd_contract::ErrorCode::InstanceBusy as i32,
                        ..Default::default()
                    },
                )),
            )),
        );
    }
    if matches!(scene, Scene::SessionChanged) {
        for state in store.diagnostics.as_mut().unwrap().states.values_mut() {
            *state =
                DiagnosticState::Failed(etd_app::pro::diagnostics::DiagnosticError::SessionChanged);
        }
    }
    store
}

fn reveal(w: &mut Window, scroll: &'static str, anchor: &'static str, cx: &mut App) {
    w.render_frame(cx);
    let top = w.find(scroll).bounds().top().max(px(0.));
    let delta = top - w.find(anchor).bounds().top();
    w.scroll(scroll, ScrollDelta::Pixels(point(px(0.), delta)), cx);
    w.render_frame(cx);
}

#[gpui_kit::test]
fn busy_diagnostic_offers_a_retry_for_this_network(cx: &mut TestAppContext) {
    let h = TestHarness::new(
        cx,
        Box::new(FakeTray::available().0),
        FakeInstaller::ok().0,
        false,
    );
    for (scene, expected) in [
        (Scene::Busy, "Diagnostics are busy"),
        (
            Scene::SessionChanged,
            "connection to the running network changed",
        ),
    ] {
        h.push_store(fixture(scene), cx);
        cx.update(|cx| h.controller.select_instance(Some(id()), cx));
        cx.update_window(h.window, |_, w, cx| {
            reveal(w, "detail-scroll-0", "cc-local", cx);
            let key = gpui_kit::ElementId::from("cc-local");
            assert!(
                w.find((key.clone(), "failed"))
                    .label()
                    .unwrap()
                    .contains(expected)
            );
            assert!(w.try_find("cc-local-fields").is_none());
            w.click((key, "retry"), cx);
        })
        .unwrap();
        assert!(h.drain_commands().iter().any(
            |c| matches!(c, UserCommand::RetryDiagnostics(g, Kind::LocalNode) if g.instance == id())
        ));
    }
}

#[gpui_kit::test]
fn diagnostic_role_epoch_and_peer_scope(cx: &mut TestAppContext) {
    let h = TestHarness::new(
        cx,
        Box::new(FakeTray::available().0),
        FakeInstaller::ok().0,
        false,
    );
    h.push_store(fixture(Scene::Available), cx);
    cx.update(|cx| h.controller.select_instance(Some(id()), cx));
    assert!(h.drain_commands().iter().any(|c| matches!(c,UserCommand::WatchDiagnostics(Some(w)) if w.local_node && w.proxy_sessions && w.acl_hits && w.portal_devices && w.connections.is_none())));
    cx.update_window(h.window, |_, w, cx| {
        reveal(w, "detail-scroll-0", "cc-local", cx);
        assert!(w.find("cc-local-fields").visible());
    })
    .unwrap();
    cx.update(|cx| h.controller.select_detail_tab(DetailTab::Nodes, cx));
    cx.update_window(h.window, |_, w, cx| {
        w.click("node-row-7", cx);
        w.render_frame(cx);
        assert!(w.elements().iter().any(|node| {
            node.label()
                .is_some_and(|s| s.contains("192.0.2.10:11010") && s.contains("2001:db8::7"))
        }));
    })
    .unwrap();
    assert!(h.drain_commands().iter().any(|c| matches!(c,UserCommand::WatchDiagnostics(Some(w)) if w.connections==Some(PEER) && w.kinds().count()==1)));
    h.push_store(fixture(Scene::Viewer), cx);
    assert!(
        h.drain_commands()
            .iter()
            .any(|c| matches!(c, UserCommand::WatchDiagnostics(None)))
    );
    cx.update_window(h.window, |_, w, _| {
        assert!(w.try_find("cc-peer-picker").is_none())
    })
    .unwrap();
    cx.update(|cx| h.controller.select_detail_tab(DetailTab::Overview, cx));
    assert!(h.drain_commands().iter().any(|c| matches!(c,UserCommand::WatchDiagnostics(Some(w)) if w.acl_hits && w.portal_devices && !w.local_node && !w.proxy_sessions)));
    cx.update_window(h.window, |_, w, cx| {
        reveal(w, "detail-scroll-0", "cc-acl", cx);
        assert!(w.find("cc-rule-counts").visible());
        assert!(w.try_find("cc-local-fields").is_none());
        assert!(w.try_find("cc-proxy").is_none());
    })
    .unwrap();
    let mut changed = fixture(Scene::Available);
    changed
        .instances
        .get_mut(&id())
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .epoch += 1;
    h.push_store(changed, cx);
    cx.update_window(h.window, |_, w, _| {
        assert!(w.try_find("cc-local-fields").is_none())
    })
    .unwrap();
}

#[gpui_kit::test]
fn partial_proxy_sources_survive_missing_catalog_rows(cx: &mut TestAppContext) {
    let h = TestHarness::new(
        cx,
        Box::new(FakeTray::available().0),
        FakeInstaller::ok().0,
        false,
    );
    h.push_store(fixture(Scene::Partial), cx);
    cx.update(|cx| h.controller.select_instance(Some(id()), cx));
    cx.update_window(h.window, |_, w, cx| {
        reveal(w, "detail-scroll-0", "cc-proxy", cx);
        assert!(w.elements().iter().any(|node| {
            node.label()
                .is_some_and(|s| s.contains("Source unavailable"))
        }));
        assert!(w.elements().iter().any(|node| {
            node.label()
                .is_some_and(|s| s.contains("198.51.100.7:8443"))
        }));
    })
    .unwrap();
    h.push_store(fixture(Scene::Unavailable), cx);
    cx.update_window(h.window, |_, w, cx| {
        reveal(w, "detail-scroll-0", "cc-proxy", cx);
        assert!(w.find("cc-proxy").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn stale_sample_remains_visible_when_catalog_fails(cx: &mut TestAppContext) {
    use etd_app::{Failure, LocalFailure, pro::diagnostics::DiagnosticError};
    let h = TestHarness::new(
        cx,
        Box::new(FakeTray::available().0),
        FakeInstaller::ok().0,
        false,
    );
    let mut store = fixture(Scene::Available);
    let state = store
        .diagnostics
        .as_mut()
        .unwrap()
        .states
        .get_mut(&Kind::LocalNode)
        .unwrap();
    let DiagnosticState::Ready(sample) = state else {
        unreachable!()
    };
    *state = DiagnosticState::Stale {
        sample: sample.clone(),
        error: DiagnosticError::Request(Failure::Local(LocalFailure::Timeout)),
    };
    h.push_store(store.clone(), cx);
    cx.update(|cx| h.controller.select_instance(Some(id()), cx));
    cx.update_window(h.window, |_, w, cx| {
        reveal(w, "detail-scroll-0", "cc-local", cx);
        assert!(
            w.find((gpui_kit::ElementId::from("cc-local"), "stale"))
                .label()
                .unwrap()
                .contains("Last known")
        );
        assert!(w.find("cc-local-fields").visible());
    })
    .unwrap();
    store.cores = LoadState::Failed(Failure::Local(LocalFailure::Timeout));
    h.push_store(store, cx);
    h.drain_commands();
    cx.update_window(h.window, |_, w, cx| {
        reveal(w, "detail-scroll-0", "cc-local-fields", cx);
        assert!(w.find("cc-local-fields").visible());
    })
    .unwrap();
    assert!(
        !h.drain_commands()
            .iter()
            .any(|cmd| matches!(cmd, UserCommand::LoadCores))
    );
}

#[gpui_kit::test]
fn peer_picker_syncs_upper_node_table_on_switch_sort_and_offline(cx: &mut TestAppContext) {
    let h = TestHarness::new(
        cx,
        Box::new(FakeTray::available().0),
        FakeInstaller::ok().0,
        false,
    );
    cx.update(|cx| cx.set_reduce_motion(true));
    let mut store = fixture(Scene::Available);
    let peer_b = 11u32;
    store.watched.as_mut().unwrap().nodes = Some(vec![
        Node {
            peer_id: PEER,
            hostname: "Alpha-GW".into(),
            ipv4_cidr: "10.43.0.7/24".into(),
            cost: 1,
            latency_us: 5200,
            ..Default::default()
        },
        Node {
            peer_id: peer_b,
            hostname: "Beta-Edge".into(),
            ipv4_cidr: "10.43.0.11/24".into(),
            cost: 2,
            latency_us: 18400,
            ..Default::default()
        },
    ]);
    h.push_store(store.clone(), cx);
    cx.update(|cx| {
        h.controller.select_instance(Some(id()), cx);
        h.controller.select_detail_tab(DetailTab::Nodes, cx);
    });

    // 1. Click row A in upper NodeTable -> opens A details and selects A in diagnostic peer.
    cx.update_window(h.window, |_, w, cx| {
        w.render_frame(cx);
        w.click("node-row-7", cx);
        w.render_frame(cx);
        assert!(w.find("node-row-7-details").visible());
        assert!(w.try_find("node-row-11-details").is_none());
        assert!(
            w.find("cc-peer-picker")
                .value()
                .unwrap_or_default()
                .contains("Alpha-GW")
        );
    })
    .unwrap();

    // 2. Switch to peer B via lower cc-peer-picker -> upper NodeTable syncs to B.
    cx.update_window(h.window, |_, w, cx| {
        reveal(w, "detail-scroll-1", "cc-peer-picker", cx);
        w.click("cc-peer-picker", cx);
        w.render_frame(cx);
        w.click("cc-peer-picker-item-1", cx);
        w.render_frame(cx);
        assert!(w.try_find("node-row-7-details").is_none());
        assert!(w.try_find("node-row-11-details").is_some());
        assert!(
            w.find("cc-peer-picker")
                .value()
                .unwrap_or_default()
                .contains("Beta-Edge")
        );
    })
    .unwrap();

    // 3. Reorder NodeTable via column sort -> peer B remains selected in both views.
    cx.update_window(h.window, |_, w, cx| {
        reveal(w, "detail-scroll-1", "nodes-table-header-name", cx);
        w.click("nodes-table-header-name", cx);
        w.render_frame(cx);
        w.click("nodes-table-header-name", cx);
        w.render_frame(cx);
        assert!(w.try_find("node-row-11-details").is_some());
        assert!(w.try_find("node-row-7-details").is_none());
        assert!(
            w.find("cc-peer-picker")
                .value()
                .unwrap_or_default()
                .contains("Beta-Edge")
        );
    })
    .unwrap();

    // 4. Peer B goes offline -> both upper table details and diagnostic selection clear cleanly.
    store
        .watched
        .as_mut()
        .unwrap()
        .nodes
        .as_mut()
        .unwrap()
        .retain(|n| n.peer_id != peer_b);
    h.push_store(store, cx);
    cx.update_window(h.window, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("node-row-11-details").is_none());
        assert!(w.try_find("node-row-7-details").is_none());
        assert!(w.find("cc-peer-unselected").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn peer_picker_search_filters_live_and_clears_across_eight_seven_eight_peers(
    cx: &mut TestAppContext,
) {
    let h = TestHarness::new(
        cx,
        Box::new(FakeTray::available().0),
        FakeInstaller::ok().0,
        false,
    );
    cx.update(|cx| cx.set_reduce_motion(true));
    let make_nodes = |count: u32| -> Vec<Node> {
        (0..count)
            .map(|i| Node {
                peer_id: 100 + i,
                hostname: if i == 0 {
                    "alpha-unique".into()
                } else {
                    format!("worker-{i:02}")
                },
                ipv4_cidr: format!("10.43.1.{}/24", i + 1),
                cost: 1,
                latency_us: 3000 + i * 500,
                ..Default::default()
            })
            .collect()
    };

    let mut store = fixture(Scene::Available);
    store.watched.as_mut().unwrap().nodes = Some(make_nodes(8));
    h.push_store(store.clone(), cx);
    cx.update(|cx| {
        h.controller.select_instance(Some(id()), cx);
        h.controller.select_detail_tab(DetailTab::Nodes, cx);
    });

    // 1. At 8 peers: open picker, type "alpha" -> live-filters to item 0 only.
    cx.update_window(h.window, |_, w, cx| {
        reveal(w, "detail-scroll-1", "cc-peer-picker", cx);
        w.click("cc-peer-picker", cx);
        w.render_frame(cx);
        assert!(w.find("rich-combo-search").visible());
        assert!(w.try_find("cc-peer-picker-item-7").is_some());
        w.click("rich-combo-search", cx);
        w.input("alpha", cx);
        w.render_frame(cx);
        assert!(w.try_find("cc-peer-picker-item-0").is_some());
        assert!(
            w.try_find("cc-peer-picker-item-1").is_none(),
            "non-matching peers should be filtered out immediately on input"
        );
    })
    .unwrap();

    // 2. Peer 0 ("alpha-unique") goes offline -> 7 peers remain; search hides & clears,
    //    all 7 remaining peers are visible (not locked out by stale "alpha" query).
    store.watched.as_mut().unwrap().nodes = Some(make_nodes(8).into_iter().skip(1).collect());
    h.push_store(store.clone(), cx);
    cx.update_window(h.window, |_, w, cx| {
        w.render_frame(cx);
        assert!(
            w.try_find("rich-combo-search").is_none(),
            "search box hides below 8 peers"
        );
        assert!(
            w.try_find("cc-peer-picker-item-0").is_some()
                && w.try_find("cc-peer-picker-item-6").is_some(),
            "all 7 remaining peers must be selectable when dropping from 8 to 7"
        );
    })
    .unwrap();

    // 3. Another peer joins -> 7 -> 8 peers; search reappears EMPTY with all 8 peers visible.
    let mut eight_again: Vec<Node> = make_nodes(8).into_iter().skip(1).collect();
    eight_again.push(Node {
        peer_id: 200,
        hostname: "worker-08".into(),
        ipv4_cidr: "10.43.1.20/24".into(),
        cost: 1,
        latency_us: 7000,
        ..Default::default()
    });
    store.watched.as_mut().unwrap().nodes = Some(eight_again);
    h.push_store(store, cx);
    cx.update_window(h.window, |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("rich-combo-search").visible());
        assert!(
            w.try_find("cc-peer-picker-item-0").is_some()
                && w.try_find("cc-peer-picker-item-7").is_some(),
            "stale query must not reactivate when returning from 7 to 8 peers"
        );
    })
    .unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn capture(
    app: &mut gpui_kit::HeadlessAppContext,
    main: gpui_kit::AnyWindowHandle,
    controller: &etd_ui::UiController,
    output: &std::path::Path,
    theme: &str,
) {
    for locale in ["en", "zh-CN"] {
        etd_ui::i18n::init(Some(locale));
        let mut waiting = fixture(Scene::Available);
        let holder = make_entry(
            "holder",
            "Studio network",
            InstanceState::ReadyFull,
            ManagementAccess::Available,
            true,
        );
        waiting.instances.insert(holder.id.clone(), holder);
        let status = waiting
            .instances
            .get_mut(&id())
            .unwrap()
            .status
            .as_mut()
            .unwrap();
        status.state = InstanceState::Waiting as i32;
        status.message = "waiting for tcp-forward/127.0.0.1:80, held by instance holder".into();
        app.update(|cx| {
            controller.apply_store(waiting, cx);
            controller.select_instance(Some(id()), cx);
            cx.refresh_windows();
        });
        app.update_window(main, |_, w, cx| {
            w.render_frame(cx);
            let note = w.find("waiting-detail-office");
            assert!(note.visible() && note.label().unwrap().contains("Studio network"));
        })
        .unwrap();
        app.capture_screenshot(main)
            .unwrap()
            .save(output.join(format!("polish-forward-{locale}-{theme}.png")))
            .unwrap();
        for (name, scene, anchor) in [
            ("busy", Scene::Busy, "cc-local"),
            ("session-changed", Scene::SessionChanged, "cc-local"),
            ("available", Scene::Available, "cc-local"),
            ("partial", Scene::Partial, "cc-proxy"),
            ("viewer", Scene::Viewer, "cc-acl"),
            ("missing-catalog", Scene::Unavailable, "cc-proxy"),
        ] {
            app.update(|cx| {
                controller.apply_store(fixture(scene), cx);
                controller.select_instance(Some(id()), cx);
                cx.refresh_windows();
            });
            app.update_window(main, |_, w, cx| {
                reveal(w, "detail-scroll-0", anchor, cx);
                assert!(w.find(anchor).visible(), "{name} {locale} {theme}");
            })
            .unwrap();
            app.capture_screenshot(main)
                .unwrap()
                .save(output.join(format!("cc-{name}-{locale}-{theme}.png")))
                .unwrap();
            if matches!(scene, Scene::Available) {
                app.update(|cx| controller.select_detail_tab(DetailTab::Nodes, cx));
                app.update_window(main, |_, w, cx| {
                    reveal(w, "detail-scroll-1", "cc-peer-picker", cx);
                    w.click("cc-peer-picker", cx);
                    w.click("cc-peer-picker-item-0", cx);
                    reveal(w, "detail-scroll-1", "cc-connections", cx);
                    assert!(w.find("cc-connections").visible());
                })
                .unwrap();
                app.capture_screenshot(main)
                    .unwrap()
                    .save(output.join(format!("cc-connections-{locale}-{theme}.png")))
                    .unwrap();
            }
        }
    }
    etd_ui::i18n::init(Some("en"));
    app.update(|cx| cx.refresh_windows());
}
