#[cfg(windows)]
#[path = "../../packaging/windows/resources.rs"]
mod resources;

use std::{
    env,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

/// Read repository metadata at build time, never from the running UI.
fn git(args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x08000000);
    }
    let output = command.args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn build_info() {
    println!("cargo:rerun-if-env-changed=ETD_BUILD_VERSION");
    let version =
        env::var("ETD_BUILD_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into());
    println!("cargo:rustc-env=ETD_UI_VERSION={version}");
    let target = env::var("TARGET").expect("Cargo supplies TARGET");
    println!("cargo:rustc-env=ETD_UI_TARGET={target}");
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("build clock is after the Unix epoch")
        .as_secs();
    println!("cargo:rustc-env=ETD_UI_BUILD_SECONDS={time}");

    // Follow HEAD and its current reference in both regular and linked worktrees.
    // Also watch packed-refs when present (Git may pack the current reference).
    let reference = git(&["symbolic-ref", "-q", "HEAD"]);
    for name in ["HEAD", "packed-refs"]
        .into_iter()
        .chain(reference.as_deref())
    {
        if let Some(path) = git(&["rev-parse", "--git-path", name])
            && std::path::Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let commit = git(&["rev-parse", "--short=12", "HEAD"]).unwrap_or_default();
    println!("cargo:rustc-env=ETD_UI_COMMIT={commit}");
}

/// The UI runs on the process's main thread. Windows reserves 1 MiB for it
/// by default, macOS and Linux 8 MiB; GPUI's element tree plus a large leaf
/// render frame came close to 1 MiB in debug builds. Reserve 8 MiB on
/// Windows too (address space only; pages are committed as the stack grows).
const MAIN_STACK_RESERVE: u32 = 8 * 1024 * 1024;

fn main() {
    build_info();
    #[cfg(windows)]
    resources::embed("edpp-ui", "Desktop");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app-manifest.rc");
    println!("cargo:rerun-if-changed=app.manifest.xml");
    println!("cargo:rerun-if-changed=../../packaging/assets/icons/app.ico");

    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // GPUI Fast delegates the manifest to the host. Kit 0.12 no longer
        // builds gpui-pre as a side effect of choosing Fast. TaskDialogIndirect
        // imports Common Controls v6, so tests/examples need the manifest too.
        embed_resource::compile_for_everything("app-manifest.rc", embed_resource::NONE)
            .manifest_required()
            .expect("failed to compile Windows application manifest");
        embed_resource::compile("app.rc", embed_resource::NONE)
            .manifest_required()
            .expect("failed to compile Windows icon resource app.rc");
    }

    // The target, not the host that runs this build script, decides the
    // linker flag. Only the edpp-ui binary and the gallery example run a UI.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let flag = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => Some(format!("/STACK:{MAIN_STACK_RESERVE}")),
            Ok("gnu") => Some(format!("-Wl,--stack,{MAIN_STACK_RESERVE}")),
            _ => None,
        };
        if let Some(flag) = flag {
            println!("cargo:rustc-link-arg-bin=edpp-ui={flag}");
            println!("cargo:rustc-link-arg-examples={flag}");
        }
    }
}
