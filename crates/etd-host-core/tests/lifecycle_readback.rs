//! Basic readiness waits, within a bounded grace, for the read-back of the
//! objects a kernel creates with its interface (topic#136). Upstream creates
//! the per-interface firewall rules just before the interface's address;
//! a stop right after readiness used to find them without a recorded
//! credential, so they stayed as candidates and the generation was
//! quarantined. A rule that never appears never fails the start.
mod common;
mod lifecycle_common;

use etd_contract::{
    Desired, InstanceState as S, Role,
    v1::{
        CandidateAction, CandidateDecision, GetReclaimReportRequest, MutationHeader,
        ResolveCandidatesRequest, SnapshotRequest, event,
    },
};
use etd_host_core::{service::ContractService, stub::host_service_server::HostService};
use etd_sysfx::{EffectKind, EffectState, ObjectKey};
use lifecycle_common::*;
use std::time::Duration;

const RULE: EffectKind = EffectKind::WinFirewallRule;

/// A kernel that creates its per-interface rules only when the test says.
fn late_rules() -> World {
    let world = World::new();
    world.extras(PlanExtras {
        interface_rules: true,
        ..PlanExtras::default()
    });
    world.behave(KernelBehaviour {
        late_interface_rules: true,
        ..KernelBehaviour::default()
    });
    world
}

fn ready(h: &Host<'_>, instance: &str) -> bool {
    matches!(h.state(instance), S::ReadyBasic | S::ReadyFull)
}

fn holding(h: &Host<'_>, instance: &str) -> bool {
    h.status(instance)
        .is_some_and(|s| s.state() == S::Starting && s.message.contains("reading back"))
}

fn rule_keys(world: &World, instance: &str) -> Vec<ObjectKey> {
    let ObjectKey::Interface {
        name: Some(name), ..
    } = world.interface_key(instance)
    else {
        unreachable!("a derived interface name")
    };
    interface_rule_keys(&name)
}

/// The per-interface rule records of `instance`'s open generation.
async fn rule_states(world: &World, instance: &str) -> Vec<(EffectState, bool)> {
    world
        .open_records(instance)
        .await
        .into_iter()
        .filter(|e| e.kind == RULE)
        .map(|e| {
            let credential = e
                .observation
                .as_ref()
                .is_some_and(|o| o.credential.is_some());
            (e.state, credential)
        })
        .collect()
}

/// Stopped, the generation closed and the rules reclaimed: nothing held.
async fn stopped_clean(world: &World, h: &mut Host<'_>, instance: &str) {
    h.wait_state(instance, S::Stopped).await;
    let open = world.open_records(instance).await;
    assert!(open.is_empty(), "nothing left open: {open:#?}");
    for key in rule_keys(world, instance) {
        assert!(world.sys.find(RULE, &key).is_none(), "{key:?} reclaimed");
    }
}

async fn cleanup_service(h: &Host<'_>) -> ContractService {
    let auth = common::Fixture::new().await.auth;
    ContractService::new(
        etd_contract::HostMode::Service,
        h.world.ledger.clone(),
        etd_sysfx::InstallKey([7; 32]),
        auth,
        h.world.store.clone(),
        h.handle.clone(),
        vec![
            etd_contract::capability::RECLAIM.into(),
            etd_contract::capability::RECLAIM_CANDIDATES.into(),
        ],
        64,
    )
    .with_reclaim_refresh(h.refresh.clone())
}

async fn preexisting(world: &World) -> Host<'_> {
    world.extras(PlanExtras {
        shared_drivers: true,
        ..Default::default()
    });
    world
        .sys
        .create_foreign(EffectKind::Driver, shared_driver_keys()[0].clone());
    let mut h = world.start();
    h.wait_serving().await;
    h.apply("a", spec("net"), Desired::Running).await;
    h.wait_state("a", S::ReadyFull).await;
    assert!(h.snapshot().reclaim.is_none_or(|r| r.conflicts.is_empty()));
    h
}

#[tokio::test]
async fn concurrent_refresh_covers_the_report_event_with_its_snapshot_cursor() {
    let world = World::new();
    let mut h = preexisting(&world).await;
    let service = cleanup_service(&h).await;
    let before = h.handle.view().seq;
    let (snapshot, report) = tokio::join!(
        service.snapshot(common::request(SnapshotRequest {}, Role::Viewer)),
        service.get_reclaim_report(common::request(GetReclaimReportRequest {}, Role::Viewer))
    );
    let snapshot = snapshot.unwrap().into_inner();
    let cursor = snapshot.cursor.unwrap().seq;
    let current = snapshot.reclaim.unwrap();
    assert_eq!(current.conflicts.len(), 1);
    assert_eq!(report.unwrap().into_inner(), current);
    assert!(cursor > before);
    // Delay delivery until both RPCs finish. The log contains the old boot
    // report as well as the refresh. Replaying only events after the
    // returned cursor must never bring back the old report.
    h.settle_sync();
    let mut published = None;
    let mut saw_old = false;
    for e in &h.log {
        if let event::Payload::ReclaimReport(r) = &e.payload {
            if e.seq <= cursor {
                saw_old |= r.conflicts.is_empty();
                published = Some(r);
            } else {
                assert_eq!(r, &current);
            }
        }
    }
    assert!(saw_old);
    assert_eq!(published, Some(&current));
}

#[tokio::test]
async fn refreshed_conflict_can_be_kept_without_an_intervening_reclaim() {
    let world = World::new();
    let mut h = preexisting(&world).await;
    let service = cleanup_service(&h).await;
    let report = service
        .get_reclaim_report(common::request(GetReclaimReportRequest {}, Role::Viewer))
        .await
        .unwrap()
        .into_inner();
    let request = ResolveCandidatesRequest {
        header: Some(MutationHeader {
            request_id: "keep-existing".into(),
            expected_revision: h.snapshot().revision,
        }),
        decisions: vec![CandidateDecision {
            candidate_id: report.conflicts[0].conflict_id.clone(),
            action: CandidateAction::Keep as i32,
        }],
    };
    let response = service
        .resolve_candidates(common::request(request, Role::Admin))
        .await
        .unwrap();
    assert!(response.into_inner().receipt.is_some());
    h.until("KEEP removed the conflict", |h| {
        h.snapshot().reclaim.is_some_and(|r| r.conflicts.is_empty())
    })
    .await;
}

#[tokio::test]
async fn stopping_one_network_publishes_its_candidates_until_retry_closes_them() {
    let world = late_rules();
    world.extras(PlanExtras {
        shared_drivers: true,
        interface_rules: true,
        ..PlanExtras::default()
    });
    // One pre-existing driver conflict and one product record in the notes.
    world
        .sys
        .create_foreign(EffectKind::Driver, shared_driver_keys()[0].clone());
    let mut h = world.start();
    h.wait_serving().await;
    for id in ["a", "b"] {
        h.apply(id, spec(id), Desired::Running).await;
        h.wait_state(id, S::ReadyFull).await;
    }
    // Only B's two rules appeared without creation credentials.
    let keys = rule_keys(&world, "b");
    for key in &keys {
        let id = world.sys.create_ours(RULE, key.clone());
        let mut rule = world.sys.get(id).unwrap();
        rule.credential = None;
        world.sys.vanish(RULE, key);
        world.sys.insert(rule);
    }
    h.set_desired("b", Desired::Stopped).await.unwrap();
    h.wait_state("b", S::Quarantined).await;
    let report = h.snapshot().reclaim.unwrap();
    assert_eq!(report.conflicts.len(), 1);
    assert!(!report.notes.is_empty());
    assert_eq!(report.candidates.len(), 2);
    assert!(
        report
            .candidates
            .iter()
            .all(|c| c.instance_id == "b" && c.epoch == 1)
    );
    assert_eq!(report.instances.len(), 1);
    assert_eq!(report.instances[0].instance_id, "b");
    assert_eq!(
        report.instances[0].status(),
        etd_contract::v1::ReclaimStatus::AwaitingConfirmation
    );
    let service = cleanup_service(&h).await;
    let refreshed = service
        .get_reclaim_report(common::request(GetReclaimReportRequest {}, Role::Viewer))
        .await
        .unwrap()
        .into_inner();
    let snapshot = service
        .snapshot(common::request(SnapshotRequest {}, Role::Viewer))
        .await
        .unwrap()
        .into_inner();
    for fresh in [refreshed, snapshot.reclaim.unwrap()] {
        assert_eq!(fresh.candidates, report.candidates);
        assert_eq!(fresh.instances, report.instances);
        assert_eq!(fresh.conflicts, report.conflicts);
        assert_eq!(fresh.notes, report.notes);
    }
    for key in &keys {
        assert!(world.sys.vanish(RULE, key));
    }
    h.retry_reclaim("b").await;
    h.wait_state("b", S::Stopped).await;
    let report = h.snapshot().reclaim.unwrap();
    assert!(report.candidates.is_empty());
    assert!(report.instances.is_empty());
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(h.state("a"), S::ReadyFull);
}

#[tokio::test]
async fn a_stop_right_after_readiness_leaves_no_candidates() {
    let world = late_rules();
    let mut h = world.start();
    h.wait_serving().await;
    h.apply("a", spec("net"), Desired::Running).await;

    // The address is up, the rules are not yet: readiness waits.
    h.until("readiness held for the read-back", |h| holding(h, "a"))
        .await;
    world.create_interface_rules("a");
    h.until("ready", |h| ready(h, "a")).await;

    // Ready means read back: both records carry the rules' credentials.
    let states = rule_states(&world, "a").await;
    assert_eq!(states, vec![(EffectState::Applied, true); 2]);

    h.set_desired("a", Desired::Stopped).await.unwrap();
    stopped_clean(&world, &mut h, "a").await;
}

#[tokio::test]
async fn readiness_comes_after_the_grace_when_a_rule_never_appears() {
    let world = late_rules();
    let mut h = world.start();
    h.wait_serving().await;
    h.apply("a", spec("net"), Desired::Running).await;
    h.until("readiness held for the read-back", |h| holding(h, "a"))
        .await;
    let held_at = world.clock.now();

    // Not a start failure: ready once the grace has passed.
    h.until("ready after the grace", |h| ready(h, "a")).await;
    assert!(world.clock.now() - held_at >= world.config.readback_grace);
    assert_eq!(
        rule_states(&world, "a").await,
        vec![(EffectState::Planned, false); 2]
    );

    // Read-back goes on: a rule appearing later still gets its credential.
    world.create_interface_rules("a");
    let mut read_back = false;
    for _ in 0..50 {
        h.idle(Duration::from_millis(100), Duration::from_millis(100))
            .await;
        if rule_states(&world, "a").await == vec![(EffectState::Applied, true); 2] {
            read_back = true;
            break;
        }
    }
    assert!(read_back, "the late rules were read back after readiness");
    h.set_desired("a", Desired::Stopped).await.unwrap();
    stopped_clean(&world, &mut h, "a").await;
}

#[tokio::test]
async fn nothing_to_read_back_means_no_wait() {
    // No per-interface rules planned: nothing holds readiness, which comes
    // well within the grace.
    let world = World::new();
    let mut h = world.start();
    h.wait_serving().await;
    h.apply("a", spec("net"), Desired::Running).await;
    h.until_by(
        "ready without a read-back wait",
        Duration::from_millis(100),
        world.config.readback_grace / 2,
        |h| ready(h, "a"),
    )
    .await;
    assert!(
        !h.log
            .iter()
            .any(|e| format!("{e:?}").contains("reading back")),
        "readiness never waited"
    );
}

#[tokio::test]
async fn a_stop_during_the_wait_reads_back_first() {
    let world = late_rules();
    let mut h = world.start();
    h.wait_serving().await;
    h.apply("a", spec("net"), Desired::Running).await;
    h.until("readiness held for the read-back", |h| holding(h, "a"))
        .await;

    // The rules appear and the stop comes before the next tick (the fake
    // clock stands still): the last read-back before the stop records them.
    world.create_interface_rules("a");
    h.set_desired("a", Desired::Stopped).await.unwrap();
    stopped_clean(&world, &mut h, "a").await;
}
