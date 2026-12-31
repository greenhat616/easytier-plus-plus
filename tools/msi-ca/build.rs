//! Embed Explorer metadata and restrict native imports to System32.
fn main() {
    println!("cargo:rerun-if-changed=version.rc");
    println!("cargo:rerun-if-env-changed=ETD_BUILD_VERSION");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version =
        std::env::var("ETD_BUILD_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into());
    let release = version
        .split('-')
        .next()
        .expect("version")
        .split('.')
        .map(|n| {
            n.parse::<u16>()
                .expect("numeric release version")
                .to_string()
        })
        .collect::<Vec<_>>();
    assert!(
        release.len() == 3
            && version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
    );
    let file = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo output"))
        .join("version.rc");
    std::fs::write(
        &file,
        include_str!("version.rc")
            .replace("@NUM@", &release.join(","))
            .replace("@VERSION@", &version),
    )
    .expect("write version resource");
    embed_resource::compile_for_cdylib(file, embed_resource::NONE)
        .manifest_required()
        .expect("compile VERSIONINFO");
    println!("cargo:rustc-link-arg-cdylib=/DEPENDENTLOADFLAG:0x800");
}
