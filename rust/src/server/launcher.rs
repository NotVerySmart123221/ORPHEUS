//! Unified data-driven match launcher (`MatchLaunchSpec -> SceneAssets::prepare -> GameService`).
//!
//! Converges Practice Range, Quick Play, Play vs. AI, Competitive, all playable
//! Arcade cards (including Junkenstein's Revenge and holiday map variants), and
//! Custom Games onto a single scene-preparation and handoff pipeline.

use std::io;

use super::{Lobby, match_id};
use crate::{
    game_content::{GameMap, PRACTICE_RANGE_MAP, PRACTICE_RANGE_MODE},
    jam_codec::Fields,
    lobby_celebrations::active_celebration_types,
    lobby_practice::{self, SoloPracticeHandoff},
    lobby_session::PreparedLogin,
    lobby_transport::LobbyMessage,
    match_handoff::LobbySeat,
    queue_catalog::QueueMapCandidate,
    scene_assets::PreparedScene,
};

/// Unified launch specification for any solo/matchmade room open request.
pub(super) enum MatchLaunchSpec {
    PracticeRange,
    Queue {
        card: u64,
        key: Fields,
        wall_time: u64,
    },
}

/// Outcome of attempting to prepare a scene from a `MatchLaunchSpec`.
pub(super) struct PreparedLaunch {
    pub scene: PreparedScene,
    pub team: u8,
    pub ranked: bool,
    pub queue_key: Option<Fields>,
}

/// Prepare a `PreparedScene` from a `MatchLaunchSpec` using `QueueCatalog`,
/// `MapCatalog`, active seasonal celebration variants, and `SceneAssets`.
pub(super) fn prepare_launch_scene(
    lobby: &Lobby,
    login: &PreparedLogin,
    spec: MatchLaunchSpec,
    rotation_seed: u64,
) -> io::Result<Option<PreparedLaunch>> {
    match spec {
        MatchLaunchSpec::PracticeRange => {
            let first = lobby.first_scene.lock().expect("prepared scene").take();
            let scene = match first {
                Some(scene) => scene,
                None => {
                    let map = lobby
                        .maps
                        .game_map(
                            PRACTICE_RANGE_MAP,
                            PRACTICE_RANGE_MODE,
                            "Practice Range",
                            false,
                            &[1, 0],
                        )
                        .unwrap_or_else(GameMap::practice_range);
                    lobby.assets.prepare(map)?
                }
            };
            Ok(Some(PreparedLaunch {
                scene,
                team: 0,
                ranked: false,
                queue_key: None,
            }))
        }
        MatchLaunchSpec::Queue {
            card,
            key,
            wall_time,
        } => {
            let events = {
                let profile = login.account.profile();
                if lobby.arcade.is_event_card(card)
                    && !lobby.arcade.is_offered(card, &profile, wall_time)
                {
                    return Ok(None);
                }
                profile.events.clone()
            };
            let active_celebrations = active_celebration_types(&events);
            let candidates = lobby
                .queues
                .candidates(card, &active_celebrations, rotation_seed);
            for candidate in candidates {
                if let Some(scene) = prepare_queue_candidate(lobby, &candidate)? {
                    return Ok(Some(PreparedLaunch {
                        scene,
                        team: 0,
                        ranked: candidate.competitive,
                        queue_key: Some(key),
                    }));
                }
            }
            Ok(None)
        }
    }
}

/// Try to resolve and prepare a single `QueueMapCandidate` against `MapCatalog`
/// and `SceneAssets`. Returns `Ok(None)` when the map or collision scene is not
/// available in the current runtime pack so the caller can try the next candidate.
pub(crate) fn prepare_queue_candidate(
    lobby_maps_assets: &Lobby,
    candidate: &QueueMapCandidate,
) -> io::Result<Option<PreparedScene>> {
    prepare_queue_candidate_parts(
        &lobby_maps_assets.maps,
        &lobby_maps_assets.assets,
        candidate,
    )
}

pub(crate) fn prepare_queue_candidate_parts(
    maps: &crate::game_content::MapCatalog,
    assets: &crate::scene_assets::SceneAssets,
    candidate: &QueueMapCandidate,
) -> io::Result<Option<PreparedScene>> {
    let Some(map) = maps.game_map(
        candidate.map_guid,
        candidate.mode_guid,
        &candidate.mode_name,
        candidate.free_for_all,
        &candidate.team_sizes,
    ) else {
        return Ok(None);
    };
    let prepared = if let Some(jk) = candidate.junkenstein {
        assets.prepare_junkenstein(map, jk, 0)
    } else {
        assets.prepare(map)
    };
    match prepared {
        Ok(scene) if scene.movement_ready() => Ok(Some(scene)),
        Ok(_) => Ok(None),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::Unsupported | io::ErrorKind::InvalidData
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Launch a solo/queued match via the unified pipeline and emit the retail
/// lobby handoff messages (or `queue_unavailable` if no map candidate is ready).
pub(super) fn launch_solo_match(
    lobby: &Lobby,
    login: &PreparedLogin,
    spec: MatchLaunchSpec,
    mut send: impl FnMut(&LobbyMessage) -> io::Result<bool>,
) -> io::Result<Option<LobbySeat>> {
    let fallback_key = match &spec {
        MatchLaunchSpec::Queue { key, .. } => Some(key.clone()),
        MatchLaunchSpec::PracticeRange => None,
    };
    let id = match_id()?;
    let Some(prepared) = prepare_launch_scene(lobby, login, spec, id[0])? else {
        if let Some(key) = fallback_key {
            send(&lobby_practice::queue_unavailable(key))?;
        }
        return Ok(None);
    };
    let host = lobby.game.local_addr().ip().to_string();
    let input = SoloPracticeHandoff::new(id, &host);
    let seat = lobby_practice::transfer_prepared_solo(
        lobby_practice::SoloTransfer {
            scene: prepared.scene,
            team: prepared.team,
            ranked: prepared.ranked,
            queue: prepared.queue_key,
        },
        login,
        &lobby.game,
        input,
        (&lobby.assets, &lobby.collection),
        send,
    )?;
    Ok(Some(seat))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::{
        game_content::MapCatalog, lobby_celebrations::active_celebration_types,
        queue_catalog::QueueCatalog, scene_assets::SceneAssets,
    };

    #[test]
    #[ignore = "requires the 104319 runtime in ORPHEUS_RUNTIME_DIR"]
    fn unified_queue_launcher_prepares_quickplay_ai_comp_arcade_and_junkenstein() {
        let runtime = PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
        let data = runtime.join("data");
        let queues = QueueCatalog::load(data.join("game_queues_174.json")).unwrap();
        let maps = MapCatalog::load(data.join("game_maps_174.json")).unwrap();
        let assets = SceneAssets::load(&runtime).unwrap();

        let cards = [
            (0x0630_0000_0000_00ed, "Quick Play"),
            (0x0630_0000_0000_0070, "Play vs AI"),
            (0x0630_0000_0000_01b3, "Competitive Role Queue"),
            (0x0630_0000_0000_0002, "Mystery Heroes"),
            (0x0630_0000_0000_003c, "Junkenstein Normal"),
        ];
        let winter = active_celebration_types(&["winter".into()]);
        for (card, label) in cards {
            let candidates = queues.candidates(card, &winter, 0);
            assert!(!candidates.is_empty(), "{label} should have candidates");
            let mut prepared_one = false;
            for candidate in &candidates {
                if let Some(scene) =
                    prepare_queue_candidate_parts(&maps, &assets, candidate).unwrap()
                {
                    assert!(
                        scene.movement_ready(),
                        "{label} scene must be movement-ready"
                    );
                    prepared_one = true;
                    break;
                }
            }
            assert!(
                prepared_one,
                "{label} (0x{card:016X}) failed to prepare any candidate scene"
            );
        }
    }
}
