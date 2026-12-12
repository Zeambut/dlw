use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/dlw.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_path = manifest_dir.join("assets").join("app.rc");
    let res_path = out_dir.join("app.res");

    let rc_bin = env::var("RC").unwrap_or_else(|_| "llvm-rc".to_string());
    let status = Command::new(&rc_bin)
        .arg("/FO")
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .unwrap_or_else(|e| panic!("failed to run {rc_bin} to compile Windows icon resource: {e}"));

    assert!(status.success(), "{rc_bin} failed with status {status}");
    println!("cargo:rustc-link-arg-bins={}", res_path.display());
}
