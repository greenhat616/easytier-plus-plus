//! Build-time invariants for Windows executable resources.
#[path = "../../../packaging/windows/resources.rs"]
mod resources;

#[test]
fn windows_product_versions_follow_the_installer_rank() {
    use resources::product_version;

    assert_eq!(product_version("0.2.0-beta.7"), Some([0, 2, 0, 7]));
    assert_eq!(product_version("0.2.0-rc.1"), Some([0, 2, 0, 101]));
    assert_eq!(product_version("0.2.0"), Some([0, 2, 0, 200]));
    for invalid in [
        "1.2",
        "0.2.65536",
        "1.2.3.4",
        "1.2.3-beta.100",
        "1.2.3-rc.0",
    ] {
        assert_eq!(product_version(invalid), None);
    }
}

#[test]
fn msi_key_files_allow_downgrades_without_losing_release_metadata() {
    for bin in ["edpp-host", "edpp-ui", "edpp-ctl"] {
        for (version, product, flags) in [
            ("0.2.0", "0,2,0,200", 0),
            ("0.2.0-rc.1", "0,2,0,101", 2),
            ("0.1.1", "0,1,1,200", 0),
            ("0.1.0", "0,1,0,200", 0),
        ] {
            let rc = resources::resource_script(bin, "Test", version);
            assert!(
                rc.lines().any(|line| line == "FILEVERSION 0,0,0,0"),
                "{bin} {version}"
            );
            assert!(rc.contains(&format!("PRODUCTVERSION {product}\n")));
            assert!(rc.contains(&format!("FILEFLAGS {flags}\n")));
            let display = product.replace(',', ".");
            assert!(rc.contains(&format!(r#"VALUE "FileVersion", "{display}""#)));
            assert!(rc.contains(&format!(r#"VALUE "ProductVersion", "{version}""#)));
        }
    }
}

#[test]
fn desktop_and_console_manifests_preserve_caller_privileges() {
    for xml in [
        include_str!("../../../packaging/windows/console.manifest.xml"),
        include_str!("../../etd-ui/app.manifest.xml"),
    ] {
        assert!(xml.contains(r#"requestedExecutionLevel level="asInvoker" uiAccess="false""#));
        assert!(xml.contains(r#"supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}""#));
    }
}
