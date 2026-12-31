//! Process lifetimes never overlap. Delayed cleanup may outlive a generation.
mod lifecycle_common;

use etd_contract::{Desired, InstanceState as S};
use etd_proc::{Exit, ExitCause};
use etd_sysfx::{EffectKind, Epoch, Ledger, LedgerError, ReclaimError};
use etd_testkit::fakes::system::{Fault, Step};
use lifecycle_common::*;

fn crash() -> Exit {
    Exit {
        code: Some(3),
        signal: None,
        cause: ExitCause::Exited,
    }
}

#[tokio::test]
async fn system_hosts_require_windows_magic_dns_policy_probe() {
    use etd_contract::HostMode;
    for mode in [HostMode::Service, HostMode::ElevatedSession] {
        let world = World::with_mode(mode, true);
        world.driver.set_interface_kind(EffectKind::WinTunAdapter);
        let mut host = world.start();
        host.wait_serving().await;
        let mut legacy = spec("net");
        legacy.magic_dns = true;
        let plan = host.plan("a", Some(legacy), true).await;
        assert_eq!(plan.unwrap_err().features, ["magic_dns"]);
    }
}

#[tokio::test]
async fn a_stopped_kernel_can_restart_with_interface_cleanup_pending() {
    let world = World::new();
    world.driver.set_interface_kind(EffectKind::WinTunAdapter);
    let mut h = world.start();
    h.wait_serving().await;
    h.apply("a", spec("net"), Desired::Running).await;
    h.wait_state("a", S::ReadyFull).await;

    // The interface cannot be deleted for now: epoch 1 stays open.
    world.sys.inject(
        Fault::on(Step::Reclaim)
            .kind(EffectKind::WinTunAdapter)
            .times(3)
            .fail(ReclaimError::Busy("in use".into())),
    );
    h.set_desired("a", Desired::Stopped).await.unwrap();
    h.until("reclaim failing", |h| {
        h.state("a") == S::Reclaiming && h.status("a").unwrap().open_residues > 0
    })
    .await;

    // A start committed meanwhile carries no generation of its own ...
    let planned = h.plan("a", None, true).await.unwrap();
    assert!(planned.generation.is_none(), "epoch 1 is still open");
    // The supervisor schedules the next generation after a cleanup pass.
    let next = world.ledger.inner.next_epoch(&"a".into()).await.unwrap();
    assert_eq!(next, Epoch(2));
    h.set_desired("a", Desired::Running).await.unwrap();

    // Non-process residues cannot hold the restart.
    h.until("epoch 2 ready", |h| {
        h.status("a")
            .is_some_and(|s| s.epoch == 2 && s.state() == S::ReadyFull)
    })
    .await;
    assert_eq!(world.spawned().len(), 2);
}

#[tokio::test]
async fn committed_legacy_generation_never_spawns_the_current_default() {
    let world = World::new();
    let mut host = world.start();
    host.wait_serving().await;
    let mut planned = host.plan("a", Some(spec("net")), true).await.unwrap();
    // Keep the path and hash equal. The fake store returns its current
    // default even when replay requests a version that is no longer present.
    let inputs = &mut planned.generation.as_mut().unwrap().inputs;
    inputs.core.version = "2.7.1".into();
    inputs.core.proto_revision = "0d9c52b1".into();
    inputs.core.profile = Some("2.7.1-0d9c52b".into());
    let change = etd_sysfx::Change::PutInstance {
        instance: Box::new(etd_contract::v1::DesiredInstance {
            instance_id: "a".into(),
            spec: Some(inputs.spec.clone()),
            desired: Desired::Running as i32,
        }),
        claims: planned.claims.clone(),
    };
    host.commit(planned, vec![change]).await.unwrap();
    host.wait_state("a", S::GaveUp).await;
    assert!(host.status("a").unwrap().message.contains("replay refused"));
    assert!(world.spawned().is_empty());
}

#[tokio::test]
async fn begin_epoch_is_refused_while_a_generation_is_open() {
    let world = World::new();
    let mut h = world.start();
    h.wait_serving().await;
    h.apply("a", spec("net"), Desired::Running).await;
    h.wait_state("a", S::ReadyFull).await;
    let stored = world
        .ledger
        .inner
        .generation(&"a".into(), Epoch(1))
        .await
        .unwrap()
        .unwrap();
    let mut plan = etd_sysfx::GenerationPlan {
        instance: "a".into(),
        epoch: Epoch(2),
        inputs: stored.inputs.clone(),
        claims: stored.claims.clone(),
        effects: Vec::new(),
    };
    plan.effects = stored
        .effects
        .iter()
        .map(|e| etd_sysfx::EffectIntent {
            scope: etd_sysfx::EffectScope::Instance {
                instance: "a".into(),
                epoch: Epoch(2),
            },
            kind: e.kind,
            key: e.key.clone(),
            undo: e.undo.clone(),
            persistence: e.persistence,
        })
        .collect();
    assert!(matches!(
        world.ledger.inner.begin_epoch(plan).await,
        Err(LedgerError::EpochOpen { .. } | LedgerError::InvalidPlan { .. })
    ));
}

#[tokio::test]
async fn crash_reclaims_before_the_backoff_starts() {
    let world = World::new();
    let mut h = world.start();
    h.wait_serving().await;
    h.apply("a", spec("net"), Desired::Running).await;
    h.wait_state("a", S::ReadyFull).await;
    let iface = world.interface_key("a");

    world.engine.exit(&world.last_kernel(), crash());
    h.until_still("backoff", |h| h.state("a") == S::Backoff)
        .await;
    // In backoff: epoch 1 is fully reclaimed, nothing new is running.
    assert!(world.open_records("a").await.is_empty());
    assert!(world.sys.find(EffectKind::LinuxTun, &iface).is_none());
    assert_eq!(world.spawned().len(), 1);
    let status = h.status("a").unwrap();
    assert_eq!(status.restart_attempt, 1);
    assert!(status.next_restart_unix_ms > 0);

    // The delay (1 s for the first failure) then the next epoch.
    h.until("epoch 2 ready", |h| {
        h.status("a")
            .is_some_and(|s| s.epoch == 2 && s.state() == S::ReadyFull)
    })
    .await;
    let history = h.history("a");
    let pos = |s: S| history.iter().position(|x| *x == s).unwrap();
    assert!(pos(S::Reclaiming) < pos(S::Backoff), "{history:?}");
}

#[tokio::test]
async fn a_busy_non_process_record_does_not_block_restart() {
    let world = World::new();
    world.driver.set_interface_kind(EffectKind::WinTunAdapter);
    let mut h = world.start();
    h.wait_serving().await;
    h.apply("a", spec("net"), Desired::Running).await;
    h.wait_state("a", S::ReadyFull).await;
    world.sys.inject(
        Fault::on(Step::Reclaim)
            .kind(EffectKind::WinTunAdapter)
            .times(2)
            .fail(ReclaimError::Busy("in use".into())),
    );
    world.engine.exit(&world.last_kernel(), crash());
    h.until("epoch 2 ready", |h| {
        h.status("a")
            .is_some_and(|s| s.epoch == 2 && s.state() == S::ReadyFull)
    })
    .await;
    let old = world
        .ledger
        .inner
        .generation(&"a".into(), Epoch(1))
        .await
        .unwrap()
        .unwrap();
    assert!(
        old.effects
            .iter()
            .filter(|e| e.kind == EffectKind::Process)
            .all(|e| e.state.is_closed())
    );
    assert!(
        old.effects
            .iter()
            .any(|e| e.kind == EffectKind::WinTunAdapter && !e.state.is_closed())
    );
}

#[tokio::test]
async fn dns_is_journaled_before_spawn_and_revoked_on_restart() {
    use etd_contract::{
        capability,
        v1::{DnsSpec, DnsZone, ZoneRecord, ZoneRecordType},
    };
    let world = World::new();
    world
        .driver
        .set_config_capabilities(&[capability::CONFIG_DNS]);
    world.list_verified(&[capability::CONFIG_DNS]);
    let mut host = world.start();
    host.wait_serving().await;
    let dns = DnsSpec {
        domain: None,
        zones: vec![DnsZone {
            origin: "team.test".into(),
            ttl_seconds: Some(30),
            records: vec![ZoneRecord {
                owner: "@".into(),
                r#type: ZoneRecordType::A as i32,
                value: "192.0.2.1".into(),
                ttl_seconds: None,
            }],
        }],
    };
    let original = etd_contract::NetworkSpec {
        dns: Some(dns),
        magic_dns: true,
        ..spec("net")
    };
    let id = "a".into();
    host.hold();
    host.apply("a", original.clone(), Desired::Running).await;
    let first = world
        .ledger
        .inner
        .generation(&id, Epoch(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.inputs.spec.dns, original.dns);
    let intent = first
        .effects
        .iter()
        .find(|e| e.kind == EffectKind::WinNrptRule)
        .unwrap();
    assert_eq!(intent.state, etd_sysfx::EffectState::Planned);
    assert_eq!(first.claims, [etd_testkit::fakes::core::MAGIC_DNS_CLAIM]);
    assert!(world.spawned().is_empty());
    assert!(world.sys.find(intent.kind, &intent.key).is_none());
    host.notify().await;
    host.wait_state("a", S::ReadyFull).await;
    assert!(world.sys.find(intent.kind, &intent.key).is_some());

    host.hold();
    host.apply("a", spec("net"), Desired::Running).await;
    let first = world
        .ledger
        .inner
        .generation(&id, Epoch(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.inputs.spec.dns, original.dns);
    assert!(world.sys.find(intent.kind, &intent.key).is_some());
    assert_eq!(world.spawned().len(), 1);
    host.notify().await;
    host.until("new generation without DNS", |h| {
        h.status("a")
            .is_some_and(|s| s.epoch == 2 && s.state() == S::ReadyFull)
    })
    .await;
    let second = world
        .ledger
        .inner
        .generation(&id, Epoch(2))
        .await
        .unwrap()
        .unwrap();
    assert!(second.inputs.spec.dns.is_none());
    assert!(!second.inputs.spec.magic_dns);
    assert!(second.effects.iter().all(|e| e.kind != intent.kind));
    assert!(world.sys.find(intent.kind, &intent.key).is_none());
    assert!(
        world.kernel.objects_at_spawn.lock().unwrap()[1]
            .iter()
            .all(|o| o.kind != intent.kind)
    );
}
