// Prevents additional console window on Windows in release
#![windows_subsystem = "windows"]

fn main() {
    #[cfg(windows)]
    if vivian_lib::run_recovery_supervisor() {
        return;
    }
    vivian_lib::run()
}
