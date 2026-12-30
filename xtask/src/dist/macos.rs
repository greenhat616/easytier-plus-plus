//! Render the two PKG components from the verified payload. Keep runtime
//! directories out of the BOM so repairs cannot replace the ledger.

use super::{Payload, copy_file, placeholders, sign::SignHook};
use anyhow::{Result, ensure};
use std::fs;
use std::path::{Path, PathBuf};

fn render(root: &Path, payload: &Payload, stage: &Path) -> Result<()> {
    let source = root.join("packaging/macos");
    let service = stage.join("service/Library/Application Support/easytierpp");
    let launch = stage.join("service/Library/LaunchDaemons");
    let app = stage.join("gui/Easytier++.app/Contents");
    let scripts = stage.join("scripts");
    let cores = Path::new("cores").join(&payload.core_version);
    for dir in [
        &service.join(&cores),
        &launch,
        &app.join("MacOS"),
        &app.join("Resources"),
        &scripts,
        &stage.join("gui-scripts"),
    ] {
        fs::create_dir_all(dir)?;
    }
    for name in ["edpp-host", "edpp-ctl"] {
        copy_file(&payload.dir.join(name), &service.join(name))?;
    }
    for name in &payload.core_files {
        copy_file(
            &payload.dir.join(&cores).join(name),
            &service.join(&cores).join(name),
        )?;
    }
    fs::write(service.join("package-managed-service"), [])?;
    fs::write(service.join("package-version"), &payload.version)?;
    copy_file(&payload.dir.join("edpp-ui"), &app.join("MacOS/edpp-ui"))?;
    copy_file(
        &root.join("packaging/assets/icons/app.icns"),
        &app.join("Resources/app.icns"),
    )?;
    copy_file(
        &source.join("edpp-host.plist"),
        &launch.join("edpp-host.plist"),
    )?;
    let common = fs::read_to_string(source.join("common.sh"))?;
    for (name, output) in [
        ("Info.plist", app.join("Info.plist")),
        ("preinstall", scripts.join("preinstall")),
        ("postinstall", scripts.join("postinstall")),
        ("gui-postinstall", stage.join("gui-scripts/postinstall")),
        ("uninstall", stage.join("uninstall")),
    ] {
        let rendered = fs::read_to_string(source.join(name))?
            .replace("@COMMON@", &common)
            .replace("@VERSION@", &payload.version)
            .replace(
                "@RELEASE@",
                payload.version.split('-').next().unwrap_or_default(),
            )
            .replace("@SHA@", &payload.core_version);
        ensure!(
            placeholders(&rendered).is_empty(),
            "unresolved PKG token in {name}"
        );
        fs::write(output, rendered)?;
    }
    Ok(())
}

pub(super) fn package(
    root: &Path,
    payload: &Payload,
    dry_run: bool,
    hook: SignHook,
) -> Result<Option<PathBuf>> {
    let stage = payload.out.join("pkg");
    if stage.try_exists()? {
        fs::remove_dir_all(&stage)?;
    }
    render(root, payload, &stage)?;
    if dry_run {
        return Ok(None);
    }
    build(root, payload, &stage, hook).map(Some)
}

#[cfg(not(target_os = "macos"))]
fn build(_: &Path, _: &Payload, _: &Path, _: SignHook) -> Result<PathBuf> {
    anyhow::bail!("PKG creation requires macOS")
}

#[cfg(target_os = "macos")]
fn build(root: &Path, payload: &Payload, stage: &Path, hook: SignHook) -> Result<PathBuf> {
    let arch = payload.triple.split('-').next().unwrap_or_default();
    ensure!(
        arch == std::env::consts::ARCH,
        "build a PKG on its target architecture"
    );
    let name = format!("easytierpp-{}-{arch}.pkg", payload.version);
    let status = std::process::Command::new("/bin/bash")
        .arg(root.join("packaging/macos/build.sh").canonicalize()?)
        .arg(&payload.version)
        .arg(&name)
        .arg(if hook == SignHook::DeveloperId {
            "sign"
        } else {
            "none"
        })
        .current_dir(stage)
        .status()?;
    ensure!(status.success(), "PKG build failed ({status})");
    Ok(payload.out.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkg_separates_application_service_and_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("payload");
        let hash = "a".repeat(64);
        let core = format!("cores/{hash}/easytier-core");
        fs::create_dir_all(dir.join("cores").join(&hash)).unwrap();
        for name in ["edpp-host", "edpp-ctl", "edpp-ui", &core] {
            fs::write(dir.join(name), name).unwrap();
        }
        let payload = Payload {
            triple: "aarch64-apple-darwin".into(),
            version: "0.2.0-rc.1".into(),
            core_version: hash,
            core_files: vec!["easytier-core".into()],
            dir,
            out: tmp.path().into(),
            test_build: false,
        };
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        package(root, &payload, true, SignHook::None).unwrap();
        let stage = tmp.path().join("pkg");
        let service = stage.join("service/Library/Application Support/easytierpp");
        assert_eq!(fs::read_to_string(service.join(&core)).unwrap(), core);
        assert_eq!(
            fs::metadata(service.join("package-managed-service"))
                .unwrap()
                .len(),
            0
        );
        assert!(
            stage
                .join("gui/Easytier++.app/Contents/MacOS/edpp-ui")
                .is_file()
        );
        for name in ["state", "run", "edpp-ui"] {
            assert!(!service.join(name).exists());
        }
        let uninstall = fs::read_to_string(stage.join("uninstall")).unwrap();
        assert!(uninstall.contains(&payload.core_version));
        assert!(
            uninstall.find("cleanup-runtime").unwrap()
                < uninstall.find("pkgutil --forget").unwrap()
        );
    }
}
