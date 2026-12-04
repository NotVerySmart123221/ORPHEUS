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

mod builders;
use builders::*;
mod objectives;
use objectives::*;
