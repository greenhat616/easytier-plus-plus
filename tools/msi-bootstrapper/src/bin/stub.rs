//! Interactive, elevated worker and unattended entry point.
#![windows_subsystem = "windows"]
fn main() {
    std::process::exit(exit_code(msi_bootstrapper::win32::run()))
}

fn exit_code(result: Result<u32, u32>) -> i32 {
    match result {
        Ok(code) | Err(code) => code as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::exit_code;

    #[test]
    fn preserves_preflight_errors_and_msi_results() {
        for code in [1638, 740, 1605, 1620, 1639] {
            assert_eq!(exit_code(Err(code)), code as i32);
        }
        for code in [0, 1602, 1603, 1641, 3010] {
            assert_eq!(exit_code(Ok(code)), code as i32);
        }
    }
}
