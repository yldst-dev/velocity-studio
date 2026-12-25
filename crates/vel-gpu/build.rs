use std::path::PathBuf;
use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    if let Ok(output) = Command::new("clang").arg("--print-resource-dir").output()
        && output.status.success()
    {
        let dir = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let darwin_lib = PathBuf::from(dir).join("lib").join("darwin");
        if darwin_lib.join("libclang_rt.osx.a").is_file() {
            println!("cargo:rustc-link-search=native={}", darwin_lib.display());
            println!("cargo:rustc-link-lib=static=clang_rt.osx");
        }
    }
}
