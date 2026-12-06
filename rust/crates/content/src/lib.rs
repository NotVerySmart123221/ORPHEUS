//! Shared catalogs, hero definitions, career stat GUIDs, progression records,
//! cosmetic themes, and arcade card descriptors for build 104319.

#![forbid(unsafe_code)]

pub mod career;
pub mod catalog;
pub mod game_heroes;
pub mod game_progression;
pub mod skin_resolver;

pub const JUNKENSTEIN_MAP: u64 = 0x0800_0000_0000_06c9;
pub const JUNKENSTEIN_REVENGE: u64 = 0x0230_0000_0000_0003;
pub const JUNKENSTEIN_ENDLESS: u64 = 0x0230_0000_0000_002a;

/// One custom-game setting override row shared between lobby settings and PvP mode rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct SettingRow {
    pub id: u32,
    pub value_type: u32,
    pub raw: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SkinTheme {
    pub guid: u64,
    pub golden: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WheelCosmetics {
    pub sprays: [u64; 4],
    pub emotes: [u64; 4],
    pub emote_aliases: [u64; 4],
    pub emote_blend_trees: [u64; 4],
    pub voice_effects: [u64; 4],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JunkensteinCard {
    pub mode: u64,
    pub players: u8,
    pub difficulty: u64,
    pub challenge: Option<u32>,
}

impl JunkensteinCard {
    pub fn from_index(index: u32) -> Option<Self> {
        let difficulty = match index {
            0x3c | 0x43 => 0x195e,
            0x3d | 0x44 => 0x195f,
            0x4a | 0x49 | 0x16b..=0x170 => 0x26df,
            0x3e | 0x45 => 0x1960,
            _ => return None,
        };
        let challenge = match index {
            0x16b => Some(0x7d53),
            0x16c => Some(0x7d54),
            0x16d => Some(0x7d60),
            0x16e => Some(0x7d61),
            0x16f => Some(0x7d62),
            0x170 => Some(0x7d63),
            _ => None,
        };
        let mode = match index {
            0x43 | 0x44 | 0x49 | 0x45 => JUNKENSTEIN_ENDLESS,
            _ => JUNKENSTEIN_REVENGE,
        };
        Some(Self {
            mode,
            players: if index == 0x16e { 3 } else { 4 },
            difficulty: 0x0d80_0000_0000_0000 | difficulty,
            challenge,
        })
    }
}
