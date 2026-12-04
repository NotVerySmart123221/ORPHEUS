//! Pure-Rust map placements, objective/room bindings, collision keys, and prop
//! collision catalogs (`game_maps_174.json`, `collision_keys_174.json`,
//! `collision_props_174.json`, and auxiliary `map-graph-roots.json`).
//!
//! Replaces `MapEntities.csproj`, `CascRecords.csproj`, `runtime_map_records.py`,
//! `runtime_room_bindings.py`, and `extract_game_maps.py`.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
};

use orpheus_stu::{Asset, Object, Types, Value};
use serde_json::{Map, Value as Json, json};

use crate::{
    Install, Output, Result, asset_error, guid_from_parts, guid_hex, guid_name, guid_type,
    prop_shapes::{self, MOVER, add32, dot32, rotate32, scale32, sub32, unrotate32},
};

pub const GAME_MAPS: &str = "data/game_maps_174.json";
pub const COLLISION_KEYS: &str = "data/collision_keys_174.json";
pub const COLLISION_PROPS: &str = "data/collision_props_174.json";
pub const MAP_GRAPH_ROOTS: &str = "map-graph-roots.json";

pub const PRACTICE_RANGE_MAP: u64 = 0x0800_0000_0000_0688;
pub const JUNKENSTEIN_MAP: u64 = 0x0800_0000_0000_06C9;

const MAP_HEADER_TYPE: u16 = 0x09F;
const GAMEMODE_TYPE: u16 = 0x0C5;
const MODEL_TYPE: u16 = 0x00C;

const STU_MAP_HEADER: u32 = 0x0251_4B6A;
const STU_MODEL_COMPONENT: u32 = 0x1918_35F9;
const STU_STATESCRIPT_COMPONENT: u32 = 0xFD02_4F42;
const STU_STATESCRIPT_INSTANCE_DATA: u32 = 0x7552_6BC2;
const STU_TARGET_TAG_INSTANCE_DATA: u32 = 0x6410_0592;
const STU_SPAWN_TEAMS_INSTANCE_DATA: u32 = 0x7D17_5935;

const SPAWN_COMP: u32 = 0x737C_5C41;
const REQUIRED_COMP: u32 = 0xCA1F_B0B8;
const MODEL_COMP: u32 = 0x1918_35F9;

const LIGHT: u8 = 7;
const AREA: u8 = 8;
const ENTITY: u8 = 9;

const OBJECTIVE_GRAPH: u32 = 0x0F4C;
const POINT_GRAPH: u32 = 0x0E8E;
const POINT_OUTLINE_GRAPH: u32 = 0x0B78;
const PAYLOAD_GRAPH: u32 = 0x1225;
const PAYLOAD_WAYPOINT_GRAPH: u32 = 0x121E;
const PAYLOAD_GATE_IMPACT_GRAPH: u32 = 0x0C78;
const GATE_DEBRIS_GRAPH: u32 = 0x19FA;
const GATE_DEBRIS_PROP_GRAPH: u32 = 0x0E41;
const ROOM_BARRIER_GRAPH: u32 = 0x0FA8;
const ROOM_VISIBILITY_GRAPH: u32 = 0x0D73;
const ROOM_HEALING_GRAPH: u32 = 0x0D62;
const ROOM_RESTRICTED_GRAPH: u32 = 0x0E8B;
const SPAWN_DOOR_GRAPH: u32 = 0x0D32;

const ASSAULT_MODE: u32 = 0x14;
const ESCORT_MODE: u32 = 0x15;
const HYBRID_MODE: u32 = 0x16;
const CONTROL_MODE: u32 = 0x17;

const FFA_TAG: u32 = 0x0413;
const ROOM_PANEL_SIZE: f64 = 4.0;
const PARAMETRIC_INSTANCE: u32 = 0xE42D_9464;
const WAYPOINT_INSTANCE: u32 = 0xB1B9_C667;
const OBJECTIVE_AREA_TAG: u32 = 0x6410_0592;

const TAG_TYPE_PREFIX: u64 = 0x0D60_0000_0000_0000;

#[derive(Clone, Debug)]
struct MapHeader {
    map: u32,
    modes: Vec<u32>,
    path: String,
    state: Option<String>,
    display_name: Option<String>,
}

#[derive(Debug)]
struct EntityPlaceable {
    definition: u64,
    identifier: u64,
    position: [f32; 3],
    scale: [f32; 3],
    rotation: [f32; 4],
    client_id: u16,
    order: (u16, usize),
    uuid: [u8; 16],
    rail_start: Option<[u8; 16]>,
    capture_area: Option<[u8; 16]>,
    rail_curve: Option<[[f32; 3]; 3]>,
    components: Vec<Asset>,
}

#[derive(Debug)]
struct ParsedMap {
    first_entity: u32,
    entities: Vec<EntityPlaceable>,
    capture_areas: HashMap<[u8; 16], Vec<[f64; 10]>>,
}

#[derive(Default)]
struct DefCache {
    components: HashMap<u32, HashSet<u32>>,
    models: HashMap<u32, u32>,
    script_bindings: HashMap<u32, BTreeMap<u32, BTreeMap<u32, Json>>>,
}

/// Selected maps (Practice Range, Junkenstein, and all non-lobby PvP maps) used by
/// `ai_spawners_174.json` and `game_graphs_174.json.gz`.
pub fn selected_maps(install: &Install) -> Result<BTreeSet<u64>> {
    let headers = load_map_headers(install)?;
    let mut selected = BTreeSet::new();
    selected.insert(PRACTICE_RANGE_MAP);
    selected.insert(JUNKENSTEIN_MAP);
    for (guid, _) in pvp_headers(&headers)? {
        selected.insert(guid);
    }
    Ok(selected)
}

/// Derive `data/game_maps_174.json`, `data/collision_keys_174.json`, and
/// `data/collision_props_174.json`.
pub fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    let bundle = build_all(install)?;
    Ok(vec![
        Output::json(GAME_MAPS, &bundle.game_maps),
        Output::json(COLLISION_KEYS, &bundle.collision_keys),
        Output::json(COLLISION_PROPS, &bundle.collision_props),
    ])
}

/// Derive auxiliary `map-graph-roots.json` (sorted objective placement graph IDs).
pub fn derive_map_graph_roots(install: &Install) -> Result<Output> {
    let bundle = build_all(install)?;
    Ok(Output::json_typed(MAP_GRAPH_ROOTS, &bundle.map_graph_roots))
}

/// Return the sorted objective placement graph IDs directly in Rust (for Stage 1C-4).
pub fn map_graph_roots(install: &Install) -> Result<Vec<u32>> {
    Ok(build_all(install)?.map_graph_roots)
}

struct BuiltMaps {
    game_maps: Json,
    collision_keys: Json,
    collision_props: Json,
    map_graph_roots: Vec<u32>,
}

fn build_all(install: &Install) -> Result<BuiltMaps> {
    let all_headers = load_map_headers(install)?;
    let active_headers = authored_map_headers(&all_headers)?;
    let pvp = pvp_headers(&all_headers)?;
    let mode_ids = load_mode_ids(install)?;

    // Batch-read LIGHT (0x09), AREA (0x0A), and ENTITY (0x0B) chunks for all 95 authored maps.
    let mut chunk_guids = Vec::with_capacity(active_headers.len() * 3);
    for &map_guid in active_headers.keys() {
        let idx = map_guid & 0xFFFF_FFFF;
        chunk_guids.push(0x0DD0_0009_0000_0000 | idx);
        chunk_guids.push(0x0DD0_000A_0000_0000 | idx);
        chunk_guids.push(0x0DD0_000B_0000_0000 | idx);
    }
    let raw_chunks: HashMap<u64, Vec<u8>> = install
        .game()
        .read_all(&chunk_guids)
        .into_iter()
        .filter_map(|(guid, res)| res.ok().map(|bytes| (guid, bytes)))
        .collect();

    // Parse all 95 maps once and collect all referenced 003 entity definitions.
    let mut parsed_maps: HashMap<u64, ParsedMap> = HashMap::with_capacity(active_headers.len());
    let mut needed_defs: BTreeSet<u64> = BTreeSet::new();
    for (&map_guid, header) in &active_headers {
        let idx = map_guid & 0xFFFF_FFFF;
        let light = raw_chunks
            .get(&(0x0DD0_0009_0000_0000 | idx))
            .ok_or_else(|| asset_error(format!("missing LIGHT chunk for map 0x{idx:04X}")))?;
        let area = raw_chunks
            .get(&(0x0DD0_000A_0000_0000 | idx))
            .ok_or_else(|| asset_error(format!("missing AREA chunk for map 0x{idx:04X}")))?;
        let entity = raw_chunks
            .get(&(0x0DD0_000B_0000_0000 | idx))
            .ok_or_else(|| asset_error(format!("missing ENTITY chunk for map 0x{idx:04X}")))?;
        let capture = header
            .modes
            .iter()
            .any(|m| matches!(*m, ASSAULT_MODE | HYBRID_MODE | CONTROL_MODE));
        let parsed = parse_map_chunks(light, area, entity, capture)?;
        for ent in &parsed.entities {
            if (ent.definition >> 48) == 0x0400 {
                needed_defs.insert(ent.definition);
            }
        }
        parsed_maps.insert(map_guid, parsed);
    }

    // Batch-decode only the 003 definitions referenced by the 95 maps.
    let def_guids: Vec<u64> = needed_defs.iter().copied().collect();
    let decoded_defs: HashMap<u64, Asset> = install
        .stu_all(&def_guids)
        .into_iter()
        .filter_map(|(guid, res)| res.ok().map(|asset| (guid, asset)))
        .collect();
    let def_cache = build_def_cache(&decoded_defs);

    let mut combined_maps = Map::new();

    // 1a. Practice Range (0688)
    if let Some(p_header) = all_headers
        .iter()
        .find(|h| h.map == (PRACTICE_RANGE_MAP & 0xFFFF_FFFF) as u32)
    {
        let parsed = &parsed_maps[&PRACTICE_RANGE_MAP];
        let mut entry = build_map_entry(
            p_header,
            parsed,
            &def_cache,
            &mode_ids,
            Some(&def_cache.models),
            None,
        )?;
        let (room_placeables, scene_placeables, target_console) = practice_room_placeables(parsed);
        if !room_placeables.is_empty() {
            entry.insert(
                "practice_room_placeables".into(),
                Json::Array(room_placeables),
            );
        }
        if !scene_placeables.is_empty() {
            entry.insert("practice_scene_placeables".into(), json!(scene_placeables));
        }
        if let Some(console) = target_console {
            entry.insert("hero_target_console".into(), console);
        }
        combined_maps.insert(guid_hex(PRACTICE_RANGE_MAP), Json::Object(entry));
    }

    // 1b. Junkenstein (06C9)
    let j_header = all_headers
        .iter()
        .find(|h| h.map == (JUNKENSTEIN_MAP & 0xFFFF_FFFF) as u32)
        .ok_or_else(|| asset_error("missing 09F map header for Junkenstein (06C9)"))?;
    {
        let parsed = &parsed_maps[&JUNKENSTEIN_MAP];
        let mut entry = build_map_entry(
            j_header,
            parsed,
            &def_cache,
            &mode_ids,
            Some(&def_cache.models),
            None,
        )?;
        if entry
            .get("spawns")
            .and_then(Json::as_array)
            .is_none_or(Vec::is_empty)
        {
            let mut pve_spawns = Vec::new();
            for (number, entity) in parsed.entities.iter().enumerate() {
                let tags = target_tags(&entity.components);
                if !tags.contains(&0x0310) {
                    continue;
                }
                pve_spawns.push(json!({
                    "team": 0,
                    "position": f32_vec3(entity.position),
                    "yaw": yaw(entity.rotation),
                    "placeable": parsed.first_entity + number as u32,
                    "entity_index": number,
                    "rotation": f32_vec4(entity.rotation),
                    "tags": tags.iter().map(|&t| guid_hex(guid_from_parts(0x6C, u64::from(t)))).collect::<Vec<_>>(),
                    "teams": spawn_teams(&entity.components),
                }));
            }
            if pve_spawns.is_empty() {
                return Err(asset_error(
                    "no defender spawn points (tag 0310) found for Junkenstein (06C9)",
                ));
            }
            entry.insert("spawns".into(), Json::Array(pve_spawns));
        }
        combined_maps.insert(guid_hex(JUNKENSTEIN_MAP), Json::Object(entry));
    }

    // 1c. PvP catalog (36 maps) with room & payload .00C physics shapes + room script bindings
    let mut pvp_needed_models: BTreeSet<u32> = BTreeSet::new();
    let mut pvp_def_models: HashMap<u32, u32> = HashMap::new();
    for (&map_guid, header) in &pvp {
        let parsed = &parsed_maps[&map_guid];
        let preview = build_map_entry(header, parsed, &def_cache, &mode_ids, None, None)?;
        let mut room_and_cart_placeables = Vec::new();
        for mode_name in ["assault", "escort", "hybrid", "control"] {
            if let Some(rows) = preview
                .get(&format!("{mode_name}_room_placeables"))
                .and_then(Json::as_array)
            {
                for row in rows {
                    if let Some(p) = row.get("placeable").and_then(Json::as_u64) {
                        room_and_cart_placeables.push(p as u32);
                    }
                }
            }
        }
        if let Some(objs) = preview.get("objectives").and_then(Json::as_array) {
            for row in objs {
                if row.get("kind").and_then(Json::as_str) == Some("payload") {
                    if let Some(p) = row.get("placeable").and_then(Json::as_u64) {
                        room_and_cart_placeables.push(p as u32);
                    }
                }
            }
        }
        for placeable in room_and_cart_placeables {
            let def_idx = (parsed.entities[(placeable - parsed.first_entity) as usize].definition
                & 0xFFFF_FFFF) as u32;
            if let Some(&model_idx) = def_cache.models.get(&def_idx) {
                pvp_def_models.insert(def_idx, model_idx);
                pvp_needed_models.insert(model_idx);
            }
        }
    }

    let pvp_model_guids: Vec<u64> = pvp_needed_models
        .iter()
        .map(|&idx| guid_from_parts(MODEL_TYPE, u64::from(idx)))
        .collect();
    let pvp_model_bytes: HashMap<u32, Vec<u8>> = install
        .game()
        .read_all(&pvp_model_guids)
        .into_iter()
        .map(|(guid, res)| {
            let bytes =
                res.map_err(|e| asset_error(format!("map model {}: {e}", guid_name(guid))))?;
            Ok(((guid & 0xFFFF_FFFF) as u32, bytes))
        })
        .collect::<Result<_>>()?;

    let mut graph_roots: BTreeSet<u32> = BTreeSet::new();
    for (&map_guid, header) in &pvp {
        let parsed = &parsed_maps[&map_guid];
        let mut entry = build_map_entry(
            header,
            parsed,
            &def_cache,
            &mode_ids,
            Some(&pvp_def_models),
            Some(&pvp_model_bytes),
        )?;
        collect_objective_placement_graphs(&entry, parsed, &def_cache, &mut graph_roots);
        for &mode in &header.modes {
            let Some(prefix) = pvp_mode_prefix(mode) else {
                continue;
            };
            let scene_key = format!("{prefix}_scene_placeables");
            if let Some(list) = entry.get(&scene_key).and_then(Json::as_array) {
                let filtered: Vec<Json> = list
                    .iter()
                    .filter(|val| {
                        let Some(n) = val.as_u64() else {
                            return false;
                        };
                        let def_idx = (parsed.entities[(n as u32 - parsed.first_entity) as usize]
                            .definition
                            & 0xFFFF_FFFF) as u32;
                        def_cache.models.contains_key(&def_idx)
                    })
                    .cloned()
                    .collect();
                entry.insert(scene_key, Json::Array(filtered));
            }
            if matches!(prefix, "escort" | "hybrid") {
                let rail_key = format!("{prefix}_rail");
                if entry
                    .get(&rail_key)
                    .and_then(Json::as_array)
                    .is_none_or(Vec::is_empty)
                {
                    return Err(asset_error(format!(
                        "map {} has no {prefix} payload route",
                        guid_hex(map_guid)
                    )));
                }
                let room_key = format!("{prefix}_room_placeables");
                if let Some(Json::Array(rooms)) = entry.get_mut(&room_key) {
                    attach_room_scripts(rooms, parsed, &def_cache)?;
                }
            }
        }
        combined_maps.insert(guid_hex(map_guid), Json::Object(entry));
    }

    // 1d. Remaining authored maps
    for (&map_guid, header) in &active_headers {
        let key = guid_hex(map_guid);
        if combined_maps.contains_key(&key) {
            continue;
        }
        let parsed = &parsed_maps[&map_guid];
        let entry = build_map_entry(header, parsed, &def_cache, &mode_ids, None, None)?;
        combined_maps.insert(key, Json::Object(entry));
    }

    // 2. collision_keys_174.json (0x11 collision chunk CASC records for all 95 maps)
    let mut collision_keys = Map::new();
    for &map_guid in active_headers.keys() {
        let col_chunk = 0x0DD0_0011_0000_0000 | (map_guid & 0xFFFF_FFFF);
        collision_keys.insert(guid_hex(map_guid), install.record_json(col_chunk)?);
    }

    // 3. collision_props_174.json
    let mut map_placements = Map::new();
    let mut prop_defs: BTreeSet<u64> = BTreeSet::new();
    for &map_guid in active_headers.keys() {
        let ent_chunk_guid = 0x0DD0_000B_0000_0000 | (map_guid & 0xFFFF_FFFF);
        map_placements.insert(guid_hex(map_guid), install.record_json(ent_chunk_guid)?);
        let placed = prop_shapes::placements(&raw_chunks[&ent_chunk_guid]);
        if map_guid == PRACTICE_RANGE_MAP && placed.iter().any(|p| p.identifier != 0) {
            return Err(asset_error(
                "expected the Practice Range's unfiltered client placements",
            ));
        }
        for p in placed {
            if (p.definition >> 48) == 0x0400 {
                prop_defs.insert(p.definition);
            }
        }
    }

    let mut def_to_roots: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut candidate_models: BTreeSet<u64> = BTreeSet::new();
    for &def_guid in &prop_defs {
        let asset = decoded_defs.get(&def_guid).ok_or_else(|| {
            asset_error(format!("missing prop definition {}", guid_hex(def_guid)))
        })?;
        let (refs, _) = prop_shapes::entity_model_refs(asset)?;
        let mut roots: Vec<u64> = refs
            .into_iter()
            .filter_map(|(model, client_only)| (model != 0 && !client_only).then_some(model))
            .collect();
        roots.sort_unstable();
        roots.dedup();
        for &model in &roots {
            candidate_models.insert(model);
        }
        def_to_roots.insert(def_guid, roots);
    }

    let cand_vec: Vec<u64> = candidate_models.iter().copied().collect();
    let blocking: HashMap<u64, bool> = install
        .game()
        .read_all(&cand_vec)
        .into_iter()
        .map(|(guid, res)| {
            let bytes = res
                .map_err(|e| asset_error(format!("missing root model {}: {e}", guid_hex(guid))))?;
            let has_shapes = !prop_shapes::model_shapes(&bytes, MOVER)?.is_empty();
            Ok((guid, has_shapes))
        })
        .collect::<Result<_>>()?;

    let mut defs_to_models = Map::new();
    let mut prop_models = Map::new();
    for (def_guid, roots) in def_to_roots {
        let movement_models: Vec<u64> = roots
            .into_iter()
            .filter(|model| blocking.get(model).copied().unwrap_or(false))
            .collect();
        if movement_models.len() > 1 {
            return Err(asset_error(format!(
                "prop definition {} has several blocking root models",
                guid_hex(def_guid)
            )));
        }
        if let Some(&model) = movement_models.first() {
            let model_key = guid_hex(model);
            defs_to_models.insert(guid_hex(def_guid), Json::String(model_key.clone()));
            if !prop_models.contains_key(&model_key) {
                prop_models.insert(model_key, install.record_json(model)?);
            }
        }
    }
    if prop_models.is_empty() {
        return Err(asset_error(
            "the local map export produced no movement collision props",
        ));
    }

    let mut prop_modes = Map::new();
    for (&mode_idx, allowed) in &mode_ids {
        let mut sorted = allowed.clone();
        sorted.sort_unstable();
        let list: Vec<Json> = sorted
            .into_iter()
            .map(|id| Json::String(guid_hex(id)))
            .collect();
        prop_modes.insert(
            guid_hex(guid_from_parts(GAMEMODE_TYPE, u64::from(mode_idx))),
            Json::Array(list),
        );
    }

    let collision_props = json!({
        "_source": "Local build 104319 movement collision props",
        "maps": map_placements,
        "defs": defs_to_models,
        "models": prop_models,
        "modes": prop_modes,
    });

    Ok(BuiltMaps {
        game_maps: Json::Object(combined_maps),
        collision_keys: Json::Object(collision_keys),
        collision_props,
        map_graph_roots: graph_roots.into_iter().collect(),
    })
}

fn load_map_headers(install: &Install) -> Result<Vec<MapHeader>> {
    let types = Types::get();
    let guids = install.stored_guids(MAP_HEADER_TYPE);
    let mut out = Vec::new();
    for (_, res) in install.stu_all(&guids) {
        let Ok(asset) = res else {
            continue;
        };
        let Some(root) = asset.instance(STU_MAP_HEADER) else {
            continue;
        };
        let map = (root.guid("m_map") & 0xFFFF_FFFF) as u32;
        let modes = match root.get("m_supportedGamemodes") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|v| match v {
                    Value::Guid(g) if *g != 0 && guid_type(*g) == GAMEMODE_TYPE => {
                        Some((*g & 0xFFFF_FFFF) as u32)
                    }
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let path = root.str("m_mapName").unwrap_or("").to_owned();
        let state = root.i64("m_A125818B").and_then(|v| {
            let field = types.field_named(root.class, "m_A125818B")?;
            types.enum_member(field.type_name, v).map(str::to_owned)
        });
        let menu_guid = guid_from_parts(MAP_HEADER_TYPE, u64::from(map));
        let display_name = crate::guid_names::nullable_guid_name(menu_guid)
            .or_else(|| install.string(root.guid("m_displayName")));
        out.push(MapHeader {
            map,
            modes,
            path,
            state,
            display_name,
        });
    }
    Ok(out)
}

fn authored_map_headers(all: &[MapHeader]) -> Result<BTreeMap<u64, MapHeader>> {
    let mut headers = BTreeMap::new();
    for row in all {
        if row.map != 0 && !row.modes.is_empty() {
            headers.insert(0x0800_0000_0000_0000 | u64::from(row.map), row.clone());
        }
    }
    if headers.is_empty() {
        return Err(asset_error("no retail map headers with authored modes"));
    }
    Ok(headers)
}

fn pvp_headers(all: &[MapHeader]) -> Result<BTreeMap<u64, MapHeader>> {
    let authored = authored_map_headers(all)?;
    let mut out = BTreeMap::new();
    let mut seen_modes = HashSet::new();
    for (guid, row) in authored {
        let has_pvp = row.modes.iter().any(|m| pvp_mode_prefix(*m).is_some());
        let is_lobby = row
            .path
            .to_ascii_lowercase()
            .split('\\')
            .any(|part| part == "lobbymaps");
        if has_pvp && !is_lobby {
            for &m in &row.modes {
                if pvp_mode_prefix(m).is_some() {
                    seen_modes.insert(m);
                }
            }
            out.insert(guid, row);
        }
    }
    for req in [ASSAULT_MODE, ESCORT_MODE, HYBRID_MODE, CONTROL_MODE] {
        if !seen_modes.contains(&req) {
            return Err(asset_error(format!(
                "no playable map headers for {}",
                pvp_mode_prefix(req).unwrap_or("pvp")
            )));
        }
    }
    Ok(out)
}

fn pvp_mode_prefix(mode: u32) -> Option<&'static str> {
    match mode {
        ASSAULT_MODE => Some("assault"),
        ESCORT_MODE => Some("escort"),
        HYBRID_MODE => Some("hybrid"),
        CONTROL_MODE => Some("control"),
        _ => None,
    }
}

fn load_mode_ids(install: &Install) -> Result<BTreeMap<u32, Vec<u64>>> {
    let guids = install.stored_guids(GAMEMODE_TYPE);
    let mut out = BTreeMap::new();
    for (guid, res) in install.stu_all(&guids) {
        let Ok(asset) = res else {
            continue;
        };
        let Some(root) = asset.root() else {
            continue;
        };
        let ids: Vec<u64> = match root.get("m_A43573F4") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|v| match v {
                    Value::Guid(g) if *g != 0 && guid_type(*g) == 0x01C => {
                        Some(guid_from_parts(0x1C, *g & 0xFFFF_FFFF))
                    }
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        out.insert((guid & 0xFFFF_FFFF) as u32, ids);
    }
    Ok(out)
}

fn build_def_cache(decoded: &HashMap<u64, Asset>) -> DefCache {
    let mut cache = DefCache::default();
    for (&guid, asset) in decoded {
        let def_idx = (guid & 0xFFFF_FFFF) as u32;
        let Some(root) = asset.root() else {
            continue;
        };
        let mut comp_keys = HashSet::new();
        let mut scripts: BTreeMap<u32, BTreeMap<u32, Json>> = BTreeMap::new();
        if let Some(Value::Map(entries)) = root.get("m_componentMap") {
            for &(key, idx) in entries {
                comp_keys.insert((key & 0xFFFF_FFFF) as u32);
                let Some(comp) = idx
                    .and_then(|i| asset.instances.get(i))
                    .and_then(Option::as_ref)
                else {
                    continue;
                };
                if comp.class == STU_MODEL_COMPONENT {
                    let model = comp.guid("m_model");
                    if model != 0 && guid_type(model) == MODEL_TYPE {
                        cache
                            .models
                            .entry(def_idx)
                            .or_insert((model & 0xFFFF_FFFF) as u32);
                    }
                } else if comp.class == STU_STATESCRIPT_COMPONENT {
                    if let Some(Value::Array(graphs)) = comp.get("m_B634821A") {
                        for graph_val in graphs {
                            if let Some((g_idx, vars)) = extract_room_binding(asset, graph_val) {
                                scripts.insert(g_idx, vars);
                            }
                        }
                    }
                }
            }
        }
        cache.components.insert(def_idx, comp_keys);
        if !scripts.is_empty() {
            cache.script_bindings.insert(def_idx, scripts);
        }
    }
    cache
}

fn read_placeables(data: &[u8]) -> Vec<(usize, u8)> {
    if data.len() < 16 {
        return Vec::new();
    }
    let count = u32_le(data, 0) as usize;
    let mut offset = u32_le(data, 8) as usize;
    let extra = u32_le(data, 12);
    if extra != 0 || offset == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if offset + 24 > data.len() {
            return Vec::new();
        }
        let kind = data[offset + 19];
        let length = u32_le(data, offset + 20) as usize;
        if length < 24 || offset + length > data.len() {
            return Vec::new();
        }
        out.push((offset, kind));
        offset += length;
    }
    out
}

fn parse_map_chunks(
    light_data: &[u8],
    area_data: &[u8],
    entity_data: &[u8],
    collect_capture_areas: bool,
) -> Result<ParsedMap> {
    let mut light_count = 0u32;
    let mut area_count = 0u32;
    let mut capture_areas: HashMap<[u8; 16], Vec<[f64; 10]>> = HashMap::new();
    let mut entities = Vec::new();

    for (selector, data) in [(9u16, light_data), (10u16, area_data), (11u16, entity_data)] {
        for (offset, kind) in read_placeables(data) {
            if kind == LIGHT {
                light_count += 1;
            } else if kind == AREA {
                area_count += 1;
                if collect_capture_areas {
                    let body = offset + 24;
                    let end = offset + u32_le(data, offset + 20) as usize;
                    if end >= body + 44 {
                        let boxes = u16_le(data, body + 12) as usize;
                        let other_shapes = (1..5).any(|i| u16_le(data, body + 12 + i * 2) != 0);
                        let start = body + u32_le(data, body + 24) as usize;
                        if boxes > 0
                            && !other_shapes
                            && start >= body + 44
                            && start + boxes * 40 <= end
                        {
                            let mut uuid = [0u8; 16];
                            uuid.copy_from_slice(&data[offset..offset + 16]);
                            let mut box_list = Vec::with_capacity(boxes);
                            for i in 0..boxes {
                                let mut vals = [0.0f64; 10];
                                for (j, slot) in vals.iter_mut().enumerate() {
                                    *slot = f32_short(f32_le(data, start + i * 40 + j * 4));
                                }
                                box_list.push(vals);
                            }
                            capture_areas.insert(uuid, box_list);
                        }
                    }
                }
            }
            if kind != ENTITY {
                continue;
            }
            let body = offset + 24;
            let definition = u64_le(data, body);
            let identifier = u64_le(data, body + 8);
            let position = [
                f32_le(data, body + 24),
                f32_le(data, body + 28),
                f32_le(data, body + 32),
            ];
            let scale = [
                f32_le(data, body + 36),
                f32_le(data, body + 40),
                f32_le(data, body + 44),
            ];
            let rotation = [
                f32_le(data, body + 48),
                f32_le(data, body + 52),
                f32_le(data, body + 56),
                f32_le(data, body + 60),
            ];
            let client_id = u16_le(data, body + 104);
            let mut uuid = [0u8; 16];
            uuid.copy_from_slice(&data[offset..offset + 16]);

            let comp_count = u32_le(data, body + 64) as usize;
            let mut rail_start = None;
            let mut capture_area = None;
            let mut rail_curve = None;
            let mut components = Vec::with_capacity(comp_count);

            for comp_idx in 0..comp_count {
                let entry = body + 112 + comp_idx * 8;
                let comp_kind = u32_le(data, entry);
                let relative = u32_le(data, entry + 4) as usize;
                let blob = entry + relative;
                if blob + 12 > data.len() || &data[blob..blob + 4] != b"DUTS" {
                    continue;
                }
                let inst_off = blob + u32_le(data, blob + 8) as usize;
                if inst_off + 8 <= data.len() {
                    let cls = u32_le(data, inst_off);
                    if comp_kind == 1 && cls == PARAMETRIC_INSTANCE && inst_off + 24 <= data.len() {
                        let mut id = [0u8; 16];
                        id.copy_from_slice(&data[inst_off + 8..inst_off + 24]);
                        rail_start = Some(id);
                    } else if comp_kind == 11
                        && cls == OBJECTIVE_AREA_TAG
                        && inst_off + 40 <= data.len()
                    {
                        let mut id = [0u8; 16];
                        id.copy_from_slice(&data[inst_off + 24..inst_off + 40]);
                        capture_area = Some(id);
                    } else if comp_kind == 6
                        && cls == WAYPOINT_INSTANCE
                        && is_rail_point_def(definition)
                        && inst_off + 60 <= data.len()
                    {
                        rail_curve = Some([
                            [
                                f32_le(data, inst_off + 16),
                                f32_le(data, inst_off + 20),
                                f32_le(data, inst_off + 24),
                            ],
                            [
                                f32_le(data, inst_off + 32),
                                f32_le(data, inst_off + 36),
                                f32_le(data, inst_off + 40),
                            ],
                            [
                                f32_le(data, inst_off + 48),
                                f32_le(data, inst_off + 52),
                                f32_le(data, inst_off + 56),
                            ],
                        ]);
                    }
                    if matches!(
                        cls,
                        STU_STATESCRIPT_INSTANCE_DATA
                            | STU_TARGET_TAG_INSTANCE_DATA
                            | STU_SPAWN_TEAMS_INSTANCE_DATA
                    ) {
                        if let Ok(decoded) = orpheus_stu::read(&data[blob..]) {
                            components.push(decoded);
                        }
                    }
                }
            }
            entities.push(EntityPlaceable {
                definition,
                identifier,
                position,
                scale,
                rotation,
                client_id,
                order: (selector, offset),
                uuid,
                rail_start,
                capture_area,
                rail_curve,
                components,
            });
        }
    }
    entities.sort_by_key(|e| e.order);
    Ok(ParsedMap {
        first_entity: light_count + area_count,
        entities,
        capture_areas,
    })
}

fn is_rail_point_def(def: u64) -> bool {
    matches!(
        def,
        0x0400_0000_0000_0122 | 0x0400_0000_0000_2041 | 0x0400_0000_0000_2042
    )
}

fn is_rail_waypoint_def(def: u64) -> bool {
    matches!(def, 0x0400_0000_0000_2041 | 0x0400_0000_0000_2042)
}

fn target_tags(components: &[Asset]) -> Vec<u32> {
    for asset in components {
        if let Some(root) = asset.root() {
            if root.class == STU_TARGET_TAG_INSTANCE_DATA {
                if let Some(Value::Array(items)) = root.get("m_targetTags") {
                    return items
                        .iter()
                        .filter_map(|v| match v {
                            Value::Guid(g) if *g != 0 && guid_type(*g) == 0x06C => {
                                Some((*g & 0xFFFF_FFFF) as u32)
                            }
                            _ => None,
                        })
                        .collect();
                }
                return Vec::new();
            }
        }
    }
    Vec::new()
}

fn spawn_teams(components: &[Asset]) -> Vec<String> {
    let types = Types::get();
    for asset in components {
        if let Some(root) = asset.root() {
            if root.class == STU_SPAWN_TEAMS_INSTANCE_DATA {
                if let Some(Value::Array(items)) = root.get("m_3A6C757E") {
                    return items
                        .iter()
                        .filter_map(|v| match v {
                            Value::Int(n) => types.enum_member("TeamIndex", *n).map(str::to_owned),
                            Value::UInt(n) => {
                                types.enum_member("TeamIndex", *n as i64).map(str::to_owned)
                            }
                            _ => None,
                        })
                        .collect();
                }
                return Vec::new();
            }
        }
    }
    Vec::new()
}

fn graph_vars(components: &[Asset]) -> HashMap<u32, HashMap<u32, Option<String>>> {
    let mut out = HashMap::new();
    for asset in components {
        let Some(root) = asset.root() else {
            continue;
        };
        if root.class != STU_STATESCRIPT_INSTANCE_DATA {
            continue;
        }
        for field_name in ["m_6D10093E", "m_84D0983B"] {
            let Some(Value::Array(graphs)) = root.get(field_name) else {
                continue;
            };
            for graph_val in graphs {
                let Some(graph_obj) = asset.resolve(graph_val) else {
                    continue;
                };
                let graph_guid = graph_obj.guid("m_graph");
                if graph_guid == 0 {
                    continue;
                }
                let mut values = HashMap::new();
                if let Some(Value::Array(entries)) = graph_obj.get("m_1EB5A024") {
                    for entry_val in entries {
                        let Some(entry) = asset.resolve(entry_val) else {
                            continue;
                        };
                        let key_guid = entry.guid("m_0D09D2D9");
                        if key_guid == 0 {
                            continue;
                        }
                        let val = entry
                            .get("m_value")
                            .and_then(|v| asset.resolve(v))
                            .and_then(|child| extract_graph_var_string(asset, child));
                        values.insert((key_guid & 0xFFFF_FFFF) as u32, val);
                    }
                }
                out.insert((graph_guid & 0xFFFF_FFFF) as u32, values);
            }
        }
    }
    out
}

fn extract_graph_var_string(asset: &Asset, obj: &Object) -> Option<String> {
    let types = Types::get();
    // 1. Direct m_value or m_6CE7A900 scalar/enum attribute on child.
    for attr in ["m_value", "m_6CE7A900"] {
        if let Some(val) = obj.get(attr) {
            if let Some(s) = scalar_attr_string(types, obj.class, attr, val) {
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    // 2. First TeamIndex anywhere inside child.
    let mut visited = HashSet::new();
    if let Some(team) = find_team_index(asset, obj, &mut visited) {
        return Some(team);
    }
    // 3. First non-zero GUID ref, else first teString inside child.
    let mut refs = Vec::new();
    let mut strings = Vec::new();
    visited.clear();
    collect_refs_and_strings(asset, obj, &mut refs, &mut strings, &mut visited);
    refs.into_iter()
        .next()
        .or_else(|| strings.into_iter().next())
}

fn scalar_attr_string(types: &Types, class: u32, field_name: &str, val: &Value) -> Option<String> {
    let field = types.field_named(class, field_name);
    match val {
        Value::Int(n) => {
            if let Some(f) = field {
                if types.is_enum(f.type_name) {
                    if let Some(member) = types.enum_member(f.type_name, *n) {
                        return Some(member.to_owned());
                    }
                }
            }
            Some(n.to_string())
        }
        Value::UInt(n) => {
            if let Some(f) = field {
                if types.is_enum(f.type_name) {
                    if let Some(member) = types.enum_member(f.type_name, *n as i64) {
                        return Some(member.to_owned());
                    }
                }
            }
            Some(n.to_string())
        }
        Value::Float(f) => Some(format!("{}", *f as f32)),
        _ => None,
    }
}

fn find_team_index(asset: &Asset, obj: &Object, visited: &mut HashSet<usize>) -> Option<String> {
    let types = Types::get();
    for (hash, val) in &obj.fields {
        let Some(field) = types.field(obj.class, *hash) else {
            continue;
        };
        if field.type_name == "TeamIndex" {
            match val {
                Value::Int(n) => return types.enum_member("TeamIndex", *n).map(str::to_owned),
                Value::UInt(n) => {
                    return types.enum_member("TeamIndex", *n as i64).map(str::to_owned);
                }
                Value::Array(items) => {
                    for item in items {
                        if let Value::Int(n) = item {
                            if let Some(m) = types.enum_member("TeamIndex", *n) {
                                return Some(m.to_owned());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(found) = find_team_in_val(asset, val, visited) {
            return Some(found);
        }
    }
    None
}

fn find_team_in_val(asset: &Asset, val: &Value, visited: &mut HashSet<usize>) -> Option<String> {
    match val {
        Value::Instance(idx) => {
            if visited.insert(*idx) {
                if let Some(child) = asset.instances.get(*idx).and_then(Option::as_ref) {
                    return find_team_index(asset, child, visited);
                }
            }
            None
        }
        Value::Object(child) => find_team_index(asset, child, visited),
        Value::Array(items) => items
            .iter()
            .find_map(|item| find_team_in_val(asset, item, visited)),
        _ => None,
    }
}

fn collect_refs_and_strings(
    asset: &Asset,
    obj: &Object,
    refs: &mut Vec<String>,
    strings: &mut Vec<String>,
    visited: &mut HashSet<usize>,
) {
    for (_, val) in &obj.fields {
        collect_val_refs_and_strings(asset, val, refs, strings, visited);
    }
}

fn collect_val_refs_and_strings(
    asset: &Asset,
    val: &Value,
    refs: &mut Vec<String>,
    strings: &mut Vec<String>,
    visited: &mut HashSet<usize>,
) {
    match val {
        Value::Guid(g) if (*g & 0xFFFF_FFFF_FFFF) != 0 => {
            refs.push(guid_name(*g));
        }
        Value::String(s) => strings.push(s.clone()),
        Value::Instance(idx) => {
            if visited.insert(*idx) {
                if let Some(child) = asset.instances.get(*idx).and_then(Option::as_ref) {
                    collect_refs_and_strings(asset, child, refs, strings, visited);
                }
            }
        }
        Value::Object(child) => {
            collect_refs_and_strings(asset, child, refs, strings, visited);
        }
        Value::Array(items) => {
            for item in items {
                collect_val_refs_and_strings(asset, item, refs, strings, visited);
            }
        }
        _ => {}
    }
}

fn extract_room_binding(asset: &Asset, graph_val: &Value) -> Option<(u32, BTreeMap<u32, Json>)> {
    let types = Types::get();
    let graph_obj = asset.resolve(graph_val)?;
    let graph_guid = graph_obj.guid("m_graph");
    if graph_guid == 0 {
        return None;
    }
    let mut vars = BTreeMap::new();
    if let Some(Value::Array(entries)) = graph_obj.get("m_1EB5A024") {
        for entry_val in entries {
            let Some(entry) = asset.resolve(entry_val) else {
                continue;
            };
            let var_guid = entry.guid("m_0D09D2D9");
            if var_guid == 0 {
                continue;
            }
            let Some(override_obj) = entry.get("m_value").and_then(|v| asset.resolve(v)) else {
                continue;
            };
            let class_name = override_obj.class_name().unwrap_or("");
            let scalar = match class_name {
                "STUConfigVarBool" => override_obj.i64("m_value").map(|v| Json::Bool(v != 0)),
                "STUConfigVarInt" => override_obj.i64("m_value").map(|v| json!(v)),
                "STUConfigVarFloat" => override_obj
                    .f32("m_value")
                    .and_then(|v| format!("{v}").parse::<f64>().ok())
                    .map(|v| json!(v)),
                "STU_BD6CC023" => {
                    let raw = override_obj.i64("m_6CE7A900");
                    raw.and_then(|v| {
                        let name = types.enum_member("TeamIndex", v)?;
                        match name {
                            "TeamBlue" | "x12111B22" => Some(json!(0)),
                            "TeamRed" => Some(json!(1)),
                            _ => None,
                        }
                    })
                }
                _ => None,
            };
            if let Some(val) = scalar {
                vars.insert((var_guid & 0xFFFF_FFFF) as u32, val);
            }
        }
    }
    Some(((graph_guid & 0xFFFF_FFFF) as u32, vars))
}

fn attach_room_scripts(rooms: &mut [Json], parsed: &ParsedMap, def_cache: &DefCache) -> Result<()> {
    for room in rooms {
        let placeable = room
            .get("placeable")
            .and_then(Json::as_u64)
            .ok_or_else(|| asset_error("room placement missing placeable index"))?
            as u32;
        let offset = placeable
            .checked_sub(parsed.first_entity)
            .map(|o| o as usize)
            .filter(|&o| o < parsed.entities.len())
            .ok_or_else(|| asset_error(format!("room placement {placeable} has no map entity")))?;
        let entity = &parsed.entities[offset];
        let def_idx = (entity.definition & 0xFFFF_FFFF) as u32;
        let mut bindings: BTreeMap<u32, BTreeMap<u32, Json>> = def_cache
            .script_bindings
            .get(&def_idx)
            .cloned()
            .unwrap_or_default();
        for comp in &entity.components {
            let Some(root) = comp.root() else {
                continue;
            };
            if root.class != STU_STATESCRIPT_INSTANCE_DATA {
                continue;
            }
            if let Some(Value::Array(graphs)) = root.get("m_6D10093E") {
                for graph_val in graphs {
                    if let Some((g_idx, vars)) = extract_room_binding(comp, graph_val) {
                        bindings.entry(g_idx).or_default().extend(vars);
                    }
                }
            }
        }
        let script_rows: Vec<Json> = bindings
            .into_iter()
            .map(|(graph, vars)| {
                let mut map = Map::new();
                for (k, v) in vars {
                    map.insert(k.to_string(), v);
                }
                json!({ "graph": graph, "variables": Json::Object(map) })
            })
            .collect();
        let tags: BTreeSet<u64> = target_tags(&entity.components)
            .into_iter()
            .map(|t| TAG_TYPE_PREFIX | u64::from(t))
            .collect();
        let obj = room
            .as_object_mut()
            .ok_or_else(|| asset_error("room placement must be a JSON object"))?;
        obj.insert("script_bindings".into(), Json::Array(script_rows));
        obj.insert(
            "target_tags".into(),
            json!(tags.into_iter().collect::<Vec<_>>()),
        );
    }
    Ok(())
}

fn collect_objective_placement_graphs(
    entry: &Map<String, Json>,
    parsed: &ParsedMap,
    def_cache: &DefCache,
    roots: &mut BTreeSet<u32>,
) {
    let mut placements = BTreeSet::new();
    for (field, val) in entry {
        if field == "objectives" || field.ends_with("_room_placeables") || field.ends_with("_rail")
        {
            if let Some(rows) = val.as_array() {
                for row in rows {
                    if let Some(p) = row.get("placeable").and_then(Json::as_u64) {
                        placements.insert(p as u32);
                    }
                }
            }
        }
    }
    for placeable in placements {
        let Some(offset) = placeable.checked_sub(parsed.first_entity) else {
            continue;
        };
        let Some(entity) = parsed.entities.get(offset as usize) else {
            continue;
        };
        let def_idx = (entity.definition & 0xFFFF_FFFF) as u32;
        if let Some(bindings) = def_cache.script_bindings.get(&def_idx) {
            roots.extend(bindings.keys().copied());
        }
        for &graph in graph_vars(&entity.components).keys() {
            roots.insert(graph);
        }
    }
}

fn practice_room_placeables(parsed: &ParsedMap) -> (Vec<Json>, Vec<u32>, Option<Json>) {
    let mut out = Vec::new();
    let mut scene_placeables = Vec::new();
    let mut console = None;
    for (number, entity) in parsed.entities.iter().enumerate() {
        if entity.client_id != 0 {
            continue;
        }
        let graphs = graph_vars(&entity.components);
        let def = (entity.definition & 0xFFFF_FFFF) as u32;
        let flat = parsed.first_entity + number as u32;
        if def == 0x0516 {
            scene_placeables.push(flat);
        } else if def == 0x3963 && console.is_none() {
            console = Some(json!({
                "placeable": flat,
                "position": [
                    f64::from(entity.position[0]),
                    f64::from(entity.position[1]),
                    f64::from(entity.position[2]),
                ],
            }));
        }
        if matches!(def, 0x1307 | 0x130C | 0x1225) {
            out.push(json!({
                "placeable": flat,
                "kind": "restricted_sign",
                "rooms": [[0, 0]],
                "viewers": [0],
            }));
        } else if graphs.contains_key(&ROOM_VISIBILITY_GRAPH) {
            out.push(json!({
                "placeable": flat,
                "kind": "overlay",
                "rooms": [[0, 0]],
                "viewers": [0],
            }));
        } else if graphs.contains_key(&ROOM_BARRIER_GRAPH) {
            out.push(json!({
                "placeable": flat,
                "kind": "barrier",
                "rooms": [[0, 0]],
            }));
        } else if graphs.contains_key(&SPAWN_DOOR_GRAPH) {
            out.push(json!({
                "placeable": flat,
                "kind": "door",
                "rooms": [[0, 0]],
            }));
        }
    }
    (out, scene_placeables, console)
}

#[derive(Clone)]
struct RoomCandidate {
    placeable: u32,
    tags: Vec<u32>,
    graphs: HashMap<u32, HashMap<u32, Option<String>>>,
}

fn build_map_entry(
    header: &MapHeader,
    parsed: &ParsedMap,
    def_cache: &DefCache,
    mode_ids: &BTreeMap<u32, Vec<u64>>,
    models: Option<&HashMap<u32, u32>>,
    model_bytes: Option<&HashMap<u32, Vec<u8>>>,
) -> Result<Map<String, Json>> {
    let index = header.map;
    let base = parsed.first_entity;
    let entities = &parsed.entities;
    let control = header.modes.contains(&CONTROL_MODE);
    let capture = header
        .modes
        .iter()
        .any(|m| matches!(*m, ASSAULT_MODE | HYBRID_MODE | CONTROL_MODE));
    let hybrid = header.modes.contains(&HYBRID_MODE);

    let mut placeables: Vec<u32> = Vec::new();
    let mut identifiers: Map<String, Json> = Map::new();
    let mut mirrored: Vec<u32> = Vec::new();
    let mut spawns: Vec<Map<String, Json>> = Vec::new();
    let mut objectives: Vec<Map<String, Json>> = Vec::new();
    let mut health_packs: Vec<Json> = Vec::new();
    let mut room_candidates: Vec<RoomCandidate> = Vec::new();
    let mut outline_candidates: HashSet<u32> = HashSet::new();
    let mut debris_targets: Vec<[f32; 3]> = Vec::new();
    let mut defense_tags: HashMap<u32, Vec<i64>> = HashMap::new();
    let mut attack_tags: HashMap<u32, Vec<i64>> = HashMap::new();
    let mut payload_gate: Option<u32> = None;
    let mut waypoint_vars: HashMap<u32, HashMap<u32, Option<String>>> = HashMap::new();
    let mut impact_stages: HashMap<u32, i64> = HashMap::new();

    for (number, entity) in entities.iter().enumerate() {
        let flat = base + number as u32;
        let def_idx = (entity.definition & 0xFFFF_FFFF) as u32;
        let found = def_cache.components.get(&def_idx);
        let graphs = graph_vars(&entity.components);
        let tags = target_tags(&entity.components);

        if hybrid && entity.definition == 0x0400_0000_0000_0176 && tags.contains(&0x0389) {
            debris_targets.push(entity.position);
        }
        if let Some(wv) = graphs.get(&PAYLOAD_WAYPOINT_GRAPH) {
            waypoint_vars.insert(flat, wv.clone());
        }
        if capture && graphs.contains_key(&POINT_OUTLINE_GRAPH) && entity.client_id == 0 {
            outline_candidates.insert(flat);
        }

        if let Some(values) = graphs.get(&OBJECTIVE_GRAPH) {
            let order = get_str(values, 0x2934)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let defense = get_str(values, 0x2935).and_then(ref_index);
            let attack = get_str(values, 0x2936).and_then(ref_index);
            let is_checkpoint = get_str(values, 0x2931).is_some();
            let mut obj = Map::new();
            obj.insert("objective".into(), json!(order));
            obj.insert(
                "name".into(),
                graphs
                    .get(&POINT_GRAPH)
                    .and_then(|pg| get_str(pg, 0x1DDB))
                    .map(|s| Json::String(s.to_owned()))
                    .unwrap_or(Json::Null),
            );
            obj.insert(
                "kind".into(),
                Json::String(if is_checkpoint { "checkpoint" } else { "point" }.into()),
            );
            obj.insert("placeable".into(), json!(flat));
            obj.insert("position".into(), json!(f32_vec3(entity.position)));
            obj.insert(
                "defense_tag".into(),
                defense
                    .filter(|&d| d != 0)
                    .map(|d| Json::String(guid_hex(guid_from_parts(0x6C, u64::from(d)))))
                    .unwrap_or(Json::Null),
            );
            obj.insert(
                "attack_tag".into(),
                attack
                    .filter(|&a| a != 0)
                    .map(|a| Json::String(guid_hex(guid_from_parts(0x6C, u64::from(a)))))
                    .unwrap_or(Json::Null),
            );
            if is_checkpoint {
                if let Some(secs) = get_f64(values, 0x2938) {
                    obj.insert("escort_seconds".into(), json!(secs));
                }
            } else if capture && graphs.contains_key(&POINT_GRAPH) {
                assault_point(entity, &parsed.capture_areas, &mut obj, &graphs);
            }
            if hybrid {
                if let Some(casual) = get_f64(values, 0x2A33) {
                    obj.insert("casual_seconds".into(), json!(casual));
                }
            }
            if let Some(d) = defense.filter(|&d| d != 0) {
                defense_tags.entry(d).or_default().push(order);
            }
            if let Some(a) = attack.filter(|&a| a != 0) {
                attack_tags.entry(a).or_default().push(order);
            }
            objectives.push(obj);
        } else if let Some(fields) = graphs.get(&POINT_GRAPH) {
            if let Some(stage) = tags.iter().find_map(|&t| control_point_stage(t)) {
                let mut goal = Map::new();
                goal.insert("stage".into(), json!(stage));
                goal.insert(
                    "name".into(),
                    get_str(fields, 0x6D9)
                        .map(|s| Json::String(s.to_owned()))
                        .unwrap_or(Json::Null),
                );
                goal.insert("kind".into(), Json::String("control point".into()));
                goal.insert("placeable".into(), json!(flat));
                goal.insert("position".into(), json!(f32_vec3(entity.position)));
                if control {
                    if let Some(area_id) = entity.capture_area {
                        if let Some(boxes) = parsed.capture_areas.get(&area_id) {
                            goal.insert("capture_boxes".into(), json!(boxes));
                        }
                    }
                }
                if let Some(name) = get_str(fields, 0x1DDB).and_then(ref_index) {
                    goal.insert(
                        "submap_name".into(),
                        Json::String(guid_hex(guid_from_parts(0x7C, u64::from(name)))),
                    );
                }
                objectives.push(goal);
            }
        } else if let Some(overrides) = graphs.get(&PAYLOAD_GRAPH) {
            let mut obj = Map::new();
            obj.insert("kind".into(), Json::String("payload".into()));
            obj.insert("placeable".into(), json!(flat));
            obj.insert("position".into(), json!(f32_vec3(entity.position)));
            obj.insert("rotation".into(), json!(f32_vec4(entity.rotation)));
            if let Some(imp) = graphs.get(&PAYLOAD_GATE_IMPACT_GRAPH) {
                let stage = get_str(imp, 0x02B9)
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                impact_stages.insert(flat, stage);
            }
            if hybrid {
                if is_truthy_flag(overrides.get(&0x0552).and_then(Option::as_deref)) {
                    obj.insert("auto_drive".into(), Json::Bool(true));
                }
                for (key, field) in [
                    (0x0836u32, "unlock_delay"),
                    (0x0846, "unlock_seconds"),
                    (0x1E63, "speed_multiplier"),
                ] {
                    if let Some(val) = get_f64_allow_zero(overrides, key) {
                        obj.insert(field.into(), json!(val));
                    }
                }
                if let Some(tag) = get_str(overrides, 0x312A).and_then(ref_index) {
                    payload_gate = Some(tag);
                }
            }
            objectives.push(obj);
        }

        let has_spawn = found.is_some_and(|set| set.contains(&SPAWN_COMP));
        let has_required = found.is_some_and(|set| set.contains(&REQUIRED_COMP));
        if !has_spawn && !has_required {
            if entity.client_id == 0 {
                mirrored.push(flat);
                let is_room_candidate = def_idx == 0x01BE
                    || graphs.contains_key(&ROOM_BARRIER_GRAPH)
                    || graphs.contains_key(&ROOM_VISIBILITY_GRAPH)
                    || graphs.contains_key(&SPAWN_DOOR_GRAPH)
                    || graphs.contains_key(&ROOM_HEALING_GRAPH)
                    || graphs.contains_key(&ROOM_RESTRICTED_GRAPH)
                    || graphs.contains_key(&GATE_DEBRIS_PROP_GRAPH);
                if is_room_candidate {
                    let mut cand_tags = tags;
                    if cand_tags.is_empty() {
                        if let Some(tag) = eichenwalde_room_sign(index, flat) {
                            cand_tags.push(tag);
                        }
                    }
                    room_candidates.push(RoomCandidate {
                        placeable: flat,
                        tags: cand_tags,
                        graphs,
                    });
                }
                if entity.identifier == 0 {
                    if let Some(size) = health_pack_kind(entity.definition) {
                        health_packs.push(json!({ "kind": size, "placeable": flat }));
                    }
                }
            }
            continue;
        }

        placeables.push(flat);
        if entity.identifier != 0 {
            identifiers.insert(flat.to_string(), Json::String(guid_hex(entity.identifier)));
        }
        if !has_spawn {
            continue;
        }
        let team = tags.iter().find_map(|&t| team_tag(t));
        let mut spawn = Map::new();
        spawn.insert("team".into(), team.map(|t| json!(t)).unwrap_or(Json::Null));
        spawn.insert("position".into(), json!(f32_vec3(entity.position)));
        spawn.insert("yaw".into(), json!(yaw(entity.rotation)));
        spawn.insert("placeable".into(), json!(flat));
        spawn.insert("entity_index".into(), json!(number));
        spawn.insert("rotation".into(), json!(f32_vec4(entity.rotation)));
        spawn.insert(
            "tags".into(),
            json!(
                tags.iter()
                    .map(|&t| guid_hex(guid_from_parts(0x6C, u64::from(t))))
                    .collect::<Vec<_>>()
            ),
        );
        spawn.insert("teams".into(), json!(spawn_teams(&entity.components)));
        if entity.identifier != 0 {
            spawn.insert(
                "identifier".into(),
                Json::String(guid_hex(entity.identifier)),
            );
        }
        if tags.contains(&FFA_TAG) {
            spawn.insert("ffa".into(), Json::Bool(true));
        }
        spawns.push(spawn);
    }

    for spawn in &mut spawns {
        let tag_ids: Vec<u32> = spawn
            .get("tags")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| {
                let s = v.as_str()?.strip_prefix("0x")?;
                u64::from_str_radix(s, 16)
                    .ok()
                    .map(|g| (g & 0xFFFF_FFFF) as u32)
            })
            .collect();
        if control {
            let mut stages: Vec<u32> = tag_ids.iter().filter_map(|&t| control_stage(t)).collect();
            stages.sort_unstable();
            stages.dedup();
            if let Some(&first_stage) = stages.first() {
                spawn.insert("stage".into(), json!(first_stage));
            }
        } else {
            let mut uses: Vec<(i64, &'static str)> = Vec::new();
            for &t in &tag_ids {
                if let Some(orders) = defense_tags.get(&t) {
                    for &k in orders {
                        uses.push((k, "defense"));
                    }
                }
                if let Some(orders) = attack_tags.get(&t) {
                    for &k in orders {
                        uses.push((k, "attack"));
                    }
                }
            }
            if !uses.is_empty() {
                uses.sort();
                let json_uses: Vec<Json> =
                    uses.into_iter().map(|(k, role)| json!([k, role])).collect();
                spawn.insert("objectives".into(), Json::Array(json_uses));
            }
        }
    }

    objectives.sort_by_key(|o| {
        (
            o.get("kind").and_then(Json::as_str) == Some("payload"),
            o.get("stage").and_then(Json::as_i64).unwrap_or(0),
            o.get("objective").and_then(Json::as_i64).unwrap_or(0),
        )
    });

    let mut by_mode = Map::new();
    for &mode in &header.modes {
        let Some(allowed_vec) = mode_ids.get(&mode) else {
            continue;
        };
        let allowed: HashSet<u64> = allowed_vec.iter().copied().collect();
        let filtered: Vec<u32> = placeables
            .iter()
            .copied()
            .filter(|p| {
                let key = p.to_string();
                match identifiers.get(&key).and_then(Json::as_str) {
                    None => true,
                    Some(hex) => u64::from_str_radix(hex.trim_start_matches("0x"), 16)
                        .ok()
                        .is_some_and(|id| allowed.contains(&id)),
                }
            })
            .collect();
        by_mode.insert(
            guid_hex(guid_from_parts(GAMEMODE_TYPE, u64::from(mode))),
            json!(filtered),
        );
    }

    let mut entry = Map::new();
    entry.insert("name".into(), Json::String(map_name(header)));
    entry.insert(
        "state".into(),
        header
            .state
            .as_ref()
            .map(|s| Json::String(s.clone()))
            .unwrap_or(Json::Null),
    );
    entry.insert(
        "modes".into(),
        json!(
            header
                .modes
                .iter()
                .map(|&m| guid_hex(guid_from_parts(GAMEMODE_TYPE, u64::from(m))))
                .collect::<Vec<_>>()
        ),
    );
    entry.insert("placeables".into(), json!(placeables));
    entry.insert("identifiers".into(), Json::Object(identifiers));
    entry.insert("placeables_by_mode".into(), Json::Object(by_mode));
    entry.insert("first_entity".into(), json!(base));
    entry.insert(
        "spawns".into(),
        Json::Array(spawns.into_iter().map(Json::Object).collect()),
    );
    entry.insert("objectives".into(), Json::Array(Vec::new())); // filled after mode loop
    entry.insert("mirrored".into(), json!(mirrored));
    entry.insert("health_packs".into(), Json::Array(health_packs));

    for (mode, prefix) in [
        (ASSAULT_MODE, "assault"),
        (ESCORT_MODE, "escort"),
        (HYBRID_MODE, "hybrid"),
        (CONTROL_MODE, "control"),
    ] {
        if !header.modes.contains(&mode) {
            continue;
        }
        let allowed: HashSet<u64> = mode_ids
            .get(&mode)
            .map(|v| v.iter().copied().collect())
            .unwrap_or_default();
        let eligible: HashSet<u32> = mirrored
            .iter()
            .copied()
            .filter(|&num| {
                let id = entities[(num - base) as usize].identifier;
                id == 0 || allowed.contains(&id)
            })
            .collect();

        let goal_indices: Vec<usize> = objectives
            .iter()
            .enumerate()
            .filter(|(_, obj)| {
                let kind = obj.get("kind").and_then(Json::as_str).unwrap_or("");
                let matches_kind = match mode {
                    ASSAULT_MODE => kind == "point",
                    ESCORT_MODE => kind == "checkpoint",
                    HYBRID_MODE => matches!(kind, "point" | "checkpoint" | "payload"),
                    CONTROL_MODE => kind == "control point",
                    _ => false,
                };
                if !matches_kind {
                    return false;
                }
                if matches!(mode, HYBRID_MODE | CONTROL_MODE) {
                    obj.get("placeable")
                        .and_then(Json::as_u64)
                        .is_some_and(|p| eligible.contains(&(p as u32)))
                } else {
                    true
                }
            })
            .map(|(i, _)| i)
            .collect();

        if mode == HYBRID_MODE {
            let gps: Vec<u64> = goal_indices
                .iter()
                .filter_map(|&i| objectives[i].get("placeable").and_then(Json::as_u64))
                .collect();
            entry.insert("hybrid_objective_placeables".into(), json!(gps));
        }

        let candidates: Vec<&RoomCandidate> = room_candidates
            .iter()
            .filter(|row| eligible.contains(&row.placeable))
            .collect();
        let mut restricted_rooms: RestrictedRooms = Vec::new();
        let mut gate_stages: Option<HashMap<u32, u32>> = None;
        if mode == CONTROL_MODE {
            let gps: Vec<u64> = goal_indices
                .iter()
                .filter_map(|&i| objectives[i].get("placeable").and_then(Json::as_u64))
                .collect();
            entry.insert("control_objective_placeables".into(), json!(gps));
            let (healing, restricted) =
                control_room_areas(base, entities, &candidates, &parsed.capture_areas);
            entry.insert("control_healing_rooms".into(), Json::Array(healing));
            restricted_rooms = restricted;
            gate_stages = Some(HashMap::new());
        }
        if mode == HYBRID_MODE {
            let mut gs = HashMap::from([(0x4BBu32, 1u32), (0x4BC, 2), (0x4BD, 3)]);
            if let Some(pg) = payload_gate {
                gs.insert(pg, 1);
            }
            gate_stages = Some(gs);
        }

        let route_goal_indices: Vec<usize> = if mode == HYBRID_MODE {
            goal_indices.clone()
        } else {
            (0..objectives.len()).collect()
        };
        let rail = if matches!(mode, ESCORT_MODE | HYBRID_MODE) {
            let cart_placeable = route_goal_indices.iter().find_map(|&i| {
                (objectives[i].get("kind").and_then(Json::as_str) == Some("payload"))
                    .then(|| {
                        objectives[i]
                            .get("placeable")
                            .and_then(Json::as_u64)
                            .map(|p| p as u32)
                    })
                    .flatten()
            });
            let impact_stage = cart_placeable.and_then(|c| impact_stages.get(&c).copied());
            escort_rail(
                base,
                entities,
                &objectives,
                &route_goal_indices,
                &waypoint_vars,
                impact_stage,
            )
        } else {
            None
        };

        let mut route_tags: HashSet<u32> = HashSet::new();
        if let Some(ref rail_points) = rail {
            for pt in rail_points {
                for key in ["open_gate", "close_gate"] {
                    if let Some(tag) = pt.get(key).and_then(Json::as_u64) {
                        route_tags.insert(tag as u32);
                    }
                }
            }
        }

        let (mut room_placements, hidden, room_models) = objective_rooms(
            base,
            entities,
            &candidates,
            &objectives,
            &goal_indices,
            models,
            model_bytes,
            mode != ESCORT_MODE,
            gate_stages.as_ref(),
            if mode == HYBRID_MODE {
                payload_gate
            } else {
                None
            },
            &route_tags,
            mode == CONTROL_MODE,
            &restricted_rooms,
        )?;

        if let Some(ref rail_points) = rail {
            if debris_targets.len() == 1 {
                let mut gate_rooms: HashMap<u32, Json> = HashMap::new();
                for p in &room_placements {
                    if p.get("gate_debris").and_then(Json::as_bool) == Some(true) {
                        if let Some(gt) = p.get("gate_tag").and_then(Json::as_u64) {
                            if let Some(rooms) = p.get("rooms") {
                                gate_rooms.insert(gt as u32, rooms.clone());
                            }
                        }
                    }
                }
                for point in rail_points {
                    let Some(end) = point.get("auto_drive_to").and_then(Json::as_u64) else {
                        continue;
                    };
                    let Some(open_gate) = point.get("open_gate").and_then(Json::as_u64) else {
                        continue;
                    };
                    let Some(rooms) = gate_rooms.get(&(open_gate as u32)) else {
                        continue;
                    };
                    let end_pos = rail_points[end as usize]
                        .get("position")
                        .and_then(Json::as_array)
                        .map(|a| {
                            [
                                a[0].as_f64().unwrap_or(0.0),
                                a[1].as_f64().unwrap_or(0.0),
                                a[2].as_f64().unwrap_or(0.0),
                            ]
                        })
                        .unwrap_or([0.0; 3]);
                    let target_pos = [
                        f64::from(debris_targets[0][0]),
                        f64::from(debris_targets[0][1]),
                        f64::from(debris_targets[0][2]),
                    ];
                    if dist_f64(end_pos, target_pos) > 2.0 {
                        continue;
                    }
                    for cand in &candidates {
                        if !cand.graphs.contains_key(&GATE_DEBRIS_PROP_GRAPH) {
                            continue;
                        }
                        let ent = &entities[(cand.placeable - base) as usize];
                        let mut map = Map::new();
                        map.insert("placeable".into(), json!(cand.placeable));
                        map.insert("rooms".into(), rooms.clone());
                        map.insert("kind".into(), Json::String("gate_debris".into()));
                        map.insert("debris_rail_node".into(), json!(end));
                        map.insert("position".into(), json!(f32_vec3(ent.position)));
                        map.insert("rotation".into(), json!(f32_vec4(ent.rotation)));
                        map.insert("scale".into(), json!(f32_vec3(ent.scale)));
                        room_placements.push(map);
                    }
                }
            }
        }

        let scene_placeables: Vec<u32> = mirrored
            .iter()
            .copied()
            .filter(|&idx| {
                if hidden.contains(&idx) {
                    return false;
                }
                let ent = &entities[(idx - base) as usize];
                ent.client_id == 0
                    && (ent.identifier == 0 || allowed.contains(&ent.identifier))
                    && def_cache
                        .components
                        .get(&((ent.definition & 0xFFFF_FFFF) as u32))
                        .is_some_and(|set| set.contains(&MODEL_COMP))
            })
            .collect();
        let scene_set: HashSet<u32> = scene_placeables.iter().copied().collect();
        entry.insert(
            format!("{prefix}_scene_placeables"),
            json!(scene_placeables),
        );
        if !room_placements.is_empty() {
            entry.insert(
                format!("{prefix}_room_placeables"),
                Json::Array(room_placements.into_iter().map(Json::Object).collect()),
            );
        }
        if !room_models.is_empty() {
            entry.insert(format!("{prefix}_room_models"), Json::Object(room_models));
        }

        let outline_indexes: Vec<u32> = outline_candidates
            .intersection(&scene_set)
            .copied()
            .collect();
        if mode == CONTROL_MODE {
            for &gi in &goal_indices {
                let origin = json_vec3(objectives[gi].get("position"));
                let mut nearby: Vec<(f64, u32)> = outline_indexes
                    .iter()
                    .map(|&i| {
                        let pos = entities[(i - base) as usize].position;
                        (
                            dist_f64(
                                origin,
                                [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
                            ),
                            i,
                        )
                    })
                    .collect();
                nearby.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                let outlines: Vec<u32> = nearby
                    .into_iter()
                    .filter(|&(d, _)| d <= 5.0)
                    .map(|(_, i)| i)
                    .collect();
                objectives[gi].insert("outlines".into(), json!(outlines));
            }
        } else if mode != ESCORT_MODE {
            for &gi in &goal_indices {
                if objectives[gi].get("kind").and_then(Json::as_str) != Some("point") {
                    continue;
                }
                let origin = json_vec3(objectives[gi].get("position"));
                let nearby: Vec<u32> = outline_indexes
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let pos = entities[(i - base) as usize].position;
                        dist_f64(
                            origin,
                            [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
                        ) <= 5.0
                    })
                    .collect();
                if nearby.len() == 1 {
                    objectives[gi].insert("outline".into(), json!(nearby[0]));
                }
            }
        }

        if matches!(mode, ASSAULT_MODE | CONTROL_MODE) {
            continue;
        }
        if let Some(rail_points) = rail {
            entry.insert(
                format!("{prefix}_rail"),
                Json::Array(rail_points.into_iter().map(Json::Object).collect()),
            );
            if let Some(model_map) = model_bytes {
                let cart_idx = route_goal_indices
                    .iter()
                    .copied()
                    .find(|&i| objectives[i].get("kind").and_then(Json::as_str) == Some("payload"))
                    .ok_or_else(|| asset_error("missing payload objective for escort rail"))?;
                let cart_placeable = objectives[cart_idx]
                    .get("placeable")
                    .and_then(Json::as_u64)
                    .unwrap_or(0) as u32;
                let placement = &entities[(cart_placeable - base) as usize];
                let def_idx = (placement.definition & 0xFFFF_FFFF) as u32;
                let model_idx = models.and_then(|m| m.get(&def_idx).copied());
                let shapes = escort_model_shapes(model_idx, model_map)?;
                if shapes.is_empty() {
                    return Err(asset_error(format!(
                        "escort cart model {model_idx:?} has no available mover shapes"
                    )));
                }
                objectives[cart_idx].insert("collision".into(), Json::Array(shapes));
                objectives[cart_idx].insert(
                    "scale".into(),
                    json!([
                        f64::from(placement.scale[0]),
                        f64::from(placement.scale[1]),
                        f64::from(placement.scale[2]),
                    ]),
                );
            }
        }
    }

    entry.insert(
        "objectives".into(),
        Json::Array(objectives.into_iter().map(Json::Object).collect()),
    );
    Ok(entry)
}

fn assault_point(
    entity: &EntityPlaceable,
    areas: &HashMap<[u8; 16], Vec<[f64; 10]>>,
    objective: &mut Map<String, Json>,
    graphs: &HashMap<u32, HashMap<u32, Option<String>>>,
) {
    let Some(area_id) = entity.capture_area else {
        return;
    };
    let Some(boxes) = areas.get(&area_id) else {
        return;
    };
    let Some(obj_vars) = graphs.get(&OBJECTIVE_GRAPH) else {
        return;
    };
    let Some(seconds) = get_f64(obj_vars, 0x2938) else {
        return;
    };
    let Some(point_vars) = graphs.get(&POINT_GRAPH) else {
        return;
    };
    let Some(duration) = get_f64(point_vars, 0x306B) else {
        return;
    };
    let decay = get_f64(point_vars, 0x306C).unwrap_or(duration);
    objective.insert("capture_boxes".into(), json!(boxes));
    objective.insert("round_seconds".into(), json!(seconds));
    objective.insert("capture_seconds".into(), json!(duration));
    objective.insert("decay_seconds".into(), json!(decay));
}

fn escort_rail(
    base: u32,
    entities: &[EntityPlaceable],
    objectives: &[Map<String, Json>],
    route_indices: &[usize],
    waypoint_vars: &HashMap<u32, HashMap<u32, Option<String>>>,
    impact_stage: Option<i64>,
) -> Option<Vec<Map<String, Json>>> {
    let carts: Vec<&Map<String, Json>> = route_indices
        .iter()
        .map(|&i| &objectives[i])
        .filter(|o| o.get("kind").and_then(Json::as_str) == Some("payload"))
        .collect();
    let mut goals: Vec<&Map<String, Json>> = route_indices
        .iter()
        .map(|&i| &objectives[i])
        .filter(|o| o.get("kind").and_then(Json::as_str) == Some("checkpoint"))
        .collect();
    goals.sort_by_key(|o| o.get("objective").and_then(Json::as_i64).unwrap_or(0));
    if carts.len() != 1 || goals.is_empty() {
        return None;
    }
    let cart_placeable = carts[0].get("placeable")?.as_u64()? as u32;
    let start_id = entities[(cart_placeable - base) as usize].rail_start?;
    let start = entities.iter().position(|e| e.uuid == start_id)?;

    let mut checkpoint_order: Vec<(usize, &Map<String, Json>)> = Vec::with_capacity(goals.len());
    let mut checkpoints: HashMap<usize, &Map<String, Json>> = HashMap::new();
    for goal in goals {
        let idx = (goal.get("placeable")?.as_u64()? as u32).checked_sub(base)? as usize;
        checkpoint_order.push((idx, goal));
        checkpoints.insert(idx, goal);
    }
    let mut prev = start;
    for &(cp, _) in &checkpoint_order {
        if cp <= prev {
            return None;
        }
        prev = cp;
    }
    let end = checkpoint_order.last()?.0;

    let waypoints: Vec<usize> = (start..=end)
        .filter(|&i| is_rail_waypoint_def(entities[i].definition))
        .collect();
    let mut next_waypoints: HashMap<usize, usize> = HashMap::new();
    for pair in waypoints.windows(2) {
        next_waypoints.insert(pair[0], pair[1]);
    }

    let mut rail = Vec::with_capacity(end - start + 1);
    for idx in start..=end {
        let node = &entities[idx];
        let mut entry = Map::new();
        entry.insert("position".into(), json!(f32_vec3(node.position)));
        if idx != end {
            let curve = node.rail_curve?;
            let mut dest = [0.0f64; 3];
            for axis in 0..3 {
                dest[axis] = f64::from(node.position[axis])
                    + f64::from(curve[0][axis])
                    + f64::from(curve[1][axis])
                    + f64::from(curve[2][axis]);
            }
            let next_pos = entities[idx + 1].position;
            let next_f64 = [
                f64::from(next_pos[0]),
                f64::from(next_pos[1]),
                f64::from(next_pos[2]),
            ];
            if dist_f64(dest, next_f64) >= 0.01 {
                return None;
            }
            entry.insert(
                "curve".into(),
                json!([f32_vec3(curve[0]), f32_vec3(curve[1]), f32_vec3(curve[2]),]),
            );
        }
        if let Some(goal) = checkpoints.get(&idx) {
            entry.insert("checkpoint".into(), json!(base + idx as u32));
            if impact_stage.is_some()
                && goal.get("objective").and_then(Json::as_i64) == impact_stage
            {
                entry.insert("gate_impact".into(), Json::Bool(true));
            }
        }
        if let Some(values) = waypoint_vars.get(&(base + idx as u32)) {
            if let Some(wait) = get_f64_allow_zero(values, 0x03BB).filter(|&w| w > 0.0) {
                entry.insert("wait_seconds".into(), json!(wait));
            }
            if let Some(&next_wp) = next_waypoints.get(&idx) {
                if is_truthy_flag(values.get(&0x0DF4).and_then(Option::as_deref)) {
                    entry.insert("auto_drive_to".into(), json!(next_wp - start));
                }
            }
            for (key, field) in [(0x3120u32, "open_gate"), (0x3121, "close_gate")] {
                if let Some(tag) = get_str(values, key).and_then(ref_index).filter(|&t| t != 0) {
                    entry.insert(field.into(), json!(tag));
                }
            }
        }
        rail.push(entry);
    }
    Some(rail)
}

type ObjectiveRoomsOut = (Vec<Map<String, Json>>, HashSet<u32>, Map<String, Json>);
type HealingEntry = (u32, u32, [f32; 3], Vec<[f64; 10]>);
type RestrictedEntry = ([u8; 16], u32, [f32; 3], Vec<[f64; 10]>);
type RestrictedRoom = ((u32, u32), Vec<[f64; 10]>);
type RestrictedRooms = Vec<RestrictedRoom>;

#[allow(clippy::too_many_arguments)]
fn objective_rooms(
    base: u32,
    entities: &[EntityPlaceable],
    candidates: &[&RoomCandidate],
    objectives: &[Map<String, Json>],
    goal_indices: &[usize],
    models: Option<&HashMap<u32, u32>>,
    model_bytes: Option<&HashMap<u32, Vec<u8>>>,
    hide_unassigned_overlays: bool,
    gate_stages: Option<&HashMap<u32, u32>>,
    payload_gate: Option<u32>,
    route_tags: &HashSet<u32>,
    control: bool,
    restricted_rooms: &[RestrictedRoom],
) -> Result<ObjectiveRoomsOut> {
    let mut rooms: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
    if control {
        for (tag, stage) in [(0x41Bu32, 0u32), (0x41C, 1), (0x41D, 2)] {
            rooms.insert(tag, vec![(stage, 0), (stage, 1)]);
        }
    }
    for &gi in goal_indices {
        let obj = &objectives[gi];
        let kind = obj.get("kind").and_then(Json::as_str).unwrap_or("");
        if matches!(kind, "point" | "checkpoint") {
            let order = obj.get("objective").and_then(Json::as_u64).unwrap_or(0) as u32;
            for (team, field) in [(0u32, "defense_tag"), (1u32, "attack_tag")] {
                if let Some(tag_str) = obj.get(field).and_then(Json::as_str) {
                    if let Ok(full) = u64::from_str_radix(tag_str.trim_start_matches("0x"), 16) {
                        rooms
                            .entry((full & 0xFFFF_FFFF) as u32)
                            .or_default()
                            .push((order, team));
                    }
                }
            }
        }
    }

    let barriers: Vec<(&EntityPlaceable, HashSet<u32>)> = if !control {
        candidates
            .iter()
            .filter(|c| c.graphs.contains_key(&ROOM_BARRIER_GRAPH))
            .map(|c| {
                (
                    &entities[(c.placeable - base) as usize],
                    c.tags.iter().copied().collect(),
                )
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut placements: Vec<Map<String, Json>> = Vec::new();
    let mut hidden: HashSet<u32> = HashSet::new();
    let mut collision_models: HashMap<u32, Vec<Json>> = HashMap::new();

    for cand in candidates {
        let index = cand.placeable;
        let tags = &cand.tags;
        let graphs = &cand.graphs;
        let mut gate_tag: Option<u32> = None;
        let mut pairs: Vec<(u32, u32)> = tags
            .iter()
            .filter_map(|t| rooms.get(t))
            .flatten()
            .copied()
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        let entity = &entities[(index - base) as usize];
        let def_idx = (entity.definition & 0xFFFF_FFFF) as u32;
        let viewer = room_barrier_team(def_idx);
        let mut viewers: Vec<u32> = Vec::new();
        let kind: &str;

        if let Some(flags) = graphs.get(&ROOM_VISIBILITY_GRAPH) {
            if !pairs.is_empty() || hide_unassigned_overlays {
                hidden.insert(index);
                let enabled: HashSet<u32> = flags
                    .iter()
                    .filter(|(_, v)| is_truthy_flag(v.as_deref()))
                    .map(|(&k, _)| k)
                    .collect();
                if control && pairs.is_empty() {
                    pairs = control_overlay_rooms(entity, restricted_rooms);
                }
                let has_role_flag = [0x877u32, 0x878, 0x2A12, 0x2A13]
                    .iter()
                    .any(|f| enabled.contains(f));
                if !pairs.is_empty() && (control || has_role_flag) {
                    for (team, team_flags) in
                        [(0u32, [0x877u32, 0x2A13]), (1u32, [0x878u32, 0x2A12])]
                    {
                        if !team_flags.iter().any(|f| enabled.contains(f)) {
                            viewers.push(team);
                        }
                    }
                    if control {
                        if let Some(blocked_team) = control_room_collision_team(def_idx) {
                            viewers = vec![blocked_team];
                            pairs.retain(|&(_, team)| team != blocked_team);
                        }
                    }
                    if viewers.is_empty() {
                        continue;
                    }
                    kind = "overlay";
                } else {
                    continue;
                }
            } else {
                continue;
            }
        } else if def_idx == 0x01BE && !barriers.is_empty() && !tags.is_empty() {
            if pairs.is_empty() {
                let tag_set: HashSet<u32> = tags.iter().copied().collect();
                let mut inferred = BTreeSet::new();
                for (wall, wall_tags) in &barriers {
                    if wall_tags.intersection(&tag_set).next().is_none() {
                        continue;
                    }
                    if dist_f32(entity.position, wall.position) > 2.0 {
                        continue;
                    }
                    let wall_team = room_barrier_team((wall.definition & 0xFFFF_FFFF) as u32);
                    for &wtag in wall_tags {
                        if let Some(wrooms) = rooms.get(&wtag) {
                            for &(stage, team) in wrooms {
                                if wall_team == Some(1 - team) {
                                    inferred.insert((stage, team));
                                }
                            }
                        }
                    }
                }
                pairs = inferred.into_iter().collect();
            }
            let owners: HashSet<u32> = pairs.iter().map(|&(_, team)| team).collect();
            if owners.len() != 1 {
                continue;
            }
            let owner = *owners.iter().next().unwrap();
            hidden.insert(index);
            viewers = vec![1 - owner];
            kind = "restricted_sign";
        } else if graphs.contains_key(&ROOM_BARRIER_GRAPH) && viewer.is_some() && !pairs.is_empty()
        {
            let v = viewer.unwrap();
            hidden.insert(index);
            pairs.retain(|&(_, team)| team != v);
            kind = "barrier";
        } else if graphs.contains_key(&SPAWN_DOOR_GRAPH) {
            if !control {
                pairs.retain(|&(_, team)| team == 1);
            }
            if pairs.is_empty() {
                let mut found_stages = BTreeSet::new();
                for &tag in tags {
                    let stage = match gate_stages {
                        Some(map) => map.get(&tag).copied(),
                        None => match tag {
                            0x4BB => Some(1),
                            0x4BC => Some(2),
                            _ => None,
                        },
                    };
                    if let Some(s) = stage {
                        found_stages.insert((s, 1u32));
                    }
                }
                pairs = found_stages.into_iter().collect();
                gate_tag = tags.iter().copied().find(|t| route_tags.contains(t));
                if gate_tag.is_some() && pairs.is_empty() {
                    pairs.push((0, 1));
                }
                kind = "checkpoint_gate";
            } else {
                kind = "door";
            }
        } else {
            continue;
        }

        if pairs.is_empty() {
            continue;
        }
        let mut placement = Map::new();
        placement.insert("placeable".into(), json!(index));
        placement.insert(
            "rooms".into(),
            json!(pairs.iter().map(|&(s, t)| [s, t]).collect::<Vec<_>>()),
        );
        placement.insert("kind".into(), Json::String(kind.into()));
        if matches!(kind, "overlay" | "restricted_sign") {
            placement.insert("viewers".into(), json!(viewers));
        }
        if matches!(kind, "door" | "checkpoint_gate") {
            if let Some(gt) = gate_tag {
                placement.insert("gate_tag".into(), json!(gt));
            }
            if graphs.contains_key(&GATE_DEBRIS_GRAPH) || def_idx == 0x20E4 {
                placement.insert("gate_debris".into(), Json::Bool(true));
            }
            if let Some(pg) = payload_gate {
                if tags.contains(&pg) && kind == "checkpoint_gate" {
                    placement.insert("payload_unlock".into(), Json::Bool(true));
                }
            }
            placement.insert("position".into(), json!(f32_vec3(entity.position)));
            placement.insert("scale".into(), json!(f32_vec3(entity.scale)));
            placement.insert("rotation".into(), json!(f32_vec4(entity.rotation)));
            if let Some(overrides) = graphs.get(&SPAWN_DOOR_GRAPH) {
                for (key, field) in [
                    (0x07F0u32, "open_seconds"),
                    (0x07F3, "close_seconds"),
                    (0x09CB, "open_delay"),
                    (0x09CC, "close_delay"),
                ] {
                    if let Some(val) = get_f64_allow_zero(overrides, key) {
                        placement.insert(field.into(), json!(val));
                    }
                }
            }
        }
        let solid = matches!(kind, "door" | "checkpoint_gate" | "barrier")
            || (control && control_room_collision_team(def_idx).is_some());
        if solid {
            if let (Some(model_map), Some(model_idx)) =
                (model_bytes, models.and_then(|m| m.get(&def_idx).copied()))
            {
                if let std::collections::hash_map::Entry::Vacant(slot) =
                    collision_models.entry(model_idx)
                {
                    let shapes = escort_model_shapes(Some(model_idx), model_map)?;
                    slot.insert(shapes);
                }
                if !collision_models[&model_idx].is_empty() {
                    placement.insert("model".into(), json!(model_idx));
                    placement.insert("position".into(), json!(f32_vec3(entity.position)));
                    placement.insert("scale".into(), json!(f32_vec3(entity.scale)));
                    placement.insert("rotation".into(), json!(f32_vec4(entity.rotation)));
                }
            }
        }
        placements.push(placement);
    }

    if control {
        fit_control_room_panels(base, entities, &mut placements);
    }
    let mut models_out = Map::new();
    for (model_idx, shapes) in collision_models {
        if !shapes.is_empty() {
            models_out.insert(model_idx.to_string(), Json::Array(shapes));
        }
    }
    Ok((placements, hidden, models_out))
}

fn fit_control_room_panels(
    base: u32,
    entities: &[EntityPlaceable],
    placements: &mut [Map<String, Json>],
) {
    let rims: Vec<(Json, Json, &EntityPlaceable, (f64, f64))> = placements
        .iter()
        .filter(|p| p.get("kind").and_then(Json::as_str) == Some("overlay"))
        .filter_map(|p| {
            let idx = p.get("placeable")?.as_u64()? as u32;
            let ent = &entities[(idx - base) as usize];
            let dims = control_room_rim((ent.definition & 0xFFFF_FFFF) as u32)?;
            Some((
                p.get("rooms")?.clone(),
                p.get("viewers")?.clone(),
                ent,
                dims,
            ))
        })
        .collect();

    for panel in placements.iter_mut() {
        if panel.get("kind").and_then(Json::as_str) != Some("overlay") {
            continue;
        }
        let Some(idx) = panel.get("placeable").and_then(Json::as_u64) else {
            continue;
        };
        let entity = &entities[(idx as u32 - base) as usize];
        if control_room_collision_team((entity.definition & 0xFFFF_FFFF) as u32).is_none() {
            continue;
        }
        let normal = rotate32(entity.rotation, [0.0, 0.0, 1.0]);
        let Some(panel_rooms) = panel.get("rooms") else {
            continue;
        };
        let matches: Vec<&(Json, Json, &EntityPlaceable, (f64, f64))> = rims
            .iter()
            .filter(|(r_rooms, _, rim, _)| {
                r_rooms == panel_rooms
                    && dist_f32(entity.position, rim.position) <= 0.8
                    && dot32(normal, rotate32(rim.rotation, [0.0, 0.0, 1.0])) >= 0.99
            })
            .collect();
        if matches.len() != 1 {
            continue;
        }
        let (_, rim_viewers, rim, (width, height)) = matches[0];
        let owner = panel_rooms
            .as_array()
            .and_then(|a| a.first())
            .and_then(|r| r.as_array())
            .and_then(|pair| pair.get(1))
            .and_then(Json::as_u64);
        if owner.is_none_or(|o| rim_viewers != &json!([o])) {
            continue;
        }
        let rim_normal = rotate32(rim.rotation, [0.0, 0.0, 1.0]);
        let depth = dot32(rim_normal, sub32(entity.position, rim.position));
        let pos = add32(rim.position, scale32(rim_normal, depth.min(-0.02)));
        panel.insert("placement_definition".into(), json!(entity.definition));
        panel.insert("position".into(), json!(f32_vec3(pos)));
        panel.insert("rotation".into(), json!(f32_vec4(rim.rotation)));
        panel.insert(
            "scale".into(),
            json!([
                f32_short_f64(width * f64::from(rim.scale[0]) / ROOM_PANEL_SIZE),
                f32_short_f64(height * f64::from(rim.scale[1]) / ROOM_PANEL_SIZE),
                f32_short(entity.scale[2]),
            ]),
        );
    }
}

fn control_room_areas(
    base: u32,
    entities: &[EntityPlaceable],
    candidates: &[&RoomCandidate],
    areas: &HashMap<[u8; 16], Vec<[f64; 10]>>,
) -> (Vec<Json>, RestrictedRooms) {
    let mut healing_order: Vec<[u8; 16]> = Vec::new();
    let mut healing: HashMap<[u8; 16], HealingEntry> = HashMap::new();
    let mut restricted: Vec<RestrictedEntry> = Vec::new();

    for cand in candidates {
        let Some(stage) = cand.tags.iter().find_map(|&t| control_point_stage(t)) else {
            continue;
        };
        let entity = &entities[(cand.placeable - base) as usize];
        let Some(area_id) = entity.capture_area else {
            continue;
        };
        let Some(boxes) = areas.get(&area_id) else {
            continue;
        };
        if let Some(vars) = cand.graphs.get(&ROOM_HEALING_GRAPH) {
            let team = match get_str(vars, 0x6F1) {
                Some("TeamBlue") => Some(0u32),
                Some("TeamRed") => Some(1u32),
                _ => None,
            };
            if let Some(team) = team {
                if !healing.contains_key(&area_id) {
                    healing_order.push(area_id);
                }
                healing.insert(area_id, (stage, team, entity.position, boxes.clone()));
            }
        }
        if cand.graphs.contains_key(&ROOM_RESTRICTED_GRAPH) {
            restricted.push((area_id, stage, entity.position, boxes.clone()));
        }
    }

    let mut room_bounds = Vec::new();
    for (area_id, stage, position, boxes) in restricted {
        let owner = healing.get(&area_id).copied_team_stage().or_else(|| {
            healing_order
                .iter()
                .filter_map(|id| healing.get(id))
                .filter(|(s, _, _, _)| *s == stage)
                .min_by(|a, b| dist_f32(position, a.2).total_cmp(&dist_f32(position, b.2)))
                .map(|&(s, t, _, _)| (s, t))
        });
        if let Some((_, owner_team)) = owner {
            room_bounds.push(((stage, owner_team), boxes));
        }
    }

    let healing_json: Vec<Json> = healing_order
        .into_iter()
        .filter_map(|id| healing.get(&id))
        .map(|(stage, team, _, boxes)| {
            json!({
                "stage": stage,
                "team": team,
                "boxes": boxes,
            })
        })
        .collect();
    (healing_json, room_bounds)
}

trait HealingExt {
    fn copied_team_stage(&self) -> Option<(u32, u32)>;
}

impl HealingExt for Option<&(u32, u32, [f32; 3], Vec<[f64; 10]>)> {
    fn copied_team_stage(&self) -> Option<(u32, u32)> {
        self.map(|&(s, t, _, _)| (s, t))
    }
}

fn control_overlay_rooms(
    entity: &EntityPlaceable,
    restricted_rooms: &[RestrictedRoom],
) -> Vec<(u32, u32)> {
    let box_distance = |b: &[f64; 10]| -> f64 {
        let q = [b[0] as f32, b[1] as f32, b[2] as f32, b[3] as f32];
        let center = [b[4] as f32, b[5] as f32, b[6] as f32];
        let local = unrotate32(q, sub32(entity.position, center));
        let dx = (f64::from(local[0]).abs() - b[7]).max(0.0);
        let dy = (f64::from(local[1]).abs() - b[8]).max(0.0);
        let dz = (f64::from(local[2]).abs() - b[9]).max(0.0);
        (dx * dx + dy * dy + dz * dz).sqrt()
    };
    let mut rooms: Vec<(u32, u32)> = restricted_rooms
        .iter()
        .filter(|(_, boxes)| boxes.iter().any(|b| box_distance(b) <= 0.75))
        .map(|&(room, _)| room)
        .collect();
    rooms.sort_unstable();
    rooms.dedup();
    rooms
}

fn escort_model_shapes(
    model_idx: Option<u32>,
    model_bytes: &HashMap<u32, Vec<u8>>,
) -> Result<Vec<Json>> {
    let Some(idx) = model_idx else {
        return Ok(Vec::new());
    };
    let Some(bytes) = model_bytes.get(&idx) else {
        return Ok(Vec::new());
    };
    let shapes = prop_shapes::model_shapes(bytes, MOVER)?;
    Ok(shapes.into_iter().map(|s| s.to_json()).collect())
}

fn map_name(header: &MapHeader) -> String {
    match header.map {
        0x661 => return "Tutorial".into(),
        0x751 => return "Numbani".into(),
        0x6FE => return "King's Row (Uprising)".into(),
        0x79F => return "Rialto (Retribution)".into(),
        0xAFE => return "Havana (Storm Rising)".into(),
        0x6C9 => return "Junkenstein's Revenge".into(),
        _ => {}
    }
    let name = header
        .display_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| header.path.rsplit('\\').next().unwrap_or(""));
    if let Some(variant) = extract_path_variant(&header.path) {
        if !name.contains(variant) {
            return format!("{name} ({variant})");
        }
    }
    name.to_owned()
}

/// Match Python's `re.search(r"\((\w[^)]*)\)", path)`.
fn extract_path_variant(path: &str) -> Option<&str> {
    let mut rest = path;
    while let Some(open) = rest.find('(') {
        let after = &rest[open + 1..];
        let close = after.find(')')?;
        let inside = &after[..close];
        if inside
            .chars()
            .next()
            .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
        {
            return Some(inside);
        }
        rest = &after[close + 1..];
    }
    None
}

fn team_tag(tag: u32) -> Option<u32> {
    match tag {
        0x310 | 0x30D | 0x3CE => Some(0),
        0x341 | 0x3CC | 0x3CD => Some(1),
        _ => None,
    }
}

fn control_stage(tag: u32) -> Option<u32> {
    match tag {
        0x310 | 0x341 => Some(0),
        0x30D | 0x3CC => Some(1),
        0x3CE | 0x3CD => Some(2),
        _ => None,
    }
}

fn control_point_stage(tag: u32) -> Option<u32> {
    match tag {
        0x41B => Some(0),
        0x41C => Some(1),
        0x41D => Some(2),
        _ => None,
    }
}

fn eichenwalde_room_sign(map_idx: u32, flat: u32) -> Option<u32> {
    match (map_idx, flat) {
        (0x068D, 651) | (0x07F4, 774) => Some(0x03CD),
        _ => None,
    }
}

fn room_barrier_team(def: u32) -> Option<u32> {
    match def {
        0x1C90 => Some(0),
        0x1C91 => Some(1),
        _ => None,
    }
}

fn control_room_collision_team(def: u32) -> Option<u32> {
    match def {
        0x1831 => Some(0),
        0x1832 => Some(1),
        _ => None,
    }
}

fn control_room_rim(def: u32) -> Option<(f64, f64)> {
    match def {
        0x1D13 => Some((2.7946, 2.8287)),
        0x1D14 => Some((3.7668, 3.3940)),
        _ => None,
    }
}

fn health_pack_kind(def: u64) -> Option<&'static str> {
    match def {
        0x0400_0000_0000_0FC2 => Some("large"),
        0x0400_0000_0000_0FC3 => Some("small"),
        _ => None,
    }
}

fn ref_index(text: &str) -> Option<u32> {
    u32::from_str_radix(text.split('.').next()?, 16).ok()
}

fn get_str(map: &HashMap<u32, Option<String>>, key: u32) -> Option<&str> {
    map.get(&key)?.as_deref().filter(|s| !s.is_empty())
}

fn get_f64(map: &HashMap<u32, Option<String>>, key: u32) -> Option<f64> {
    get_str(map, key)?.parse::<f64>().ok()
}

fn get_f64_allow_zero(map: &HashMap<u32, Option<String>>, key: u32) -> Option<f64> {
    map.get(&key)?.as_deref()?.parse::<f64>().ok()
}

fn is_truthy_flag(val: Option<&str>) -> bool {
    matches!(
        val.map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true")
    )
}

/// Shortest decimal representation that still round-trips to the exact same `f32`,
/// matching `extract_game_maps.f32`.
pub(crate) fn f32_short(value: f32) -> f64 {
    f32_short_f64(f64::from(value))
}

fn f32_short_f64(value: f64) -> f64 {
    if !value.is_finite() || (value as f32) == 0.0 {
        return value;
    }
    let target = (value as f32).to_bits();
    for digits in 1usize..10 {
        let formatted = format!("{value:.*e}", digits - 1);
        if let Ok(short) = formatted.parse::<f64>() {
            if (short as f32).to_bits() == target {
                return short;
            }
        }
    }
    value
}

fn f32_vec3(v: [f32; 3]) -> [f64; 3] {
    [f32_short(v[0]), f32_short(v[1]), f32_short(v[2])]
}

fn f32_vec4(v: [f32; 4]) -> [f64; 4] {
    [
        f32_short(v[0]),
        f32_short(v[1]),
        f32_short(v[2]),
        f32_short(v[3]),
    ]
}

fn yaw(q: [f32; 4]) -> f64 {
    let [x, y, z, w] = [
        f64::from(q[0]),
        f64::from(q[1]),
        f64::from(q[2]),
        f64::from(q[3]),
    ];
    let deg = (2.0 * (w * y + x * z))
        .atan2(1.0 - 2.0 * (x * x + y * y))
        .to_degrees();
    (deg * 1000.0).round_ties_even() / 1000.0
}

fn dist_f32(a: [f32; 3], b: [f32; 3]) -> f64 {
    dist_f64(
        [f64::from(a[0]), f64::from(a[1]), f64::from(a[2])],
        [f64::from(b[0]), f64::from(b[1]), f64::from(b[2])],
    )
}

fn dist_f64(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn json_vec3(val: Option<&Json>) -> [f64; 3] {
    val.and_then(Json::as_array)
        .filter(|a| a.len() >= 3)
        .map(|a| {
            [
                a[0].as_f64().unwrap_or(0.0),
                a[1].as_f64().unwrap_or(0.0),
                a[2].as_f64().unwrap_or(0.0),
            ]
        })
        .unwrap_or([0.0; 3])
}

fn u16_le(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().expect("2 bytes"))
}

fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

fn u64_le(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

fn f32_le(bytes: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}
