//! Uninstall recovery through the engine, with a simulated container peer.
use super::*;
use ::windows::Win32::System::Registry::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, REG_OPTION_VOLATILE};
use etd_sysfx::{engine::ReclaimEngineImpl, *};
use etd_testkit::{
    conformance::ledger::{changes, plan, put},
    fakes::{ledger::MemoryLedger, system::FakeSystem},
};
use std::sync::Arc;

fn strings(values: &[&str]) -> RawValue {
    RawValue {
        ty: REG_MULTI_SZ,
        bytes: format!("{}\0\0", values.join("\0"))
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect(),
    }
}

#[test]
fn recorded_rule_ids_cover_old_single_and_split_namespaces() {
    let ids = std::array::from_fn::<_, 4, _>(|_| format!("{{{}}}", Uuid::new_v4()));
    for count in [1, 2, 4] {
        let values: Vec<_> = ids[..count].iter().map(String::as_str).collect();
        assert_eq!(multisz(strings(&values)).unwrap(), ids[..count]);
    }
    assert!(multisz(strings(&[&ids[0], "", &ids[1]])).is_err());
}

struct Index;
impl RepairIndexStore for Index {
    fn load(&self) -> Result<Option<RepairIndex>, LedgerError> {
        Ok(None)
    }
    fn store(&self, _: &RepairIndex) -> Result<(), LedgerError> {
        Ok(())
    }
}

struct ContainerPeer {
    key: String,
    root: PathBuf,
    target: MagicDnsTarget,
}
impl ContainerPeer {
    fn hive(&self) -> Key {
        Key::open(HKEY_CURRENT_USER, &self.key, KEY_ALL_ACCESS)
            .unwrap()
            .unwrap()
    }
    fn run(&self, owners: &[u32]) -> Result<Reclaimed, ReclaimError> {
        replay_in(self.hive().0, Some(&self.target), || {
            gate_candidates(
                &self.root,
                vec![(
                    73,
                    "easytier-core.exe".into(),
                    Ok(self.root.join("container-only/easytier-core.exe")),
                )],
                owners.to_vec(),
            )
        })
        .map_err(ReplayError::reclaim)
    }
}

#[async_trait::async_trait]
impl Reclaimer for ContainerPeer {
    fn kind(&self) -> EffectKind {
        EffectKind::WinMagicDnsRecovery
    }
    fn rank(&self) -> u8 {
        self.kind().default_rank()
    }
    async fn probe(&self, effect: &Effect) -> Probe {
        if load(self.hive().0).unwrap().is_some() {
            Probe::Present(Observation {
                credential: None,
                key: Some(effect.key.clone()),
                observed_at: jiff::Timestamp::now(),
                detail: None,
            })
        } else {
            Probe::Absent
        }
    }
    async fn reclaim(&self, _: &Effect) -> Result<Reclaimed, ReclaimError> {
        self.run(&[])
    }
}

// Exercise the real registry replay under an isolated, volatile HKCU
// subtree. The fixture never accesses the machine NRPT or recovery key.
#[tokio::test]
async fn container_peer_allows_recovery_record_to_close_and_recorded_rules_to_be_removed() {
    struct Fixture(String);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = delete_key(HKEY_CURRENT_USER, &self.0, true);
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let fixture = Fixture(format!(r"Software\etd-dns-replay-test-{}", Uuid::new_v4()));
    let hive = Key::create(
        HKEY_CURRENT_USER,
        &fixture.0,
        REG_OPTION_VOLATILE,
        KEY_ALL_ACCESS,
        None,
    )
    .unwrap();
    let create = |path: &str| {
        let mut key: Option<Key> = None;
        for component in path.split('\\') {
            let parent = key.as_ref().map_or(hive.0, |k| k.0);
            key = Some(
                Key::create(parent, component, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, None).unwrap(),
            );
        }
        key.unwrap()
    };
    let ids = std::array::from_fn::<_, 4, _>(|_| format!("{{{}}}", Uuid::new_v4()));
    let other = format!("{{{}}}", Uuid::new_v4());
    create(&format!(r"{NRPT}\{other}"));
    let record = |ids: &[String]| {
        let values: Vec<_> = ids.iter().map(String::as_str).collect();
        create(MAGIC).set("NRPTRuleIDs", &strings(&values)).unwrap();
    };
    record(&ids);
    for (id, name) in ids
        .iter()
        .zip(["et.net", ".et.net", "team.test", ".team.test"])
    {
        create(&format!(r"{NRPT}\{id}"))
            .set("Name", &strings(&[name]))
            .unwrap();
    }
    let guid = format!("{{{}}}", Uuid::new_v4());
    let text = |value: &str| RawValue {
        ty: ::windows::Win32::System::Registry::REG_SZ,
        bytes: format!("{value}\0")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect(),
    };
    let interface = |protocol: &str, service: &str, current: &str| {
        let saved = create(&format!(r"{MAGIC}\SearchLists\{guid}\{protocol}"));
        saved
            .set(
                "Ready",
                &RawValue {
                    ty: REG_DWORD,
                    bytes: 1u32.to_le_bytes().to_vec(),
                },
            )
            .unwrap();
        saved.set("OriginalSearchList", &text("old.test")).unwrap();
        let target = create(&format!(
            r"SYSTEM\CurrentControlSet\Services\{service}\Parameters\Interfaces\{guid}"
        ));
        target.set("SearchList", &text(current)).unwrap();
        target
    };
    let own = interface("IPv4", "Tcpip", "et.net");
    // The third-party value is also a recorded zone, but never the search suffix.
    let foreign = interface("IPv6", "Tcpip6", "team.test");
    let rule_present = |id: &str| {
        Key::open(hive.0, &format!(r"{NRPT}\{id}"), KEY_READ)
            .unwrap()
            .is_some()
    };
    let adapter = ContainerPeer {
        key: fixture.0.clone(),
        root: temp.path().into(),
        target: MagicDnsTarget {
            interface_guid: guid,
            primary: "et.net".into(),
        },
    };
    // A live listener with unresolved identity preserves the record and rules.
    assert!(matches!(adapter.run(&[73]), Err(ReclaimError::Busy(_))));
    assert!(load(hive.0).unwrap().is_some());
    assert!(ids.iter().all(|id| rule_present(id)));
    // Crash after publishing two pairs but before writing the last suffix.
    delete_key(hive.0, &format!(r"{NRPT}\{}", ids[3]), false).unwrap();
    let wrong = MagicDnsTarget {
        interface_guid: format!("{{{}}}", Uuid::new_v4()),
        primary: "et.net".into(),
    };
    for target in [None, Some(&wrong)] {
        let error = replay_in(hive.0, target, || Ok(Gate::Clear)).unwrap_err();
        assert!(matches!(error.reclaim(), ReclaimError::NotDeletable(_)));
        assert!(rule_present(&ids[0]) && load(hive.0).unwrap().is_some());
        assert_eq!(own.read("SearchList").unwrap(), Some(text("et.net")));
    }
    let gates = std::cell::Cell::new(0);
    let interrupted = replay_in(hive.0, Some(&adapter.target), || {
        gates.set(gates.get() + 1);
        if gates.get() == 3 {
            return Err(busy("interrupted before rule removal"));
        }
        Ok(Gate::Clear)
    });
    assert!(matches!(interrupted, Err(ReplayError::Win(_))));
    assert_eq!(own.read("SearchList").unwrap(), Some(text("old.test")));
    assert_eq!(foreign.read("SearchList").unwrap(), Some(text("team.test")));
    assert!(load(hive.0).unwrap().is_some());
    // A peer image that cannot be resolved here owns no local listener.
    let system = FakeSystem::new();
    let ledger = Arc::new(MemoryLedger::new(system.boot()));
    let mut generation = plan("dns", 1, &[]);
    generation.effects.push(EffectIntent {
        scope: EffectScope::Instance {
            instance: "dns".into(),
            epoch: Epoch(1),
        },
        kind: EffectKind::WinMagicDnsRecovery,
        key: ObjectKey::Registry {
            key: format!(r"HKLM\{MAGIC}"),
            value: None,
        },
        undo: Undo::ReplayUpstreamRecovery,
        persistence: Persistence::Persistent,
    });
    ledger
        .commit(
            0,
            changes(
                "create",
                1,
                vec![put("dns", etd_contract::Desired::Running, &[])],
                vec![generation],
            ),
        )
        .await
        .unwrap();
    let open = ledger.open_effects(&ScopeFilter::all()).await.unwrap();
    let dns = open
        .iter()
        .find(|r| r.kind == EffectKind::WinMagicDnsRecovery)
        .unwrap();
    ledger
        .transition(&dns.id, EffectState::Applied, None)
        .await
        .unwrap();
    let engine = ReclaimEngineImpl::new(ReclaimDeps {
        ledger: ledger.clone(),
        reclaimers: vec![system.reclaimer(EffectKind::Process), Arc::new(adapter)],
        sweeper: system.sweeper(),
        boot_id: system.boot_id_source(),
        repair_index: Arc::new(Index),
    });
    let report = engine.reclaim_all(ReclaimScope::Instances).await.unwrap();
    assert!(report.conflicts.is_empty() && report.candidates.is_empty());
    assert!(
        ledger
            .open_effects(&ScopeFilter::all())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(load(hive.0).unwrap().is_none());
    assert!(ids.iter().all(|id| !rule_present(id)));
    assert_eq!(foreign.read("SearchList").unwrap(), Some(text("team.test")));
    assert!(matches!(
        replay_in(hive.0, None, || Ok(Gate::Clear)),
        Ok(Reclaimed::AlreadyAbsent)
    ));
    // Legacy releases used one ID for both exact and suffix namespaces.
    record(&ids[..1]);
    create(&format!(r"{NRPT}\{}", ids[0]))
        .set("Name", &strings(&["et.net", ".et.net"]))
        .unwrap();
    assert!(matches!(
        replay_in(hive.0, None, || Ok(Gate::Clear)),
        Ok(Reclaimed::Removed)
    ));
    assert!(!rule_present(&ids[0]));
    assert!(rule_present(&other));
}
