//! Keep the same DPI and elevation contract before and after packing.
fn main() {
    println!("cargo:rerun-if-changed=stub.manifest");
    println!("cargo:rustc-link-arg-bin=stub=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=stub=/MANIFESTINPUT:{}/stub.manifest",
        env!("CARGO_MANIFEST_DIR")
    );
    println!("cargo:rustc-link-arg-bin=stub=/DEPENDENTLOADFLAG:0x800");
}
