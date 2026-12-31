//! Read local and policy NRPT entries without starting a command interpreter.
use super::{
    WinError,
    registry::{Key, utf16},
};
use ::windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_READ};
use std::{
    io,
    net::{Ipv4Addr, TcpListener, UdpSocket},
};

pub enum DnsPreflight {
    Clear,
    NrptConflict,
    PortReserved,
}

fn overlaps(namespace: &str, domains: &[String]) -> bool {
    let name = namespace.trim_matches('.').to_ascii_lowercase();
    domains.iter().any(|domain| {
        let domain = domain.trim_matches('.').to_ascii_lowercase();
        name == domain
            || name
                .strip_suffix(&domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

// Get-DnsClientNrptPolicy may include empty slots and duplicate addresses.
// DirectAccess and DNSSEC enforcement remain upstream effective-policy checks.
fn other_servers(servers: &str) -> bool {
    servers
        .split([';', '\0'])
        .map(str::trim)
        .any(|s| !s.is_empty() && s != "100.100.100.101")
}

fn conflict(names: &[String]) -> Result<bool, WinError> {
    for path in [
        r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient\DnsPolicyConfig",
        r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig",
    ] {
        let Some(root) = Key::open(HKEY_LOCAL_MACHINE, path, KEY_READ)? else {
            continue;
        };
        for id in root.children()? {
            let Some(rule) = Key::open(root.0, &id, KEY_READ)? else {
                continue;
            };
            let Some(value) = rule.read("Name")? else {
                continue;
            };
            if String::from_utf16_lossy(&utf16(&value)?)
                .split('\0')
                .any(|name| overlaps(name, names))
            {
                let Some(servers) = rule.read("GenericDNSServers")? else {
                    continue;
                };
                if other_servers(&String::from_utf16_lossy(&utf16(&servers)?)) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

pub async fn preflight(names: &[String]) -> io::Result<DnsPreflight> {
    let names = names.to_vec();
    tokio::task::spawn_blocking(move || {
        let address = (Ipv4Addr::LOCALHOST, 49813);
        for result in [
            TcpListener::bind(address).map(drop),
            UdpSocket::bind(address).map(drop),
        ] {
            match result {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::AddrInUse
                    ) =>
                {
                    return Ok(DnsPreflight::PortReserved);
                }
                other => other?,
            }
        }
        match conflict(&names) {
            Ok(true) => Ok(DnsPreflight::NrptConflict),
            Ok(false) => Ok(DnsPreflight::Clear),
            Err(_) => Err(io::Error::other("NRPT unavailable")),
        }
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_and_duplicate_targets_do_not_conflict() {
        for value in [
            "",
            "\0",
            "\x00100.100.100.101\0",
            "100.100.100.101;100.100.100.101",
        ] {
            assert!(!other_servers(value));
        }
        assert!(other_servers("100.100.100.101;192.0.2.53"));
    }

    #[test]
    fn only_domains_and_descendants_overlap() {
        let names = ["example.test".into()];
        assert!(overlaps(".EXAMPLE.test.", &names));
        assert!(overlaps("example.test", &names));
        assert!(overlaps(".sub.example.test", &names));
        assert!(overlaps("a.example.test", &names));
        assert!(!overlaps("badexample.test", &names));
    }
}
