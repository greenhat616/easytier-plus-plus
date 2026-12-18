//! Read-only Windows Installer checks. Invoked from the embedded GUI-subsystem
//! copy before any installed client or executable is available to the MSI.
use anyhow::{Context, Result, bail, ensure};
use etd_client::{
    ConnectionState, HostClient,
    grpc::{ClientOptions, GrpcHostClient},
};
use etd_contract::{HostMode, v1::ClientKind};
use etd_ipc::{Endpoint, platform::MsiServiceConnector};
use etd_sysfx_os::service;
use std::{sync::Arc, time::Duration};

/// No logging or interactive output. MSI checks the embedded action's exit code.
pub(super) fn check() -> Result<()> {
    service::harden_dll_search()?;
    let mut args = std::env::args_os()
        .skip(2)
        .map_while(|arg| arg.into_string().ok());
    match args.next().as_deref() {
        Some("paths") => service::validate_msi_paths()?,
        Some("drivers") => {
            service::validate_msi_paths()?;
            let package = service::packaged_host_dir()?;
            if package.try_exists()? && etd_sysfx_os::driver_bundle_reference(&package)?.is_some() {
                bail!("a registered or loaded driver still references package files");
            }
        }
        Some("versions") => {
            let target = rank(&args.next().context("missing MSI version")?)?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            for (directory, pid, pin) in service::msi_online_services()? {
                let packaged = directory == service::packaged_host_dir()?;
                let connector = MsiServiceConnector { directory, pid };
                let build = runtime.block_on(online_build(connector))?;
                ensure!(pin.alive()?, "service exited during version check");
                let current = rank(&build)?;
                // During early major removal this is the outgoing package's
                // check. Its live version must match its own MSI registration.
                ensure!(
                    if packaged {
                        current == target
                    } else {
                        current <= target
                    },
                    "service version does not permit replacement"
                );
            }
        }
        _ => bail!("unknown installer check"),
    }
    Ok(())
}

async fn online_build(connector: MsiServiceConnector) -> Result<String> {
    let pipe = if connector.directory.ends_with("EasyTierDesk") {
        r"\\.\pipe\easytier-desk-host"
    } else {
        etd_ipc::SERVICE_PIPE_NAME
    };
    let client = GrpcHostClient::new(
        Arc::new(connector),
        Endpoint::NamedPipe(pipe.to_owned()),
        ClientOptions {
            client_kind: ClientKind::Cli,
            ..Default::default()
        },
    );
    let mut states = client.connection();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match states.borrow_and_update().clone() {
                ConnectionState::Connected(welcome) => {
                    ensure!(welcome.host_mode == HostMode::Service, "not a service");
                    return Ok(welcome.host_build);
                }
                ConnectionState::Closed | ConnectionState::UpgradeRequired { .. } => {
                    bail!("service handshake failed")
                }
                _ => {}
            }
            states.changed().await?;
        }
    })
    .await?
}

fn rank(text: &str) -> Result<[u32; 4]> {
    fn number(field: &str) -> Result<u32> {
        let n = field.parse::<u32>()?;
        ensure!(n.to_string() == field, "invalid version number");
        Ok(n)
    }
    let (release, suffix) = match text.split_once('-') {
        None => (text, 200),
        Some((release, pre)) => {
            let (kind, n) = pre.split_once('.').context("missing prerelease number")?;
            let n = number(n)?;
            ensure!((1..=99).contains(&n), "invalid prerelease number");
            (
                release,
                match kind {
                    "beta" => n,
                    "rc" => 100 + n,
                    _ => bail!("unknown prerelease"),
                },
            )
        }
    };
    let mut fields = release.split('.');
    let mut next = || number(fields.next().context("incomplete version")?);
    let rank = [next()?, next()?, next()?, suffix];
    ensure!(fields.next().is_none(), "unknown version suffix");
    Ok(rank)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_recognized_builds_compare_in_release_order() {
        let versions = [
            "0.1.21",
            "0.2.0-beta.2",
            "0.2.0-beta.10",
            "0.2.0-rc.1",
            "0.2.0",
            "0.2.1-beta.1",
        ];
        for [older, newer] in versions.array_windows() {
            assert!(rank(older).unwrap() < rank(newer).unwrap());
        }
        for bad in [
            "",
            "1.0",
            "0.2.0.2",
            "0.2.0-rc.0",
            "0.2.0-beta.100",
            "0.2.0-dev.1",
            "0.2.00",
        ] {
            assert!(rank(bad).is_err(), "{bad}");
        }
    }
}
