//! Live Host Console control API (`POST /api/control/*`) for the loopback Web 3D Scene Viewer.
//!
//! Strictly gated behind `--debug-control`, loopback-only binding, exact `Host` & `Origin`
//! matching, `Sec-Fetch-Site` cross-site rejection, and `Content-Type: application/json`.

use std::io;

use serde::{Deserialize, Serialize};

pub(super) const MAX_HOST_CONSOLE_BODY_BYTES: usize = 1024;
const MAX_BROADCAST_CHARS: usize = 240;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum HostConsoleAction {
    Broadcast {
        message: String,
    },
    Kick {
        entity: u32,
    },
    ClearBots,
    MatchControl {
        time_scale: Option<f64>,
        phase: Option<String>,
    },
    ReloadMods,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct HostConsoleReply {
    pub ok: bool,
    pub action: &'static str,
    pub detail: String,
}

pub(crate) type HostConsoleHandler =
    Box<dyn Fn(HostConsoleAction) -> io::Result<HostConsoleReply> + Send + Sync>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BroadcastPayload {
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KickPayload {
    entity: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::empty_structs_with_brackets)]
struct EmptyPayload {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MatchPayload {
    time_scale: Option<f64>,
    phase: Option<String>,
}

pub(super) fn is_host_console_path(route: &str) -> bool {
    parse_host_console_route(route, None).is_some()
}

pub(super) fn parse_host_console_route(route: &str, query: Option<&str>) -> Option<&'static str> {
    if query.is_some() {
        return None;
    }
    match route {
        "/api/control/broadcast" => Some("broadcast"),
        "/api/control/kick" => Some("kick"),
        "/api/control/clear-bots" => Some("clear-bots"),
        "/api/control/match" => Some("match"),
        "/api/control/reload-mods" => Some("reload-mods"),
        _ => None,
    }
}

pub(super) fn parse_host_console_action(kind: &str, body: &[u8]) -> Option<HostConsoleAction> {
    match kind {
        "broadcast" => {
            let payload: BroadcastPayload = serde_json::from_slice(body).ok()?;
            let trimmed = payload.message.trim();
            if trimmed.is_empty() || trimmed.chars().count() > MAX_BROADCAST_CHARS {
                return None;
            }
            Some(HostConsoleAction::Broadcast {
                message: trimmed.to_owned(),
            })
        }
        "kick" => {
            let payload: KickPayload = serde_json::from_slice(body).ok()?;
            if payload.entity == 0 {
                return None;
            }
            Some(HostConsoleAction::Kick {
                entity: payload.entity,
            })
        }
        "clear-bots" => {
            let _: EmptyPayload = serde_json::from_slice(body).ok()?;
            Some(HostConsoleAction::ClearBots)
        }
        "match" => {
            let payload: MatchPayload = serde_json::from_slice(body).ok()?;
            if payload.time_scale.is_none() && payload.phase.is_none() {
                return None;
            }
            if let Some(scale) = payload.time_scale {
                if !scale.is_finite() || !(0.05..=4.0).contains(&scale) {
                    return None;
                }
            }
            let phase = match payload.phase {
                Some(raw) => {
                    let norm = raw.trim().to_ascii_lowercase();
                    if !matches!(
                        norm.as_str(),
                        "waiting" | "assemble" | "setup" | "active" | "overtime" | "complete"
                    ) {
                        return None;
                    }
                    Some(norm)
                }
                None => None,
            };
            Some(HostConsoleAction::MatchControl {
                time_scale: payload.time_scale,
                phase,
            })
        }
        "reload-mods" => {
            let _: EmptyPayload = serde_json::from_slice(body).ok()?;
            Some(HostConsoleAction::ReloadMods)
        }
        _ => None,
    }
}
