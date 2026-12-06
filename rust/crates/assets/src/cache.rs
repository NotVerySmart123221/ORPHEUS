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

use crate::{
    Install, MANIFEST, NoopProgress, ProgressSink, Result, asset_error, build_with_progress,
    install::detect_preferred_locales, locate_client_program,
};

/// Target retail build number.
pub const BUILD: &str = "104319";
/// Monotonic format version for documentation/changelogs.
pub const DERIVATIONS_VERSION: u32 = 2;
/// SHA-256 prefix over the library sources of `assets`, `casc`, and `stu`.
pub const DERIVATIONS_KEY: &str = env!("ORPHEUS_DERIVATIONS_KEY");
pub const STAMP: &str = "derived.txt";
const STALE_LOCK_AGE: Duration = Duration::from_secs(30 * 60);
const LOCK_ATTEMPTS: u32 = 600;
const LOCK_POLL: Duration = Duration::from_millis(100);

/// Result of ensuring a derived 104319 runtime pack is present and up to date.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackStatus {
    pub pack: PathBuf,
    pub locale: String,
    pub speech_locale: String,
    pub rebuilt: bool,
}

/// Default per-user ORPHEUS data root (`%LOCALAPPDATA%\ORPHEUS` on Windows,
/// `$XDG_DATA_HOME/ORPHEUS` or `$HOME/.local/share/ORPHEUS` on Unix).
pub fn default_app_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            if !local.is_empty() {
                return Some(PathBuf::from(local).join("ORPHEUS"));
            }
        }
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("AppData")
                    .join("Local")
                    .join("ORPHEUS")
            })
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return Some(PathBuf::from(xdg).join("ORPHEUS"));
            }
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("ORPHEUS")
            })
    }
}

/// Default cached 104319 runtime pack directory (`<app_dir>/runtime-104319`).
pub fn default_runtime_dir() -> Option<PathBuf> {
    default_app_dir().map(|dir| dir.join(format!("runtime-{BUILD}")))
}

/// Default persistent server state directory (`<app_dir>/state`).
pub fn default_state_dir() -> Option<PathBuf> {
    default_app_dir().map(|dir| dir.join("state"))
}

/// Resolve an Overwatch 1.74 installation root from an explicit path, environment
/// variables (`ORPHEUS_GAME_DIR`, `ORPHEUS_GAME_EXE`), or `<app_dir>/game_path.txt`.
pub fn discover_game_install(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return normalize_install_candidate(path);
    }
    for key in ["ORPHEUS_GAME_DIR", "ORPHEUS_GAME_EXE"] {
        if let Some(val) = std::env::var_os(key) {
            if !val.is_empty() {
                if let Some(root) = normalize_install_candidate(Path::new(&val)) {
                    return Some(root);
                }
            }
        }
    }
    let saved = default_app_dir()?.join("game_path.txt");
    let raw = fs::read_to_string(saved).ok()?;
    let trimmed = raw.trim().trim_start_matches('\u{feff}').trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    normalize_install_candidate(Path::new(trimmed))
}

/// Persist the resolved Overwatch executable path to `<app_dir>/game_path.txt`.
pub fn save_game_path(install_or_exe: &Path) -> io::Result<()> {
    let Some(app_dir) = default_app_dir() else {
        return Ok(());
    };
    fs::create_dir_all(&app_dir)?;
    let exe = locate_client_program(install_or_exe);
    let to_save = if exe.is_file() {
        exe
    } else {
        install_or_exe.to_path_buf()
    };
    fs::write(
        app_dir.join("game_path.txt"),
        format!("{}\n", to_save.display()),
    )
}

fn normalize_install_candidate(candidate: &Path) -> Option<PathBuf> {
    let base = if candidate.is_file() {
        candidate.parent()?
    } else {
        candidate
    };
    let root = install_root(base);
    if root.join(".build.info").is_file() || locate_client_program(root).is_file() {
        Some(root.to_path_buf())
    } else {
        None
    }
}

/// Ensure `<cache_root>/104319` is derived and up to date for `install`.
pub fn ensure(install: &Path, locale: &str, cache_root: &Path) -> Result<PathBuf> {
    let pack = cache_root.join(BUILD);
    ensure_pack(install, locale, &pack)?;
    Ok(pack)
}

/// Ensure `pack` is derived and matches the current install + code stamp.
pub fn ensure_pack(install: &Path, locale: &str, pack: &Path) -> Result<()> {
    ensure_pack_with_progress(install, locale, pack, &NoopProgress)
}

/// Ensure `pack` is derived with live progress reporting to `sink`.
pub fn ensure_pack_with_progress(
    install: &Path,
    locale: &str,
    pack: &Path,
    sink: &dyn ProgressSink,
) -> Result<()> {
    let expected = stamp(install, locale)?;
    let is_current = |dir: &Path| {
        dir.join(MANIFEST).is_file()
            && fs::read_to_string(dir.join(STAMP)).is_ok_and(|found| found == expected)
    };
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
    write_fresh_pack(&opened, parent, &name, pack, &expected, sink)
}

/// Ensure `pack` is derived and up to date for `install`, automatically resolving
/// readable text/speech locales and invalidating whenever `ORPHEUS_DERIVATIONS_KEY`
/// or the install's `.build.info` BuildKey changes.
pub fn ensure_pack_auto(
    install: &Path,
    preferred_locale: Option<&str>,
    pack: &Path,
) -> Result<PackStatus> {
    ensure_pack_auto_with_progress(install, preferred_locale, pack, &NoopProgress)
}

/// Same as [`ensure_pack_auto`], streaming live derivation progress to `sink`
/// whenever a rebuild is required.
pub fn ensure_pack_auto_with_progress(
    install: &Path,
    preferred_locale: Option<&str>,
    pack: &Path,
    sink: &dyn ProgressSink,
) -> Result<PackStatus> {
    let (version, key) = read_build_identity(install)?;
    if let Some((locale, speech_locale)) =
        matches_current_stamp(pack, &version, &key, preferred_locale)
    {
        return Ok(PackStatus {
            pack: pack.to_path_buf(),
            locale,
            speech_locale,
            rebuilt: false,
        });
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
    if let Some((locale, speech_locale)) =
        matches_current_stamp(pack, &version, &key, preferred_locale)
    {
        return Ok(PackStatus {
            pack: pack.to_path_buf(),
            locale,
            speech_locale,
            rebuilt: false,
        });
    }
    let opened = match preferred_locale {
        Some(loc) => Install::open_resolved(install, loc, loc)?,
        None => {
            let (text, speech) = detect_preferred_locales();
            Install::open_resolved(install, &text, &speech)?
        }
    };
    let expected = format_stamp(&version, &key, opened.locale(), opened.speech_locale());
    write_fresh_pack(&opened, parent, &name, pack, &expected, sink)?;
    Ok(PackStatus {
        pack: pack.to_path_buf(),
        locale: opened.locale().to_owned(),
        speech_locale: opened.speech_locale().to_owned(),
        rebuilt: true,
    })
}

fn write_fresh_pack(
    opened: &Install,
    parent: &Path,
    name: &str,
    pack: &Path,
    expected_stamp: &str,
    sink: &dyn ProgressSink,
) -> Result<()> {
    let prefix = format!("{name}.new.");
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            remove_folder(&entry.path())?;
        }
    }
    let fresh = parent.join(format!("{prefix}{}", std::process::id()));
    fs::create_dir_all(&fresh)?;
    build_with_progress(opened, &fresh, sink)?;
    fs::write(fresh.join(STAMP), expected_stamp)?;
    remove_folder(pack)?;
    fs::rename(&fresh, pack)?;
    Ok(())
}

/// Check whether `pack/derived.txt` and `pack/manifest.json` already match the
/// current install and `ORPHEUS_DERIVATIONS_KEY`.
pub fn is_pack_current(
    install: &Path,
    preferred_locale: Option<&str>,
    pack: &Path,
) -> Result<bool> {
    let (version, key) = read_build_identity(install)?;
    Ok(matches_current_stamp(pack, &version, &key, preferred_locale).is_some())
}

fn matches_current_stamp(
    pack: &Path,
    version: &str,
    key: &str,
    preferred_locale: Option<&str>,
) -> Option<(String, String)> {
    if !pack.join(MANIFEST).is_file() {
        return None;
    }
    let found = fs::read_to_string(pack.join(STAMP)).ok()?;
    let mut found_build = None;
    let mut found_config = None;
    let mut found_locale = None;
    let mut found_speech = None;
    let mut found_derivations = None;
    let mut found_code = None;
    for line in found.lines() {
        if let Some(v) = line.strip_prefix("build ") {
            if let Some(cfg) = v.strip_prefix("config ") {
                found_config = Some(cfg);
            } else {
                found_build = Some(v);
            }
        } else if let Some(v) = line.strip_prefix("locale ") {
            found_locale = Some(v);
        } else if let Some(v) = line.strip_prefix("speech_locale ") {
            found_speech = Some(v);
        } else if let Some(v) = line.strip_prefix("derivations ") {
            found_derivations = Some(v);
        } else if let Some(v) = line.strip_prefix("code ") {
            found_code = Some(v);
        }
    }
    let locale = found_locale?;
    let speech = found_speech.unwrap_or(locale);
    if found_build != Some(version)
        || found_config != Some(key)
        || found_derivations != Some(DERIVATIONS_VERSION.to_string().as_str())
        || found_code != Some(DERIVATIONS_KEY)
    {
        return None;
    }
    if let Some(wanted) = preferred_locale {
        if !locale.eq_ignore_ascii_case(wanted) {
            return None;
        }
    }
    Some((locale.to_owned(), speech.to_owned()))
}

fn read_build_identity(install: &Path) -> Result<(String, String)> {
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
    Ok((version.to_owned(), key.to_owned()))
}

fn format_stamp(version: &str, key: &str, locale: &str, speech_locale: &str) -> String {
    if speech_locale == locale {
        format!(
            "build {version}\nbuild config {key}\nlocale {locale}\nderivations {DERIVATIONS_VERSION}\ncode {DERIVATIONS_KEY}\n"
        )
    } else {
        format!(
            "build {version}\nbuild config {key}\nlocale {locale}\nspeech_locale {speech_locale}\nderivations {DERIVATIONS_VERSION}\ncode {DERIVATIONS_KEY}\n"
        )
    }
}

/// Compute the stamp string tying a derived pack to the install build, locale,
/// and derivation library source hash.
pub fn stamp(install: &Path, locale: &str) -> Result<String> {
    let (version, key) = read_build_identity(install)?;
    Ok(format_stamp(&version, &key, locale, locale))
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

    #[test]
    fn pack_stamp_validates_manifest_and_code_hash() {
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join("ow");
        let pack = root.path().join("runtime-104319");
        MiniInstall::default().write(&install);
        fs::create_dir_all(&pack).unwrap();

        let expected = stamp(&install, "zhCN").unwrap();
        fs::write(pack.join(STAMP), &expected).unwrap();
        // Missing manifest.json must not count as current.
        assert!(!is_pack_current(&install, None, &pack).unwrap());

        fs::write(pack.join(MANIFEST), "{}").unwrap();
        assert!(is_pack_current(&install, None, &pack).unwrap());
        assert!(is_pack_current(&install, Some("zhCN"), &pack).unwrap());
        assert!(!is_pack_current(&install, Some("enUS"), &pack).unwrap());

        // Stale ORPHEUS_DERIVATIONS_KEY must invalidate the cached pack.
        let stale = expected.replace(DERIVATIONS_KEY, "0000000000000000");
        fs::write(pack.join(STAMP), stale).unwrap();
        assert!(!is_pack_current(&install, None, &pack).unwrap());
    }
}
