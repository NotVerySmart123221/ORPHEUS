//! Pure-Rust StateScript wire codec table (`data/statescript_codecs_174.json`).
//!
//! Ported from `scripts/runtime_statescript_codecs.py`: enumerates every
//! `STUStatescriptState` subclass from `orpheus_stu::Types` plus any state
//! nodes in `data/game_graphs_174.json.gz`, then overlays the 70 non-trivial
//! 104319 wire codec layouts and `stec` flags.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Read,
    path::Path,
};

use flate2::read::GzDecoder;
use orpheus_stu::Types;
use serde_json::{Map, Value as Json, json};

use crate::{Install, Output, Result, asset_error};

pub const STATESCRIPT_CODECS: &str = "data/statescript_codecs_174.json";
const GAME_GRAPHS: &str = "data/game_graphs_174.json.gz";
const STU_STATESCRIPT_STATE: u32 = 0x7C37_840C;

const NON_TRIVIAL_STATES: &[(&str, &str, &str, bool)] = &[
    (
        "01D67FA0",
        "STUStatescriptStateShockwave",
        "shockwave",
        false,
    ),
    ("026ED8D3", "STU_026ED8D3", "026ED8D3", false),
    ("07AD90EE", "STU_07AD90EE", "hits", false),
    ("1B93D61B", "STU_1B93D61B", "link", false),
    ("239B1E64", "STU_239B1E64", "239B1E64", false),
    ("250A27EF", "STU_250A27EF", "subscript", false),
    ("25CBEFB0", "STU_25CBEFB0", "link", false),
    ("274FF373", "STU_274FF373", "link", false),
    ("2F07848F", "STU_2F07848F", "value_slot", true),
    ("33A46033", "STU_33A46033", "link", false),
    ("35E573E5", "STU_35E573E5", "link", false),
    ("3716E1D4", "STU_3716E1D4", "link", false),
    ("37D754C8", "STU_37D754C8", "subscript", false),
    ("38EE1100", "STU_38EE1100", "send", false),
    ("3BC72DE1", "STU_3BC72DE1", "link", false),
    ("41B3FC2B", "STU_41B3FC2B", "time16+s64", false),
    (
        "41E3C7A7",
        "STUStatescriptStateTrackTargets",
        "targets",
        false,
    ),
    ("43994F1B", "STU_43994F1B", "link", false),
    ("43DB06B1", "STU_43DB06B1", "none+u8", false),
    ("491F6FF1", "STU_491F6FF1", "stack_counter", false),
    ("4A67370F", "STU_4A67370F", "none+u16", false),
    ("4A91CB8C", "STU_4A91CB8C", "link", false),
    ("4BBC5D09", "STU_4BBC5D09", "start", false),
    ("4BD2E886", "STU_4BD2E886", "bit", false),
    ("4C96470A", "STU_4C96470A", "none+u8", false),
    ("4D076571", "STU_4D076571", "link", false),
    ("51BBFB1B", "STU_51BBFB1B", "link", false),
    ("531AE5E5", "STU_531AE5E5", "subscript", false),
    ("550D0C5C", "STU_550D0C5C", "hits", false),
    ("594C2D80", "STUStatescriptStateStack", "stack", false),
    (
        "6226036A",
        "STUStatescriptStateCombatModFilter",
        "link",
        false,
    ),
    ("63B7ADFD", "STU_63B7ADFD", "63B7ADFD", false),
    ("691BFA55", "STU_691BFA55", "counter2", true),
    ("6AE5D1A1", "STUStatescriptStateChaseVar", "chase", false),
    ("746F8777", "STU_746F8777", "two_vectors+s64", false),
    ("75D1C308", "STU_75D1C308", "link", false),
    ("75DE77A6", "STU_75DE77A6", "link", false),
    (
        "76F0CF47",
        "STUStatescriptStateBooleanSwitch",
        "switch",
        false,
    ),
    ("77E13026", "STU_77E13026", "hits", false),
    ("7CA2FBAF", "STU_7CA2FBAF", "counter2", false),
    ("818FAE46", "STU_818FAE46", "subscript", false),
    ("861D9015", "STU_861D9015", "861D9015", false),
    ("9028E035", "STU_9028E035", "link", false),
    ("9163D489", "STU_9163D489", "link", false),
    ("93B8758C", "STU_93B8758C", "link", false),
    ("96DB5529", "STU_96DB5529", "link", false),
    ("96F1DBCF", "STU_96F1DBCF", "flags13", false),
    ("9935FBC8", "STU_9935FBC8", "linked_target", false),
    ("99B885B8", "STUStatescriptStateBlinkEffect", "blink", false),
    (
        "9D6CF8AC",
        "STUStatescriptStateGameMessageEntry",
        "message",
        false,
    ),
    ("9E3A8497", "STU_9E3A8497", "9E3A8497", false),
    ("A875CA49", "STU_A875CA49", "link", false),
    ("A97E6999", "STU_A97E6999", "stack", false),
    ("AA6ADB38", "STU_AA6ADB38", "link", false),
    ("ADE0C4CA", "STU_ADE0C4CA", "link", false),
    (
        "B480A974",
        "STUStatescriptStateLogicalButton",
        "button",
        true,
    ),
    ("B591EBFE", "STU_B591EBFE", "two_bits", false),
    ("B9898052", "STU_B9898052", "pulser", false),
    ("BEAB146F", "STU_BEAB146F", "link", false),
    ("C18969E1", "STU_C18969E1", "hits", false),
    ("C38B92B4", "STUStatescriptStateAbility", "ability", false),
    ("C72FF969", "STU_C72FF969", "C72FF969", false),
    ("CA60E86E", "STUStatescriptStateAnim", "anim", false),
    ("D74D4F47", "STU_D74D4F47", "frames", false),
    ("E3C424E1", "STU_E3C424E1", "link", false),
    ("E3E443AD", "STU_E3E443AD", "link", false),
    ("E4A30BCF", "STU_E4A30BCF", "link", false),
    (
        "EED6D952",
        "STUStatescriptStateWeaponVolley",
        "volley",
        true,
    ),
    ("F43F04CA", "STU_F43F04CA", "link", false),
    ("F4BB90EA", "STU_F4BB90EA", "link", false),
];

pub fn derive(_install: &Install, out: &Path) -> Result<Vec<Output>> {
    let types = Types::get();
    let mut known_names: BTreeMap<String, String> = BTreeMap::new();
    for class in types.classes() {
        let named_direct_state = class.hash == STU_STATESCRIPT_STATE
            || (!class.name.starts_with("STU_")
                && class.parent.is_some_and(|p| {
                    types
                        .class(p)
                        .is_some_and(|parent| !parent.name.starts_with("STU_"))
                })
                && types.is_a(class.hash, STU_STATESCRIPT_STATE));
        if named_direct_state {
            known_names.insert(format!("{:08X}", class.hash), class.name.to_owned());
        }
    }

    let non_trivial_by_name: HashMap<&str, &str> = NON_TRIVIAL_STATES
        .iter()
        .map(|&(hash, name, _, _)| (name, hash))
        .collect();
    let mut seen_names: HashSet<String> = known_names.values().cloned().collect();
    for &(_, name, _, _) in NON_TRIVIAL_STATES {
        seen_names.insert(name.to_owned());
    }

    let graphs_path = out.join(GAME_GRAPHS);
    if graphs_path.is_file() {
        let bytes = fs::read(&graphs_path)?;
        let mut text = Vec::new();
        GzDecoder::new(bytes.as_slice()).read_to_end(&mut text)?;
        let bundle: Json = serde_json::from_slice(&text)
            .map_err(|e| asset_error(format!("{}: {e}", graphs_path.display())))?;
        for graph in bundle
            .get("graphs")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            for node in graph
                .get("nodes")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
            {
                if node.get("state").is_none_or(Json::is_null) {
                    continue;
                }
                if let Some(cls) = node.get("class").and_then(Json::as_str) {
                    if !cls.is_empty() && !seen_names.contains(cls) {
                        known_names
                            .entry(crc32_stu_name(cls))
                            .or_insert_with(|| cls.to_owned());
                        seen_names.insert(cls.to_owned());
                    }
                }
            }
        }
    }

    let mut classes: BTreeMap<String, Json> = BTreeMap::new();
    for (hash, name) in known_names {
        if non_trivial_by_name
            .get(name.as_str())
            .is_some_and(|&expected| expected != hash)
        {
            continue;
        }
        classes.insert(
            hash,
            json!({
                "name": name,
                "stec": false,
                "codec": "none",
                "layout": [],
                "status": "VERIFIED",
            }),
        );
    }

    for &(hash, name, codec, stec) in NON_TRIVIAL_STATES {
        let (status, layout) = codec_layout(codec);
        classes.insert(
            hash.to_owned(),
            json!({
                "name": name,
                "stec": stec,
                "codec": codec,
                "layout": layout,
                "status": status,
            }),
        );
    }

    let verified = classes
        .values()
        .filter(|row| row["status"].as_str() == Some("VERIFIED"))
        .count();
    let unverified = classes.len() - verified;
    let stec: Vec<String> = classes
        .iter()
        .filter(|(_, row)| row["stec"].as_bool() == Some(true))
        .map(|(h, _)| h.clone())
        .collect();

    let classes_obj: Map<String, Json> = classes.into_iter().collect();
    let table = json!({
        "build": 104319,
        "generator": "scripts/runtime_statescript_codecs.py",
        "stec": stec,
        "classes": classes_obj,
        "counts": {
            "VERIFIED": verified,
            "UNVERIFIED": unverified,
        },
    });
    Ok(vec![Output::json_compact(STATESCRIPT_CODECS, &table)])
}

fn crc32_stu_name(name: &str) -> String {
    if let Some(hex) = name.strip_prefix("STU_") {
        if hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return hex.to_ascii_uppercase();
        }
    }
    format!("{:08X}", ieee_crc32(name.as_bytes()))
}

fn ieee_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn bits(f: &str, n: u32, block: Option<&str>) -> Json {
    match block {
        Some(b) => json!({"op": "bits", "n": n, "f": f, "block": b}),
        None => json!({"op": "bits", "n": n, "f": f}),
    }
}

fn f32_op(f: &str) -> Json {
    json!({"op": "f32", "f": f})
}

fn w_u16(f: &str) -> Json {
    json!({"op": "w_u16", "f": f})
}

fn var_b(f: &str) -> Json {
    json!({"op": "var_b", "f": f})
}

fn signed_var(f: &str) -> Json {
    json!({"op": "signed_var", "f": f})
}

fn entity(f: &str) -> Json {
    json!({"op": "entity_id", "f": f})
}

fn value_op(f: &str) -> Json {
    json!({"op": "value", "f": f})
}

fn link_op() -> Json {
    json!({"op": "link", "f": "link"})
}

fn when(cond: &str, then: Vec<Json>, otherwise: Vec<Json>) -> Json {
    json!({"op": "if", "c": cond, "then": then, "else": otherwise})
}

fn repeat(count: Json, f: &str, body: Vec<Json>) -> Json {
    json!({"op": "repeat", "count": count, "f": f, "body": body})
}

fn stack_ops() -> Vec<Json> {
    vec![when(
        "H",
        vec![bits("top", 1, None), bits("under", 1, None)],
        vec![],
    )]
}

fn time_op() -> Json {
    when(
        "has_time",
        vec![
            bits("time_set", 1, None),
            when("time_set", vec![var_b("time")], vec![]),
        ],
        vec![],
    )
}

fn extra_ops() -> Vec<Json> {
    vec![
        entity("entity"),
        bits("has_extra", 1, None),
        when("has_extra", vec![var_b("extra")], vec![]),
    ]
}

fn codec_layout(codec: &str) -> (&'static str, Json) {
    match codec {
        "none" => ("VERIFIED", json!([])),
        "026ED8D3" | "9E3A8497" | "C72FF969" => ("UNVERIFIED", Json::Null),
        "239B1E64" => ("VERIFIED", json!([var_b("value"), bits("flag", 1, None)])),
        "63B7ADFD" => (
            "VERIFIED",
            json!([
                bits("a", 1, None),
                when("a", vec![bits("b", 1, None), var_b("value")], vec![]),
            ]),
        ),
        "861D9015" => (
            "VERIFIED",
            json!([
                bits("a", 1, None),
                when(
                    "a",
                    vec![
                        bits("v0", 16, None),
                        bits("v1", 16, None),
                        bits("v2", 32, None),
                        bits("v3", 32, None),
                        bits("v4", 32, None),
                        bits("v5", 16, None),
                        bits("v6", 16, None),
                        bits("has_entity", 1, None),
                        when("has_entity", extra_ops(), vec![]),
                        bits("g", 1, None),
                    ],
                    vec![],
                ),
            ]),
        ),
        "ability" => (
            "VERIFIED",
            json!([
                bits("flags", 8, Some("7EEFB57A")),
                link_op(),
                bits("has_cur", 1, None),
                when(
                    "has_cur",
                    vec![
                        f32_op("cur"),
                        bits("has_rate", 1, None),
                        when("has_rate", vec![f32_op("rate")], vec![]),
                        var_b("t"),
                    ],
                    vec![],
                ),
            ]),
        ),
        "anim" => (
            "VERIFIED",
            json!([
                link_op(),
                bits("counter", 3, None),
                bits("has_time", 1, None),
                time_op(),
            ]),
        ),
        "bit" => ("VERIFIED", json!([bits("value", 1, None)])),
        "blink" => (
            "VERIFIED",
            json!([when("!H", vec![bits("value", 32, None)], vec![])]),
        ),
        "button" => (
            "VERIFIED",
            json!([when("H", vec![bits("counter", 4, None)], vec![])]),
        ),
        "chase" => (
            "VERIFIED",
            json!([
                bits("vector", 1, None),
                bits("has_remaining", 1, None),
                bits("reached", 1, None),
                f32_op("x"),
                when("vector", vec![f32_op("y"), f32_op("z")], vec![]),
                when(
                    "has_remaining",
                    vec![
                        bits("big", 1, None),
                        when(
                            "big",
                            vec![bits("remaining", 32, None)],
                            vec![bits("remaining", 16, None)],
                        ),
                    ],
                    vec![],
                ),
                bits("has_last", 1, None),
                when("has_last", vec![var_b("t")], vec![]),
            ]),
        ),
        "counter2" => ("VERIFIED", json!([bits("counter", 2, None)])),
        "flags13" => (
            "VERIFIED",
            json!([
                bits("low", 6, None),
                bits("more", 1, None),
                when("more", vec![bits("high", 7, None)], vec![]),
            ]),
        ),
        "frames" => ("VERIFIED", json!([bits("target", 32, Some("3D70B9F1"))])),
        "hits" => (
            "VERIFIED",
            json!([
                w_u16("n"),
                repeat(
                    json!("n"),
                    "hits",
                    vec![
                        value_op("value"),
                        entity("entity"),
                        when("valid:entity", vec![var_b("extra")], vec![]),
                        w_u16("w"),
                        bits("a", 1, None),
                        bits("b", 1, None),
                    ],
                ),
                bits("flag", 1, None),
            ]),
        ),
        "link" => ("VERIFIED", json!([link_op()])),
        "linked_target" => (
            "VERIFIED",
            json!([
                link_op(),
                when(
                    "H&full",
                    vec![
                        bits("has_entity", 1, None),
                        when("has_entity", vec![entity("entity")], vec![]),
                        repeat(
                            json!(7),
                            "values",
                            vec![
                                bits("set", 1, None),
                                when("set", vec![f32_op("value")], vec![]),
                            ],
                        ),
                    ],
                    vec![],
                ),
            ]),
        ),
        "message" => (
            "VERIFIED",
            json!([
                when(
                    "H",
                    vec![
                        bits("has_sender", 1, None),
                        when(
                            "has_sender",
                            vec![bits("sender_kind", 1, None), var_b("sender")],
                            vec![],
                        ),
                    ],
                    vec![],
                ),
                bits("stacked", 1, None),
            ]),
        ),
        "none+u8" => ("VERIFIED", json!([bits("m_B4802CE3", 8, Some("B4802CE3"))])),
        "none+u16" => (
            "VERIFIED",
            json!([bits("m_AE2D8911", 16, Some("AE2D8911"))]),
        ),
        "pulser" => (
            "VERIFIED",
            json!([bits("fresh", 1, None), bits("count", 8, None)]),
        ),
        "send" => (
            "VERIFIED",
            json!([
                bits("has_reply", 1, None),
                when("has_reply", vec![w_u16("reply")], vec![]),
            ]),
        ),
        "shockwave" => (
            "VERIFIED",
            json!([
                bits("has_list", 1, None),
                when(
                    "has_list",
                    vec![
                        w_u16("n"),
                        repeat(
                            json!("n"),
                            "items",
                            vec![w_u16("a"), bits("b", 16, None), bits("c", 32, None)],
                        ),
                        f32_op("f"),
                    ],
                    vec![],
                ),
            ]),
        ),
        "stack" => ("VERIFIED", Json::Array(stack_ops())),
        "stack_counter" => {
            let mut ops = stack_ops();
            ops.push(w_u16("counter"));
            ("VERIFIED", Json::Array(ops))
        }
        "start" => (
            "VERIFIED",
            json!([when("H", vec![signed_var("t")], vec![])]),
        ),
        "subscript" => (
            "VERIFIED",
            json!([when(
                "H",
                vec![w_u16("child"), bits("flag", 1, None)],
                vec![]
            )]),
        ),
        "switch" => ("VERIFIED", json!([bits("current", 1, None)])),
        "targets" => (
            "VERIFIED",
            json!([
                bits("has_list", 1, None),
                when(
                    "has_list",
                    vec![
                        w_u16("n"),
                        repeat(
                            json!("n"),
                            "targets",
                            vec![bits("entity", 32, None), var_b("age")],
                        ),
                    ],
                    vec![],
                ),
            ]),
        ),
        "time16+s64" => (
            "VERIFIED",
            json!([
                bits("m_0007BF47", 64, Some("0007BF47")),
                bits("time", 16, None),
            ]),
        ),
        "two_bits" => (
            "VERIFIED",
            json!([
                bits("a", 1, None),
                when("!a", vec![bits("b", 1, None)], vec![]),
            ]),
        ),
        "two_vectors+s64" => (
            "VERIFIED",
            json!([
                bits("m_0007BF47", 64, Some("0007BF47")),
                bits("a", 1, None),
                bits("b", 1, None),
                when("b", vec![repeat(json!(6), "v", vec![f32_op("x")])], vec![],),
            ]),
        ),
        "value_slot" => (
            "VERIFIED",
            json!([bits("which", 1, None), bits("value", 32, None)]),
        ),
        "volley" => (
            "VERIFIED",
            json!([
                when(
                    "H",
                    vec![
                        signed_var("t1"),
                        bits("has_offset", 1, None),
                        when(
                            "has_offset",
                            vec![signed_var("offset"), w_u16("subindex")],
                            vec![],
                        ),
                    ],
                    vec![],
                ),
                bits("has_volleys", 1, None),
                when("has_volleys", vec![w_u16("volleys")], vec![]),
                bits("counter", 6, None),
            ]),
        ),
        other => unreachable!("unknown statescript codec family {other}"),
    }
}
