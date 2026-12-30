//! Where each host form listens and what its server process must prove.
use crate::{cli::HostKind, error::CtlError};
use etd_ipc::{Endpoint, ServerExpectation, ServerRequirement};
use etd_sysfx_os::service;
use std::path::PathBuf;

pub fn endpoint(host: HostKind, custom: Option<String>) -> Result<Endpoint, CtlError> {
    if let Some(value) = custom {
        return Ok(local_endpoint(value));
    }
    match host {
        HostKind::Service => Ok(local_endpoint(service_endpoint().to_owned())),
        HostKind::User => user_endpoint(),
        HostKind::ElevatedSession => session_endpoint(),
    }
}

#[cfg(windows)]
fn local_endpoint(value: String) -> Endpoint {
    Endpoint::NamedPipe(value)
}
#[cfg(unix)]
fn local_endpoint(value: String) -> Endpoint {
    Endpoint::UnixSocket(value.into())
}

#[cfg(windows)]
fn service_endpoint() -> &'static str {
    etd_ipc::SERVICE_PIPE_NAME
}
#[cfg(unix)]
fn service_endpoint() -> &'static str {
    etd_ipc::SERVICE_SOCKET_PATH
}

#[cfg(target_os = "linux")]
fn user_endpoint() -> Result<Endpoint, CtlError> {
    Ok(Endpoint::UnixSocket(
        etd_ipc::platform::user_runtime_dir().join("host.sock"),
    ))
}

#[cfg(target_os = "macos")]
fn user_endpoint() -> Result<Endpoint, CtlError> {
    let dir = etd_ipc::platform::user_runtime_dir()
        .map_err(|error| CtlError::internal(format!("cannot locate user runtime: {error}")))?;
    Ok(Endpoint::UnixSocket(dir.join("host.sock")))
}

#[cfg(windows)]
fn user_endpoint() -> Result<Endpoint, CtlError> {
    let sid = current_sid()?;
    Ok(Endpoint::NamedPipe(etd_ipc::user_pipe_name(&sid)))
}

#[cfg(windows)]
fn session_endpoint() -> Result<Endpoint, CtlError> {
    let etd_ipc::OsUserId::WindowsSid(sid) = etd_ipc::platform::desktop_user()
        .map_err(|error| CtlError::internal(format!("cannot identify desktop user: {error}")))?
    else {
        return Err(CtlError::internal("unexpected kind of user id".to_owned()));
    };
    Ok(Endpoint::NamedPipe(etd_ipc::session_pipe_name(&sid)))
}
#[cfg(unix)]
fn session_endpoint() -> Result<Endpoint, CtlError> {
    Err(CtlError::internal(
        "the elevated session host is Windows-only".to_owned(),
    ))
}

#[cfg(windows)]
fn current_sid() -> Result<String, CtlError> {
    use etd_ipc::OsUserId;
    let user = etd_ipc::platform::current_user().map_err(|error| {
        CtlError::internal(format!("cannot identify the current user: {error}"))
    })?;
    match user {
        OsUserId::WindowsSid(sid) => Ok(sid),
        _ => Err(CtlError::internal("unexpected kind of user id".to_owned())),
    }
}

pub fn expectation(
    host: HostKind,
    dir: Option<PathBuf>,
) -> Result<(ServerExpectation, bool), CtlError> {
    let (exe_dir, packaged) = match (dir, host) {
        (Some(dir), _) => (dir, false),
        (None, HostKind::Service) => service_install_dir().map_err(|error| {
            CtlError::internal(format!("cannot locate installed service: {error}"))
        })?,
        (None, HostKind::User | HostKind::ElevatedSession) => (own_dir()?, false),
    };
    let expectation = ServerExpectation {
        exe_dir,
        requirement: match host {
            HostKind::Service => ServerRequirement::Service,
            HostKind::User => ServerRequirement::CurrentUser,
            HostKind::ElevatedSession => ServerRequirement::CurrentUserElevated,
        },
    };
    Ok((expectation, packaged))
}

fn own_dir() -> Result<PathBuf, CtlError> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
        .ok_or_else(|| CtlError::internal("cannot locate edpp-ctl's own directory".to_owned()))
}

fn service_install_dir() -> std::io::Result<(PathBuf, bool)> {
    if service::packaged_service_present()? {
        Ok((service::packaged_host_dir()?, true))
    } else {
        Ok((service::installed_host_dir()?, false))
    }
}
