//! Build 104319 encounter cues and data-driven voice line timing table (48 kHz).

use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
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
struct RawVoiceTable {
    narration: BTreeMap<String, Vec<(u16, u32)>>,
    defeat_lines: BTreeMap<String, Vec<DefeatLine>>,
}

struct EncounterVoiceTable {
    narration: BTreeMap<u64, Vec<(u16, u32)>>,
    defeat_lines: BTreeMap<u64, Vec<DefeatLine>>,
}

fn voice_table() -> &'static EncounterVoiceTable {
    static TABLE: OnceLock<EncounterVoiceTable> = OnceLock::new();
    TABLE.get_or_init(|| {
        let raw: RawVoiceTable =
            serde_json::from_str(include_str!("voice_table.json")).expect("valid voice_table.json");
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
        EncounterVoiceTable {
            narration,
            defeat_lines,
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
    let (line, samples): (u16, u32) = match hero {
        Some(0x02e0_0000_0000_0004) => (0x8ce1, 630_603),
        Some(0x02e0_0000_0000_0040) => (0x8ce2, 632_515),
        Some(0x02e0_0000_0000_0002) => (0x8ce3, 589_970),
        Some(0x02e0_0000_0000_0065) => (0x8ce4, 810_400),
        Some(0x02e0_0000_0000_0016) => (0xa3ee, 603_456),
        _ => (0x8cf1, 393_805),
    };
    (line_guid(line), u64::from(samples.div_ceil(48)))
}

pub(crate) fn gate_cue(node: &Node) -> Option<u64> {
    let stimulus = node
        .field("m_stimulus")
        .and_then(|cfg| cfg.get("m_voiceStimulus"))
        .and_then(asset_guid)?;
    let suffix = stimulus.checked_sub(STIMULUS)?;
    if !matches!(suffix, 0x06c7 | 0x06b8 | 0x06b9) {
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
    match stimulus.checked_sub(STIMULUS) {
        Some(0x06c7) if attacker_hero == Some(0x02e0_0000_0000_0176) => {
            &[(0x8c71, 420_716), (0x8ce8, 283_980)]
        }
        Some(0x06c7) => &[(0x8c71, 420_716)],
        Some(0x06b8) => &[
            (0x885f, 194_670),
            (0x8860, 159_974),
            (0x8870, 187_612),
            (0x8871, 181_610),
            (0x8c80, 232_663),
        ],
        Some(0x06b9) => &[
            (0x89c2, 152_851),
            (0x8c81, 299_349),
            (0x8c82, 208_786),
            (0x8ce9, 224_529),
        ],
        _ => &[],
    }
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
    let (encounter_skin, lines): (u16, &[_]) = match hero {
        0x02e0_0000_0000_0002 => (0x1beb, &[(0x8a2b, 172_357)]),
        0x02e0_0000_0000_0004 => (0x196a, &[(0x8986, 114_448)]),
        0x02e0_0000_0000_0040 => (0x195c, &[(0x8a2c, 126_194)]),
        0x02e0_0000_0000_0065 => (0x1962, &[(0x8b14, 238_877)]),
        0x02e0_0000_0000_0016 => (0x16df, &[(0xa311, 150_624), (0xa312, 102_246)]),
        _ => return &[],
    };
    if skin.is_none_or(|skin| skin == 0x0a50_0000_0000_0000 | u64::from(encounter_skin)) {
        lines
    } else {
        &[]
    }
}

pub(crate) fn line_guid(index: u16) -> u64 {
    VOICE_LINE | u64::from(index)
}

#[derive(Clone, Copy)]
pub(crate) enum BossSpeech {
    Defeat(&'static [DefeatLine]),
    Spawn(Lines),
    Body(Lines),
    Barrier {
        node: u16,
        line: u64,
        samples: u32,
        opponents: bool,
    },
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
            if site.graph != 0x0ccd
                || !matches!(site.node, Some(6..=15))
                || targets != [GAME_MODE_ENTITY]
            {
                return Err("boss defeat voice targets");
            }
            defeat_choice(rows, killer, draw)
                .ok_or("voice random choice")?
                .0
        }
        BossSpeech::Spawn(rows) => {
            if site.graph != 0x0ce0
                || !matches!(site.node, Some(61..=70))
                || targets != [GAME_MODE_ENTITY]
            {
                return Err("boss spawn voice targets");
            }
            uniform(rows)?
        }
        BossSpeech::Body(rows) => {
            if (site.graph, site.node) != (0x0ce0, Some(77)) || targets != [site.entity] {
                return Err("boss spawn voice targets");
            }
            uniform(rows)?
        }
        BossSpeech::Barrier {
            node,
            line,
            opponents,
            ..
        } => {
            if (site.graph, site.node) != (0x156b, Some(node)) || targets != [site.entity] {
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
    let (default, theme, encounter) = match hero {
        0x02e0_0000_0000_0002 => (1, 0x1beb, 1),
        0x02e0_0000_0000_0004 => (0x17, 0x196a, 0x12c),
        0x02e0_0000_0000_0040 => (0x53, 0x195c, 0x149),
        0x02e0_0000_0000_0065 => (0x55, 0x1962, 0x145),
        0x02e0_0000_0000_0016 => (0x3f, 0x16df, 0x17d),
        _ => return None,
    };
    let voice = match skin {
        None => default,
        Some(skin) if skin == 0x0a50_0000_0000_0000 | theme => encounter,
        _ => return None,
    };
    Some(0x07a0_0000_0000_0000 | voice)
}

fn body_lines(definition: u64) -> Option<Lines> {
    Some(match definition {
        0x07a0_0000_0000_0001 => &[(0x8a2b, 172_357)],
        0x07a0_0000_0000_0017 | 0x07a0_0000_0000_012c => &[(0x8986, 114_448)],
        0x07a0_0000_0000_0053 | 0x07a0_0000_0000_0149 => &[(0x8a2c, 126_194)],
        0x07a0_0000_0000_0055 | 0x07a0_0000_0000_0145 => &[(0x8b14, 238_877)],
        0x07a0_0000_0000_003f | 0x07a0_0000_0000_017d => &[(0xa311, 150_624), (0xa312, 102_246)],
        _ => return None,
    })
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
    if hero == 0x02e0_0000_0000_0016 {
        match stimulus {
            0x0ee0_0000_0000_0a5a => {
                return Some(BossSpeech::Barrier {
                    node: 65,
                    line: line_guid(0xb5b0),
                    samples: 120_440,
                    opponents: true,
                });
            }
            0x0ee0_0000_0000_0a5b => {
                return Some(BossSpeech::Barrier {
                    node: 66,
                    line: line_guid(0xb577),
                    samples: 120_496,
                    opponents: false,
                });
            }
            _ => (),
        }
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
        if let Some(BossSpeech::Barrier { line, samples, .. }) =
            boss_speech(0x02e0_0000_0000_0016, None, stimulus)
        {
            return (handle == line as u32).then(|| duration(samples));
        }
        if stimulus == BOSS_CUE {
            return [1, 0x17, 0x53, 0x55, 0x3f]
                .iter()
                .filter_map(|index| body_lines(0x07a0_0000_0000_0000 | index))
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
            assert_eq!(actual, expected["output"], "{}", case["name"]);
        }
    }
}
