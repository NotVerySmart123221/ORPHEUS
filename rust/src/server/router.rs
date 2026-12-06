//! Table-driven `(protocol_crc, message_id)` router for post-login lobby messages.
//!
//! Replaces the legacy serial `if` waterfall in `server.rs` with an O(1)/static-table
//! typed route enum so every lobby protocol entry point is declared in one place.

use crate::{
    lobby_chat::{CHAT_MEMBERS, CHAT_OUT, CHAT_POST},
    lobby_custom_room::{
        BROWSER_OUT, CREATE_GAME, GAME_REQUEST, JOIN_GAME, JOIN_MATCH_LOBBY, LAST_SETTINGS_PART,
        LEAVE_MATCH_LOBBY, MATCH_LOBBY_OUT, MOVE_PLAYER, RENAME, ROOM_ACTION, SAVE_SETTINGS,
    },
    lobby_gallery::{EQUIP, GALLERY_OUT},
    lobby_lootbox::{OPEN_BOX, PROGRESSION_OUT, PURCHASE},
    lobby_mode_rules::{
        CAREER_PROFILE_REQ, NAME_QUERY, NAME_QUERY_REQ, OWL_POLL, OWL_POLL_REQ, PROFILES,
    },
    lobby_player_messages::{SETTINGS_MSG_IDS, SOCIAL_OUT, UX_STATE_MSG},
    lobby_practice::{
        MATCHMAKE, QUEUE_CANCEL, QUEUE_CANCEL_ALT, QUEUE_JOIN, ROLE_QUEUE_JOIN,
        ROLE_QUEUE_JOIN_PASS,
    },
    lobby_ranked::{MARK_SEASON_SEEN, RANKED_OUT},
};

/// Typed dispatch target for an authenticated post-login lobby message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LobbyRoute {
    Chat,
    Settings,
    UxState,
    SeasonSeen,
    Equip,
    OpenLootBox,
    PurchaseUnlock,
    CareerProfile,
    PlayerNames,
    OwlLive,
    CustomRoom,
    CreateOrPractice,
    MatchmakeQueue,
    MatchmakeCancel,
}

/// Static `(protocol_crc, message_id, LobbyRoute)` dispatch table.
///
/// Every post-login client-to-server lobby message handled by `Server` is
/// registered here by its named protocol CRC and message ID constant.
pub(super) const ROUTES: &[(u32, u32, LobbyRoute)] = &[
    // Text chat
    (CHAT_OUT, CHAT_POST, LobbyRoute::Chat),
    (CHAT_OUT, CHAT_MEMBERS, LobbyRoute::Chat),
    // Account settings & UX state
    (SOCIAL_OUT, SETTINGS_MSG_IDS[0], LobbyRoute::Settings),
    (SOCIAL_OUT, SETTINGS_MSG_IDS[1], LobbyRoute::Settings),
    (SOCIAL_OUT, SETTINGS_MSG_IDS[2], LobbyRoute::Settings),
    (SOCIAL_OUT, SETTINGS_MSG_IDS[3], LobbyRoute::Settings),
    (SOCIAL_OUT, SETTINGS_MSG_IDS[4], LobbyRoute::Settings),
    (SOCIAL_OUT, UX_STATE_MSG, LobbyRoute::UxState),
    // Career profiles, BattleTag names & OWL live status
    (PROFILES, CAREER_PROFILE_REQ, LobbyRoute::CareerProfile),
    (NAME_QUERY, NAME_QUERY_REQ, LobbyRoute::PlayerNames),
    (OWL_POLL, OWL_POLL_REQ, LobbyRoute::OwlLive),
    // Ranked season seen
    (RANKED_OUT, MARK_SEASON_SEEN, LobbyRoute::SeasonSeen),
    // Hero Gallery & Lootbox progression
    (GALLERY_OUT, EQUIP, LobbyRoute::Equip),
    (PROGRESSION_OUT, OPEN_BOX, LobbyRoute::OpenLootBox),
    (PROGRESSION_OUT, PURCHASE, LobbyRoute::PurchaseUnlock),
    // Custom Game Browser (40700..=40703)
    (BROWSER_OUT, 40700, LobbyRoute::CustomRoom),
    (BROWSER_OUT, 40701, LobbyRoute::CustomRoom),
    (BROWSER_OUT, 40702, LobbyRoute::CustomRoom),
    (BROWSER_OUT, 40703, LobbyRoute::CustomRoom),
    // Custom Game lobby membership & edits
    (MATCH_LOBBY_OUT, JOIN_MATCH_LOBBY, LobbyRoute::CustomRoom),
    (MATCH_LOBBY_OUT, LEAVE_MATCH_LOBBY, LobbyRoute::CustomRoom),
    (GAME_REQUEST, CREATE_GAME, LobbyRoute::CreateOrPractice),
    (GAME_REQUEST, JOIN_GAME, LobbyRoute::CustomRoom),
    (GAME_REQUEST, SAVE_SETTINGS, LobbyRoute::CustomRoom),
    (GAME_REQUEST, SAVE_SETTINGS + 1, LobbyRoute::CustomRoom),
    (GAME_REQUEST, SAVE_SETTINGS + 2, LobbyRoute::CustomRoom),
    (GAME_REQUEST, SAVE_SETTINGS + 3, LobbyRoute::CustomRoom),
    (GAME_REQUEST, SAVE_SETTINGS + 4, LobbyRoute::CustomRoom),
    (GAME_REQUEST, LAST_SETTINGS_PART, LobbyRoute::CustomRoom),
    (GAME_REQUEST, MOVE_PLAYER, LobbyRoute::CustomRoom),
    (GAME_REQUEST, ROOM_ACTION, LobbyRoute::CustomRoom),
    (GAME_REQUEST, RENAME, LobbyRoute::CustomRoom),
    // Unified Matchmaking (Quick Play, Vs AI, Competitive, Arcade, Role Queue)
    (MATCHMAKE, QUEUE_JOIN, LobbyRoute::MatchmakeQueue),
    (MATCHMAKE, ROLE_QUEUE_JOIN, LobbyRoute::MatchmakeQueue),
    (MATCHMAKE, ROLE_QUEUE_JOIN_PASS, LobbyRoute::MatchmakeQueue),
    (MATCHMAKE, QUEUE_CANCEL, LobbyRoute::MatchmakeCancel),
    (MATCHMAKE, QUEUE_CANCEL_ALT, LobbyRoute::MatchmakeCancel),
];

/// Resolve a `(protocol_crc, message_id)` pair using the static `ROUTES` table.
pub(super) fn route_lobby_message(crc: u32, id: u32) -> Option<LobbyRoute> {
    ROUTES
        .iter()
        .find(|&&(entry_crc, entry_id, _)| entry_crc == crc && entry_id == id)
        .map(|&(_, _, route)| route)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn route_table_has_no_duplicate_keys_and_covers_core_lobby_messages() {
        let mut seen = HashSet::new();
        for &(crc, id, route) in ROUTES {
            assert!(
                seen.insert((crc, id)),
                "duplicate route table entry (0x{crc:08X}, {id})"
            );
            assert_eq!(route_lobby_message(crc, id), Some(route));
        }
        assert_eq!(
            route_lobby_message(CHAT_OUT, CHAT_POST),
            Some(LobbyRoute::Chat)
        );
        assert_eq!(
            route_lobby_message(GAME_REQUEST, CREATE_GAME),
            Some(LobbyRoute::CreateOrPractice)
        );
        assert_eq!(
            route_lobby_message(MATCHMAKE, QUEUE_JOIN),
            Some(LobbyRoute::MatchmakeQueue)
        );
        assert_eq!(
            route_lobby_message(MATCHMAKE, ROLE_QUEUE_JOIN),
            Some(LobbyRoute::MatchmakeQueue)
        );
        assert_eq!(route_lobby_message(0xdead_beef, 99999), None);
    }
}
