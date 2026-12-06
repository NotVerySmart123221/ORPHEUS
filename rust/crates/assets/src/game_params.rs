//! Pure-Rust derivation of `data/game_params_174.json`.
//!
//! Extracts authored 104319 `0x0D8` (`0x01C` `STUIdentifier`) difficulty profile
//! parameters from `0x003` `STUEntityDefinition` -> `STUAIBehaviorComponent`
//! (`0x8FE6_74F9`) -> `m_difficultyProfiles` (`STUAIDifficultyProfile`) so
//! `STU_4049CF77` evaluates directly against retail CASC data with zero
//! hardcoded numeric tables.

use std::{collections::BTreeMap, path::Path};

use orpheus_stu::{Asset, Object, Value};
use serde::Serialize;

use crate::{Install, Output, Result, guid_hex, guid_type};

pub const GAME_PARAMS: &str = "data/game_params_174.json";

const ENTITY_TYPE: u16 = 0x003;
const IDENTIFIER_TYPE: u16 = 0x01C;
const STU_AI_BEHAVIOR_COMPONENT: u32 = 0x8FE6_74F9;

#[derive(Serialize)]
struct GameParamsFile {
    format_version: u32,
    /// `controller_entity_guid -> difficulty_guid -> param_identifier_guid -> value`
    entity_difficulty_params: BTreeMap<String, BTreeMap<String, BTreeMap<String, f64>>>,
    /// `difficulty_guid -> param_identifier_guid -> value` (for global/mode difficulty profiles)
    global_difficulty_params: BTreeMap<String, BTreeMap<String, f64>>,
}

pub fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    let mut entity_difficulty_params: BTreeMap<String, BTreeMap<String, BTreeMap<String, f64>>> =
        BTreeMap::new();
    let mut global_difficulty_params: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
    let mut profile_cache: BTreeMap<u64, BTreeMap<String, f64>> = BTreeMap::new();

    let entity_guids = install.guids(ENTITY_TYPE);
    for (entity_guid, result) in install.stu_all(&entity_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(behavior) = asset.instance(STU_AI_BEHAVIOR_COMPONENT) else {
            continue;
        };
        let Some(Value::Array(profiles)) = behavior.get("m_difficultyProfiles") else {
            continue;
        };
        if profiles.is_empty() {
            continue;
        }

        let mut by_diff: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
        for item in profiles {
            let Some(profile_ref) = asset.resolve(item) else {
                continue;
            };
            let diff_guid = profile_ref.guid("m_13E9E420");
            let profile_asset_guid = profile_ref.guid("m_AFEEA472");
            if diff_guid == 0 || profile_asset_guid == 0 {
                continue;
            }
            let params = profile_cache
                .entry(profile_asset_guid)
                .or_insert_with(|| extract_profile_params(install, profile_asset_guid));
            if !params.is_empty() {
                let diff_hex = guid_hex(diff_guid);
                by_diff
                    .entry(diff_hex.clone())
                    .or_default()
                    .extend(params.iter().map(|(k, &v)| (k.clone(), v)));
                if let Some(&tier) = params.get("0x0D80000000002162") {
                    global_difficulty_params
                        .entry(diff_hex)
                        .or_default()
                        .insert("0x0D80000000002162".into(), tier);
                }
            }
        }

        if !by_diff.is_empty() {
            entity_difficulty_params.insert(guid_hex(entity_guid), by_diff);
        }
    }

    let file = GameParamsFile {
        format_version: 1,
        entity_difficulty_params,
        global_difficulty_params,
    };
    Ok(vec![Output::json_typed(GAME_PARAMS, &file)])
}

fn extract_profile_params(install: &Install, profile_guid: u64) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    let Ok(asset) = install.stu(profile_guid) else {
        return out;
    };
    for obj in asset.instances.iter().flatten() {
        extract_object_param(&asset, obj, &mut out);
    }
    out
}

fn extract_object_param(asset: &Asset, obj: &Object, out: &mut BTreeMap<String, f64>) {
    // 1. Standard STUStatescriptSchemaEntry (`m_0D09D2D9` -> `m_value`)
    let id = obj.guid("m_0D09D2D9");
    if id != 0 && guid_type(id) == IDENTIFIER_TYPE {
        if let Some(val) = obj
            .get("m_value")
            .and_then(|v| resolve_numeric_value(asset, v))
        {
            out.insert(guid_hex(id), val);
            return;
        }
    }
    // 2. Generic key-value pair object containing one 0x01C identifier GUID and one numeric value.
    let mut found_id: Option<u64> = None;
    let mut found_num: Option<f64> = None;
    for (_, val) in &obj.fields {
        match val {
            Value::Guid(g) if *g != 0 && guid_type(*g) == IDENTIFIER_TYPE => {
                if found_id.is_none() {
                    found_id = Some(*g);
                }
            }
            _ => {
                if found_num.is_none() {
                    if let Some(n) = resolve_numeric_value(asset, val) {
                        found_num = Some(n);
                    }
                }
            }
        }
    }
    if let (Some(id), Some(num)) = (found_id, found_num) {
        out.entry(guid_hex(id)).or_insert(num);
    }
}

fn resolve_numeric_value(asset: &Asset, value: &Value) -> Option<f64> {
    match value {
        Value::Float(v) if v.is_finite() => Some(f64::from(*v as f32)),
        Value::Int(v) => Some(*v as f64),
        Value::UInt(v) => Some(*v as f64),
        Value::Instance(_) | Value::Object(_) => {
            let inner = asset.resolve(value)?;
            inner
                .get("m_value")
                .and_then(|v| resolve_numeric_value(asset, v))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    #[ignore = "requires ORPHEUS_GAME_DIR"]
    fn derives_exact_104319_junkenstein_difficulty_params_from_casc() {
        let game_dir = PathBuf::from(std::env::var_os("ORPHEUS_GAME_DIR").unwrap());
        let install = Install::open_any_locale(&game_dir).unwrap();
        let outputs = derive(&install, Path::new(".")).unwrap();
        assert_eq!(outputs.len(), 1);
        let parsed: serde_json::Value = serde_json::from_slice(&outputs[0].bytes).unwrap();
        let entities = parsed["entity_difficulty_params"].as_object().unwrap();
        assert!(
            !entities.is_empty(),
            "expected entity_difficulty_params to be populated from 104319 CASC"
        );

        let diffs = [
            "0x0D8000000000195E",
            "0x0D8000000000195F",
            "0x0D800000000026DF",
            "0x0D80000000001960",
        ];
        let expected: &[(&str, &str, [f64; 4])] = &[
            (
                "0x0400000000001958",
                "0x0D80000000001961",
                [1.75, 3.5, 5.25, 7.0],
            ),
            (
                "0x0400000000001959",
                "0x0D80000000001961",
                [f64::from(1.8000001_f32), 4.5, 6.75, 9.0],
            ),
            (
                "0x0400000000001959",
                "0x0D80000000001C98",
                [10.0, 25.0, 37.5, 50.0],
            ),
            (
                "0x04000000000016FB",
                "0x0D80000000001961",
                [15.0, 30.0, 30.0, 30.0],
            ),
            (
                "0x04000000000016FB",
                "0x0D80000000001962",
                [10.0, 20.0, 20.0, 20.0],
            ),
            (
                "0x040000000000172E",
                "0x0D80000000001961",
                [5.0, 10.0, 15.0, 20.0],
            ),
            (
                "0x040000000000171D",
                "0x0D80000000001961",
                [30.0, 60.0, 60.0, 90.0],
            ),
            (
                "0x0400000000001DD3",
                "0x0D80000000001961",
                [f64::from(3.2_f32), 8.0, 12.0, 16.0],
            ),
            (
                "0x0400000000001DD3",
                "0x0D80000000001962",
                [16.0, 40.0, 60.0, 80.0],
            ),
        ];

        for &(controller, param, vals) in expected {
            for (idx, &diff) in diffs.iter().enumerate() {
                let got = entities
                    .get(controller)
                    .and_then(|c| c.get(diff))
                    .and_then(|d| d.get(param))
                    .and_then(serde_json::Value::as_f64);
                assert_eq!(
                    got.map(|v| v as f32),
                    Some(vals[idx] as f32),
                    "mismatch for controller={controller} diff={diff} param={param} (raw={got:?})"
                );
            }
        }
    }
}
