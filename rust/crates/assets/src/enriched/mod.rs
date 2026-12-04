//! Pure-Rust derivation of enriched 104319 catalogs (`EnrichedCatalog.csproj` port):
//! - `data/emote_aliases_174.json`
//! - `data/emote_blend_trees_174.json`
//! - `data/emote_durations_174.json`
//! - `data/emote_scalar_tracks_174.json`
//! - `data/greeting_durations_174.json`
//! - `data/combat_hurt_volumes.json`
//! - `data/combat_voice_174.json`
//! - `data/map_environment_174.json`
//!
//! Plus wheel helper outputs (`asset_categories_174.json`, `asset_textures_174.json`).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::Path,
};

use orpheus_stu::{Asset, Object, Value};
use serde::Serialize;
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::{
    Install, Output, Result, asset_error, guid_from_parts, guid_hex, guid_type,
    model::{
        Mat4, Skeleton, chunks, parse_animation_first_frames, parse_model_bounds, parse_model_stu,
    },
};

pub const EMOTE_ALIASES: &str = "data/emote_aliases_174.json";
pub const EMOTE_BLEND_TREES: &str = "data/emote_blend_trees_174.json";
pub const EMOTE_DURATIONS: &str = "data/emote_durations_174.json";
pub const EMOTE_SCALAR_TRACKS: &str = "data/emote_scalar_tracks_174.json";
pub const GREETING_DURATIONS: &str = "data/greeting_durations_174.json";
pub const COMBAT_HURT_VOLUMES: &str = "data/combat_hurt_volumes.json";
pub const COMBAT_VOICE: &str = "data/combat_voice_174.json";
pub const MAP_ENVIRONMENT: &str = "data/map_environment_174.json";

const MAP_ENVIRONMENT_DEFAULTS: &str = include_str!("../../data/map_environment_defaults.json");

const TARGET_BUILD: u32 = 104_319;
const CATEGORY_TYPE: u64 = 0x0280_0000_0000_0000;
const ANY_CATEGORY: u64 = 0xFFFF_FFFF_FFFF_FFFF;

const ENTITY_TYPE: u16 = 0x003;
const ANIM_TYPE: u16 = 0x006;
const ANIM_ALIAS_TYPE: u16 = 0x014;
const ANIM_CATEGORY_TYPE: u16 = 0x015;
const BLEND_TREE_SET_TYPE: u16 = 0x021;
const GENERIC_SETTINGS_TYPE: u16 = 0x054;
const VOICE_SET_TYPE: u16 = 0x05F;
const VOICE_LINE_TYPE: u16 = 0x06F;
const HERO_TYPE: u16 = 0x075;
const MAP_HEADER_TYPE: u16 = 0x09F;
const UNLOCK_TYPE: u16 = 0x0A5;
const MAP_CHUNK_TYPE: u16 = 0x0BC;

const STU_HERO: u32 = 0x7C34_57DC;
const STU_UNLOCK_EMOTE: u32 = 0x0B51_7D2E;
const STU_ANIM_CATEGORY: u32 = 0xCB5A_89D2;
const STU_ANIM_BLEND_TREE_SET: u32 = 0xFC47_A2ED;
const STU_ANIM_GAME_DATA: u32 = 0x7D00_A73D;
const STU_SCALAR_MODEL: u32 = 0xB38E_3226;
const STU_IK_NODE: u32 = 0x30C2_E3AE;
const STU_LEAF_NODE: u32 = 0x3C8F_B392;
const STU_EMBED_NODE: u32 = 0x331B_7B06;
const STU_SWITCH_NODE: u32 = 0x4178_508A;
const STU_CATEGORY_NODE: u32 = 0x623B_2B19;

const STU_ENTITY_DEF: u32 = 0x73BB_2F3A;
const STU_MODEL_COMPONENT: u32 = 0x1918_35F9;
const STU_CHARACTER_MOVER: u32 = 0x6EFD_BD73;
const STU_MODEL: u32 = 0x871B_D3D0;
const STU_HURT_HOLDER: u32 = 0x0006_6F4C;
const STU_SHAPE_SPHERE: u32 = 0x4614_D0E5;
const STU_SHAPE_CAPSULE: u32 = 0x4C8D_9F5E;
const STU_SHAPE_TAPERED_CAPSULE: u32 = 0xB251_8762;

const STU_VOICE_SET: u32 = 0xB466_CBBD;
const STU_VOICE_SET_COMPONENT: u32 = 0x8745_618A;
const STU_CRITERIA_WRAPPER: u32 = 0x32A1_9631;
const STU_CRITERIA_STATESCRIPT: u32 = 0xD036_4821;

const STU_MAP_HEADER: u32 = 0x0251_4B6A;
const STU_STATESCRIPT_COMPONENT: u32 = 0xFD02_4F42;

const STU_COMM_ACTION: u32 = 0xC524_3F93;
const STU_COMM_TEXTURES: u32 = 0x6E84_9D36;

const MULTIKILL_STIMULI: [u64; 5] = [
    0x0EE0_0000_0000_058A,
    0x0EE0_0000_0000_058B,
    0x0EE0_0000_0000_058C,
    0x0EE0_0000_0000_058D,
    0x0EE0_0000_0000_058E,
];
const STIMULUS_MINOR_HURT: u64 = 0x0EE0_0000_0000_0003;
const STIMULUS_SEVERE_HURT: u64 = 0x0EE0_0000_0000_0004;
const STIMULUS_DEATH: u64 = 0x0EE0_0000_0000_0001;
const EFFORT_CRITERION: u64 = 0x0D80_0000_0000_191E;

const PRACTICE_BOT_BODIES: [u64; 6] = [
    0x0400_0000_0000_1403,
    0x0400_0000_0000_143E,
    0x0400_0000_0000_146E,
    0x0400_0000_0000_14A9,
    0x0400_0000_0000_14D2,
    0x0400_0000_0000_14ED,
];
const PRACTICE_MOVER_BOT_BODIES: [u64; 4] = [
    0x0400_0000_0000_1403,
    0x0400_0000_0000_143E,
    0x0400_0000_0000_146E,
    0x0400_0000_0000_14ED,
];
const DVA_MEKA_BODY: u64 = 0x0400_0000_0000_0407;

fn r3(v: f64) -> f64 {
    let rounded = (v * 1000.0).round_ties_even() / 1000.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn is_null_or_empty_array(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) => items.is_empty(),
        _ => false,
    }
}

pub fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    derive_with_progress(
        install,
        out,
        crate::ProgressCtx {
            step_index: 1,
            total_steps: 1,
            step_name: "enriched",
            sink: &crate::NoopProgress,
        },
    )
}

pub fn derive_with_progress(
    install: &Install,
    out: &Path,
    progress: crate::ProgressCtx<'_>,
) -> Result<Vec<Output>> {
    let mut outputs = Vec::with_capacity(8);
    progress.report(0, 4, "emotes & timings");
    outputs.extend(derive_emotes_and_timings(install)?);
    progress.report(1, 4, "combat hurt volumes");
    outputs.push(derive_combat_hurt_volumes(install, out)?);
    progress.report(2, 4, "combat voice");
    outputs.push(derive_combat_voice(install)?);
    progress.report(3, 4, "map environment");
    outputs.push(derive_map_environment(install)?);
    progress.report(4, 4, "enriched catalogs");
    Ok(outputs)
}

// ==================== 1. EMOTES & ANIMATION TIMING ====================

#[derive(Clone, PartialEq, Serialize)]
struct ScalarTrack {
    times: Vec<f64>,
    values: Vec<f32>,
}

enum AnimTree<T> {
    Leaf(T),
    Branches(Vec<(u32, Option<AnimTree<T>>)>),
}

fn first_anim_node<'a>(asset: &'a Asset, game_data: &'a Object) -> Option<&'a Object> {
    let Some(Value::Array(nodes)) = game_data.get("m_nodes") else {
        return None;
    };
    if nodes.is_empty() {
        return None;
    }
    let mut idx = 0usize;
    let mut visited = HashSet::new();
    while visited.insert(idx) {
        let node = asset.resolve(nodes.get(idx)?)?;
        if node.class == STU_IK_NODE {
            let next = node.u64("m_38CF6CD3").unwrap_or(0) as usize;
            if next == 0 || next >= nodes.len() {
                break;
            }
            idx = next;
            continue;
        }
        return Some(node);
    }
    None
}

fn primary_duration(asset: &Asset, game_data: &Object, leaf: &Object) -> Option<f64> {
    if leaf.class != STU_LEAF_NODE {
        return None;
    }
    let Some(Value::Array(anim_datas)) = game_data.get("m_animDatas") else {
        return None;
    };
    let idx = usize::try_from(leaf.i64("m_9D16E038")?).ok()?;
    let entry = asset.resolve(anim_datas.get(idx)?)?;
    let sec = f64::from(entry.f32("m_D8514AD9")?);
    (sec.is_finite() && sec > 0.0).then_some(sec)
}

fn primary_scalar(asset: &Asset, set: &Object, leaf: &Object) -> Option<ScalarTrack> {
    if leaf.class != STU_LEAF_NODE {
        return None;
    }
    let idx = leaf.i64("m_76E8D211")?;
    let flag = leaf.u64("m_3A9A1E85").unwrap_or(0);
    if idx < 0 || flag == 0 {
        return Some(ScalarTrack {
            times: Vec::new(),
            values: Vec::new(),
        });
    }
    let model = set.get("m_D1467FCA").and_then(|v| asset.resolve(v))?;
    if model.class != STU_SCALAR_MODEL {
        return None;
    }
    let Some(Value::Array(items)) = model.get("m_A867458D") else {
        return None;
    };
    let item = asset.resolve(items.get(idx as usize)?)?;
    let Some(track) = item.get("m_3D2FFAAA").and_then(|v| asset.resolve(v)) else {
        return Some(ScalarTrack {
            times: Vec::new(),
            values: Vec::new(),
        });
    };
    let times: Vec<f32> = match track.get("m_4DC48800") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| match v {
                Value::Float(f) => Some(*f as f32),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let values: Vec<f32> = match track.get("m_1EB5B02B") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| match v {
                Value::Float(f) => Some(*f as f32),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    if values.is_empty() {
        return Some(ScalarTrack {
            times: Vec::new(),
            values: Vec::new(),
        });
    }
    if times.len() != values.len() {
        return None;
    }
    for i in 0..times.len() {
        if !times[i].is_finite() || !values[i].is_finite() {
            return None;
        }
        if i > 0 && times[i - 1] > times[i] {
            return None;
        }
    }
    Some(ScalarTrack {
        times: times.into_iter().map(f64::from).collect(),
        values,
    })
}

fn build_tree<T: PartialEq>(
    asset: &Asset,
    set: &Object,
    data: &Object,
    node: Option<&Object>,
    keys: &mut HashSet<u32>,
    reader: &dyn Fn(&Asset, &Object, &Object, &Object) -> Option<T>,
    depth: usize,
) -> Option<AnimTree<T>> {
    if depth >= 48 {
        return None;
    }
    let node = node?;
    if node.class == STU_LEAF_NODE {
        return reader(asset, set, data, node).map(AnimTree::Leaf);
    }
    if node.class == STU_EMBED_NODE && node.u64("m_53A1B672").unwrap_or(0) == 0 {
        if let Some(nested) = node.get("m_EB45D767").and_then(|v| asset.resolve(v)) {
            if nested.class == STU_ANIM_GAME_DATA {
                return build_tree(
                    asset,
                    set,
                    nested,
                    first_anim_node(asset, nested),
                    keys,
                    reader,
                    depth + 1,
                );
            }
        }
    }
    if node.class == STU_SWITCH_NODE && node.u64("m_5E009A60").unwrap_or(0) == 1 {
        let Some(Value::Array(children)) = node.get("m_540E2FC8") else {
            return None;
        };
        let Some(Value::Array(thresholds)) = node.get("m_0EC67F50") else {
            return None;
        };
        let Some(Value::Array(nodes)) = data.get("m_nodes") else {
            return None;
        };
        if children.is_empty() || children.len() != thresholds.len() {
            return None;
        }
        let mut prev_t: Option<f32> = None;
        for val in thresholds {
            let Value::Float(f) = val else {
                return None;
            };
            let t = *f as f32;
            if !t.is_finite() {
                return None;
            }
            if let Some(prev) = prev_t {
                if prev >= t {
                    return None;
                }
            }
            prev_t = Some(t);
        }
        let mut agreed: Option<T> = None;
        for val in children {
            let ci = match val {
                Value::UInt(u) => *u as usize,
                Value::Int(i) => usize::try_from(*i).ok()?,
                _ => return None,
            };
            if ci == 0 || ci >= nodes.len() {
                return None;
            }
            let child_node = asset.resolve(&nodes[ci])?;
            let rec = reader(asset, set, data, child_node)?;
            match &agreed {
                None => agreed = Some(rec),
                Some(prev) if *prev != rec => return None,
                Some(_) => {}
            }
        }
        return agreed.map(AnimTree::Leaf);
    }
    if node.class == STU_CATEGORY_NODE
        && node.u64("m_E6058AAD").unwrap_or(0) == 1
        && is_null_or_empty_array(node.get("m_4D532CFC"))
        && is_null_or_empty_array(node.get("m_53D9C839"))
    {
        let Some(Value::Array(sels_val)) = node.get("m_9F7CA0BB") else {
            return None;
        };
        let Some(Value::Array(children_val)) = node.get("m_540E2FC8") else {
            return None;
        };
        let Some(Value::Array(nodes)) = data.get("m_nodes") else {
            return None;
        };
        if sels_val.is_empty() || sels_val.len() != children_val.len() {
            return None;
        }
        let mut sels = Vec::with_capacity(sels_val.len());
        for val in sels_val {
            let u = match val {
                Value::UInt(u) => *u as u32,
                Value::Int(i) => *i as u32,
                _ => return None,
            };
            sels.push(u);
        }
        if *sels.last()? != 0 {
            return None;
        }
        for &sel in &sels[..sels.len() - 1] {
            if (sel & 0x7FFF_FFFF) == 0 {
                return None;
            }
            keys.insert(sel);
        }
        let mut branches = Vec::with_capacity(sels.len());
        for (i, &sel) in sels.iter().enumerate() {
            let ci = match &children_val[i] {
                Value::UInt(u) => *u as usize,
                Value::Int(v) => usize::try_from(*v).ok()?,
                _ => return None,
            };
            if ci == 0 || ci >= nodes.len() {
                return None;
            }
            let sub = build_tree(
                asset,
                set,
                data,
                asset.resolve(&nodes[ci]),
                keys,
                reader,
                depth + 1,
            );
            branches.push((sel, sub));
        }
        return Some(AnimTree::Branches(branches));
    }
    None
}

fn select_branch<'a, T>(
    mut tree: &'a AnimTree<T>,
    category: u64,
    parents: &HashSet<u32>,
) -> Option<&'a T> {
    loop {
        match tree {
            AnimTree::Leaf(val) => return Some(val),
            AnimTree::Branches(branches) => {
                let mut choice = branches.last()?.1.as_ref();
                for (k, sub) in &branches[..branches.len() - 1] {
                    let idx = *k & 0x7FFF_FFFF;
                    if category == (CATEGORY_TYPE | u64::from(idx))
                        || ((*k & 0x8000_0000) == 0 && parents.contains(&idx))
                    {
                        choice = sub.as_ref();
                        break;
                    }
                }
                tree = choice?;
            }
        }
    }
}

fn evaluate_tree<T: Clone>(
    tree: &AnimTree<T>,
    keys: &HashSet<u32>,
    category_parents: &HashMap<u64, HashSet<u32>>,
) -> BTreeMap<String, T> {
    let mut cats = BTreeMap::new();
    match tree {
        AnimTree::Leaf(val) => {
            cats.insert(guid_hex(ANY_CATEGORY), val.clone());
        }
        AnimTree::Branches(_) => {
            let empty = HashSet::new();
            let mut cands: BTreeMap<u64, &HashSet<u32>> = BTreeMap::new();
            cands.insert(0, &empty);
            let strict = keys.iter().all(|k| (*k & 0x8000_0000) != 0);
            if strict {
                for &k in keys {
                    cands.insert(CATEGORY_TYPE | u64::from(k & 0x7FFF_FFFF), &empty);
                }
            } else {
                for (&cat_id, parents) in category_parents {
                    cands.insert(cat_id, parents);
                }
            }
            for (&cat_id, parents) in &cands {
                if let Some(v) = select_branch(tree, cat_id, parents) {
                    cats.insert(guid_hex(cat_id), v.clone());
                }
            }
            if strict && cats.len() == cands.len() {
                if let Some(def_val) = cats.get(&guid_hex(0)).cloned() {
                    cats.insert(guid_hex(ANY_CATEGORY), def_val);
                }
            }
        }
    }
    cats
}

fn derive_emotes_and_timings(install: &Install) -> Result<Vec<Output>> {
    let mut emote_aliases: BTreeMap<String, String> = BTreeMap::new();
    let mut emote_blend_trees: BTreeMap<String, String> = BTreeMap::new();
    let unlock_guids = install.guids(UNLOCK_TYPE);
    for (guid, result) in install.stu_all(&unlock_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(emote) = asset.instance(STU_UNLOCK_EMOTE) else {
            continue;
        };
        let alias = emote.guid("m_emote");
        if alias == 0 || guid_type(alias) != ANIM_ALIAS_TYPE {
            continue;
        }
        emote_aliases.insert(guid_hex(guid), guid_hex(alias));
        let blend = emote.guid("m_emoteBlendTreeSet");
        if blend != 0 && guid_type(blend) == BLEND_TREE_SET_TYPE {
            emote_blend_trees.insert(guid_hex(guid), guid_hex(blend));
        }
    }

    let mut category_parents: HashMap<u64, HashSet<u32>> = HashMap::new();
    let cat_guids = install.guids(ANIM_CATEGORY_TYPE);
    for (guid, result) in install.stu_all(&cat_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(cat) = asset.instance(STU_ANIM_CATEGORY) else {
            continue;
        };
        let set: HashSet<u32> = match cat.get("m_0E5A577A") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|v| match v {
                    Value::UInt(u) => Some(*u as u32),
                    Value::Int(i) => Some(*i as u32),
                    _ => None,
                })
                .collect(),
            _ => HashSet::new(),
        };
        category_parents.insert(guid, set);
    }

    let mut emote_durations: BTreeMap<String, BTreeMap<String, BTreeMap<String, f64>>> =
        BTreeMap::new();
    let mut emote_scalars: BTreeMap<String, BTreeMap<String, BTreeMap<String, ScalarTrack>>> =
        BTreeMap::new();

    let set_guids = install.guids(BLEND_TREE_SET_TYPE);
    for (guid, result) in install.stu_all(&set_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(set) = asset.instance(STU_ANIM_BLEND_TREE_SET) else {
            continue;
        };
        let Some(Value::Array(aliases)) = set.get("m_253EE7C8") else {
            continue;
        };
        let Some(Value::Array(items)) = set.get("m_blendTreeItems") else {
            continue;
        };
        if aliases.len() != items.len() {
            continue;
        }
        let mut dur_map: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
        let mut scl_map: BTreeMap<String, BTreeMap<String, ScalarTrack>> = BTreeMap::new();

        for (alias_val, item_val) in aliases.iter().zip(items.iter()) {
            let alias = match alias_val {
                Value::UInt(u) | Value::Guid(u) => *u,
                _ => continue,
            };
            if (alias >> 48) != 0x0C80 || (alias & 0xFFFF_FFFF) == 0 {
                continue;
            }
            let Some(item) = asset.resolve(item_val) else {
                continue;
            };
            let Some(gd) = item.get("m_gameData").and_then(|v| asset.resolve(v)) else {
                continue;
            };
            if gd.class != STU_ANIM_GAME_DATA {
                continue;
            }
            let first = first_anim_node(&asset, gd);

            let mut d_keys = HashSet::new();
            if let Some(d_tree) = build_tree(
                &asset,
                set,
                gd,
                first,
                &mut d_keys,
                &|a, _, d, n| primary_duration(a, d, n),
                0,
            ) {
                let cats = evaluate_tree(&d_tree, &d_keys, &category_parents);
                if !cats.is_empty() {
                    dur_map.insert(guid_hex(alias), cats);
                }
            }

            let mut s_keys = HashSet::new();
            if let Some(s_tree) = build_tree(
                &asset,
                set,
                gd,
                first,
                &mut s_keys,
                &|a, s, _, n| primary_scalar(a, s, n),
                0,
            ) {
                let cats = evaluate_tree(&s_tree, &s_keys, &category_parents);
                if !cats.is_empty() {
                    scl_map.insert(guid_hex(alias), cats);
                }
            }
        }

        if !dur_map.is_empty() {
            emote_durations.insert(guid_hex(guid), dur_map);
        }
        if !scl_map.is_empty() {
            emote_scalars.insert(guid_hex(guid), scl_map);
        }
    }

    let greeting_aliases = ["0x0C800000000002DE", "0x0C800000000001EE"];
    let mut greeting_durations: BTreeMap<String, BTreeMap<String, BTreeMap<String, f64>>> =
        BTreeMap::new();
    let entity_guids = install.guids(ENTITY_TYPE);
    for (guid, result) in install.stu_all(&entity_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(mc) = asset.instance(STU_MODEL_COMPONENT) else {
            continue;
        };
        let blend_set = mc.guid("m_animBlendTreeSet");
        if blend_set == 0 {
            continue;
        }
        let set_hex = guid_hex(blend_set);
        let Some(set_durs) = emote_durations.get(&set_hex) else {
            continue;
        };
        let mut g = BTreeMap::new();
        for ga in greeting_aliases {
            if let Some(cats) = set_durs.get(ga) {
                g.insert(ga.to_owned(), cats.clone());
            }
        }
        if !g.is_empty() {
            greeting_durations.insert(guid_hex(guid), g);
        }
    }

    Ok(vec![
        Output::json_compact(EMOTE_ALIASES, &emote_aliases),
        Output::json_compact(EMOTE_BLEND_TREES, &emote_blend_trees),
        Output::json_compact(EMOTE_DURATIONS, &emote_durations),
        Output::json_compact(EMOTE_SCALAR_TRACKS, &emote_scalars),
        Output::json_compact(GREETING_DURATIONS, &greeting_durations),
    ])
}

// ==================== 2. MULTI-CAPSULE ENGINE HURTBOXES ====================

#[derive(Clone, Copy)]
struct MoverDims {
    stand_h: f64,
    stand_r: f64,
    crouch_h: f64,
    crouch_r: f64,
}

#[derive(Clone)]
struct EngineCapsule {
    a: [f64; 3],
    b: [f64; 3],
    radius: f64,
    critical: bool,
}

struct LegacyCapsule {
    lower: f64,
    upper: f64,
    radius: f64,
    forward_offset: f64,
}

fn load_mover_dims(
    install: &Install,
    out: &Path,
    playable_bodies: &BTreeSet<u64>,
) -> HashMap<u64, MoverDims> {
    let mut movers = HashMap::new();
    let movers_path = out.join("data/game_movers_174.json");
    if let Ok(text) = fs::read_to_string(&movers_path) {
        if let Ok(doc) = serde_json::from_str::<JsonValue>(&text) {
            let root = doc.get("bodies").unwrap_or(&doc);
            if let Some(obj) = root.as_object() {
                for (key, val) in obj {
                    let Some(body_guid) = parse_hex_guid(key) else {
                        continue;
                    };
                    let sh = read_f64(val, "stand_height", "height", 1.75);
                    let sr = read_f64(val, "stand_radius", "radius", 0.50);
                    let ch = read_f64(val, "crouch_height", "crouched_height", sh * 0.64);
                    let cr = read_f64(val, "crouch_radius", "crouched_radius", sr);
                    if sh > 0.3 && sr > 0.1 {
                        movers.insert(
                            body_guid,
                            MoverDims {
                                stand_h: sh,
                                stand_r: sr,
                                crouch_h: ch.max(0.3),
                                crouch_r: cr.max(0.1),
                            },
                        );
                    }
                }
            }
        }
    }
    if !movers.is_empty() {
        return movers;
    }

    let f32_dec = |v: f32| -> f64 { format!("{v}").parse::<f64>().unwrap_or(f64::from(v)) };
    let mut targets: BTreeSet<u64> = playable_bodies.clone();
    targets.extend(PRACTICE_MOVER_BOT_BODIES);
    let target_list: Vec<u64> = targets.into_iter().collect();
    for (body_guid, result) in install.stu_all(&target_list) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(comp) = asset.instance(STU_CHARACTER_MOVER) else {
            continue;
        };
        let sh = f32_dec(comp.f32("m_1972C687").unwrap_or(1.75));
        let sr = f32_dec(comp.f32("m_7A70E3E3").unwrap_or(0.50));
        let ch = f32_dec(comp.f32("m_03E04168").unwrap_or((sh * 0.64) as f32));
        let cr = f32_dec(comp.f32("m_915FF368").unwrap_or(sr as f32));
        if sh > 0.3 && sr > 0.1 {
            movers.insert(
                body_guid,
                MoverDims {
                    stand_h: sh,
                    stand_r: sr,
                    crouch_h: ch.max(0.3),
                    crouch_r: cr.max(0.1),
                },
            );
        }
    }
    movers
}

fn find_blend_tree_set_guid(asset: &Asset, ent: &Object, mc: &Object) -> u64 {
    let direct = mc.guid("m_animBlendTreeSet");
    if direct != 0 && guid_type(direct) == BLEND_TREE_SET_TYPE {
        return direct;
    }
    let Some(Value::Map(entries)) = ent.get("m_componentMap") else {
        return direct;
    };
    let mut visited = HashSet::new();
    for &(_, idx_opt) in entries {
        let Some(idx) = idx_opt else {
            continue;
        };
        if !visited.insert(idx) {
            continue;
        }
        if let Some(comp) = asset.instances.get(idx).and_then(Option::as_ref) {
            let found = scan_for_blend_tree(asset, comp, 0, &mut visited);
            if found != 0 {
                return found;
            }
        }
    }
    direct
}

fn scan_for_blend_tree(
    asset: &Asset,
    obj: &Object,
    depth: usize,
    visited: &mut HashSet<usize>,
) -> u64 {
    if depth > 3 {
        return 0;
    }
    for (_, val) in &obj.fields {
        match val {
            Value::Guid(g) | Value::UInt(g) if *g != 0 && guid_type(*g) == BLEND_TREE_SET_TYPE => {
                return *g;
            }
            Value::Instance(idx) => {
                if visited.insert(*idx) {
                    if let Some(sub) = asset.instances.get(*idx).and_then(Option::as_ref) {
                        let found = scan_for_blend_tree(asset, sub, depth + 1, visited);
                        if found != 0 {
                            return found;
                        }
                    }
                }
            }
            Value::Object(sub) => {
                let found = scan_for_blend_tree(asset, sub, depth + 1, visited);
                if found != 0 {
                    return found;
                }
            }
            Value::Array(items) => {
                for item in items {
                    match item {
                        Value::Instance(idx) => {
                            if visited.insert(*idx) {
                                if let Some(sub) =
                                    asset.instances.get(*idx).and_then(Option::as_ref)
                                {
                                    let found = scan_for_blend_tree(asset, sub, depth + 1, visited);
                                    if found != 0 {
                                        return found;
                                    }
                                }
                            }
                        }
                        Value::Object(sub) => {
                            let found = scan_for_blend_tree(asset, sub, depth + 1, visited);
                            if found != 0 {
                                return found;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    0
}

fn find_idle_animation_guid(install: &Install, blend_tree_set_guid: u64) -> u64 {
    if blend_tree_set_guid == 0 {
        return 0;
    }
    let Ok(asset) = install.stu(blend_tree_set_guid) else {
        return 0;
    };
    let Some(set) = asset.instance(STU_ANIM_BLEND_TREE_SET) else {
        return 0;
    };
    let Some(Value::Array(items)) = set.get("m_blendTreeItems") else {
        return 0;
    };
    if items.is_empty() {
        return 0;
    }
    let root_alias = set.u64_or_guid("m_rootAnimAliasGUID");
    let mut root_item = None;
    if root_alias != 0 {
        if let Some(Value::Array(aliases)) = set.get("m_253EE7C8") {
            for (alias_val, item_val) in aliases.iter().zip(items.iter()) {
                if let Value::UInt(u) | Value::Guid(u) = alias_val {
                    if *u == root_alias {
                        root_item = asset.resolve(item_val);
                        break;
                    }
                }
            }
        }
    }
    let Some(root_item) = root_item.or_else(|| asset.resolve(&items[0])) else {
        return 0;
    };
    let Some(gd) = root_item.get("m_gameData").and_then(|v| asset.resolve(v)) else {
        return 0;
    };
    if gd.class != STU_ANIM_GAME_DATA {
        return 0;
    }
    let found = find_first_anim_guid(&asset, gd, first_anim_node(&asset, gd), 0);
    if found != 0 {
        return found;
    }
    if let Some(Value::Array(anim_datas)) = gd.get("m_animDatas") {
        for item in anim_datas {
            if let Some(ad) = asset.resolve(item) {
                let a = ad.u64_or_guid("m_584DEF6E");
                if a != 0 && guid_type(a) == ANIM_TYPE {
                    return a;
                }
                let b = ad.u64_or_guid("m_9FCB2C8A");
                if b != 0 && guid_type(b) == ANIM_TYPE {
                    return b;
                }
            }
        }
    }
    0
}

fn find_first_anim_guid(asset: &Asset, data: &Object, node: Option<&Object>, depth: usize) -> u64 {
    if depth >= 32 {
        return 0;
    }
    let Some(node) = node else {
        return 0;
    };
    if node.class == STU_LEAF_NODE {
        if let Some(Value::Array(anim_datas)) = data.get("m_animDatas") {
            if let Some(idx) = node.i64("m_9D16E038").and_then(|i| usize::try_from(i).ok()) {
                if let Some(ad) = anim_datas.get(idx).and_then(|v| asset.resolve(v)) {
                    let a = ad.u64_or_guid("m_584DEF6E");
                    if a != 0 && guid_type(a) == ANIM_TYPE {
                        return a;
                    }
                    let b = ad.u64_or_guid("m_9FCB2C8A");
                    if b != 0 && guid_type(b) == ANIM_TYPE {
                        return b;
                    }
                }
            }
        }
        return 0;
    }
    if node.class == STU_EMBED_NODE {
        if let Some(nested) = node.get("m_EB45D767").and_then(|v| asset.resolve(v)) {
            if nested.class == STU_ANIM_GAME_DATA {
                return find_first_anim_guid(
                    asset,
                    nested,
                    first_anim_node(asset, nested),
                    depth + 1,
                );
            }
        }
    }
    if node.class == STU_SWITCH_NODE {
        if let (Some(Value::Array(children)), Some(Value::Array(nodes))) =
            (node.get("m_540E2FC8"), data.get("m_nodes"))
        {
            if let Some(Value::UInt(ci)) = children.first() {
                let ci = *ci as usize;
                if ci < nodes.len() {
                    return find_first_anim_guid(asset, data, asset.resolve(&nodes[ci]), depth + 1);
                }
            }
        }
    }
    if node.class == STU_CATEGORY_NODE {
        if let (Some(Value::Array(children)), Some(Value::Array(nodes))) =
            (node.get("m_540E2FC8"), data.get("m_nodes"))
        {
            if let Some(Value::UInt(ci)) = children.last() {
                let ci = *ci as usize;
                if ci < nodes.len() {
                    return find_first_anim_guid(asset, data, asset.resolve(&nodes[ci]), depth + 1);
                }
            }
        }
    }

    let types = orpheus_stu::Types::get();
    for (hash, val) in &node.fields {
        if let Some(sub) = asset.resolve(val) {
            if sub.class == STU_ANIM_GAME_DATA {
                let found =
                    find_first_anim_guid(asset, sub, first_anim_node(asset, sub), depth + 1);
                if found != 0 {
                    return found;
                }
            }
        } else if let Some(field) = types.field(node.class, *hash) {
            if field.name == "m_540E2FC8" {
                if let (Value::Array(children), Some(Value::Array(nodes))) =
                    (val, data.get("m_nodes"))
                {
                    for child in children {
                        if let Value::UInt(ci) = child {
                            let ci = *ci as usize;
                            if ci > 0 && ci < nodes.len() {
                                let found = find_first_anim_guid(
                                    asset,
                                    data,
                                    asset.resolve(&nodes[ci]),
                                    depth + 1,
                                );
                                if found != 0 {
                                    return found;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    0
}

fn try_compute_idle_bone_world(
    install: &Install,
    blend_tree_set_guid: u64,
    skel: &Skeleton,
    bind_world: &[Mat4],
) -> Option<Vec<Mat4>> {
    let anim_guid = find_idle_animation_guid(install, blend_tree_set_guid);
    if anim_guid == 0 {
        return None;
    }
    let bytes = install.game().read(anim_guid).ok()?;
    let tracks = parse_animation_first_frames(&bytes)?;
    let count = skel.bones_abs;
    let mut world = vec![Mat4::IDENTITY; count];
    let mut computed = vec![false; count];

    fn resolve(
        i: usize,
        guard: usize,
        skel: &Skeleton,
        bind_world: &[Mat4],
        tracks: &HashMap<u32, crate::model::BoneFirstFrame>,
        world: &mut [Mat4],
        computed: &mut [bool],
    ) -> Mat4 {
        if computed[i] {
            return world[i];
        }
        let count = skel.bones_abs;
        if guard > count {
            world[i] = bind_world[i];
            computed[i] = true;
            return world[i];
        }
        let p = skel.hierarchy.get(i).copied().unwrap_or(-1);
        let parent_idx = if p >= 0 && (p as usize) < count {
            Some(p as usize)
        } else {
            None
        };
        let bind_local = match parent_idx {
            Some(pi) => bind_world[i].mul(&bind_world[pi].invert().unwrap_or(Mat4::IDENTITY)),
            None => bind_world[i],
        };
        let (mut s, mut q, mut t) = bind_local.decompose().unwrap_or((
            [1.0, 1.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            [bind_local.0[12], bind_local.0[13], bind_local.0[14]],
        ));
        if let Some(&bone_id) = skel.ids.get(i) {
            if let Some(ba) = tracks.get(&bone_id) {
                if let Some(pos) = ba.position {
                    if pos.iter().all(|v| v.is_finite()) {
                        t = pos;
                    }
                }
                if let Some(mut rot) = ba.rotation {
                    if rot.iter().all(|v| v.is_finite()) {
                        let len_sq =
                            rot[0] * rot[0] + rot[1] * rot[1] + rot[2] * rot[2] + rot[3] * rot[3];
                        if len_sq > 1e-6 {
                            let inv = 1.0 / len_sq.sqrt();
                            rot = [rot[0] * inv, rot[1] * inv, rot[2] * inv, rot[3] * inv];
                        }
                        q = rot;
                    }
                }
                if let Some(sc) = ba.scale {
                    if sc.iter().all(|v| v.is_finite() && *v > 0.01) {
                        s = sc;
                    }
                }
            }
        }
        let local = Mat4::scaling(s)
            .mul(&Mat4::rotation_quat(q))
            .mul(&Mat4::translation(t));
        world[i] = match parent_idx {
            Some(pi) => {
                let pw = resolve(pi, guard + 1, skel, bind_world, tracks, world, computed);
                local.mul(&pw)
            }
            None => local,
        };
        computed[i] = true;
        world[i]
    }

    for i in 0..count {
        resolve(i, 0, skel, bind_world, &tracks, &mut world, &mut computed);
    }
    Some(world)
}

fn valid_vec(v: [f32; 3]) -> bool {
    v[0].is_finite()
        && v[1].is_finite()
        && v[2].is_finite()
        && v[0].abs() < 5.0
        && v[1] > -0.5
        && v[1] < 5.0
        && v[2].abs() < 5.0
}

mod details;
pub use details::derive_wheel_assets;
use details::*;
