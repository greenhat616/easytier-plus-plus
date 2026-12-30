use super::*;
use crate::api::{HostView, orchestrator_channel};
use crate::core_store::StoreError;
use etd_core_api::{CoreEvent, CoreEventCursor, CoreEventKind};
use etd_sysfx::Epoch;
use etd_testkit::{
    conformance::ledger::{changes, plan_at, put},
    fakes::ledger::MemoryLedger,
};

const ID: &str = "c17e6826-865b-4931-8272-88e346ccab28";
const LIVE: &str = "296dd8c8-03c1-4cb9-953b-e740b45747af";
struct Profile;
#[async_trait::async_trait]
impl PortableProfiles for Profile {
    async fn verified(
        &self,
        selected: Option<String>,
    ) -> Result<(crate::core_store::VerifiedCore, CoreEntry), StoreError> {
        let (core, mut entry) = fixture_profile(false);
        if selected.as_deref() == Some("unproved") {
            return Ok((core, entry));
        }
        entry.operation_capabilities = [
            capability::TOML_IMPORT,
            capability::TOML_COMMIT,
            capability::TOML_EXPORT,
        ]
        .map(str::to_owned)
        .to_vec();
        Ok((core, entry))
    }
}
fn fixture_profile(events: bool) -> (crate::core_store::VerifiedCore, CoreEntry) {
    let descriptor = etd_core_api::CoreDescriptor {
        version: "fixture".into(),
        proto_revision: "r1".into(),
    };
    let entry = CoreEntry {
        version: descriptor.version.clone(),
        proto_revision: descriptor.proto_revision.clone(),
        support: CoreSupport::Profiled as i32,
        operation_capabilities: if events {
            vec![capability::EVENTS_KERNEL.into()]
        } else {
            vec![]
        },
        ..Default::default()
    };
    let core = crate::core_store::VerifiedCore {
        binary: "inert".into(),
        descriptor,
        sha256: [0; 32],
        usage: crate::core_store::CoreUsage::Profiled(etd_core_api::AdapterProfile {
            id: "fixture".into(),
            deny_all_verified: false,
        }),
    };
    (core, entry)
}
#[async_trait::async_trait]
impl CoreStore for Profile {
    async fn list(&self) -> Result<Vec<CoreEntry>, StoreError> {
        Ok(vec![fixture_profile(true).1])
    }
    async fn resolve(
        &self,
        _: &CoreSelector,
    ) -> Result<crate::core_store::VerifiedCore, StoreError> {
        panic!("unexpected executable lookup")
    }
    async fn remove(&self, _: &str) -> Result<(), StoreError> {
        unreachable!()
    }
}

struct Catalog(CoreEntry);

#[async_trait::async_trait]
impl CoreStore for Catalog {
    async fn list(&self) -> Result<Vec<CoreEntry>, StoreError> {
        Ok(vec![self.0.clone()])
    }
    async fn resolve(
        &self,
        _: &CoreSelector,
    ) -> Result<crate::core_store::VerifiedCore, StoreError> {
        unreachable!()
    }
    async fn default_version(&self) -> Result<Option<String>, StoreError> {
        Ok(Some(self.0.version.clone()))
    }
    async fn remove(&self, _: &str) -> Result<(), StoreError> {
        unreachable!()
    }
}

#[async_trait::async_trait]
impl PortableProfiles for Catalog {
    async fn verified(
        &self,
        _: Option<String>,
    ) -> Result<(crate::core_store::VerifiedCore, CoreEntry), StoreError> {
        if self.0.support() != CoreSupport::Profiled {
            return Err(StoreError::NoProfile {
                version: self.0.version.clone(),
            });
        }
        Ok((fixture_profile(false).0, self.0.clone()))
    }
}
struct Codec;
impl PortableToml for Codec {
    fn parse(&self, source: &str) -> Result<TomlPatch, PortableProblem> {
        Ok(TomlPatch {
            hostname: Some(source.into()),
            ..Default::default()
        })
    }
    fn validate(&self, p: &TomlPatch) -> Result<(), PortableProblem> {
        if p.peers
            .iter()
            .flat_map(|p| &p.values)
            .any(|p| p.contains('@'))
        {
            return Err(PortableProblem {
                field: Some("peers"),
                row: Some(1),
            });
        }
        Ok(())
    }
    fn validate_target(
        &self,
        _: &CoreEntry,
        _: &NetworkSpec,
        _: HostMode,
    ) -> Result<(), PortableProblem> {
        Ok(())
    }
    fn render(&self, p: &TomlPatch) -> Result<String, PortableProblem> {
        assert!(p.peers.is_none());
        Ok(p.hostname.clone().unwrap_or_default())
    }
}
fn request<T>(b: T, r: Role) -> Request<T> {
    let mut req = Request::new(b);
    req.metadata_mut().insert(
        VERSION_METADATA_KEY,
        version_metadata_value().parse().unwrap(),
    );
    req.extensions_mut().insert(PeerIdentity {
        user: OsUserId::UnixUid(r as u32),
        groups: vec![],
        pid: 1,
        session: None,
        elevated: false,
    });
    req
}
fn error(s: Status) -> ErrorCode {
    ErrorDetail::decode(s.details()).unwrap().code()
}

#[tokio::test]
async fn toml_is_advertised_for_profiled_cores_on_all_host_forms() {
    for mode in [HostMode::Service, HostMode::User, HostMode::ElevatedSession] {
        for (support, codec) in [
            (CoreSupport::Profiled, true),
            (CoreSupport::Profiled, false),
            (CoreSupport::LifecycleOnly, true),
            (CoreSupport::Rejected, true),
        ] {
            let available = support == CoreSupport::Profiled && codec;
            let catalog = Arc::new(Catalog(operations::for_entry(
                mode,
                CoreEntry {
                    version: "fixture".into(),
                    support: support as i32,
                    ..Default::default()
                },
            )));
            let owner = Role::Control as u32;
            let auth = Arc::new(
                AllowListAuthorizer::new(mode, Some(OsUserId::UnixUid(owner)))
                    .with_session(Some(1)),
            );
            auth.replace(vec![AllowEntry {
                principal: Some(OsPrincipal {
                    id: Some(os_principal::Id::UnixUid(owner)),
                }),
                role: Role::Control as i32,
                ..Default::default()
            }]);
            let (handle, _port) = orchestrator_channel(
                8,
                HostView {
                    seq: 0,
                    snapshot: HostSnapshot::default(),
                },
            );
            let mut svc = ContractService::new(
                mode,
                Arc::new(MemoryLedger::default()),
                InstallKey([1; 32]),
                auth,
                catalog.clone(),
                handle,
                vec![capability::ADMIN_CORES.into()],
                8,
            );
            if codec {
                svc = svc.with_portable_codec(Arc::new(Codec), catalog);
            }
            let svc = svc.with_verified_operations().await;
            let mut hello = request(
                Hello {
                    major: VERSION_MAJOR,
                    minor: VERSION_MINOR,
                    ..Default::default()
                },
                Role::Control,
            );
            hello
                .extensions_mut()
                .get_mut::<PeerIdentity>()
                .unwrap()
                .session = Some(1);
            let welcome = svc.handshake(hello).await.unwrap().into_inner();
            let mut list = request(ListCoresRequest::default(), Role::Control);
            list.extensions_mut()
                .get_mut::<PeerIdentity>()
                .unwrap()
                .session = Some(1);
            let cores = svc.list_cores(list).await.unwrap().into_inner();
            let expected = if available {
                operations::TOML_ROWS
            } else {
                &[]
            };
            assert_eq!(
                cores.cores[0].operation_capabilities.len(),
                expected.len()
                    + if support == CoreSupport::Profiled {
                        operations::ROWS.len()
                    } else {
                        0
                    }
            );
            for row in operations::TOML_ROWS {
                assert_eq!(
                    cores.cores[0]
                        .operation_capabilities
                        .iter()
                        .any(|cap| cap == *row),
                    available
                );
                assert_eq!(
                    welcome.capabilities.iter().any(|cap| cap == *row),
                    available
                );
                assert_eq!(svc.selected_operation_profile(row).await.is_ok(), available);
            }
            for row in operations::ROWS {
                assert_eq!(
                    welcome.capabilities.iter().any(|cap| cap == *row),
                    support == CoreSupport::Profiled,
                    "{mode:?} {row}"
                );
            }
        }
    }
}

#[tokio::test]
async fn normal_rpcs_preserve_private_rows_and_bind_cursor_to_instance_and_epoch() {
    let db = Arc::new(MemoryLedger::default());
    let mut saved = put(ID, Desired::Stopped, &[]);
    let Change::PutInstance { instance, .. } = &mut saved else {
        unreachable!()
    };
    let spec = instance.spec.as_mut().unwrap();
    spec.no_tun = true;
    spec.hostname = "old".into();
    spec.network_secret = Some("fixture-marker".into());
    spec.peers = vec!["tcp://sample:exam%70le@host:8".into()];
    spec.proxy_networks = Some(ProxyNetworks::default());
    let original = spec.clone();
    db.commit(
        0,
        changes(
            "seed",
            1,
            vec![saved, put(LIVE, Desired::Running, &[])],
            vec![plan_at(LIVE, 1, &[], 1)],
        ),
    )
    .await
    .unwrap();
    let auth = Arc::new(AllowListAuthorizer::new(HostMode::Service, None));
    let mut entries = [Role::Viewer, Role::Control]
        .into_iter()
        .map(|r| AllowEntry {
            principal: Some(OsPrincipal {
                id: Some(os_principal::Id::UnixUid(r as u32)),
            }),
            role: r as i32,
            ..Default::default()
        })
        .collect::<Vec<_>>();
    entries.push(AllowEntry {
        principal: Some(OsPrincipal {
            id: Some(os_principal::Id::UnixUid(1000)),
        }),
        role: Role::Viewer as i32,
        ..Default::default()
    });
    auth.replace(entries);
    let (handle, mut port) = orchestrator_channel(
        32,
        HostView {
            seq: 1,
            snapshot: HostSnapshot {
                phase: HostPhase::Serving as i32,
                instances: vec![InstanceView {
                    status: Some(InstanceStatus {
                        instance_id: LIVE.into(),
                        epoch: 1,
                        core_version: "fixture".into(),
                        state: InstanceState::ReadyFull as i32,
                        management: ManagementAccess::Available as i32,
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            },
        },
    );
    let caps = [
        capability::TOML_IMPORT,
        capability::TOML_EXPORT,
        capability::TOML_COMMIT,
        capability::EVENTS_KERNEL,
    ]
    .map(str::to_owned)
    .to_vec();
    let mut svc = ContractService::new(
        HostMode::Service,
        db.clone(),
        InstallKey([1; 32]),
        auth.clone(),
        Arc::new(Profile),
        handle.clone(),
        caps.clone(),
        8,
    )
    .with_portable_codec(Arc::new(Codec), Arc::new(Profile));
    let preview = |source: &str| ImportTomlRequest {
        toml: source.into(),
        instance_id: ID.into(),
        expected_revision: 1,
    };
    assert_eq!(
        error(
            svc.import_toml(request(preview("desk"), Role::Control))
                .await
                .unwrap_err()
        ),
        ErrorCode::FeatureRejected
    );
    Arc::get_mut(&mut svc.inner).unwrap().capabilities = caps;
    handle.timeline.enable();
    assert!(
        svc.import_toml(request(preview("desk"), Role::Viewer))
            .await
            .is_err()
    );
    let preview_collision = svc
        .import_toml(request(preview("fixture-marker-node"), Role::Control))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        preview_collision.patch.unwrap().hostname.as_deref(),
        Some("fixture-marker-node")
    );
    let response = svc
        .import_toml(request(preview("desk"), Role::Control))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(response.changed_paths, ["hostname"]);
    assert_eq!(db.desired().await.unwrap().0, 1);
    let export = svc
        .export_toml(request(
            ExportTomlRequest {
                instance_id: ID.into(),
                expected_revision: 1,
            },
            Role::Control,
        ))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(export.toml, "old");
    for path in ["network_secret", "peers", "proxy_networks"] {
        assert!(export.omitted_paths.iter().any(|s| s == path));
    }
    let mut body = CommitTomlImportRequest {
        header: Some(MutationHeader {
            expected_revision: 1,
            request_id: "edit".into(),
        }),
        instance_id: ID.into(),
        patch: response.patch,
    };
    let mut rejected = body.clone();
    for patch in [
        TomlPatch {
            peers: Some(StringList::default()),
            ..Default::default()
        },
        TomlPatch {
            proxy_cidrs: Some(StringList::default()),
            ..Default::default()
        },
    ] {
        rejected.patch = Some(patch);
        assert_eq!(
            error(
                svc.commit_toml_import(request(rejected.clone(), Role::Control))
                    .await
                    .unwrap_err()
            ),
            ErrorCode::InvalidSpec
        );
    }
    let proved = Arc::new(AtomicBool::new(false));
    let proof = proved.clone();
    tokio::spawn(async move {
        while let Some(command) = port.commands.recv().await {
            if let Command::Plan {
                instance,
                start,
                reply,
                ..
            } = command
            {
                assert!(start);
                assert_eq!(instance.as_str(), LIVE);
                let _ = reply.send(Err(ErrorDetail {
                    code: ErrorCode::InstanceBusy as i32,
                    ..Default::default()
                }));
            } else if let Command::RunningRuntimeProfile {
                instance,
                epoch,
                reply,
            } = command
            {
                assert_eq!(instance.as_str(), LIVE);
                assert_eq!(epoch, Epoch(1));
                let _ = reply.send(Ok(fixture_profile(proof.load(Ordering::Acquire))));
            }
        }
    });
    rejected.instance_id = LIVE.into();
    assert_eq!(
        error(
            svc.commit_toml_import(request(rejected, Role::Control))
                .await
                .unwrap_err()
        ),
        ErrorCode::InstanceBusy
    );
    let first = svc
        .commit_toml_import(request(body.clone(), Role::Control))
        .await
        .unwrap()
        .into_inner();
    db.commit(
        2,
        changes(
            "switch",
            2,
            vec![Change::SelectCore(Some("unproved".into()))],
            vec![],
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        first,
        svc.commit_toml_import(request(body.clone(), Role::Control))
            .await
            .unwrap()
            .into_inner()
    );
    let (rev, stored) = db.desired().await.unwrap();
    assert_eq!(rev, 3);
    let mut expected = original;
    expected.hostname = "desk".into();
    assert_eq!(
        stored
            .into_iter()
            .find(|v| v.instance_id == ID)
            .unwrap()
            .spec,
        Some(expected)
    );
    // A fresh service has no enabled codec or verified core but shares the durable ledger.
    let restarted = ContractService::new(
        HostMode::Service,
        db.clone(),
        InstallKey([1; 32]),
        auth.clone(),
        Arc::new(Profile),
        handle.clone(),
        vec![],
        8,
    );
    assert_eq!(
        first,
        restarted
            .commit_toml_import(request(body.clone(), Role::Control))
            .await
            .unwrap()
            .into_inner()
    );
    let mut fresh = body.clone();
    fresh.header = Some(MutationHeader {
        expected_revision: 3,
        request_id: "new-edit".into(),
    });
    for host in [&svc, &restarted] {
        assert_eq!(
            error(
                host.commit_toml_import(request(fresh.clone(), Role::Control))
                    .await
                    .unwrap_err()
            ),
            ErrorCode::FeatureRejected
        );
    }
    body.patch = Some(TomlPatch::default());
    assert_eq!(
        error(
            svc.commit_toml_import(request(body.clone(), Role::Control))
                .await
                .unwrap_err()
        ),
        ErrorCode::RequestIdReused
    );

    assert_eq!(
        error(
            restarted
                .commit_toml_import(request(body, Role::Control))
                .await
                .unwrap_err()
        ),
        ErrorCode::RequestIdReused
    );

    let input = StreamKernelEventsRequest {
        instance_id: LIVE.into(),
        expected_epoch: 1,
        after: None,
    };
    let unproved = svc
        .stream_kernel_events(request(input, Role::Viewer))
        .await
        .err()
        .unwrap();
    assert_eq!(error(unproved), ErrorCode::FeatureRejected);
    assert!(
        handle
            .timeline
            .ring(&InstanceId(LIVE.into()), Epoch(1))
            .is_none()
    );
    proved.store(true, Ordering::Release);
    handle.timeline.activate(&InstanceId(LIVE.into()), Epoch(1));
    let hello = Hello {
        major: VERSION_MAJOR,
        minor: VERSION_MINOR,
        ..Default::default()
    };
    let welcome = svc
        .handshake(request(hello, Role::Viewer))
        .await
        .unwrap()
        .into_inner();
    assert!(
        welcome
            .capabilities
            .iter()
            .any(|cap| cap == capability::EVENTS_KERNEL)
    );
    let event = CoreEvent {
        cursor: CoreEventCursor(1),
        at: std::time::UNIX_EPOCH,
        kind: CoreEventKind::PeerAdded { peer_id: 7 },
    };
    handle
        .timeline
        .observe(&InstanceId(LIVE.into()), Epoch(1), &event);
    let mut input = StreamKernelEventsRequest {
        instance_id: LIVE.into(),
        expected_epoch: 1,
        after: None,
    };
    let mut stream = svc
        .stream_kernel_events(request(input.clone(), Role::Viewer))
        .await
        .unwrap()
        .into_inner();
    let first = stream.next().await.unwrap().unwrap().cursor.unwrap();
    assert_eq!(first.seq, 1);
    assert_eq!(first.stream_id, welcome.stream_id);
    for (cursor, code) in [
        (
            KernelCursor {
                instance_id: ID.into(),
                ..first.clone()
            },
            ErrorCode::InvalidSpec,
        ),
        (
            KernelCursor {
                seq: 2,
                ..first.clone()
            },
            ErrorCode::InvalidSpec,
        ),
        (
            KernelCursor {
                epoch: 2,
                ..first.clone()
            },
            ErrorCode::InvalidSpec,
        ),
        (
            KernelCursor {
                stream_id: uuid::Uuid::new_v4().to_string(),
                ..first.clone()
            },
            ErrorCode::KernelCursorResetRequired,
        ),
        (
            KernelCursor {
                stream_id: "bad".into(),
                ..first.clone()
            },
            ErrorCode::InvalidSpec,
        ),
    ] {
        input.after = Some(cursor);
        let fail = svc
            .stream_kernel_events(request(input.clone(), Role::Viewer))
            .await
            .err()
            .unwrap();
        assert_eq!(error(fail), code);
    }
    input.after = Some(first);
    let mut resumed = svc
        .stream_kernel_events(request(input, Role::Viewer))
        .await
        .unwrap()
        .into_inner();
    handle
        .timeline
        .observe(&InstanceId(LIVE.into()), Epoch(1), &event);
    assert_eq!(
        resumed.next().await.unwrap().unwrap().cursor.unwrap().seq,
        2
    );
    let routes = tonic::service::Routes::new(
        crate::stub::host_service_server::HostServiceServer::new(svc.clone()),
    );
    let (wire_first, wire_second) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        etd_testkit::scripted_server::read_reconnected_kernel_events(
            routes,
            StreamKernelEventsRequest {
                instance_id: LIVE.into(),
                expected_epoch: 1,
                after: None,
            },
        ),
    )
    .await
    .expect("in-memory client handshake and subscriptions");
    assert_eq!(
        wire_first.cursor.as_ref().unwrap().stream_id,
        welcome.stream_id
    );
    assert_eq!(wire_first.cursor.unwrap().seq, 1);
    assert_eq!(wire_second.cursor.unwrap().seq, 2);
    auth.replace(vec![]);
    assert!(resumed.next().await.unwrap().is_err());
}

#[test]
fn export_and_reapply_preserve_each_listener_and_proxy_state() {
    use crate::lifecycle::logs::Secrets;
    let secrets = Secrets::default();
    for (listeners, disabled) in [
        (vec![], false),
        (vec![], true),
        (vec!["udp://127.0.0.1:9".into()], false),
    ] {
        let saved = NetworkSpec {
            listeners,
            no_listener: disabled,
            proxy_networks: Some(ProxyNetworks::default()),
            ..Default::default()
        };
        let (patch, omitted) = projection::project(&saved, &Codec, &secrets);
        assert_eq!(
            patch.listeners.is_some(),
            disabled || !saved.listeners.is_empty()
        );
        assert!(patch.proxy_cidrs.is_none() && omitted.iter().any(|p| p == "proxy_networks"));
        assert_eq!(apply_patch(&saved, &patch).unwrap().0, saved);
    }
}

#[test]
fn short_password_inside_address_and_hostname_keeps_both() {
    let spec = NetworkSpec {
        network_secret: Some(10.to_string()),
        hostname: "desk10".into(),
        peers: vec!["udp://10.0.0.10:11010".into()],
        ..Default::default()
    };
    let mut secrets = crate::lifecycle::logs::Secrets::default();
    secrets.remember(&spec);
    secrets.include_portable_encodings();
    let (preview, _) = projection::project(&spec, &Codec, &secrets);
    assert_eq!(preview.hostname.as_deref(), Some("desk10"));
    assert_eq!(preview.peers.unwrap().values, spec.peers);
}

#[test]
fn clamped_portal_scalar_is_omitted_and_rejected_with_fixed_details() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let raw = [0x19u8; 32];
    let mut canonical = [0x19u8; 32];
    canonical[0] = 0x18;
    canonical[31] = 0x59;
    let mut secrets = crate::lifecycle::logs::Secrets::default();
    secrets.include_portal_key(&raw);
    for encoded in [
        canonical
            .iter()
            .map(|v| format!("{v:02x}"))
            .collect::<String>(),
        URL_SAFE_NO_PAD.encode(canonical),
    ] {
        let peers = vec![
            "udp://127.0.0.1:9".to_owned(),
            format!("wss://example.test/relay/prefix-{encoded}-suffix"),
        ];
        let saved = NetworkSpec {
            peers: peers.clone(),
            ..Default::default()
        };
        let (safe, omitted) = projection::project(&saved, &Codec, &secrets);
        assert!(safe.peers.is_none());
        assert_eq!(omitted, ["peers"]);
        let incoming = TomlPatch {
            peers: Some(StringList { values: peers }),
            ..Default::default()
        };
        let rejection =
            projection::check_edit(&NetworkSpec::default(), &incoming, &Codec, &secrets)
                .unwrap_err();
        let detail = ErrorDetail::decode(rejection.details()).unwrap();
        assert_eq!(detail.code(), ErrorCode::InvalidSpec);
        assert!(detail.features.is_empty());
        assert_eq!(detail.message, "Invalid TOML configuration");
    }
}
