//! DERP validation runs against the effective spec after secret retention.
use etd_contract::{NetworkSpec, v1::secure_mode::KeySource};
use etd_core_api::CoreError;

/// Check the trimmed network name against the DERP restrictions.
fn valid_name(value: &str) -> bool {
    let name = value.trim();
    (3..=64).contains(&name.chars().count())
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "default" | "easytier" | "mesh" | "network" | "test" | "vpn"
        )
}

/// Count bytes before trimming and classify Unicode characters as the kernel does.
fn valid_password(value: &str) -> bool {
    if value.len() < 16 || value.trim().is_empty() {
        return false;
    }
    let mut kinds = 0_u8;
    for c in value.chars() {
        kinds |= if c.is_lowercase() {
            1
        } else if c.is_uppercase() {
            2
        } else if c.is_numeric() {
            4
        } else {
            8
        };
    }
    kinds.count_ones() >= 2
}

/// Canonical peer address for comparisons and map imports.
pub(super) fn endpoint(value: &str) -> Option<String> {
    let (scheme, rest) = value.split_once("://")?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if !scheme.eq_ignore_ascii_case("derp")
        || authority.is_empty()
        || authority.ends_with(':')
        || authority.contains(['@', '?', '#', '/', '\\', '%'])
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    let host = url::Host::parse(url.host_str()?).ok()?;
    let port = url.port().unwrap_or(443);
    (port != 0).then(|| format!("derp://{host}:{port}"))
}

pub(super) fn validate(spec: &NetworkSpec) -> Result<(), CoreError> {
    let reason = if !valid_name(&spec.network_name) {
        "requires a distinctive network name of 3 to 64 characters"
    } else if !matches!(
        spec.secure_mode
            .as_ref()
            .and_then(|mode| mode.key_source.as_ref()),
        Some(KeySource::OwnKeys(_))
    ) || spec
        .managed_credentials
        .as_ref()
        .is_some_and(|list| !list.values.is_empty())
    {
        "requires secure mode with own keys and no credentials"
    } else if !spec.network_secret.as_deref().is_some_and(valid_password) {
        "requires a network password of at least 16 UTF-8 bytes and two character classes"
    } else {
        return Ok(());
    };
    Err(CoreError::InvalidSpec(format!("DERP {reason}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::spec::Endpoint;
    #[test]
    fn derp_is_peer_only_and_does_not_reflect_bad_values() {
        for uri in ["derp://example.org", "derp://[::1]:443/", "DERP://host:99"] {
            assert!(Endpoint::parse("peers", uri, false).is_ok());
            assert!(Endpoint::parse("listeners", uri, true).is_err());
        }
        for rest in [
            "",
            ":443",
            "user@host",
            "host:0",
            "host:",
            "host?q",
            "host#id",
            "host/path",
            "host/..",
            "host:65536",
        ] {
            let uri = format!("derp://{rest}");
            let err = Endpoint::parse("peers", &uri, false).unwrap_err();
            assert!(!err.to_string().contains(&uri));
        }
    }
    #[test]
    fn derp_identity_requires_own_keys_and_counts_bytes() {
        assert!(!valid_name(" MeSH "));
        assert!(valid_name(" 网络名 "));
        assert!(!valid_name(&"a".repeat(65)));
        assert!(!valid_password(&"a".repeat(17)));
        assert!(!valid_password(&format!("{}1", "é".repeat(7))));
        let mut spec = NetworkSpec {
            network_name: "private-room".into(),
            network_secret: Some(format!("{}É", "é".repeat(7))),
            ..Default::default()
        };
        assert!(validate(&spec).is_err());
        spec.secure_mode = Some(etd_contract::v1::SecureMode {
            key_source: Some(KeySource::OwnKeys(Default::default())),
        });
        assert!(validate(&spec).is_ok());
        spec.managed_credentials = Some(etd_contract::v1::ManagedCredentials {
            values: vec![Default::default()],
        });
        assert!(validate(&spec).is_err());
    }
}
