//! `cargo xtask dist`: stage a release payload and build its installer.
//!
//! 1. The release binaries and the kernel bundle (`cargo xtask fetch-cores`
//!    output) are copied into a fresh payload directory, laid out as the
//!    package installs it: `etd-ui`, `etd-host` and `etd-ctl` beside
//!    `cores/<upstream-sha256>/`.
//! 2. The staged bundle is checked file by file against
//!    `crates/etd-host/cores.lock`: a missing, extra or different file stops
//!    the build, so only the payload that was checked is packaged.
//! 3. The platform packager renders its package definition from
//!    `packaging/<platform>/` and, unless `--dry-run`, runs its tool.
//! 4. The sign hook runs over the package; v1 ships unsigned (issue #2).
//!
//! A packager is one module (`windows`, `linux`, `macos`) with a
//! `package(root, &Payload, dry_run)` function returning what it built.

mod cores;
mod linux;
mod macos;
mod pkcs7;
mod sign;
mod windows;

use crate::fetch_cores::{self, LOCK, PIN};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The binaries every package installs, without the platform suffix.
pub(crate) const BINARIES: [&str; 3] = ["edpp-ui", "edpp-host", "edpp-ctl"];

#[derive(clap::Args, Debug)]
pub struct Args {
    /// Target triple to package; `host` is this machine's.
    #[arg(long, default_value = "host")]
    target: String,
    /// Directory holding the built etd-ui, etd-host and etd-ctl.
    /// Default: <target dir>/<triple>/release, else <target dir>/release.
    #[arg(long, value_name = "DIR")]
    bin_dir: Option<PathBuf>,
    /// Kernel bundle directory (`cargo xtask fetch-cores` output).
    /// Default: <target dir>/etd-cores/<triple>/<kernel version>.
    #[arg(long, value_name = "DIR")]
    cores: Option<PathBuf>,
    /// Output root; the payload and package go to <OUT>/<triple>/.
    /// Default: <target dir>/dist.
    #[arg(long, value_name = "OUT")]
    out: Option<PathBuf>,
    /// Package version, <major>.<minor>.<patch>[-beta.N|-rc.N] with N in
    /// 1..=99. Default: the workspace's.
    #[arg(long, value_name = "VERSION")]
    package_version: Option<String>,
    /// Stage, verify and render the package definition; skip the packaging
    /// tool.
    #[arg(long)]
    dry_run: bool,
    /// Wrap the final Windows MSI in the independently built Setup stub.
    #[arg(long)]
    with_setup: bool,
    /// Signing: `signtool` signs the payload's unsigned files, then the
    /// package (Windows; ETD_SIGN_THUMBPRINT names the certificate).
    /// On macOS, developer-id signs and notarizes during PKG creation.
    #[arg(long, value_enum, default_value = "none")]
    sign_hook: sign::SignHook,
    /// Package a test build: an etd-host built with ci-test-fixtures and a
    /// console-subsystem (debug) etd-ui. Only CI test packages use this.
    #[arg(long)]
    allow_test_fixtures: bool,
}

/// etd-sysfx-os's `CI_TEST_FIXTURES_MARKER`: in every binary built with the
/// ci-test-fixtures feature and in no other.
const TEST_FIXTURE_MARKER: &[u8] = b"ETD-CI-TEST-FIXTURES-BUILD";

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// The staged etd-host must be a release build of this tree: no test
/// fixtures (unless allowed) and the kernel digests of this `cores.lock`
/// embedded, so the package's kernels are the ones it will accept.
fn check_host(host: &[u8], digests: &[String], allow_test_fixtures: bool) -> Result<()> {
    ensure!(
        allow_test_fixtures || !contains(host, TEST_FIXTURE_MARKER),
        "edpp-host was built with ci-test-fixtures (a CI fault hook); release packages must not \
         carry it: build it with `cargo build --release -p etd-host`"
    );
    for digest in digests {
        ensure!(
            contains(host, digest.as_bytes()),
            "edpp-host does not embed kernel digest {digest} from {LOCK}: it was built from \
             another cores.lock"
        );
    }
    Ok(())
}

/// A staged, verified payload, ready for a packager.
pub(crate) struct Payload {
    pub triple: String,
    /// Package version, <major>.<minor>.<patch>.
    pub version: String,
    /// The package-owned directory under `cores/` (its upstream SHA-256).
    pub core_version: String,
    /// Kernel bundle file names, the executable first.
    pub core_files: Vec<String>,
    /// Payload root: the binaries and `cores/`.
    pub dir: PathBuf,
    /// Where the package definition and the package go.
    pub out: PathBuf,
    /// A CI test package (`--allow-test-fixtures`).
    pub test_build: bool,
}

impl Payload {
    pub fn is_windows(&self) -> bool {
        is_windows(&self.triple)
    }
}

fn is_windows(triple: &str) -> bool {
    triple.contains("-windows-")
}

/// A package version: a release, or one of its betas or release
/// candidates. Each package format orders them in its own syntax.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Version {
    pub release: [u32; 3],
    pub pre: Option<(PreRelease, u32)>,
}

/// A pre-release channel; betas come before release candidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PreRelease {
    Beta,
    Rc,
}

impl PreRelease {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Beta => "beta",
            Self::Rc => "rc",
        }
    }
}

/// A decimal number without leading zeros.
fn number(part: &str) -> Option<u32> {
    let plain = !part.is_empty()
        && part.bytes().all(|b| b.is_ascii_digit())
        && (part == "0" || !part.starts_with('0'));
    plain.then(|| part.parse().ok()).flatten()
}

/// Parse `<major>.<minor>.<patch>[-beta.N|-rc.N]`, N in 1..=99: three
/// decimal numbers without leading zeros and at most one pre-release tag.
/// Installers compare versions numerically, so nothing else is accepted.
fn check_version(version: &str) -> Result<Version> {
    let usage = || {
        anyhow::anyhow!(
            "package version {version:?} must be <major>.<minor>.<patch> or \
             <major>.<minor>.<patch>-beta.N / -rc.N (N 1-99)"
        )
    };
    let (release, pre) = match version.split_once('-') {
        Some((release, pre)) => (release, Some(pre)),
        None => (version, None),
    };
    let parts: Vec<u32> = release
        .split('.')
        .map(number)
        .collect::<Option<_>>()
        .ok_or_else(usage)?;
    let release: [u32; 3] = parts.try_into().map_err(|_| usage())?;
    let pre = match pre {
        None => None,
        Some(pre) => {
            let (tag, n) = pre.split_once('.').ok_or_else(usage)?;
            let kind = match tag {
                "beta" => PreRelease::Beta,
                "rc" => PreRelease::Rc,
                _ => return Err(usage()),
            };
            let n = number(n)
                .filter(|n| (1..=99).contains(n))
                .ok_or_else(usage)?;
            Some((kind, n))
        }
    };
    Ok(Version { release, pre })
}

/// Copy one regular file; links and directories are refused.
fn copy_file(from: &Path, to: &Path) -> Result<()> {
    let meta =
        fs::symlink_metadata(from).with_context(|| format!("cannot read {}", from.display()))?;
    ensure!(
        meta.file_type().is_file(),
        "{} is not a regular file",
        from.display()
    );
    fs::copy(from, to)
        .with_context(|| format!("cannot copy {} to {}", from.display(), to.display()))?;
    Ok(())
}

/// Fill a fresh payload directory with the binaries and the kernel bundle.
fn stage(bins: &Path, bundle: &Path, core_hash: &str, windows: bool, dir: &Path) -> Result<()> {
    if fs::symlink_metadata(dir).is_ok() {
        fs::remove_dir_all(dir).with_context(|| format!("cannot clear {}", dir.display()))?;
    }
    let cores = dir.join("cores").join(core_hash);
    fs::create_dir_all(&cores).with_context(|| format!("cannot create {}", cores.display()))?;
    let suffix = if windows { ".exe" } else { "" };
    for name in BINARIES {
        let file = format!("{name}{suffix}");
        copy_file(&bins.join(&file), &dir.join(&file))?;
    }
    for entry in fs::read_dir(bundle).with_context(|| {
        format!(
            "no kernel bundle at {}; run `cargo xtask fetch-cores`",
            bundle.display()
        )
    })? {
        let entry = entry?;
        copy_file(&entry.path(), &cores.join(entry.file_name()))?;
    }
    Ok(())
}

fn omit_windivert(triple: &str, staged: &Path, files: &mut Vec<String>) -> Result<()> {
    if triple != "x86_64-pc-windows-msvc" {
        return Ok(());
    }
    let index = files
        .iter()
        .position(|name| name == "WinDivert64.sys")
        .context("no WinDivert64.sys in the verified bundle")?;
    fs::remove_file(staged.join("WinDivert64.sys"))?;
    files.remove(index);
    Ok(())
}

pub fn run(root: &Path, args: Args) -> Result<()> {
    let pin = fetch_cores::parse_pin(&fs::read_to_string(root.join(PIN)).context(PIN)?)?;
    let triple = if args.target == "host" {
        fetch_cores::host_triple()?.to_owned()
    } else {
        args.target.clone()
    };
    let target = pin
        .target
        .iter()
        .find(|target| target.triple == triple)
        .with_context(|| format!("{PIN} pins no kernel for {triple}"))?;
    let version = args
        .package_version
        .clone()
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    check_version(&version)?;
    let core_version = pin.release.version.clone();

    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let bins = match &args.bin_dir {
        Some(dir) => dir.clone(),
        None => {
            let cross = target_dir.join(&triple).join("release");
            if cross.is_dir() || triple != fetch_cores::host_triple()? {
                cross
            } else {
                target_dir.join("release")
            }
        }
    };
    let bundle = args.cores.clone().unwrap_or_else(|| {
        target_dir
            .join("etd-cores")
            .join(&triple)
            .join(&core_version)
    });
    let out = args
        .out
        .clone()
        .unwrap_or_else(|| target_dir.join("dist"))
        .join(&triple);
    fs::create_dir_all(&out).with_context(|| format!("cannot create {}", out.display()))?;
    let dir = out.join("payload");

    let lock = fs::read_to_string(root.join(LOCK)).context(LOCK)?;
    let digests = cores::digests(&lock, &triple, &core_version)?;
    let core_hash = digests
        .first()
        .context("missing kernel executable SHA-256")?;
    let staged_core = dir.join("cores").join(core_hash);
    stage(&bins, &bundle, core_hash, is_windows(&triple), &dir)?;
    let mut core_files = cores::verify(
        &lock,
        &triple,
        &core_version,
        target.executable(),
        &staged_core,
    )?;
    let suffix = if is_windows(&triple) { ".exe" } else { "" };
    let host = fs::read(dir.join(format!("edpp-host{suffix}")))?;
    check_host(&host, &digests, args.allow_test_fixtures)?;
    println!(
        "staged {} with the {triple} {core_version} kernel bundle matching {LOCK}",
        dir.display()
    );
    if is_windows(&triple) {
        windows::stage_preflight(&dir)?;
    }
    if args.sign_hook == sign::SignHook::DeveloperId {
        ensure!(
            triple.ends_with("-apple-darwin"),
            "Developer ID needs a macOS target"
        );
    } else if args.sign_hook == sign::SignHook::Signtool {
        ensure!(
            is_windows(&triple),
            "--sign-hook signtool signs Windows packages only"
        );
        let pinned = cores::checksum_only(&lock, &triple, &core_version, target.executable())?;
        sign::payload(args.sign_hook, &dir, &pinned)?;
        // Signed check_sign files must still be their upstream content,
        // with a well-formed signature that carries the pinned CA.
        cores::verify(
            &lock,
            &triple,
            &core_version,
            target.executable(),
            &staged_core,
        )?;
        println!("signed the payload; the kernel bundle still matches {LOCK}");
    }

    // Keep the pinned digest for upgrades, but ship no packet filter driver.
    omit_windivert(&triple, &staged_core, &mut core_files)?;
    let payload = Payload {
        triple,
        version,
        core_version: core_hash.to_owned(),
        core_files,
        dir,
        out,
        test_build: args.allow_test_fixtures,
    };
    ensure!(
        !args.with_setup || payload.triple == "x86_64-pc-windows-msvc",
        "--with-setup requires Windows x64"
    );
    let packages: Vec<PathBuf> = if payload.is_windows() {
        windows::package(root, &payload, args.dry_run)?
            .into_iter()
            .collect()
    } else if payload.triple.contains("-linux-") {
        linux::package(root, &payload, args.dry_run)?
    } else if payload.triple.ends_with("-apple-darwin") {
        macos::package(root, &payload, args.dry_run, args.sign_hook)?
            .into_iter()
            .collect()
    } else {
        bail!("no packager for {}", payload.triple);
    };
    if args.dry_run {
        println!("dry run: package definition rendered; packaging tool skipped");
    }
    for package in packages {
        sign::run(args.sign_hook, &package)?;
        println!("package: {}", package.display());
        if args.with_setup {
            windows::setup(root, &target_dir, &payload, &package, args.sign_hook)?;
        }
    }
    Ok(())
}

/// Every `@NAME@` token (capital letters and underscores) in `template`.
pub(super) fn placeholders(template: &str) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    let mut rest = template;
    while let Some(start) = rest.find('@') {
        let after = &rest[start + 1..];
        match after.find('@') {
            Some(end)
                if end > 0
                    && after[..end]
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b == b'_') =>
            {
                found.insert(&rest[start..start + end + 2]);
                rest = &after[end + 1..];
            }
            _ => rest = after,
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_versions_are_releases_betas_or_release_candidates() {
        let release = |release| Version { release, pre: None };
        assert_eq!(check_version("0.1.0").unwrap(), release([0, 1, 0]));
        assert_eq!(check_version("10.20.300").unwrap(), release([10, 20, 300]));
        assert_eq!(
            check_version("0.2.0-beta.1").unwrap().pre,
            Some((PreRelease::Beta, 1))
        );
        assert_eq!(
            check_version("0.2.0-rc.99").unwrap().pre,
            Some((PreRelease::Rc, 99))
        );
        for bad in [
            "0.1",
            "0.1.0.0",
            "0.1.0-rc",
            "0.1.0-rc.0",
            "0.1.0-rc.100",
            "0.1.0-rc.01",
            "0.1.0-alpha.1",
            "0.1.0-beta.1-x",
            "0.1.0-beta.1.2",
            "0.1.0+build",
            "01.1.0",
            "0.1.x",
            "",
            "0..1",
            "99999999999.0.0",
        ] {
            assert!(check_version(bad).is_err(), "{bad} accepted");
        }
    }

    #[test]
    fn msi_omits_only_the_staged_x64_driver() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = vec![
            "easytier-core.exe".into(),
            "WinDivert64.sys".into(),
            "wintun.dll".into(),
        ];
        for name in &files {
            fs::write(dir.path().join(name), b"fixture").unwrap();
        }
        omit_windivert("aarch64-pc-windows-msvc", dir.path(), &mut files).unwrap();
        assert!(dir.path().join("WinDivert64.sys").exists());
        omit_windivert("x86_64-pc-windows-msvc", dir.path(), &mut files).unwrap();
        assert_eq!(files, ["easytier-core.exe", "wintun.dll"]);
        assert!(!dir.path().join("WinDivert64.sys").exists());
        assert!(files.iter().all(|name| dir.path().join(name).exists()));
    }

    #[test]
    fn staging_copies_the_binaries_and_the_bundle_into_a_fresh_payload() {
        let scratch = tempfile::tempdir().unwrap();
        let bins = scratch.path().join("bin");
        let bundle = scratch.path().join("bundle");
        fs::create_dir_all(&bins).unwrap();
        fs::create_dir_all(&bundle).unwrap();
        for name in BINARIES {
            fs::write(bins.join(format!("{name}.exe")), name).unwrap();
        }
        fs::write(bundle.join("easytier-core.exe"), b"core").unwrap();
        fs::write(bundle.join("wintun.dll"), b"tun").unwrap();
        let dir = scratch.path().join("payload");
        fs::create_dir_all(dir.join("stale")).unwrap();

        let hash = fetch_cores::sha256(b"core");
        stage(&bins, &bundle, &hash, true, &dir).unwrap();
        assert!(!dir.join("stale").exists(), "a previous payload was kept");
        for name in BINARIES {
            assert_eq!(
                fs::read_to_string(dir.join(format!("{name}.exe"))).unwrap(),
                name
            );
        }
        assert_eq!(
            fs::read(dir.join("cores").join(&hash).join("wintun.dll")).unwrap(),
            b"tun"
        );

        fs::remove_file(bins.join("edpp-ctl.exe")).unwrap();
        let error = stage(&bins, &bundle, &hash, true, &dir).unwrap_err();
        assert!(format!("{error:#}").contains("edpp-ctl.exe"), "{error:#}");
    }

    #[test]
    fn a_test_build_or_foreign_lock_host_is_refused() {
        let digests = vec!["a".repeat(64), "b".repeat(64)];
        let release = format!("prefix{}middle{}suffix", digests[0], digests[1]).into_bytes();
        check_host(&release, &digests, false).unwrap();
        let mut fixtures = release.clone();
        fixtures.extend_from_slice(b"\0ETD-CI-TEST-FIXTURES-BUILD\0");
        let error = check_host(&fixtures, &digests, false).unwrap_err();
        assert!(
            format!("{error:#}").contains("ci-test-fixtures"),
            "{error:#}"
        );
        check_host(&fixtures, &digests, true).unwrap();
        let foreign = format!("prefix{}suffix", digests[0]).into_bytes();
        let error = check_host(&foreign, &digests, true).unwrap_err();
        assert!(format!("{error:#}").contains(&digests[1]), "{error:#}");
    }

    #[test]
    fn a_bundle_subdirectory_is_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let bins = scratch.path().join("bin");
        let bundle = scratch.path().join("bundle");
        fs::create_dir_all(bundle.join("nested")).unwrap();
        fs::create_dir_all(&bins).unwrap();
        for name in BINARIES {
            fs::write(bins.join(name), name).unwrap();
        }
        let hash = fetch_cores::sha256(b"core");
        let error = stage(&bins, &bundle, &hash, false, &scratch.path().join("p")).unwrap_err();
        assert!(
            format!("{error:#}").contains("not a regular file"),
            "{error:#}"
        );
    }
}
