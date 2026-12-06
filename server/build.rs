// macOS: compile the Swift capture/encode helper and hand its path to the server.
use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=mac/capture.swift");
    let out = format!("{}/capture", std::env::var("OUT_DIR").unwrap());
    let ok = Command::new("swiftc")
        .args(["-O", "mac/capture.swift", "-o", &out])
        .status()
        .expect("swiftc not found (install Xcode command line tools)")
        .success();
    assert!(ok, "swiftc failed on mac/capture.swift");
    println!("cargo:rustc-env=CAPTURE_BIN={out}");
}
