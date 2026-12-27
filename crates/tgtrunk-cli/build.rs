//! Raises Windows main-thread stack reserve to 8 MiB to match Linux/macOS for large `tdlib-rs` types.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_os == "windows" {
        match target_env.as_str() {
            "gnu" => println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608"),
            "msvc" => println!("cargo:rustc-link-arg-bins=/STACK:8388608"),
            _ => {}
        }
    }
}
