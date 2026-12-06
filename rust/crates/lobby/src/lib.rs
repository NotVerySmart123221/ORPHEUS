//! Decoupled lobby protocol, accounts, collection, parties, ranked, custom rooms,
//! retail templates, and match handoff for retail build 104319.
//!
//! Architectural boundary: `orpheus-lobby` NEVER depends on simulation (`orpheus`),
//! `orpheus-statescript`, or `orpheus-physics`. Server orchestration bridges lobby
//! rooms to simulation rooms via `match_handoff`.

#![forbid(unsafe_code)]

pub(crate) use orpheus_content::{SettingRow, catalog};
pub(crate) use orpheus_core::{
    FREE_FOR_ALL_TEAM, PRACTICE_RANGE_MODE, seat as room_primitives, service_tcp,
};
#[cfg(test)]
pub(crate) use orpheus_wire::{jam_cipher, jam_framing};
pub(crate) use orpheus_wire::{jam_codec, jam_handshake};

pub(crate) mod game_content {
    #[cfg(test)]
    pub use orpheus_content::JUNKENSTEIN_MAP;
    pub use orpheus_content::JunkensteinCard;
}
pub(crate) mod game_stats {
    pub use orpheus_content::career::{self, SELF_HEALING};
}
pub(crate) mod match_scene {
    pub use orpheus_content::WheelCosmetics;
}
pub(crate) mod world {
    pub use orpheus_content::SkinTheme;
}

pub mod accounts;
pub mod battle_tag_query;
pub mod collection;
pub mod lobby_arcade;
pub mod lobby_celebrations;
pub mod lobby_chat;
pub mod lobby_clock;
pub mod lobby_custom_room;
pub mod lobby_gallery;
pub mod lobby_login;
pub mod lobby_lootbox;
pub mod lobby_menu;
pub mod lobby_mode_rules;
pub mod lobby_party;
pub mod lobby_passes;
pub mod lobby_player_messages;
pub mod lobby_presence;
pub mod lobby_ranked;
pub mod lobby_session;
pub mod lobby_transport;
pub mod match_handoff;
pub mod queue_catalog;
pub mod retail_templates;
