//! Build-time invariants for Windows executable resources.
#[path = "../../../packaging/windows/resources.rs"]
mod resources;

#[test]
fn windows_file_versions_follow_the_installer_rank() {
    use resources::file_version;

    assert_eq!(file_version("0.2.0-beta.7"), Some([0, 2, 0, 7]));
    assert_eq!(file_version("0.2.0-rc.1"), Some([0, 2, 0, 101]));
    assert_eq!(file_version("0.2.0"), Some([0, 2, 0, 200]));
    for invalid in [
        "1.2",
        "0.2.65536",
        "1.2.3.4",
        "1.2.3-beta.100",
        "1.2.3-rc.0",
    ] {
        assert_eq!(file_version(invalid), None);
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
