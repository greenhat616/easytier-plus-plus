//! Archive confirmed handoffs and reusable adapters without deleting them.
mod reclaim_support;

use etd_contract::InstanceId;
use etd_sysfx::*;
use etd_testkit::fakes::system::{Fault, Step};
use reclaim_support::{Fate, World};

fn scope() -> EffectScope {
    EffectScope::Instance {
        instance: InstanceId::from("a"),
        epoch: Epoch(1),
    }
}

fn magic_dns_key() -> ObjectKey {
    ObjectKey::Registry {
        key: r"HKLM\SOFTWARE\EasyTier\MagicDNS".into(),
        value: None,
    }
}

fn tun_key(w: &World) -> ObjectKey {
    let name = w.name("a");
    ObjectKey::Interface {
        guid: Some(naming::wintun_guid(&name).to_string()),
        name: Some(name),
    }
}

/// Instance `a`, epoch 1, with one applied record.
async fn applied(w: &World, kind: EffectKind, key: ObjectKey, undo: Undo) -> Effect {
    w.add_instance("a").await;
    let effects = w
        .begin(
            "a",
            vec![EffectIntent {
                scope: scope(),
                kind,
                key,
                undo,
                persistence: Persistence::Persistent,
            }],
        )
        .await;
    w.settle(&effects[0], Fate::Applied).await;
    effects[0].clone()
}

async fn record(w: &World, e: &Effect) -> Effect {
    w.open()
        .await
        .into_iter()
        .find(|r| r.id == e.id)
        .expect("record still open")
}

#[tokio::test]
async fn held_by_archives_the_record_immediately() {
    let w = World::new();
    applied(
        &w,
        EffectKind::WinMagicDnsRecovery,
        magic_dns_key(),
        Undo::ReplayUpstreamRecovery,
    )
    .await;
    w.sys.inject(
        Fault::on(Step::Reclaim)
            .kind(EffectKind::WinMagicDnsRecovery)
            .fail(ReclaimError::HeldBy(
                r"easytier-core.exe pid=7 image C:\Other\easytier-core.exe".into(),
            )),
    );
    let engine = w.engine();
    let report = engine.reclaim_all(ReclaimScope::Instances).await.unwrap();
    assert_eq!(w.sys.ours().len(), 1);
    assert!(report.conflicts.is_empty());
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.contains(r"held by easytier-core.exe pid=7 image C:\Other")),
        "{:?}",
        report.notes
    );
    assert_eq!(report.generations[0].outcome, GenerationOutcome::Closed);
    assert!(w.open().await.is_empty());
}

#[tokio::test]
async fn held_by_after_an_earlier_attempt_is_a_failure() {
    let w = World::new();
    let e = applied(
        &w,
        EffectKind::WinMagicDnsRecovery,
        magic_dns_key(),
        Undo::ReplayUpstreamRecovery,
    )
    .await;
    let engine = w.engine();
    let a = InstanceId::from("a");
    // An earlier attempt: refused part-way (a crash would leave the same
    // durable mark, `Reclaiming`, without a failure).
    w.sys.inject(
        Fault::on(Step::Reclaim)
            .kind(EffectKind::WinMagicDnsRecovery)
            .once()
            .fail(ReclaimError::Busy("replay interrupted".into())),
    );
    engine.reclaim_generation(&a, Epoch(1)).await.unwrap();
    assert_eq!(record(&w, &e).await.state, EffectState::Reclaiming);
    w.sys.inject(
        Fault::on(Step::Reclaim)
            .kind(EffectKind::WinMagicDnsRecovery)
            .fail(ReclaimError::HeldBy("easytier-core.exe pid=7".into())),
    );
    for _ in 1..QUARANTINE_AFTER {
        engine.reclaim_generation(&a, Epoch(1)).await.unwrap();
    }
    let held = record(&w, &e).await;
    assert_eq!(held.state, EffectState::Quarantined);
    assert_eq!(held.failures, QUARANTINE_AFTER);
    assert!(
        held.last_error
            .as_deref()
            .is_some_and(|m| m.contains("an earlier attempt may have changed it")),
        "{held:?}"
    );
}

#[tokio::test]
async fn reusable_adapter_is_left_intact() {
    let w = World::new();
    applied(
        &w,
        EffectKind::WinTunAdapter,
        tun_key(&w),
        Undo::EnsureAbsent,
    )
    .await;
    w.sys.inject(
        Fault::on(Step::Reclaim)
            .kind(EffectKind::WinTunAdapter)
            .fail(ReclaimError::NotDeletable("live adapter".into())),
    );
    let engine = w.engine();
    let report = engine.reclaim_all(ReclaimScope::Instances).await.unwrap();
    assert_eq!(report.generations[0].outcome, GenerationOutcome::Closed);
    assert!(w.open().await.is_empty());
    assert_eq!(w.sys.ours().len(), 1);
}

#[tokio::test]
async fn other_reclaim_errors_still_count_towards_quarantine() {
    let w = World::new();
    let e = applied(
        &w,
        EffectKind::WinMagicDnsRecovery,
        magic_dns_key(),
        Undo::ReplayUpstreamRecovery,
    )
    .await;
    // An unprovable holder stays Busy.
    w.sys.inject(
        Fault::on(Step::Reclaim)
            .kind(EffectKind::WinMagicDnsRecovery)
            .fail(ReclaimError::Busy("cannot read candidate".into())),
    );
    let engine = w.engine();
    let a = InstanceId::from("a");
    for _ in 0..QUARANTINE_AFTER {
        engine.reclaim_generation(&a, Epoch(1)).await.unwrap();
    }
    let held = record(&w, &e).await;
    assert_eq!(held.state, EffectState::Quarantined);
    assert_eq!(held.failures, QUARANTINE_AFTER);
}
