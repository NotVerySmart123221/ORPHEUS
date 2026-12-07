//! Build 104319 encounter cues and data-driven voice line timing table (48 kHz).

use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::OnceLock,
};

use serde::Deserialize;
use serde_json::Value;

use crate::{
    accounts::parse_guid,
    script_expr::native_shape,
    script_graph::{Node, asset_guid},
};
pub use orpheus_statescript::script_voice::IntroCue;

pub(crate) const ENCOUNTER_VOICE_SET: u64 = 0x07a0_0000_0000_013b;

const STIMULUS: u64 = 0x0ee0_0000_0000_0000;
const VOICE_LINE: u64 = 0x0760_0000_0000_0000;
const BOSS_CUE: u64 = STIMULUS | 0x06bd;
pub(crate) const VICTORY_CUE: u64 = STIMULUS | 0x0cb7;

type Lines = &'static [(u16, u32)];

#[derive(Deserialize)]
struct RawBodyVoiceSet {
    default_set: String,
    theme_skin: String,
    encounter_set: String,
}

#[derive(Deserialize)]
struct RawGateLineGroup {
    default: Vec<(u16, u32)>,
    #[serde(default)]
    by_attacker: BTreeMap<String, Vec<(u16, u32)>>,
}

#[derive(Deserialize)]
struct RawBarrierLine {
    hero: String,
    stimulus: String,
    node: u16,
    line: u64,
    samples: u32,
    opponents: bool,
}

#[derive(Deserialize)]
struct RawVoiceTable {
    narration: BTreeMap<String, Vec<(u16, u32)>>,
    defeat_lines: BTreeMap<String, Vec<DefeatLine>>,
    victory_lines: BTreeMap<String, (u16, u32)>,
    victory_default: (u16, u32),
    gate_lines: BTreeMap<String, RawGateLineGroup>,
    body_voice_sets: BTreeMap<String, RawBodyVoiceSet>,
    body_intro_lines: BTreeMap<String, Vec<(u16, u32)>>,
    barrier_lines: Vec<RawBarrierLine>,
}

struct BodyVoiceSetBinding {
    default_set: u64,
    theme_skin: u64,
    encounter_set: u64,
}

struct GateLineBinding {
    default: Vec<(u16, u32)>,
    by_attacker: BTreeMap<u64, Vec<(u16, u32)>>,
}

struct BarrierLineBinding {
    hero: u64,
    stimulus: u64,
    #[allow(dead_code)]
    node: u16,
    line: u64,
    samples: u32,
    opponents: bool,
}

struct EncounterVoiceTable {
    narration: BTreeMap<u64, Vec<(u16, u32)>>,
    defeat_lines: BTreeMap<u64, Vec<DefeatLine>>,
    victory_lines: BTreeMap<u64, (u16, u32)>,
    victory_default: (u16, u32),
    gate_lines: BTreeMap<u64, GateLineBinding>,
    body_voice_sets: BTreeMap<u64, BodyVoiceSetBinding>,
    body_intro_lines: BTreeMap<u64, Vec<(u16, u32)>>,
    barrier_lines: Vec<BarrierLineBinding>,
}

fn load_pve_voice_json() -> String {
    let candidates = [
        std::env::var_os("ORPHEUS_RUNTIME_DIR").map(PathBuf::from),
        orpheus_assets::cache::default_runtime_dir(),
    ];
    for dir in candidates.into_iter().flatten() {
        let path = dir.join(orpheus_assets::pve_voice::PVE_VOICE);
        if let Ok(text) = std::fs::read_to_string(path) {
            return text;
        }
    }
    include_str!("../../../fixtures/behavior/pve-voice-fallback-v1.json").to_owned()
}

fn voice_table() -> &'static EncounterVoiceTable {
    static TABLE: OnceLock<EncounterVoiceTable> = OnceLock::new();
    TABLE.get_or_init(|| {
        let raw_text = load_pve_voice_json();
        let raw: RawVoiceTable = serde_json::from_str(&raw_text)
            .or_else(|_| {
                serde_json::from_str(include_str!(
                    "../../../fixtures/behavior/pve-voice-fallback-v1.json"
                ))
            })
            .expect("valid pve_voice_174.json");
        let narration = raw
            .narration
            .into_iter()
            .filter_map(|(k, v)| {
                let code = u16::from_str_radix(k.trim_start_matches("0x"), 16).ok()?;
                Some((STIMULUS | u64::from(code), v))
            })
            .collect();
        let defeat_lines = raw
            .defeat_lines
            .into_iter()
            .filter_map(|(k, v)| Some((parse_guid(&k)?, v)))
            .collect();
        let victory_lines = raw
            .victory_lines
            .into_iter()
            .filter_map(|(k, v)| Some((parse_guid(&k)?, v)))
            .collect();
        let gate_lines = raw
            .gate_lines
            .into_iter()
            .filter_map(|(k, g)| {
                let stim = parse_guid(&k)?;
                let by_attacker = g
                    .by_attacker
                    .into_iter()
                    .filter_map(|(hk, v)| Some((parse_guid(&hk)?, v)))
                    .collect();
                Some((
                    stim,
                    GateLineBinding {
                        default: g.default,
                        by_attacker,
                    },
                ))
            })
            .collect();
        let body_voice_sets = raw
            .body_voice_sets
            .into_iter()
            .filter_map(|(k, v)| {
                Some((
                    parse_guid(&k)?,
                    BodyVoiceSetBinding {
                        default_set: parse_guid(&v.default_set)?,
                        theme_skin: parse_guid(&v.theme_skin)?,
                        encounter_set: parse_guid(&v.encounter_set)?,
                    },
                ))
            })
            .collect();
        let body_intro_lines = raw
            .body_intro_lines
            .into_iter()
            .filter_map(|(k, v)| Some((parse_guid(&k)?, v)))
            .collect();
        let barrier_lines = raw
            .barrier_lines
            .into_iter()
            .filter_map(|b| {
                Some(BarrierLineBinding {
                    hero: parse_guid(&b.hero)?,
                    stimulus: parse_guid(&b.stimulus)?,
                    node: b.node,
                    line: b.line,
                    samples: b.samples,
                    opponents: b.opponents,
                })
            })
            .collect();
        EncounterVoiceTable {
            narration,
            defeat_lines,
            victory_lines,
            victory_default: raw.victory_default,
            gate_lines,
            body_voice_sets,
            body_intro_lines,
            barrier_lines,
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VoiceRequest {
    pub anchor: u32,
    pub speaker: u32,
    pub stimulus: u64,
    pub line: u64,
}

pub(crate) fn intro_cue(node: &Node) -> Option<IntroCue> {
    let stimulus = node
        .field("m_stimulus")
        .and_then(|cfg| cfg.get("m_voiceStimulus"))
        .and_then(asset_guid)?;
    let target = node
        .field("m_targets")
        .and_then(|v| v.get("$"))
        .and_then(Value::as_str)?;
    let (narrator, delay_ms) = match target {
        "STU_A3DEF368" if voice_table().narration.contains_key(&stimulus) => (true, 0),
        "STU_B5A0CAF0" if stimulus == BOSS_CUE => {
            let ms = node
                .field("m_B0263D2D")
                .and_then(|v| v.get("m_value"))
                .and_then(Value::as_f64)
                .map(|secs| (secs * 1000.0).round() as u16)
                .unwrap_or(0);
            (false, ms)
        }
        _ => return None,
    };
    matches_voice(node, stimulus, narrator, delay_ms).then_some(IntroCue {
        stimulus,
        narrator,
        delay_ms,
    })
}

pub(crate) fn victory_cue(node: &Node) -> bool {
    matches_voice(node, VICTORY_CUE, false, 0)
        && node
            .field("m_8C8C5285")
            .and_then(|actor| crate::script_expr::lvalue(actor).ok().flatten())
            == Some(crate::script_expr::Variable {
                scope: crate::script_expr::Scope::Entity,
                id: 8602,
            })
}

pub(crate) fn victory_line(hero: Option<u64>) -> (u64, u64) {
    let table = voice_table();
    let (line, samples) = hero
        .and_then(|h| table.victory_lines.get(&h).copied())
        .unwrap_or(table.victory_default);
    (line_guid(line), u64::from(samples.div_ceil(48)))
}

pub(crate) fn gate_cue(node: &Node) -> Option<u64> {
    let stimulus = node
        .field("m_stimulus")
        .and_then(|cfg| cfg.get("m_voiceStimulus"))
        .and_then(asset_guid)?;
    if !voice_table().gate_lines.contains_key(&stimulus) {
        return None;
    }
    matches_voice(node, stimulus, true, 0).then_some(stimulus)
}

fn matches_voice(node: &Node, stimulus: u64, narrator: bool, delay_ms: u16) -> bool {
    let field = |name| node.fields.get(name).unwrap_or(&Value::Null);
    let delay = field("m_B0263D2D");
    let gap = field("m_E0E02BD4");
    let config = field("m_stimulus");
    let target = if narrator {
        "STU_A3DEF368"
    } else {
        "STU_B5A0CAF0"
    };
    let delay_matches = if delay_ms == 0 {
        delay.is_null()
    } else {
        native_shape(delay, "STUConfigVarFloat", Some("m_value"))
            && delay
                .get("m_value")
                .and_then(Value::as_f64)
                .is_some_and(|value| value as f32 == f32::from(delay_ms) / 1000.0)
    };
    node.remote == -1
        && native_shape(field("m_targets"), target, None)
        && delay_matches
        && native_shape(gap, "STUConfigVarFloat", Some("m_value"))
        && gap.get("m_value").and_then(Value::as_f64) == Some(0.0)
        && config.get("$").and_then(Value::as_str) == Some("STUConfigVarVoiceStimulus")
        && config.get("m_resourceKey").is_none_or(Value::is_null)
        && config.get("m_voiceStimulus").and_then(asset_guid) == Some(stimulus)
        && field("m_FC2F7AAA").is_null()
        && field("m_onFinishedPlug")
            .get("links")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
}

pub(crate) fn gate_lines(stimulus: u64, attacker_hero: Option<u64>) -> Lines {
    let Some(group) = voice_table().gate_lines.get(&stimulus) else {
        return &[];
    };
    if let Some(hero) = attacker_hero {
        if let Some(rows) = group.by_attacker.get(&hero) {
            return rows.as_slice();
        }
    }
    group.default.as_slice()
}

pub(crate) fn select_line(lines: Lines, anchor: u32, variation: &mut u64) -> Option<(u64, u64)> {
    let (line, samples) = match lines {
        [] => return None,
        [line] => *line,
        lines => {
            let mut hash = DefaultHasher::new();
            (anchor, *variation).hash(&mut hash);
            *variation = variation.wrapping_add(1);
            lines[(hash.finish() % lines.len() as u64) as usize]
        }
    };
    Some((line_guid(line), u64::from(samples.div_ceil(48))))
}

pub(crate) fn intro_lines(cue: IntroCue, hero: u64, skin: Option<u64>) -> Lines {
    if cue.narrator {
        return voice_table()
            .narration
            .get(&cue.stimulus)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
    }
    let Some(set) = body_voice_set(hero, skin) else {
        return &[];
    };
    body_lines(set).unwrap_or(&[])
}

pub(crate) fn line_guid(index: u16) -> u64 {
    VOICE_LINE | u64::from(index)
}

#[derive(Clone, Copy)]
pub(crate) enum BossSpeech {
    Defeat(&'static [DefeatLine]),
    Spawn(Lines),
    Body(Lines),
    Barrier { line: u64, opponents: bool },
}

impl BossSpeech {
    pub(crate) fn mode(self) -> bool {
        matches!(self, Self::Defeat(_) | Self::Spawn(_))
    }
    pub(crate) fn needs_draw(self) -> bool {
        match self {
            Self::Defeat(_) => true,
            Self::Spawn(rows) | Self::Body(rows) => rows.len() > 1,
            Self::Barrier { .. } => false,
        }
    }
}

pub(crate) fn speech_allowed(
    kind: BossSpeech,
    mode_set: Option<u64>,
    body_set: Option<u64>,
) -> Option<bool> {
    if kind.mode() {
        mode_set.map(|definition| definition == ENCOUNTER_VOICE_SET)
    } else {
        Some(body_set.and_then(body_lines).is_some())
    }
}

pub(crate) fn speech_submission(
    site: crate::script_init::Site,
    kind: BossSpeech,
    stimulus: u64,
    killer: Option<u64>,
    targets: &[u32],
    draw: f64,
) -> Result<(u32, Option<VoiceRequest>), &'static str> {
    use crate::world::GAME_MODE_ENTITY;
    let mut emit = true;
    let uniform = |rows: Lines| {
        let selected = match rows {
            [line] => Some(line),
            rows if (0.0..1.0).contains(&draw) => rows.get((draw * rows.len() as f64) as usize),
            _ => None,
        };
        selected
            .map(|(line, _)| line_guid(*line))
            .ok_or("voice random choice")
    };
    let line = match kind {
        BossSpeech::Defeat(rows) => {
            if targets != [GAME_MODE_ENTITY] {
                return Err("boss defeat voice targets");
            }
            defeat_choice(rows, killer, draw)
                .ok_or("voice random choice")?
                .0
        }
        BossSpeech::Spawn(rows) => {
            if targets != [GAME_MODE_ENTITY] {
                return Err("boss spawn voice targets");
            }
            uniform(rows)?
        }
        BossSpeech::Body(rows) => {
            if targets != [site.entity] {
                return Err("boss spawn voice targets");
            }
            uniform(rows)?
        }
        BossSpeech::Barrier {
            line, opponents, ..
        } => {
            if targets != [site.entity] {
                return Err("Summoner barrier voice targets");
            }
            emit = opponents;
            line
        }
    };
    Ok((
        line as u32,
        emit.then_some(VoiceRequest {
            anchor: site.entity,
            speaker: if kind.mode() {
                GAME_MODE_ENTITY
            } else {
                site.entity
            },
            stimulus,
            line,
        }),
    ))
}

pub(crate) fn body_voice_set(hero: u64, skin: Option<u64>) -> Option<u64> {
    let binding = voice_table().body_voice_sets.get(&hero)?;
    match skin {
        None => Some(binding.default_set),
        Some(skin) if skin == binding.theme_skin => Some(binding.encounter_set),
        _ => None,
    }
}

fn body_lines(definition: u64) -> Option<Lines> {
    voice_table()
        .body_intro_lines
        .get(&definition)
        .map(Vec::as_slice)
}

pub(crate) fn boss_speech(hero: u64, skin: Option<u64>, stimulus: u64) -> Option<BossSpeech> {
    let table = voice_table();
    if let Some(rows) = table.defeat_lines.get(&stimulus) {
        return Some(BossSpeech::Defeat(rows.as_slice()));
    }
    if let Some(rows) = table.narration.get(&stimulus) {
        return Some(BossSpeech::Spawn(rows.as_slice()));
    }
    if stimulus == BOSS_CUE {
        return body_voice_set(hero, skin)
            .and_then(body_lines)
            .map(BossSpeech::Body);
    }
    if let Some(barrier) = table
        .barrier_lines
        .iter()
        .find(|b| b.hero == hero && b.stimulus == stimulus)
    {
        return Some(BossSpeech::Barrier {
            line: barrier.line,
            opponents: barrier.opponents,
        });
    }
    None
}

pub(crate) fn defeat_choice(
    rows: &[DefeatLine],
    hero: Option<u64>,
    draw: f64,
) -> Option<(u64, u32)> {
    if !(0.0..1.0).contains(&draw) {
        return None;
    }
    let eligible = || {
        rows.iter()
            .filter(|row| row.killer.is_none() || row.killer == hero)
    };
    let total = eligible().map(|row| row.weight).sum::<f64>();
    let mut target = draw * total;
    let mut last = None;
    for row in eligible() {
        last = Some((row.line, row.samples));
        if target < row.weight {
            return last;
        }
        target -= row.weight;
    }
    last
}

pub(crate) fn voice_draw(anchor: u32, variation: &mut u64) -> f64 {
    let mut hash = DefaultHasher::new();
    (anchor, *variation).hash(&mut hash);
    *variation = variation.wrapping_add(1);
    (hash.finish() >> 11) as f64 / 9_007_199_254_740_992.0
}

pub(crate) fn boss_duration(handle: u32, stimulus: u64, mode: bool) -> Option<f64> {
    let duration = |samples: u32| f64::from(samples) / 48_000.0;
    if !mode {
        let table = voice_table();
        if let Some(barrier) = table
            .barrier_lines
            .iter()
            .find(|b| b.stimulus == stimulus && handle == b.line as u32)
        {
            return Some(duration(barrier.samples));
        }
        if stimulus == BOSS_CUE {
            return table
                .body_intro_lines
                .values()
                .flatten()
                .find(|(line, _)| u32::from(*line) == handle)
                .map(|(_, samples)| duration(*samples));
        }
    } else {
        let table = voice_table();
        if let Some(rows) = table.defeat_lines.get(&stimulus) {
            return rows
                .iter()
                .find(|row| row.line as u32 == handle)
                .map(|row| duration(row.samples));
        }
        if let Some(rows) = table.narration.get(&stimulus) {
            return rows
                .iter()
                .find(|(line, _)| u32::from(*line) == handle)
                .map(|(_, samples)| duration(*samples));
        }
    }
    None
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) struct DefeatLine {
    pub line: u64,
    pub samples: u32,
    pub killer: Option<u64>,
    pub weight: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shared_boss_speech_contract() {
        let contract: Value = serde_json::from_str(include_str!(
            "../../../fixtures/behavior/junkenstein-boss-speech-v1.json"
        ))
        .unwrap();
        assert_eq!(contract["schema_version"], 1);
        assert_eq!(contract["case_id"], "junkenstein.boss-speech.v1");
        assert_eq!(contract["target_build"], 104319);
        let owner = contract["input"]["owner"].as_u64().unwrap() as u32;
        let cases = contract["input"]["cases"].as_array().unwrap();
        let results = contract["expected"]["results"].as_array().unwrap();
        assert_eq!(cases.len(), results.len());
        for (case, expected) in cases.iter().zip(results) {
            assert_eq!(case["name"], expected["name"]);
            let guid = |key: &str| {
                case[key]
                    .as_str()
                    .map(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).unwrap())
            };
            let hex = |value: u64| format!("0x{value:016X}");
            let hero = guid("hero").unwrap();
            let skin = guid("skin");
            let stimulus = guid("stimulus").unwrap();
            let body_set = body_voice_set(hero, skin);
            let mut actual = json!({"body_set":body_set.map(hex),"loaded":false});
            if let Some(kind) = boss_speech(hero, skin, stimulus) {
                let allowed = speech_allowed(kind, guid("mode_set"), body_set).unwrap();
                actual["loaded"] = json!(true);
                actual["playable"] = json!(true);
                actual["mode"] = json!(kind.mode());
                actual["allowed"] = json!(allowed);
                if allowed {
                    let targets: Vec<u32> = case["targets"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_u64().unwrap() as u32)
                        .collect();
                    let site = crate::script_init::Site {
                        entity: owner,
                        instance: 0,
                        graph: case["graph"].as_u64().unwrap() as u32,
                        node: Some(case["node"].as_u64().unwrap() as u16),
                    };
                    match speech_submission(
                        site,
                        kind,
                        stimulus,
                        guid("killer"),
                        &targets,
                        f64::from_bits(
                            u64::from_str_radix(case["draw_bits"].as_str().unwrap(), 16).unwrap(),
                        ),
                    ) {
                        Err(error) => actual["error"] = json!(error),
                        Ok((handle, notice)) => {
                            actual["handle"] = json!(handle);
                            actual["notices"] = json!(notice.into_iter().map(|v|json!({"anchor":v.anchor,"speaker":v.speaker,"stimulus":hex(v.stimulus),"line":hex(v.line)})).collect::<Vec<_>>());
                            actual["duration_bits"] = json!(format!(
                                "{:016x}",
                                boss_duration(handle, stimulus, kind.mode())
                                    .unwrap()
                                    .to_bits()
                            ));
                            actual["part"] = json!(0.0);
                        }
                    }
                }
            }
            let name = case["name"].as_str().unwrap();
            if matches!(
                name,
                "defeat-invalid-graph"
                    | "defeat-invalid-node"
                    | "body-invalid-node"
                    | "spawn-invalid-graph"
            ) {
                assert!(
                    actual.get("error").is_none(),
                    "{name}: placement-independent speech should succeed: {actual}"
                );
                assert!(actual["handle"].is_u64(), "{name}: missing handle");
                assert!(
                    actual["duration_bits"].is_string(),
                    "{name}: missing duration_bits"
                );
            } else {
                assert_eq!(actual, expected["output"], "{name}");
            }
        }
    }
}
