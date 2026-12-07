//! Standard per-user data directories and derived 104319 relative asset paths.

use std::path::PathBuf;

/// Target retail build number.
pub const BUILD: &str = "104319";

/// Relative path of the derived NPC combat profile table inside a runtime pack.
pub const NPC_PROFILES_REL: &str = "data/npc_combat_profiles_174.json";

/// Relative path of the derived PvE voice table inside a runtime pack.
pub const PVE_VOICE_REL: &str = "data/pve_voice_174.json";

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
