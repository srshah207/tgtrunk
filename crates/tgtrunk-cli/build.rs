// Configures Windows 8 MiB stack reserve and copies `tdlib-rs` runtime DLLs beside binaries.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../tgtrunk-cli/build.rs");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_os == "windows" {
        match target_env.as_str() {
            "gnu" => println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608"),
            "msvc" => println!("cargo:rustc-link-arg-bins=/STACK:8388608"),
            _ => {}
        }
        copy_windows_tdlib_dlls();
    }
}

fn copy_windows_tdlib_dlls() {
    let Some(out_dir) = std::env::var_os("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    let Some(build_dir) = out_dir
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
    else {
        return;
    };
    let Some(profile_dir) = build_dir.parent() else {
        return;
    };
    let Some(bin_dir) = find_newest_tdlib_bin_dir(build_dir) else {
        println!(
            "cargo:warning=could not locate tdlib-rs DLLs under {}",
            build_dir.display()
        );
        return;
    };
    println!("cargo:rerun-if-changed={}", bin_dir.display());
    let Ok(entries) = fs::read_dir(&bin_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let src = entry.path();
        if !src
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
        {
            continue;
        }
        let Some(file_name) = src.file_name() else {
            continue;
        };
        let dst = profile_dir.join(file_name);
        if should_skip_copy(&src, &dst) {
            continue;
        }
        if let Err(err) = fs::copy(&src, &dst) {
            println!(
                "cargo:warning=failed to copy '{}' to '{}': {err}",
                src.display(),
                dst.display()
            );
        }
    }
}

fn find_newest_tdlib_bin_dir(build_dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    let Ok(top_entries) = fs::read_dir(build_dir) else {
        return None;
    };
    for entry in top_entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Support both Cargo 1.100 (`tdlib-rs/<hash>`) and classic (`tdlib-rs-<hash>`) layouts.
        if name == "tdlib-rs" {
            if let Ok(hashes) = fs::read_dir(&path) {
                for hash_entry in hashes.flatten() {
                    record_if_tdlib_bin(&mut best, hash_entry.path());
                }
            }
        } else if name.starts_with("tdlib-rs-") {
            record_if_tdlib_bin(&mut best, path);
        }
    }
    best.map(|(_, path)| path)
}

fn record_if_tdlib_bin(best: &mut Option<(SystemTime, PathBuf)>, hash_dir: PathBuf) {
    let bin_dir = hash_dir.join("out").join("tdlib").join("bin");
    let tdjson = bin_dir.join("tdjson.dll");
    let Ok(meta) = fs::metadata(&tdjson) else {
        return;
    };
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    if best.as_ref().is_none_or(|(prev, _)| modified > *prev) {
        *best = Some((modified, bin_dir));
    }
}

fn should_skip_copy(src: &Path, dst: &Path) -> bool {
    let (Ok(src_meta), Ok(dst_meta)) = (fs::metadata(src), fs::metadata(dst)) else {
        return false;
    };
    let same_size = src_meta.len() == dst_meta.len();
    let dst_not_older = match (src_meta.modified(), dst_meta.modified()) {
        (Ok(src_time), Ok(dst_time)) => dst_time >= src_time,
        _ => false,
    };
    same_size && dst_not_older
}
