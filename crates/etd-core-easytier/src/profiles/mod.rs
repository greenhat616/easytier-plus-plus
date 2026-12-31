//! Adapter profiles. Owned by E1.
//!
//! A profile pairs one exact kernel build with what the adapter knows about
//! it: how its configuration is written, which side effects it causes and
//! whether its deny-all management configuration has been verified. A kernel
//! that matches no profile runs lifecycle-only on a user host and is refused
//! on a privileged one.
use crate::plan::Platform;
use etd_contract::capability;
use etd_core_api::{AdapterProfile, CoreDescriptor, Privilege};

/// What this crate knows about one kernel build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    /// Stable id, `<version>-<short revision>`; persisted in `CoreRef`.
    pub id: &'static str,
    /// Kernel version as `--version` prints it (`CARGO_PKG_VERSION`).
    pub version: &'static str,
    /// Upstream commit the build comes from (full hash).
    pub revision: &'static str,
    /// Deny-all management whitelist verified by privileged tests. Until
    /// then a `DenyAll` guard cannot be planned (v7 fence step 4).
    pub deny_all_verified: bool,
}

/// Upstream `c97f36b` (2026-11-24, workspace version 2.7.1).
pub const EASYTIER_2_7_1_C97F36B: Profile = Profile {
    id: "2.7.1-c97f36b",
    version: "2.7.1",
    revision: "c97f36b8d40f3bde7a95cc9ec99fe95fe35a6ff0",
    deny_all_verified: false,
};

/// Upstream release `v2.7.1` (`0d9c52b`, 2026-11-15).
/// Its management proto, CLI and TOML schema are
/// byte-identical to `c97f36b`, so it shares that profile's planning.
pub const EASYTIER_2_7_1_0D9C52B: Profile = Profile {
    id: "2.7.1-0d9c52b",
    version: "2.7.1",
    revision: "0d9c52b169dc2112687ddefcf571cd01d383193c",
    deny_all_verified: false,
};

/// Bundled release v2.7.2, also the linked management bindings.
pub const EASYTIER_2_7_2_2D5D1C9: Profile = Profile {
    id: "2.7.2-2d5d1c9",
    version: "2.7.2",
    revision: crate::PROTOTYPE_REVISION,
    deny_all_verified: false,
};

/// Exact profiles with a non-persisting runtime patch transport. All current
/// profiles persist the complete TOML before applying a PatchConfig change.
pub const MEMORY_ONLY_PATCH_PROFILES: &[&str] = &[];

/// Every profile this adapter ships, newest last. `c97f36b` stays for the
/// source-built development kernels the existing fixtures and privileged
/// suites pin; release packaging trusts only `cores.lock` digests.
pub const ALL: &[Profile] = &[
    EASYTIER_2_7_1_C97F36B,
    EASYTIER_2_7_1_0D9C52B,
    EASYTIER_2_7_2_2D5D1C9,
];

/// Shortest revision prefix accepted as a match (git's default abbreviation).
const MIN_REVISION_PREFIX: usize = 7;

impl Profile {
    /// Exact pairing: same version, and the descriptor's revision is a
    /// prefix (at least seven hex digits) of the profile's full revision.
    pub fn matches(&self, core: &CoreDescriptor) -> bool {
        let revision = core.proto_revision.to_ascii_lowercase();
        core.version == self.version
            && revision.len() >= MIN_REVISION_PREFIX
            && revision.bytes().all(|b| b.is_ascii_hexdigit())
            && self.revision.starts_with(&revision)
    }

    pub fn adapter_profile(&self) -> AdapterProfile {
        AdapterProfile {
            id: self.id.to_owned(),
            deny_all_verified: self.deny_all_verified,
        }
    }
}

/// The profile paired with exactly this kernel, if any.
pub fn profile_for(core: &CoreDescriptor) -> Option<AdapterProfile> {
    find(core).map(|profile| profile.adapter_profile())
}

/// Profile matching a descriptor.
pub fn find(core: &CoreDescriptor) -> Option<&'static Profile> {
    ALL.iter().find(|profile| profile.matches(core))
}

/// Profile by its persisted id.
pub fn by_id(id: &str) -> Option<&'static Profile> {
    ALL.iter().find(|profile| profile.id == id)
}

// Rows verified independently of host privilege for all exact profiles.
const VERIFIED_ROWS: &[&str] = &[
    capability::CONFIG_DHCP_IPV4_CIDR,
    capability::CONFIG_DEFAULT_PROTOCOL,
    capability::CONFIG_STUN_SERVERS,
    capability::CONFIG_P2P_POLICY,
    capability::CONFIG_DISABLE_RELAY_DATA,
    capability::CONFIG_PREFER_PEER_RELAY,
    capability::CONFIG_RELAY_NETWORK_WHITELIST,
    capability::CONFIG_FOREIGN_RELAY_CONTROLS,
    capability::CONFIG_INSTANCE_RECV_BPS_LIMIT,
    capability::CONFIG_MULTI_THREAD_COUNT,
    capability::CONFIG_ENCRYPTION_ALGORITHM,
    capability::CONFIG_DISABLE_KCP_INPUT,
    capability::CONFIG_DISABLE_QUIC_INPUT,
    capability::CONFIG_UDP_FEC,
    capability::CONFIG_UDP_BROADCAST_RELAY,
    capability::CONFIG_PROXY_NETWORK_MAPPING,
    capability::CONFIG_IPV6_CIDR,
    capability::CONFIG_CONSOLE_LOG_LEVEL,
    capability::CONFIG_SECURE_MODE,
    capability::CONFIG_CREDENTIAL,
    capability::CONFIG_MANAGED_CREDENTIALS,
    capability::CONFIG_ACL,
    capability::CONFIG_VPN_PORTAL,
    capability::CONFIG_MAPPED_LISTENERS,
    capability::CONFIG_HOLE_PUNCHING_CONTROLS,
    capability::CONFIG_DISABLE_UPNP,
    capability::CONFIG_PORT_WHITELIST,
];

static SYSTEM_ROWS: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
    let mut rows = VERIFIED_ROWS.to_vec();
    rows.extend([capability::CONFIG_MANUAL_ROUTES, capability::CONFIG_DNS]);
    rows
});

const RELEASE_ROWS: &[&str] = &[
    capability::CONFIG_PORT_FORWARD_COMMENT,
    capability::CONFIG_DERP,
];

static RELEASE_USER: std::sync::LazyLock<Vec<&'static str>> =
    std::sync::LazyLock::new(|| [VERIFIED_ROWS, RELEASE_ROWS].concat());
static RELEASE_SYSTEM: std::sync::LazyLock<Vec<&'static str>> =
    std::sync::LazyLock::new(|| [SYSTEM_ROWS.as_slice(), RELEASE_ROWS].concat());

/// Known profile capabilities independent of privilege.
pub fn config_capabilities(profile: Option<&Profile>) -> &'static [&'static str] {
    if profile == Some(&EASYTIER_2_7_2_2D5D1C9) {
        &RELEASE_USER
    } else if profile.is_some_and(|profile| ALL.contains(profile)) {
        VERIFIED_ROWS
    } else {
        &[]
    }
}

pub(crate) fn config_capabilities_for_privilege(
    profile: Option<&Profile>,
    privilege: Privilege,
) -> &'static [&'static str] {
    config_capabilities_for_platform(profile, privilege, Platform::current())
}

/// [`config_capabilities_for_privilege`] for an explicit platform. Launch
/// classification uses this same table for the planned platform.
pub(crate) fn config_capabilities_for_platform(
    profile: Option<&Profile>,
    privilege: Privilege,
    _platform: Platform,
) -> &'static [&'static str] {
    let rows = config_capabilities(profile);
    if !rows.is_empty() && privilege == Privilege::System {
        if profile == Some(&EASYTIER_2_7_2_2D5D1C9) {
            &RELEASE_SYSTEM
        } else {
            &SYSTEM_ROWS
        }
    } else {
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core(version: &str, revision: &str) -> CoreDescriptor {
        CoreDescriptor {
            version: version.into(),
            proto_revision: revision.into(),
        }
    }

    #[test]
    fn pairs_exact_build_only() {
        assert_eq!(
            profile_for(&core("2.7.1", "c97f36b")).map(|p| p.id),
            Some("2.7.1-c97f36b".to_owned())
        );
        assert!(profile_for(&core("2.7.1", "C97F36B8")).is_some());
        assert!(profile_for(&core("2.7.1", "c97f36")).is_none());
        assert!(profile_for(&core("2.7.2", "c97f36b")).is_none());
        assert!(profile_for(&core("2.7.1", "0123456")).is_none());
        assert!(profile_for(&core("2.7.1", "")).is_none());
        assert_eq!(
            profile_for(&core("2.7.1", "0d9c52b1")).map(|p| p.id),
            Some("2.7.1-0d9c52b".to_owned())
        );
        assert!(profile_for(&core("2.7.0", "0d9c52b1")).is_none());
        assert!(profile_for(&core("2.7.1", "0d9c52b1~")).is_none());
    }

    #[test]
    fn bundled_release_cannot_patch_the_readonly_epoch_config() {
        let release = find(&core("2.7.2", "2d5d1c9e")).unwrap();
        assert_eq!(release.id, "2.7.2-2d5d1c9");
        assert!(!release.deny_all_verified);
        assert!(find(&core("2.7.1", "2d5d1c9e")).is_none());
        assert!(MEMORY_ONLY_PATCH_PROFILES.is_empty());
    }

    #[test]
    fn deny_all_is_unverified_until_privileged_tests_pass() {
        for revision in ["c97f36b", "0d9c52b"] {
            assert!(
                !profile_for(&core("2.7.1", revision))
                    .unwrap()
                    .deny_all_verified
            );
        }
    }

    #[test]
    fn ids_resolve() {
        for profile in ALL {
            assert_eq!(by_id(profile.id), Some(profile));
        }
        assert!(by_id("9.9.9-0000000").is_none());
    }

    #[test]
    fn platform_does_not_restrict_profile_features() {
        for platform in [Platform::Windows, Platform::Linux, Platform::MacOs] {
            for privilege in [Privilege::System, Privilege::User] {
                assert!(config_capabilities_for_platform(None, privilege, platform).is_empty());
                for profile in ALL {
                    let rows = config_capabilities_for_platform(Some(profile), privilege, platform);
                    for row in RELEASE_ROWS {
                        assert_eq!(rows.contains(row), profile == &EASYTIER_2_7_2_2D5D1C9);
                    }
                    for row in VERIFIED_ROWS {
                        assert!(rows.contains(row));
                    }
                    for row in [capability::CONFIG_DNS, capability::CONFIG_MANUAL_ROUTES] {
                        assert_eq!(rows.contains(&row), privilege == Privilege::System);
                    }
                }
            }
        }
    }
}
