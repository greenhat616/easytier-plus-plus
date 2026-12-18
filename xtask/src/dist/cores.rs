//! The kernel bundle a package carries, checked against `cores.lock`.

use super::pkcs7;
use crate::fetch_cores::{LOCK, sha256};
use crate::{authenticode, core_lock};
use anyhow::{Context, Result, anyhow, ensure};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Check that `dir` holds exactly the `triple` `version` bundle of `lock`:
/// the executable and every companion, with their digests, and nothing
/// else. A `check_sign` file may instead be the same content signed: its
/// Authenticode digest must equal the pin, its signature block be well
/// formed and carry the pinned issuing CA beside the signing certificate,
/// so an offline PC can build the chain (`signtool verify` checks the
/// signature itself in CI). Returns the file names, the executable first.
pub(super) fn verify(
    lock: &str,
    triple: &str,
    version: &str,
    executable: &str,
    dir: &Path,
) -> Result<Vec<String>> {
    let table = core_lock::parse(lock).map_err(anyhow::Error::msg)?;
    let signers = core_lock::signers(lock).map_err(anyhow::Error::msg)?;
    let row = table.get(&(triple, version)).with_context(|| {
        format!(
            "{LOCK} has no {triple} {version} rows; run `cargo xtask fetch-cores --update-lock`"
        )
    })?;
    let pinned = row
        .exe
        .with_context(|| format!("{LOCK} has no {triple} {version} executable row"))?;

    let mut found = BTreeMap::new();
    for entry in fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|name| anyhow!("{}: non-UTF-8 file name {name:?}", dir.display()))?;
        ensure!(
            entry.file_type()?.is_file(),
            "{}: {name} is not a regular file",
            dir.display()
        );
        found.insert(name, fs::read(entry.path())?);
    }

    let matches = |name: &str, bytes: &[u8], pinned: &str| -> Result<()> {
        let actual = sha256(bytes);
        if actual == pinned {
            return Ok(());
        }
        let Some(pin) = row.signed.get(name) else {
            anyhow::bail!("{name}: SHA-256 {actual} differs from {LOCK} ({pinned})");
        };
        let image = authenticode::read(&mut std::io::Cursor::new(bytes))
            .map_err(|error| anyhow!("{name}: {error}"))?;
        let digest: String = image.digest.iter().map(|b| format!("{b:02x}")).collect();
        ensure!(
            image.signed && digest == *pin,
            "{name}: neither the upstream file ({pinned}) nor its signed copy (Authenticode {pin});              SHA-256 {actual}, Authenticode {digest}"
        );
        let signer = signers
            .get(triple)
            .with_context(|| format!("{LOCK} has no signer row for {triple}"))?;
        let spkis = pkcs7::certificate_spkis(&image.pkcs7)
            .with_context(|| format!("{name}: unreadable signature"))?;
        ensure!(
            spkis.len() >= 2 && spkis.iter().any(|spki| spki == signer.ca_spki),
            "{name}: the signature does not carry the pinned issuing CA ({}) beside the              signing certificate; an offline PC could not build its chain",
            signer.ca_spki
        );
        Ok(())
    };
    let exe = found
        .remove(executable)
        .with_context(|| format!("{}: no {executable}", dir.display()))?;
    matches(executable, &exe, pinned)?;
    for (name, digest) in &row.files {
        let actual = found
            .get(*name)
            .with_context(|| format!("{}: no {name}, listed in {LOCK}", dir.display()))?;
        matches(name, actual, digest)?;
    }
    if let Some(extra) = found
        .keys()
        .find(|name| !row.files.contains_key(name.as_str()))
    {
        anyhow::bail!("{}: {extra} is not listed in {LOCK}", dir.display());
    }
    let mut names = vec![executable.to_owned()];
    names.extend(found.into_keys());
    Ok(names)
}

/// The kernel bundle files `lock` pins for `triple` `version` by checksum
/// only (no `check_sign` row), as payload paths `cores/<sha256>/<name>`:
/// the files a signing step must not touch.
pub(super) fn checksum_only(
    lock: &str,
    triple: &str,
    version: &str,
    executable: &str,
) -> Result<BTreeSet<String>> {
    let table = core_lock::parse(lock).map_err(anyhow::Error::msg)?;
    let row = table
        .get(&(triple, version))
        .with_context(|| format!("{LOCK} has no {triple} {version} rows"))?;
    let hash = row.exe.context("missing kernel executable SHA-256")?;
    Ok(std::iter::once(executable)
        .chain(row.files.keys().copied())
        .filter(|name| !row.signed.contains_key(name))
        .map(|name| format!("cores/{hash}/{name}"))
        .collect())
}

/// The SHA-256 digests `lock` pins for `triple` `version`, with the
/// executable's upstream digest first.
pub(super) fn digests(lock: &str, triple: &str, version: &str) -> Result<Vec<String>> {
    let table = core_lock::parse(lock).map_err(anyhow::Error::msg)?;
    let row = table
        .get(&(triple, version))
        .with_context(|| format!("{LOCK} has no {triple} {version} rows"))?;
    let mut digests: Vec<String> = row.exe.iter().map(|digest| (*digest).to_owned()).collect();
    digests.extend(row.files.values().map(|digest| (*digest).to_owned()));
    Ok(digests)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRIPLE: &str = "x86_64-pc-windows-msvc";
    type Files<'a> = &'a [(&'a str, &'a [u8])];

    fn lock(core: &[u8], dll: &[u8]) -> String {
        format!(
            "{TRIPLE} 2.7.1 {}\n{TRIPLE} 2.7.1 file:wintun.dll {}\n",
            sha256(core),
            sha256(dll)
        )
    }

    fn bundle(files: &[(&str, &[u8])]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in files {
            fs::write(dir.path().join(name), bytes).unwrap();
        }
        dir
    }

    fn check(lock: &str, dir: &tempfile::TempDir) -> Result<Vec<String>> {
        verify(lock, TRIPLE, "2.7.1", "easytier-core.exe", dir.path())
    }

    #[test]
    fn a_bundle_matching_the_lock_is_accepted_executable_first() {
        let dir = bundle(&[("wintun.dll", b"tun"), ("easytier-core.exe", b"core")]);
        assert_eq!(
            check(&lock(b"core", b"tun"), &dir).unwrap(),
            ["easytier-core.exe", "wintun.dll"]
        );
    }

    #[test]
    fn a_missing_extra_or_changed_file_is_refused() {
        let table = lock(b"core", b"tun");
        let cases: [(Files, &str); 4] = [
            (&[("easytier-core.exe", b"core")], "no wintun.dll"),
            (&[("wintun.dll", b"tun")], "no easytier-core.exe"),
            (
                &[
                    ("easytier-core.exe", b"core"),
                    ("wintun.dll", b"tun"),
                    ("extra.dll", b"x"),
                ],
                "extra.dll is not listed",
            ),
            (
                &[("easytier-core.exe", b"core"), ("wintun.dll", b"other")],
                "wintun.dll: SHA-256",
            ),
        ];
        for (files, expected) in cases {
            let error = check(&table, &bundle(files)).unwrap_err();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
        let changed = bundle(&[("easytier-core.exe", b"patched"), ("wintun.dll", b"tun")]);
        let error = check(&table, &changed).unwrap_err();
        assert!(
            format!("{error:#}").contains("easytier-core.exe: SHA-256"),
            "{error:#}"
        );
    }

    #[test]
    fn a_signed_copy_passes_only_for_check_sign_files_with_the_pinned_content() {
        use super::pkcs7::fixture;
        use crate::authenticode::test_pe;
        let upstream = test_pe::unsigned(b"upstream kernel");
        let pin = authenticode::read(&mut std::io::Cursor::new(&upstream))
            .unwrap()
            .digest;
        let pin: String = pin.iter().map(|b| format!("{b:02x}")).collect();
        let (leaf, ca) = (fixture::spki(1), fixture::spki(2));
        let table = format!(
            "{}{TRIPLE} 2.7.1 check_sign:easytier-core.exe {pin}\nsigner {TRIPLE} {} {}\n",
            lock(&upstream, b"tun"),
            "1".repeat(64),
            sha256(&ca),
        );
        let signed = |file: &[u8], certificates: &[Vec<u8>]| {
            let signed = test_pe::signed(file.to_vec(), &fixture::signed_data(certificates));
            bundle(&[("easytier-core.exe", &signed[..]), ("wintun.dll", b"tun")])
        };
        let error = |dir| format!("{:#}", check(&table, &dir).unwrap_err());

        let dir = signed(&upstream, &[leaf.clone(), ca.clone()]);
        check(&table, &dir).unwrap();
        // Without the check_sign row, the signed copy is just a changed file.
        let refused = check(&lock(&upstream, b"tun"), &dir).unwrap_err();
        assert!(format!("{refused:#}").contains("SHA-256"), "{refused:#}");
        // Other content, signed the same way.
        let other = test_pe::unsigned(b"another program");
        assert!(error(signed(&other, &[leaf.clone(), ca.clone()])).contains("signed copy"));
        // The issuing CA must travel in the signature.
        for certificates in [
            vec![leaf.clone()],
            vec![leaf.clone(), fixture::spki(3)],
            vec![ca],
        ] {
            let message = error(signed(&upstream, &certificates));
            assert!(message.contains("pinned issuing CA"), "{message}");
        }
        let garbage = test_pe::signed(upstream.clone(), &test_pe::sequence(90));
        let dir = bundle(&[("easytier-core.exe", &garbage[..]), ("wintun.dll", b"tun")]);
        assert!(error(dir).contains("unreadable signature"));
    }

    #[test]
    fn checksum_only_files_are_those_without_check_sign() {
        let table = format!(
            "{}{TRIPLE} 2.7.1 check_sign:easytier-core.exe {}\nsigner {TRIPLE} {} {}\n",
            lock(b"core", b"tun"),
            "e".repeat(64),
            "1".repeat(64),
            "2".repeat(64)
        );
        let pinned = checksum_only(&table, TRIPLE, "2.7.1", "easytier-core.exe").unwrap();
        assert_eq!(
            pinned,
            BTreeSet::from([format!("cores/{}/wintun.dll", sha256(b"core"))])
        );
        let all =
            checksum_only(&lock(b"core", b"tun"), TRIPLE, "2.7.1", "easytier-core.exe").unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn a_target_or_version_without_rows_is_refused() {
        let dir = bundle(&[("easytier-core.exe", b"core")]);
        let error = verify(
            &lock(b"core", b"tun"),
            TRIPLE,
            "2.7.2",
            "easytier-core.exe",
            dir.path(),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("has no"), "{error:#}");
    }
}
