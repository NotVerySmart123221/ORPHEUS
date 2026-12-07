//! Compile-time deterministic & developer-synchronized build version generator.
//!
//! Exports `ORPHEUS_BUILD_VERSION` into `orpheus`:
//! - Clean committed/pulled tree: `<semver>+r<rev_count>.<short_sha>`
//!   (100% identical across all developers on the same commit)
//! - Locally modified working tree: `<semver>+r<rev_count>.<short_sha>.dev.<8hex>`
//!   (updates automatically on every edit & recompile without dirtying `Cargo.toml`)
//! - Source archive without `.git`: `<semver>`

#![forbid(unsafe_code)]

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::UNIX_EPOCH,
};

fn find_git_executable() -> Option<PathBuf> {
    if Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        return Some(PathBuf::from("git"));
    }
    if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
        let gh_root = PathBuf::from(local_app_data).join("GitHubDesktop");
        if let Ok(entries) = fs::read_dir(&gh_root) {
            let mut apps: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_dir()
                        && path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with("app-"))
                })
                .collect();
            apps.sort();
            for app in apps.into_iter().rev() {
                let candidate = app.join("resources/app/git/cmd/git.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    for fixed in [
        "C:\\Program Files\\Git\\cmd\\git.exe",
        "C:\\Program Files (x86)\\Git\\cmd\\git.exe",
    ] {
        let path = PathBuf::from(fixed);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn run_git(git: &Path, root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new(git)
        .current_dir(root)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn watch_git_metadata(root: &Path) {
    println!("cargo:rerun-if-changed=Cargo.toml");
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        for rel in [
            ".git/HEAD",
            ".git/index",
            ".git/packed-refs",
            ".git/refs/heads",
            ".git/refs/tags",
        ] {
            if root.join(rel).exists() {
                println!("cargo:rerun-if-changed={rel}");
            }
        }
    } else if dot_git.is_file() {
        println!("cargo:rerun-if-changed=.git");
    }
}

fn main() {
    let manifest_dir = env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    watch_git_metadata(&manifest_dir);

    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned());
    let build_ver = compute_build_version(&manifest_dir, &pkg_ver);
    println!("cargo:rustc-env=ORPHEUS_BUILD_VERSION={build_ver}");
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn resolve_base_semver(git: &Path, root: &Path, pkg_ver: &str) -> String {
    let mut best = parse_semver(pkg_ver);
    if let Some(tags) = run_git(
        git,
        root,
        &["tag", "-l", "v[0-9]*.[0-9]*.[0-9]*", "--merged", "HEAD"],
    ) {
        for line in tags.lines() {
            if let Some(candidate) = parse_semver(line) {
                if best.is_none_or(|cur| candidate > cur) {
                    best = Some(candidate);
                }
            }
        }
    }
    match best {
        Some((major, minor, patch)) => format!("{major}.{minor}.{patch}"),
        None => pkg_ver.to_owned(),
    }
}

fn compute_build_version(root: &Path, pkg_ver: &str) -> String {
    let Some(git) = find_git_executable() else {
        return pkg_ver.to_owned();
    };
    let base_ver = resolve_base_semver(&git, root, pkg_ver);
    let Some(rev_raw) = run_git(&git, root, &["rev-list", "--count", "HEAD"]) else {
        return base_ver;
    };
    let Some(sha_raw) = run_git(&git, root, &["rev-parse", "--short=8", "HEAD"]) else {
        return base_ver;
    };
    let rev = rev_raw.trim();
    let sha = sha_raw.trim();
    if rev.is_empty() || sha.is_empty() {
        return base_ver;
    }

    let porcelain = run_git(&git, root, &["status", "--porcelain"]).unwrap_or_default();
    if porcelain.trim().is_empty() {
        return format!("{base_ver}+r{rev}.{sha}");
    }

    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    hash = fnv1a_update(hash, porcelain.as_bytes());
    for line in porcelain.lines() {
        if line.len() < 4 {
            continue;
        }
        let raw_path = line[3..].trim();
        let rel_path = raw_path
            .rsplit_once(" -> ")
            .map_or(raw_path, |(_, dst)| dst)
            .trim_matches('"');
        if rel_path.is_empty() {
            continue;
        }
        let full = root.join(rel_path);
        if full.is_file() {
            println!("cargo:rerun-if-changed={rel_path}");
            if let Ok(meta) = fs::metadata(&full) {
                hash = fnv1a_update(hash, &meta.len().to_le_bytes());
                if let Ok(modified) = meta.modified() {
                    if let Ok(dur) = modified.duration_since(UNIX_EPOCH) {
                        hash = fnv1a_update(hash, &dur.as_nanos().to_le_bytes());
                    }
                }
            }
        }
    }
    format!("{base_ver}+r{rev}.{sha}.dev.{:08x}", hash as u32)
}
