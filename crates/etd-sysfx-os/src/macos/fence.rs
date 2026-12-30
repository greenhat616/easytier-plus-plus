use super::{
    command, observation, observe, output,
    pf::{self, Rule},
};
use async_trait::async_trait;
use etd_sysfx::*;
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    time::Duration,
};

pub(super) struct MacFence(pub(super) std::sync::Arc<super::holders::CoreIdentity>);

fn validate(spec: &FenceSpec) -> Result<(), FenceError> {
    if !matches!(spec.address.ip(), IpAddr::V4(ip) if ip == Ipv4Addr::LOCALHOST)
        && spec.address.ip() != IpAddr::V6(Ipv6Addr::LOCALHOST)
        || spec.address.port() == 0
    {
        return Err(FenceError::Unsupported(
            "expected 127.0.0.1 or ::1 and a nonzero port".into(),
        ));
    }
    Ok(())
}
/// Like [`os`], except that a successful read showing the fence absent or
/// PF disabled is [`FenceError::Missing`].
fn confirmed(e: io::Error) -> FenceError {
    match e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<pf::Missing>())
    {
        Some(missing) => FenceError::Missing(missing.0.into()),
        None => os(e),
    }
}
fn os(e: io::Error) -> FenceError {
    FenceError::Os {
        code: i64::from(e.raw_os_error().unwrap_or(-1)),
        message: e.to_string(),
    }
}
fn host(address: SocketAddr) -> DirectionResult {
    match TcpStream::connect_timeout(&address, Duration::from_secs(2)) {
        Ok(_) => DirectionResult::Connected,
        Err(e) => DirectionResult::Error(e.to_string()),
    }
}

fn packets(rule: &Rule, v6: bool) -> io::Result<u64> {
    let label = format!("{}-{}", rule.label, if v6 { "v6" } else { "v4" });
    for line in output(command("/sbin/pfctl").args(["-a", pf::ANCHOR, "-s", "labels"]))?.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() == Some(label.as_str()) {
            return fields
                .nth(1)
                .and_then(|p| p.parse().ok())
                .ok_or_else(|| io::Error::other("invalid PF packet counter"));
        }
    }
    Err(io::Error::other("PF label missing"))
}

/// Open the socket after dropping identity so PF sees an unprivileged UID.
/// A refused connection alone is insufficient; the caller checks the PF counter.
fn probe(address: SocketAddr) -> io::Result<bool> {
    use nix::sys::socket::{SockaddrLike, SockaddrStorage};
    let family = if address.is_ipv4() {
        libc::AF_INET
    } else {
        libc::AF_INET6
    };
    let addr = SockaddrStorage::from(address);
    let (ptr, len) = (addr.as_ptr(), addr.len());
    // SAFETY: child uses only async-signal-safe calls and _exit, never the
    // Rust runtime. The sockaddr remains live in the child's address space.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        // SAFETY: the child has its own credentials and descriptors. All
        // output buffers are local and sized for their respective calls.
        unsafe {
            if libc::setgroups(0, std::ptr::null()) != 0
                || libc::setgid(65534) != 0
                || libc::setuid(65534) != 0
            {
                libc::_exit(2)
            }
            let fd = libc::socket(family, libc::SOCK_STREAM, 0);
            if fd < 0 || libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) < 0 {
                libc::_exit(2)
            }
            if libc::connect(fd, ptr, len) == 0 {
                libc::_exit(0)
            }
            let mut error = *libc::__error();
            if error == libc::EINPROGRESS {
                let mut event = libc::pollfd {
                    fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                match libc::poll(&mut event, 1, 2000) {
                    0 => libc::_exit(1),
                    -1 => libc::_exit(2),
                    _ => {}
                }
                let mut size = std::mem::size_of::<i32>() as libc::socklen_t;
                if libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_ERROR,
                    (&raw mut error).cast(),
                    &mut size,
                ) != 0
                {
                    libc::_exit(2)
                }
            }
            libc::_exit(match error {
                0 => 0,
                libc::ECONNREFUSED | libc::EPERM | libc::ETIMEDOUT => 1,
                _ => 2,
            })
        }
    }
    let mut status = 0;
    // SAFETY: wait for only our child and store the status in a live integer.
    while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    match (libc::WIFEXITED(status), libc::WEXITSTATUS(status)) {
        (true, 0) => Ok(true),
        (true, 1) => Ok(false),
        _ => Err(io::Error::other("unprivileged PF probe failed")),
    }
}

fn verify(spec: FenceSpec, pid: u32) -> Result<FenceVerification, FenceError> {
    let address = spec.address;
    let listener = || -> Result<ListenerCheck, FenceError> {
        Ok(match observe::listener(address).map_err(os)? {
            Some(found) if found.pid == pid => ListenerCheck::Expected,
            Some(found) => ListenerCheck::Other { pid: found.pid },
            None => ListenerCheck::NotListening,
        })
    };
    let rule = Rule::for_spec(&spec);
    let confirm = || pf::Writer::lock()?.confirm(&rule);
    confirm().map_err(confirmed)?;
    let initial = listener()?;
    let mut result = FenceVerification {
        listener: initial,
        host: DirectionResult::NoListener,
        unprivileged: DirectionResult::NoListener,
    };
    if result.listener != ListenerCheck::Expected {
        return Ok(result);
    }
    result.host = host(address);
    if result.host != DirectionResult::Connected {
        return Ok(result);
    }

    let before = packets(&rule, address.is_ipv6()).map_err(os)?;
    result.unprivileged = match probe(address).map_err(os)? {
        true => DirectionResult::Connected,
        false if packets(&rule, address.is_ipv6()).map_err(os)? > before => {
            DirectionResult::Refused
        }
        false => DirectionResult::Error("no matching PF block".into()),
    };
    result.host = host(address);
    result.listener = listener()?;
    confirm().map_err(confirmed)?;
    Ok(result)
}

#[cfg(test)]
mod missing_tests {
    use super::*;

    #[test]
    fn an_absent_fence_or_disabled_pf_is_missing_not_a_failed_query() {
        for why in [
            "generation fence is not active",
            "PF is disabled",
            "PF wildcard filter hook unavailable",
            "PF loopback filtering is skipped or unavailable",
        ] {
            assert_eq!(
                confirmed(pf::Missing::error(why)),
                FenceError::Missing(why.into())
            );
        }
        assert!(matches!(
            confirmed(io::Error::other("pfctl timed out")),
            FenceError::Os { .. }
        ));
        assert!(matches!(
            confirmed(io::Error::other("PF writer is busy")),
            FenceError::Os { .. }
        ));
    }
}
#[async_trait]
impl PortFence for MacFence {
    fn plan(&self, spec: &FenceSpec) -> EffectIntent {
        EffectIntent {
            scope: EffectScope::Instance {
                instance: spec.instance.clone(),
                epoch: spec.epoch,
            },
            kind: EffectKind::MacFenceRule,
            key: Rule::for_spec(spec).key(),
            undo: Undo::EnsureAbsent,
            persistence: Persistence::UntilReboot,
        }
    }
    async fn install(&self, spec: &FenceSpec) -> Result<Observation, FenceError> {
        validate(spec)?;
        let rule = Rule::for_spec(spec);
        let key = rule.key();
        let cores = self.0.clone();
        tokio::task::spawn_blocking(move || pf::change(rule, true, &cores))
            .await
            .map_err(|e| FenceError::Probe(e.to_string()))?
            .map_err(os)?;
        Ok(observation(
            &key,
            Credential::ExclusiveContainer {
                container: pf::ANCHOR.into(),
            },
        ))
    }
    async fn verify(
        &self,
        spec: &FenceSpec,
        listener_pid: u32,
    ) -> Result<FenceVerification, FenceError> {
        validate(spec)?;
        let spec = spec.clone();
        tokio::task::spawn_blocking(move || verify(spec, listener_pid))
            .await
            .map_err(|e| FenceError::Probe(e.to_string()))?
    }
    async fn remove(&self, spec: &FenceSpec) -> Result<Reclaimed, FenceError> {
        validate(spec)?;
        let rule = Rule::for_spec(spec);
        let cores = self.0.clone();
        let changed = tokio::task::spawn_blocking(move || pf::change(rule, false, &cores))
            .await
            .map_err(|e| FenceError::Probe(e.to_string()))?
            .map_err(os)?;
        Ok(if changed {
            Reclaimed::Removed
        } else {
            Reclaimed::AlreadyAbsent
        })
    }
}
