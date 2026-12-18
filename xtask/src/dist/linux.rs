//! The Linux packager (PK4, doc#16 v2): nfpm builds a .deb, an .rpm and an
//! Arch package from `packaging/linux/nfpm.yaml.tmpl`, rendered once per
//! format with that format's version syntax, with the
//! maintainer scripts rendered per format and hook from
//! `packaging/linux/scripts/maintainer.sh`.

use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};

use super::{Payload, Version, placeholders};

const TEMPLATE: &str = "packaging/linux/nfpm.yaml.tmpl";
const SCRIPT: &str = "packaging/linux/scripts/maintainer.sh";
const ICONS: &str = "packaging/assets/icons/hicolor";
const SKILL_FILES: [&str; 2] = [
    "skills/edpp-ctl/SKILL.md",
    "skills/edpp-ctl/references/apply-file.md",
];
const ICON_SIZES: [&str; 7] = [
    "16x16", "24x24", "32x32", "48x48", "64x64", "128x128", "256x256",
];
/// The pinned nfpm release; CI installs exactly this version.
pub(crate) const NFPM_VERSION: &str = "2.49.0";
/// Where the payload is installed.
const LIB: &str = "/usr/lib/easytierpp";

/// The hooks each format runs; `maintainer.sh` handles every pair.
const HOOKS: [(&str, &[&str]); 3] = [
    (
        "deb",
        &["preinstall", "postinstall", "preremove", "postremove"],
    ),
    (
        "rpm",
        &[
            "preinstall",
            "postinstall",
            "posttrans",
            "preremove",
            "postremove",
        ],
    ),
    (
        "arch",
        &[
            "postinstall",
            "preupgrade",
            "postupgrade",
            "remove-notice",
            "preremove",
            "postremove",
        ],
    ),
];

/// What the binaries need on the target, per format. From the privileged
/// deb job, which prints both: the libraries `ldd` shows etd-ui linking
/// (xcb, xkbcommon, glibc; etd-host and etd-ctl link glibc only), the ones
/// etd-ui loads at run time (Vulkan, EGL, Wayland; renderdoc is an optional
/// debugging hook), the tools etd-host runs (nft, ip), and the icon theme
/// whose folders the icons go into (it owns them; rpm would otherwise leave
/// them behind empty).
const DEB_DEPENDS: &[&str] = &[
    "passwd",
    "libc6",
    "libgcc-s1",
    "libxcb1",
    "libxcb-xkb1",
    "libxkbcommon0",
    "libxkbcommon-x11-0",
    "libvulkan1",
    "libegl1",
    "libwayland-client0",
    "libwayland-egl1",
    "nftables",
    "iproute2",
    "hicolor-icon-theme",
];
const RPM_DEPENDS: &[&str] = &[
    "shadow-utils",
    "glibc",
    "libgcc",
    "libxcb",
    "libxkbcommon",
    "libxkbcommon-x11",
    "vulkan-loader",
    "libglvnd-egl",
    "libwayland-client",
    "libwayland-egl",
    "nftables",
    "iproute",
    "hicolor-icon-theme",
];
const ARCH_DEPENDS: &[&str] = &[
    "shadow",
    "glibc",
    "gcc-libs",
    "libxcb",
    "libxkbcommon",
    "libxkbcommon-x11",
    "vulkan-icd-loader",
    "libglvnd",
    "wayland",
    "nftables",
    "iproute2",
    "hicolor-icon-theme",
];

/// nfpm's architecture and each format's file-name architecture.
struct Arch {
    nfpm: &'static str,
    deb: &'static str,
    rpm: &'static str,
}

fn arch(triple: &str) -> Result<Arch> {
    Ok(match triple.split('-').next() {
        Some("x86_64") => Arch {
            nfpm: "amd64",
            deb: "amd64",
            rpm: "x86_64",
        },
        Some("aarch64") => Arch {
            nfpm: "arm64",
            deb: "arm64",
            rpm: "aarch64",
        },
        _ => bail!("no Linux package architecture for {triple}"),
    })
}

/// The packages nfpm writes: (packager, file name).
fn packages(version: &str, arch: &Arch) -> [(&'static str, String); 3] {
    [
        ("deb", format!("easytierpp_{version}-1_{}.deb", arch.deb)),
        ("rpm", format!("easytierpp-{version}-1.{}.rpm", arch.rpm)),
        (
            "archlinux",
            format!("easytierpp-{version}-1-{}.pkg.tar.zst", arch.rpm),
        ),
    ]
}

/// The package version in `packager`'s syntax, so that betas and release
/// candidates sort before their release: deb and rpm `0.2.0~beta.1`, Arch
/// `0.2.0beta.1` (vercmp orders beta < rc < release). nfpm's own parsing
/// is off (`version_schema: none`): its Arch packager drops the
/// pre-release from `.PKGINFO` unless an epoch is set (nfpm 2.49.0).
fn packager_version(version: &Version, packager: &str) -> String {
    let [major, minor, patch] = version.release;
    let release = format!("{major}.{minor}.{patch}");
    match version.pre {
        None => release,
        Some((kind, n)) => {
            let separator = if packager == "archlinux" { "" } else { "~" };
            format!("{release}{separator}{}.{n}", kind.tag())
        }
    }
}

/// A value for a double-quoted YAML scalar.
fn quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// `path` made absolute with `.` and `..` resolved by name, with forward
/// slashes: nfpm's globbing does not accept `..` (xtask's root is
/// `xtask/..`), and the packages it writes do not exist yet.
fn plain(path: &Path) -> Result<String> {
    let mut out = PathBuf::new();
    for part in std::path::absolute(path)?.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    Ok(out
        .to_str()
        .context("path is not UTF-8")?
        .replace('\\', "/"))
}

/// `maintainer.sh` for one format and hook.
fn script(source: &str, format: &str, hook: &str, version: &str) -> Result<String> {
    ensure!(
        source.matches("@FORMAT@").count() == 1
            && source.matches("@HOOK@").count() == 1
            && source.matches("@BUILD@").count() == 1,
        "{SCRIPT} must hold @FORMAT@, @HOOK@ and @BUILD@ once each"
    );
    // A package script must have LF line endings whatever the checkout has.
    let text = source
        .replace("\r\n", "\n")
        .replace("@FORMAT@", format)
        .replace("@HOOK@", hook)
        .replace("@BUILD@", version);
    ensure!(!text.contains("@FORMAT@") && !text.contains("@HOOK@"));
    Ok(text)
}

/// A YAML list of `names`, with `versioned` (the C library) given a lower
/// bound written by `bound`.
fn depends(names: &[&str], versioned: &str, bound: impl Fn(&str) -> String) -> String {
    names
        .iter()
        .map(|name| {
            let name = if *name == versioned {
                bound(name)
            } else {
                (*name).to_owned()
            };
            format!("      - \"{}\"", quoted(&name))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The highest glibc symbol version (`GLIBC_2.35` gives `2.35`) any of
/// `binaries` needs: the oldest C library the package can run on. Read from
/// the version-need strings in the dynamic string table; nothing else in a
/// Rust binary looks like `GLIBC_<digits>.<digits>`.
fn glibc_floor<'a>(binaries: impl IntoIterator<Item = &'a [u8]>) -> Option<String> {
    const TAG: &[u8] = b"GLIBC_";
    let mut best: Option<Vec<u32>> = None;
    for bytes in binaries {
        let mut rest = bytes;
        while let Some(at) = rest.windows(TAG.len()).position(|w| w == TAG) {
            rest = &rest[at + TAG.len()..];
            let end = rest
                .iter()
                .position(|b| !(b.is_ascii_digit() || *b == b'.'))
                .unwrap_or(rest.len());
            let text = std::str::from_utf8(&rest[..end]).unwrap_or_default();
            let parts: Option<Vec<u32>> = text.split('.').map(|p| p.parse().ok()).collect();
            if let Some(parts) = parts.filter(|p| p.len() >= 2)
                && best.as_ref().is_none_or(|best| parts > *best)
            {
                best = Some(parts);
            }
        }
    }
    best.map(|parts| {
        parts
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(".")
    })
}

/// Render one packager's `nfpm.yaml`: `version` is in its syntax;
/// `payload_dir`, `root` and `scripts` are absolute; `glibc` is the oldest
/// C library the binaries run on.
fn render(
    template: &str,
    payload: &Payload,
    version: &str,
    payload_dir: &str,
    root: &str,
    scripts: &str,
    glibc: &str,
) -> Result<String> {
    let arch = arch(&payload.triple)?;
    let mut cores = format!(
        "  - dst: \"{}\"\n    type: dir\n    file_info:\n      mode: 0755\n",
        quoted(&format!("{LIB}/cores/{}", payload.core_version))
    );
    for (index, name) in payload.core_files.iter().enumerate() {
        // The kernel executable comes first (cores::verify).
        let mode = if index == 0 { "0755" } else { "0644" };
        let version = &payload.core_version;
        let _ = writeln!(
            cores,
            "  - src: \"{}\"\n    dst: \"{}\"\n    file_info:\n      mode: {mode}",
            quoted(&format!("{payload_dir}/cores/{version}/{name}")),
            quoted(&format!("{LIB}/cores/{version}/{name}")),
        );
    }
    let mut icons = String::new();
    for (size, file) in ICON_SIZES
        .iter()
        .map(|size| (*size, "easytierpp.png"))
        .chain([("scalable", "easytierpp.svg")])
    {
        let _ = writeln!(
            icons,
            "  - src: \"{}\"\n    dst: \"/usr/share/icons/hicolor/{size}/apps/{file}\"\n    file_info:\n      mode: 0644",
            quoted(&format!("{root}/{ICONS}/{size}/apps/{file}")),
        );
    }
    let values = [
        ("@ARCH@", arch.nfpm.to_owned()),
        ("@VERSION@", version.to_owned()),
        ("@PAYLOAD@", quoted(payload_dir)),
        ("@ROOT@", quoted(root)),
        ("@SCRIPTS@", quoted(scripts)),
        ("@CORE_CONTENTS@", cores.trim_end().to_owned()),
        ("@ICON_CONTENTS@", icons.trim_end().to_owned()),
        (
            "@DEB_DEPENDS@",
            depends(DEB_DEPENDS, "libc6", |name| format!("{name} (>= {glibc})")),
        ),
        (
            "@RPM_DEPENDS@",
            depends(RPM_DEPENDS, "glibc", |name| format!("{name} >= {glibc}")),
        ),
        // Arch is rolling: its glibc is never older than the build's.
        ("@ARCH_DEPENDS@", depends(ARCH_DEPENDS, "", str::to_owned)),
    ];
    // Check the template's placeholders before filling any in: a value
    // (such as a path) may itself contain an at sign.
    let expected: BTreeSet<&str> = values.iter().map(|(name, _)| *name).collect();
    let found = placeholders(template);
    ensure!(
        found == expected,
        "{TEMPLATE} placeholders {found:?} differ from {expected:?}"
    );
    let mut text = template.to_owned();
    for (placeholder, value) in values {
        text = text.replace(placeholder, &value);
    }
    Ok(text)
}

fn nfpm(args: &[&str]) -> Command {
    let mut command = Command::new("nfpm");
    command.args(args);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
    command
}

fn check_nfpm() -> Result<()> {
    let output = nfpm(&["--version"]).output().with_context(|| {
        format!(
            "cannot run nfpm; install nfpm {NFPM_VERSION} (https://nfpm.goreleaser.com/install/)"
        )
    })?;
    let version = String::from_utf8_lossy(&output.stdout);
    ensure!(
        output.status.success()
            && version
                .split(|c: char| !(c.is_ascii_digit() || c == '.'))
                .any(|word| word == NFPM_VERSION),
        "nfpm {} found; this build pins {NFPM_VERSION}",
        version.trim()
    );
    Ok(())
}

/// Render the maintainer scripts and the package definition and, unless
/// `dry_run`, build the three packages.
pub(super) fn package(root: &Path, payload: &Payload, dry_run: bool) -> Result<Vec<PathBuf>> {
    let arch = arch(&payload.triple)?;
    let utf8 = |path: &Path| plain(path);
    let source = fs::read_to_string(root.join(SCRIPT)).context(SCRIPT)?;
    let scripts = payload.out.join("scripts");
    fs::create_dir_all(&scripts)?;
    fs::write(scripts.join("package-managed-service"), [])?;
    for (format, hooks) in HOOKS {
        for hook in hooks {
            fs::write(
                scripts.join(format!("{format}-{hook}.sh")),
                script(&source, format, hook, &payload.version)?,
            )?;
        }
    }
    for size in ICON_SIZES {
        let icon = root.join(ICONS).join(size).join("apps/easytierpp.png");
        ensure!(icon.is_file(), "missing icon {}", icon.display());
    }
    for skill in SKILL_FILES {
        let path = root.join(skill);
        ensure!(path.is_file(), "missing skill file {}", path.display());
    }
    let template = fs::read_to_string(root.join(TEMPLATE))
        .context(TEMPLATE)?
        .replace("\r\n", "\n");
    let mut binaries = Vec::new();
    for name in ["edpp-ui", "edpp-host", "edpp-ctl"] {
        let path = payload.dir.join(name);
        binaries.push(fs::read(&path).with_context(|| path.display().to_string())?);
    }
    let glibc = glibc_floor(binaries.iter().map(Vec::as_slice))
        .context("the binaries name no GLIBC_ symbol version: not a glibc build")?;
    println!("the binaries need glibc {glibc} or newer");
    let version = super::check_version(&payload.version)?;
    let mut configs = Vec::new();
    for (packager, file) in packages(&payload.version, &arch) {
        let config = payload.out.join(format!("nfpm-{packager}.yaml"));
        fs::write(
            &config,
            render(
                &template,
                payload,
                &packager_version(&version, packager),
                &utf8(&payload.dir)?,
                &utf8(root)?,
                &utf8(&scripts)?,
                &glibc,
            )?,
        )?;
        println!("rendered {}", config.display());
        configs.push((packager, config, file));
    }
    if dry_run {
        return Ok(Vec::new());
    }
    check_nfpm()?;
    let mut built = Vec::new();
    for (packager, config, file) in configs {
        let target = payload.out.join(file);
        let status = nfpm(&[
            "package",
            "--config",
            &utf8(&config)?,
            "--packager",
            packager,
            "--target",
            &utf8(&target)?,
        ])
        .status()
        .context("cannot run nfpm")?;
        ensure!(status.success(), "nfpm {packager} failed ({status})");
        built.push(target);
    }
    Ok(built)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template() -> String {
        fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../",
            "packaging/linux/nfpm.yaml.tmpl"
        ))
        .unwrap()
        .replace("\r\n", "\n")
    }

    fn maintainer() -> String {
        fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../",
            "packaging/linux/scripts/maintainer.sh"
        ))
        .unwrap()
        .replace("\r\n", "\n")
    }

    fn payload() -> Payload {
        Payload {
            triple: "x86_64-unknown-linux-gnu".into(),
            version: "0.2.3".into(),
            core_version: "2.7.1".into(),
            core_files: vec!["easytier-core".into()],
            dir: PathBuf::from("unused"),
            out: PathBuf::from("unused"),
            test_build: false,
        }
    }

    #[test]
    fn the_definition_installs_the_payload_links_desktop_entry_and_icons() {
        let text = render(
            &template(),
            &payload(),
            "0.2.3",
            "/b \"q\"/payload",
            "/r@x",
            "/s",
            "2.35",
        )
        .unwrap();
        assert!(text.contains("arch: amd64\n"), "{text}");
        assert!(text.contains("version: 0.2.3\n"));
        assert!(
            text.contains(r#"src: "/b \"q\"/payload/edpp-host""#),
            "{text}"
        );
        assert!(text.contains(
            "src: \"/b \\\"q\\\"/payload/cores/2.7.1/easytier-core\"\n    dst: \"/usr/lib/easytierpp/cores/2.7.1/easytier-core\"\n    file_info:\n      mode: 0755"
        ));
        assert!(text.contains("dst: /usr/bin/easytierpp\n    type: symlink"));
        // Every folder of the package's own is listed, so rpm removes it.
        for dir in [
            "/usr/lib/easytierpp\n",
            "/usr/lib/easytierpp/cores\n",
            "\"/usr/lib/easytierpp/cores/2.7.1\"\n",
            "/usr/share/easytierpp\n",
            "/usr/share/easytierpp/skills\n",
            "/usr/share/easytierpp/skills/edpp-ctl\n",
            "/usr/share/easytierpp/skills/edpp-ctl/references\n",
        ] {
            assert!(
                text.contains(&format!(
                    "  - dst: {dir}    type: dir\n    file_info:\n      mode: 0755"
                )),
                "{dir}"
            );
        }
        assert!(text.contains("dst: /usr/share/easytierpp/skills/edpp-ctl/SKILL.md"));
        assert!(
            text.contains("dst: /usr/share/easytierpp/skills/edpp-ctl/references/apply-file.md")
        );
        assert!(text.contains("dst: /usr/bin/edpp-ctl\n    type: symlink"));
        assert!(text.contains("dst: /usr/share/applications/easytierpp.desktop"));
        for size in ICON_SIZES {
            assert!(text.contains(&format!(
                "/usr/share/icons/hicolor/{size}/apps/easytierpp.png"
            )));
        }
        assert!(text.contains("/usr/share/icons/hicolor/scalable/apps/easytierpp.svg"));
        assert!(text.contains("dst: /usr/lib/systemd/system/edpp-host.service"));
        assert!(text.contains("dst: /usr/lib/easytierpp/package-managed-service"));
        for (format, hooks) in HOOKS {
            for hook in hooks {
                assert!(
                    text.contains(&format!("/s/{format}-{hook}.sh")),
                    "{format} {hook}"
                );
            }
        }
        assert!(text.contains("      - \"nftables\""));
        // The C library carries the binaries' floor for deb and rpm.
        let deb = &text[text.find("  deb:").unwrap()..text.find("  rpm:").unwrap()];
        let rpm = &text[text.find("  rpm:").unwrap()..text.find("  archlinux:").unwrap()];
        let arch = &text[text.find("  archlinux:").unwrap()..];
        assert!(deb.contains("      - \"libc6 (>= 2.35)\"\n"), "{deb}");
        assert!(rpm.contains("      - \"glibc >= 2.35\"\n"), "{rpm}");
        assert!(arch.contains("      - \"glibc\"\n"), "{arch}");
        // The icon folders belong to the icon theme every format requires.
        for format in [deb, rpm, arch] {
            assert!(
                format.contains("      - \"hicolor-icon-theme\"\n"),
                "{format}"
            );
        }
        // A Vulkan driver is recommended, not required.
        assert!(
            deb.contains("recommends:\n      - \"mesa-vulkan-drivers | vulkan-icd\""),
            "{deb}"
        );
        assert!(
            rpm.contains("recommends:\n      - mesa-vulkan-drivers"),
            "{rpm}"
        );
        assert!(
            arch.contains("recommends:\n      - \"vulkan-driver: "),
            "{arch}"
        );
        assert!(!text.contains("@ARCH@") && !text.contains("@CORE_CONTENTS@"));
    }

    #[test]
    fn each_format_orders_prereleases_before_the_release() {
        let version = |text| super::super::check_version(text).unwrap();
        for (text, deb, arch) in [
            ("0.2.0", "0.2.0", "0.2.0"),
            ("0.2.0-beta.1", "0.2.0~beta.1", "0.2.0beta.1"),
            ("0.2.0-rc.12", "0.2.0~rc.12", "0.2.0rc.12"),
        ] {
            assert_eq!(packager_version(&version(text), "deb"), deb);
            assert_eq!(packager_version(&version(text), "rpm"), deb);
            assert_eq!(packager_version(&version(text), "archlinux"), arch);
        }
        // File names keep the SemVer form.
        let arch = arch("x86_64-unknown-linux-gnu").unwrap();
        assert_eq!(
            packages("0.2.0-beta.1", &arch)[0].1,
            "easytierpp_0.2.0-beta.1-1_amd64.deb"
        );
        let text = render(
            &template(),
            &payload(),
            "0.2.0~beta.1",
            "/p",
            "/r",
            "/s",
            "2.35",
        )
        .unwrap();
        assert!(
            text.contains("version: 0.2.0~beta.1\nversion_schema: none\n"),
            "{text}"
        );
    }

    #[test]
    fn placeholders_are_checked_before_values_are_filled_in() {
        let broken = template().replace("@SCRIPTS@", "@SCRIPT@");
        assert!(render(&broken, &payload(), "0.2.3", "/p", "/r", "/s", "2.35").is_err());
        let mut other = payload();
        other.triple = "riscv64gc-unknown-linux-gnu".into();
        assert!(render(&template(), &other, "0.2.3", "/p", "/r", "/s", "2.35").is_err());
    }

    #[test]
    fn the_glibc_floor_is_the_highest_symbol_version() {
        let ui = b"\0GLIBC_2.2.5\0GLIBC_2.34\0GLIBC_PRIVATE\0GLIBC_2.9\0".as_slice();
        let host = b"x GLIBC_2.35\0 GLIBC_2.3.4\0 GLIBC_\0".as_slice();
        assert_eq!(glibc_floor([ui]).as_deref(), Some("2.34"));
        // Compared as numbers across binaries: 2.35 > 2.34 > 2.9.
        assert_eq!(glibc_floor([ui, host]).as_deref(), Some("2.35"));
        assert_eq!(glibc_floor([b"musl".as_slice()]), None);
    }

    #[test]
    fn paths_reach_nfpm_without_dot_components() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let plain = plain(&root.join("./packaging/linux")).unwrap();
        assert!(plain.ends_with("/packaging/linux"), "{plain}");
        assert!(
            !plain.contains("/..") && !plain.contains("/./") && !plain.contains('\\'),
            "{plain}"
        );
        assert!(!plain.contains("/xtask/"), "{plain}");
    }

    #[test]
    fn package_names_follow_each_format() {
        let arm = arch("aarch64-unknown-linux-gnu").unwrap();
        let names: Vec<_> = packages("1.2.3", &arm)
            .into_iter()
            .map(|(_, n)| n)
            .collect();
        assert_eq!(
            names,
            [
                "easytierpp_1.2.3-1_arm64.deb",
                "easytierpp-1.2.3-1.aarch64.rpm",
                "easytierpp-1.2.3-1-aarch64.pkg.tar.zst",
            ]
        );
    }

    #[test]
    fn every_format_and_hook_renders_the_maintainer_script() {
        let source = maintainer();
        for (format, hooks) in HOOKS {
            for hook in hooks {
                let text = script(&source, format, hook, "1.2.3").unwrap();
                assert!(text.contains(&format!("FORMAT={format}\nHOOK={hook}\n")));
                assert!(text.starts_with("#!/bin/sh\n"));
                assert!(text.contains("BUILD=1.2.3\n"));
                assert!(!text.contains("--only-owner") && !text.contains("--owner"));
            }
        }
        assert!(script("FORMAT=@FORMAT@", "deb", "preinstall", "1.2.3").is_err());
    }

    #[test]
    fn vendor_unit_and_arch_guards_ship_together() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../packaging/linux");
        let unit = fs::read_to_string(root.join("edpp-host.service")).unwrap();
        for setting in [
            "ExecStart=/usr/lib/easytierpp/edpp-host run --mode service",
            "ConditionPathExists=!/var/lib/easytierpp-maintenance/package-removing",
            "ConditionPathExists=!/var/lib/easytierpp-maintenance/arch-minimum",
            "KillMode=control-group",
            "Delegate=yes",
            "RuntimeDirectoryPreserve=yes",
            "ReadOnlyPaths=/usr/lib/easytierpp",
        ] {
            assert!(unit.lines().any(|line| line == setting), "{setting}");
        }
        for (operation, hook) in [("Remove", "preremove"), ("Upgrade", "preupgrade")] {
            let guard = fs::read_to_string(root.join(format!("edpp-{hook}.hook"))).unwrap();
            for setting in [
                format!("Operation = {operation}"),
                "When = PreTransaction".into(),
                "AbortOnFail".into(),
                format!("Exec = {LIB}/{hook}"),
            ] {
                assert!(guard.lines().any(|line| line == setting), "{setting}");
            }
            assert!(template().contains(&format!("dst: {LIB}/{hook}\n    packager: archlinux")));
        }
    }

    #[cfg(unix)]
    #[test]
    fn guard_requires_a_mandatory_negated_assertion_on_its_own_path() {
        let source = maintainer();
        let (functions, _) = source.split_once("block_activation() {").unwrap();
        let probe = format!(
            r#"{functions}
systemctl() {{ printf 'LoadState=loaded\nAsserts=[unprintable]\n'; }}
property() {{ echo '{{ path=/usr/bin/false ; argv[]=/usr/bin/false ; ignore_errors=no ; }}'; }}
busctl() {{ echo "$ASSERTS"; }}
verify_activation_block"#
        );
        let rendered = script(&probe, "deb", "preremove", "1.2.3").unwrap();
        let path = "/etc/systemd/system/edpp-host.service.d/zz-easytierpp-transaction.conf";
        let tuple = format!(r#""AssertPathExists" false true "{path}""#);
        for (assertions, accepted) in [
            (format!("a(sbbsi) 1 {tuple} 0"), true),
            (
                format!(r#"a(sbbsi) 2 "AssertPathExists" false false "/etc" 1 {tuple} -1"#),
                true,
            ),
            ("a(sbbsi) 0".to_owned(), false),
            (
                format!("a(sbbsi) 1 {tuple} 0").replace("false true", "true true"),
                false,
            ),
            (
                format!("a(sbbsi) 1 {tuple} 0").replace("false true", "false false"),
                false,
            ),
            (
                format!("a(sbbsi) 1 {tuple} 0").replace(path, "/other"),
                false,
            ),
        ] {
            let output = Command::new("sh")
                .args(["-c", &rendered])
                .env("ASSERTS", &assertions)
                .output()
                .unwrap();
            assert_eq!(
                output.status.success(),
                accepted,
                "{assertions}: {output:?}"
            );
        }
    }

    // Exercise the actual dispatch on Unix CI without consulting the system
    // manager or touching the machine. Every operation is a shell function.
    #[cfg(unix)]
    #[test]
    fn hook_dispatch_respects_transaction_boundaries() {
        let source = maintainer();
        let (functions, dispatch) = source
            .split_once("if [ ! -d /run/systemd/system ]; then")
            .unwrap();
        for (format, hook, args, expected) in [
            ("deb", "postinstall", "configure", "configure install"),
            ("deb", "postinstall", "configure 1.0", "configure upgrade"),
            ("deb", "preremove", "upgrade", ""),
            ("deb", "preremove", "remove", "remove"),
            ("deb", "postremove", "purge", "daemon-reload"),
            ("rpm", "preremove", "1", ""),
            ("rpm", "postremove", "1", ""),
            ("rpm", "preremove", "0", "remove"),
            ("rpm", "posttrans", "1", "configure install"),
            ("arch", "preupgrade", "", "stop"),
            ("arch", "preremove", "", "remove"),
            ("arch", "remove-notice", "1.0", ""),
        ] {
            let source = format!(
                r#"{functions}
configure() {{ echo "configure $1"; }}
remove_service() {{ echo remove; }}
arch_preupgrade() {{ echo stop; }}
rm() {{ :; }}
unblock_if_safe() {{ :; }}
systemctl() {{ echo "$1"; }}
if false; then{dispatch}"#
            );
            let rendered = script(&source, format, hook, "1.2.3").unwrap();
            let output = Command::new("sh")
                .args(["-c", &rendered, "hook"])
                .args(args.split_whitespace())
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
        }
    }
}
