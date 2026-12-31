//! Embed Windows executable metadata in the CLI.

#[cfg(windows)]
#[path = "../../packaging/windows/resources.rs"]
mod resources;

fn main() {
    #[cfg(windows)]
    resources::embed("edpp-ctl", "Command Line");
}
