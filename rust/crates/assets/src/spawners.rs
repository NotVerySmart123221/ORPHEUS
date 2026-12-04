//! Pure-Rust AI spawner catalog (`data/ai_spawners_174.json`).
//!
//! Ported from `tools/extract_ai_spawners.py`.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use orpheus_stu::{Asset, Value};
use serde_json::{Map, Value as Json, json};

use crate::{Install, Output, Result, asset_error, guid_hex, maps};

pub const AI_SPAWNERS: &str = "data/ai_spawners_174.json";

const SOURCE_NOTE: &str = "Build 1.74.0.0.104319: each map's ENTITY chunk (0x0DD0000B << 32 | map index), its \
STUECAISpawnerInstanceData and STUECHintPointInstanceData instances (tools/extract_ai_spawners.py); \
hero bodies from the heroes' m_gameplayEntity, their health, armor and shields from the body's \
overrides of 0033's vars 199, 221, 1736, speed = the mover's run_forward. team: TeamIndex (0 blue, \
1 red). identifier: the mode identifier the spawner needs (null: every mode). vars: the graphs' \
variable overrides.";

const SPAWNER: u32 = 0x9925_7985;
const HINT: u32 = 0xF199_249B;
const OVERRIDE: u32 = 0x5866_C45E;
const LIST: u32 = 0x0661_0EBC;
const IDENTIFIER: u32 = 0xFF80_C481;
const INT_VAR: u32 = 0x12E4_34A1;
const GRAPH_STRIDE: usize = 40;
const HERO_PREFIX: u64 = 0x02E0;

const STU_HERO: u32 = 0x7C34_57DC;
const STU_STATESCRIPT_COMPONENT: u32 = 0xFD02_4F42;
const STU_CHARACTER_MOVER_COMPONENT: u32 = 0x6EFD_BD73;

pub fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    let selected = maps::selected_maps(install)?;
    let chunk_guids: Vec<u64> = selected
        .iter()
        .map(|&map_guid| 0x0DD0_000B_0000_0000 | (map_guid & 0xFFFF_FFFF))
        .collect();
    let chunks: BTreeMap<u64, Vec<u8>> = install
        .game()
        .read_all(&chunk_guids)
        .into_iter()
        .map(|(guid, res)| {
            let bytes = res.map_err(|e| {
                asset_error(format!("missing ENTITY chunk {}: {e}", guid_hex(guid)))
            })?;
            Ok((0x0800_0000_0000_0000 | (guid & 0xFFFF_FFFF), bytes))
        })
        .collect::<Result<_>>()?;

    let mut maps_out = Map::new();
    let mut hero_guids: BTreeSet<u64> = BTreeSet::new();
    for (&map_guid, raw) in &chunks {
        let (found, hints) = parse_spawners(raw);
        if !found.is_empty() {
            for item in &found {
                if let Some(hex) = item.get("hero").and_then(Json::as_str) {
                    if let Ok(hero) = u64::from_str_radix(hex.trim_start_matches("0x"), 16) {
                        hero_guids.insert(hero);
                    }
                }
            }
            maps_out.insert(
                guid_hex(map_guid),
                json!({
                    "hints": hints,
                    "spawners": found,
                }),
            );
        }
    }

    if let Some(&bad) = hero_guids.iter().find(|&&h| (h >> 48) != HERO_PREFIX) {
        return Err(asset_error(format!("not a hero GUID: {}", guid_hex(bad))));
    }
    if !maps_out.contains_key(&guid_hex(maps::PRACTICE_RANGE_MAP)) {
        return Err(asset_error(
            "the local map export contains no Practice Range spawners",
        ));
    }

    let heroes_out = collect_hero_bodies(install, &hero_guids)?;
    let doc = json!({
        "_source": SOURCE_NOTE,
        "heroes": heroes_out,
        "maps": maps_out,
    });
    Ok(vec![Output::json(AI_SPAWNERS, &doc)])
}

fn parse_spawners(data: &[u8]) -> (Vec<Json>, Map<String, Json>) {
    let mut out = Vec::new();
    let mut hints = Map::new();
    if data.len() < 16 {
        return (out, hints);
    }
    let count = u32_le(data, 0) as usize;
    let mut position = u32_le(data, 8) as usize;
    for index in 0..count {
        if position + 24 > data.len() {
            break;
        }
        let size = u32_le(data, position + 20) as usize;
        let body = position + 24;
        if body + 112 > data.len() {
            break;
        }
        let translation = [
            f32_le(data, body + 24),
            f32_le(data, body + 28),
            f32_le(data, body + 32),
        ];
        let rotation = [
            f32_le(data, body + 48),
            f32_le(data, body + 52),
            f32_le(data, body + 56),
            f32_le(data, body + 60),
        ];
        let comp_count = u32_le(data, body + 64) as usize;
        for k in 0..comp_count {
            let entry = body + 112 + 8 * k;
            if entry + 8 > data.len() {
                break;
            }
            let blob = entry + u32_le(data, entry + 4) as usize;
            if blob + 12 > data.len() || &data[blob..blob + 4] != b"DUTS" {
                continue;
            }
            let inst = blob + u32_le(data, blob + 8) as usize;
            if inst + 4 > data.len() {
                continue;
            }
            let kind = u32_le(data, inst);
            if kind == HINT && inst + 24 <= data.len() {
                let id = u64_le(data, inst + 16);
                hints.insert(
                    guid_hex(id),
                    json!([
                        round_dec(translation[0], 4),
                        round_dec(translation[1], 4),
                        round_dec(translation[2], 4),
                    ]),
                );
            }
            if kind != SPAWNER || inst + 62 > data.len() {
                continue;
            }
            let mut graphs = Vec::new();
            let mut variables = Map::new();
            let graphs_rel = u64_le(data, inst + 40) as usize;
            if graphs_rel != 0 && blob + graphs_rel + 16 <= data.len() {
                let total = u64_le(data, blob + graphs_rel) as usize;
                let first = u64_le(data, blob + graphs_rel + 8) as usize;
                for n in 0..total {
                    let at = blob + first + GRAPH_STRIDE * n;
                    if at + 24 > data.len() {
                        break;
                    }
                    graphs.push(guid_hex(u64_le(data, at + 8)));
                    let ov_rel = u64_le(data, at + 16) as usize;
                    if ov_rel != 0 {
                        for item in offsets(data, blob, blob + ov_rel) {
                            let ov = blob + item;
                            if ov + 32 <= data.len() && u32_le(data, ov) == OVERRIDE {
                                let name = guid_hex(u64_le(data, ov + 16));
                                let val_off = u64_le(data, ov + 24) as usize;
                                variables
                                    .insert(name, parse_override_value(data, blob, blob + val_off));
                            }
                        }
                    }
                }
            }
            let identifier = u64_le(data, inst + 32);
            out.push(json!({
                "placeable": index,
                "hero": guid_hex(u64_le(data, inst + 16)),
                "team": i32_le(data, inst + 56),
                "identifier": if identifier != 0 { Json::String(guid_hex(identifier)) } else { Json::Null },
                "position": [
                    round_dec(translation[0], 4),
                    round_dec(translation[1], 4),
                    round_dec(translation[2], 4),
                ],
                "rotation": [
                    round_dec(rotation[0], 6),
                    round_dec(rotation[1], 6),
                    round_dec(rotation[2], 6),
                    round_dec(rotation[3], 6),
                ],
                "graphs": graphs,
                "vars": variables,
                "flags": [data[inst + 60], data[inst + 61]],
            }));
        }
        if size == 0 {
            break;
        }
        position += size;
    }
    (out, hints)
}

fn offsets(data: &[u8], blob: usize, at: usize) -> Vec<usize> {
    if at + 16 > data.len() {
        return Vec::new();
    }
    let total = u64_le(data, at) as usize;
    let first = u64_le(data, at + 8) as usize;
    (0..total)
        .filter_map(|n| {
            let pos = blob + first + 8 * n;
            (pos + 8 <= data.len()).then(|| u64_le(data, pos) as usize)
        })
        .collect()
}

fn parse_override_value(data: &[u8], blob: usize, at: usize) -> Json {
    if at + 4 > data.len() {
        return Json::Null;
    }
    let kind = u32_le(data, at);
    if kind == LIST && at + 24 <= data.len() {
        let items: Vec<Json> = offsets(data, blob, blob + u64_le(data, at + 16) as usize)
            .into_iter()
            .map(|item| parse_override_value(data, blob, blob + item))
            .collect();
        return Json::Array(items);
    }
    if kind == IDENTIFIER && at + 48 <= data.len() {
        return Json::String(guid_hex(u64_le(data, at + 40)));
    }
    if kind == INT_VAR && at + 20 <= data.len() {
        return json!(i32_le(data, at + 16));
    }
    Json::String(format!("type 0x{kind:08X}"))
}

fn collect_hero_bodies(install: &Install, heroes: &BTreeSet<u64>) -> Result<Map<String, Json>> {
    let mut out = Map::new();
    for &hero_guid in heroes {
        let hero_asset = install.stu(hero_guid)?;
        let hero_obj = hero_asset
            .instance(STU_HERO)
            .ok_or_else(|| asset_error(format!("missing STUHero in {}", guid_hex(hero_guid))))?;
        let body_guid = hero_obj.guid("m_gameplayEntity");
        if body_guid == 0 {
            return Err(asset_error(format!(
                "no m_gameplayEntity in {}",
                guid_hex(hero_guid)
            )));
        }
        let name = install
            .string(hero_obj.guid("m_0EDCE350"))
            .unwrap_or_default();
        let body_asset = install.stu(body_guid)?;
        let (health, armor, shields, speed) = body_values(&body_asset);
        out.insert(
            guid_hex(hero_guid),
            json!({
                "name": name,
                "body": guid_hex(body_guid),
                "health": health,
                "armor": armor,
                "shields": shields,
                "speed": speed,
            }),
        );
    }
    Ok(out)
}

fn body_values(asset: &Asset) -> (f64, f64, f64, f64) {
    let mut health = 0.0;
    let mut armor = 0.0;
    let mut shields = 0.0;
    if let Some(script) = asset.instance(STU_STATESCRIPT_COMPONENT) {
        if let Some(Value::Array(graphs)) = script.get("m_B634821A") {
            for graph_val in graphs {
                let Some(graph_obj) = asset.resolve(graph_val) else {
                    continue;
                };
                if let Some(Value::Array(entries)) = graph_obj.get("m_1EB5A024") {
                    for entry_val in entries {
                        let Some(entry) = asset.resolve(entry_val) else {
                            continue;
                        };
                        let var_idx = entry.guid("m_0D09D2D9") & 0xFFFF_FFFF_FFFF;
                        let Some(val_obj) = entry.get("m_value").and_then(|v| asset.resolve(v))
                        else {
                            continue;
                        };
                        let num = match val_obj.get("m_value") {
                            Some(Value::Int(n)) => Some(*n as f64),
                            Some(Value::UInt(n)) => Some(*n as f64),
                            Some(Value::Float(f)) => format!("{}", *f as f32).parse::<f64>().ok(),
                            _ => None,
                        };
                        if let Some(v) = num {
                            match var_idx {
                                0x00C7 => health = v,
                                0x00DD => armor = v,
                                0x06C8 => shields = v,
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
    }
    let speed = asset
        .instance(STU_CHARACTER_MOVER_COMPONENT)
        .and_then(|mover| mover.f32("m_CFD3E635"))
        .and_then(|v| format!("{v}").parse::<f64>().ok())
        .unwrap_or(0.0);
    (health, armor, shields, speed)
}

fn round_dec(v: f32, digits: i32) -> f64 {
    let scale = 10f64.powi(digits);
    (f64::from(v) * scale).round_ties_even() / scale
}

fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

fn i32_le(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

fn u64_le(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

fn f32_le(bytes: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}
