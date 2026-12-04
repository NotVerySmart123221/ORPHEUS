//! Pure-Rust character mover parameters (`data/game_movers_174.json`).
//!
//! Combines `tools/extract_game_movers.py` (32 playable heroes + AI spawner
//! heroes), `scripts/runtime_possessables.py` (possessable alternate bodies
//! such as D.Va MEKA `0x0407` and Junkrat RIP-Tire `0x039C`), and
//! `orpheus_runtime::npc_movers` (Junkenstein NPC bodies).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};

use flate2::read::GzDecoder;
use orpheus_stu::{Asset, Value};
use serde_json::{Map, Value as Json, json};

use crate::{
    Install, Output, Result, asset_error, guid_from_parts, guid_hex, heroes::GAME_HEROES,
    junkenstein::JUNKENSTEIN_NPCS, spawners::AI_SPAWNERS,
};

pub const GAME_MOVERS: &str = "data/game_movers_174.json";
const GAME_GRAPHS: &str = "data/game_graphs_174.json.gz";

const ENTITY_TYPE: u16 = 0x003;
const STU_CHARACTER_MOVER_COMPONENT: u32 = 0x6EFD_BD73;

const FIELDS: [(&str, &str); 34] = [
    ("m_1972C687", "stand_height"),
    ("m_7A70E3E3", "stand_radius"),
    ("m_4A576BC2", "stand_pogo"),
    ("m_03E04168", "crouch_height"),
    ("m_915FF368", "crouch_radius"),
    ("m_D97B3735", "crouch_pogo"),
    ("m_D4AE9D05", "ground_circle_radius"),
    ("m_5C6B4602", "ground_circle_rays"),
    ("m_6B7FDB90", "pogo_frequency"),
    ("m_E54438F7", "pogo_damping"),
    ("m_AEBAD1B0", "max_slope"),
    ("m_08FFAA0A", "step_down"),
    ("m_CFD3E635", "run_forward"),
    ("m_61D6B4E9", "run_backward"),
    ("m_19452F15", "run_strafe"),
    ("m_B470B8DA", "crouch_forward"),
    ("m_AA6F4CE1", "crouch_backward"),
    ("m_0DDD18C3", "crouch_strafe"),
    ("m_DAA0618B", "accel_ground"),
    ("m_E631BA84", "accel_air"),
    ("m_D24BF4E6", "accel_air_touching"),
    ("m_E0A0FE25", "decel_ground_base"),
    ("m_6F25AA23", "decel_ground_base_speed"),
    ("m_4E03E892", "decel_ground_per_speed"),
    ("m_142DA8D4", "decel_air_base"),
    ("m_031FE7EE", "decel_air_base_speed"),
    ("m_8895A9C8", "decel_air_per_speed"),
    ("m_EC289987", "jump_speed"),
    ("m_C2C40969", "gravity_scale"),
    ("m_B74245E8", "terminal_velocity"),
    ("m_975F21A5", "terminal_velocity_up"),
    ("m_B99EC983", "ground_gravity_accel"),
    ("m_CEF4898C", "ground_gravity_decel"),
    ("m_D4A3C694", "character_collision"),
];

pub fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    let mut table: BTreeMap<String, Json> = BTreeMap::new();

    // 1. Playable heroes (`data/game_heroes_174.json`)
    let heroes = read_json(&out.join(GAME_HEROES))?;
    let mut hero_rows: Vec<(String, String)> = Vec::new();
    if let Some(map) = heroes.as_object() {
        for entry in map.values() {
            if let (Some(body), Some(name)) = (
                entry.get("body").and_then(Json::as_str),
                entry.get("name").and_then(Json::as_str),
            ) {
                hero_rows.push((body.to_owned(), name.to_owned()));
            }
        }
    }

    // 2. AI spawner heroes (`data/ai_spawners_174.json`)
    let spawners_path = out.join(AI_SPAWNERS);
    if spawners_path.is_file() {
        let spawners = read_json(&spawners_path)?;
        if let Some(map) = spawners.get("heroes").and_then(Json::as_object) {
            for entry in map.values() {
                if let (Some(body), Some(name)) = (
                    entry.get("body").and_then(Json::as_str),
                    entry.get("name").and_then(Json::as_str),
                ) {
                    hero_rows.push((body.to_owned(), name.to_owned()));
                }
            }
        }
    }

    for (body_key, name) in hero_rows {
        let body_guid = parse_guid(&body_key)?;
        if let Some(mut mover) = extract_mover(install, body_guid)? {
            mover.insert("name".into(), json!(name));
            table.insert(body_key, Json::Object(mover));
        }
    }

    // 3. Possessable alternate bodies from `data/game_graphs_174.json.gz` (no `name` field)
    let graphs_path = out.join(GAME_GRAPHS);
    if graphs_path.is_file() {
        let bundle = read_gzip_json(&graphs_path)?;
        for body_key in possessable_entities(&bundle) {
            if table.contains_key(&body_key) {
                continue;
            }
            let body_guid = parse_guid(&body_key)?;
            let mover = extract_mover(install, body_guid)?.ok_or_else(|| {
                asset_error(format!(
                    "missing character mover for possessable {body_key}"
                ))
            })?;
            table.insert(body_key, Json::Object(mover));
        }
    }

    // 4. Junkenstein NPC definitions (`data/junkenstein/junkenstein-npcs.json`)
    let npcs_path = out.join(JUNKENSTEIN_NPCS);
    if npcs_path.is_file() {
        let npcs = read_json(&npcs_path)?;
        if let Some(defs) = npcs.get("definitions").and_then(Json::as_array) {
            for row in defs {
                let body_key = row
                    .get("body")
                    .and_then(Json::as_str)
                    .ok_or_else(|| asset_error("Junkenstein NPC missing body"))?;
                let name = row
                    .get("name")
                    .and_then(Json::as_str)
                    .ok_or_else(|| asset_error("Junkenstein NPC missing name"))?;
                let body_guid = parse_guid(body_key)?;
                let mut mover = extract_mover(install, body_guid)?.ok_or_else(|| {
                    asset_error(format!("missing character mover for NPC {body_key}"))
                })?;
                mover.insert("name".into(), json!(name));
                table.insert(guid_hex(body_guid), Json::Object(mover));
            }
        }
    }

    let map: Map<String, Json> = table.into_iter().collect();
    Ok(vec![Output::json(GAME_MOVERS, &Json::Object(map))])
}

fn extract_mover(install: &Install, body_guid: u64) -> Result<Option<Map<String, Json>>> {
    let index = body_guid & 0xFFFF_FFFF_FFFF;
    let guid = guid_from_parts(ENTITY_TYPE, index);
    if install.game().asset(guid).is_none() {
        return Ok(None);
    }
    let asset: Asset = install.stu(guid)?;
    let Some(mover) = asset
        .instances
        .iter()
        .flatten()
        .find(|obj| obj.class == STU_CHARACTER_MOVER_COMPONENT)
    else {
        return Ok(None);
    };

    let mut out = Map::new();
    for (field_name, key) in FIELDS {
        let number = match mover.get(field_name) {
            Some(Value::Float(v)) => short_f32(*v as f32),
            Some(Value::Int(v)) => *v as f64,
            Some(Value::UInt(v)) => *v as f64,
            _ => match key {
                "ground_circle_radius" => 0.25,
                "ground_circle_rays" => 4.0,
                "accel_air_touching" => 0.5,
                "character_collision" => 1.0,
                _ => {
                    return Err(asset_error(format!(
                        "{}: missing mover field {field_name} ({key})",
                        guid_hex(body_guid)
                    )));
                }
            },
        };
        if !number.is_finite() || number < 0.0 {
            return Err(asset_error(format!(
                "{}: invalid mover field {field_name} ({key})",
                guid_hex(body_guid)
            )));
        }
        if matches!(key, "ground_circle_rays" | "character_collision") {
            out.insert(key.into(), json!(number as u32));
        } else {
            out.insert(key.into(), json!(number));
        }
    }
    Ok(Some(out))
}

fn possessable_entities(bundle: &Json) -> BTreeSet<String> {
    let bodies = bundle.get("bodies").and_then(Json::as_object);
    let mut result = BTreeSet::new();
    for graph in bundle
        .get("graphs")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        let Some(nodes) = graph.get("nodes").and_then(Json::as_array) else {
            continue;
        };
        if !nodes
            .iter()
            .any(|node| node.get("class").and_then(Json::as_str) == Some("STU_CA861E44"))
        {
            continue;
        }
        for node in nodes {
            if node.get("class").and_then(Json::as_str) != Some("STU_B6E3C77D") {
                continue;
            }
            let Some(guid) = node
                .get("fields")
                .and_then(|f| f.get("m_entityDefinition"))
                .and_then(|e| e.get("m_entityDef"))
                .and_then(Json::as_str)
            else {
                continue;
            };
            if guid.starts_with("0x0400") && bodies.is_none_or(|b| !b.contains_key(guid)) {
                result.insert(guid.to_owned());
            }
        }
    }
    result
}

fn short_f32(v: f32) -> f64 {
    format!("{v}").parse::<f64>().unwrap_or(f64::from(v))
}

fn read_json(path: &Path) -> Result<Json> {
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(|e| asset_error(format!("{}: {e}", path.display())))
}

fn read_gzip_json(path: &Path) -> Result<Json> {
    let bytes = fs::read(path)?;
    let mut text = Vec::new();
    GzDecoder::new(bytes.as_slice()).read_to_end(&mut text)?;
    serde_json::from_slice(&text).map_err(|e| asset_error(format!("{}: {e}", path.display())))
}

fn parse_guid(text: &str) -> Result<u64> {
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .ok_or_else(|| asset_error(format!("expected hex GUID, got {text:?}")))?;
    u64::from_str_radix(hex, 16).map_err(|_| asset_error(format!("invalid hex GUID {text:?}")))
}
