//! Basic readiness waits, within a bounded grace, for the read-back of the
//! objects a kernel creates with its interface (topic#136). Upstream creates
//! the per-interface firewall rules just before the interface's address;
//! a stop right after readiness used to find them without a recorded
//! credential, so they stayed as candidates and the generation was
//! quarantined. A rule that never appears never fails the start.
mod common;
mod lifecycle_common;

use etd_contract::{Desired, InstanceState as S};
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

#[tokio::test]
async fn stopping_one_network_publishes_its_candidates_until_retry_closes_them() {
    use etd_contract::{
        Role,
        v1::{GetReclaimReportRequest, SnapshotRequest},
    };
    use etd_host_core::stub::host_service_server::HostService;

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
    let before_stop = h.handle.view();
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
    // Both RPCs must consult the ledger even with a stale published view.
    let fixture = common::Fixture::new().await;
    fixture.port.view.send_replace(before_stop);
    let service = fixture.service.with_reclaim_engine(h.reclaim.clone());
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
