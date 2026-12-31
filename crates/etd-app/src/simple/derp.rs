//! Client-side checks for DERP peers. The host checks the merged identity again.
/// Check the trimmed network name against the DERP restrictions.
pub fn valid_name(value: &str) -> bool {
    let name = value.trim();
    (3..=64).contains(&name.chars().count())
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            "default" | "easytier" | "mesh" | "network" | "test" | "vpn"
        )
}

/// Count bytes before trimming and classify Unicode characters as the kernel does.
pub fn valid_password(value: &str) -> bool {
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
pub fn endpoint(value: &str) -> Option<String> {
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

/// Recognize a peer before its authority is complete.
pub fn is_derp(uri: &str) -> bool {
    uri.trim_start()
        .split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("derp"))
}
