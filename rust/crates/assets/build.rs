//! Computes `ORPHEUS_DERIVATIONS_KEY`, a SHA-256 fingerprint of the library
//! sources in `assets`, `casc`, and `stu` so cached derived runtime files
//! invalidate automatically whenever derivation code changes.

#![forbid(unsafe_code)]

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

const DERIVATION_CRATES: &[&str] = &["assets", "casc", "stu"];
const LIBRARY_PARTS: &[&str] = &["Cargo.toml", "build.rs", "src", "data"];

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let crates = manifest.parent().expect("assets is in rust/crates/");

    let mut files = Vec::new();
    for name in DERIVATION_CRATES {
        for part in LIBRARY_PARTS {
            let path = crates.join(name).join(part);
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
                collect(&path, &mut files);
            }
        }
    }
    files.sort();
    let mut hasher = Sha256::new();
    for file in &files {
        let relative = file
            .strip_prefix(crates)
            .expect("collected under rust/crates/");
        let normalized_name = relative.to_string_lossy().replace('\\', "/");
        let bytes = fs::read(file).expect("source file is readable");
        let bytes = String::from_utf8(bytes)
            .map(|text| text.replace("\r\n", "\n").into_bytes())
            .unwrap_or_else(|error| error.into_bytes());
        hasher.update((normalized_name.len() as u64).to_le_bytes());
        hasher.update(normalized_name.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    let digest = hasher.finalize();
    let key: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    println!("cargo:rustc-env=ORPHEUS_DERIVATIONS_KEY={key}");
}

fn collect(path: &Path, files: &mut Vec<PathBuf>) {
    if path.is_dir() {
        for entry in fs::read_dir(path).expect("source directory is readable") {
            collect(&entry.expect("directory entry is readable").path(), files);
        }
    } else {
        files.push(path.to_path_buf());
    }
}
