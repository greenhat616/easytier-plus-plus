//! Straight-line simple-mode state table, selection and tray behavior.
mod common;

use common::{STREAM, id, snapshot, state_event, view};
use etd_app::{
    Failure, HostLink, LaunchFailure, LaunchFailureKind, Operation, OperationKind, OperationStatus,
    StateStore, SyncState, TrayIndicator, UserCommand, WatchedInstance,
    launcher_session::HostChoice,
    reducer::{apply_connection, apply_event, apply_snapshot},
    simple::{
        SimpleView,
        address::{AddressMode, RoomAddress},
        online_preset,
        tray_model::{COPY_IP_ID, DISCONNECT_ID, SimpleTrayModel},
        vm::{
            MembersState, SimpleAction as A, SimpleBanner as B, SimpleJoinFailure,
            SimplePhase as P, SimplePick, SimpleVm, advanced_setting_count, pick_simple_instance,
            quit_disconnect, simple_host_mode,
        },
    },
};
use etd_client::{CallError, ConnectionState};
use etd_contract::{
    Desired, HostMode, HostPhase, InstanceId, InstanceState, Negotiated, QueryKind, RequestId,
    Role, capability,
    v1::{ManagementAccess, Node, StringList},
};

fn store_for(mode: HostMode, instances: &[(u32, Desired, InstanceState)]) -> StateStore {
    let mut store = StateStore::default();
    apply_connection(
        &mut store,
        ConnectionState::Connected(Box::new(Negotiated {
            major: 1,
            minor: 1,
            capabilities: vec![capability::QUERY_NODES.into()],
            role: Role::Control,
            host_mode: mode,
            host_phase: HostPhase::Serving,
            host_build: String::new(),
            stream_id: STREAM.into(),
        })),
    );
    apply_snapshot(
        &mut store,
        snapshot(
            1,
            0,
            instances
                .iter()
                .map(|(n, wanted, state)| view(*n, *wanted, *state))
                .collect(),
        ),
    );
    store
}

fn selected() -> InstanceId {
    InstanceId(id(1))
}

fn vm(store: &StateStore) -> SimpleVm {
    SimpleVm::derive(store, Some(&selected()), Some(HostMode::Service))
}

#[test]
fn installed_service_does_not_hide_the_active_elevated_room() {
    let mut store = store_for(
        HostMode::ElevatedSession,
        &[(1, Desired::Running, InstanceState::ReadyFull)],
    );
    let selected = selected();
    let next_host = simple_host_mode(&store, true, Some(HostChoice::ElevatedSession));
    assert_eq!(next_host, Some(HostMode::Service));
    let model = SimpleVm::derive(&store, Some(&selected), next_host);
    assert_eq!((model.phase, model.action), (P::Connected, A::Disconnect));
    store.simple_join_failure = Some((selected.clone(), SimpleJoinFailure::RoomAlreadyActive));
    let model = SimpleVm::derive(&store, Some(&selected), next_host);
    assert_eq!(
        (model.phase, model.action, model.banner),
        (
            P::Connected,
            A::Disconnect,
            Some(B::JoinNotApplied(SimpleJoinFailure::RoomAlreadyActive))
        )
    );
    store.simple_join_failure = None;
    store.link = HostLink::Reconnecting { attempt: 1 };
    let tray = SimpleTrayModel::derive(&store, Some(&selected));
    assert_eq!(
        (tray.phase, tray.indicator),
        (P::Connecting, TrayIndicator::Connecting)
    );
    assert!(tray.ip.is_none() && !tray.can_disconnect);
}

#[test]
fn rejected_join_does_not_hide_backoff_and_clears_when_the_room_changes_state() {
    let mut store = store_for(
        HostMode::Service,
        &[
            (1, Desired::Running, InstanceState::Backoff),
            (2, Desired::Running, InstanceState::ReadyFull),
        ],
    );
    let selected = selected();
    store.simple_join_failure = Some((selected.clone(), SimpleJoinFailure::RoomAlreadyActive));
    assert!(matches!(vm(&store).banner, Some(B::Backoff { .. })));
    apply_event(&mut store, state_event(1, 2, InstanceState::Stopped));
    assert!(store.simple_join_failure.is_some());
    apply_event(&mut store, state_event(2, 1, InstanceState::ReadyFull));
    assert!(store.simple_join_failure.is_none());
    assert_eq!(vm(&store).action, A::Disconnect);
    store.simple_join_failure = Some((selected, SimpleJoinFailure::RoomAlreadyActive));
    apply_snapshot(
        &mut store,
        snapshot(
            2,
            2,
            vec![view(1, Desired::Stopped, InstanceState::Stopped)],
        ),
    );
    assert!(store.simple_join_failure.is_none());
}

#[test]
fn every_instance_condition_has_a_distinct_safe_action() {
    use InstanceState::*;
    for (state, desired, phase, action, banner) in [
        (Stopped, Desired::Stopped, P::Lobby, A::Connect, None),
        (
            Stopped,
            Desired::Running,
            P::Connecting,
            A::None,
            Some(B::Starting),
        ),
        (
            Starting,
            Desired::Running,
            P::Connecting,
            A::None,
            Some(B::Starting),
        ),
        (
            ReadyBasic,
            Desired::Running,
            P::Connected,
            A::Disconnect,
            Some(B::ManagementUnavailable),
        ),
        (
            ReadyFull,
            Desired::Running,
            P::Connected,
            A::Disconnect,
            None,
        ),
        (
            ReadyFull,
            Desired::Stopped,
            P::Disconnecting,
            A::None,
            Some(B::Stopping),
        ),
        (
            Stopping,
            Desired::Stopped,
            P::Disconnecting,
            A::None,
            Some(B::Stopping),
        ),
        (
            Reclaiming,
            Desired::Stopped,
            P::Disconnecting,
            A::None,
            Some(B::Reclaiming),
        ),
        (
            Backoff,
            Desired::Running,
            P::Connecting,
            A::Disconnect,
            Some(B::Backoff {
                next_restart_unix_ms: 0,
            }),
        ),
        (
            GaveUp,
            Desired::Running,
            P::GaveUp,
            A::RetryStart,
            Some(B::GaveUp),
        ),
        (
            Quarantined,
            Desired::Running,
            P::Failed,
            A::RetryReclaim,
            Some(B::Quarantined),
        ),
        (
            CutUnconfirmed,
            Desired::Stopped,
            P::Failed,
            A::RetryConfirmStop,
            Some(B::CutUnconfirmed),
        ),
        (
            Waiting,
            Desired::Running,
            P::Connecting,
            A::Disconnect,
            Some(B::Waiting),
        ),
        (
            Unspecified,
            Desired::Running,
            P::Connecting,
            A::None,
            Some(B::UnknownInstance),
        ),
    ] {
        let store = store_for(HostMode::Service, &[(1, desired, state)]);
        let model = vm(&store);
        assert_eq!(
            (model.phase, model.action, model.banner),
            (phase, action, banner),
            "{state:?}"
        );
    }
}

#[test]
fn host_states_disable_unsafe_mutations_and_keep_last_known_card() {
    let mut store = store_for(
        HostMode::Service,
        &[(1, Desired::Running, InstanceState::ReadyFull)],
    );
    store.link = HostLink::Reconnecting { attempt: 1 };
    let m = vm(&store);
    assert_eq!(
        (m.phase, m.action, m.banner),
        (P::Connected, A::None, Some(B::HostReconnecting))
    );
    assert!(!m.can_stop_other_networks);
    store.session_host_exited = true;
    assert_eq!(
        (vm(&store).action, vm(&store).banner),
        (A::Connect, Some(B::SessionExited))
    );
    store.session_host_exited = false;
    store.unverified_host = Some("details".into());
    assert_eq!(
        (vm(&store).action, vm(&store).banner),
        (A::None, Some(B::HostUnverified))
    );
    store.unverified_host = None;
    store.link = HostLink::UpgradeRequired {
        host_major: 2,
        host_minor: 0,
    };
    assert_eq!(
        (vm(&store).action, vm(&store).banner),
        (A::None, Some(B::UpgradeRequired))
    );
    store.link = HostLink::LaunchFailed(LaunchFailure {
        mode: Some(HostMode::Service),
        kind: LaunchFailureKind::Timeout,
        message: "details".into(),
    });
    assert!(matches!(vm(&store).banner, Some(B::LaunchFailed(_))));
    store.link = HostLink::Connected;
    store.sync = SyncState::Stale;
    assert_eq!(
        (vm(&store).action, vm(&store).banner),
        (A::None, Some(B::HostPending))
    );
    store.sync = SyncState::Synced;
    for (phase, banner) in [
        (HostPhase::SelfCheck, B::HostSelfCheck),
        (HostPhase::DiagnosticOnly, B::HostDiagnostic),
        (HostPhase::ShuttingDown, B::HostShuttingDown),
        (HostPhase::Unspecified, B::UnknownHostPhase),
    ] {
        store.phase = phase;
        assert_eq!(
            (vm(&store).action, vm(&store).banner),
            (A::None, Some(banner))
        );
    }
    store.phase = HostPhase::Serving;
    store.negotiated.as_mut().unwrap().role = Role::Viewer;
    assert_eq!(
        (vm(&store).action, vm(&store).banner),
        (A::None, Some(B::PermissionDenied))
    );
}

#[test]
fn lobby_without_host_only_connects_after_privilege_choice() {
    let mut store = StateStore::default();
    for link in [HostLink::Idle, HostLink::NoHost, HostLink::Closed] {
        store.link = link;
        let no_choice = SimpleVm::derive(&store, None, None);
        assert_eq!(
            (no_choice.phase, no_choice.action, no_choice.banner),
            (P::Lobby, A::None, Some(B::ChooseHost))
        );
        let choice = SimpleVm::derive(&store, None, Some(HostMode::ElevatedSession));
        assert_eq!(
            (choice.phase, choice.action, choice.banner),
            (P::Lobby, A::Connect, None)
        );
    }
    for link in [HostLink::Launching(HostMode::Service), HostLink::Connecting] {
        store.link = link;
        let model = vm(&store);
        assert_eq!(
            (model.phase, model.action, model.banner),
            (P::Connecting, A::None, Some(B::HostPending))
        );
    }
}

#[test]
fn pending_and_failed_apply_use_the_same_request_for_an_unconfirmed_retry() {
    let mut store = store_for(HostMode::Service, &[]);
    let instance = selected();
    store.simple_connecting = Some(instance.clone());
    assert_eq!(
        (vm(&store).phase, vm(&store).action),
        (P::Connecting, A::None)
    );
    assert_eq!(
        SimpleTrayModel::derive(&store, Some(&instance)).indicator,
        TrayIndicator::Connecting
    );
    store.simple_connecting = None;
    let request_id = RequestId("request".into());
    store.operations.push(Operation {
        request_id: request_id.clone(),
        instance: Some(instance),
        kind: OperationKind::Apply,
        status: OperationStatus::Queued,
    });
    assert_eq!(
        (vm(&store).phase, vm(&store).action),
        (P::Connecting, A::None)
    );
    let failure = Failure::Call(CallError::Unavailable("details".into()));
    store.operations[0].status = OperationStatus::Unconfirmed(failure.clone());
    assert_eq!(
        (vm(&store).phase, vm(&store).action, vm(&store).banner),
        (
            P::Failed,
            A::RetryOperation(request_id),
            Some(B::OperationUnconfirmed(failure.clone()))
        )
    );
    store.operations[0].status = OperationStatus::Failed(failure.clone());
    assert_eq!(
        (vm(&store).phase, vm(&store).action, vm(&store).banner),
        (P::Failed, A::Connect, Some(B::OperationFailed(failure)))
    );
}

#[test]
fn pick_and_host_choice_do_not_modify_other_networks() {
    let empty = StateStore::default();
    assert_eq!(pick_simple_instance(&empty, None), SimplePick::None);
    assert_eq!(simple_host_mode(&empty, false, None), None);
    assert_eq!(
        simple_host_mode(&empty, false, Some(HostChoice::ElevatedSession)),
        Some(HostMode::ElevatedSession)
    );
    assert_eq!(
        simple_host_mode(&empty, true, Some(HostChoice::ElevatedSession)),
        Some(HostMode::Service)
    );
    let one = store_for(
        HostMode::Service,
        &[(1, Desired::Running, InstanceState::ReadyFull)],
    );
    assert_eq!(
        pick_simple_instance(&one, None),
        SimplePick::Selected(selected())
    );
    let two = store_for(
        HostMode::Service,
        &[
            (1, Desired::Running, InstanceState::ReadyFull),
            (2, Desired::Running, InstanceState::ReadyBasic),
        ],
    );
    assert_eq!(
        pick_simple_instance(&two, None),
        SimplePick::Choose(vec![selected(), InstanceId(id(2))])
    );
    assert_eq!(
        pick_simple_instance(&two, Some(&selected())),
        SimplePick::Selected(selected())
    );
    assert_eq!(vm(&two).other_running, [InstanceId(id(2))]);
    assert!(vm(&two).can_stop_other_networks);
    assert_eq!(quit_disconnect(&two, Some(&selected()), false), None);
    assert_eq!(
        quit_disconnect(&two, Some(&selected()), true),
        Some(UserCommand::DisconnectSimpleOnExit(selected()))
    );

    let user = store_for(
        HostMode::User,
        &[(1, Desired::Running, InstanceState::ReadyFull)],
    );
    assert_eq!(simple_host_mode(&user, false, None), None);
    assert_eq!(
        (vm(&user).action, vm(&user).banner),
        (A::None, Some(B::HostSwitchBlocked))
    );
}

#[test]
fn members_and_copy_ip_are_scoped_and_do_not_turn_missing_data_into_empty() {
    let instance = selected();
    let mut store = store_for(
        HostMode::Service,
        &[(1, Desired::Running, InstanceState::ReadyFull)],
    );
    let status = store
        .instances
        .get_mut(&instance)
        .unwrap()
        .status
        .as_mut()
        .unwrap();
    status.addresses = vec!["fd00::1/64".into(), "10.1.2.3/24".into()];
    status.management = ManagementAccess::Pending as i32;
    assert_eq!(vm(&store).members, MembersState::Pending);
    store.negotiated.as_mut().unwrap().capabilities.clear();
    assert_eq!(vm(&store).members, MembersState::Unsupported);
    store
        .negotiated
        .as_mut()
        .unwrap()
        .capabilities
        .push(capability::QUERY_NODES.into());
    store
        .instances
        .get_mut(&instance)
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .management = ManagementAccess::LifecycleOnly as i32;
    assert_eq!(vm(&store).members, MembersState::Unavailable);
    store
        .instances
        .get_mut(&instance)
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .management = ManagementAccess::Available as i32;
    assert_eq!(vm(&store).members, MembersState::Loading);
    let mut watched = WatchedInstance::new(InstanceId(id(2)));
    watched.nodes = Some(vec![Node::default()]);
    store.watched = Some(watched);
    assert_eq!(vm(&store).members, MembersState::Loading);
    store.watched.as_mut().unwrap().id = instance.clone();
    assert_eq!(
        vm(&store).members,
        MembersState::Ready(vec![Node::default()])
    );
    let failure = Failure::Call(CallError::Unavailable("details".into()));
    store
        .watched
        .as_mut()
        .unwrap()
        .errors
        .push((QueryKind::Nodes, failure.clone()));
    assert_eq!(vm(&store).members, MembersState::Failed(failure));
    let tray = SimpleTrayModel::derive(&store, Some(&instance));
    assert_eq!(tray.indicator, TrayIndicator::Connected);
    assert_eq!(tray.ip.as_deref(), Some("10.1.2.3"));
    let menu = tray.menu("status", Some("ip"), "disconnect", "open", "quit");
    assert!(menu.items.iter().any(|i| i.id == COPY_IP_ID && i.enabled));
    assert!(
        menu.items
            .iter()
            .any(|i| i.id == DISCONNECT_ID && i.enabled)
    );
    store.sync = SyncState::Stale;
    let tray = SimpleTrayModel::derive(&store, Some(&instance));
    assert!(tray.ip.is_none());
    assert!(!tray.can_disconnect);
    store.sync = SyncState::Synced;
    store
        .instances
        .get_mut(&instance)
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .state = InstanceState::Stopped as i32;
    assert!(
        SimpleTrayModel::derive(&store, Some(&instance))
            .ip
            .is_none()
    );
}

#[test]
fn advanced_count_excludes_visible_fields_and_counts_presence() {
    let mut spec = online_preset();
    assert_eq!(advanced_setting_count(&spec), 0);
    let mut form = SimpleView::from_spec(&spec);
    form.room_name = "changed".into();
    form.local_port = etd_app::simple::options::SimplePort::Fixed(11010);
    form.direct_protocol = etd_app::simple::options::DirectProtocol::Udp;
    form.tcp_acceleration = etd_app::simple::options::TcpAcceleration::Quic;
    form.compression = etd_app::simple::options::DataCompression::Zstd;
    form.latency_first = true;
    form.disable_p2p = true;
    form.private_mode = true;
    form.enable_udp_broadcast_relay = false;
    form.address = RoomAddress::configure(AddressMode::Fixed, "10.20.0.5", "10.20.0.0/24").unwrap();
    (spec, _) = form.merge(&spec, None);
    assert_eq!(advanced_setting_count(&spec), 0);
    spec.mtu = 1300;
    spec.proxy_cidrs.push("10.0.0.0/8".into());
    spec.stun_servers = Some(StringList { values: Vec::new() });
    spec.flags.as_mut().unwrap().disable_upnp = true;
    assert_eq!(advanced_setting_count(&spec), 4);
    // Unrepresentable values for simple options count as Pro settings.
    spec.listeners = vec!["ws://0.0.0.0:11011".into()];
    spec.flags.as_mut().unwrap().default_protocol = Some("wg".into());
    spec.flags.as_mut().unwrap().enable_kcp_proxy = true;
    spec.flags.as_mut().unwrap().enable_quic_proxy = true;
    spec.flags.as_mut().unwrap().compression = "lzo".into();
    assert_eq!(advanced_setting_count(&spec), 8);
}

#[test]
fn port_in_use_banner_enables_auto_port_switch_only_on_fixed_port_rooms() {
    let id = selected();
    let mut store = store_for(
        HostMode::Service,
        &[(1, Desired::Running, InstanceState::GaveUp)],
    );
    let entry = store.instances.get_mut(&id).unwrap();
    let spec = entry.desired.as_mut().unwrap().spec.as_mut().unwrap();
    spec.listeners = vec!["tcp://0.0.0.0:11010".into(), "udp://0.0.0.0:11010".into()];
    entry.notice = Some(etd_contract::v1::Notice {
        level: etd_contract::v1::NoticeLevel::Error as i32,
        code: "instance.listener_port_in_use".into(),
        message: "11010".into(),
        instance_id: id.0.clone(),
    });
    assert_eq!(
        vm(&store).banner,
        Some(B::PortInUse {
            port: 11010,
            can_switch_auto: true,
        })
    );

    // Fallback to status message after reconnect when live notice is absent.
    let entry = store.instances.get_mut(&id).unwrap();
    entry.notice = None;
    entry.status.as_mut().unwrap().message = "local listener port 11010 is already in use".into();
    assert_eq!(
        vm(&store).banner,
        Some(B::PortInUse {
            port: 11010,
            can_switch_auto: true,
        })
    );

    // Custom Pro listeners do not offer the one-click switch.
    store
        .instances
        .get_mut(&id)
        .unwrap()
        .desired
        .as_mut()
        .unwrap()
        .spec
        .as_mut()
        .unwrap()
        .listeners = vec!["ws://0.0.0.0:11010".into()];
    assert_eq!(
        vm(&store).banner,
        Some(B::PortInUse {
            port: 11010,
            can_switch_auto: false,
        })
    );
}

#[test]
fn duplicate_warning_requires_a_verified_current_member_sample() {
    let id = selected();
    let mut store = store_for(
        HostMode::Service,
        &[(1, Desired::Running, InstanceState::ReadyFull)],
    );
    let status = store
        .instances
        .get_mut(&id)
        .unwrap()
        .status
        .as_mut()
        .unwrap();
    status.management = ManagementAccess::Available as i32;
    status.addresses = vec!["10.20.0.5/24".into()];
    let own = Node {
        peer_id: 1,
        is_self: true,
        ipv4_cidr: "10.20.0.5/24".into(),
        ..Default::default()
    };
    let other = Node {
        peer_id: 2,
        ipv4_cidr: "10.20.0.5/16".into(),
        ..Default::default()
    };
    let mut watch = WatchedInstance::new(id);
    watch.nodes = Some(vec![own.clone()]);
    store.watched = Some(watch);
    assert_eq!(vm(&store).duplicate_ipv4, None);
    store.watched.as_mut().unwrap().nodes = Some(vec![own, other]);
    assert_eq!(
        vm(&store).duplicate_ipv4,
        Some("10.20.0.5".parse().unwrap())
    );
    store.sync = SyncState::Stale;
    assert_eq!(vm(&store).duplicate_ipv4, None);
    store.sync = SyncState::Synced;
    store.watched.as_mut().unwrap().errors.push((
        QueryKind::Nodes,
        Failure::Call(CallError::Unavailable("test".into())),
    ));
    assert_eq!(vm(&store).duplicate_ipv4, None);
}

#[test]
fn broadcast_relay_support_tracks_host_capability_advertisement() {
    let mut store = store_for(HostMode::Service, &[]);
    assert!(!vm(&store).supports_udp_broadcast_relay);
    store
        .negotiated
        .as_mut()
        .unwrap()
        .capabilities
        .push(capability::CONFIG_UDP_BROADCAST_RELAY.into());
    assert!(vm(&store).supports_udp_broadcast_relay);
    // Before any host has connected, keep the option available in the lobby.
    store.negotiated = None;
    assert!(vm(&store).supports_udp_broadcast_relay);
}
