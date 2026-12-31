//! Disposable runner only. The first record must reach Setup before it opens the gate.
use std::io::Write;
use std::process::ExitCode;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject,
};
use windows_sys::w;

fn main() -> ExitCode {
    // SAFETY: fixed terminated event name, no inherited handles.
    let gate = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, w!("Global\\SetupFixture")) };
    let passed = |ms| {
        // SAFETY: the gate stays open throughout the wait.
        unsafe { WaitForSingleObject(gate, ms) == WAIT_OBJECT_0 }
    };
    let result = if !gate.is_null() && passed(0) {
        0
    } else {
        println!(
            "blocking: candidate win.firewall_rule firewall rule EasyTier etd-403c2d4b - TCP Protocol (Inbound); recorded as 00000000000000000777, present without a matching identity"
        );
        if std::io::stdout().flush().is_err() || (!gate.is_null() && !passed(90000)) {
            8
        } else {
            eprintln!(
                "blocking: candidate win.firewall_rule firewall rule EasyTier etd-403c2d4b - TCP Protocol (Outbound); recorded as 00000000000000000778, present without a matching identity"
            );
            if gate.is_null() { 9 } else { 11 }
        }
    };
    if !gate.is_null() {
        // SAFETY: sole owned event handle, no further waits.
        unsafe { CloseHandle(gate) };
    }
    ExitCode::from(result)
}
