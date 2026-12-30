//! Offline resource packer.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    msi_bootstrapper::win32::pack()
}
