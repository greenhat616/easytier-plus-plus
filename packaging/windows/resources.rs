//! Windows resources shared by the three product binaries' build scripts.

// Keep the fourth word in service_rank order so a stable build sorts after
// its release candidates when Windows Installer compares versioned files.
pub(super) fn file_version(version: &str) -> Option<[u16; 4]> {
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
    let [major, minor, patch, revision] =
        file_version(&version).expect("expected a release, beta.N or rc.N version");
    let fixed = format!("{major},{minor},{patch},{revision}");
    let flags = if revision < 200 { 2 } else { 0 }; // VS_FF_PRERELEASE
    // The UI already supplies a manifest with GPUI-specific settings.
    let manifest = if bin == "edpp-ui" {
        ""
    } else {
        println!("cargo:rerun-if-changed=../../packaging/windows/console.manifest.xml");
        r#"1 24 "../../packaging/windows/console.manifest.xml""#
    };
    let rc = format!(
        r#"{manifest}
1 VERSIONINFO
FILEVERSION {fixed}
PRODUCTVERSION {fixed}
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
    );
    let path =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory")).join("version.rc");
    fs::write(&path, rc).expect("write Windows version resource");
    embed_resource::compile_for(path, [bin], embed_resource::NONE)
        .manifest_required()
        .expect("compile Windows executable resources");
}
