//! Retail 104319 matchmaking queue catalog (`data/game_queues_174.json`).
//!
//! Unifies Quick Play, Play vs. AI, Competitive, and all Arcade cards (including
//! Junkenstein and seasonal celebration map variants) onto a single data-driven
//! queue resolver.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader},
    path::Path,
};

use serde::Deserialize;

use crate::{accounts::parse_guid, game_content::JunkensteinCard, lobby_ranked::CARD_BASE};

#[derive(Clone, Debug, Deserialize)]
struct RawQueueCatalog {
    #[serde(default)]
    cards: BTreeMap<String, RawQueueCard>,
    #[serde(default)]
    variants: BTreeMap<String, Vec<RawCelebrationVariant>>,
}

#[derive(Clone, Debug, Deserialize)]
struct RawQueueCard {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    competitive: bool,
    #[serde(default)]
    groups_only: bool,
    #[serde(default)]
    max_party: u8,
    #[serde(default)]
    maps: Vec<RawQueueMap>,
    #[serde(default)]
    rulesets: Vec<RawQueueRuleset>,
    #[serde(default)]
    ai_teams: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    roles: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize)]
struct RawQueueMap {
    map: String,
    #[serde(default)]
    modes: Vec<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct RawQueueRuleset {
    #[serde(default)]
    free_for_all: bool,
    mode: String,
    #[serde(default)]
    mode_name: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    players: u8,
    #[serde(default)]
    ruleset: Option<String>,
    #[serde(default)]
    team_sizes: BTreeMap<String, u8>,
    #[serde(default)]
    teams: u8,
}

#[derive(Clone, Debug, Deserialize)]
struct RawCelebrationVariant {
    celebration: String,
    map: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueueMapEntry {
    pub map_guid: u64,
    pub modes: Vec<u64>,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueueRuleset {
    pub ruleset_guid: Option<u64>,
    pub mode_guid: u64,
    pub mode_name: String,
    pub name: String,
    pub free_for_all: bool,
    pub players: u8,
    pub teams: u8,
    pub team_sizes: [u8; 2],
}

#[derive(Clone, Debug)]
pub struct QueueCard {
    pub card_guid: u64,
    pub name: String,
    pub competitive: bool,
    pub groups_only: bool,
    pub max_party: u8,
    pub has_ai_teams: bool,
    pub has_roles: bool,
    pub maps: Vec<QueueMapEntry>,
    pub rulesets: Vec<QueueRuleset>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CelebrationVariant {
    pub celebration: u64,
    pub map_guid: u64,
}

/// One resolved candidate `(map, mode, ruleset)` for launching a queued match.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueueMapCandidate {
    pub card_guid: u64,
    pub card_name: String,
    pub map_guid: u64,
    pub mode_guid: u64,
    pub mode_name: String,
    pub free_for_all: bool,
    pub team_sizes: [u8; 2],
    pub competitive: bool,
    pub junkenstein: Option<JunkensteinCard>,
}

/// Parsed retail 104319 queue catalog from `data/game_queues_174.json`.
#[derive(Clone, Debug, Default)]
pub struct QueueCatalog {
    cards: BTreeMap<u64, QueueCard>,
    variants: BTreeMap<u64, Vec<CelebrationVariant>>,
}

impl QueueCatalog {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let raw: RawQueueCatalog =
            serde_json::from_reader(BufReader::new(File::open(path)?)).map_err(invalid)?;
        let mut cards = BTreeMap::new();
        for (card_key, card) in raw.cards {
            let Some(card_guid) = parse_guid(&card_key) else {
                continue;
            };
            let maps = card
                .maps
                .into_iter()
                .filter_map(|entry| {
                    let map_guid = parse_guid(&entry.map)?;
                    let modes = entry
                        .modes
                        .iter()
                        .filter_map(|mode| parse_guid(mode))
                        .collect();
                    Some(QueueMapEntry {
                        map_guid,
                        modes,
                        name: entry.name.unwrap_or_default(),
                    })
                })
                .collect();
            let rulesets = card
                .rulesets
                .into_iter()
                .filter_map(|rs| {
                    let mode_guid = parse_guid(&rs.mode)?;
                    let ruleset_guid = rs.ruleset.as_deref().and_then(parse_guid);
                    let team_sizes =
                        resolve_team_sizes(rs.free_for_all, rs.players, &rs.team_sizes);
                    let mode_name = rs.mode_name.unwrap_or_default();
                    Some(QueueRuleset {
                        ruleset_guid,
                        mode_guid,
                        mode_name: mode_name.clone(),
                        name: rs.name.unwrap_or(mode_name),
                        free_for_all: rs.free_for_all,
                        players: rs.players,
                        teams: rs.teams,
                        team_sizes,
                    })
                })
                .collect();
            cards.insert(
                card_guid,
                QueueCard {
                    card_guid,
                    name: card.name.unwrap_or_else(|| format!("0x{card_guid:016X}")),
                    competitive: card.competitive,
                    groups_only: card.groups_only,
                    max_party: card.max_party,
                    has_ai_teams: !card.ai_teams.is_empty(),
                    has_roles: !card.roles.is_empty(),
                    maps,
                    rulesets,
                },
            );
        }

        let mut variants = BTreeMap::new();
        for (base_key, entries) in raw.variants {
            let Some(base_guid) = parse_guid(&base_key) else {
                continue;
            };
            let parsed: Vec<_> = entries
                .into_iter()
                .filter_map(|v| {
                    Some(CelebrationVariant {
                        celebration: parse_guid(&v.celebration)?,
                        map_guid: parse_guid(&v.map)?,
                    })
                })
                .collect();
            if !parsed.is_empty() {
                variants.insert(base_guid, parsed);
            }
        }

        Ok(Self { cards, variants })
    }

    pub fn card(&self, card_guid: u64) -> Option<&QueueCard> {
        self.cards.get(&card_guid)
    }

    pub fn len(&self) -> usize {
        self.cards.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }

    /// Resolve a seasonal holiday map variant for `base_map` given active
    /// `0x0D8...` celebration type GUIDs (from `lobby_celebrations::active_celebration_types`).
    pub fn variant_map(&self, base_map: u64, active_celebrations: &[u64]) -> Option<u64> {
        let list = self.variants.get(&base_map)?;
        for &celebration in active_celebrations {
            if let Some(found) = list.iter().find(|entry| entry.celebration == celebration) {
                return Some(found.map_guid);
            }
        }
        None
    }

    /// Build an ordered list of playable `(map, mode, ruleset)` candidates for a
    /// queue card, rotating starting map index by `rotation_seed` and preferring
    /// active seasonal map variants (with automatic fallback to the base map).
    pub fn candidates(
        &self,
        card_guid: u64,
        active_celebrations: &[u64],
        rotation_seed: u64,
    ) -> Vec<QueueMapCandidate> {
        let Some(card) = self.cards.get(&card_guid) else {
            return Vec::new();
        };
        if card.maps.is_empty() || card.rulesets.is_empty() {
            return Vec::new();
        }
        let junkenstein = if card_guid & !u64::from(u32::MAX) == CARD_BASE {
            JunkensteinCard::from_index(card_guid as u32)
        } else {
            None
        };
        let count = card.maps.len();
        let start = (rotation_seed as usize) % count;
        let mut out = Vec::with_capacity(count * 2);
        for offset in 0..count {
            let entry = &card.maps[(start + offset) % count];
            let ruleset = card
                .rulesets
                .iter()
                .find(|rs| entry.modes.contains(&rs.mode_guid))
                .or_else(|| card.rulesets.first());
            let Some(ruleset) = ruleset else {
                continue;
            };
            let mode_name = if ruleset.mode_name.is_empty() {
                card.name.clone()
            } else {
                ruleset.mode_name.clone()
            };
            let team_sizes = if let Some(jk) = junkenstein {
                [jk.players, 0]
            } else {
                ruleset.team_sizes
            };
            if let Some(variant) = self.variant_map(entry.map_guid, active_celebrations) {
                out.push(QueueMapCandidate {
                    card_guid,
                    card_name: card.name.clone(),
                    map_guid: variant,
                    mode_guid: ruleset.mode_guid,
                    mode_name: mode_name.clone(),
                    free_for_all: ruleset.free_for_all,
                    team_sizes,
                    competitive: card.competitive,
                    junkenstein,
                });
            }
            out.push(QueueMapCandidate {
                card_guid,
                card_name: card.name.clone(),
                map_guid: entry.map_guid,
                mode_guid: ruleset.mode_guid,
                mode_name,
                free_for_all: ruleset.free_for_all,
                team_sizes,
                competitive: card.competitive,
                junkenstein,
            });
        }
        out
    }
}

fn resolve_team_sizes(free_for_all: bool, players: u8, map: &BTreeMap<String, u8>) -> [u8; 2] {
    if free_for_all {
        return [players.max(1), 0];
    }
    let blue = map.get("blue").copied().unwrap_or(0);
    let red = map.get("red").copied().unwrap_or(0);
    if blue > 0 || red > 0 {
        [blue, red]
    } else if players >= 2 {
        [players / 2, players - (players / 2)]
    } else {
        [players.max(1), 0]
    }
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::lobby_celebrations::active_celebration_types;

    #[test]
    fn holiday_variant_resolution_prefers_active_celebration_then_falls_back() {
        let mut catalog = QueueCatalog::default();
        let card_guid = CARD_BASE | 0xed;
        let kings_row = 0x0800_0000_0000_00d4;
        let kings_row_winter = 0x0800_0000_0000_06b1;
        let hybrid = 0x0230_0000_0000_0016;
        let winter = 0x0d80_0000_0000_2168;
        catalog.cards.insert(
            card_guid,
            QueueCard {
                card_guid,
                name: "Quick Play".into(),
                competitive: false,
                groups_only: false,
                max_party: 6,
                has_ai_teams: false,
                has_roles: true,
                maps: vec![QueueMapEntry {
                    map_guid: kings_row,
                    modes: vec![hybrid],
                    name: "King's Row".into(),
                }],
                rulesets: vec![QueueRuleset {
                    ruleset_guid: None,
                    mode_guid: hybrid,
                    mode_name: "Hybrid".into(),
                    name: "Quick Play - Hybrid".into(),
                    free_for_all: false,
                    players: 12,
                    teams: 2,
                    team_sizes: [6, 6],
                }],
            },
        );
        catalog.variants.insert(
            kings_row,
            vec![CelebrationVariant {
                celebration: winter,
                map_guid: kings_row_winter,
            }],
        );

        let winter_events = active_celebration_types(&["winter".into()]);
        assert_eq!(winter_events, vec![winter]);
        let candidates = catalog.candidates(card_guid, &winter_events, 0);
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].map_guid, kings_row_winter);
        assert_eq!(candidates[1].map_guid, kings_row);
        assert_eq!(candidates[0].team_sizes, [6, 6]);

        let plain = catalog.candidates(card_guid, &[], 0);
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].map_guid, kings_row);
    }

    #[test]
    #[ignore = "requires the 104319 queue catalog in ORPHEUS_RUNTIME_DIR"]
    fn loads_full_104319_queue_catalog_with_quickplay_ai_comp_arcade_and_variants() {
        let runtime = PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
        let catalog = QueueCatalog::load(runtime.join("data/game_queues_174.json")).unwrap();
        assert!(catalog.len() >= 180, "expected full 104319 queue catalog");
        // Quick Play, Play vs AI, Competitive, Deathmatch, Mystery Heroes, Junkenstein
        for card in [
            0x0630_0000_0000_00ed, // Quick Play
            0x0630_0000_0000_00ef, // Quick Play Classic
            0x0630_0000_0000_0070, // Play vs AI (level 1)
            0x0630_0000_0000_01b3, // Competitive Role Queue
            0x0630_0000_0000_01b4, // Competitive Open Queue
            0x0630_0000_0000_0002, // Mystery Heroes
            0x0630_0000_0000_003c, // Junkenstein Normal
        ] {
            let candidates = catalog.candidates(card, &[], 0);
            assert!(
                !candidates.is_empty(),
                "expected playable candidates for card 0x{card:016X}"
            );
        }
        // Holiday variant: King's Row winter
        let winter = active_celebration_types(&["winter".into()]);
        assert_eq!(
            catalog.variant_map(0x0800_0000_0000_00d4, &winter),
            Some(0x0800_0000_0000_06b1)
        );
    }
}
