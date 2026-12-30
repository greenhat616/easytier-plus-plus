//! Windows-only standalone workspace. No frozen product interfaces.
mod diagnostic;
mod model;
#[cfg(windows)]
pub mod win32;
