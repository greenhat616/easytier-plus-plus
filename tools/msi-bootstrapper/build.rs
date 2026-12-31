//! Keep the same PerMonitorV2 DPI, Common Controls v6, and elevation contract
//! on both `stub` and the standalone dummy installer binary.
fn main() {
    println!("cargo:rerun-if-changed=stub.manifest");
    let manifest = format!("{}/stub.manifest", env!("CARGO_MANIFEST_DIR"));
    for bin in ["stub", "setup-ui-preview"] {
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFESTINPUT:{manifest}");
        println!("cargo:rustc-link-arg-bin={bin}=/DEPENDENTLOADFLAG:0x800");
    }
}
