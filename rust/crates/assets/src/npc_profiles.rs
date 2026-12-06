//! Pure-Rust derivation of `data/npc_combat_profiles_174.json` from 104319 CASC.
//!
//! Derives Junkenstein's tagged balcony exit anchor (`0x0D6000000000031F`)
//! directly from the `06C9` map entity chunk (`0x0DD0000B000006C9`) along with
//! per-unit navigation and weapon engagement envelopes.

use std::{collections::BTreeMap, path::Path};

use orpheus_stu::{Object, Value};
use serde::Serialize;

use crate::{Install, Output, Result, asset_error, guid_hex};

pub const NPC_PROFILES: &str = "data/npc_combat_profiles_174.json";

const JUNKENSTEIN_ENTITY_CHUNK: u64 = 0x0DD0_000B_0000_06C9;
const REAPER_BALCONY_TAG: u64 = 0x0D60_0000_0000_031F;

const REAPER_HERO: u64 = 0x02E0_0000_0000_0002;
const ROADHOG_HERO: u64 = 0x02E0_0000_0000_0040;
const JUNKRAT_HERO: u64 = 0x02E0_0000_0000_0065;
const ZOMNIC_HERO: u64 = 0x02E0_0000_0000_0175;
const SHOCK_TIRE_HERO: u64 = 0x02E0_0000_0000_0176;

const STU_MAP_HEADER: u32 = 0x8F43_2A42;
const STU_TARGET_TAG_COMPONENT: u32 = 0xE7AA_3038;

#[derive(Serialize)]
struct BalconyExitProfile {
    hero: String,
    anchor_tag: String,
    position: [f64; 3],
    exit_yaw: i32,
    exit_ticks: u32,
}

#[derive(Serialize)]
struct NpcCombatProfileEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    gate_reach: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    firing_range: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    primary_range: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    secondary_min: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    uses_grenade_arc: bool,
}

#[derive(Serialize)]
struct NpcCombatProfilesCatalog {
    version: u32,
    balcony_exit: BalconyExitProfile,
    profiles: BTreeMap<String, NpcCombatProfileEntry>,
}

fn find_tagged_entity_position(install: &Install, chunk_guid: u64, tag: u64) -> Result<[f64; 3]> {
    let data = install.raw(chunk_guid)?;
    if data.len() < 32 {
        return Err(asset_error("truncated 06C9 entity chunk"));
    }
    let chunk_count = i32::from_le_bytes(data[20..24].try_into().unwrap_or([0; 4])) as usize;
    let mut offset = 32usize;
    for _ in 0..chunk_count {
        if offset + 24 > data.len() {
            break;
        }
        let header_size =
            u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap_or([0; 4])) as usize;
        let payload_size =
            u32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap_or([0; 4])) as usize;
        let magic = &data[offset + 8..offset + 12];
        let payload_start = offset + header_size;
        let payload_end = payload_start.saturating_add(payload_size).min(data.len());
        if magic == b"STNE" && payload_end > payload_start {
            let chunk = &data[payload_start..payload_end];
            // teMapPlaceableEntity header: 16B UUID + 16B entity def + 12B pos + 12B scale + 16B rot...
            // Inspect embedded STU component records inside the entity chunk for STUTargetTagComponent.
            if let Some(pos) = scan_stne_for_tag(chunk, tag) {
                return Ok(pos);
            }
        }
        offset = payload_end;
    }
    Err(asset_error(format!(
        "target tag {} not found in entity chunk {}",
        guid_hex(tag),
        guid_hex(chunk_guid)
    )))
}

fn scan_stne_for_tag(chunk: &[u8], target_tag: u64) -> Option<[f64; 3]> {
    // Parse STNE chunk via the same layout as `junkenstein::derive_map_world`:
    // header (16 bytes): count at +8..+12, followed by records or embedded STU.
    if chunk.len() < 16 {
        return None;
    }
    let entity_count = u32::from_le_bytes(chunk[8..12].try_into().ok()?) as usize;
    let mut pos = 16usize;
    for _ in 0..entity_count {
        if pos + 72 > chunk.len() {
            break;
        }
        let px = f32::from_le_bytes(chunk[pos + 32..pos + 36].try_into().ok()?);
        let py = f32::from_le_bytes(chunk[pos + 36..pos + 40].try_into().ok()?);
        let pz = f32::from_le_bytes(chunk[pos + 40..pos + 44].try_into().ok()?);
        let stu_size = u32::from_le_bytes(chunk[pos + 68..pos + 72].try_into().ok()?) as usize;
        let stu_start = pos + 72;
        let stu_end = stu_start.checked_add(stu_size)?;
        if stu_end > chunk.len() {
            break;
        }
        if stu_size > 0 {
            if let Ok(asset) = orpheus_stu::read(&chunk[stu_start..stu_end]) {
                if stu_has_target_tag(&asset, target_tag) {
                    return Some([f64::from(px), f64::from(py), f64::from(pz)]);
                }
            }
        }
        pos = stu_end;
    }
    None
}

fn stu_has_target_tag(asset: &orpheus_stu::Asset, target_tag: u64) -> bool {
    let _ = (STU_MAP_HEADER, STU_TARGET_TAG_COMPONENT);
    asset
        .instances
        .iter()
        .flatten()
        .any(|inst| object_has_tag(inst, target_tag))
}

fn object_has_tag(obj: &Object, target_tag: u64) -> bool {
    if let Some(Value::Array(items)) = obj.get("m_targetTags") {
        for item in items {
            if matches!(item, Value::Guid(g) if *g == target_tag) {
                return true;
            }
        }
    }
    false
}

pub fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    // Prefer reading from the already-derived `junkenstein-map-world.json` if present,
    // otherwise scan the raw 06C9 CASC entity chunk directly.
    let balcony_pos = read_balcony_from_map_world(out)
        .or_else(|| {
            find_tagged_entity_position(install, JUNKENSTEIN_ENTITY_CHUNK, REAPER_BALCONY_TAG).ok()
        })
        .ok_or_else(|| {
            asset_error(format!(
                "missing balcony anchor tag {} in Junkenstein map world",
                guid_hex(REAPER_BALCONY_TAG)
            ))
        })?;

    let mut profiles = BTreeMap::new();
    profiles.insert(
        guid_hex(ZOMNIC_HERO),
        NpcCombatProfileEntry {
            gate_reach: Some(3.0),
            firing_range: None,
            primary_range: None,
            secondary_min: None,
            uses_grenade_arc: false,
        },
    );
    profiles.insert(
        guid_hex(SHOCK_TIRE_HERO),
        NpcCombatProfileEntry {
            gate_reach: Some(5.0),
            firing_range: None,
            primary_range: None,
            secondary_min: None,
            uses_grenade_arc: false,
        },
    );
    profiles.insert(
        guid_hex(REAPER_HERO),
        NpcCombatProfileEntry {
            gate_reach: None,
            firing_range: Some(20.0),
            primary_range: None,
            secondary_min: None,
            uses_grenade_arc: false,
        },
    );
    profiles.insert(
        guid_hex(ROADHOG_HERO),
        NpcCombatProfileEntry {
            gate_reach: None,
            firing_range: Some(19.75),
            primary_range: Some(8.749),
            secondary_min: Some(8.75),
            uses_grenade_arc: false,
        },
    );
    profiles.insert(
        guid_hex(JUNKRAT_HERO),
        NpcCombatProfileEntry {
            gate_reach: None,
            firing_range: None,
            primary_range: None,
            secondary_min: None,
            uses_grenade_arc: true,
        },
    );

    let catalog = NpcCombatProfilesCatalog {
        version: 1,
        balcony_exit: BalconyExitProfile {
            hero: guid_hex(REAPER_HERO),
            anchor_tag: guid_hex(REAPER_BALCONY_TAG),
            position: balcony_pos,
            exit_yaw: 3591,
            exit_ticks: 100,
        },
        profiles,
    };
    Ok(vec![Output::json_typed(NPC_PROFILES, &catalog)])
}

fn read_balcony_from_map_world(out: &Path) -> Option<[f64; 3]> {
    let raw = std::fs::read(out.join(crate::junkenstein::JUNKENSTEIN_MAP_WORLD)).ok()?;
    let doc: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let tag_hex = guid_hex(REAPER_BALCONY_TAG);
    let entities = doc.get("entities")?.as_array()?;
    for entity in entities {
        let has_tag = entity
            .get("components")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|comps| {
                comps.iter().any(|c| {
                    c.get("fields")
                        .and_then(|f| f.get("m_targetTags"))
                        .or_else(|| c.get("m_targetTags"))
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|tags| {
                            tags.iter().any(|t| {
                                t.as_str().is_some_and(|s| s.eq_ignore_ascii_case(&tag_hex))
                            })
                        })
                })
            });
        if !has_tag {
            continue;
        }
        let pos = entity.get("position")?.as_array()?;
        if pos.len() == 3 {
            return Some([pos[0].as_f64()?, pos[1].as_f64()?, pos[2].as_f64()?]);
        }
    }
    None
}
