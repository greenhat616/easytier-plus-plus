//! One function per subcommand, over a connected [`HostClient`].
use crate::{
    cli::{ApplyArgs, Cli, Command, Replay},
    error::{CtlError, Unsettled, is_ambiguous, is_host_decision},
    output, skill, spec, target,
};
use etd_client::{
    CallError, ConnectionState, HostClient,
    grpc::{ClientOptions, GrpcHostClient},
    new_request_id,
};
use etd_contract::{
    Desired, HostMode, HostPhase, InstanceState, Negotiated, Receipt, RequestId,
    v1::{
        ApplyRequest, ClientKind, MutationHeader, RetryStartRequest, SetDesiredRequest,
        StreamLogsRequest,
    },
};
use etd_ipc::platform::LocalConnector;
use futures_util::StreamExt;
use std::{
    future::Future,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};

/// Times an unanswered state change is sent again, unchanged.
const RETRIES: u32 = 2;
const RETRY_DELAY: Duration = Duration::from_millis(300);

struct Ctl {
    client: GrpcHostClient,
    negotiated: Negotiated,
    wait: Duration,
    json: bool,
    bundled_cli: Option<PathBuf>,
}

pub async fn run(cli: Cli) -> Result<(), CtlError> {
    // Local commands need neither a host nor a running service.
    match cli.command {
        Command::Skill(args) => return skill::run_skill(args, cli.json),
        Command::Install(args) => return skill::run_install(args, cli.json),
        _ => {}
    }
    // Read local input first: a bad file must not need a host.
    let spec = match &cli.command {
        Command::Apply(args) => Some(read_spec(args)?),
        _ => None,
    };
    let endpoint = target::endpoint(cli.host, cli.endpoint)?;
    let (expectation, packaged) = target::expectation(cli.host, cli.host_dir)?;
    let bundled_cli = packaged.then(|| {
        expectation
            .exe_dir
            .join(format!("edpp-ctl{}", std::env::consts::EXE_SUFFIX))
    });
    let connector = LocalConnector { expectation };
    let wait = Duration::from_secs(cli.timeout);
    let defaults = ClientOptions::default();
    let options = ClientOptions {
        client_kind: ClientKind::Cli,
        connect_timeout: wait,
        request_timeout: wait,
        recovery_timeout: wait.min(defaults.recovery_timeout),
        ..defaults
    };
    let client = GrpcHostClient::new(Arc::new(connector), endpoint, options);
    let negotiated = connected(&client, wait).await?;
    let ctl = Ctl {
        client,
        negotiated,
        wait,
        json: cli.json,
        bundled_cli,
    };
    match cli.command {
        Command::Status { instance } => ctl.status(instance).await,
        Command::Apply(args) => match spec {
            Some(spec) => ctl.apply(args, spec).await,
            None => Err(CtlError::internal("no configuration was read".to_owned())),
        },
        Command::Start {
            instance,
            retry: true,
            replay,
        } => ctl.retry_start(instance, replay).await,
        Command::Start {
            instance,
            retry: false,
            replay,
        } => ctl.set_desired(instance, Desired::Running, replay).await,
        Command::Stop { instance, replay } => {
            ctl.set_desired(instance, Desired::Stopped, replay).await
        }
        Command::Logs {
            instance,
            tail,
            follow,
        } => {
            let request = StreamLogsRequest {
                instance_id: instance.unwrap_or_default(),
                tail_lines: tail,
                follow,
            };
            ctl.logs(request).await
        }
        Command::ReclaimReport => {
            let report = ctl.client.reclaim_report().await?;
            output::reclaim_report(&report, ctl.json)
        }
        Command::Skill(_) | Command::Install(_) => unreachable!("handled before connecting"),
    }
}

/// Waits for the handshake. Gives up at once on a verdict that waiting cannot
/// change, otherwise after `wait` with the latest reason.
async fn connected(client: &GrpcHostClient, wait: Duration) -> Result<Negotiated, CallError> {
    let mut states = client.connection();
    let mut reason = CallError::Unavailable("connecting timed out".to_owned());
    let attempts = async {
        loop {
            match states.borrow_and_update().clone() {
                ConnectionState::Connected(negotiated) => return Ok(*negotiated),
                ConnectionState::UpgradeRequired {
                    host_major,
                    host_minor,
                } => {
                    return Err(CallError::VersionMismatch {
                        host_major,
                        host_minor,
                    });
                }
                ConnectionState::Closed => return Err(CallError::Cancelled),
                ConnectionState::Reconnecting { .. } => {
                    // Without a connection a call fails at once, with the
                    // reason of the last attempt.
                    if let Err(error) = client.snapshot().await {
                        if matches!(error, CallError::HostNotVerified(_)) {
                            return Err(error);
                        }
                        reason = error;
                    }
                }
                _ => {}
            }
            if states.changed().await.is_err() {
                return Err(CallError::Cancelled);
            }
        }
    };
    match timeout(wait, attempts).await {
        Ok(outcome) => outcome,
        Err(_) => Err(reason),
    }
}

fn read_spec(args: &ApplyArgs) -> Result<spec::ParsedSpec, CtlError> {
    // A generated instance id would make the replay a different request.
    if args.replay.request_id.is_some() && args.instance.is_none() {
        return Err(CtlError::Input(
            "--request-id repeats an earlier apply; give its --instance too".to_owned(),
        ));
    }
    let (name, text) = if args.file == Path::new("-") {
        let mut text = String::new();
        let read = std::io::stdin().read_to_string(&mut text).map(|_| text);
        ("standard input".to_owned(), read)
    } else {
        let name = args.file.display().to_string();
        (name, std::fs::read_to_string(&args.file))
    };
    let text = text.map_err(|error| CtlError::Input(format!("cannot read {name}: {error}")))?;
    // Editors on Windows like to start UTF-8 files with a byte order mark.
    spec::parse_with_capabilities(text.strip_prefix('\u{feff}').unwrap_or(&text))
        .map_err(|error| CtlError::Input(format!("{name}: {error}")))
}

impl Ctl {
    async fn status(&self, instance: Option<String>) -> Result<(), CtlError> {
        let mut snapshot = self.client.snapshot().await?;
        if !self.json
            && snapshot.phase() == HostPhase::Serving
            && snapshot.instances.is_empty()
            && let Some(binary) = &self.bundled_cli
        {
            let prefix = if cfg!(windows) { "& " } else { "" };
            output::warning(&format!(
                "The service has no networks. Replacing a legacy service clears its saved networks and passwords. \
                 To reconnect using the original configuration and instance ID, run \
                 {prefix}\"{}\" --host service apply -f network.json --instance network-id --start",
                binary.display()
            ));
        }
        if let Some(id) = instance {
            snapshot
                .instances
                .retain(|view| output::instance_id(view) == id);
            if snapshot.instances.is_empty() {
                return Err(CtlError::UnknownInstance(id));
            }
        }
        output::status(&self.negotiated, &snapshot, self.json)
    }

    /// The header of a state change: the user's replayed one, or a fresh id
    /// over the current revision.
    async fn header(&self, replay: Replay) -> Result<MutationHeader, CtlError> {
        let expected_revision = match replay.expected_revision {
            Some(revision) => revision,
            None => self.client.snapshot().await?.revision,
        };
        Ok(MutationHeader {
            request_id: replay.request_id.unwrap_or_else(|| new_request_id().0),
            expected_revision,
        })
    }

    async fn prepare_apply(
        &self,
        replay: Replay,
        keep_secret_for: Option<&str>,
    ) -> Result<(MutationHeader, Option<watch::Receiver<ConnectionState>>), CtlError> {
        let Some(instance_id) =
            keep_secret_for.filter(|_| self.negotiated.host_mode == HostMode::Service)
        else {
            return Ok((self.header(replay).await?, None));
        };
        let mut connection = self.client.connection();
        if !matches!(&*connection.borrow_and_update(), ConnectionState::Connected(host)
            if host.host_mode == HostMode::Service && host.stream_id == self.negotiated.stream_id)
        {
            return Err(CallError::SessionChanged.into());
        }
        let snapshot = self.client.snapshot().await?;
        if connection.has_changed().unwrap_or(true)
            || snapshot
                .cursor
                .as_ref()
                .is_none_or(|cursor| cursor.stream_id != self.negotiated.stream_id)
        {
            return Err(CallError::SessionChanged.into());
        }

        let expected_revision = replay.expected_revision.unwrap_or(snapshot.revision);
        if expected_revision != snapshot.revision {
            let conflict = CallError::Conflict {
                current: snapshot.revision,
            };
            let Some(id) = replay.request_id.as_ref() else {
                return Err(conflict.into());
            };
            let receipt = self.client.receipt(RequestId(id.clone())).await?;
            if connection.has_changed().unwrap_or(true) {
                return Err(CallError::SessionChanged.into());
            }
            let Some(receipt) = receipt else {
                return Err(conflict.into());
            };
            if receipt.request_id != *id
                || expected_revision.checked_add(1) != Some(receipt.revision)
                || receipt.revision > snapshot.revision
            {
                return Err(CallError::RequestIdReused.into());
            }
            // The older revision cannot accept a new change on this
            // connection. Let Apply check the original request's digest.
        } else if !snapshot.instances.iter().any(|view| {
            view.desired
                .as_ref()
                .is_some_and(|desired| desired.instance_id == instance_id && desired.spec.is_some())
        }) {
            return Err(CtlError::Input(
                "the service has no saved secret for this instance; supply network_secret in the configuration, or explicitly set it to an empty string for an open network".to_owned(),
            ));
        }
        let header = MutationHeader {
            request_id: replay.request_id.unwrap_or_else(|| new_request_id().0),
            expected_revision,
        };
        Ok((header, Some(connection)))
    }

    /// Sends a state change, repeating the identical request while its
    /// outcome stays unknown. `instance_flag` is what a later replay by hand
    /// needs besides the header.
    async fn mutate<F>(
        &self,
        header: &MutationHeader,
        instance_id: &str,
        instance_flag: Option<&str>,
        send: impl Fn() -> F,
    ) -> Result<Receipt, CtlError>
    where
        F: Future<Output = Result<Receipt, CallError>>,
    {
        let mut attempt = 0;
        let error = loop {
            match send().await {
                Ok(receipt) => return Ok(receipt),
                Err(error) if is_ambiguous(&error) && attempt < RETRIES => {}
                // A decision of the host settles the request, and so does
                // any definite failure of the first attempt.
                Err(error) if is_host_decision(&error) => return Err(error.into()),
                Err(error) if attempt == 0 && !is_ambiguous(&error) => return Err(error.into()),
                Err(error) => break error,
            }
            attempt += 1;
            sleep(RETRY_DELAY * attempt).await;
            // If the host stays away the next send reports why.
            let _ = connected(&self.client, self.wait).await;
        };
        Err(CtlError::Unknown(
            error,
            Box::new(Unsettled {
                request_id: header.request_id.clone(),
                expected_revision: header.expected_revision,
                instance_id: instance_id.to_owned(),
                instance_flag: instance_flag.map(str::to_owned),
            }),
        ))
    }

    async fn apply(&self, args: ApplyArgs, parsed: spec::ParsedSpec) -> Result<(), CtlError> {
        let desired = match (args.start, args.stop) {
            (true, _) => Desired::Running,
            (_, true) => Desired::Stopped,
            _ => Desired::Unspecified,
        };
        let keep_secret = args.instance.is_some() && parsed.spec.network_secret.is_none();
        let fresh_request_id = args.replay.request_id.is_none();
        let instance_id = args.instance.unwrap_or_else(|| new_request_id().0);
        let flag = format!("--instance {instance_id}");
        let spec = parsed.spec;
        let rows = etd_contract::configured_capabilities(&spec);
        let key_bearing = etd_contract::has_sensitive_config(&spec);
        let secrets: Vec<String> = spec
            .network_secret
            .iter()
            .map(String::as_str)
            .chain(etd_contract::configuration_secrets(&spec))
            .filter(|secret| !secret.is_empty())
            .map(str::to_owned)
            .collect();
        let (header, connection) = self
            .prepare_apply(args.replay, keep_secret.then_some(instance_id.as_str()))
            .await
            .map_err(|error| {
                if key_bearing {
                    error.withheld(&rows)
                } else {
                    error
                }
            })?;
        let request = ApplyRequest {
            header: Some(header.clone()),
            instance_id: instance_id.clone(),
            spec: Some(spec),
            desired: desired as i32,
            understood_config_capabilities: parsed.understood,
        };
        let receipt = self
            .mutate(&header, &instance_id, Some(&flag), || async {
                match connection.as_ref() {
                    Some(expected) => {
                        self.client
                            .apply_on_connection(expected, request.clone(), fresh_request_id)
                            .await
                    }
                    None => self.client.apply(request.clone()).await,
                }
            })
            .await
            .map_err(|error| {
                if key_bearing {
                    error.withheld(&rows)
                } else {
                    secrets
                        .iter()
                        .fold(error, |error, secret| error.scrubbed(secret))
                }
            })?;
        output::receipt(&receipt, &instance_id, self.json)
    }

    async fn set_desired(
        &self,
        instance_id: String,
        desired: Desired,
        replay: Replay,
    ) -> Result<(), CtlError> {
        let header = self.header(replay).await?;
        let request = SetDesiredRequest {
            header: Some(header.clone()),
            instance_id: instance_id.clone(),
            desired: desired as i32,
        };
        let receipt = self
            .mutate(&header, &instance_id, None, || {
                self.client.set_desired(request.clone())
            })
            .await?;
        output::receipt(&receipt, &instance_id, self.json)?;
        if desired == Desired::Running && self.gave_up(&instance_id).await {
            output::warning(&format!(
                "the host gave up restarting this instance, and `start` alone does not \
                 retry it; run `edpp-ctl start --retry {instance_id}`"
            ));
        }
        Ok(())
    }

    async fn gave_up(&self, instance_id: &str) -> bool {
        // Only a hint: the change is already accepted.
        self.client.snapshot().await.is_ok_and(|snapshot| {
            snapshot.instances.iter().any(|view| {
                output::instance_id(view) == instance_id
                    && view
                        .status
                        .as_ref()
                        .is_some_and(|status| status.state() == InstanceState::GaveUp)
            })
        })
    }

    async fn retry_start(&self, instance_id: String, replay: Replay) -> Result<(), CtlError> {
        let header = self.header(replay).await?;
        let request = RetryStartRequest {
            header: Some(header.clone()),
            instance_id: instance_id.clone(),
        };
        let receipt = self
            .mutate(&header, &instance_id, None, || {
                self.client.retry_start(request.clone())
            })
            .await?;
        output::receipt(&receipt, &instance_id, self.json)
    }

    async fn logs(&self, request: StreamLogsRequest) -> Result<(), CtlError> {
        let mut lines = self.client.logs(request);
        while let Some(line) = lines.next().await {
            // A reader that went away (`| head`) ends the command quietly.
            if !output::log_line(&line?, self.json)? {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use etd_contract::{DesiredInstance, HostSnapshot, v1::InstanceView};
    use etd_testkit::scripted_server::ScriptedHost;

    async fn service() -> (ScriptedHost, Ctl) {
        let host = ScriptedHost::start();
        let client = GrpcHostClient::new(
            host.connector(),
            ScriptedHost::endpoint(),
            ClientOptions::default(),
        );
        let wait = Duration::from_secs(5);
        let negotiated = connected(&client, wait).await.unwrap();
        let ctl = Ctl {
            client,
            negotiated,
            wait,
            json: true,
            bundled_cli: None,
        };
        (host, ctl)
    }

    fn apply_args(expected_revision: Option<u64>, request_id: Option<&str>) -> ApplyArgs {
        ApplyArgs {
            file: "-".into(),
            instance: Some("saved-network".into()),
            start: true,
            stop: false,
            replay: Replay {
                request_id: request_id.map(str::to_owned),
                expected_revision,
            },
        }
    }

    #[tokio::test]
    async fn service_apply_requires_an_explicit_secret_choice_for_a_missing_network() {
        let (host, ctl) = service().await;
        let missing = r#"{"network_name":"restored"}"#;
        let result = ctl
            .apply(
                apply_args(Some(0), None),
                spec::parse_with_capabilities(missing).unwrap(),
            )
            .await;
        assert!(matches!(result, Err(CtlError::Input(_))));
        assert_eq!(host.count("Apply"), 0);
        assert_eq!(host.count("Snapshot"), 1);

        let open = r#"{"network_name":"restored","network_secret":""}"#;
        ctl.apply(
            apply_args(Some(0), None),
            spec::parse_with_capabilities(open).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(host.count("Apply"), 1);
        assert_eq!(host.revision(), 1);
    }

    #[tokio::test]
    async fn service_apply_binds_secret_retention_to_the_snapshot_and_replays_exact_content() {
        let (host, ctl) = service().await;
        host.set_snapshot(HostSnapshot {
            instances: vec![InstanceView {
                desired: Some(DesiredInstance {
                    instance_id: "saved-network".into(),
                    spec: Some(Default::default()),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            phase: HostPhase::Serving as i32,
            ..Default::default()
        });
        let parsed = || spec::parse_with_capabilities(r#"{"network_name":"saved"}"#).unwrap();
        ctl.apply(apply_args(Some(0), Some("original")), parsed())
            .await
            .unwrap();

        let stale = ctl.apply(apply_args(Some(0), None), parsed()).await;
        assert!(matches!(
            stale,
            Err(CtlError::Call(CallError::Conflict { current: 1 }))
        ));
        assert_eq!(host.count("Apply"), 1);

        host.set_snapshot(HostSnapshot {
            phase: HostPhase::Serving as i32,
            ..Default::default()
        });
        let unknown = ctl
            .apply(apply_args(Some(0), Some("unknown")), parsed())
            .await;
        assert!(matches!(
            unknown,
            Err(CtlError::Call(CallError::Conflict { current: 1 }))
        ));
        assert_eq!(host.count("Apply"), 1);

        ctl.apply(apply_args(Some(0), Some("original")), parsed())
            .await
            .unwrap();
        let changed = spec::parse_with_capabilities(r#"{"network_name":"changed"}"#).unwrap();
        let reused = ctl
            .apply(apply_args(Some(0), Some("original")), changed)
            .await;
        assert!(matches!(
            reused,
            Err(CtlError::Call(CallError::RequestIdReused))
        ));
        assert_eq!(host.executed(), ["original"]);
    }
}
