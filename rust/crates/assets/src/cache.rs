//! Cached derived asset pack with automatic code-hash (`DERIVATIONS_KEY`)
//! invalidation and cross-process atomic lockfile coordination (MSRV 1.85 safe).

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime},
};

use orpheus_casc::{BuildInfo, install_root};

use crate::{Install, Result, asset_error, build};

/// Target retail build number.
pub const BUILD: &str = "104319";
/// Monotonic format version for documentation/changelogs.
pub const DERIVATIONS_VERSION: u32 = 1;
/// SHA-256 prefix over the library sources of `assets`, `casc`, and `stu`.
pub const DERIVATIONS_KEY: &str = env!("ORPHEUS_DERIVATIONS_KEY");
const STAMP: &str = "derived.txt";
const STALE_LOCK_AGE: Duration = Duration::from_secs(30 * 60);
const LOCK_ATTEMPTS: u32 = 600;
const LOCK_POLL: Duration = Duration::from_millis(100);

/// Ensure `<cache_root>/104319` is derived and up to date for `install`.
pub fn ensure(install: &Path, locale: &str, cache_root: &Path) -> Result<PathBuf> {
    let pack = cache_root.join(BUILD);
    ensure_pack(install, locale, &pack)?;
    Ok(pack)
}

/// Ensure `pack` is derived and matches the current install + code stamp.
pub fn ensure_pack(install: &Path, locale: &str, pack: &Path) -> Result<()> {
    let expected = stamp(install, locale)?;
    let is_current =
        |dir: &Path| fs::read_to_string(dir.join(STAMP)).is_ok_and(|found| found == expected);
    if is_current(pack) {
        return Ok(());
    }
    let (Some(parent), Some(name)) = (pack.parent(), pack.file_name()) else {
        return Err(asset_error(format!(
            "{} can't hold a derived pack",
            pack.display()
        )));
    };
    let name = name.to_string_lossy();
    fs::create_dir_all(parent)?;
    let _lock = LockGuard::acquire(parent.join(format!("{name}.lock")))?;
    if is_current(pack) {
        return Ok(());
    }
    let opened = Install::open(install, locale)?;
    let prefix = format!("{name}.new.");
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            remove_folder(&entry.path())?;
        }
    }
    let fresh = parent.join(format!("{prefix}{}", std::process::id()));
    fs::create_dir_all(&fresh)?;
    build(&opened, &fresh)?;
    fs::write(fresh.join(STAMP), &expected)?;
    remove_folder(pack)?;
    fs::rename(&fresh, pack)?;
    Ok(())
}

/// Compute the stamp string tying a derived pack to the install build, locale,
/// and derivation library source hash.
pub fn stamp(install: &Path, locale: &str) -> Result<String> {
    let root = install_root(install);
    let info = BuildInfo::read(root)
        .map_err(|error| asset_error(format!("{}: {error}", root.display())))?;
    let key = info
        .get("BuildKey")
        .ok_or_else(|| asset_error(".build.info has no build key"))?;
    let version = info.get("Version").unwrap_or_default();
    if !version.ends_with(BUILD) {
        return Err(asset_error(format!(
            "the install is build {version}; ORPHEUS requires 1.74.0.0.{BUILD}"
        )));
    }
    Ok(format!(
        "build {version}\nbuild config {key}\nlocale {locale}\nderivations {DERIVATIONS_VERSION}\ncode {DERIVATIONS_KEY}\n"
    ))
}

struct LockGuard {
    path: PathBuf,
}

impl LockGuard {
    fn acquire(path: PathBuf) -> Result<Self> {
        for _ in 0..LOCK_ATTEMPTS {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let _ = writeln!(file, "pid={}", std::process::id());
                    return Ok(Self { path });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if is_stale(&path) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    thread::sleep(LOCK_POLL);
                }
                Err(error) => return Err(error.into()),
            }
        }
        Err(asset_error(format!(
            "timed out waiting for derivation lock {}",
            path.display()
        )))
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn is_stale(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age > STALE_LOCK_AGE)
}

fn remove_folder(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orpheus_casc::mini_install::MiniInstall;

    #[test]
    fn stamp_includes_build_key_locale_and_code_hash() {
        let root = tempfile::tempdir().unwrap();
        MiniInstall::default().write(root.path());
        let text = stamp(root.path(), "enUS").unwrap();
        assert!(text.contains("build 1.74.0.0.104319\n"));
        assert!(text.contains("locale enUS\n"));
        assert!(text.contains(&format!("code {DERIVATIONS_KEY}\n")));
        assert_eq!(DERIVATIONS_KEY.len(), 16);
    }

    #[test]
    fn lock_guard_creates_and_cleans_up_lockfile() {
        let root = tempfile::tempdir().unwrap();
        let lock_path = root.path().join("pack.lock");
        {
            let _guard = LockGuard::acquire(lock_path.clone()).unwrap();
            assert!(lock_path.is_file());
        }
        assert!(!lock_path.exists());
    }
}
