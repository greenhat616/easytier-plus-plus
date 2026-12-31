//! Planning a generation (for H2's `Command::Plan` and for the supervisor's
//! own `begin_epoch`), and replaying a committed one from its persisted
//! inputs. H1 is the only planner.
use super::Ctx;
use crate::core_store::{CoreSelector, CoreUsage, StoreError, VerifiedCore};
use etd_contract::{ErrorCode, ErrorDetail, HostMode, InstanceId, NetworkSpec, Revision};
use etd_core_api::{CoreError, LaunchContext, LaunchPlan};
use etd_sysfx::{
    CoreRef, EffectIntent, EffectKind, EffectScope, Epoch, FenceSpec, GenerationPlan, LaunchInputs,
    LedgerError, ManagementGuard, ObjectKey, Persistence, Privilege, StoredGeneration, Undo,
    naming,
};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::PathBuf;

/// Why a generation could not be planned or replayed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PlanFailure {
    Store(StoreError),
    Core(CoreError),
    Ledger(LedgerError),
    /// The committed generation no longer matches what replay produces
    /// (kernel binary, effects, fence availability).
    Replay(String),
    /// No loopback port could be reserved.
    Port(String),
    /// A launch prerequisite of this host is missing (e.g. `/dev/net/tun`).
    Prerequisite {
        feature: String,
        reason: String,
    },
}

impl PlanFailure {
    pub(crate) fn message(&self) -> String {
        match self {
            // The host's kernel selection names a version this store no
            // longer has (removed, or no longer trusted after an upgrade).
            PlanFailure::Store(StoreError::NotFound(CoreSelector {
                version: Some(version),
            })) => format!(
                "selected kernel {version} is not in this host's trusted kernel store; select another kernel"
            ),
            PlanFailure::Store(e) => e.to_string(),
            PlanFailure::Core(e) => e.to_string(),
            PlanFailure::Ledger(e) => e.to_string(),
            PlanFailure::Replay(m) => format!("replay refused: {m}"),
            PlanFailure::Port(m) => format!("no management port: {m}"),
            PlanFailure::Prerequisite { feature, reason } => format!("{feature}: {reason}"),
        }
    }

    /// The contract rejection for a client request.
    pub(crate) fn detail(&self, instance: &InstanceId) -> ErrorDetail {
        let mut d = ErrorDetail {
            message: self.message(),
            instance_id: instance.to_string(),
            ..Default::default()
        };
        let code = match self {
            PlanFailure::Store(_) | PlanFailure::Replay(_) => ErrorCode::CoreUnavailable,
            PlanFailure::Core(CoreError::UnmodelledEffects { features }) => {
                d.features = features.clone();
                ErrorCode::UnmodelledEffects
            }
            PlanFailure::Core(CoreError::FeatureRejected { feature, .. }) => {
                d.features = vec![feature.clone()];
                ErrorCode::FeatureRejected
            }
            PlanFailure::Core(CoreError::InvalidSpec(_)) => ErrorCode::InvalidSpec,
            PlanFailure::Core(_) => ErrorCode::CoreUnavailable,
            PlanFailure::Ledger(e) => return ledger_detail(e, instance),
            PlanFailure::Port(_) => ErrorCode::HostNotServing,
            PlanFailure::Prerequisite { feature, .. } => {
                d.features = vec![feature.clone()];
                ErrorCode::FeatureRejected
            }
        };
        d.set_code(code);
        d
    }
}

pub(crate) fn ledger_detail(e: &LedgerError, instance: &InstanceId) -> ErrorDetail {
    let mut d = ErrorDetail {
        message: e.to_string(),
        instance_id: instance.to_string(),
        ..Default::default()
    };
    match e {
        LedgerError::UnknownInstance(_) => d.set_code(ErrorCode::UnknownInstance),
        LedgerError::Conflict { current } => {
            d.current_revision = *current;
            d.set_code(ErrorCode::RevisionConflict)
        }
        LedgerError::ExclusiveTaken { resource, .. } => {
            d.features = vec![resource.clone()];
            d.set_code(ErrorCode::SingleWriterTaken)
        }
        LedgerError::EpochOpen { .. } => d.set_code(ErrorCode::InstanceBusy),
        _ => d.set_code(ErrorCode::LedgerUnavailable),
    }
    d
}

pub(crate) fn error(code: ErrorCode, message: impl Into<String>, instance: &str) -> ErrorDetail {
    let mut d = ErrorDetail {
        message: message.into(),
        instance_id: instance.into(),
        ..Default::default()
    };
    d.set_code(code);
    d
}

/// A planned (not yet committed) generation.
#[derive(Debug, Clone)]
pub(crate) struct PlannedGeneration {
    pub generation: GenerationPlan,
}

pub(crate) fn privilege(mode: HostMode) -> Privilege {
    match mode {
        HostMode::User => Privilege::User,
        _ => Privilege::System,
    }
}

/// The guard to ask for. `fence_failed`: the previous generation's fence
/// could not be installed or verified (v7 fence step 4).
pub(crate) fn choose_guard(
    mode: HostMode,
    usage: &CoreUsage,
    fence_available: bool,
    fence_failed: bool,
) -> Result<ManagementGuard, PlanFailure> {
    match (privilege(mode), usage) {
        (Privilege::User, CoreUsage::Profiled(_)) => Ok(ManagementGuard::Unguarded),
        (Privilege::User, _) => Ok(ManagementGuard::LifecycleOnly),
        (_, CoreUsage::Profiled(_)) if fence_available && !fence_failed => {
            Ok(ManagementGuard::Fence)
        }
        // The driver refuses DenyAll unless the profile marks it verified.
        (_, CoreUsage::Profiled(_)) => Ok(ManagementGuard::DenyAll),
        (_, _) => Err(PlanFailure::Store(StoreError::NoProfile {
            version: String::new(),
        })),
    }
}

/// `run/<instance>/<epoch>/`.
pub(crate) fn runtime_dir(ctx: &Ctx, instance: &InstanceId, epoch: Epoch) -> PathBuf {
    ctx.deps
        .dirs
        .run_dir
        .join(instance.as_str())
        .join(epoch.0.to_string())
}

/// A free loopback port for the kernel's management RPC. The fence check
/// (listener must be the spawned process) catches a port taken meanwhile.
fn management_address() -> Result<SocketAddr, PlanFailure> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|e| PlanFailure::Port(e.to_string()))?;
    listener
        .local_addr()
        .map_err(|e| PlanFailure::Port(e.to_string()))
}

pub(crate) fn fence_spec(instance: &InstanceId, epoch: Epoch, inputs: &LaunchInputs) -> FenceSpec {
    FenceSpec {
        instance: instance.clone(),
        epoch,
        address: inputs.management,
    }
}

/// Every effect of a generation: the kernel's predicted effects plus the
/// host's own (runtime directory, process record, fence). Deterministic in
/// its inputs, so replay can rebuild and compare it.
pub(crate) fn generation_effects(
    ctx: &Ctx,
    lctx: &LaunchContext,
    plan: &LaunchPlan,
) -> Result<Vec<EffectIntent>, PlanFailure> {
    let scope = EffectScope::Instance {
        instance: lctx.instance.clone(),
        epoch: lctx.epoch,
    };
    let mut effects = plan.effects.clone();
    effects.push(EffectIntent {
        scope: scope.clone(),
        kind: EffectKind::RuntimeDir,
        key: ObjectKey::Path {
            path: lctx.inputs.runtime_dir.clone(),
        },
        undo: Undo::EnsureAbsent,
        persistence: Persistence::Persistent,
    });
    effects.push(EffectIntent {
        scope,
        kind: EffectKind::Process,
        key: ObjectKey::Process {
            exe: plan.command.executable.clone(),
            cmdline_marker: lctx.inputs.runtime_dir.clone(),
        },
        undo: Undo::EnsureAbsent,
        persistence: Persistence::WithProcess,
    });
    if lctx.inputs.guard == ManagementGuard::Fence {
        let fence = ctx.deps.fence.as_ref().ok_or_else(|| {
            PlanFailure::Replay("generation needs a fence but this host has none".into())
        })?;
        effects.push(fence.plan(&fence_spec(&lctx.instance, lctx.epoch, &lctx.inputs)));
    }
    Ok(effects)
}

/// Resolve and verify the kernel; its path is canonicalized so the process
/// record, the marker sweep and replay all name the same file.
async fn resolve_core(ctx: &Ctx, version: Option<String>) -> Result<VerifiedCore, PlanFailure> {
    let mut core = ctx
        .deps
        .core_store
        .resolve(&CoreSelector { version })
        .await
        .map_err(PlanFailure::Store)?;
    let binary = core.binary.clone();
    core.binary = tokio::task::spawn_blocking(move || std::fs::canonicalize(&binary))
        .await
        .map_err(|e| PlanFailure::Store(StoreError::Io(e.to_string())))?
        .map_err(|e| {
            PlanFailure::Store(StoreError::Io(format!(
                "kernel {}: {e}",
                core.binary.display()
            )))
        })?;
    Ok(core)
}

const SYSTEM_ROWS: &[&str] = &[
    etd_contract::capability::CONFIG_MANUAL_ROUTES,
    etd_contract::capability::CONFIG_DNS,
];

fn system_host(mode: HostMode) -> bool {
    matches!(mode, HostMode::Service | HostMode::ElevatedSession)
}

pub(crate) fn host_form_rows(mode: HostMode, rows: Vec<&'static str>) -> Vec<String> {
    let dns = rows.contains(&etd_contract::capability::CONFIG_DNS)
        && system_host(mode)
        && system_resolver_supports_dns();
    rows.into_iter()
        .filter(|row| !SYSTEM_ROWS.contains(row) || system_host(mode))
        .filter(|row| *row != etd_contract::capability::CONFIG_DNS || dns)
        .map(str::to_owned)
        .collect()
}

/// Accept only the per-link Magic DNS backend. Upstream 2.7.2 prefers
/// systemd-resolved, and only when it is in the system query path: the
/// resolved stub in resolv.conf, or `resolve` on the nsswitch hosts line
/// (`dns_server/system_config/linux.rs`, `uses_resolved`). The Linux native
/// proof ran with systemd-resolved (topic#118 msg#3986); other resolvers stay
/// refused.
pub(crate) fn resolved_in_query_path(resolv_conf: &str, nsswitch: &str) -> bool {
    // The upstream recovery marker takes precedence over nss-resolve.
    if resolv_conf.starts_with("# Configured by EasyTier Magic DNS") {
        return false;
    }
    fn words(line: &str) -> std::str::SplitWhitespace<'_> {
        line.split('#')
            .next()
            .unwrap_or_default()
            .split_whitespace()
    }
    resolv_conf.lines().any(|line| {
        let mut w = words(line);
        w.next() == Some("nameserver") && matches!(w.next(), Some("127.0.0.53" | "127.0.0.54"))
    }) || nsswitch.lines().any(|line| {
        let mut w = words(line);
        w.next() == Some("hosts:") && w.any(|word| word == "resolve")
    })
}

fn system_resolver_supports_dns() -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    // Like upstream's new_configurator: an unreadable resolv.conf closes DNS;
    // nsswitch.conf is optional.
    let Ok(resolv_conf) = std::fs::read_to_string("/etc/resolv.conf") else {
        return false;
    };
    let nsswitch = std::fs::read_to_string("/etc/nsswitch.conf").unwrap_or_default();
    resolved_in_query_path(&resolv_conf, &nsswitch)
}

/// Check host-form capabilities and the privileged Linux TUN prerequisite.
pub(crate) fn check_prerequisites(mode: HostMode, spec: &NetworkSpec) -> Result<(), PlanFailure> {
    if !system_host(mode)
        && let Some(feature) = etd_contract::configured_capabilities(spec)
            .into_iter()
            .find(|row| SYSTEM_ROWS.contains(row))
    {
        return Err(PlanFailure::Prerequisite {
            feature: feature.into(),
            reason: "requires a privileged host".into(),
        });
    }
    if cfg!(target_os = "linux")
        && privilege(mode) == Privilege::System
        && !spec.no_tun
        && !std::path::Path::new("/dev/net/tun").exists()
    {
        return Err(PlanFailure::Prerequisite {
            feature: "tun".into(),
            reason: "/dev/net/tun does not exist on this host".into(),
        });
    }
    check_dns(spec, system_resolver_supports_dns)
}

fn check_dns(spec: &NetworkSpec, resolved: impl FnOnce() -> bool) -> Result<(), PlanFailure> {
    if (spec.magic_dns || spec.dns.is_some()) && !resolved() {
        return Err(PlanFailure::Prerequisite {
            feature: if spec.dns.is_some() {
                etd_contract::capability::CONFIG_DNS
            } else {
                "magic_dns"
            }
            .into(),
            reason: "requires systemd-resolved in the system DNS query path".into(),
        });
    }
    Ok(())
}

/// Plan generation `epoch` of `instance` with `spec` under the current
/// settings and kernel selection.
pub(crate) async fn plan_generation(
    ctx: &Ctx,
    instance: &InstanceId,
    spec: &NetworkSpec,
    spec_revision: Revision,
    epoch: Epoch,
    fence_failed: bool,
) -> Result<PlannedGeneration, PlanFailure> {
    check_prerequisites(ctx.deps.mode, spec)?;
    let settings = ctx
        .deps
        .ledger
        .settings()
        .await
        .map_err(PlanFailure::Ledger)?;
    let core = resolve_core(ctx, settings.selected_core).await?;
    generation_with_core(
        ctx,
        instance,
        spec,
        spec_revision,
        epoch,
        fence_failed,
        &core,
        management_address()?,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn generation_with_core(
    ctx: &Ctx,
    instance: &InstanceId,
    spec: &NetworkSpec,
    spec_revision: Revision,
    epoch: Epoch,
    fence_failed: bool,
    core: &VerifiedCore,
    management: SocketAddr,
) -> Result<PlannedGeneration, PlanFailure> {
    let guard = choose_guard(
        ctx.deps.mode,
        &core.usage,
        ctx.deps.fence.is_some(),
        fence_failed,
    )
    .map_err(|e| match e {
        PlanFailure::Store(StoreError::NoProfile { .. }) => {
            PlanFailure::Store(StoreError::NoProfile {
                version: core.descriptor.version.clone(),
            })
        }
        e => e,
    })?;
    let profile = match &core.usage {
        CoreUsage::Profiled(p) => Some(p.id.clone()),
        _ => None,
    };
    let inputs = LaunchInputs {
        spec: spec.clone(),
        spec_revision,
        runtime_dir: runtime_dir(ctx, instance, epoch),
        interface_name: naming::interface_name(&ctx.deps.install_key, instance),
        management,
        privilege: privilege(ctx.deps.mode),
        guard,
        core: CoreRef {
            version: core.descriptor.version.clone(),
            proto_revision: core.descriptor.proto_revision.clone(),
            sha256: core.sha256,
            binary: core.binary.clone(),
            profile,
        },
    };
    let lctx = LaunchContext {
        instance: instance.clone(),
        epoch,
        inputs,
    };
    let launch = launch_for(ctx, &lctx, core, false).await?;
    let effects = generation_effects(ctx, &lctx, &launch)?;
    Ok(PlannedGeneration {
        generation: GenerationPlan {
            instance: instance.clone(),
            epoch,
            claims: launch.exclusive.clone(),
            inputs: lctx.inputs,
            effects,
        },
    })
}

/// Derive the profile from the original launch, without consulting or executing
/// a binary in the current store. A profile registered under a different id
/// cannot stand in for the one authenticated at launch.
pub(crate) async fn running_runtime_profile(
    ctx: &Ctx,
    id: &InstanceId,
    epoch: Epoch,
) -> Result<(VerifiedCore, etd_contract::v1::CoreEntry), ErrorDetail> {
    use etd_contract::v1::{CoreEntry, CoreSupport};
    let unavailable = || {
        error(
            ErrorCode::CoreUnavailable,
            "Running profile unavailable",
            id.as_str(),
        )
    };
    let generation = ctx
        .deps
        .ledger
        .generation(id, epoch)
        .await
        .map_err(|_| unavailable())?
        .filter(|g| {
            !g.closed
                && g.effects.iter().any(|e| {
                    e.kind == EffectKind::Process
                        && e.state == etd_sysfx::EffectState::Applied
                        && matches!(
                            e.observation.as_ref().and_then(|o| o.credential.as_ref()),
                            Some(etd_sysfx::Credential::Process { .. })
                        )
                })
        })
        .ok_or_else(unavailable)?;
    let core = generation.inputs.core;
    let descriptor = etd_core_api::CoreDescriptor {
        version: core.version,
        proto_revision: core.proto_revision,
    };
    let profile = ctx
        .deps
        .core
        .profile(&descriptor)
        .filter(|p| Some(&p.id) == core.profile.as_ref())
        .ok_or_else(unavailable)?;
    let config_capabilities = host_form_rows(
        ctx.deps.mode,
        ctx.deps
            .core
            .config_capabilities(&descriptor, generation.inputs.privilege),
    );
    let entry = CoreEntry {
        version: descriptor.version.clone(),
        proto_revision: descriptor.proto_revision.clone(),
        sha256: core.sha256.iter().map(|b| format!("{b:02x}")).collect(),
        support: CoreSupport::Profiled as i32,
        config_capabilities,
        operation_capabilities: Vec::new(),
    };
    Ok((
        VerifiedCore {
            descriptor,
            binary: core.binary,
            sha256: core.sha256,
            usage: CoreUsage::Profiled(profile),
        },
        crate::core_store::manifest::operations::for_entry(ctx.deps.mode, entry),
    ))
}

/// Run the launch parser and claim checks without opening a socket or resolving
/// a kernel. The address in the stopped plan is an inert parser input.
pub(super) async fn preview_runtime(
    ctx: &Ctx,
    instance: &InstanceId,
    epoch: Option<Epoch>,
    spec: &NetworkSpec,
    core: &VerifiedCore,
) -> Result<(), ErrorDetail> {
    let failed = || {
        super::error(
            ErrorCode::InvalidSpec,
            "Invalid runtime configuration",
            instance.as_str(),
        )
    };
    check_prerequisites(ctx.deps.mode, spec).map_err(|_| failed())?;
    let ledger = &ctx.deps.ledger;
    let (planning_epoch, management) = if let Some(epoch) = epoch {
        let generation = ledger
            .generation(instance, epoch)
            .await
            .map_err(|_| failed())?
            .filter(|g| {
                !g.closed
                    && g.inputs.core.version == core.descriptor.version
                    && g.inputs.core.sha256 == core.sha256
                    && g.inputs.core.proto_revision == core.descriptor.proto_revision
            })
            .ok_or_else(|| {
                super::error(
                    ErrorCode::InstanceBusy,
                    "Runtime generation changed",
                    instance.as_str(),
                )
            })?;
        (epoch, generation.inputs.management)
    } else {
        (
            ledger.next_epoch(instance).await.map_err(|_| failed())?,
            SocketAddr::from((Ipv4Addr::LOCALHOST, 1)),
        )
    };
    let planned = generation_with_core(
        ctx,
        instance,
        spec,
        0,
        planning_epoch,
        false,
        core,
        management,
    )
    .await
    .map_err(|_| failed())?;
    let claims = ledger.claims().await.map_err(|_| failed())?;
    if etd_sysfx::sqlite::forward_claims::conflict(instance, spec, &claims).is_some()
        || claims.iter().any(|hold| {
            hold.instance != *instance && planned.generation.claims.contains(&hold.resource)
        })
    {
        return Err(super::error(
            ErrorCode::SingleWriterTaken,
            "Resource already claimed",
            instance.as_str(),
        ));
    }
    Ok(())
}

fn matches_committed_core(want: &CoreRef, core: &VerifiedCore) -> bool {
    let profile = match &core.usage {
        CoreUsage::Profiled(p) => Some(p.id.as_str()),
        CoreUsage::LifecycleOnly => None,
    };
    core.descriptor.version == want.version
        && core.descriptor.proto_revision == want.proto_revision
        && profile == want.profile.as_deref()
        && core.sha256 == want.sha256
        && core.binary == want.binary
}

/// Replay a committed generation: re-verify the kernel hash, re-run the
/// pure plan on the stored inputs and require the stored effects.
pub(crate) async fn replay(
    ctx: &Ctx,
    instance: &InstanceId,
    epoch: Epoch,
    stored: &StoredGeneration,
) -> Result<LaunchPlan, PlanFailure> {
    check_prerequisites(ctx.deps.mode, &stored.inputs.spec)?;
    let want = &stored.inputs.core;
    let core = resolve_core(ctx, Some(want.version.clone())).await?;
    if !matches_committed_core(want, &core) {
        return Err(PlanFailure::Replay(format!(
            "kernel {} no longer matches the committed identity",
            want.version
        )));
    }
    let lctx = LaunchContext {
        instance: instance.clone(),
        epoch,
        inputs: stored.inputs.clone(),
    };
    let launch = launch_for(ctx, &lctx, &core, true).await?;
    let expected = generation_effects(ctx, &lctx, &launch)?;
    if !same_effects(&expected, stored) {
        return Err(PlanFailure::Replay(
            "planned effects differ from the committed generation".into(),
        ));
    }
    if launch.command.executable != want.binary {
        return Err(PlanFailure::Replay(
            "plan launches a binary outside the kernel store".into(),
        ));
    }
    Ok(launch)
}

async fn launch_for(
    ctx: &Ctx,
    lctx: &LaunchContext,
    core: &VerifiedCore,
    replay: bool,
) -> Result<LaunchPlan, PlanFailure> {
    let driver = &ctx.deps.core;
    let result = if let Some(portal) = &lctx.inputs.spec.vpn_portal {
        let guarded = match (ctx.deps.mode, lctx.inputs.privilege, lctx.inputs.guard) {
            (HostMode::User, Privilege::User, ManagementGuard::Unguarded) => true,
            (
                HostMode::Service | HostMode::ElevatedSession,
                Privilege::System,
                ManagementGuard::Fence,
            ) => ctx.deps.fence.is_some(),
            _ => false,
        };
        if !guarded
            || !driver
                .config_capabilities(&core.descriptor, lctx.inputs.privilege)
                .contains(&etd_contract::capability::CONFIG_VPN_PORTAL)
        {
            return Err(PlanFailure::Prerequisite {
                feature: etd_contract::capability::CONFIG_VPN_PORTAL.into(),
                reason: "verified fenced portal profile required".into(),
            });
        }
        let key = if replay {
            ctx.deps
                .ledger
                .portal_key(&lctx.instance)
                .await
                .map_err(|_| PlanFailure::Replay("private portal generation unavailable".into()))?
                .filter(|k| k.generation != 0 && k.generation == portal.key_generation)
                .ok_or_else(|| PlanFailure::Replay("private portal generation changed".into()))?
        } else {
            // Generation zero cannot be persisted. The private adapter validates
            // the shape and predicts effects without rendering any launch file.
            etd_sysfx::PortalServerKey::from_bytes(0, [0; 32])
        };
        driver.plan_launch_with_portal(lctx, &key)
    } else {
        driver.plan_launch(lctx)
    };
    let plan = result.map_err(|error| core_plan_error(error, &lctx.inputs.spec))?;
    if system_host(ctx.deps.mode) && plan.exclusive.iter().any(|r| r == "windows.magic_dns") {
        super::prereq::check_nrpt(ctx.dns_policy.as_deref(), lctx.inputs.spec.dns.as_ref()).await?;
    }
    if plan.exclusive.iter().any(|r| r == MACOS_MAGIC_DNS) {
        check_resolver_files(&plan.effects)?;
    }
    Ok(plan)
}

/// The adapter's macOS Magic DNS resource name (`plan::classify`).
const MACOS_MAGIC_DNS: &str = "macos.magic_dns";

/// Upstream's resolver file marker (`system_config/darwin.rs`).
const RESOLVER_MARKER: &[u8] = b"# Added by easytier\n";

/// Each predicted `/etc/resolver` file must be absent or an EasyTier file
/// (a regular file starting with the marker): upstream would otherwise take
/// over a symlink target, a directory entry or someone else's file of the
/// same name. `lstat` on the path lets the case-insensitive filesystem match
/// names itself. The reason is fixed: it never names a domain.
fn check_resolver_files(effects: &[EffectIntent]) -> Result<(), PlanFailure> {
    let refused = || PlanFailure::Prerequisite {
        feature: "magic_dns".into(),
        reason: "an existing /etc/resolver file for this network's domains is not an \
                 EasyTier file"
            .into(),
    };
    for effect in effects {
        if effect.kind != EffectKind::MacResolverFile {
            continue;
        }
        let ObjectKey::Path { path } = &effect.key else {
            return Err(refused());
        };
        if !resolver_file_admissible(path).map_err(|_| refused())? {
            return Err(refused());
        }
    }
    Ok(())
}

fn resolver_file_admissible(path: &std::path::Path) -> std::io::Result<bool> {
    use std::io::Read;
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_file() {
        return Ok(false);
    }
    let mut head = Vec::with_capacity(RESOLVER_MARKER.len());
    std::fs::File::open(path)?
        .take(RESOLVER_MARKER.len() as u64)
        .read_to_end(&mut head)?;
    Ok(head == RESOLVER_MARKER)
}

fn core_plan_error(error: CoreError, spec: &NetworkSpec) -> PlanFailure {
    let mut secrets = super::logs::Secrets::default();
    secrets.remember(spec);
    PlanFailure::Core(match error {
        CoreError::InvalidSpec(message) => CoreError::InvalidSpec(secrets.redact(&message)),
        CoreError::FeatureRejected { feature, reason } => CoreError::FeatureRejected {
            feature: secrets.redact(&feature),
            reason: secrets.redact(&reason),
        },
        CoreError::UnmodelledEffects { features } => CoreError::UnmodelledEffects {
            features: features
                .into_iter()
                .map(|name| secrets.redact(&name))
                .collect(),
        },
        CoreError::GuardUnavailable(guard) => CoreError::GuardUnavailable(guard),
        CoreError::NoProfile { version } => CoreError::NoProfile {
            version: secrets.redact(&version),
        },
        CoreError::Identify(s) => CoreError::Identify(secrets.redact(&s)),
        CoreError::Connect(s) => CoreError::Connect(secrets.redact(&s)),
        CoreError::Rpc(s) => CoreError::Rpc(secrets.redact(&s)),
        CoreError::Unsupported(s) => CoreError::Unsupported(secrets.redact(&s)),
        other => other,
    })
}

fn same_effects(expected: &[EffectIntent], stored: &StoredGeneration) -> bool {
    let mut left: Vec<&etd_sysfx::Effect> = stored.effects.iter().collect();
    for intent in expected {
        let Some(at) = left.iter().position(|e| {
            e.scope == intent.scope
                && e.kind == intent.kind
                && e.key == intent.key
                && e.undo == intent.undo
                && e.persistence == intent.persistence
        }) else {
            return false;
        };
        left.swap_remove(at);
    }
    left.is_empty()
}

/// Spec equality as the kernel sees it: the UI label never reaches it.
pub(crate) fn same_kernel_spec(a: &NetworkSpec, b: &NetworkSpec) -> bool {
    let strip = |s: &NetworkSpec| {
        let mut spec = s.clone();
        spec.display_name.clear();
        etd_contract::clear_secret_hints(&mut spec);
        spec
    };
    strip(a) == strip(b)
}

/// Apply semantics: absent secrets retain only the same source and identity;
/// an explicitly empty secret clears it. This is idempotent for H1 planning.
pub(crate) fn merge_secret(
    mut new: NetworkSpec,
    stored: Option<&NetworkSpec>,
) -> Result<NetworkSpec, CoreError> {
    use etd_contract::v1::secure_mode::KeySource;
    let new_mode = new
        .secure_mode
        .as_ref()
        .and_then(|mode| mode.key_source.as_ref());
    let old_mode = stored
        .and_then(|spec| spec.secure_mode.as_ref())
        .and_then(|mode| mode.key_source.as_ref());
    let same_identity = stored.is_some_and(|spec| {
        let old_secret = spec
            .network_secret
            .as_deref()
            .filter(|value| !value.is_empty());
        let effective_secret = new
            .network_secret
            .as_deref()
            .or(spec.network_secret.as_deref())
            .filter(|value| !value.is_empty());
        spec.network_name == new.network_name && old_secret == effective_secret
    });
    let same_source = matches!(
        (new_mode, old_mode),
        (Some(KeySource::OwnKeys(_)), Some(KeySource::OwnKeys(_)))
            | (
                Some(KeySource::Credential(_)),
                Some(KeySource::Credential(_))
            )
            | (None, None)
    );
    let same = same_identity && same_source;
    let extended = !etd_contract::configured_capabilities(&new).is_empty()
        || stored.is_some_and(|spec| !etd_contract::configured_capabilities(spec).is_empty());
    let invalid = |field: &str| {
        CoreError::InvalidSpec(format!("{field}: explicitly replace or clear the secret"))
    };
    if new.network_secret.is_none() {
        if extended
            && !same_identity
            && stored
                .is_some_and(|spec| spec.network_secret.as_ref().is_some_and(|s| !s.is_empty()))
        {
            return Err(invalid("network_secret"));
        }
        new.network_secret = stored.and_then(|s| s.network_secret.clone());
    }
    if let Some(mode) = new.secure_mode.as_mut() {
        match (mode.key_source.as_mut(), old_mode.filter(|_| same)) {
            (Some(KeySource::OwnKeys(keys)), Some(KeySource::OwnKeys(old))) => {
                let retain_private = keys.private_key.is_none();
                if retain_private {
                    keys.private_key = old.private_key.clone();
                    if keys.public_key.is_none() {
                        keys.public_key = old.public_key.clone();
                    }
                }
            }
            (Some(KeySource::Credential(join)), Some(KeySource::Credential(old)))
                if join.secret.is_none() =>
            {
                join.secret = old.secret.clone();
            }
            _ => {}
        }
    }
    if let Some(policy) = &mut new.acl {
        let old_policy = stored.filter(|_| same).and_then(|spec| spec.acl.as_ref());
        let mut old_secrets = std::collections::BTreeMap::new();
        if let Some(old) = old_policy {
            for entry in &old.declares {
                if old_secrets
                    .insert(entry.name.as_str(), entry.secret.as_ref())
                    .is_some()
                {
                    return Err(invalid("acl.declares.name"));
                }
            }
        }
        let mut names = std::collections::BTreeSet::new();
        for declaration in &mut policy.declares {
            if !names.insert(&declaration.name) {
                return Err(invalid("acl.declares.name"));
            }
            if declaration.secret.is_none() {
                declaration.secret = old_secrets
                    .get(declaration.name.as_str())
                    .copied()
                    .flatten()
                    .cloned();
            }
            if declaration.secret.as_deref().is_none_or(str::is_empty) {
                return Err(invalid("acl.declares.secret"));
            }
        }
    }
    let old_list = stored.and_then(|spec| spec.managed_credentials.as_ref());
    if let Some(list) = new.managed_credentials.as_mut() {
        if same {
            for entry in &mut list.values {
                if entry.credential_secret.is_none() {
                    entry.credential_secret = old_list
                        .and_then(|list| {
                            list.values
                                .iter()
                                .find(|old| old.credential_id == entry.credential_id)
                        })
                        .and_then(|old| old.credential_secret.clone());
                }
            }
        }
    } else if same {
        new.managed_credentials = old_list.cloned();
    } else if old_list.is_some_and(|list| !list.values.is_empty()) {
        return Err(invalid("managed_credentials"));
    }
    if extended && new.network_secret.as_deref().is_some_and(is_placeholder) {
        return Err(invalid("network_secret"));
    }
    if etd_contract::configuration_secrets(&new)
        .into_iter()
        .any(is_placeholder)
    {
        return Err(invalid("configuration key"));
    }
    if let Some(stored) = stored {
        merge_uri_userinfo(&mut new.peers, &stored.peers, "peers")?;
        merge_uri_userinfo(&mut new.listeners, &stored.listeners, "listeners")?;
        merge_uri_userinfo(
            &mut new.mapped_listeners,
            &stored.mapped_listeners,
            "mapped_listeners",
        )?;
    }
    etd_contract::clear_secret_hints(&mut new);
    Ok(new)
}

/// An unchanged redacted endpoint is a keep operation. Explicit userinfo or
/// any other URI change is a replacement; credentials never follow a changed
/// endpoint or move between lists. Ambiguous stored identities fail closed.
fn merge_uri_userinfo(
    incoming: &mut [String],
    stored: &[String],
    field: &str,
) -> Result<(), CoreError> {
    let mut by_redacted = std::collections::BTreeMap::<String, Option<&String>>::new();
    for old in stored {
        by_redacted
            .entry(etd_contract::without_uri_userinfo(old))
            .and_modify(|match_| {
                if match_.is_some_and(|first| first != old) {
                    *match_ = None;
                }
            })
            .or_insert(Some(old));
    }
    for uri in incoming {
        if uri.is_empty() || etd_contract::without_uri_userinfo(uri) != *uri {
            continue;
        }
        match by_redacted.get(uri.as_str()) {
            Some(Some(old)) => uri.clone_from(old),
            Some(None) => {
                return Err(CoreError::InvalidSpec(format!(
                    "{field}: multiple stored URIs match the redacted endpoint; explicitly replace the URI"
                )));
            }
            None => {}
        }
    }
    Ok(())
}

fn is_placeholder(value: &str) -> bool {
    matches!(value, "***" | "<redacted>" | "[redacted]")
}

#[cfg(test)]
mod tests {
    #[test]
    fn replay_cannot_substitute_the_new_default_for_an_old_generation() {
        let old = CoreRef {
            version: "2.7.1".into(),
            proto_revision: "0d9c52b1".into(),
            profile: Some("2.7.1-0d9c52b".into()),
            binary: "kernel".into(),
            sha256: [1; 32],
        };
        let mut verified = VerifiedCore {
            binary: old.binary.clone(),
            sha256: old.sha256,
            descriptor: etd_core_api::CoreDescriptor {
                version: old.version.clone(),
                proto_revision: old.proto_revision.clone(),
            },
            usage: CoreUsage::Profiled(etd_core_api::AdapterProfile {
                id: old.profile.clone().unwrap(),
                deny_all_verified: false,
            }),
        };
        assert!(matches_committed_core(&old, &verified));
        verified.descriptor.version = "2.7.2".into();
        assert!(!matches_committed_core(&old, &verified));
        verified.descriptor.version.clone_from(&old.version);
        verified.descriptor.proto_revision = "2d5d1c9e".into();
        assert!(!matches_committed_core(&old, &verified));
        verified
            .descriptor
            .proto_revision
            .clone_from(&old.proto_revision);
        verified.usage = CoreUsage::LifecycleOnly;
        assert!(!matches_committed_core(&old, &verified));
    }

    #[test]
    fn resolver_files_must_be_absent_or_marked() {
        use etd_sysfx::{EffectIntent, EffectKind, EffectScope, ObjectKey, Persistence, Undo};
        // No tempfile dev-dependency here (frozen Cargo.toml): a unique
        // directory under the system temp dir, removed at the end.
        let root = std::env::temp_dir().join(format!(
            "etd-resolver-check-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        struct Dir(std::path::PathBuf);
        impl Dir {
            fn path(&self) -> &std::path::Path {
                &self.0
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Dir(root);
        let intent = |name: &str| EffectIntent {
            scope: EffectScope::Product,
            kind: EffectKind::MacResolverFile,
            key: ObjectKey::Path {
                path: dir.path().join(name),
            },
            undo: Undo::ReplayUpstreamRecovery,
            persistence: Persistence::Persistent,
        };
        std::fs::write(
            dir.path().join("marked"),
            b"# Added by easytier
nameserver 100.100.100.101
",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("plain"),
            b"nameserver 192.0.2.53
",
        )
        .unwrap();
        std::fs::write(dir.path().join("empty"), b"").unwrap();
        std::fs::write(dir.path().join("partial"), b"# Added by").unwrap();
        std::fs::create_dir(dir.path().join("dir")).unwrap();
        assert!(super::check_resolver_files(&[intent("missing"), intent("marked")]).is_ok());
        for refused in ["plain", "empty", "partial", "dir"] {
            let Err(super::PlanFailure::Prerequisite { feature, reason }) =
                super::check_resolver_files(&[intent("marked"), intent(refused)])
            else {
                panic!("{refused}");
            };
            assert_eq!(feature, "magic_dns");
            assert!(!reason.contains(refused));
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("marked"), dir.path().join("link")).unwrap();
            assert!(super::check_resolver_files(&[intent("link")]).is_err());
        }
        // Other records are not inspected.
        let other = EffectIntent {
            kind: EffectKind::MacUtun,
            ..intent("plain")
        };
        assert!(super::check_resolver_files(&[other]).is_ok());
    }

    #[test]
    fn magic_dns_without_zones_requires_resolved_on_every_check() {
        let mut spec = NetworkSpec::default();
        assert!(check_dns(&spec, || false).is_ok());
        spec.magic_dns = true;
        assert!(check_dns(&spec, || true).is_ok());
        assert!(matches!(
            check_dns(&spec, || false),
            Err(PlanFailure::Prerequisite { feature, .. }) if feature == "magic_dns"
        ));
    }

    #[test]
    fn dns_zones_need_systemd_resolved_in_the_query_path() {
        use super::resolved_in_query_path as resolved;
        assert!(!resolved(
            "# Configured by EasyTier Magic DNS\nnameserver 127.0.0.53",
            "hosts: resolve"
        ));
        assert!(resolved(
            "nameserver 127.0.0.53
options edns0
",
            ""
        ));
        assert!(resolved(
            "nameserver 127.0.0.54 # stub
",
            ""
        ));
        assert!(resolved(
            "nameserver 192.0.2.1
",
            "passwd: files
hosts: files resolve [!UNAVAIL=return] dns
"
        ));
        for (conf, nss) in [
            (
                "nameserver 192.0.2.1
",
                "hosts: files dns
",
            ),
            (
                "# nameserver 127.0.0.53
nameserver 192.0.2.1
",
                "",
            ),
            (
                "nameserver 127.0.0.530
",
                "hosts: files # resolve
",
            ),
            (
                "search 127.0.0.53
",
                "networks: resolve
",
            ),
            ("", ""),
        ] {
            assert!(!resolved(conf, nss), "{conf:?} {nss:?}");
        }
    }

    use super::*;

    #[test]
    fn manual_routes_need_system_privilege() {
        use etd_contract::capability;
        let rows = vec![
            capability::CONFIG_IPV6_CIDR,
            capability::CONFIG_MANUAL_ROUTES,
            capability::CONFIG_SECURE_MODE,
            capability::CONFIG_CREDENTIAL,
            capability::CONFIG_MANAGED_CREDENTIALS,
        ];
        for mode in [
            HostMode::Service,
            HostMode::User,
            HostMode::ElevatedSession,
            HostMode::Unspecified,
        ] {
            let kept = host_form_rows(mode, rows.clone());
            if system_host(mode) {
                assert_eq!(kept, rows);
            } else {
                assert_eq!(kept, [rows[0], rows[2], rows[3], rows[4]]);
            }
        }
    }

    #[test]
    fn only_dns_needs_system_and_resolver() {
        use etd_contract::{
            capability,
            v1::{AclPolicy, DnsSpec, PortalSpec},
        };
        let rows = vec![
            capability::CONFIG_ACL,
            capability::CONFIG_DNS,
            capability::CONFIG_VPN_PORTAL,
        ];
        let resolver = super::system_resolver_supports_dns();
        let specs = [
            (
                NetworkSpec {
                    no_tun: true,
                    acl: Some(AclPolicy::default()),
                    ..Default::default()
                },
                capability::CONFIG_ACL,
            ),
            (
                NetworkSpec {
                    no_tun: true,
                    dns: Some(DnsSpec::default()),
                    ..Default::default()
                },
                capability::CONFIG_DNS,
            ),
            (
                NetworkSpec {
                    no_tun: true,
                    vpn_portal: Some(PortalSpec::default()),
                    ..Default::default()
                },
                capability::CONFIG_VPN_PORTAL,
            ),
        ];
        for mode in [
            HostMode::Service,
            HostMode::User,
            HostMode::ElevatedSession,
            HostMode::Unspecified,
        ] {
            let kept = host_form_rows(mode, rows.clone());
            let expected: Vec<&str> = if system_host(mode) {
                rows.iter()
                    .copied()
                    .filter(|row| *row != capability::CONFIG_DNS || resolver)
                    .collect()
            } else {
                vec![rows[0], rows[2]]
            };
            assert_eq!(kept, expected, "{mode:?}");
            for (spec, row) in &specs {
                let result = check_prerequisites(mode, spec);
                let allowed = *row != capability::CONFIG_DNS || system_host(mode) && resolver;
                match result {
                    Ok(()) => assert!(allowed, "{row} {mode:?}"),
                    Err(PlanFailure::Prerequisite { feature, .. }) => {
                        assert!(!allowed, "{row} {mode:?}");
                        assert_eq!(feature, *row);
                    }
                    Err(_) => panic!("unexpected failure for {row}"),
                }
            }
        }
    }

    #[test]
    fn manual_routes_require_system_host_on_plan_and_replay() {
        use etd_contract::{capability, v1::StringList};
        let mut spec = NetworkSpec {
            // Exercise the host-form prerequisite independently of the
            // machine's TUN device; the adapter separately requires a TUN.
            no_tun: true,
            ..Default::default()
        };
        for mode in [
            HostMode::Service,
            HostMode::User,
            HostMode::ElevatedSession,
            HostMode::Unspecified,
        ] {
            for routes in [vec!["203.0.113.0/24".into()], vec![]] {
                spec.manual_routes = Some(StringList { values: routes });
                let result = check_prerequisites(mode, &spec);
                if system_host(mode) {
                    assert!(result.is_ok());
                } else {
                    assert!(matches!(
                        result,
                        Err(PlanFailure::Prerequisite { feature, .. })
                            if feature == capability::CONFIG_MANUAL_ROUTES
                    ));
                }
            }
            spec.manual_routes = None;
            assert!(check_prerequisites(mode, &spec).is_ok());
        }
    }

    #[test]
    fn acl_declarations_keep_by_identity_and_name_only() {
        use etd_contract::v1::{AclDeclaration, AclPolicy};
        let marker = uuid::Uuid::new_v4().to_string();
        let mut original = NetworkSpec {
            network_name: "room".into(),
            acl: Some(AclPolicy {
                declares: vec![AclDeclaration {
                    name: "group".into(),
                    secret: Some(marker.clone()),
                    secret_set: false,
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut edit = original.clone();
        etd_contract::redact_config_secrets(&mut edit);
        assert!(edit.acl.as_ref().unwrap().declares[0].secret.is_none());
        assert!(merge_secret(edit.clone(), Some(&original)).unwrap() == original);
        let mut renamed = edit.clone();
        renamed.acl.as_mut().unwrap().declares[0].name = "other".into();
        assert!(merge_secret(renamed, Some(&original)).is_err());
        let mut changed_source = edit.clone();
        changed_source.secure_mode = Some(etd_contract::v1::SecureMode {
            key_source: Some(etd_contract::v1::secure_mode::KeySource::Credential(
                Default::default(),
            )),
        });
        assert!(merge_secret(changed_source, Some(&original)).is_err());
        let mut cleared = edit.clone();
        cleared.acl.as_mut().unwrap().declares[0].secret = Some(String::new());
        assert!(merge_secret(cleared, Some(&original)).is_err());
        original.network_name = "other network".into();
        assert!(merge_secret(edit.clone(), Some(&original)).is_err());
        edit.acl.as_mut().unwrap().declares.clear();
        assert!(
            merge_secret(edit, Some(&original))
                .unwrap()
                .acl
                .unwrap()
                .declares
                .is_empty()
        );
    }

    #[test]
    fn uri_userinfo_keeps_only_an_unambiguous_unchanged_endpoint() {
        let a = format!("https://{}@example.invalid/path", uuid::Uuid::new_v4());
        let b = format!("https://{}@example.invalid/path", uuid::Uuid::new_v4());
        let clean = "https://example.invalid/path".to_owned();
        let mut incoming = vec![clean.clone()];
        assert!(merge_uri_userinfo(&mut incoming, &[a.clone(), b.clone()], "peers").is_err());
        assert_eq!(incoming, [clean]);
        let mut explicit = vec![b.clone()];
        merge_uri_userinfo(&mut explicit, &[a], "peers").unwrap();
        assert!(explicit == [b]);
    }

    #[test]
    fn plan_errors_keep_context_and_redact_credentials() {
        let marker = uuid::Uuid::new_v4().to_string();
        let spec = NetworkSpec {
            network_secret: Some(marker.clone()),
            acl: Some(Default::default()),
            ..Default::default()
        };
        for error in [
            CoreError::InvalidSpec(format!("acl: {marker}")),
            CoreError::Rpc(format!("acl: {marker}")),
            CoreError::FeatureRejected {
                feature: "config.acl".into(),
                reason: format!("acl: {marker}"),
            },
        ] {
            let PlanFailure::Core(redacted) = core_plan_error(error, &spec) else {
                unreachable!()
            };
            assert!(redacted.to_string().contains("acl: <redacted>"));
            assert!(!redacted.to_string().contains(&marker));
        }
    }

    #[test]
    fn retaining_keys_requires_the_same_identity_and_source() {
        use etd_contract::v1::{OwnKeys, SecureMode, secure_mode::KeySource};
        let make = |private_key, public_key| {
            Some(SecureMode {
                key_source: Some(KeySource::OwnKeys(OwnKeys {
                    private_key,
                    public_key,
                    ..Default::default()
                })),
            })
        };
        let old = NetworkSpec {
            network_name: "example".into(),
            secure_mode: make(
                Some(uuid::Uuid::new_v4().to_string()),
                Some(uuid::Uuid::new_v4().to_string()),
            ),
            ..Default::default()
        };
        let incoming = NetworkSpec {
            secure_mode: make(None, None),
            ..old.clone()
        };
        assert_eq!(
            merge_secret(incoming.clone(), Some(&old))
                .unwrap()
                .secure_mode,
            old.secure_mode
        );
        let changed = NetworkSpec {
            network_name: "other".into(),
            ..incoming.clone()
        };
        assert_eq!(
            merge_secret(changed, Some(&old)).unwrap().secure_mode,
            make(None, None)
        );
        let replaced = NetworkSpec {
            secure_mode: make(Some(uuid::Uuid::new_v4().to_string()), None),
            ..incoming
        };
        let merged = merge_secret(replaced, Some(&old)).unwrap();
        let Some(KeySource::OwnKeys(keys)) = merged.secure_mode.unwrap().key_source else {
            panic!("wrong source")
        };
        assert!(keys.public_key.is_none());
    }

    #[test]
    fn a_selected_kernel_missing_from_the_store_asks_for_another() {
        let failure = PlanFailure::Store(StoreError::NotFound(CoreSelector {
            version: Some("2.6.0".into()),
        }));
        assert_eq!(
            failure.message(),
            "selected kernel 2.6.0 is not in this host's trusted kernel store; select another kernel"
        );
        let detail = failure.detail(&InstanceId("instance".into()));
        assert_eq!(detail.code(), ErrorCode::CoreUnavailable);
        // Without a selection the store's own error stays.
        let failure = PlanFailure::Store(StoreError::NotFound(CoreSelector { version: None }));
        assert!(failure.message().starts_with("no kernel matching"));
    }
}
