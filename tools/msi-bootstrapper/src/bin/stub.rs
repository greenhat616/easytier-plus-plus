//! Interactive, elevated worker and unattended entry point.
#![windows_subsystem = "windows"]
fn main() {
    std::process::exit(msi_bootstrapper::win32::run().unwrap_or(1620) as i32)
}
