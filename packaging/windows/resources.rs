//! Windows resources shared by the three product binaries' build scripts.

// The numeric product version follows service_rank, including prereleases.
pub(super) fn product_version(version: &str) -> Option<[u16; 4]> {
    let (release, revision) = match version.split_once('-') {
        None => (version, 200),
        Some((release, pre)) => {
            let (tag, n) = pre.split_once('.')?;
            let n = n.parse::<u16>().ok().filter(|n| (1..=99).contains(n))?;
            let revision = match tag {
                "beta" => n,
                "rc" => 100 + n,
                _ => return None,
            };
            (release, revision)
        }
    };
    let mut parts = release.split('.');
    let mut number = || parts.next()?.parse::<u16>().ok();
    let fields = [number()?, number()?, number()?, revision];
    parts.next().is_none().then_some(fields)
}

#[cfg(not(test))]
pub(super) fn embed(bin: &str, description: &str) {
    use std::{env, fs, path::PathBuf};

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-env-changed=ETD_BUILD_VERSION");
    let version =
        env::var("ETD_BUILD_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").into());
    if bin != "edpp-ui" {
        println!("cargo:rerun-if-changed=../../packaging/windows/console.manifest.xml");
    }
    let path =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory")).join("version.rc");
    fs::write(&path, resource_script(bin, description, &version))
        .expect("write Windows version resource");
    embed_resource::compile_for(path, [bin], embed_resource::NONE)
        .manifest_required()
        .expect("compile Windows executable resources");
}

pub(super) fn resource_script(bin: &str, description: &str, version: &str) -> String {
    let [major, minor, patch, revision] =
        product_version(version).expect("expected a release, beta.N or rc.N version");
    let flags = if revision < 200 { 2 } else { 0 }; // VS_FF_PRERELEASE
    // The UI already supplies a manifest with GPUI-specific settings.
    let manifest = if bin == "edpp-ui" {
        ""
    } else {
        r#"1 24 "../../packaging/windows/console.manifest.xml""#
    };
    // All three executables are MSI component key files. CostFinalize runs
    // before RemoveExistingProducts and skips the entire component if the
    // installed key file is newer. Keep the binary FILEVERSION neutral across
    // releases, including patch downgrades. Explorer still gets the release
    // from the string table and the numeric PRODUCTVERSION.
    format!(
        r#"{manifest}
1 VERSIONINFO
FILEVERSION 0,0,0,0
PRODUCTVERSION {major},{minor},{patch},{revision}
FILEFLAGSMASK 0x3f
FILEFLAGS {flags}
FILEOS 0x40004
FILETYPE 1
FILESUBTYPE 0
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Easytier++"
            VALUE "FileDescription", "Easytier++ {description}"
            VALUE "FileVersion", "{major}.{minor}.{patch}.{revision}"
            VALUE "InternalName", "{bin}"
            VALUE "LegalCopyright", "Copyright (C) Easytier++ contributors"
            VALUE "OriginalFilename", "{bin}.exe"
            VALUE "ProductName", "Easytier++"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    )
}
