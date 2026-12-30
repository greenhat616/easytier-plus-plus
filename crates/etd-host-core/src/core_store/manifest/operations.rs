//! Operation rows shared by catalog, selected and running profiles.
use etd_contract::{
    HostMode, capability,
    v1::{CoreEntry, CoreSupport},
};

pub(crate) const ROWS: &[&str] = &[
    capability::QUERY_NODES,
    capability::QUERY_ROUTES,
    capability::QUERY_TRAFFIC,
    capability::QUERY_LOCAL_NODE,
    capability::QUERY_CONNECTIONS,
    capability::QUERY_PROXY_SESSIONS,
    capability::QUERY_ACL_HITS,
    capability::QUERY_PORTAL_DEVICES,
    capability::EVENTS_KERNEL,
];
/// In-memory portable configuration is available on every host form with a
/// verified adapter profile, independently of the runtime-operation proof.
pub(crate) const TOML_ROWS: &[&str] = &[
    capability::TOML_IMPORT,
    capability::TOML_COMMIT,
    capability::TOML_EXPORT,
];
pub(crate) const PORTAL_ROWS: &[&str] = &[
    capability::PORTAL_CLAIM_CLIENT,
    capability::PORTAL_REGENERATE_KEY,
];
pub(crate) fn eligible(mode: HostMode, entry: &CoreEntry) -> bool {
    matches!(
        mode,
        HostMode::Service | HostMode::User | HostMode::ElevatedSession
    ) && entry.support() == CoreSupport::Profiled
}

pub(crate) fn for_entry(mode: HostMode, mut entry: CoreEntry) -> CoreEntry {
    if eligible(mode, &entry) {
        entry
            .operation_capabilities
            .extend(TOML_ROWS.iter().chain(ROWS).map(|s| (*s).to_owned()));
        if entry
            .config_capabilities
            .iter()
            .any(|row| row == capability::CONFIG_VPN_PORTAL)
        {
            entry
                .operation_capabilities
                .extend(PORTAL_ROWS.iter().map(|s| (*s).to_owned()));
        }
    }
    entry
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn operations_follow_profile_on_every_host_form() {
        for mode in [
            HostMode::Service,
            HostMode::ElevatedSession,
            HostMode::User,
            HostMode::Unspecified,
        ] {
            for support in [
                CoreSupport::Profiled,
                CoreSupport::LifecycleOnly,
                CoreSupport::Rejected,
            ] {
                let entry = for_entry(
                    mode,
                    CoreEntry {
                        support: support as i32,
                        config_capabilities: vec![capability::CONFIG_VPN_PORTAL.into()],
                        ..Default::default()
                    },
                );
                if support == CoreSupport::Profiled && mode != HostMode::Unspecified {
                    assert_eq!(
                        entry.operation_capabilities,
                        [TOML_ROWS, ROWS, PORTAL_ROWS].concat()
                    );
                } else {
                    assert!(entry.operation_capabilities.is_empty());
                }
            }
        }
    }
}
