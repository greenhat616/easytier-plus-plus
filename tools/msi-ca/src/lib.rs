//! Standalone Windows Installer actions. The only public interface is the MSI ABI.
#![cfg(windows)]
mod diagnostic;
mod policy;
mod win32;

// Errors crossing into MSI are fixed messages. Never include user strings or paths.
type Result<T> = std::result::Result<T, &'static str>;

fn require(ok: bool, reason: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(reason) }
}
