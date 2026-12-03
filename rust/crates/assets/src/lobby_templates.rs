//! Clean-room synthesis of `data/retail_templates.json` directly from 104319 schemas
//! and derived catalogs (`scripts/runtime_lobby_templates.py` pure-Rust port).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::Path,
};

use orpheus_stu::{Object, Value};
use serde_json::{Map as JsonMap, Value as JsonValue, json};

use crate::{
    Install, Output, Result, arcade_cards, asset_error, client, guid_from_parts, heroes, lists,
};

pub const RETAIL_TEMPLATES: &str = "data/retail_templates.json";

const HERO_TYPE: u16 = 0x075;

// Protocol CRCs matching rust/src/retail_templates.rs & lobby modules.
const ARCADE: &str = "00A8654E";
const CONFIG: &str = "1732EBF2";
const LOBBY: &str = "1A9879A4";
const CUSTOM_GAMES: &str = "21286B49";
const RANKED: &str = "2372A2E8";
const HERO_CATALOG: &str = "70E5A247";
const PROGRESSION: &str = "779A8581";
const MODE_RULES: &str = "B9DCA497";
const FRIENDS: &str = "F470E2AB";
const IN_CONNECT: &str = "F5FF548A";

// Protocol constants used by rust/src/lobby_ranked.rs & lobby_presence.rs.
const CARD_BASE: u64 = 0x0630_0000_0000_0000;
const QUICK_PLAY: u64 = CARD_BASE | 0xED;
const ROLE_QUEUE: u64 = CARD_BASE | 0x1B3;
const OPEN_QUEUE: u64 = CARD_BASE | 0x1B4;
const COMPETITIVE_CTF: u64 = CARD_BASE | 0x1C3;
const LUCIO_CUP: u64 = CARD_BASE | 0x1AD;
const TANK: u64 = 0x0D80_0000_0000_0850;
const DAMAGE: u64 = 0x0D80_0000_0000_084E;
const SUPPORT: u64 = 0x0D80_0000_0000_0851;
const PC_PLATFORM: u64 = 15_959_616;
const PC_POOL: u64 = 16_025_156;
const CURRENT_SEASON: u64 = 32;
const SUPPORTED_BUILDS_KEY: u64 = 0x0422_7E56;
const CLIENT_BUILD: u64 = 104_319;

const RETAIL_ACCOUNT: u64 = 0x425A_E13F;
const RETAIL_APP_ACCOUNT: u64 = 0x3A16_9DEF;
const RETAIL_PRO_ACCOUNT: u64 = 0x3A16_9E4C;
const REDACTED_NAME: &str = "XXXXXXXXXXXXXXX";
const PRESENCE_PROGRAM: u64 = 16_974;
const ACCOUNT_HIGH: u64 = 0x0100_0000_0000_0000;
const GAME_ACCOUNT_HIGH: u64 = 0x0200_0001_0050_726F;

const DEFAULT_SPRAY: u64 = 0x0250_0000_0000_008D;
const PRELOAD_SHARED_ASSET: u64 = 0x0308_0000_0000_0001;
const NO_UNLOCK_LEVEL: u64 = 65_535;
const TUTORIAL_MODE_GUID: &str = "000000000019.0C5";
const PRACTICE_RANGE_MODE_GUID: &str = "000000000018.0C5";

const SR_TIER_RANGES: [(u64, u64); 7] = [
    (1, 1499),
    (1500, 1999),
    (2000, 2499),
    (2500, 2999),
    (3000, 3499),
    (3500, 3999),
    (4000, 5000),
];

const SEASON32_MAPS: &[u64] = &[
    576_460_752_303_423_579,
    576_460_752_303_423_700,
    576_460_752_303_423_845,
    576_460_752_303_423_876,
    576_460_752_303_423_956,
    576_460_752_303_423_963,
    576_460_752_303_424_175,
    576_460_752_303_424_195,
    576_460_752_303_424_695,
    576_460_752_303_424_955,
    576_460_752_303_425_122,
    576_460_752_303_425_133,
    576_460_752_303_425_165,
    576_460_752_303_425_182,
    576_460_752_303_425_366,
    576_460_752_303_425_374,
    576_460_752_303_425_506,
    576_460_752_303_425_649,
    576_460_752_303_426_116,
];

struct SeasonSpec {
    season: u64,
    parent: u64,
    children: &'static [u64],
    title: u64,
    subtitle: u64,
    banner: u64,
    tier_rewards: [u64; 7],
    placement_rewards: [u64; 2],
    top500_rewards: [u64; 2],
    maps: &'static [u64],
    dates: [u64; 4],
    top500_min: u64,
    placements: u64,
}

fn season_spec(card_id: u64) -> Option<SeasonSpec> {
    match card_id {
        ROLE_QUEUE => Some(SeasonSpec {
            season: CURRENT_SEASON,
            parent: 0,
            children: &[OPEN_QUEUE],
            title: 0x0DE0_0000_0001_477E,
            subtitle: 0x0DE0_0000_0001_477F,
            banner: 0x0C00_0000_0000_B32E,
            tier_rewards: [
                166_633_186_212_719_201,
                166_633_186_212_719_207,
                166_633_186_212_719_203,
                166_633_186_212_719_206,
                166_633_186_212_719_202,
                166_633_186_212_719_205,
                166_633_186_212_719_204,
            ],
            placement_rewards: [166_633_186_212_728_546, 166_633_186_212_728_544],
            top500_rewards: [166_633_186_212_728_547, 166_633_186_212_728_545],
            maps: SEASON32_MAPS,
            dates: [
                1_517_008_453_632,
                1_518_887_501_824,
                1_525_195_735_040,
                1_525_195_735_040,
            ],
            top500_min: 25,
            placements: 5,
        }),
        OPEN_QUEUE => Some(SeasonSpec {
            season: 0,
            parent: ROLE_QUEUE,
            children: &[],
            title: 0x0DE0_0000_0001_4780,
            subtitle: 0x0DE0_0000_0001_4781,
            banner: 0x0C00_0000_0000_B32E,
            tier_rewards: [
                166_633_186_212_713_103,
                166_633_186_212_713_108,
                166_633_186_212_713_106,
                166_633_186_212_713_107,
                166_633_186_212_713_104,
                166_633_186_212_713_109,
                166_633_186_212_713_105,
            ],
            placement_rewards: [166_633_186_212_728_546, 166_633_186_212_728_544],
            top500_rewards: [166_633_186_212_728_547, 166_633_186_212_728_545],
            maps: SEASON32_MAPS,
            dates: [
                1_517_008_453_632,
                1_518_887_501_824,
                1_525_195_735_040,
                1_525_195_735_040,
            ],
            top500_min: 50,
            placements: 10,
        }),
        COMPETITIVE_CTF => Some(SeasonSpec {
            season: 0,
            parent: 0,
            children: &[],
            title: 0,
            subtitle: 0,
            banner: 0,
            tier_rewards: [
                166_633_186_212_714_148,
                166_633_186_212_714_149,
                166_633_186_212_714_150,
                166_633_186_212_714_151,
                166_633_186_212_714_152,
                166_633_186_212_714_153,
                166_633_186_212_714_154,
            ],
            placement_rewards: [166_633_186_212_728_677, 166_633_186_212_728_678],
            top500_rewards: [166_633_186_212_728_676, 166_633_186_212_728_675],
            maps: &[
                576_460_752_303_425_334,
                576_460_752_303_425_342,
                576_460_752_303_425_349,
                576_460_752_303_425_357,
                576_460_752_303_425_441,
                576_460_752_303_426_170,
                576_460_752_303_426_182,
            ],
            dates: [
                1_519_558_590_464,
                1_520_632_332_288,
                1_522_645_598_208,
                1_522_645_598_208,
            ],
            top500_min: 50,
            placements: 10,
        }),
        LUCIO_CUP => Some(SeasonSpec {
            season: 0,
            parent: 0,
            children: &[],
            title: 0,
            subtitle: 0,
            banner: 0,
            tier_rewards: [
                166_633_186_212_713_061,
                166_633_186_212_713_067,
                166_633_186_212_713_063,
                166_633_186_212_713_066,
                166_633_186_212_713_062,
                166_633_186_212_713_065,
                166_633_186_212_713_064,
            ],
            placement_rewards: [166_633_186_212_728_213, 166_633_186_212_728_215],
            top500_rewards: [166_633_186_212_728_214, 166_633_186_212_728_212],
            maps: &[
                576_460_752_303_425_203,
                576_460_752_303_426_780,
                576_460_752_303_426_795,
            ],
            dates: [
                1_475_933_634_560,
                1_476_873_158_656,
                1_479_020_642_304,
                1_479_020_642_304,
            ],
            top500_min: 50,
            placements: 10,
        }),
        _ => None,
    }
}

fn load_or_derive(
    install: &Install,
    out: &Path,
    relative: &str,
    fallback: fn(&Install, &Path) -> Result<Vec<Output>>,
) -> Result<JsonValue> {
    let path = out.join(relative);
    if path.is_file() {
        let text = fs::read_to_string(&path)?;
        let clean = text.strip_prefix('\u{feff}').unwrap_or(&text);
        return serde_json::from_str(clean).map_err(|e| asset_error(format!("{relative}: {e}")));
    }
    for item in fallback(install, out)? {
        if item.path == relative {
            return serde_json::from_slice(&item.bytes)
                .map_err(|e| asset_error(format!("{relative}: {e}")));
        }
    }
    Err(asset_error(format!(
        "fallback derivation did not produce {relative}"
    )))
}

pub fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    let schemas = load_or_derive(install, out, client::LOBBY_SCHEMAS, client::derive)?;
    let extracted_heroes = load_or_derive(install, out, lists::EXTRACTED_HEROES, lists::derive)?;
    let extracted_maps = load_or_derive(install, out, lists::EXTRACTED_MAPS, lists::derive)?;
    let extracted_items = load_or_derive(install, out, lists::EXTRACTED_ITEMS, lists::derive)?;
    let extracted_general = load_or_derive(
        install,
        out,
        lists::EXTRACTED_GENERAL_UNLOCKS,
        lists::derive,
    )?;
    let game_heroes = load_or_derive(install, out, heroes::GAME_HEROES, heroes::derive)?;
    let arcade_cards_doc = load_or_derive(
        install,
        out,
        arcade_cards::ARCADE_CARDS,
        arcade_cards::derive,
    )?;

    let (heroes_preload, skins_preload, maps_preload) = preload_guids(
        install,
        &extracted_heroes,
        &extracted_maps,
        &extracted_items,
        &game_heroes,
    );

    let mut arcade_39802 = schema_msg(&schemas, ARCADE, 39802);
    let arcade_inner = field_by_off(&schemas[ARCADE]["39802"], 0x78)
        .and_then(|f| f.get("fields"))
        .and_then(JsonValue::as_array)
        .ok_or_else(|| asset_error("missing ARCADE:39802 +0x78 fields"))?;
    let comp_card_schema = field_by_off_slice(arcade_inner, 0xD0)
        .and_then(|f| f.get("fields"))
        .and_then(JsonValue::as_array)
        .ok_or_else(|| asset_error("missing ARCADE:39802 +0xD0 fields"))?;

    let mut quick_play_card = default_struct(comp_card_schema);
    quick_play_card.insert("+0x0".into(), json!(QUICK_PLAY));
    for flag in ["+0xA8", "+0xAB", "+0xAC", "+0xAD", "+0xAE", "+0xAF"] {
        if quick_play_card.contains_key(flag) {
            quick_play_card.insert(flag.into(), json!(true));
        }
    }
    if let Some(inner_obj) = arcade_39802
        .get_mut("+0x78")
        .and_then(JsonValue::as_object_mut)
    {
        inner_obj.insert("+0x18".into(), JsonValue::Object(quick_play_card));
        let mut main_comp_card = default_struct(comp_card_schema);
        main_comp_card.insert("+0x0".into(), json!(ROLE_QUEUE));
        main_comp_card.insert("+0x88".into(), json!([OPEN_QUEUE]));
        for flag in ["+0xA8", "+0xA9"] {
            if main_comp_card.contains_key(flag) {
                main_comp_card.insert(flag.into(), json!(true));
            }
        }
        let mut open_comp_card = default_struct(comp_card_schema);
        open_comp_card.insert("+0x0".into(), json!(OPEN_QUEUE));
        open_comp_card.insert("+0x80".into(), json!(ROLE_QUEUE));
        inner_obj.insert(
            "+0xD0".into(),
            JsonValue::Array(vec![
                JsonValue::Object(main_comp_card),
                JsonValue::Object(open_comp_card),
            ]),
        );
    }

    let mut lobby_20814 = schema_msg(&schemas, LOBBY, 20814);
    if lobby_20814.contains_key("+0x79") {
        lobby_20814.insert("+0x79".into(), json!(true));
    }

    let mut lobby_20813 = schema_msg(&schemas, LOBBY, 20813);
    if lobby_20813.contains_key("+0x80") {
        lobby_20813.insert("+0x80".into(), json!(20));
    }
    if lobby_20813.contains_key("+0x88") {
        lobby_20813.insert("+0x88".into(), json!(0.3));
    }
    if lobby_20813.contains_key("+0x90") {
        lobby_20813.insert("+0x90".into(), json!(0.2));
    }

    let prog_24300 = build_progression(&schemas, &extracted_general)?;
    let hero_24900 =
        build_hero_catalog(&schemas, &game_heroes, &extracted_heroes, &extracted_items)?;
    let custom_23301 = build_custom_games_maps(&extracted_maps)?;
    let ranked_36300 = build_ranked_state(&schemas)?;

    let mut server: Vec<JsonValue> = vec![
        json!([IN_CONNECT, 20504, {"+0x78": [], "+0x90": []}]),
        json!([IN_CONNECT, 20505, {
            "+0x78": heroes_preload,
            "+0x90": skins_preload,
            "+0xA8": maps_preload,
            "+0xC0": [PRELOAD_SHARED_ASSET],
        }]),
        json!([PROGRESSION, 24300, prog_24300]),
        json!([HERO_CATALOG, 24900, hero_24900]),
    ];
    if let Some(custom) = custom_23301 {
        server.push(json!([CUSTOM_GAMES, 23301, custom]));
    }
    server.extend([
        json!([MODE_RULES, 27202, {"+0x78": [], "+0x90": [], "+0xA8": [], "+0xC0": []}]),
        json!([LOBBY, 20814, JsonValue::Object(lobby_20814)]),
        json!([LOBBY, 20806, JsonValue::Object(schema_msg(&schemas, LOBBY, 20806))]),
        json!([LOBBY, 20813, JsonValue::Object(lobby_20813)]),
        json!([LOBBY, 20821, JsonValue::Object(schema_msg(&schemas, LOBBY, 20821))]),
        json!([ARCADE, 39802, JsonValue::Object(arcade_39802)]),
        json!([ARCADE, 39804, {"+0x78": arcade_busy(&arcade_cards_doc)}]),
        json!([CONFIG, 36600, {"+0x78": [{"+0x0": SUPPORTED_BUILDS_KEY, "+0x8": format!("[{CLIENT_BUILD}]")}]}]),
        json!([CONFIG, 36603, JsonValue::Object(schema_msg(&schemas, CONFIG, 36603))]),
        json!([CONFIG, 36602, {"+0x78": 1_700_000_000u64}]),
        json!([LOBBY, 20805, JsonValue::Object(schema_msg(&schemas, LOBBY, 20805))]),
        json!([RANKED, 36300, ranked_36300]),
    ]);
    server.extend(build_presence_messages());

    let corpus = json!({
        "format": 1,
        "description": "Clean-room synthesized 104319 lobby message templates derived from local schemas and catalogs.",
        "server": server,
    });

    Ok(vec![Output::json_compact(RETAIL_TEMPLATES, &corpus)])
}

fn varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let chunk = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            out.push(chunk | 0x80);
        } else {
            out.push(chunk);
            return out;
        }
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn pb_field_key(group: u64, field_id: u64) -> String {
    let mut buf = Vec::new();
    for (num, val) in [(1u64, PRESENCE_PROGRAM), (2, group), (3, field_id), (4, 0)] {
        buf.extend(varint(num << 3));
        buf.extend(varint(val));
    }
    hex_lower(&buf)
}

fn pb_bool_variant(flag: bool) -> String {
    hex_lower(&[0x10, u8::from(flag)])
}

fn pb_int_variant(val: u64) -> String {
    let mut buf = vec![0x18];
    buf.extend(varint(val));
    hex_lower(&buf)
}

fn pb_str_variant(text: &str) -> String {
    let raw = text.as_bytes();
    let mut buf = vec![0x2A];
    buf.extend(varint(raw.len() as u64));
    buf.extend_from_slice(raw);
    hex_lower(&buf)
}

fn pb_entity_variant(high: u64, low: u64) -> String {
    let mut inner = Vec::with_capacity(18);
    inner.push(0x09);
    inner.extend_from_slice(&high.to_le_bytes());
    inner.push(0x11);
    inner.extend_from_slice(&low.to_le_bytes());
    let mut buf = vec![0x4A];
    buf.extend(varint(inner.len() as u64));
    buf.extend_from_slice(&inner);
    hex_lower(&buf)
}

fn presence_field(group: u64, field_id: u64, value_hex: String) -> JsonValue {
    json!({
        "+0x0": 0,
        "+0x8": { "$bytes": pb_field_key(group, field_id) },
        "+0x30": { "$bytes": value_hex },
    })
}

fn build_presence_messages() -> Vec<JsonValue> {
    let now_us = 1_700_000_000u64 * 1_000_000;
    let account_record = json!({
        "+0x0": {"+0x0": RETAIL_ACCOUNT, "+0x8": ACCOUNT_HIGH},
        "+0x10": {"+0x0": 0, "+0x8": 0},
        "+0x20": [
            presence_field(1, 1, pb_str_variant("ExampleUser")),
            presence_field(1, 4, pb_str_variant(&format!("{REDACTED_NAME}#0001"))),
            presence_field(1, 7, pb_bool_variant(false)),
            presence_field(1, 11, pb_bool_variant(false)),
            presence_field(1, 12, pb_bool_variant(false)),
            presence_field(1, 6, pb_int_variant(now_us)),
        ],
    });
    let app_record = json!({
        "+0x0": {"+0x0": RETAIL_APP_ACCOUNT, "+0x8": GAME_ACCOUNT_HIGH},
        "+0x10": {"+0x0": 0, "+0x8": 0},
        "+0x20": [
            presence_field(2, 1, pb_bool_variant(true)),
            presence_field(2, 2, pb_bool_variant(false)),
            presence_field(2, 3, pb_int_variant(now_us)),
            presence_field(2, 5, pb_entity_variant(ACCOUNT_HIGH, RETAIL_ACCOUNT)),
        ],
    });
    let pro_record = json!({
        "+0x0": {"+0x0": RETAIL_PRO_ACCOUNT, "+0x8": GAME_ACCOUNT_HIGH},
        "+0x10": {"+0x0": 0, "+0x8": 0},
        "+0x20": [
            presence_field(2, 1, pb_bool_variant(true)),
            presence_field(2, 2, pb_bool_variant(false)),
            presence_field(2, 3, pb_int_variant(now_us)),
            presence_field(2, 5, pb_entity_variant(ACCOUNT_HIGH, RETAIL_ACCOUNT)),
        ],
    });
    vec![
        json!([FRIENDS, 27113, {"+0x78": [account_record]}]),
        json!([FRIENDS, 27113, {"+0x78": [app_record]}]),
        json!([FRIENDS, 27113, {"+0x78": [pro_record]}]),
    ]
}

fn default_value(field: &JsonValue) -> JsonValue {
    let typ = field.get("type").and_then(JsonValue::as_u64).unwrap_or(0);
    if field
        .get("array")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
    {
        return JsonValue::Array(Vec::new());
    }
    let count = field.get("count").and_then(JsonValue::as_u64).unwrap_or(0) as usize;
    if count > 1 {
        let mut single_field = field.clone();
        if let Some(obj) = single_field.as_object_mut() {
            obj.insert("count".into(), json!(0));
            obj.insert("array".into(), json!(false));
        }
        let single = default_value(&single_field);
        return JsonValue::Array(vec![single; count]);
    }
    match typ {
        0 => json!(false),
        1..=9 => json!(0),
        10 | 11 => json!(0.0),
        12 | 13 => json!(""),
        14 => {
            let fields = field
                .get("fields")
                .and_then(JsonValue::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            JsonValue::Object(default_struct(fields))
        }
        15 => json!({"$bytes": ""}),
        _ => json!(0),
    }
}

fn default_struct(fields: &[JsonValue]) -> JsonMap<String, JsonValue> {
    let mut out = JsonMap::new();
    for f in fields {
        let off = f.get("off").and_then(JsonValue::as_u64).unwrap_or(0);
        out.insert(format!("+0x{off:X}"), default_value(f));
    }
    out
}

fn schema_msg(schemas: &JsonValue, crc: &str, msg_id: u32) -> JsonMap<String, JsonValue> {
    let Some(fields) = schemas
        .get(crc)
        .and_then(|p| p.get(msg_id.to_string()))
        .and_then(JsonValue::as_array)
    else {
        return JsonMap::new();
    };
    default_struct(fields)
}

fn field_by_off(arr_val: &JsonValue, off: u64) -> Option<&JsonValue> {
    field_by_off_slice(arr_val.as_array()?, off)
}

fn field_by_off_slice(fields: &[JsonValue], off: u64) -> Option<&JsonValue> {
    fields
        .iter()
        .find(|f| f.get("off").and_then(JsonValue::as_u64) == Some(off))
}

fn parse_guid(text: &str) -> Option<u64> {
    let s = text.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok();
    }
    let (idx, kind) = s.split_once('.')?;
    let kind_num = u16::from_str_radix(kind, 16).ok()?;
    let idx_num = u64::from_str_radix(idx, 16).ok()?;
    Some(guid_from_parts(kind_num, idx_num))
}

fn collect_skin_themes_from_stu_object(obj: &Object, skins: &mut BTreeSet<u64>) {
    for (_, val) in &obj.fields {
        collect_skin_themes_from_stu_value(val, skins);
    }
}

fn collect_skin_themes_from_stu_value(val: &Value, skins: &mut BTreeSet<u64>) {
    match val {
        Value::Guid(g) if (*g >> 48) == 0x0A50 => {
            skins.insert(*g);
        }
        Value::Object(obj) => collect_skin_themes_from_stu_object(obj, skins),
        Value::Array(items) => {
            for item in items {
                collect_skin_themes_from_stu_value(item, skins);
            }
        }
        _ => {}
    }
}

fn collect_unlock_skin_themes(node: &JsonValue, skins: &mut BTreeSet<u64>) {
    match node {
        JsonValue::Array(items) => {
            for entry in items {
                collect_unlock_skin_themes(entry, skins);
            }
        }
        JsonValue::Object(map) => {
            if map.contains_key("GUID") || map.contains_key("SkinThemeGUID") {
                if let Some(theme) = map.get("SkinThemeGUID").and_then(JsonValue::as_str) {
                    if let Some(g) = parse_guid(theme) {
                        if (g >> 48) == 0x0A50 {
                            skins.insert(g);
                        }
                    }
                }
            } else {
                for value in map.values() {
                    if value.is_array() || value.is_object() {
                        collect_unlock_skin_themes(value, skins);
                    }
                }
            }
        }
        _ => {}
    }
}

fn playable_heroes(game_heroes: &JsonValue, extracted_heroes: &JsonValue) -> Vec<u64> {
    if let Some(map) = game_heroes.as_object() {
        let guids: BTreeSet<u64> = map.keys().filter_map(|k| parse_guid(k)).collect();
        if !guids.is_empty() {
            return guids.into_iter().collect();
        }
    }
    if let Some(map) = extracted_heroes.as_object() {
        let guids: BTreeSet<u64> = map
            .iter()
            .filter_map(|(k, item)| {
                if !item
                    .get("IsHero")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false)
                {
                    return None;
                }
                let raw = item.get("GUID").and_then(JsonValue::as_str).unwrap_or(k);
                parse_guid(raw)
            })
            .collect();
        return guids.into_iter().collect();
    }
    Vec::new()
}

fn all_heroes(extracted_heroes: &JsonValue, game_heroes: &JsonValue) -> Vec<u64> {
    let mut guids = BTreeSet::new();
    if let Some(map) = extracted_heroes.as_object() {
        for (key, item) in map {
            let raw = item.get("GUID").and_then(JsonValue::as_str).unwrap_or(key);
            if let Some(g) = parse_guid(raw) {
                if (g >> 48) == 0x02E0 {
                    guids.insert(g);
                }
            }
        }
    }
    if guids.is_empty() {
        guids.extend(playable_heroes(game_heroes, extracted_heroes));
    }
    guids.into_iter().collect()
}

fn preload_guids(
    install: &Install,
    extracted_heroes: &JsonValue,
    extracted_maps: &JsonValue,
    extracted_items: &JsonValue,
    game_heroes: &JsonValue,
) -> (Vec<u64>, Vec<u64>, Vec<u64>) {
    let heroes = all_heroes(extracted_heroes, game_heroes);
    let mut maps = BTreeSet::new();
    if let Some(map) = extracted_maps.as_object() {
        for key in map.keys() {
            if let Some(g) = parse_guid(key) {
                if (g >> 48) == 0x0790 {
                    maps.insert(g);
                }
            }
        }
    }
    let mut skins = BTreeSet::new();
    collect_unlock_skin_themes(extracted_items, &mut skins);
    let hero_guids = install.guids(HERO_TYPE);
    for (_guid, result) in install.stu_all(&hero_guids) {
        let Ok(asset) = result else {
            continue;
        };
        for inst in asset.instances.iter().flatten() {
            collect_skin_themes_from_stu_object(inst, &mut skins);
        }
    }
    (
        heroes,
        skins.into_iter().collect(),
        maps.into_iter().collect(),
    )
}

fn arcade_busy(arcade_cards_doc: &JsonValue) -> Vec<JsonValue> {
    let Some(map) = arcade_cards_doc.as_object() else {
        return Vec::new();
    };
    let sorted_keys: BTreeSet<&str> = map.keys().map(String::as_str).collect();
    sorted_keys
        .into_iter()
        .filter_map(|key| {
            let stripped = key
                .strip_prefix("0x")
                .or_else(|| key.strip_prefix("0X"))
                .unwrap_or(key);
            let idx = u64::from_str_radix(stripped, 16).ok()?;
            Some(json!({"+0x0": CARD_BASE | idx, "+0x8": 0.5}))
        })
        .collect()
}

fn ranked_rating_entry(role: u64) -> JsonValue {
    json!({
        "+0x0": role,
        "+0x8": 0.0,
        "+0x10": PC_PLATFORM,
        "+0x14": PC_POOL,
        "+0x18": 0,
        "+0x1A": 0,
        "+0x1C": 0,
        "+0x1E": 0,
        "+0x20": 0,
        "+0x22": 0,
        "+0x23": 0,
        "+0x28": [],
        "+0x40": false,
    })
}

fn ranked_card(card_id: u64, roles: &[u64]) -> JsonValue {
    let ratings: Vec<JsonValue> = roles.iter().map(|&r| ranked_rating_entry(r)).collect();
    json!({
        "+0x0": ratings,
        "+0x18": card_id,
        "+0x20": 0.0,
        "+0x28": 0,
        "+0x2C": false,
    })
}

fn ranked_season_entry(schemas: &JsonValue, card_id: u64) -> Result<JsonValue> {
    let hist_schema = field_by_off(&schemas[RANKED]["36300"], 0x98)
        .and_then(|f| f.get("fields"))
        .and_then(JsonValue::as_array)
        .ok_or_else(|| asset_error("missing RANKED:36300 +0x98 schema"))?;
    let mut entry = default_struct(hist_schema);
    let spec = season_spec(card_id).ok_or_else(|| asset_error("unknown ranked season card"))?;
    let tiers: Vec<JsonValue> = spec
        .tier_rewards
        .iter()
        .zip(SR_TIER_RANGES.iter())
        .map(|(&reward, &(lo, hi))| json!({"+0x0": [reward], "+0x18": lo, "+0x1C": hi}))
        .collect();
    entry.insert("+0x0".into(), JsonValue::Array(tiers));
    entry.insert("+0x18".into(), json!(card_id));
    entry.insert("+0x20".into(), json!({"+0x0": spec.dates[0]}));
    entry.insert("+0x28".into(), json!({"+0x0": spec.dates[1]}));
    entry.insert("+0x30".into(), json!({"+0x0": spec.dates[2]}));
    entry.insert("+0x38".into(), json!({"+0x0": spec.dates[3]}));
    entry.insert("+0x40".into(), json!(spec.title));
    entry.insert("+0x48".into(), json!(spec.subtitle));
    entry.insert("+0x50".into(), json!(spec.placement_rewards));
    entry.insert("+0x68".into(), json!(spec.top500_rewards));
    entry.insert("+0xB8".into(), json!(spec.banner));
    entry.insert("+0xD8".into(), json!(spec.maps));
    entry.insert("+0xF0".into(), json!(spec.parent));
    entry.insert("+0xF8".into(), json!(spec.children));
    entry.insert("+0x110".into(), json!(spec.top500_min));
    entry.insert("+0x114".into(), json!(spec.placements));
    entry.insert("+0x118".into(), json!(spec.season));
    entry.insert("+0x11C".into(), json!(true));
    Ok(JsonValue::Object(entry))
}

fn build_ranked_state(schemas: &JsonValue) -> Result<JsonValue> {
    let cards = vec![
        ranked_card(ROLE_QUEUE, &[TANK, DAMAGE, SUPPORT]),
        ranked_card(OPEN_QUEUE, &[0]),
        ranked_card(COMPETITIVE_CTF, &[0]),
    ];
    let history = vec![
        ranked_season_entry(schemas, ROLE_QUEUE)?,
        ranked_season_entry(schemas, OPEN_QUEUE)?,
        ranked_season_entry(schemas, COMPETITIVE_CTF)?,
        ranked_season_entry(schemas, LUCIO_CUP)?,
    ];
    let running = vec![
        json!({"+0x0": ROLE_QUEUE, "+0x8": 2_592_000.0, "+0xC": true}),
        json!({"+0x0": OPEN_QUEUE, "+0x8": 2_592_000.0, "+0xC": true}),
        json!({"+0x0": COMPETITIVE_CTF, "+0x8": 2_592_000.0, "+0xC": true}),
    ];
    Ok(json!({
        "+0x78": ROLE_QUEUE,
        "+0x80": {"+0x0": cards},
        "+0x98": history,
        "+0xB0": running,
        "+0xC8": [ROLE_QUEUE, OPEN_QUEUE, COMPETITIVE_CTF, LUCIO_CUP],
    }))
}

fn store_price(unlock: &JsonValue, source: &str) -> u64 {
    let item_type = unlock.get("Type").and_then(JsonValue::as_str).unwrap_or("");
    let rarity = unlock
        .get("Rarity")
        .and_then(JsonValue::as_str)
        .unwrap_or("Common");
    let has_owl_cat = unlock
        .get("Categories")
        .and_then(JsonValue::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("OWL")));
    if source == "LevelUnlocks" {
        return 0;
    }
    if item_type == "WeaponSkin" {
        return 3000;
    }
    if unlock
        .get("EsportsTeam")
        .and_then(JsonValue::as_str)
        .is_some_and(|s| !s.is_empty())
        || has_owl_cat
    {
        return 100;
    }
    if source == "LootBoxesUnlocks" {
        if item_type == "Icon" {
            return 0;
        }
        return match rarity {
            "Common" => 25,
            "Rare" => 75,
            "Epic" => 250,
            "Legendary" => 1000,
            _ => 0,
        };
    }
    0
}

fn store_entry(
    guid: u64,
    unlock_level: u64,
    price: u64,
    starter: bool,
    lootbox_type: i64,
) -> JsonValue {
    json!({
        "+0x0": guid,
        "+0x8": 0,
        "+0x10": unlock_level,
        "+0x14": price,
        "+0x16": lootbox_type,
        "+0x17": starter,
    })
}

fn lootbox_type_id(entry: &JsonValue) -> Result<i64> {
    let Some(lb_type) = entry.get("LootBoxType").and_then(JsonValue::as_str) else {
        return Ok(-1);
    };
    if lb_type.is_empty() {
        return Ok(-1);
    }
    match lb_type {
        "Base" => Ok(0),
        "SummerGames" => Ok(1),
        "Halloween" => Ok(2),
        "Winter" => Ok(3),
        "LunarNewYear" => Ok(4),
        "Archives" => Ok(5),
        "Anniversary" => Ok(6),
        "Internal" => Ok(8),
        other => Err(asset_error(format!(
            "unknown LootBoxType {other:?} in LootBoxesUnlocks"
        ))),
    }
}

fn build_custom_games_maps(extracted_maps: &JsonValue) -> Result<Option<JsonValue>> {
    let Some(raw) = extracted_maps.as_object() else {
        return Err(asset_error("expected JSON object in extracted_maps.json"));
    };
    let mut by_key: HashMap<(String, Option<String>), u64> = HashMap::new();
    let mut practice_maps: BTreeSet<u64> = BTreeSet::new();
    for item in raw.values() {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(map_guid) = obj.get("MapGUID").and_then(JsonValue::as_str) else {
            continue;
        };
        if !map_guid.contains('.') {
            continue;
        }
        let Some(modes) = obj.get("GameModes").and_then(JsonValue::as_array) else {
            continue;
        };
        if modes.is_empty() {
            continue;
        }
        let disabled = obj.get("State").and_then(JsonValue::as_str) == Some("Disabled");
        let has_celebration = obj
            .get("CelebrationVariants")
            .and_then(JsonValue::as_array)
            .is_some_and(|a| !a.is_empty());
        if disabled && !has_celebration {
            continue;
        }
        let name = obj.get("Name").and_then(JsonValue::as_str).unwrap_or("");
        if name.is_empty() || name.starts_with("Menu/") {
            continue;
        }
        let mode_guids: HashSet<String> = modes
            .iter()
            .filter_map(|m| {
                m.get("GUID")
                    .and_then(JsonValue::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_uppercase)
            })
            .collect();
        if mode_guids.is_empty()
            || (mode_guids.len() == 1 && mode_guids.contains(TUTORIAL_MODE_GUID))
        {
            continue;
        }
        let Some(g) = parse_guid(map_guid) else {
            continue;
        };
        if (g >> 48) != 0x0800 {
            continue;
        }
        if mode_guids.contains(PRACTICE_RANGE_MODE_GUID) {
            practice_maps.insert(g);
        }
        let variant = obj
            .get("VariantName")
            .and_then(JsonValue::as_str)
            .map(str::to_owned);
        let key = (name.to_owned(), variant);
        by_key
            .entry(key)
            .and_modify(|prev| {
                if g < *prev {
                    *prev = g;
                }
            })
            .or_insert(g);
    }
    if by_key.is_empty() {
        return Err(asset_error(
            "extracted_maps.json produced no selectable custom-game maps",
        ));
    }
    let mut maps: Vec<u64> = by_key.into_values().collect();
    maps.sort_unstable();
    let practice: Vec<u64> = practice_maps.into_iter().collect();
    Ok(Some(json!({"+0x78": maps, "+0x90": practice})))
}

fn pick_default_unlock(candidates: &[(u64, String)]) -> u64 {
    if candidates.is_empty() {
        return 0;
    }
    for (guid, name) in candidates {
        let lower = name.trim().to_lowercase();
        if lower != "random" && lower != "随机" {
            return *guid;
        }
    }
    candidates[0].0
}

fn build_hero_catalog(
    schemas: &JsonValue,
    game_heroes: &JsonValue,
    extracted_heroes: &JsonValue,
    extracted_items: &JsonValue,
) -> Result<JsonValue> {
    let mut msg = schema_msg(schemas, HERO_CATALOG, 24900);
    let heroes = playable_heroes(game_heroes, extracted_heroes);
    let mut hero_names: HashMap<u64, String> = HashMap::new();
    if let Some(map) = extracted_heroes.as_object() {
        for (key, item) in map {
            let Some(name) = item.get("Name").and_then(JsonValue::as_str) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let raw = item.get("GUID").and_then(JsonValue::as_str).unwrap_or(key);
            if let Some(g) = parse_guid(raw) {
                hero_names.insert(g, name.to_owned());
            }
        }
    }

    let mut hero_records = Vec::new();
    let mut store_records = Vec::new();
    for hero in heroes {
        let groups = hero_names
            .get(&hero)
            .and_then(|name| extracted_items.get(name))
            .and_then(JsonValue::as_object);

        let mut defaults_guids: Vec<u64> = Vec::new();
        let mut by_type: BTreeMap<String, Vec<(u64, String)>> = BTreeMap::new();
        let mut store_entries: Vec<JsonValue> = Vec::new();
        let mut seen_store: HashSet<u64> = HashSet::new();

        if let Some(groups) = groups {
            if let Some(level_unlocks) = groups.get("LevelUnlocks").and_then(JsonValue::as_array) {
                for grp in level_unlocks {
                    let level = grp.get("Level").and_then(JsonValue::as_u64).unwrap_or(0);
                    if let Some(ulist) = grp.get("Unlocks").and_then(JsonValue::as_array) {
                        for u in ulist {
                            let Some(g) = u
                                .get("GUID")
                                .and_then(JsonValue::as_str)
                                .and_then(parse_guid)
                            else {
                                continue;
                            };
                            if (g >> 48) != 0x0250 {
                                continue;
                            }
                            if level == 0 {
                                if !defaults_guids.contains(&g) {
                                    defaults_guids.push(g);
                                }
                                let ty = u
                                    .get("Type")
                                    .and_then(JsonValue::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                let name = u
                                    .get("Name")
                                    .and_then(JsonValue::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                by_type.entry(ty).or_default().push((g, name));
                            }
                            if seen_store.insert(g) {
                                store_entries.push(store_entry(g, level, 0, level == 0, -1));
                            }
                        }
                    }
                }
            }
            for source in ["LootBoxesUnlocks", "OtherUnlocks", "UnknownUnlocks"] {
                let Some(entries) = groups.get(source).and_then(JsonValue::as_array) else {
                    continue;
                };
                for entry in entries {
                    let lb_type = if source == "LootBoxesUnlocks" {
                        lootbox_type_id(entry)?
                    } else {
                        -1
                    };
                    let ulist: Vec<&JsonValue> = match entry.get("Unlocks") {
                        Some(JsonValue::Array(arr)) => arr.iter().collect(),
                        Some(_) => Vec::new(),
                        None => vec![entry],
                    };
                    for u in ulist {
                        let Some(g) = u
                            .get("GUID")
                            .and_then(JsonValue::as_str)
                            .and_then(parse_guid)
                        else {
                            continue;
                        };
                        if (g >> 48) != 0x0250 {
                            continue;
                        }
                        if seen_store.insert(g) {
                            store_entries.push(store_entry(
                                g,
                                NO_UNLOCK_LEVEL,
                                store_price(u, source),
                                false,
                                lb_type,
                            ));
                        }
                    }
                }
            }
        }

        let default_skin =
            pick_default_unlock(by_type.get("Skin").map(Vec::as_slice).unwrap_or(&[]));
        let default_intro = pick_default_unlock(
            by_type
                .get("HighlightIntro")
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        );
        let default_pose =
            pick_default_unlock(by_type.get("VictoryPose").map(Vec::as_slice).unwrap_or(&[]));
        let default_weapon =
            pick_default_unlock(by_type.get("WeaponSkin").map(Vec::as_slice).unwrap_or(&[]));
        let default_voice =
            pick_default_unlock(by_type.get("VoiceLine").map(Vec::as_slice).unwrap_or(&[]));
        let default_emote =
            pick_default_unlock(by_type.get("Emote").map(Vec::as_slice).unwrap_or(&[]));

        defaults_guids.sort_unstable();
        let defaults_json: Vec<JsonValue> = defaults_guids
            .iter()
            .map(|&g| json!({"+0x0": g, "+0x8": true}))
            .collect();
        hero_records.push(json!({
            "+0x0": defaults_json,
            "+0x18": [],
            "+0x30": hero,
            "+0x38": default_skin,
            "+0x40": default_intro,
            "+0x48": default_pose,
            "+0x50": default_weapon,
            "+0x58": if !defaults_guids.is_empty() { json!([DEFAULT_SPRAY]) } else { json!([]) },
            "+0x70": if default_voice != 0 { json!([default_voice]) } else { json!([]) },
            "+0x88": if default_emote != 0 { json!([default_emote]) } else { json!([]) },
        }));
        store_records.push(json!({"+0x0": store_entries, "+0x18": hero}));
    }

    msg.insert("+0x78".into(), json!(1));
    msg.insert("+0x80".into(), JsonValue::Array(hero_records));
    msg.insert("+0x98".into(), JsonValue::Array(store_records));
    msg.insert("+0xB0".into(), json!([]));
    Ok(JsonValue::Object(msg))
}

fn build_progression(schemas: &JsonValue, extracted_general: &JsonValue) -> Result<JsonValue> {
    let mut prog = schema_msg(schemas, PROGRESSION, 24300);
    if prog.contains_key("+0x110") {
        prog.insert("+0x110".into(), json!(3000));
    }
    if prog.contains_key("+0x114") {
        prog.insert("+0x114".into(), json!(6000));
    }
    let Some(raw) = extracted_general.as_object() else {
        return Ok(JsonValue::Object(prog));
    };

    let mut default_account: Vec<u64> = Vec::new();
    let mut store_entries: Vec<JsonValue> = Vec::new();
    let mut seen_store: HashSet<u64> = HashSet::new();

    if let Some(additional) = raw.get("AdditionalUnlocks").and_then(JsonValue::as_array) {
        for grp in additional {
            let level = grp.get("Level").and_then(JsonValue::as_u64).unwrap_or(0);
            if let Some(ulist) = grp.get("Unlocks").and_then(JsonValue::as_array) {
                for u in ulist {
                    let Some(g) = u
                        .get("GUID")
                        .and_then(JsonValue::as_str)
                        .and_then(parse_guid)
                    else {
                        continue;
                    };
                    if (g >> 48) != 0x0250 {
                        continue;
                    }
                    if level == 0 && !default_account.contains(&g) {
                        default_account.push(g);
                    }
                    if seen_store.insert(g) {
                        store_entries.push(store_entry(g, level, 0, level == 0, -1));
                    }
                }
            }
        }
    }

    for source in ["LootBoxesUnlocks", "OtherUnlocks"] {
        let Some(entries) = raw.get(source).and_then(JsonValue::as_array) else {
            continue;
        };
        for entry in entries {
            let lb_type = if source == "LootBoxesUnlocks" {
                lootbox_type_id(entry)?
            } else {
                -1
            };
            let ulist: Vec<&JsonValue> = match entry.get("Unlocks") {
                Some(JsonValue::Array(arr)) => arr.iter().collect(),
                Some(_) => Vec::new(),
                None => vec![entry],
            };
            for u in ulist {
                let Some(g) = u
                    .get("GUID")
                    .and_then(JsonValue::as_str)
                    .and_then(parse_guid)
                else {
                    continue;
                };
                if (g >> 48) != 0x0250 {
                    continue;
                }
                if seen_store.insert(g) {
                    store_entries.push(store_entry(
                        g,
                        NO_UNLOCK_LEVEL,
                        store_price(u, source),
                        false,
                        lb_type,
                    ));
                }
            }
        }
    }

    default_account.sort_unstable();
    if let Some(inner) = prog.get_mut("+0x78").and_then(JsonValue::as_object_mut) {
        if inner.contains_key("+0x30") {
            let rows: Vec<JsonValue> = default_account
                .iter()
                .map(|&g| json!({"+0x0": g, "+0x8": true}))
                .collect();
            inner.insert("+0x30".into(), JsonValue::Array(rows));
        }
    }
    if let Some(inner) = prog.get_mut("+0xF8").and_then(JsonValue::as_object_mut) {
        if inner.contains_key("+0x0") {
            inner.insert("+0x0".into(), JsonValue::Array(store_entries));
        }
    }

    Ok(JsonValue::Object(prog))
}
