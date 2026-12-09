use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Bundle<'a> {
    pub exe: Option<&'a str>,
    pub files: BTreeMap<&'a str, &'a str>,
    /// `check_sign` rows: file name to the Authenticode SHA-256 of its
    /// upstream copy (topic#159, doc#82).
    pub signed: BTreeMap<&'a str, &'a str>,
}

/// The signer every `check_sign` file of a target must carry.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Signer<'a> {
    /// SHA-256 of the signing certificate's DER subject.
    pub subject: &'a str,
    /// SHA-256 of the issuing CA's DER SubjectPublicKeyInfo.
    pub ca_spki: &'a str,
}

pub type Signers<'a> = BTreeMap<&'a str, Signer<'a>>;

pub fn supported_target(target: &str) -> bool {
    matches!(
        target,
        "x86_64-pc-windows-msvc"
            | "aarch64-pc-windows-msvc"
            | "x86_64-unknown-linux-gnu"
            | "aarch64-unknown-linux-gnu"
            | "x86_64-apple-darwin"
            | "aarch64-apple-darwin"
    )
}

pub type LockTable<'a> = BTreeMap<(&'a str, &'a str), Bundle<'a>>;

pub fn parse(input: &str) -> Result<LockTable<'_>, String> {
    parse_all(input).map(|(table, _)| table)
}

/// The `signer <target> <subject-sha256> <ca-spki-sha256>` rows, by target.
pub fn signers(input: &str) -> Result<Signers<'_>, String> {
    parse_all(input).map(|(_, signers)| signers)
}

fn is_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The kernel executable's file name for `target`.
fn executable(target: &str) -> &'static str {
    if target.contains("-windows-") {
        "easytier-core.exe"
    } else {
        "easytier-core"
    }
}

enum Row<'a> {
    Executable,
    Companion(&'a str),
    CheckSign(&'a str),
}

fn parse_all(input: &str) -> Result<(LockTable<'_>, Signers<'_>), String> {
    let mut table = BTreeMap::<_, Bundle<'_>>::new();
    let mut signers = Signers::new();
    for (index, line) in input.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<_> = line.split_whitespace().collect();
        let fail = |why: &str| format!("cores.lock line {}: {why}", index + 1);
        if let ["signer", target, subject, ca_spki] = fields.as_slice() {
            if !supported_target(target) || !target.contains("-windows-") {
                return Err(fail("signers are pinned for Windows targets only"));
            }
            if !is_hash(subject) || !is_hash(ca_spki) {
                return Err(fail("invalid signer hash"));
            }
            let signer = Signer { subject, ca_spki };
            if signers.insert(*target, signer).is_some() {
                return Err(fail("duplicate signer row"));
            }
            continue;
        }
        let (target, version, row, hash) = match fields.as_slice() {
            [target, version, hash] => (*target, *version, Row::Executable, *hash),
            [target, version, file, hash] => {
                let row = if let Some(name) = file.strip_prefix("file:") {
                    if !valid_name(name) {
                        return Err(fail("invalid companion name"));
                    }
                    Row::Companion(name)
                } else if let Some(name) = file.strip_prefix("check_sign:") {
                    if name != executable(target) && !valid_name(name) {
                        return Err(fail("invalid check_sign name"));
                    }
                    if !target.contains("-windows-") {
                        return Err(fail("check_sign is for Windows targets only"));
                    }
                    Row::CheckSign(name)
                } else {
                    return Err(fail("expected file:<name> or check_sign:<name>"));
                };
                (*target, *version, row, *hash)
            }
            _ => return Err(fail("expected target version [file:<name>] sha256")),
        };
        if !supported_target(target) {
            return Err(fail("unsupported core target"));
        }
        if version == "."
            || version == ".."
            || version.ends_with('.')
            || reserved_device_name(version)
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(fail("invalid core version"));
        }
        if !is_hash(hash) {
            return Err(fail("invalid core hash"));
        }
        let bundle = table.entry((target, version)).or_default();
        match row {
            Row::Companion(name) => {
                if bundle
                    .files
                    .keys()
                    .any(|other| other.eq_ignore_ascii_case(name))
                {
                    return Err(fail("duplicate companion name"));
                }
                bundle.files.insert(name, hash);
            }
            Row::CheckSign(name) => {
                if bundle.signed.insert(name, hash).is_some() {
                    return Err(fail("duplicate check_sign row"));
                }
            }
            Row::Executable => {
                if bundle.exe.replace(hash).is_some() {
                    return Err(fail("duplicate executable row"));
                }
            }
        }
    }
    // A check_sign row adds a second pin to a file that already has its
    // checksum row, and needs its target's signer.
    for (&(target, version), bundle) in &table {
        for name in bundle.signed.keys() {
            if *name != executable(target) && !bundle.files.contains_key(name) {
                return Err(format!(
                    "cores.lock: check_sign:{name} for {target} {version} has no checksum row"
                ));
            }
            if !signers.contains_key(target) {
                return Err(format!(
                    "cores.lock: check_sign rows for {target} need a signer row"
                ));
            }
        }
    }
    let mut hashes = BTreeSet::new();
    for (&(target, version), bundle) in &table {
        let hash = bundle
            .exe
            .ok_or_else(|| format!("cores.lock: missing executable row for {target} {version}"))?;
        if !hashes.insert((target, hash)) {
            return Err(format!(
                "cores.lock: duplicate executable hash for {target}"
            ));
        }
    }
    Ok((table, signers))
}

// A portable subset of ordinary filenames; Windows aliasing and device
// names must not allow a companion to overwrite another bundle member.
fn valid_name(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains("..")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        || ["easytier-core", "easytier-core.exe"]
            .iter()
            .any(|exe| exe.eq_ignore_ascii_case(name))
    {
        return false;
    }
    !reserved_device_name(name)
}

fn reserved_device_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}
