//! Process uncertainty holds the epoch. Non-process retries retain the record only.
mod reclaim_support;

use etd_contract::InstanceId;
use etd_sysfx::*;
use etd_testkit::fakes::system::{Fault, Step};
use reclaim_support::World;

#[tokio::test]
async fn non_process_quarantine_does_not_prevent_a_new_epoch() {
    let w = World::new();
    w.running("a").await;
    let a = InstanceId::from("a");
    w.sys.inject(
        Fault::on(Step::Reclaim)
            .kind(EffectKind::WinTunAdapter)
            .fail(ReclaimError::Busy("in use".into())),
    );
    let engine = w.engine();
    for run in 1..=QUARANTINE_AFTER {
        let report = engine.reclaim_generation(&a, Epoch(1)).await.unwrap();
        if run < QUARANTINE_AFTER {
            assert_eq!(report.outcome, GenerationOutcome::Pending, "run {run}");
        } else {
            assert!(
                matches!(report.outcome, GenerationOutcome::Quarantined(_)),
                "run {run}: {report:?}"
            );
        }
    }
    let quarantined = w
        .memory
        .open_effects(&ScopeFilter {
            states: vec![EffectState::Quarantined],
            ..ScopeFilter::all()
        })
        .await
        .unwrap();
    assert_eq!(quarantined.len(), 1);
    assert_eq!(quarantined[0].failures, QUARANTINE_AFTER);

    // The failed record stays visible while a new generation may start.
    let next = w.memory.next_epoch(&a).await.unwrap();
    assert_eq!(next, Epoch(2));
    let inputs = w
        .memory
        .generation(&a, Epoch(1))
        .await
        .unwrap()
        .unwrap()
        .inputs;
    w.memory
        .begin_epoch(GenerationPlan {
            instance: a.clone(),
            epoch: next,
            inputs,
            claims: vec![],
            effects: vec![w.process_intent("a", next.0)],
        })
        .await
        .unwrap();
    assert_eq!(w.memory.next_epoch(&a).await.unwrap(), Epoch(3));
    w.sys.clear_faults();
    let report = engine.retry(&a).await.unwrap();
    assert_eq!(report.outcome, GenerationOutcome::Closed);
    w.assert_clean();
}

#[tokio::test]
async fn uncertain_process_liveness_retries_without_releasing_the_fence() {
    let w = World::new();
    w.running("a").await;
    w.sys
        .inject(Fault::on(Step::Probe).kind(EffectKind::Process));
    let report = w
        .engine()
        .reclaim_generation(&InstanceId::from("a"), Epoch(1))
        .await
        .unwrap();
    assert_eq!(report.outcome, GenerationOutcome::Pending);
    // The fence never comes down while the kernel may be alive.
    assert!(
        w.sys
            .ours()
            .iter()
            .any(|o| o.kind == EffectKind::WinFenceFilter)
    );
    let residue = report
        .residues
        .iter()
        .find(|r| r.kind == EffectKind::Process)
        .unwrap();
    assert!(matches!(residue.reason, ResidueReason::Indeterminate(_)));
}
