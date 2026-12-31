#![deny(clippy::let_underscore_must_use)]
//! Cross-platform Overwatch 1.74 client launcher, TLS relay builder/injector,
//! and locale resolver for ORPHEUS.
//!
//! `unsafe` is strictly prohibited everywhere except the Windows `kernel32.dll`
//! `LoadLibraryW` injection FFI boundary in `win_inject` and the `winmm.dll`
//! 1ms timer resolution boundary in `win_timer`.

pub mod inject_cli;
pub mod p5_input;
pub mod p5_sampler;
pub mod settings_ini;
#[cfg(windows)]
#[allow(unsafe_code)]
mod win_inject;

#[cfg_attr(windows, allow(unsafe_code))]
mod win_timer;

pub use settings_ini::{MAX_174_FPS, MIN_174_FPS};
pub use win_timer::HighResTimerGuard;

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Child, Command},
};

use orpheus_assets::{
    cache::{default_app_dir, save_game_path},
    locate_client_program,
};
use orpheus_casc::{BuildInfo, install_root};

/// Options for launching a local Overwatch 1.74 client connected to ORPHEUS.
#[derive(Clone, Debug)]
pub struct LaunchOptions {
    pub game_install: PathBuf,
    pub relay_dll: Option<PathBuf>,
    pub server_host: Option<String>,
    pub stall_port: u16,
    pub rpc_port: u16,
    pub lobby_port: Option<u16>,
    pub locale: Option<String>,
    pub region: Option<String>,
    pub windowed: bool,
    pub max_fps: Option<u16>,
    pub tournament: bool,
    pub repo_root: Option<PathBuf>,
}

/// Build the command-line arguments passed to `Overwatch.exe`.
pub fn build_client_args(options: &LaunchOptions, locale: Option<&str>) -> Vec<String> {
    let host = options
        .server_host
        .as_deref()
        .filter(|h| !h.is_empty())
        .unwrap_or("127.0.0.1");
    let mut args = vec![format!("--BNetServer={host}:{}", options.stall_port)];
    if options.tournament {
        let lobby_port = options.lobby_port.unwrap_or(3724);
        args.push("--tank_TournamentMode".to_owned());
        args.push(format!("--lobbyServer={host}:{lobby_port}"));
    }
    if let Some(loc) = locale {
        args.push(format!("--tank_Locale={loc}"));
    }
    if let Some(region) = &options.region {
        if !region.is_empty() {
            args.push(format!("--tank_Region={region}"));
        }
    }
    if options.windowed {
        args.push("--tank_NoFullScreen=1".to_owned());
    }
    args
}

/// Detect the best client `--tank_Locale` tag from `.build.info` and OS settings.
pub fn detect_tank_locale(install: &Path, requested: Option<&str>) -> Option<String> {
    if let Some(req) = requested {
        if req.eq_ignore_ascii_case("none") {
            return None;
        }
        if !req.is_empty() && !req.eq_ignore_ascii_case("auto") {
            return Some(req.to_owned());
        }
    }
    let root = install_root(install);
    let info = BuildInfo::read(root).ok()?;
    let tags = info.get("Tags")?;
    let mut installed = Vec::new();
    for token in tags.split(|c: char| !c.is_ascii_alphanumeric()) {
        let bytes = token.as_bytes();
        if bytes.len() == 4
            && bytes[0].is_ascii_lowercase()
            && bytes[1].is_ascii_lowercase()
            && bytes[2].is_ascii_uppercase()
            && bytes[3].is_ascii_uppercase()
            && !installed.iter().any(|existing| existing == token)
        {
            installed.push(token.to_owned());
        }
    }
    if installed.is_empty() {
        return None;
    }
    let (preferred, _) = orpheus_assets::detect_preferred_locales();
    if let Some(exact) = installed
        .iter()
        .find(|tag| tag.eq_ignore_ascii_case(&preferred))
    {
        return Some(exact.clone());
    }
    if preferred.len() >= 2 {
        let prefix = &preferred[..2];
        if let Some(matched) = installed
            .iter()
            .find(|tag| tag.len() >= 2 && tag[..2].eq_ignore_ascii_case(prefix))
        {
            return Some(matched.clone());
        }
    }
    if let Some(en) = installed.iter().find(|tag| tag.as_str() == "enUS") {
        return Some(en.clone());
    }
    installed.into_iter().next()
}

fn find_rust_relay_dll(repo_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(root) = repo_root {
        for profile in ["playtest", "release", "debug"] {
            let candidate = root.join("target").join(profile).join("owwfd_relay.dll");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("owwfd_relay.dll");
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    None
}

fn build_rust_relay_dll(repo_root: &Path) -> io::Result<PathBuf> {
    let manifest = repo_root.join("rust/crates/relay/Cargo.toml");
    if !manifest.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "rust/crates/relay/Cargo.toml not found",
        ));
    }
    let status = Command::new("cargo")
        .args([
            "build",
            "--locked",
            "--profile",
            "playtest",
            "-p",
            "orpheus-relay",
        ])
        .current_dir(repo_root)
        .status()?;
    let built = repo_root.join("target/playtest/owwfd_relay.dll");
    if status.success() && built.is_file() {
        return Ok(fs::canonicalize(&built).unwrap_or(built));
    }
    Err(io::Error::other(format!(
        "cargo build -p orpheus-relay failed (exit {:?})",
        status.code()
    )))
}

/// Locate an existing pure-Rust `owwfd_relay.dll` or build `orpheus-relay` via
/// Cargo when running inside a workspace checkout.
pub fn resolve_or_build_relay_dll(
    explicit: Option<&Path>,
    repo_root: Option<&Path>,
) -> io::Result<PathBuf> {
    if let Some(path) = explicit {
        if !path.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("relay DLL not found: {}", path.display()),
            ));
        }
        let full = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(app_dir) = default_app_dir() {
            if let Err(err) = fs::create_dir_all(&app_dir).and_then(|()| {
                fs::write(
                    app_dir.join("relay_path.txt"),
                    format!("{}\n", full.display()),
                )
            }) {
                orpheus_core::log_warn!("launcher", "failed to cache relay path: {err}");
            }
        }
        return Ok(full);
    }
    if let Some(env_path) = env::var_os("ORPHEUS_RELAY_DLL") {
        let path = PathBuf::from(env_path);
        if path.is_file() {
            return Ok(fs::canonicalize(&path).unwrap_or(path));
        }
    }
    if let Some(rust_dll) = find_rust_relay_dll(repo_root) {
        return Ok(fs::canonicalize(&rust_dll).unwrap_or(rust_dll));
    }
    if let Some(app_dir) = default_app_dir() {
        let saved_file = app_dir.join("relay_path.txt");
        if let Ok(raw) = fs::read_to_string(saved_file) {
            let trimmed = raw.trim().trim_start_matches('\u{feff}').trim_matches('"');
            if !trimmed.is_empty() {
                let candidate = PathBuf::from(trimmed);
                if candidate.is_file() {
                    return Ok(fs::canonicalize(&candidate).unwrap_or(candidate));
                }
            }
        }
        let local_dll = app_dir.join("owwfd_relay.dll");
        if local_dll.is_file() {
            return Ok(fs::canonicalize(&local_dll).unwrap_or(local_dll));
        }
    }
    if let Some(root) = repo_root {
        if root.join("rust/crates/relay/Cargo.toml").is_file() {
            return build_rust_relay_dll(root);
        }
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "owwfd_relay.dll not found; build `cargo build --profile playtest -p orpheus-relay` or pass --relay-dll <path/to/owwfd_relay.dll>",
    ))
}

/// Check whether a prebuilt `owwfd_relay.dll` is already available without compiling.
pub fn find_existing_relay_dll(
    explicit: Option<&Path>,
    repo_root: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return path.is_file().then(|| path.to_path_buf());
    }
    if let Some(env_path) = env::var_os("ORPHEUS_RELAY_DLL") {
        let path = PathBuf::from(env_path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(rust_dll) = find_rust_relay_dll(repo_root) {
        return Some(rust_dll);
    }
    if let Some(app_dir) = default_app_dir() {
        if let Ok(raw) = fs::read_to_string(app_dir.join("relay_path.txt")) {
            let trimmed = raw.trim().trim_start_matches('\u{feff}').trim_matches('"');
            let candidate = PathBuf::from(trimmed);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let local_dll = app_dir.join("owwfd_relay.dll");
        if local_dll.is_file() {
            return Some(local_dll);
        }
    }
    None
}

/// Launch `Overwatch.exe` and inject `owwfd_relay.dll` on Windows.
#[cfg(windows)]
pub fn launch_and_inject_client(options: &LaunchOptions) -> io::Result<Child> {
    launch_and_inject_client_with_extra_args(options, &[])
}

/// Launch `Overwatch.exe` with additional CLI flags and inject `owwfd_relay.dll` on Windows.
#[cfg(windows)]
pub fn launch_and_inject_client_with_extra_args(
    options: &LaunchOptions,
    extra_args: &[String],
) -> io::Result<Child> {
    let exe = locate_client_program(&options.game_install);
    if !exe.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "Overwatch.exe not found under {}",
                options.game_install.display()
            ),
        ));
    }
    if let Err(err) = save_game_path(&exe) {
        orpheus_core::log_warn!("launcher", "failed to save game path: {err}");
    }
    win_inject::close_stale_same_install(&exe, std::time::Duration::from_secs(4));
    if let Some(ini_path) = settings_ini::default_settings_ini_path() {
        if let Err(err) = settings_ini::prepare_client_settings_ini(&ini_path, options.max_fps) {
            orpheus_core::log_warn!("launcher", "failed to prepare Settings_v0.ini: {err}");
        }
    }
    let relay =
        resolve_or_build_relay_dll(options.relay_dll.as_deref(), options.repo_root.as_deref())?;
    let locale = detect_tank_locale(&options.game_install, options.locale.as_deref());

    let host = options
        .server_host
        .as_deref()
        .filter(|h| !h.is_empty())
        .unwrap_or("127.0.0.1");
    let mut cmd = Command::new(&exe);
    for arg in build_client_args(options, locale.as_deref()) {
        cmd.arg(arg);
    }
    for arg in extra_args {
        cmd.arg(arg);
    }
    if let Some(parent) = exe.parent() {
        cmd.current_dir(parent);
    }
    cmd.env("ORPHEUS_RELAY_HOST", host);
    cmd.env("ORPHEUS_RELAY_RPC_PORT", options.rpc_port.to_string());

    let mut child = cmd.spawn()?;
    if let Err(error) = win_inject::wait_and_inject(&mut child, &relay, 30_000) {
        if let Err(kill_err) = child.kill() {
            orpheus_core::log_warn!(
                "launcher",
                "failed to kill Overwatch.exe after inject failure: {kill_err}"
            );
        }
        return Err(error);
    }
    Ok(child)
}

#[cfg(not(windows))]
pub fn launch_and_inject_client(_options: &LaunchOptions) -> io::Result<Child> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "direct Overwatch.exe launch/injection is only supported on Windows; on Linux, run `orpheus serve` and attach via `orpheus proton`",
    ))
}

#[cfg(not(windows))]
pub fn launch_and_inject_client_with_extra_args(
    _options: &LaunchOptions,
    _extra_args: &[String],
) -> io::Result<Child> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "direct Overwatch.exe launch/injection is only supported on Windows; on Linux, run `orpheus serve` and attach via `orpheus proton`",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use orpheus_casc::mini_install::MiniInstall;

    #[test]
    fn detects_locale_from_mini_install_build_info() {
        let dir = tempfile::tempdir().unwrap();
        MiniInstall::default().write(dir.path());
        assert_eq!(detect_tank_locale(dir.path(), Some("none")), None);
        assert_eq!(
            detect_tank_locale(dir.path(), Some("zhCN")),
            Some("zhCN".to_owned())
        );
    }

    #[test]
    fn prefers_pure_rust_relay_dll_in_target_playtest() {
        let root = tempfile::tempdir().unwrap();
        let rust_dll = root.path().join("target/playtest/owwfd_relay.dll");
        fs::create_dir_all(rust_dll.parent().unwrap()).unwrap();
        fs::write(&rust_dll, b"rust-relay").unwrap();

        let found = find_existing_relay_dll(None, Some(root.path())).expect("relay DLL found");
        assert_eq!(found, rust_dll);
    }

    #[test]
    fn build_client_args_emits_tournament_and_windowed_flags() {
        let opts = LaunchOptions {
            game_install: PathBuf::from("C:/OW174"),
            relay_dll: None,
            server_host: Some("192.168.1.50".into()),
            stall_port: 1119,
            rpc_port: 21119,
            lobby_port: Some(3725),
            locale: None,
            region: Some("CN".into()),
            windowed: true,
            max_fps: Some(300),
            tournament: true,
            repo_root: None,
        };
        let args = build_client_args(&opts, Some("zhCN"));
        assert_eq!(
            args,
            vec![
                "--BNetServer=192.168.1.50:1119",
                "--tank_TournamentMode",
                "--lobbyServer=192.168.1.50:3725",
                "--tank_Locale=zhCN",
                "--tank_Region=CN",
                "--tank_NoFullScreen=1",
            ]
        );
    }
}
