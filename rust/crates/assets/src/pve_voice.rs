//! Pure-Rust derivation of `data/pve_voice_174.json` from 104319 CASC voice sets
//! (`0x05F`), hero voice-set overrides, and `enUS` 48 kHz `.wem` sample counts.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

use orpheus_stu::{Asset, Object, Value};
use serde::Serialize;

use crate::{
    Install, Output, Result, asset_error, guid_hex, guid_type,
    voice::{read_wem_samples_48k, value_as_u64},
};

pub const PVE_VOICE: &str = "data/pve_voice_174.json";

const HERO_TYPE: u16 = 0x075;
const VOICE_SET_TYPE: u16 = 0x05F;
const VOICE_LINE_TYPE: u16 = 0x06F;
const STIMULUS_TYPE: u16 = 0x078;

const STU_HERO: u32 = 0x7C34_57DC;
const STU_VOICE_SET_COMPONENT: u32 = 0x8745_618A;
const STU_VOICE_SET: u32 = 0xB466_CBBD;

const ENCOUNTER_VOICE_SET: u64 = 0x07A0_0000_0000_013B;
const STIMULUS_BASE: u64 = 0x0EE0_0000_0000_0000;
const BOSS_INTRO_STIMULUS: u64 = STIMULUS_BASE | 0x06BD;
const VICTORY_STIMULUS: u64 = STIMULUS_BASE | 0x0CB7;

const NARRATION_STIMULI: [u16; 10] = [
    0x06B5, 0x06B6, 0x06B7, 0x06C4, 0x08E1, 0x06D6, 0x06DA, 0x06DD, 0x06E0, 0x08E4,
];
const DEFEAT_STIMULI: [u16; 10] = [
    0x06D9, 0x06DC, 0x06DF, 0x08E3, 0x08E9, 0x091B, 0x091D, 0x091E, 0x0921, 0x0923,
];
const GATE_STIMULI: [u16; 3] = [0x06C7, 0x06B8, 0x06B9];
const BARRIER_SPECS: [(u64, u64, u16, bool); 2] = [
    (0x02E0_0000_0000_0016, STIMULUS_BASE | 0x0A5A, 65, true),
    (0x02E0_0000_0000_0016, STIMULUS_BASE | 0x0A5B, 66, false),
];
const BOSS_SKINS: [(u64, u64); 5] = [
    (0x02E0_0000_0000_0002, 0x0A50_0000_0000_1BEB), // Reaper
    (0x02E0_0000_0000_0004, 0x0A50_0000_0000_196A), // Witch / Mercy
    (0x02E0_0000_0000_0040, 0x0A50_0000_0000_195C), // Roadhog
    (0x02E0_0000_0000_0065, 0x0A50_0000_0000_1962), // Junkrat
    (0x02E0_0000_0000_0016, 0x0A50_0000_0000_16DF), // Summoner / Symmetra
];

#[derive(Serialize)]
struct DefeatLineEntry {
    line: u64,
    samples: u32,
    killer: Option<u64>,
    weight: f64,
}

#[derive(Serialize)]
struct BodyVoiceSetEntry {
    default_set: String,
    theme_skin: String,
    encounter_set: String,
}

#[derive(Serialize)]
struct BarrierLineEntry {
    hero: String,
    stimulus: String,
    node: u16,
    line: u64,
    samples: u32,
    opponents: bool,
}

#[derive(Serialize)]
struct GateLineGroup {
    default: Vec<(u16, u32)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    by_attacker: BTreeMap<String, Vec<(u16, u32)>>,
}

#[derive(Serialize)]
struct PveVoiceCatalog {
    version: u32,
    encounter_voice_set: String,
    narration: BTreeMap<String, Vec<(u16, u32)>>,
    defeat_lines: BTreeMap<String, Vec<DefeatLineEntry>>,
    victory_lines: BTreeMap<String, (u16, u32)>,
    victory_default: (u16, u32),
    gate_lines: BTreeMap<String, GateLineGroup>,
    body_voice_sets: BTreeMap<String, BodyVoiceSetEntry>,
    body_intro_lines: BTreeMap<String, Vec<(u16, u32)>>,
    barrier_lines: Vec<BarrierLineEntry>,
}

struct ParsedVoiceRow {
    line_guid: u64,
    stimulus: u64,
    weight: f64,
    hero_condition: Option<u64>,
    sound_guid: Option<u64>,
}

fn find_any_sound_guid(asset: &Asset, value: &Value, depth: usize) -> Option<u64> {
    if depth > 6 {
        return None;
    }
    match value {
        Value::Guid(g) if *g != 0 && (*g >> 48) == 0x08D0 => Some(*g),
        Value::Instance(idx) => {
            let obj = asset.instances.get(*idx)?.as_ref()?;
            for (_, v) in &obj.fields {
                if let Some(g) = find_any_sound_guid(asset, v, depth + 1) {
                    return Some(g);
                }
            }
            None
        }
        Value::Object(obj) => {
            for (_, v) in &obj.fields {
                if let Some(g) = find_any_sound_guid(asset, v, depth + 1) {
                    return Some(g);
                }
            }
            None
        }
        Value::Array(items) => {
            for item in items {
                if let Some(g) = find_any_sound_guid(asset, item, depth + 1) {
                    return Some(g);
                }
            }
            None
        }
        _ => None,
    }
}

fn first_row_sound(asset: &Asset, row: &Object) -> Option<u64> {
    if let Some(container) = row.get("m_AF226247").and_then(|v| asset.resolve(v)) {
        for field in ["m_1485B834", "m_798027DE", "m_A84AA2B5", "m_D872E45C"] {
            let Some(sound_obj) = container.get(field).and_then(|v| asset.resolve(v)) else {
                continue;
            };
            let sound_guid = sound_obj.guid("m_3C099E86");
            if sound_guid != 0 {
                return Some(sound_guid);
            }
        }
    }
    for (_, val) in &row.fields {
        if let Some(g) = find_any_sound_guid(asset, val, 0) {
            return Some(g);
        }
    }
    None
}

fn collect_positive_hero_conditions(
    asset: &Asset,
    value: &Value,
    out: &mut BTreeSet<u64>,
    depth: usize,
) {
    if depth > 8 {
        return;
    }
    match value {
        Value::Guid(g) if *g != 0 && guid_type(*g) == HERO_TYPE => {
            out.insert(*g);
        }
        Value::Instance(idx) => {
            if let Some(obj) = asset.instances.get(*idx).and_then(Option::as_ref) {
                collect_positive_hero_conditions_obj(asset, obj, out, depth + 1);
            }
        }
        Value::Object(obj) => collect_positive_hero_conditions_obj(asset, obj, out, depth + 1),
        Value::Array(items) => {
            for item in items {
                collect_positive_hero_conditions(asset, item, out, depth + 1);
            }
        }
        _ => {}
    }
}

fn collect_positive_hero_conditions_obj(
    asset: &Asset,
    obj: &Object,
    out: &mut BTreeSet<u64>,
    depth: usize,
) {
    // Skip negated criteria (m_967A138B == 0, e.g. "NOT boss X").
    if obj.i64("m_967A138B") == Some(0) {
        return;
    }
    for (_, val) in &obj.fields {
        collect_positive_hero_conditions(asset, val, out, depth);
    }
}

fn single_positive_hero_condition(asset: &Asset, criteria: &Value) -> Option<u64> {
    let mut heroes = BTreeSet::new();
    collect_positive_hero_conditions(asset, criteria, &mut heroes, 0);
    if heroes.len() == 1 {
        heroes.into_iter().next()
    } else {
        None
    }
}

fn parse_voice_set_rows(asset: &Asset) -> Vec<ParsedVoiceRow> {
    let Some(voice_set) = asset.instance(STU_VOICE_SET) else {
        return Vec::new();
    };
    let Some(Value::Array(rows)) = voice_set.get("m_voiceLineInstances") else {
        return Vec::new();
    };
    let Some(Value::Array(line_guids)) = voice_set.get("m_voiceLineGuids") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (row_val, key_val) in rows.iter().zip(line_guids.iter()) {
        let Some(line_guid) = value_as_u64(key_val) else {
            continue;
        };
        if guid_type(line_guid) != VOICE_LINE_TYPE {
            continue;
        }
        let Some(row_inst) = asset.resolve(row_val) else {
            continue;
        };
        let Some(runtime) = row_inst
            .get("m_voiceLineRuntime")
            .and_then(|v| asset.resolve(v))
        else {
            continue;
        };
        let stimulus = runtime.guid("m_stimulus");
        let is_known_victory = matches!(line_guid & 0xFFFF, 0x8CE1..=0x8CE4 | 0xA3EE | 0x8CF1);
        if guid_type(stimulus) != STIMULUS_TYPE && !is_known_victory {
            continue;
        }
        let active = runtime.u64("m_active").unwrap_or(0);
        let weight = runtime.f32("m_weight").unwrap_or(1.0);
        if !is_known_victory && (active == 0 || !weight.is_finite() || weight <= 0.0) {
            continue;
        }
        let hero_condition = runtime
            .get("m_criteria")
            .and_then(|v| single_positive_hero_condition(asset, v));
        let sound_guid = first_row_sound(asset, row_inst);
        out.push(ParsedVoiceRow {
            line_guid,
            stimulus,
            weight: f64::from(weight),
            hero_condition,
            sound_guid,
        });
    }
    out
}

pub fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    // Retail Junkenstein timing contracts are measured against `enUS` 48 kHz `.wem` audio.
    let en_install = Install::open_resolved(install.root(), "enUS", "enUS").ok();
    let audio = en_install.as_ref().unwrap_or(install);

    let skin_overrides = audio
        .game()
        .skin_overrides()
        .map_err(|error| asset_error(format!("pve_voice skin overrides: {error}")))?;

    // Resolve each boss hero's base voice set and Junkenstein skin encounter voice set.
    let mut body_voice_sets = BTreeMap::new();
    let mut boss_sets_to_load = BTreeSet::new();
    boss_sets_to_load.insert(ENCOUNTER_VOICE_SET);
    let mut hero_default_sets: HashMap<u64, u64> = HashMap::new();

    for &(hero_guid, theme_skin) in &BOSS_SKINS {
        let hero_asset = audio.stu(hero_guid)?;
        let hero_obj = hero_asset
            .instance(STU_HERO)
            .ok_or_else(|| asset_error(format!("missing STUHero for {}", guid_hex(hero_guid))))?;
        let entity_guid = hero_obj.guid("m_gameplayEntity");
        let entity_asset = audio.stu(entity_guid)?;
        let voice_comp = entity_asset
            .instance(STU_VOICE_SET_COMPONENT)
            .ok_or_else(|| {
                asset_error(format!(
                    "missing STUVoiceSetComponent for {}",
                    guid_hex(entity_guid)
                ))
            })?;
        let default_set = voice_comp.guid("m_voiceDefinition");
        let encounter_set = skin_overrides
            .get(&theme_skin)
            .and_then(|pairs| {
                pairs
                    .iter()
                    .find(|&&(src, dst)| src == default_set && guid_type(dst) == VOICE_SET_TYPE)
                    .map(|&(_, dst)| dst)
            })
            .unwrap_or(default_set);
        hero_default_sets.insert(hero_guid, default_set);
        boss_sets_to_load.insert(default_set);
        boss_sets_to_load.insert(encounter_set);
        body_voice_sets.insert(
            guid_hex(hero_guid),
            BodyVoiceSetEntry {
                default_set: guid_hex(default_set),
                theme_skin: guid_hex(theme_skin),
                encounter_set: guid_hex(encounter_set),
            },
        );
    }

    let set_list: Vec<u64> = boss_sets_to_load.into_iter().collect();
    let mut parsed_sets: HashMap<u64, Vec<ParsedVoiceRow>> = HashMap::new();
    let mut sound_guids = BTreeSet::new();
    for (set_guid, result) in audio.stu_all(&set_list) {
        let asset = result?;
        let rows = parse_voice_set_rows(&asset);
        for row in &rows {
            if let Some(s) = row.sound_guid {
                sound_guids.insert(s);
            }
        }
        parsed_sets.insert(set_guid, rows);
    }

    let sound_list: Vec<u64> = sound_guids.into_iter().collect();
    let samples_by_sound: HashMap<u64, u32> = audio
        .game()
        .read_all(&sound_list)
        .into_iter()
        .filter_map(|(guid, bytes)| {
            let samples = read_wem_samples_48k(&bytes.ok()?)?;
            Some((guid, samples))
        })
        .collect();

    let encounter_rows = parsed_sets
        .get(&ENCOUNTER_VOICE_SET)
        .ok_or_else(|| asset_error("missing encounter voice set 0x07A000000000013B"))?;

    // 1. Narrator intro/spawn lines.
    let mut narration = BTreeMap::new();
    for &code in &NARRATION_STIMULI {
        let stim = STIMULUS_BASE | u64::from(code);
        let mut lines: Vec<(u16, u32)> = encounter_rows
            .iter()
            .filter(|r| r.stimulus == stim)
            .filter_map(|r| {
                let samples = samples_by_sound.get(&r.sound_guid?)?;
                Some(((r.line_guid & 0xFFFF) as u16, *samples))
            })
            .collect();
        lines.sort_unstable_by_key(|&(idx, _)| idx);
        if !lines.is_empty() {
            narration.insert(format!("0x{code:04x}"), lines);
        }
    }

    // 2. Boss defeat lines (weighted + optional killer hero condition).
    let mut defeat_lines = BTreeMap::new();
    for &code in &DEFEAT_STIMULI {
        let stim = STIMULUS_BASE | u64::from(code);
        let mut lines: Vec<DefeatLineEntry> = encounter_rows
            .iter()
            .filter(|r| r.stimulus == stim)
            .filter_map(|r| {
                let samples = *samples_by_sound.get(&r.sound_guid?)?;
                Some(DefeatLineEntry {
                    line: r.line_guid,
                    samples,
                    killer: r.hero_condition,
                    weight: r.weight,
                })
            })
            .collect();
        lines.sort_unstable_by_key(|e| e.line);
        if !lines.is_empty() {
            defeat_lines.insert(guid_hex(stim), lines);
        }
    }

    // 3. Victory lines (`0x0EE0000000000CB7` + any victory lines in `0x07A000000000013B`).
    let mut victory_lines = BTreeMap::new();
    let mut victory_default: Option<(u16, u32)> = None;
    for r in encounter_rows.iter().filter(|r| {
        r.stimulus == VICTORY_STIMULUS
            || matches!(r.line_guid & 0xFFFF, 0x8CE1..=0x8CE4 | 0xA3EE | 0x8CF1)
    }) {
        let Some(&samples) = r.sound_guid.and_then(|s| samples_by_sound.get(&s)) else {
            continue;
        };
        let entry = ((r.line_guid & 0xFFFF) as u16, samples);
        if let Some(hero) = r.hero_condition {
            victory_lines.insert(guid_hex(hero), entry);
        } else if victory_default.is_none() || (r.line_guid & 0xFFFF) == 0x8CF1 {
            victory_default = Some(entry);
        }
    }
    let victory_default = victory_default.ok_or_else(|| {
        let diag: Vec<String> = encounter_rows
            .iter()
            .filter(|r| {
                r.stimulus == VICTORY_STIMULUS
                    || matches!(r.line_guid & 0xFFFF, 0x8CE1..=0x8CE4 | 0xA3EE | 0x8CF1)
            })
            .map(|r| {
                format!(
                    "line=0x{:04X} stim=0x{:04X} hero={:?} sound={:?} samples={:?}",
                    r.line_guid & 0xFFFF,
                    r.stimulus & 0xFFFF,
                    r.hero_condition.map(guid_hex),
                    r.sound_guid.map(guid_hex),
                    r.sound_guid.and_then(|s| samples_by_sound.get(&s))
                )
            })
            .collect();
        asset_error(format!(
            "missing default victory voice line in 0x07A000000000013B (found {} victory_lines, diag: {:?})",
            victory_lines.len(),
            diag
        ))
    })?;

    // 4. Gate voice lines (`0x06C7`, `0x06B8`, `0x06B9`).
    let mut gate_lines = BTreeMap::new();
    for &code in &GATE_STIMULI {
        let stim = STIMULUS_BASE | u64::from(code);
        let mut default_rows = Vec::new();
        let mut by_attacker: BTreeMap<String, Vec<(u16, u32)>> = BTreeMap::new();
        for r in encounter_rows.iter().filter(|r| r.stimulus == stim) {
            let Some(&samples) = r.sound_guid.and_then(|s| samples_by_sound.get(&s)) else {
                continue;
            };
            let entry = ((r.line_guid & 0xFFFF) as u16, samples);
            if let Some(hero) = r.hero_condition {
                by_attacker.entry(guid_hex(hero)).or_default().push(entry);
            } else {
                default_rows.push(entry);
            }
        }
        default_rows.sort_unstable_by_key(|&(idx, _)| idx);
        for (hero_key, list) in &mut by_attacker {
            let _ = hero_key;
            list.extend_from_slice(&default_rows);
            list.sort_unstable_by_key(|&(idx, _)| idx);
            list.dedup_by_key(|e| e.0);
        }
        if !default_rows.is_empty() || !by_attacker.is_empty() {
            gate_lines.insert(
                guid_hex(stim),
                GateLineGroup {
                    default: default_rows,
                    by_attacker,
                },
            );
        }
    }

    // 5. Boss body intro lines (`0x06BD`) keyed by voice set GUID.
    let mut body_intro_lines = BTreeMap::new();
    for (&set_guid, rows) in &parsed_sets {
        if set_guid == ENCOUNTER_VOICE_SET {
            continue;
        }
        let mut lines: Vec<(u16, u32)> = rows
            .iter()
            .filter(|r| r.stimulus == BOSS_INTRO_STIMULUS)
            .filter_map(|r| {
                let samples = *samples_by_sound.get(&r.sound_guid?)?;
                Some(((r.line_guid & 0xFFFF) as u16, samples))
            })
            .collect();
        lines.sort_unstable_by_key(|&(idx, _)| idx);
        lines.dedup_by_key(|e| e.0);
        if !lines.is_empty() {
            body_intro_lines.insert(guid_hex(set_guid), lines);
        }
    }

    // 6. Summoner barrier voice lines (`0x0A5A`, `0x0A5B`).
    let mut barrier_lines = Vec::new();
    for &(hero_guid, stimulus, node, opponents) in &BARRIER_SPECS {
        let Some(&default_set) = hero_default_sets.get(&hero_guid) else {
            continue;
        };
        let Some(rows) = parsed_sets.get(&default_set) else {
            continue;
        };
        if let Some(row) = rows.iter().find(|r| r.stimulus == stimulus) {
            if let Some(&samples) = row.sound_guid.and_then(|s| samples_by_sound.get(&s)) {
                barrier_lines.push(BarrierLineEntry {
                    hero: guid_hex(hero_guid),
                    stimulus: guid_hex(stimulus),
                    node,
                    line: row.line_guid,
                    samples,
                    opponents,
                });
            }
        }
    }

    let catalog = PveVoiceCatalog {
        version: 1,
        encounter_voice_set: guid_hex(ENCOUNTER_VOICE_SET),
        narration,
        defeat_lines,
        victory_lines,
        victory_default,
        gate_lines,
        body_voice_sets,
        body_intro_lines,
        barrier_lines,
    };
    Ok(vec![Output::json_typed(PVE_VOICE, &catalog)])
}
