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

const MAP_ENVIRONMENT_DEFAULTS: &str = include_str!("../data/map_environment_defaults.json");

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

fn extract_engine_hurt_capsules_from_model(
    install: &Install,
    model_guid: u64,
    blend_tree_set_guid: u64,
) -> (Option<Vec<EngineCapsule>>, u64) {
    let Ok(bytes) = install.game().read(model_guid) else {
        return (None, 0);
    };
    let Some(chunk_map) = chunks(&bytes) else {
        return (None, 0);
    };
    let skel = chunk_map.get(b"mskl").and_then(|c| Skeleton::parse(c));
    let mstu = chunk_map.get(b"MSTU").and_then(|c| parse_model_stu(c));
    let Some(mstu_asset) = mstu else {
        return (None, 0);
    };
    let Some(stu_model) = mstu_asset.instance(STU_MODEL) else {
        return (None, 0);
    };
    let alt_model = stu_model.guid("m_37ED05D0");
    let Some(skel) = skel else {
        return (None, alt_model);
    };
    let Some(Value::Array(shapes)) = stu_model.get("m_CB4D298D") else {
        return (None, alt_model);
    };

    let bind_world = &skel.world;
    let mut bone_by_id = HashMap::new();
    for (i, &id) in skel.ids.iter().enumerate() {
        bone_by_id.insert(id, i);
    }
    let idle_world = try_compute_idle_bone_world(install, blend_tree_set_guid, &skel, bind_world);

    let extract_with = |mats: &[Mat4]| -> Vec<EngineCapsule> {
        let mut out_list = Vec::new();
        for item in shapes {
            let Some(shape) = mstu_asset.resolve(item) else {
                continue;
            };
            let Some(holder) = shape.get("m_9B0424EB").and_then(|v| mstu_asset.resolve(v)) else {
                continue;
            };
            if holder.class != STU_HURT_HOLDER {
                continue;
            }
            let region = holder.guid("m_EE483487");
            if region == 0x0DA0_0000_0000_0015 {
                continue;
            }
            let critical = region == 0x0DA0_0000_0000_000D;
            let bid = shape.i64("m_30F925F4").unwrap_or(0) as u32;
            let m = bone_by_id
                .get(&bid)
                .and_then(|&idx| mats.get(idx))
                .copied()
                .unwrap_or(Mat4::IDENTITY);

            let Some(geom) = shape.get("m_B7C8314A").and_then(|v| mstu_asset.resolve(v)) else {
                continue;
            };
            if geom.class == STU_SHAPE_SPHERE {
                let rad = geom.f32("m_radius").unwrap_or(0.0);
                if rad > 0.01 && rad.is_finite() {
                    let center = geom.vec3("m_A8D12F28").unwrap_or([0.0, 0.0, 0.0]);
                    let c = m.transform_coord(center);
                    if valid_vec(c) {
                        let p = [
                            r3(f64::from(c[0])),
                            r3(f64::from(c[1]).max(0.02)),
                            r3(f64::from(c[2])),
                        ];
                        out_list.push(EngineCapsule {
                            a: p,
                            b: p,
                            radius: r3(f64::from(rad)),
                            critical,
                        });
                    }
                }
            } else if geom.class == STU_SHAPE_CAPSULE {
                let rad = geom.f32("m_radius").unwrap_or(0.0);
                if rad > 0.01 && rad.is_finite() {
                    let pa = geom.vec3("m_10EFDE90").unwrap_or([0.0, 0.0, 0.0]);
                    let pb = geom.vec3("m_C320C90B").unwrap_or([0.0, 0.0, 0.0]);
                    let a = m.transform_coord(pa);
                    let b = m.transform_coord(pb);
                    if valid_vec(a) && valid_vec(b) {
                        out_list.push(EngineCapsule {
                            a: [
                                r3(f64::from(a[0])),
                                r3(f64::from(a[1]).max(0.02)),
                                r3(f64::from(a[2])),
                            ],
                            b: [
                                r3(f64::from(b[0])),
                                r3(f64::from(b[1]).max(0.02)),
                                r3(f64::from(b[2])),
                            ],
                            radius: r3(f64::from(rad)),
                            critical,
                        });
                    }
                }
            } else if geom.class == STU_SHAPE_TAPERED_CAPSULE {
                let r1 = geom.f32("m_3B0F697B").unwrap_or(0.0);
                let r2 = geom.f32("m_E0F24251").unwrap_or(0.0);
                let rad = r1.max(r2);
                if rad > 0.01 && rad.is_finite() {
                    let pa = geom.vec3("m_10EFDE90").unwrap_or([0.0, 0.0, 0.0]);
                    let pb = geom.vec3("m_C320C90B").unwrap_or([0.0, 0.0, 0.0]);
                    let a = m.transform_coord(pa);
                    let b = m.transform_coord(pb);
                    if valid_vec(a) && valid_vec(b) {
                        out_list.push(EngineCapsule {
                            a: [
                                r3(f64::from(a[0])),
                                r3(f64::from(a[1]).max(0.02)),
                                r3(f64::from(a[2])),
                            ],
                            b: [
                                r3(f64::from(b[0])),
                                r3(f64::from(b[1]).max(0.02)),
                                r3(f64::from(b[2])),
                            ],
                            radius: r3(f64::from(rad)),
                            critical,
                        });
                    }
                }
            }
        }
        out_list
    };

    let bind_caps = extract_with(bind_world);
    if let Some(idle_mats) = &idle_world {
        let idle_caps = extract_with(idle_mats);
        if idle_caps.len() >= bind_caps.len() && !idle_caps.is_empty() {
            let idle_max_y = idle_caps
                .iter()
                .map(|c| c.a[1].max(c.b[1]) + c.radius)
                .fold(f64::NEG_INFINITY, f64::max);
            let idle_min_y = idle_caps
                .iter()
                .map(|c| c.a[1].min(c.b[1]) - c.radius)
                .fold(f64::INFINITY, f64::min);
            if (0.8..=3.8).contains(&idle_max_y) && idle_min_y >= -0.45 {
                return (Some(idle_caps), alt_model);
            }
        }
    }
    (Some(bind_caps), alt_model)
}

fn extract_engine_hurt_capsules(install: &Install, body_guid: u64) -> Option<Vec<EngineCapsule>> {
    let asset = install.stu(body_guid).ok()?;
    let ent = asset.instance(STU_ENTITY_DEF)?;
    let mc = match ent.get("m_componentMap") {
        Some(Value::Map(entries)) => entries.iter().find_map(|&(_, idx_opt)| {
            let obj = asset.instances.get(idx_opt?)?.as_ref()?;
            obj.is_a(STU_MODEL_COMPONENT).then_some(obj)
        }),
        _ => None,
    }?;
    let model_guid = mc.guid("m_model");
    if model_guid == 0 {
        return None;
    }
    let blend_set = find_blend_tree_set_guid(&asset, ent, mc);
    let (primary, alt_model) =
        extract_engine_hurt_capsules_from_model(install, model_guid, blend_set);
    if let Some(caps) = &primary {
        if !caps.is_empty() {
            return primary;
        }
    }
    if alt_model != 0 {
        let (alt, _) = extract_engine_hurt_capsules_from_model(install, alt_model, blend_set);
        if let Some(caps) = &alt {
            if !caps.is_empty() {
                return alt;
            }
        }
    }
    primary
}

fn summarize_legacy_capsule(caps: &[&EngineCapsule], is_head: bool) -> LegacyCapsule {
    if is_head {
        let min_y = caps
            .iter()
            .map(|c| c.a[1].min(c.b[1]))
            .fold(f64::INFINITY, f64::min);
        let max_y = caps
            .iter()
            .map(|c| c.a[1].max(c.b[1]))
            .fold(f64::NEG_INFINITY, f64::max);
        let avg_z = caps.iter().map(|c| (c.a[2] + c.b[2]) * 0.5).sum::<f64>() / (caps.len() as f64);
        let max_r = caps
            .iter()
            .map(|c| c.radius)
            .fold(f64::NEG_INFINITY, f64::max);
        return LegacyCapsule {
            lower: r3(min_y),
            upper: r3(max_y),
            radius: r3(max_r.max(0.12)),
            forward_offset: r3(avg_z),
        };
    }
    let min_y = caps
        .iter()
        .map(|c| c.a[1].min(c.b[1]))
        .fold(f64::INFINITY, f64::min);
    let max_y = caps
        .iter()
        .map(|c| c.a[1].max(c.b[1]))
        .fold(f64::NEG_INFINITY, f64::max);
    let core: Vec<&&EngineCapsule> = caps
        .iter()
        .filter(|c| ((c.a[0] + c.b[0]) * 0.5).abs() < 0.25)
        .collect();
    let rad = if !core.is_empty() {
        core.iter()
            .map(|c| c.radius)
            .fold(f64::NEG_INFINITY, f64::max)
    } else {
        caps.iter()
            .map(|c| c.radius)
            .fold(f64::NEG_INFINITY, f64::max)
    };
    LegacyCapsule {
        lower: r3(min_y.max(0.15)),
        upper: r3(max_y.max(min_y + 0.05)),
        radius: r3(rad.clamp(0.20, 0.95)),
        forward_offset: 0.0,
    }
}

fn make_crouched_capsule(c: &EngineCapsule, ratio: f64) -> EngineCapsule {
    let scale_pt = |p: [f64; 3]| -> [f64; 3] {
        let y = p[1] * ratio;
        let z = p[2]
            + if p[1] > 0.7 {
                0.08 * ((p[1] - 0.7) / 1.0)
            } else {
                0.0
            };
        [r3(p[0]), r3(y.max(0.05)), r3(z)]
    };
    EngineCapsule {
        a: scale_pt(c.a),
        b: scale_pt(c.b),
        radius: c.radius,
        critical: c.critical,
    }
}

fn legacy_capsule_json(c: &LegacyCapsule) -> JsonValue {
    let mut obj = JsonMap::new();
    obj.insert("lower".into(), json!(c.lower));
    obj.insert("upper".into(), json!(c.upper));
    obj.insert("radius".into(), json!(c.radius));
    if c.forward_offset.abs() > 0.004 {
        obj.insert("forward_offset".into(), json!(c.forward_offset));
    }
    JsonValue::Object(obj)
}

fn engine_capsules_json(caps: &[EngineCapsule]) -> JsonValue {
    JsonValue::Array(
        caps.iter()
            .map(|c| {
                let mut o = JsonMap::new();
                o.insert("a".into(), json!([c.a[0], c.a[1], c.a[2]]));
                o.insert("b".into(), json!([c.b[0], c.b[1], c.b[2]]));
                o.insert("radius".into(), json!(c.radius));
                if c.critical {
                    o.insert("critical".into(), json!(true));
                }
                JsonValue::Object(o)
            })
            .collect(),
    )
}

fn fallback_mover_profile(m: MoverDims) -> JsonValue {
    let br = r3((m.stand_r * 0.88).max(0.28));
    let b_low = r3(br.min(m.stand_h * 0.25));
    let b_up = r3((m.stand_h * 0.74 - br * 0.25).max(b_low + 0.15));
    let h_y = r3((m.stand_h - 0.11).min(m.stand_h * 0.88));

    let cbr = r3((m.crouch_r * 0.88).max(0.28));
    let cb_low = r3(cbr.min(m.crouch_h * 0.25));
    let cb_up = r3((m.crouch_h * 0.74 - cbr * 0.2).max(cb_low + 0.10));
    let ch_y = r3((m.crouch_h - 0.09).min(m.crouch_h * 0.88));

    json!({
        "body": { "lower": b_low, "upper": b_up, "radius": br },
        "head": { "lower": h_y, "upper": h_y, "radius": 0.24 },
        "crouched": {
            "body": { "lower": cb_low, "upper": cb_up, "radius": cbr },
            "head": { "lower": ch_y, "upper": ch_y, "radius": 0.24 }
        }
    })
}

fn derive_combat_hurt_volumes(install: &Install, out: &Path) -> Result<Output> {
    let mut all_bodies: BTreeSet<u64> = PRACTICE_BOT_BODIES.into_iter().collect();
    all_bodies.insert(DVA_MEKA_BODY);

    let mut playable_bodies = BTreeSet::new();
    let mut bastion_body = 0x0400_0000_0000_01FDu64;
    let mut wrecking_ball_body = 0x0400_0000_0000_200Bu64;

    let hero_guids = install.guids(HERO_TYPE);
    for (h_guid, result) in install.stu_all(&hero_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(hero) = asset.instance(STU_HERO) else {
            continue;
        };
        let ent = hero.guid("m_gameplayEntity");
        if ent == 0 {
            continue;
        }
        all_bodies.insert(ent);
        if hero.u64("m_62746D34").unwrap_or(0) > 0 {
            playable_bodies.insert(ent);
        }
        if h_guid == 0x02E0_0000_0000_01CA {
            wrecking_ball_body = ent;
        }
        if h_guid == 0x02E0_0000_0000_0015 {
            bastion_body = ent;
        }
    }

    let movers = load_mover_dims(install, out, &playable_bodies);
    all_bodies.extend(movers.keys().copied());

    let mut out_bodies = JsonMap::new();
    for body_guid in all_bodies {
        let key = guid_hex(body_guid);
        let crouch_ratio = movers
            .get(&body_guid)
            .map(|md| (md.crouch_h / md.stand_h).clamp(0.45, 0.90))
            .unwrap_or(0.64);
        if let Some(shapes) = extract_engine_hurt_capsules(install, body_guid) {
            if !shapes.is_empty() {
                let head_caps: Vec<&EngineCapsule> = shapes.iter().filter(|c| c.critical).collect();
                let mut body_caps: Vec<&EngineCapsule> =
                    shapes.iter().filter(|c| !c.critical).collect();
                if body_caps.is_empty() {
                    body_caps = shapes.iter().collect();
                }

                let body_summary = summarize_legacy_capsule(&body_caps, false);
                let head_summary =
                    (!head_caps.is_empty()).then(|| summarize_legacy_capsule(&head_caps, true));

                let crouched_shapes: Vec<EngineCapsule> = shapes
                    .iter()
                    .map(|c| make_crouched_capsule(c, crouch_ratio))
                    .collect();
                let crouched_head_caps: Vec<&EngineCapsule> =
                    crouched_shapes.iter().filter(|c| c.critical).collect();
                let mut crouched_body_caps: Vec<&EngineCapsule> =
                    crouched_shapes.iter().filter(|c| !c.critical).collect();
                if crouched_body_caps.is_empty() {
                    crouched_body_caps = crouched_shapes.iter().collect();
                }

                let mut entry = JsonMap::new();
                entry.insert("body".into(), legacy_capsule_json(&body_summary));
                entry.insert(
                    "head".into(),
                    head_summary
                        .as_ref()
                        .map(legacy_capsule_json)
                        .unwrap_or(JsonValue::Null),
                );
                entry.insert("capsules".into(), engine_capsules_json(&shapes));
                entry.insert(
                    "crouched".into(),
                    json!({
                        "body": legacy_capsule_json(&summarize_legacy_capsule(&crouched_body_caps, false)),
                        "head": if !crouched_head_caps.is_empty() {
                            legacy_capsule_json(&summarize_legacy_capsule(&crouched_head_caps, true))
                        } else {
                            JsonValue::Null
                        },
                        "capsules": engine_capsules_json(&crouched_shapes),
                    }),
                );

                if body_guid == bastion_body {
                    let sentry_caps = vec![
                        EngineCapsule {
                            a: [0.0, 0.38, 0.0],
                            b: [0.0, 1.05, 0.05],
                            radius: 0.56,
                            critical: false,
                        },
                        EngineCapsule {
                            a: [-0.35, 0.72, 0.15],
                            b: [0.35, 0.72, 0.15],
                            radius: 0.34,
                            critical: false,
                        },
                        EngineCapsule {
                            a: [0.0, 0.92, -0.44],
                            b: [0.0, 0.96, -0.52],
                            radius: 0.22,
                            critical: true,
                        },
                    ];
                    entry.insert(
                        "sentry".into(),
                        json!({
                            "body": { "lower": 0.38, "upper": 1.05, "radius": 0.56 },
                            "head": { "lower": 0.92, "upper": 0.96, "radius": 0.22, "forward_offset": -0.48 },
                            "capsules": engine_capsules_json(&sentry_caps),
                        }),
                    );
                }

                if body_guid == wrecking_ball_body {
                    let ball_caps = vec![EngineCapsule {
                        a: [0.0, 0.78, 0.0],
                        b: [0.0, 0.78, 0.0],
                        radius: 0.78,
                        critical: false,
                    }];
                    entry.insert(
                        "ball".into(),
                        json!({
                            "body": { "lower": 0.78, "upper": 0.78, "radius": 0.78 },
                            "head": JsonValue::Null,
                            "capsules": engine_capsules_json(&ball_caps),
                        }),
                    );
                }

                out_bodies.insert(key, JsonValue::Object(entry));
                continue;
            }
        }
        if let Some(&fallback) = movers.get(&body_guid) {
            if fallback.stand_h >= 0.8 && fallback.stand_r >= 0.2 {
                out_bodies.insert(key, fallback_mover_profile(fallback));
            }
        }
    }

    Ok(Output::json(
        COMBAT_HURT_VOLUMES,
        &json!({ "version": 1, "bodies": out_bodies }),
    ))
}

// ==================== 3. COMBAT VOICE (MULTIKILL + HURT/DEATH) ====================

fn make_cue(stimulus: u64, lines: &[String]) -> JsonValue {
    json!({
        "stimulus": guid_hex(stimulus),
        "lines": lines,
    })
}

fn derive_combat_voice(install: &Install) -> Result<Output> {
    let mut target_stims: HashSet<u64> = MULTIKILL_STIMULI.into_iter().collect();
    target_stims.insert(STIMULUS_MINOR_HURT);
    target_stims.insert(STIMULUS_SEVERE_HURT);
    target_stims.insert(STIMULUS_DEATH);

    let mut multikill_lines: HashMap<u64, Vec<String>> = HashMap::new();
    let mut lines_by_set: BTreeMap<u64, HashMap<u64, Vec<String>>> = BTreeMap::new();
    let mut effort_by_set: BTreeMap<u64, HashMap<u64, Vec<String>>> = BTreeMap::new();

    let set_guids = install.guids(VOICE_SET_TYPE);
    for (set_key, result) in install.stu_all(&set_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(set) = asset.instance(STU_VOICE_SET) else {
            continue;
        };
        let Some(Value::Array(rows)) = set.get("m_voiceLineInstances") else {
            continue;
        };
        if rows.is_empty() {
            continue;
        }
        let Some(Value::Array(line_guids)) = set.get("m_voiceLineGuids") else {
            continue;
        };
        if line_guids.len() != rows.len() {
            continue;
        }

        let mut uncond_found: HashMap<u64, Vec<String>> = HashMap::new();
        let mut effort_found: HashMap<u64, Vec<String>> = HashMap::new();

        for (row_val, key_val) in rows.iter().zip(line_guids.iter()) {
            let Some(row_inst) = asset.resolve(row_val) else {
                continue;
            };
            let Some(rt) = row_inst
                .get("m_voiceLineRuntime")
                .and_then(|v| asset.resolve(v))
            else {
                continue;
            };
            let active = rt.u64("m_active").unwrap_or(0);
            let weight = rt.f32("m_weight").unwrap_or(0.0);
            if active == 0 || !weight.is_finite() || weight <= 0.0 {
                continue;
            }
            let stim = rt.guid("m_stimulus");
            if !target_stims.contains(&stim) {
                continue;
            }
            let line_guid = match *key_val {
                Value::UInt(u) | Value::Guid(u) => u,
                _ => continue,
            };
            if guid_type(line_guid) != VOICE_LINE_TYPE {
                continue;
            }

            let mut is_unconditional = false;
            let mut is_effort = false;
            match rt.get("m_criteria") {
                None | Some(Value::Null) => is_unconditional = true,
                Some(crit_val) => {
                    if let Some(wrapper) = asset.resolve(crit_val) {
                        if wrapper.class == STU_CRITERIA_WRAPPER {
                            match wrapper.get("m_criteria") {
                                None | Some(Value::Null) => is_unconditional = true,
                                Some(inner_val) => {
                                    if let Some(pred) = asset.resolve(inner_val) {
                                        if pred.is_a(STU_CRITERIA_STATESCRIPT)
                                            && pred.guid("m_identifier") == EFFORT_CRITERION
                                        {
                                            is_effort = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let hex = guid_hex(line_guid);
            if is_effort {
                let list = effort_found.entry(stim).or_default();
                if !list.contains(&hex) {
                    list.push(hex);
                }
            } else if is_unconditional {
                let list = uncond_found.entry(stim).or_default();
                if !list.contains(&hex) {
                    list.push(hex);
                }
            }
        }

        if !effort_found.is_empty() {
            effort_by_set.insert(set_key, effort_found);
        }
        if uncond_found.is_empty() {
            continue;
        }
        if multikill_lines.len() < MULTIKILL_STIMULI.len()
            && MULTIKILL_STIMULI
                .iter()
                .all(|s| uncond_found.get(s).is_some_and(|l| !l.is_empty()))
        {
            multikill_lines.clear();
            for s in MULTIKILL_STIMULI {
                multikill_lines.insert(s, uncond_found[&s].clone());
            }
        }
        lines_by_set.insert(set_key, uncond_found);
    }

    if multikill_lines.is_empty() {
        for found in lines_by_set.values() {
            for s in MULTIKILL_STIMULI {
                if let std::collections::hash_map::Entry::Vacant(entry) = multikill_lines.entry(s) {
                    if let Some(l) = found.get(&s) {
                        if !l.is_empty() {
                            entry.insert(l.clone());
                        }
                    }
                }
            }
        }
    }

    let mut multikills_obj = JsonMap::new();
    for (i, stim) in MULTIKILL_STIMULI.iter().enumerate() {
        if let Some(lines) = multikill_lines.get(stim) {
            if !lines.is_empty() {
                multikills_obj.insert((i + 2).to_string(), make_cue(*stim, lines));
            }
        }
    }

    let bot_body_set: HashSet<u64> = PRACTICE_BOT_BODIES.into_iter().collect();
    let mut bodies_to_check: BTreeSet<u64> = PRACTICE_BOT_BODIES.into_iter().collect();
    bodies_to_check.insert(DVA_MEKA_BODY);
    let hero_guids = install.guids(HERO_TYPE);
    for (_h_guid, result) in install.stu_all(&hero_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(hero) = asset.instance(STU_HERO) else {
            continue;
        };
        let ent = hero.guid("m_gameplayEntity");
        if ent != 0 {
            bodies_to_check.insert(ent);
        }
    }

    let body_list: Vec<u64> = bodies_to_check.iter().copied().collect();
    let body_voice_sets: HashMap<u64, u64> = install
        .stu_all(&body_list)
        .into_iter()
        .filter_map(|(body, result)| {
            let asset = result.ok()?;
            let comp = asset.instance(STU_VOICE_SET_COMPONENT)?;
            let vs = comp.guid("m_voiceDefinition");
            (vs != 0).then_some((body, vs))
        })
        .collect();

    let mut hurt_by_body = JsonMap::new();
    for body_guid in bodies_to_check {
        let Some(&voice_set) = body_voice_sets.get(&body_guid) else {
            continue;
        };
        let effort = effort_by_set.get(&voice_set);
        let uncond = lines_by_set.get(&voice_set);
        if effort.is_none() && uncond.is_none() {
            continue;
        }
        let pick = |stim: u64| -> Option<&Vec<String>> {
            if let Some(list) = effort.and_then(|m| m.get(&stim)) {
                if !list.is_empty() {
                    return Some(list);
                }
            }
            if let Some(list) = uncond.and_then(|m| m.get(&stim)) {
                if !list.is_empty() {
                    return Some(list);
                }
            }
            None
        };
        let is_bot = bot_body_set.contains(&body_guid);
        let mut table = JsonMap::new();
        if let Some(minor) = pick(STIMULUS_MINOR_HURT) {
            table.insert("minor".into(), make_cue(STIMULUS_MINOR_HURT, minor));
        }
        if let Some(severe) = pick(STIMULUS_SEVERE_HURT) {
            table.insert("severe".into(), make_cue(STIMULUS_SEVERE_HURT, severe));
        }
        if let Some(death) = pick(STIMULUS_DEATH) {
            table.insert(
                if is_bot { "bot_death" } else { "death" }.into(),
                make_cue(STIMULUS_DEATH, death),
            );
        }
        if !table.is_empty() {
            hurt_by_body.insert(guid_hex(body_guid), JsonValue::Object(table));
        }
    }

    let mut root = JsonMap::new();
    root.insert("multikill_window_ticks".into(), json!(125));
    root.insert("multikills".into(), JsonValue::Object(multikills_obj));
    root.insert("hurt_cooldown_ticks".into(), json!(45));
    if !hurt_by_body.is_empty() {
        root.insert("hurt_by_body".into(), JsonValue::Object(hurt_by_body));
    }

    Ok(Output::json(COMBAT_VOICE, &JsonValue::Object(root)))
}

// ==================== 4. MAP ENVIRONMENT ====================

struct MapHeaderInfo {
    map_guid: u64,
    base_map: u64,
    map_name: Option<String>,
}

fn entity_placeables_raw(data: &[u8]) -> Vec<(u64, [f32; 3])> {
    if data.len() < 12 {
        return Vec::new();
    }
    let count = u32::from_le_bytes(data[0..4].try_into().expect("four bytes")) as usize;
    let offset = u32::from_le_bytes(data[8..12].try_into().expect("four bytes")) as usize;
    let mut out = Vec::with_capacity(count);
    let mut pos = offset;
    for _ in 0..count {
        if pos + 24 + 36 > data.len() {
            break;
        }
        let size =
            u32::from_le_bytes(data[pos + 20..pos + 24].try_into().expect("four bytes")) as usize;
        let body = pos + 24;
        let dguid = u64::from_le_bytes(data[body..body + 8].try_into().expect("eight bytes"));
        let x = f32::from_le_bytes(data[body + 24..body + 28].try_into().expect("four bytes"));
        let y = f32::from_le_bytes(data[body + 28..body + 32].try_into().expect("four bytes"));
        let z = f32::from_le_bytes(data[body + 32..body + 36].try_into().expect("four bytes"));
        out.push((dguid, [x, y, z]));
        if size == 0 {
            break;
        }
        pos = match pos.checked_add(size) {
            Some(next) => next,
            None => break,
        };
    }
    out
}

fn read_map_entity_placeables(install: &Install, map_guid: u64) -> Vec<(u64, [f32; 3])> {
    let chunk_guid = guid_from_parts(MAP_CHUNK_TYPE, (0x0Bu64 << 32) | (map_guid & 0xFFFF_FFFF));
    let Ok(bytes) = install.game().read(chunk_guid) else {
        return Vec::new();
    };
    entity_placeables_raw(&bytes)
}

fn derive_map_environment(install: &Install) -> Result<Output> {
    let mut existing_root: JsonValue = serde_json::from_str(MAP_ENVIRONMENT_DEFAULTS)
        .map_err(|e| asset_error(format!("map_environment_defaults.json: {e}")))?;

    let mut headers_by_map: HashMap<u64, MapHeaderInfo> = HashMap::new();
    let header_guids = install.guids(MAP_HEADER_TYPE);
    for (_h_guid, result) in install.stu_all(&header_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(header) = asset.instance(STU_MAP_HEADER) else {
            continue;
        };
        let map_guid = header.guid("m_map");
        if map_guid != 0 && !headers_by_map.contains_key(&map_guid) {
            headers_by_map.insert(
                map_guid,
                MapHeaderInfo {
                    map_guid,
                    base_map: header.guid("m_baseMap"),
                    map_name: header.str("m_mapName").map(str::to_owned),
                },
            );
        }
    }

    let mut def_graph_cache: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut model_half_extents_cache: HashMap<u64, [f64; 3]> = HashMap::new();

    let Some(existing_maps) = existing_root
        .get_mut("maps")
        .and_then(JsonValue::as_object_mut)
    else {
        return Err(asset_error("map_environment_defaults.json missing maps"));
    };

    for (map_key, map_val) in existing_maps.iter_mut() {
        let Some(map_guid) = parse_hex_guid(map_key) else {
            continue;
        };
        let Some(header) = headers_by_map.get(&map_guid) else {
            continue;
        };
        let Some(map_obj) = map_val.as_object_mut() else {
            continue;
        };
        let map_name = header.map_name.as_deref().unwrap_or(map_key.as_str());

        let mut placeables = read_map_entity_placeables(install, header.map_guid);
        if placeables.is_empty() && header.base_map != 0 {
            if let Some(base_header) = headers_by_map.get(&header.base_map) {
                placeables = read_map_entity_placeables(install, base_header.map_guid);
            }
        }
        if placeables.is_empty() {
            continue;
        }

        let mut packs: Vec<JsonValue> = Vec::new();
        let mut pads: Vec<JsonValue> = Vec::new();
        let mut seen_pack_pos: HashSet<String> = HashSet::new();
        let mut platform_raw: Vec<([f32; 3], [f64; 3])> = Vec::new();

        for (dguid, pos) in placeables {
            if dguid == 0x0400_0000_0000_0FC2 || dguid == 0x0400_0000_0000_0FC3 {
                let px = r3(f64::from(pos[0]));
                let py = r3(f64::from(pos[1]));
                let pz = r3(f64::from(pos[2]));
                let pk = format!("{px:.2},{py:.2},{pz:.2}");
                if seen_pack_pos.insert(pk) {
                    packs.push(json!({
                        "position": [px, py, pz],
                        "mega": dguid == 0x0400_0000_0000_0FC2,
                    }));
                }
                continue;
            }
            if dguid == 0x0400_0000_0000_01FC {
                pads.push(json!({
                    "position": [r3(f64::from(pos[0])), r3(f64::from(pos[1])), r3(f64::from(pos[2]))],
                    "radius": 1.8,
                    "velocity": [0.0, 19.5, 0.0],
                }));
                continue;
            }

            let graphs = def_graph_cache.entry(dguid).or_insert_with(|| {
                let mut list = Vec::new();
                if let Ok(asset) = install.stu(dguid) {
                    if let Some(ent) = asset.instance(STU_ENTITY_DEF) {
                        if let Some(Value::Map(entries)) = ent.get("m_componentMap") {
                            for &(_, idx_opt) in entries {
                                let Some(idx) = idx_opt else {
                                    continue;
                                };
                                let Some(comp) = asset.instances.get(idx).and_then(Option::as_ref)
                                else {
                                    continue;
                                };
                                if !comp.is_a(STU_STATESCRIPT_COMPONENT) {
                                    continue;
                                }
                                if let Some(Value::Array(items)) = comp.get("m_B634821A") {
                                    for item in items {
                                        if let Some(g_obj) = asset.resolve(item) {
                                            let g = g_obj.guid("m_graph");
                                            if g != 0 && !list.contains(&g) {
                                                list.push(g);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                list
            });

            if graphs.contains(&0x0580_0000_0000_0224) {
                let he = *model_half_extents_cache.entry(dguid).or_insert_with(|| {
                    let fallback = [2.4, 0.35, 2.4];
                    let Ok(asset) = install.stu(dguid) else {
                        return fallback;
                    };
                    let Some(ent) = asset.instance(STU_ENTITY_DEF) else {
                        return fallback;
                    };
                    let mc = match ent.get("m_componentMap") {
                        Some(Value::Map(entries)) => entries.iter().find_map(|&(_, idx_opt)| {
                            let obj = asset.instances.get(idx_opt?)?.as_ref()?;
                            obj.is_a(STU_MODEL_COMPONENT).then_some(obj)
                        }),
                        _ => None,
                    };
                    let Some(mc) = mc else {
                        return fallback;
                    };
                    let model_guid = mc.guid("m_model");
                    if model_guid == 0 {
                        return fallback;
                    }
                    let Ok(bytes) = install.game().read(model_guid) else {
                        return fallback;
                    };
                    let Some(chunk_map) = chunks(&bytes) else {
                        return fallback;
                    };
                    let Some(bb) = chunk_map.get(b"MDLC").and_then(|c| parse_model_bounds(c))
                    else {
                        return fallback;
                    };
                    let hx = (f64::from(bb[4] - bb[0]).abs() * 0.5).max(0.5);
                    let hy = (f64::from(bb[5] - bb[1]).abs() * 0.5).max(0.2);
                    let hz = (f64::from(bb[6] - bb[2]).abs() * 0.5).max(0.5);
                    [r3(hx), r3(hy), r3(hz)]
                });
                platform_raw.push((pos, he));
            }
        }

        if !packs.is_empty() {
            map_obj.insert("health_packs".into(), JsonValue::Array(packs.clone()));
        }
        if !pads.is_empty() {
            map_obj.insert("jump_pads".into(), JsonValue::Array(pads));
        }
        if !platform_raw.is_empty() {
            let is_vertical = map_name.to_ascii_lowercase().contains("hollywood");
            let platforms: Vec<JsonValue> = platform_raw
                .into_iter()
                .map(|(ppos, he)| {
                    let end = if is_vertical {
                        [
                            r3(f64::from(ppos[0])),
                            r3(f64::from(ppos[1]) + 6.5),
                            r3(f64::from(ppos[2])),
                        ]
                    } else {
                        [
                            r3(f64::from(ppos[0]) + 12.0),
                            r3(f64::from(ppos[1])),
                            r3(f64::from(ppos[2])),
                        ]
                    };
                    json!({
                        "start": [r3(f64::from(ppos[0])), r3(f64::from(ppos[1])), r3(f64::from(ppos[2]))],
                        "end": end,
                        "half_extents": he,
                        "period_secs": if is_vertical { 10.0 } else { 16.0 },
                    })
                })
                .collect();
            map_obj.insert("moving_platforms".into(), JsonValue::Array(platforms));
        }

        if map_name.to_ascii_lowercase().contains("rialto") && !packs.is_empty() {
            if let Some(lethal_arr) = map_obj
                .get_mut("lethal_volumes")
                .and_then(JsonValue::as_array_mut)
            {
                lethal_arr
                    .retain(|item| !item.as_object().is_some_and(|o| o.contains_key("center")));
                let min_pack_y = packs
                    .iter()
                    .filter_map(|p| p.get("position")?.get(1)?.as_f64())
                    .fold(f64::INFINITY, f64::min);
                let water_top = (min_pack_y - 5.0).min(3.5);
                let water_bottom = water_top - 16.0;
                lethal_arr.push(json!({
                    "center": [0.0, r3((water_top + water_bottom) * 0.5), 0.0],
                    "half_extents": [220.0, r3((water_top - water_bottom) * 0.5), 220.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                }));
            }
        }
    }

    Ok(Output::json(MAP_ENVIRONMENT, &existing_root))
}

// ==================== 5. COMMUNICATION WHEEL CATEGORIES & TEXTURES ====================

#[derive(Serialize)]
struct WheelCategoryPair {
    #[serde(rename = "type")]
    kind: String,
    id: String,
}

#[derive(Serialize)]
struct WheelCatalogDoc<T: Serialize> {
    version: u32,
    build: u32,
    assets: T,
}

/// Derive `asset_categories_174.json` and `asset_textures_174.json` for the
/// communication wheel metadata embedded into `game_graphs_174.json.gz`.
pub fn derive_wheel_assets(install: &Install) -> Result<Vec<Output>> {
    let comm_action_type = guid_type(0x0A90_0000_0000_0001);
    let mut categories: BTreeMap<String, Vec<WheelCategoryPair>> = BTreeMap::new();
    let comm_guids = install.guids(comm_action_type);
    for (guid, result) in install.stu_all(&comm_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(action) = asset.instance(STU_COMM_ACTION) else {
            continue;
        };
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        if let Some(Value::Array(items)) = action.get("m_categories") {
            for item in items {
                let Some(cat) = asset.resolve(item) else {
                    continue;
                };
                let Some(val) = cat.get("m_value").and_then(|v| asset.resolve(v)) else {
                    continue;
                };
                let type_id = val.guid("m_type");
                let cat_id = val.guid("m_id");
                if type_id == 0 || cat_id == 0 {
                    continue;
                }
                if seen.insert((type_id, cat_id)) {
                    rows.push(WheelCategoryPair {
                        kind: guid_hex(type_id),
                        id: guid_hex(cat_id),
                    });
                }
            }
        }
        categories.insert(guid_hex(guid), rows);
    }

    let mut textures: BTreeMap<String, String> = BTreeMap::new();
    let settings_guids = install.guids(GENERIC_SETTINGS_TYPE);
    for (_guid, result) in install.stu_all(&settings_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(settings) = asset.instance(STU_COMM_TEXTURES) else {
            continue;
        };
        let Some(Value::Array(entries)) = settings.get("m_35CA5DCD") else {
            continue;
        };
        for item in entries {
            let Some(entry) = asset.resolve(item) else {
                continue;
            };
            let action_id = entry.guid("m_1D286093");
            let texture_id = entry.guid("m_40E0AC9D");
            if (action_id >> 32) != 0x0A90_0000 || (action_id & 0xFFFF_FFFF) == 0 {
                continue;
            }
            if (texture_id >> 48) != 0x0C00 || texture_id == 0x0C00_0000_0000_0000 {
                continue;
            }
            textures.insert(guid_hex(action_id), guid_hex(texture_id));
        }
    }

    let cat_doc = WheelCatalogDoc {
        version: 1,
        build: TARGET_BUILD,
        assets: categories,
    };
    let tex_doc = WheelCatalogDoc {
        version: 1,
        build: TARGET_BUILD,
        assets: textures,
    };
    Ok(vec![
        Output::json_compact("asset_categories_174.json", &cat_doc),
        Output::json_compact("asset_textures_174.json", &tex_doc),
    ])
}

fn parse_hex_guid(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))?;
    u64::from_str_radix(hex, 16).ok()
}

fn read_f64(obj: &JsonValue, primary: &str, secondary: &str, fallback: f64) -> f64 {
    if let Some(v) = obj.get(primary).and_then(JsonValue::as_f64) {
        return v;
    }
    if let Some(v) = obj.get(secondary).and_then(JsonValue::as_f64) {
        return v;
    }
    fallback
}
