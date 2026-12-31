//! Windows packager: a per-machine MSI built with WiX 7.x (PK3, doc#16).
//!
//! `packaging/windows/Product.wxs.tmpl` is rendered with the package
//! version, the payload folder and one component per kernel bundle file,
//! then `wix build` turns it into `easytier-desktop-<version>-<arch>.msi`.
//! WiX 7 binaries carry the Open Source Maintenance Fee EULA: this project
//! uses them as a non-commercial open source project and accepts it
//! explicitly with `-acceptEula wix7` (msg#1468); without it the build fails
//! with WIX7015.

use super::{Payload, placeholders};
use anyhow::{Context, Result, bail, ensure};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const TEMPLATE: &str = "packaging/windows/Product.wxs.tmpl";
/// The product icon (Add/Remove Programs), relative to the workspace root.
const ICON: &str = "packaging/assets/icons/app.ico";
/// Bundled AI agent skill files, relative to the workspace root.
const SKILLS: &str = "skills";
const SKILL_FILES: [&str; 2] = ["edpp-ctl/SKILL.md", "edpp-ctl/references/apply-file.md"];
/// The pinned WiX release; CI installs exactly this version.
pub(crate) const WIX_VERSION: &str = "7.0.1";
const WIX_EULA: &str = "wix7";
const UTIL_EXTENSION: &str = "WixToolset.Util.wixext";
/// The wizard's dialogs and their translations.
const UI_EXTENSION: &str = "WixToolset.UI.wixext";
/// The package's base culture first, then each culture embedded as a
/// language transform, with its decimal language ID.
const CULTURES: [(&str, u16); 2] = [("en-US", 1033), ("zh-CN", 2052)];
/// The installer text of each culture, `<dir>/<culture>.wxl`.
const LOCALIZATION_DIR: &str = "packaging/windows";
/// Embeds a culture's MSI into the base one as a language transform.
const EMBED_SCRIPT: &str = "packaging/windows/embed-language.ps1";

/// MSI ProductVersion: <major>.<minor>.<build> with major and minor below
/// 256 and build below 65536. A beta N adds a fourth field N, a release
/// candidate N adds 100+N. Windows Installer ignores the fourth field when
/// comparing versions, so every build of one release is the same version
/// to it and upgrades through `AllowDowngrades`; the field only
/// makes each build's ProductVersion unique.
fn msi_version(version: &str) -> Result<String> {
    let super::Version {
        release: [major, minor, patch],
        pre,
    } = super::check_version(version)?;
    ensure!(
        major < 256 && minor < 256 && patch < 65536,
        "package version {version} does not fit an MSI ProductVersion (255.255.65535)"
    );
    Ok(match pre {
        None => format!("{major}.{minor}.{patch}"),
        Some((super::PreRelease::Beta, n)) => format!("{major}.{minor}.{patch}.{n}"),
        Some((super::PreRelease::Rc, n)) => format!("{major}.{minor}.{patch}.{}", 100 + n),
    })
}

/// A non-numeric prefix forces an MSI string comparison. Fixed-width
/// fields put stable after rc and beta even for same-version upgrades.
fn service_rank(version: &str) -> Result<String> {
    let super::Version {
        release: [major, minor, patch],
        pre,
    } = super::check_version(version)?;
    let rank = match pre {
        None => 200,
        Some((super::PreRelease::Beta, n)) => n,
        Some((super::PreRelease::Rc, n)) => 100 + n,
    };
    Ok(format!("v{major:03}{minor:03}{patch:05}{rank:03}"))
}

/// The architecture part of the package file name and `wix build -arch`.
fn arch(triple: &str) -> Result<(&'static str, &'static str)> {
    Ok(match triple.split('-').next() {
        Some("x86_64") => ("x86_64", "x64"),
        Some("aarch64") => ("aarch64", "arm64"),
        _ => bail!("no MSI architecture for {triple}"),
    })
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// A WiX identifier for a bundle file: letters, digits, underscores and
/// periods only.
fn identifier(name: &str) -> String {
    let body: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("Core_{body}")
}

fn render(
    template: &str,
    payload: &Payload,
    payload_dir: &str,
    icon: &str,
    skills: &str,
    images: &str,
) -> Result<String> {
    let mut components = String::new();
    let mut ids = BTreeSet::new();
    for name in &payload.core_files {
        let id = identifier(name);
        ensure!(
            ids.insert(id.to_ascii_lowercase()),
            "kernel bundle files {name} and another map to the WiX id {id}"
        );
        let source = format!("{payload_dir}\\cores\\{}\\{name}", payload.core_version);
        let _ = writeln!(
            components,
            "      <Component Id=\"{id}\">\n        <File Id=\"{id}\" Source=\"{}\" KeyPath=\"yes\" />\n      </Component>",
            escape(&source)
        );
    }
    let actions = std::path::absolute(payload.out.join("msi_ca.dll"))?;
    let values = [
        (
            "@ACTIONS@",
            escape(actions.to_str().context("action path is not UTF-8")?),
        ),
        ("@CORE_FILES@", escape(&payload.core_files.join(","))),
        ("@IMAGES@", escape(images)),
        ("@VERSION@", escape(&msi_version(&payload.version)?)),
        ("@RANK@", service_rank(&payload.version)?),
        ("@PAYLOAD@", escape(payload_dir)),
        ("@CORE_VERSION@", escape(&payload.core_version)),
        ("@CORE_COMPONENTS@", components.trim_end().to_owned()),
        ("@ICON@", escape(icon)),
        ("@SKILLS@", escape(skills)),
    ];
    // Check the template's placeholders before filling any in: a value
    // (such as a payload path) may itself contain an at sign.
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

/// The PE optional header's Subsystem field: 2 is the Windows GUI, 3 the
/// console.
fn pe_subsystem(image: &[u8]) -> Result<u16> {
    let offset = subsystem_offset(image)?;
    Ok(u16::from_le_bytes(image[offset..offset + 2].try_into()?))
}

fn pe_header(image: &[u8]) -> Result<usize> {
    let field = |at: usize, len: usize| image.get(at..at + len).context("truncated PE image");
    ensure!(field(0, 2)? == b"MZ", "not a PE image");
    let pe = u32::from_le_bytes(field(0x3c, 4)?.try_into()?) as usize;
    ensure!(field(pe, 4)? == b"PE\0\0", "not a PE image");
    // Signature (4) + file header (20); Subsystem is at 68 in the optional
    // header for both PE32 and PE32+.
    field(pe + 24 + 68, 2)?;
    Ok(pe)
}

fn subsystem_offset(image: &[u8]) -> Result<usize> {
    Ok(pe_header(image)? + 24 + 68)
}

const GUI_SUBSYSTEM: u16 = 2;

fn wix(args: &[&str]) -> Command {
    let mut command = Command::new("wix");
    command.args(args);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
    command
}

fn check_wix() -> Result<()> {
    let output = wix(&["--version"]).output().with_context(|| {
        format!(
            "cannot run wix; install it with `dotnet tool install --global wix --version {WIX_VERSION}`, \
             `wix extension add -g {UTIL_EXTENSION}/{WIX_VERSION}` and \
             `wix extension add -g {UI_EXTENSION}/{WIX_VERSION}`"
        )
    })?;
    let version = String::from_utf8_lossy(&output.stdout);
    ensure!(
        output.status.success() && version.trim().starts_with(WIX_VERSION),
        "wix {} found; this build pins {WIX_VERSION}",
        version.trim()
    );
    Ok(())
}

/// Embed only after the MSI sign hook. Verify again after the EXE sign hook.
pub(super) fn setup(
    root: &Path,
    target: &Path,
    payload: &Payload,
    msi: &Path,
    hook: super::sign::SignHook,
) -> Result<()> {
    let tools = target.join("release");
    let exe = payload
        .out
        .join(format!("easytierpp-{}-x86_64-setup.exe", payload.version));
    let run = |stub: &Path| -> Result<()> {
        let mut cmd = Command::new(tools.join("pack.exe"));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let status = cmd
            .arg(stub)
            .arg(msi)
            .arg(&exe)
            .arg(root.join("packaging/windows/setup/bootstrapper.toml"))
            .arg(&payload.version)
            .arg(msi_version(&payload.version)?)
            .arg(service_rank(&payload.version)?)
            .status()
            .context("build tools/msi-bootstrapper into the same target directory first")?;
        ensure!(status.success(), "Setup resource check failed: {status}");
        Ok(())
    };
    run(&tools.join("stub.exe"))?;
    super::sign::run(hook, &exe)?;
    run(Path::new(if hook == super::sign::SignHook::Signtool {
        "--verify-signed"
    } else {
        "--verify"
    }))?;
    println!("package: {}", exe.display());
    Ok(())
}

fn check_actions(image: &[u8], arch: &str, allow_fixture: bool) -> Result<()> {
    let pe = pe_header(image)?;
    let machine = u16::from_le_bytes(image[pe + 4..pe + 6].try_into()?);
    let flags = u16::from_le_bytes(image[pe + 22..pe + 24].try_into()?);
    ensure!(
        matches!((arch, machine), ("x64", 0x8664) | ("arm64", 0xaa64)) && flags & 0x2000 != 0,
        "wrong MSI action DLL architecture"
    );
    const MARKER: &[u8] = b"ETD-CI-BLOCK-FIXTURE";
    ensure!(
        allow_fixture || !image.windows(MARKER.len()).any(|w| w == MARKER),
        "test action DLL rejected"
    );
    Ok(())
}

/// Render the package definition and, unless `dry_run`, build the MSI.
pub(super) fn package(
    root: &Path,
    target: &Path,
    payload: &Payload,
    dry_run: bool,
    hook: super::sign::SignHook,
) -> Result<Option<PathBuf>> {
    let (file_arch, wix_arch) = arch(&payload.triple)?;
    let dir = std::path::absolute(&payload.dir)?;
    let dir = dir.to_str().context("payload path is not UTF-8")?;
    let ui = fs::read(payload.dir.join("edpp-ui.exe"))?;
    ensure!(
        payload.test_build || pe_subsystem(&ui)? == GUI_SUBSYSTEM,
        "edpp-ui.exe is not a Windows GUI program (a debug build opens a console); \
         package a release build"
    );
    let icon = std::path::absolute(root.join(ICON))?;
    let bytes = fs::read(&icon).with_context(|| format!("product icon {ICON}"))?;
    ensure!(
        bytes.starts_with(&[0, 0, 1, 0]),
        "{ICON} is not a Windows icon file"
    );
    let icon = icon.to_str().context("icon path is not UTF-8")?;
    let skills = std::path::absolute(root.join(SKILLS))?;
    for file in SKILL_FILES {
        let path = skills.join(file);
        ensure!(path.is_file(), "missing skill file {}", path.display());
    }
    let skills = skills.to_str().context("skills path is not UTF-8")?;
    let template = fs::read_to_string(root.join(TEMPLATE)).context(TEMPLATE)?;
    fs::write(payload.dir.join("package-managed-service"), [])?;
    let source = payload.out.join("Product.wxs");
    // Pin the exact staged bytes, including any signatures, before MSI consumes them.
    let images = format!(
        "{}|{}",
        crate::fetch_cores::sha256(&fs::read(payload.dir.join("edpp-host.exe"))?),
        crate::fetch_cores::sha256(&fs::read(payload.dir.join("edpp-ctl.exe"))?)
    );
    fs::write(
        &source,
        render(&template, payload, dir, icon, skills, &images)?,
    )?;
    println!("rendered {}", source.display());
    if dry_run {
        return Ok(None);
    }
    ensure!(
        cfg!(windows),
        "building an MSI needs Windows and wix {WIX_VERSION}; use --dry-run elsewhere"
    );
    check_wix()?;
    // Sign a private staging copy, never the build artifact reused by unsigned tests.
    let build = if payload.triple == crate::fetch_cores::host_triple()? {
        target.to_owned()
    } else {
        target.join(&payload.triple)
    };
    let image = fs::read(build.join("release/msi_ca.dll"))
        .context("build tools/msi-ca into the same target directory first")?;
    check_actions(
        &image,
        wix_arch,
        payload.test_build && hook == super::sign::SignHook::None,
    )?;
    let actions = payload.out.join("msi_ca.dll");
    fs::write(&actions, image)?;
    super::sign::run(hook, &actions)?;
    let msi = payload
        .out
        .join(format!("easytierpp-{}-{file_arch}.msi", payload.version));
    let source = source.to_str().context("output path is not UTF-8")?;
    let localizations = CULTURES
        .iter()
        .map(|(culture, _)| {
            let path =
                std::path::absolute(root.join(LOCALIZATION_DIR).join(format!("{culture}.wxl")))?;
            Ok(path
                .to_str()
                .context("localization path is not UTF-8")?
                .to_owned())
        })
        .collect::<Result<Vec<_>>>()?;
    let staging = payload.out.join("cultures");
    fs::create_dir_all(&staging)?;
    let mut built = Vec::new();
    for (culture, language) in CULTURES {
        let target = staging.join(format!("{culture}.msi"));
        let target_text = target.to_str().context("output path is not UTF-8")?;
        let mut args = vec![
            "build",
            "-acceptEula",
            WIX_EULA,
            "-arch",
            wix_arch,
            "-ext",
            UTIL_EXTENSION,
            "-ext",
            UI_EXTENSION,
            "-culture",
            culture,
        ];
        for localization in &localizations {
            args.extend(["-loc", localization.as_str()]);
        }
        args.extend(["-o", target_text, source]);
        let status = wix(&args).status().context("cannot run wix build")?;
        ensure!(
            status.success(),
            "wix build -culture {culture} failed ({status})"
        );
        built.push((target, language));
    }
    let ((base, _), localized) = built.split_first().context("no base culture")?;
    fs::copy(base, &msi)?;
    for (culture_msi, language) in localized {
        embed_language(root, &msi, culture_msi, *language)?;
    }
    fs::remove_dir_all(&staging)?;
    Ok(Some(msi))
}

/// Windows PowerShell under the Windows folder, not whichever
/// `powershell.exe` comes first on PATH (msg#5435).
fn windows_powershell(system_root: &Path) -> PathBuf {
    system_root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

fn powershell_script(root: &Path, name: &str) -> Result<Command> {
    let script = std::path::absolute(root.join(name))?;
    let system_root = std::env::var_os("SystemRoot").context("SystemRoot is not set")?;
    let powershell = windows_powershell(Path::new(&system_root));
    let mut command = Command::new(&powershell);
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
    Ok(command)
}

/// Runs `EMBED_SCRIPT` with Windows PowerShell, which every Windows has.
fn embed_language(root: &Path, msi: &Path, localized: &Path, language: u16) -> Result<()> {
    let mut command = powershell_script(root, EMBED_SCRIPT)?;
    command
        .arg("-Base")
        .arg(msi)
        .arg("-Localized")
        .arg(localized)
        .arg("-Language")
        .arg(language.to_string())
        .arg("-Out")
        .arg(msi);
    let status = command
        .status()
        .context("cannot run language embedding script")?;
    ensure!(
        status.success(),
        "{EMBED_SCRIPT} failed for language {language} ({status})"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload() -> Payload {
        Payload {
            triple: "x86_64-pc-windows-msvc".into(),
            version: "0.2.3".into(),
            core_version: "2.7.1".into(),
            core_files: vec![
                "easytier-core.exe".into(),
                "Packet.dll".into(),
                "WinDivert64.sys".into(),
                "wintun.dll".into(),
            ],
            dir: PathBuf::from("unused"),
            out: PathBuf::from("unused"),
            test_build: false,
        }
    }

    fn template() -> String {
        fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../packaging/windows/Product.wxs.tmpl"
        ))
        .unwrap()
    }

    #[test]
    fn the_template_renders_every_kernel_file_and_no_placeholder() {
        let text = render(
            &template(),
            &payload(),
            r"C:\b & c\payload",
            r"C:\r\app.ico",
            r"C:\r\skills",
            "host|ctl",
        )
        .unwrap();
        assert!(text.contains(r#"<Icon Id="ProductIcon" SourceFile="C:\r\app.ico" />"#));
        assert!(text.contains(r#"<Property Id="ARPPRODUCTICON" Value="ProductIcon" />"#));
        assert!(text.contains(r#"Version="0.2.3""#), "{text}");
        assert!(text.contains(r#"Id="EtdImages" Value="host|ctl""#));
        assert!(text.contains(r#"Id="EtdBundle" Value="2.7.1,easytier-core.exe,Packet.dll,WinDivert64.sys,wintun.dll""#));
        assert!(text.contains(r#"Name="2.7.1""#));
        assert!(text.contains(r#"Source="C:\b &amp; c\payload\edpp-host.exe""#));
        assert!(text.contains(r#"Source="C:\r\skills\edpp-ctl\SKILL.md""#));
        assert!(text.contains(r#"Source="C:\r\skills\edpp-ctl\references\apply-file.md""#));
        for name in &payload().core_files {
            let id = identifier(name);
            assert!(
                text.contains(&format!(
                    r#"<File Id="{id}" Source="C:\b &amp; c\payload\cores\2.7.1\{name}""#
                )),
                "{name} missing:\n{text}"
            );
        }
        assert!(!text.contains('@'));
    }

    #[test]
    fn the_ctl_component_manages_machine_path() {
        let text = template();
        let ctl = &text[text.find(r#"<Component Id="EtdCtl">"#).unwrap()..];
        let ctl = &ctl[..ctl.find("</Component>").unwrap()];
        assert!(
            ctl.contains(r#"<Environment Id="EdppCtlPath" Name="PATH" Value="[INSTALLFOLDER]""#)
        );
        assert!(ctl.contains(r#"Permanent="no" Part="last" Action="set" System="yes""#));
    }

    #[test]
    fn the_ui_component_registers_the_url_scheme() {
        let text = template();
        let ui = &text[text.find(r#"<Component Id="EtdUi">"#).unwrap()..];
        let ui = &ui[..ui.find("</Component>").unwrap()];
        for line in [
            r#"<RegistryKey Root="HKLM" Key="SOFTWARE\Classes\easytierpp">"#,
            r#"<RegistryValue Name="URL Protocol" Type="string" Value="" />"#,
            r#"<RegistryKey Key="shell\open\command">"#,
            r#"<RegistryValue Type="string" Value="&quot;[#EtdUi]&quot; &quot;%1&quot;" />"#,
        ] {
            assert!(ui.contains(line), "{line}");
        }
    }

    #[test]
    fn msi_does_not_create_the_hosts_private_boot_marker_parent() {
        let actions = include_str!("../../../tools/msi-ca/src/win32/machine.rs");
        for source in [template().as_str(), actions] {
            let source = source.to_ascii_lowercase();
            assert!(!source.contains(r"software\easytierpp\"));
            assert!(source.contains(r"software\easytierpp.package"));
        }
    }

    #[test]
    fn native_service_control_brackets_runtime_cleanup() {
        let text = template();
        for required in [
            r#"<ServiceInstall Id="HostRegistration" Name="edpp-host""#,
            r#"Arguments="run --mode service" Vital="yes""#,
            r#"Name="edpp-host" Stop="both""#,
            r#"Name="edpp-host" Start="install""#,
            r#"Action="VerifyServing" After="StartServices""#,
            r#"Action="RestoreStart" Before="StartServices""#,
            r#"Remove="uninstall" Wait="yes""#,
            r#"Action="RollbackManual" Before="PrepareService""#,
            r#"Action="PrepareService" Before="ValidateTarget""#,
            r#"Action="ValidateTarget" Before="StopPackage""#,
            r#"Action="InspectTarget" Before="InstallInitialize""#,
            r#"<Binary Id="ServiceActions" SourceFile="@ACTIONS@""#,
            r#"Id="InspectTarget" BinaryRef="ServiceActions" DllEntry="InspectTarget""#,
            r#"Action="StopPackage" Before="StopServices""#,
            r#"Action="CleanupRuntime" Before="DeleteServices""#,
            r#"Condition="(REMOVE~=&quot;ALL&quot;) AND NOT UPGRADINGPRODUCTCODE""#,
            r#"Action="ProtectPayload" Before="InstallServices""#,
            r#"AllowDowngrades="yes""#,
            r#"IgnoreLanguage="yes""#,
            r#"Scope="perMachine""#,
            "package-managed-service",
        ] {
            assert!(text.contains(required), "{required}");
        }
        for retired in [
            "WixQuietExec",
            "powershell.exe",
            "sc.exe",
            "Script=",
            "-EncodedCommand",
            "GZipStream",
            "scriptblock::Create",
            "RequireRollback",
            "MsiPreflight",
            "CheckInstalledRank",
            "ETD_SERVICE_PRESENT",
            "install --owner",
            "--only-owner",
            "--replace-legacy",
            "UpgradeHostService",
        ] {
            assert!(!text.contains(retired), "{retired}");
        }
        for action in text.split("<CustomAction ").skip(1) {
            let definition = action.split_once("/>").unwrap().0;
            if definition.contains("Execute=\"immediate\"") {
                continue;
            }
            assert!(definition.contains(r#"Impersonate="no""#));
            let name = definition.split('"').nth(1).unwrap();
            assert!(
                definition.contains(&format!(r#"BinaryRef="ServiceActions" DllEntry="{name}""#))
            );
            assert_eq!(
                definition.contains(r#"Return="ignore""#),
                definition.contains(r#"Id="CleanupRuntime""#)
            );
        }
        assert_eq!(text.matches("[ETD_ALLOW_USER]").count(), 1);
        assert!(text.contains(r#"Name="InitialUser" Type="string" Value="[ETD_ALLOW_USER]""#));
    }

    #[test]
    fn service_versions_order_prereleases_and_stable() {
        let versions = [
            "0.1.21",
            "0.2.0-beta.2",
            "0.2.0-beta.10",
            "0.2.0-rc.1",
            "0.2.0-rc.99",
            "0.2.0",
            "0.2.1-beta.1",
            "0.10.0",
        ];
        for [older, newer] in versions.array_windows() {
            assert!(service_rank(older).unwrap() < service_rank(newer).unwrap());
        }
        assert!(service_rank("0.2.0-preview.1").is_err());
    }

    #[test]
    fn the_wizard_respects_the_admin_folder_and_launches_unelevated() {
        let text = template();
        for dialog in [
            "InstallDirDlg",
            "BrowseDlg",
            "LicenseAgreementDlg",
            "WelcomeEulaDlg",
            "WIXUI_INSTALLDIR",
        ] {
            assert!(!text.contains(&format!("\"{dialog}\"")), "{dialog}");
            assert!(!text.contains(&format!("[{dialog}]")), "{dialog}");
        }
        assert!(text.contains(r#"<UIRef Id="WixUI_Common" />"#));
        assert!(!text.contains("<SetDirectory "));
        assert!(text.contains(r#"Name="InstallDir" Type="string" Value="[INSTALLFOLDER]""#));
        assert!(text.contains("ETD_PREVIOUS_FOLDER AND (Installed OR NOT INSTALLFOLDER)"));
        assert!(!text.contains("Secure=\"yes\""));
        // The checkbox exists only for an unelevated client, and Finish
        // launches only then, only on a first install or upgrade.
        assert!(text.contains(
            r#"Sequence="ui" Before="CostInitialize" Condition="NOT MsiRunningElevated""#
        ));
        assert!(text.contains(
            r#"Condition="WIXUI_EXITDIALOGOPTIONALCHECKBOX = 1 AND WIXUI_EXITDIALOGOPTIONALCHECKBOXTEXT AND NOT Installed AND NOT MsiRunningElevated""#
        ));
        assert!(text.contains(
            r#"DllEntry="WixShellExec" Execute="immediate" Impersonate="yes" Return="ignore""#
        ));
        assert!(text.contains(r#"<Property Id="WixShellExecTarget" Value="[#EtdUi]" />"#));
        assert_eq!(text.matches(r#"Event="DoAction""#).count(), 1);
    }

    fn strings(culture: &str) -> Vec<(String, String)> {
        let path = format!(
            "{}/../{LOCALIZATION_DIR}/{culture}.wxl",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(&format!(r#"Culture="{culture}""#)), "{path}");
        text.split("<String Id=\"")
            .skip(1)
            .map(|entry| {
                let (id, rest) = entry.split_once('"').unwrap();
                let value = rest.split_once("Value=\"").unwrap().1;
                (id.to_owned(), value.split_once('"').unwrap().0.to_owned())
            })
            .collect()
    }

    #[test]
    fn every_culture_defines_the_templates_strings_in_product_terms() {
        let text = template();
        let used: BTreeSet<&str> = text
            .split("!(loc.")
            .skip(1)
            .map(|rest| rest.split_once(')').unwrap().0)
            // The UI extension owns the welcome and failure dialogs.
            .chain(["WelcomeDlgDescription", "FatalErrorDescription1"])
            .collect();
        // "background service", never the internal names.
        let forbidden = [
            (
                "en-US",
                &["host", "hosts", "system service", "core", "adapter"][..],
            ),
            ("zh-CN", &["宿主", "系统服务", "适配器", "host"][..]),
        ];
        for (culture, language) in CULTURES {
            let strings = strings(culture);
            let ids: BTreeSet<&str> = strings.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(ids, used, "{culture}.wxl ids differ from the template's");
            let lang = strings
                .iter()
                .find(|(id, _)| id == "ProductLanguage")
                .unwrap();
            assert_eq!(lang.1, language.to_string());
            let terms = forbidden.iter().find(|(c, _)| *c == culture).unwrap().1;
            for (id, value) in &strings {
                let visible = value.to_lowercase();
                let words = format!(
                    " {} ",
                    visible
                        .split(|c: char| !c.is_alphanumeric())
                        .collect::<Vec<_>>()
                        .join(" ")
                );
                for term in terms {
                    let found = if term.is_ascii() {
                        words.contains(&format!(" {term} "))
                    } else {
                        visible.contains(term)
                    };
                    assert!(!found, "{culture} {id}: {term:?} in {value:?}");
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_powershell_is_taken_from_the_windows_folder() {
        assert_eq!(
            windows_powershell(Path::new(r"C:\Windows")),
            PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
        );
    }

    #[test]
    fn an_at_sign_in_the_payload_path_is_not_a_placeholder() {
        let text = render(
            &template(),
            &payload(),
            r"C:\Users\me@example\payload",
            "i@c.ico",
            r"C:\Users\me@example\skills",
            "host|ctl",
        )
        .unwrap();
        assert!(text.contains(r"C:\Users\me@example\payload\edpp-host.exe"));
        let broken = template().replace("@CORE_VERSION@", "@CORE_VERSIONS@");
        assert!(render(&broken, &payload(), "C:\\p", "i.ico", "C:\\s", "host|ctl").is_err());
    }

    #[test]
    fn the_subsystem_is_read_from_the_pe_header() {
        let mut image = vec![0u8; 0x200];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        image[0x80..0x84].copy_from_slice(b"PE\0\0");
        image[0x80 + 24 + 68..0x80 + 24 + 70].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(pe_subsystem(&image).unwrap(), GUI_SUBSYSTEM);
        image[0x80 + 24 + 68] = 3;
        assert_eq!(pe_subsystem(&image).unwrap(), 3);
        assert!(pe_subsystem(&image[..0x90]).is_err());
        assert!(pe_subsystem(b"not a program").is_err());
    }

    #[test]
    fn action_dll_must_match_the_target_and_exclude_the_block_fixture() {
        let mut image = vec![0; 512];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        image[0x80..0x84].copy_from_slice(b"PE\0\0");
        image[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        assert!(check_actions(&image, "x64", false).is_err());
        image[0x96..0x98].copy_from_slice(&0x2000u16.to_le_bytes());
        check_actions(&image, "x64", false).unwrap();
        assert!(check_actions(&image, "arm64", true).is_err());
        image.extend_from_slice(b"ETD-CI-BLOCK-FIXTURE");
        assert!(check_actions(&image, "x64", false).is_err());
        check_actions(&image, "x64", true).unwrap();
    }

    #[test]
    fn msi_versions_fit_windows_installer() {
        assert_eq!(msi_version("0.1.0").unwrap(), "0.1.0");
        assert_eq!(msi_version("255.255.65535").unwrap(), "255.255.65535");
        assert_eq!(msi_version("0.2.0-beta.1").unwrap(), "0.2.0.1");
        assert_eq!(msi_version("0.2.0-beta.99").unwrap(), "0.2.0.99");
        assert_eq!(msi_version("0.2.0-rc.1").unwrap(), "0.2.0.101");
        assert!(msi_version("256.0.0").is_err());
        assert!(msi_version("0.256.0").is_err());
        assert!(msi_version("0.0.65536").is_err());
    }

    #[test]
    fn colliding_bundle_identifiers_are_refused() {
        let mut payload = payload();
        payload.core_files = vec!["a-b.dll".into(), "a_b.dll".into()];
        assert!(render(&template(), &payload, "C:\\p", "i.ico", "C:\\s", "host|ctl").is_err());
    }
}
