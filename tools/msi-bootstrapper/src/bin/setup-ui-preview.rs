//! Standalone safe UI previewer for `msi-bootstrapper`.
//! Never invokes MSI, UAC, registry writes, or system services.
#![windows_subsystem = "windows"]

fn main() {
    let code = match msi_bootstrapper::win32::preview() {
        Ok(c) | Err(c) => c as i32,
    };
    std::process::exit(code);
}
