//! Embed the pinned `llama-server` into Basher for development and testing.
//!
//! `scripts/build-llama.sh` writes the artifact to `dist/llama/<commit>/<platform>/`
//! and points `dist/llama/current` at it. This script copies that binary into
//! `OUT_DIR` and exposes its path to the crate, which `include_bytes!` embeds.
//! A normal `cargo build` without that artifact still works: an empty stub is
//! embedded instead, and the runtime treats a zero-length payload as "no
//! bundled server" and falls back to an installed/package-provided binary.
//!
//! Release packaging (DMG/deb/MSI) will ship `llama-server` as a separate file;
//! that path is resolved first at runtime, so embedding is only the testing
//! source of truth (card 041, DC-053).

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=BASHER_LLAMA_SERVER");

    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default());
    let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
    let dest = out_dir.join(format!("llama-server{exe_suffix}"));

    let source = env::var_os("BASHER_LLAMA_SERVER")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            let current = manifest.join("dist").join("llama").join("current");
            let candidate = current.join(format!("llama-server{exe_suffix}"));
            candidate.is_file().then_some(candidate)
        });

    let build_info = source
        .as_deref()
        .and_then(|path| path.parent())
        .and_then(|dir| fs::read_to_string(dir.join("BUILD-INFO")).ok())
        .unwrap_or_else(|| "development build".to_owned());

    match source {
        Some(path) if fs::metadata(&path).is_ok_and(|meta| meta.len() > 0) => {
            if let Err(err) = fs::copy(&path, &dest) {
                panic!(
                    "build.rs: failed to copy {} to {}: {err}",
                    path.display(),
                    dest.display()
                );
            }
            println!("cargo:rerun-if-changed={}", path.display());
            println!("cargo:rustc-env=BASHER_LLAMA_BUILD={build_info}");
        }
        _ => {
            if let Err(err) = fs::write(&dest, b"") {
                panic!("build.rs: failed to write {}: {err}", dest.display());
            }
            println!("cargo:rustc-env=BASHER_LLAMA_BUILD=unavailable");
        }
    }

    println!(
        "cargo:rustc-env=BASHER_LLAMA_SERVER_BYTES={}",
        dest.display()
    );

    // Watch the artifact location even when it does not exist yet, so the next
    // `scripts/build-llama.sh` run re-embeds without touching this script.
    println!(
        "cargo:rerun-if-changed=dist/llama/current/llama-server{}",
        exe_suffix
    );

    // Keep the build script itself honest when the pinned recipe changes.
    println!("cargo:rerun-if-changed=scripts/build-llama.sh");
}
