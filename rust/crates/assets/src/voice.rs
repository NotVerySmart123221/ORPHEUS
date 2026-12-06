//! Pure-Rust derivation of `data/player_voice_174.json` and `data/voice_effects_174.json`.
//!
//! Ported from `scripts/tools/voice_catalog/{Program.cs,VoiceTiming.cs}` and
//! TankLib's `teChunkedData` (MIT).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
};

use orpheus_stu::{Asset, Object, Value};
use serde::Serialize;

use crate::{Install, Output, Result, asset_error, guid_hex, guid_type};

pub const PLAYER_VOICE: &str = "data/player_voice_174.json";
pub const VOICE_EFFECTS: &str = "data/voice_effects_174.json";

const EFFECT_TYPE: u16 = 0x00D;
const VOICE_SET_TYPE: u16 = 0x05F;
const VOICE_LINE_TYPE: u16 = 0x06F;
const HERO_TYPE: u16 = 0x075;
const STIMULUS_TYPE: u16 = 0x078;
const UNLOCK_TYPE: u16 = 0x0A5;

const STU_HERO: u32 = 0x7C34_57DC;
const STU_VOICE_SET_COMPONENT: u32 = 0x8745_618A;
const STU_UNLOCK_VOICE_LINE: u32 = 0x8A9D_1F89;
const STU_VOICE_SET: u32 = 0xB466_CBBD;
const STU_CRITERIA_STATESCRIPT: u32 = 0xD036_4821;
const STU_CRITERIA_ON_MAP: u32 = 0xE9DB_72FF;
const STU_CRITERIA_WRAPPER: u32 = 0x32A1_9631;

const CHUNKED_MAGIC: u32 = 0xF123_456F;
const CHUNK_SERIALIZATION_TAG: u16 = 0xC65C;
/// `"ECVS"` reversed in little-endian (`teChunkedData` reverses chunk ID bytes).
const ECVS_CHUNK_ID: u32 = u32::from_le_bytes(*b"SVCE");

#[derive(Serialize)]
struct VoiceConditions {
    map: u64,
}

#[derive(Serialize)]
#[serde(untagged)]
enum VoiceLineEntry {
    Plain(String),
    Weighted {
        guid: String,
        weight: f32,
    },
    Conditioned {
        guid: String,
        weight: f32,
        conditions: VoiceConditions,
    },
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct StateConditionedEntry {
    guid: String,
    weight: f32,
    criterion: String,
    m_57D96E27: u64,
    m_07D0F7AA: u64,
    m_967A138B: i64,
    container_967A138B: i64,
}

#[derive(Serialize)]
struct PlayerVoiceCatalog {
    criteria: BTreeMap<String, BTreeSet<String>>,
    heroes: BTreeMap<String, String>,
    skins: BTreeMap<String, BTreeMap<String, String>>,
    sets: BTreeMap<String, BTreeMap<String, Vec<VoiceLineEntry>>>,
    equipped: BTreeMap<String, String>,
    durations: BTreeMap<String, f64>,
    state_conditioned_sets: BTreeMap<String, BTreeMap<String, Vec<StateConditionedEntry>>>,
}

pub fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    // 1. StateScript criteria -> stimuli (`0x078`).
    let mut criteria: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let stimulus_guids = install.guids(STIMULUS_TYPE);
    for (stimulus, result) in install.stu_all(&stimulus_guids) {
        let Ok(asset) = result else {
            continue;
        };
        for trigger in asset.instances_of(STU_CRITERIA_STATESCRIPT) {
            let identifier = trigger.guid("m_identifier");
            if identifier == 0 {
                continue;
            }
            criteria
                .entry(guid_hex(identifier))
                .or_default()
                .insert(guid_hex(stimulus));
        }
    }

    // 2. Heroes -> base voice set (`0x075` -> `0x003` -> `STUVoiceSetComponent`).
    let hero_guids = install.guids(HERO_TYPE);
    let mut hero_entities = Vec::new();
    let mut entity_guids = BTreeSet::new();
    for (hero_guid, result) in install.stu_all(&hero_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(hero) = asset.instance(STU_HERO) else {
            continue;
        };
        let entity = hero.guid("m_gameplayEntity");
        if entity != 0 {
            hero_entities.push((hero_guid, entity));
            entity_guids.insert(entity);
        }
    }
    let entity_list: Vec<u64> = entity_guids.into_iter().collect();
    let entity_voice_sets: HashMap<u64, u64> = install
        .stu_all(&entity_list)
        .into_iter()
        .filter_map(|(entity, result)| {
            let asset = result.ok()?;
            let comp = asset.instance(STU_VOICE_SET_COMPONENT)?;
            let set = comp.guid("m_voiceDefinition");
            (set != 0).then_some((entity, set))
        })
        .collect();
    let mut heroes: BTreeMap<String, String> = BTreeMap::new();
    let mut base_sets: HashSet<u64> = HashSet::new();
    for (hero_guid, entity) in hero_entities {
        if let Some(&set) = entity_voice_sets.get(&entity) {
            heroes.insert(guid_hex(hero_guid), guid_hex(set));
            base_sets.insert(set);
        }
    }

    // 3. Skin voice-set overrides from `.trg`.
    let skin_overrides = install
        .game()
        .skin_overrides()
        .map_err(|error| asset_error(format!("skin resource graph: {error}")))?;
    let mut skins: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (skin_guid, pairs) in skin_overrides {
        let mut replacements = BTreeMap::new();
        for (src, dst) in pairs {
            if base_sets.contains(&src) && guid_type(dst) == VOICE_SET_TYPE {
                replacements.insert(guid_hex(src), guid_hex(dst));
            }
        }
        if !replacements.is_empty() {
            skins.insert(guid_hex(skin_guid), replacements);
        }
    }

    // 4. Voice line unlocks (`0x0A5`) -> effect (`0x00D`) -> equipped stimulus (`0x078`).
    let unlock_guids = install.guids(UNLOCK_TYPE);
    let mut effects: BTreeMap<String, String> = BTreeMap::new();
    let mut unique_effects = BTreeSet::new();
    for (unlock_guid, result) in install.stu_all(&unlock_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(voice) = asset.instance(STU_UNLOCK_VOICE_LINE) else {
            continue;
        };
        let effect = voice.guid("m_F57B051E");
        if guid_type(effect) == EFFECT_TYPE {
            effects.insert(guid_hex(unlock_guid), guid_hex(effect));
            unique_effects.insert(effect);
        }
    }
    let effect_list: Vec<u64> = unique_effects.into_iter().collect();
    let mut equipped: BTreeMap<String, String> = BTreeMap::new();
    for (effect_guid, bytes) in install.game().read_all(&effect_list) {
        let Ok(bytes) = bytes else {
            continue;
        };
        if let Some(stimulus) = unique_ecvs_stimulus(&bytes) {
            equipped.insert(guid_hex(effect_guid), guid_hex(stimulus));
        }
    }

    // 5. Voice sets (`0x05F`), localized WEM durations, and state-conditioned lines.
    let set_guids = install.guids(VOICE_SET_TYPE);
    let set_assets = install.stu_all(&set_guids);

    // Pre-collect all unique WEM sound GUIDs across active rows so each bundle is read once.
    let mut sound_guids = BTreeSet::new();
    for (_set_guid, result) in &set_assets {
        let Ok(asset) = result else {
            continue;
        };
        let Some(voice_set) = asset.instance(STU_VOICE_SET) else {
            continue;
        };
        let Some(Value::Array(rows)) = voice_set.get("m_voiceLineInstances") else {
            continue;
        };
        let Some(Value::Array(line_guids)) = voice_set.get("m_voiceLineGuids") else {
            continue;
        };
        for (row_val, key_val) in rows.iter().zip(line_guids.iter()) {
            let Some(line_guid) = value_as_u64(key_val) else {
                continue;
            };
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
            if guid_type(line_guid) != VOICE_LINE_TYPE || guid_type(stimulus) != STIMULUS_TYPE {
                continue;
            }
            let active = runtime.u64("m_active").unwrap_or(0);
            let weight = runtime.f32("m_weight").unwrap_or(0.0);
            if active == 0 || !weight.is_finite() || weight <= 0.0 {
                continue;
            }
            if let Some(sound) = unique_row_sound(asset, row_inst) {
                sound_guids.insert(sound);
            }
        }
    }
    let sound_list: Vec<u64> = sound_guids.into_iter().collect();
    let sound_durations: HashMap<u64, Option<f64>> = install
        .game()
        .read_all(&sound_list)
        .into_iter()
        .map(|(guid, bytes)| (guid, bytes.ok().and_then(|b| read_wem_seconds(&b))))
        .collect();

    let mut sets: BTreeMap<String, BTreeMap<String, Vec<VoiceLineEntry>>> = BTreeMap::new();
    let mut state_conditioned: BTreeMap<String, BTreeMap<String, Vec<StateConditionedEntry>>> =
        BTreeMap::new();
    let mut timing = VoiceTiming::new(sound_durations);

    for (set_guid, result) in &set_assets {
        let Ok(asset) = result else {
            continue;
        };
        let Some(voice_set) = asset.instance(STU_VOICE_SET) else {
            continue;
        };
        let Some(Value::Array(rows)) = voice_set.get("m_voiceLineInstances") else {
            continue;
        };
        if rows.is_empty() {
            continue;
        }
        let Some(Value::Array(line_guids)) = voice_set.get("m_voiceLineGuids") else {
            return Err(asset_error(format!(
                "missing m_voiceLineGuids in voice set {}",
                guid_hex(*set_guid)
            )));
        };
        if line_guids.len() != rows.len() {
            return Err(asset_error(format!(
                "mismatched line and identifier counts in voice set {}",
                guid_hex(*set_guid)
            )));
        }

        let mut groups: BTreeMap<String, Vec<VoiceLineEntry>> = BTreeMap::new();
        for (row_val, key_val) in rows.iter().zip(line_guids.iter()) {
            let Some(line_guid) = value_as_u64(key_val) else {
                continue;
            };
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
            if guid_type(line_guid) != VOICE_LINE_TYPE || guid_type(stimulus) != STIMULUS_TYPE {
                continue;
            }
            let active = runtime.u64("m_active").unwrap_or(0);
            let weight = runtime.f32("m_weight").unwrap_or(0.0);
            if active == 0 || !weight.is_finite() || weight <= 0.0 {
                continue;
            }
            let line_key = guid_hex(line_guid);
            timing.observe(&line_key, asset, row_inst);

            match voice_entry(asset, &line_key, runtime, weight) {
                Some(entry) => {
                    groups.entry(guid_hex(stimulus)).or_default().push(entry);
                }
                None => {
                    if let Some(cond) = state_conditioned_entry(asset, &line_key, runtime, weight) {
                        state_conditioned
                            .entry(guid_hex(*set_guid))
                            .or_default()
                            .entry(guid_hex(stimulus))
                            .or_default()
                            .push(cond);
                    }
                }
            }
        }
        if !groups.is_empty() {
            sets.insert(guid_hex(*set_guid), groups);
        }
    }

    if criteria.is_empty()
        || sets.is_empty()
        || heroes.is_empty()
        || effects.is_empty()
        || equipped.is_empty()
    {
        return Err(asset_error(format!(
            "incomplete voice metadata for {}/{} (criteria {}, sets {}, heroes {}, effects {}, equipped {})",
            install.locale(),
            install.speech_locale(),
            criteria.len(),
            sets.len(),
            heroes.len(),
            effects.len(),
            equipped.len()
        )));
    }

    let catalog = PlayerVoiceCatalog {
        criteria,
        heroes,
        skins,
        sets,
        equipped,
        durations: timing.durations,
        state_conditioned_sets: state_conditioned,
    };

    Ok(vec![
        Output::json_compact(PLAYER_VOICE, &catalog),
        Output::json_compact(VOICE_EFFECTS, &effects),
    ])
}

fn voice_entry(
    asset: &Asset,
    line_key: &str,
    runtime: &Object,
    weight: f32,
) -> Option<VoiceLineEntry> {
    let mut conditions = None;
    if let Some(criteria_val) = runtime.get("m_criteria") {
        if !matches!(criteria_val, Value::Null) {
            let wrapper = asset.resolve(criteria_val)?;
            if wrapper.class != STU_CRITERIA_WRAPPER {
                return None;
            }
            if let Some(inner_val) = wrapper.get("m_criteria") {
                if !matches!(inner_val, Value::Null) {
                    let inner = asset.resolve(inner_val)?;
                    if wrapper.i64("m_967A138B") != Some(1)
                        || inner.i64("m_967A138B") != Some(1)
                        || inner.u64("m_07D0F7AA") != Some(1)
                    {
                        return None;
                    }
                    if inner.class == STU_CRITERIA_ON_MAP {
                        let map = inner.guid("m_map");
                        if map == 0 {
                            return None;
                        }
                        conditions = Some(VoiceConditions { map });
                    } else {
                        return None;
                    }
                }
            }
        }
    }

    if let Some(conditions) = conditions {
        return Some(VoiceLineEntry::Conditioned {
            guid: line_key.to_owned(),
            weight,
            conditions,
        });
    }
    if weight == 1.0_f32 {
        Some(VoiceLineEntry::Plain(line_key.to_owned()))
    } else {
        Some(VoiceLineEntry::Weighted {
            guid: line_key.to_owned(),
            weight,
        })
    }
}

fn state_conditioned_entry(
    asset: &Asset,
    line_key: &str,
    runtime: &Object,
    weight: f32,
) -> Option<StateConditionedEntry> {
    let wrapper = runtime
        .get("m_criteria")
        .and_then(|value| asset.resolve(value))?;
    if wrapper.class != STU_CRITERIA_WRAPPER {
        return None;
    }
    let predicate = wrapper
        .get("m_criteria")
        .and_then(|value| asset.resolve(value))?;
    if !predicate.is_a(STU_CRITERIA_STATESCRIPT) {
        return None;
    }
    let identifier = predicate.guid("m_identifier");
    if identifier == 0 {
        return None;
    }
    Some(StateConditionedEntry {
        guid: line_key.to_owned(),
        weight,
        criterion: guid_hex(identifier),
        m_57D96E27: predicate.u64("m_57D96E27").unwrap_or(0),
        m_07D0F7AA: predicate.u64("m_07D0F7AA").unwrap_or(0),
        m_967A138B: predicate.i64("m_967A138B").unwrap_or(0),
        container_967A138B: wrapper.i64("m_967A138B").unwrap_or(0),
    })
}

pub(crate) fn value_as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::UInt(v) | Value::Guid(v) => Some(*v),
        Value::Int(v) => u64::try_from(*v).ok(),
        _ => None,
    }
}

pub(crate) fn unique_row_sound(asset: &Asset, row: &Object) -> Option<u64> {
    let container = row.get("m_AF226247").and_then(|v| asset.resolve(v))?;
    let mut unique_sound: Option<u64> = None;
    for field in ["m_1485B834", "m_798027DE", "m_A84AA2B5", "m_D872E45C"] {
        let Some(sound_obj) = container.get(field).and_then(|v| asset.resolve(v)) else {
            continue;
        };
        let sound_guid = sound_obj.guid("m_3C099E86");
        if sound_guid == 0 {
            continue;
        }
        match unique_sound {
            None => unique_sound = Some(sound_guid),
            Some(prev) if prev == sound_guid => {}
            Some(_) => return None,
        }
    }
    unique_sound
}

struct VoiceTiming {
    cache: HashMap<u64, Option<f64>>,
    ambiguous: HashSet<String>,
    durations: BTreeMap<String, f64>,
}

impl VoiceTiming {
    fn new(cache: HashMap<u64, Option<f64>>) -> Self {
        Self {
            cache,
            ambiguous: HashSet::new(),
            durations: BTreeMap::new(),
        }
    }

    fn observe(&mut self, line_key: &str, asset: &Asset, row: &Object) {
        if self.ambiguous.contains(line_key) {
            return;
        }
        let seconds = unique_row_sound(asset, row)
            .and_then(|sound_guid| self.cache.get(&sound_guid).copied().flatten());
        let conflict = match (seconds, self.durations.get(line_key)) {
            (None, _) => true,
            (Some(sec), Some(&prior)) => sec != prior,
            (Some(_), None) => false,
        };
        if conflict {
            self.durations.remove(line_key);
            self.ambiguous.insert(line_key.to_owned());
            return;
        }
        if let Some(sec) = seconds {
            self.durations.insert(line_key.to_owned(), sec);
        }
    }
}

/// Read the exact sample count and sample rate `(samples, rate)` of a WWise RIFF/WAVE `.wem` asset.
pub(crate) fn read_wem_samples_and_rate(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return None;
    }
    let riff_size = u32::from_le_bytes(data[4..8].try_into().ok()?) as usize;
    let end = 8usize.checked_add(riff_size)?;
    if end > data.len() {
        return None;
    }
    let mut pos = 12usize;
    let mut rate = 0u32;
    let mut samples = 0u32;
    while pos + 8 <= end {
        let tag = &data[pos..pos + 4];
        let length = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().ok()?) as usize;
        let start = pos + 8;
        let chunk_end = start.checked_add(length)?;
        if chunk_end > end {
            return None;
        }
        if tag == b"fmt " && length >= 16 {
            let codec = u16::from_le_bytes(data[start..start + 2].try_into().ok()?);
            rate = u32::from_le_bytes(data[start + 4..start + 8].try_into().ok()?);
            if codec == 0xFFFF && length == 0x42 {
                samples = u32::from_le_bytes(data[start + 0x18..start + 0x1C].try_into().ok()?);
            }
        } else if (tag == b"vorb" || tag == b"fact") && length >= 4 {
            samples = u32::from_le_bytes(data[start..start + 4].try_into().ok()?);
        }
        if rate != 0 && samples != 0 {
            return Some((samples, rate));
        }
        pos = chunk_end + (length & 1);
    }
    None
}

/// Read the 48 kHz-normalized sample count of a WWise RIFF/WAVE `.wem` asset.
pub(crate) fn read_wem_samples_48k(data: &[u8]) -> Option<u32> {
    let (samples, rate) = read_wem_samples_and_rate(data)?;
    if rate == 48_000 {
        Some(samples)
    } else {
        Some(((f64::from(samples) * 48_000.0) / f64::from(rate)).round() as u32)
    }
}

/// Read the duration in seconds of a WWise RIFF/WAVE `.wem` asset.
pub(crate) fn read_wem_seconds(data: &[u8]) -> Option<f64> {
    let (samples, rate) = read_wem_samples_and_rate(data)?;
    Some(f64::from(samples) / f64::from(rate))
}

/// Parse a `0x00D` `teChunkedData` file and return its unique `0x078` stimulus
/// GUID if its `ECVS` chunks name exactly one distinct stimulus.
pub(crate) fn unique_ecvs_stimulus(data: &[u8]) -> Option<u64> {
    if data.len() < 16 {
        return None;
    }
    let magic = u32::from_le_bytes(data[0..4].try_into().ok()?);
    if magic != CHUNKED_MAGIC {
        return None;
    }
    let total_size = usize::try_from(i32::from_le_bytes(data[8..12].try_into().ok()?)).ok()?;
    let limit = total_size.min(data.len());
    let mut pos = 16usize;
    let mut found: Option<u64> = None;
    let mut multiple = false;

    while pos < limit {
        if !parse_chunks(data, &mut pos, &mut found, &mut multiple) {
            break;
        }
        if multiple {
            return None;
        }
    }
    if multiple { None } else { found }
}

fn parse_chunks(
    data: &[u8],
    pos: &mut usize,
    found: &mut Option<u64>,
    multiple: &mut bool,
) -> bool {
    let Some(mut entry) = read_chunk_entry(data, *pos) else {
        return false;
    };
    *pos += 16;
    let root_size = entry.serialized_size;
    let mut start = *pos;
    let start_abs = start;

    while entry.tag == CHUNK_SERIALIZATION_TAG {
        if entry.id == ECVS_CHUNK_ID && entry.chunk_size >= 8 {
            if let Some(bytes) = data.get(start..start + 8) {
                let stimulus = u64::from_le_bytes(bytes.try_into().expect("eight bytes"));
                if guid_type(stimulus) == STIMULUS_TYPE {
                    match *found {
                        None => *found = Some(stimulus),
                        Some(prev) if prev == stimulus => {}
                        Some(_) => *multiple = true,
                    }
                }
            }
        }
        let Some(after_chunk) = start.checked_add(entry.chunk_size) else {
            return false;
        };
        if after_chunk > data.len() {
            return false;
        }
        *pos = after_chunk;
        if entry.serialized_size > entry.chunk_size && !parse_chunks(data, pos, found, multiple) {
            return false;
        }
        if pos.saturating_sub(start_abs) >= root_size {
            break;
        }
        let Some(next) = read_chunk_entry(data, *pos) else {
            return false;
        };
        *pos += 16;
        entry = next;
        start = *pos;
    }

    let Some(next_pos) = start.checked_add(entry.serialized_size) else {
        return false;
    };
    *pos = next_pos.min(data.len());
    true
}

struct ChunkEntry {
    id: u32,
    serialized_size: usize,
    chunk_size: usize,
    tag: u16,
}

fn read_chunk_entry(data: &[u8], offset: usize) -> Option<ChunkEntry> {
    let slice = data.get(offset..offset + 16)?;
    let id = u32::from_le_bytes(slice[0..4].try_into().ok()?);
    let serialized_size = usize::try_from(i32::from_le_bytes(slice[4..8].try_into().ok()?)).ok()?;
    let chunk_size = usize::try_from(i32::from_le_bytes(slice[8..12].try_into().ok()?)).ok()?;
    let tag = u16::from_le_bytes(slice[12..14].try_into().ok()?);
    Some(ChunkEntry {
        id,
        serialized_size,
        chunk_size,
        tag,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guid_from_parts;

    #[test]
    fn reads_wem_duration_from_wwise_fmt_and_fact_chunks() {
        // WWise Vorbis 0xFFFF fmt chunk of length 0x42 with sample count at +0x18.
        let mut fmt = vec![0u8; 0x42];
        fmt[0..2].copy_from_slice(&0xFFFFu16.to_le_bytes());
        fmt[4..8].copy_from_slice(&48_000u32.to_le_bytes());
        fmt[0x18..0x1C].copy_from_slice(&96_000u32.to_le_bytes());
        let mut wem = Vec::new();
        wem.extend_from_slice(b"RIFF");
        wem.extend_from_slice(&((4 + 8 + fmt.len()) as u32).to_le_bytes());
        wem.extend_from_slice(b"WAVE");
        wem.extend_from_slice(b"fmt ");
        wem.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
        wem.extend_from_slice(&fmt);
        assert_eq!(read_wem_seconds(&wem), Some(2.0));

        // Standard fmt + fact chunk.
        let mut fmt2 = vec![0u8; 16];
        fmt2[4..8].copy_from_slice(&24_000u32.to_le_bytes());
        let mut wem2 = Vec::new();
        wem2.extend_from_slice(b"RIFF");
        wem2.extend_from_slice(&((4 + 8 + 16 + 8 + 4) as u32).to_le_bytes());
        wem2.extend_from_slice(b"WAVE");
        wem2.extend_from_slice(b"fmt ");
        wem2.extend_from_slice(&16u32.to_le_bytes());
        wem2.extend_from_slice(&fmt2);
        wem2.extend_from_slice(b"fact");
        wem2.extend_from_slice(&4u32.to_le_bytes());
        wem2.extend_from_slice(&12_000u32.to_le_bytes());
        assert_eq!(read_wem_seconds(&wem2), Some(0.5));
    }

    #[test]
    fn extracts_unique_ecvs_stimulus_from_chunked_effect() {
        let stim = guid_from_parts(STIMULUS_TYPE, 0x1234);
        let mut chunk = Vec::new();
        chunk.extend_from_slice(&ECVS_CHUNK_ID.to_le_bytes());
        chunk.extend_from_slice(&8i32.to_le_bytes()); // serialized_size
        chunk.extend_from_slice(&8i32.to_le_bytes()); // chunk_size
        chunk.extend_from_slice(&CHUNK_SERIALIZATION_TAG.to_le_bytes());
        chunk.extend_from_slice(&0u16.to_le_bytes());
        chunk.extend_from_slice(&stim.to_le_bytes());

        let mut file = Vec::new();
        file.extend_from_slice(&CHUNKED_MAGIC.to_le_bytes());
        file.extend_from_slice(&u32::from_le_bytes(*b"TCEF").to_le_bytes());
        file.extend_from_slice(&((16 + chunk.len()) as i32).to_le_bytes());
        file.extend_from_slice(&0i32.to_le_bytes());
        file.extend_from_slice(&chunk);
        assert_eq!(unique_ecvs_stimulus(&file), Some(stim));
    }
}
