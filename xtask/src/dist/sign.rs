//! The signing step (topic#159, doc#82). `none` leaves everything unsigned.
//! `signtool` signs with the certificate whose SHA-1 thumbprint is in
//! `ETD_SIGN_THUMBPRINT`, found in the current user's certificate store
//! (SimplySign Desktop puts it there once signed in):
//!
//! 1. before packaging, every PE file of the payload without a valid
//!    signature, unless `cores.lock` pins it by checksum only (signing it
//!    would break its pin, so that stops the build);
//! 2. after packaging, the package itself.
//!
//! Every signature is SHA-256 with an RFC 3161 timestamp, and is verified
//! with `signtool verify /pa /tw` right after it is made.

use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum SignHook {
    /// Leave the payload and the package unsigned.
    None,
    /// Sign with signtool and the certificate named by ETD_SIGN_THUMBPRINT.
    Signtool,
    /// Sign and notarize at macOS package creation using Keychain identities.
    DeveloperId,
}

const THUMBPRINT: &str = "ETD_SIGN_THUMBPRINT";
const TIMESTAMP: &str = "http://time.certum.pl";

/// What happens to one payload file.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    /// It already carries a valid signature.
    Keep,
    Sign,
}

/// Decide for each payload PE file, given by its path relative to the
/// payload with `/` separators and whether it already verifies. `pinned`
/// holds the files `cores.lock` pins by checksum only.
pub(super) fn plan(
    files: &[(String, bool)],
    pinned: &BTreeSet<String>,
) -> Result<Vec<(String, Action)>> {
    files
        .iter()
        .map(|(file, valid)| {
            if *valid {
                Ok((file.clone(), Action::Keep))
            } else if pinned.contains(file) {
                bail!(
                    "{file} has no valid signature but cores.lock pins it by checksum: signing it \
                     would break the pin (pin it with check_sign instead)"
                )
            } else {
                Ok((file.clone(), Action::Sign))
            }
        })
        .collect()
}

/// Every .exe, .dll and .sys under `dir`, relative, with `/` separators.
fn pe_files(dir: &Path) -> Result<Vec<String>> {
    fn walk(root: &Path, dir: &Path, found: &mut Vec<String>) -> Result<()> {
        for entry in fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                walk(root, &path, found)?;
                continue;
            }
            let pe = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ["exe", "dll", "sys"].contains(&ext.to_ascii_lowercase().as_str())
                });
            if pe {
                let relative = path
                    .strip_prefix(root)?
                    .to_str()
                    .context("non-UTF-8 path")?;
                found.push(relative.replace('\\', "/"));
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    walk(dir, dir, &mut found)?;
    found.sort();
    Ok(found)
}

/// The newest signtool of the Windows SDK.
fn signtool() -> Result<PathBuf> {
    let kits = std::env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .context("ProgramFiles(x86) is not set")?
        .join("Windows Kits/10/bin");
    let mut found: Vec<PathBuf> = fs::read_dir(&kits)
        .with_context(|| format!("no Windows SDK in {}", kits.display()))?
        .filter_map(|entry| Some(entry.ok()?.path().join("x64/signtool.exe")))
        .filter(|path| path.is_file())
        .collect();
    found.sort();
    found.pop().context("no signtool.exe in the Windows SDK")
}

fn command(tool: &Path, args: &[&str], file: &Path) -> Command {
    let mut command = Command::new(tool);
    command.args(args).arg(file);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
    command
}

fn verifies(tool: &Path, file: &Path) -> Result<bool> {
    let output = command(tool, &["verify", "/pa", "/q"], file)
        .output()
        .context("cannot run signtool")?;
    Ok(output.status.success())
}

fn sign(tool: &Path, thumbprint: &str, file: &Path) -> Result<()> {
    let args = [
        "sign", "/sha1", thumbprint, "/fd", "sha256", "/tr", TIMESTAMP, "/td", "sha256",
    ];
    let status = command(tool, &args, file)
        .status()
        .context("cannot run signtool")?;
    ensure!(
        status.success(),
        "signtool sign {} failed ({status})",
        file.display()
    );
    let status = command(tool, &["verify", "/pa", "/all", "/tw", "/v"], file)
        .status()
        .context("cannot run signtool")?;
    ensure!(
        status.success(),
        "signtool verify {} failed ({status})",
        file.display()
    );
    println!("signed {}", file.display());
    Ok(())
}

fn thumbprint() -> Result<String> {
    let value = std::env::var(THUMBPRINT).with_context(|| format!("{THUMBPRINT} is not set"))?;
    ensure!(
        value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "{THUMBPRINT} is not a SHA-1 thumbprint"
    );
    Ok(value)
}

/// Step 1: sign the payload's unsigned PE files. Returns the files signed.
pub(super) fn payload(
    hook: SignHook,
    dir: &Path,
    pinned: &BTreeSet<String>,
) -> Result<Vec<PathBuf>> {
    if hook == SignHook::None {
        return Ok(Vec::new());
    }
    ensure!(cfg!(windows), "--sign-hook signtool needs Windows");
    let (tool, thumbprint) = (signtool()?, thumbprint()?);
    let mut files = Vec::new();
    for file in pe_files(dir)? {
        let valid = verifies(&tool, &dir.join(&file))?;
        files.push((file, valid));
    }
    let mut signed = Vec::new();
    for (file, action) in plan(&files, pinned)? {
        match action {
            Action::Keep => println!("kept {file}: already validly signed"),
            Action::Sign => {
                let path = dir.join(&file);
                sign(&tool, &thumbprint, &path)?;
                signed.push(path);
            }
        }
    }
    Ok(signed)
}

/// Step 2: sign a built package.
pub(super) fn run(hook: SignHook, package: &Path) -> Result<()> {
    match hook {
        SignHook::None => {
            println!("{}: left unsigned (--sign-hook none)", package.display());
            Ok(())
        }
        SignHook::DeveloperId => Ok(()), // productbuild already signed and stapled it.
        SignHook::Signtool => sign(&signtool()?, &thumbprint()?, package),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, bool)]) -> Vec<(String, bool)> {
        list.iter()
            .map(|(name, valid)| ((*name).into(), *valid))
            .collect()
    }

    #[test]
    fn signs_what_is_unsigned_and_keeps_vendor_signatures() {
        let pinned = BTreeSet::from(["cores/2.7.1/wintun.dll".to_owned()]);
        let plan = plan(
            &files(&[
                ("edpp-host.exe", false),
                ("cores/2.7.1/easytier-core.exe", false),
                ("cores/2.7.1/wintun.dll", true),
            ]),
            &pinned,
        )
        .unwrap();
        assert_eq!(
            plan,
            [
                ("edpp-host.exe".into(), Action::Sign),
                ("cores/2.7.1/easytier-core.exe".into(), Action::Sign),
                ("cores/2.7.1/wintun.dll".into(), Action::Keep),
            ]
        );
    }

    #[test]
    fn an_unsigned_checksum_pinned_file_stops_the_build() {
        let pinned = BTreeSet::from(["cores/2.7.1/wintun.dll".to_owned()]);
        let error = plan(&files(&[("cores/2.7.1/wintun.dll", false)]), &pinned).unwrap_err();
        assert!(error.to_string().contains("would break the pin"), "{error}");
    }

    #[test]
    fn finds_every_pe_file_in_the_payload() {
        let dir = tempfile::tempdir().unwrap();
        let cores = dir.path().join("cores/2.7.1");
        fs::create_dir_all(&cores).unwrap();
        for file in [
            "edpp-ui.exe",
            "readme.md",
            "cores/2.7.1/A.DLL",
            "cores/2.7.1/x.sys",
        ] {
            fs::write(dir.path().join(file), b"").unwrap();
        }
        assert_eq!(
            pe_files(dir.path()).unwrap(),
            ["cores/2.7.1/A.DLL", "cores/2.7.1/x.sys", "edpp-ui.exe"]
        );
    }
}
