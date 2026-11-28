#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod windows;

#[cfg(windows)]
fn main() {
    windows::run();
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("SleipnirCapture's desktop interface currently supports Windows.");
    std::process::ExitCode::FAILURE
}
