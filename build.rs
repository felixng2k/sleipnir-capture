use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }

    println!("cargo:rerun-if-changed=src/sleipnir.rc");
    println!("cargo:rerun-if-changed=src/sleipnir.ico");

    let resource =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR")).join("sleipnir.res");
    let status = Command::new("rc.exe")
        .args(["/nologo", "/fo"])
        .arg(&resource)
        .arg("src/sleipnir.rc")
        .status()
        .expect("Run Cargo from a Windows SDK developer terminal with rc.exe on PATH");
    assert!(status.success(), "Could not compile the application icon");

    println!(
        "cargo:rustc-link-arg-bin=SleipnirCapture={}",
        resource.display()
    );
}
