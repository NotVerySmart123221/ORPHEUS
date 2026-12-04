//! Pure-Rust derivation of:
//! - `data/game_heroes_174.json` (playable heroes: name, class, 0x003 gameplay entity)
//! - `data/game_stats_174.json` (Tab board player/hero stats and `0x062` display types)

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use orpheus_stu::{Asset, Object, Value};
use serde::Serialize;

use crate::{
    Install, Output, Result, asset_error, guid_from_parts, guid_hex,
    guid_names::nullable_guid_name, guid_type,
};

pub const GAME_HEROES: &str = "data/game_heroes_174.json";
pub const GAME_STATS: &str = "data/game_stats_174.json";

const HERO_TYPE: u16 = 0x075;
const ENTITY_TYPE: u16 = 0x003;
const STAT_TYPE: u16 = 0x062;
const GAMEMODE_TYPE: u16 = 0x0C5;
const GENERIC_SETTINGS_TYPE: u16 = 0x054;
const PLAYER_STATS_SETTINGS_INDEX: u64 = 0x51;

const STU_HERO: u32 = 0x7C34_57DC;
const STU_PLAYER_STATS: u32 = 0x1304_7F85;
const STU_STAT: u32 = 0xC7BA_A017;

#[derive(Serialize)]
struct GameHero {
    name: String,
    class: String,
    body: String,
}

#[derive(Serialize)]
struct StatGroup {
    default: Vec<(String, u64)>,
    modes: BTreeMap<String, Vec<(String, u64)>>,
}

#[derive(Serialize)]
struct GameStats {
    player: StatGroup,
    heroes: BTreeMap<String, StatGroup>,
    stats: BTreeMap<String, Option<i64>>,
}

fn extract_stat_entries(
    asset: &Asset,
    value: Option<&Value>,
    used: &mut BTreeSet<u64>,
) -> Vec<(String, u64)> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(entry) = asset.resolve(item) else {
            continue;
        };
        let stat = entry.guid("m_stat");
        if stat == 0 || guid_type(stat) != STAT_TYPE {
            continue;
        }
        let no_medal = entry.u64("m_60BFB2D1").unwrap_or(0);
        used.insert(stat);
        out.push((guid_hex(stat), no_medal));
    }
    out
}

fn extract_stat_group(
    asset: &Asset,
    root: &Object,
    default_field: &str,
    modes_field: &str,
    used: &mut BTreeSet<u64>,
) -> StatGroup {
    let default = extract_stat_entries(asset, root.get(default_field), used);
    let mut modes = BTreeMap::new();
    if let Some(Value::Array(items)) = root.get(modes_field) {
        for item in items {
            let Some(mode_entry) = asset.resolve(item) else {
                continue;
            };
            let mode = mode_entry.guid("m_gamemode");
            if mode == 0 || guid_type(mode) != GAMEMODE_TYPE {
                continue;
            }
            let Some(Value::Array(_)) = mode_entry.get("m_stats") else {
                continue;
            };
            let entries = extract_stat_entries(asset, mode_entry.get("m_stats"), used);
            modes.insert(guid_hex(mode), entries);
        }
    }
    StatGroup { default, modes }
}

pub fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    derive_with_progress(
        install,
        out,
        crate::ProgressCtx {
            step_index: 1,
            total_steps: 1,
            step_name: "heroes",
            sink: &crate::NoopProgress,
        },
    )
}

pub fn derive_with_progress(
    install: &Install,
    _out: &Path,
    progress: crate::ProgressCtx<'_>,
) -> Result<Vec<Output>> {
    let hero_guids = install.guids(HERO_TYPE);
    let total = hero_guids.len().max(1);
    progress.report(0, total, "hero catalogs");
    let hero_assets = install.stu_all(&hero_guids);

    let mut game_heroes = BTreeMap::new();
    let mut hero_stats = BTreeMap::new();
    let mut used_stats = BTreeSet::new();

    for (idx, (guid, result)) in hero_assets.iter().enumerate() {
        progress.report(idx + 1, total, "");
        let Ok(asset) = result else {
            continue;
        };
        let Some(hero) = asset.instance(STU_HERO) else {
            continue;
        };
        if hero.u64("m_62746D34").unwrap_or(0) == 0 {
            continue;
        }
        let body = hero.guid("m_gameplayEntity");
        if body == 0 || guid_type(body) != ENTITY_TYPE {
            continue;
        }
        let name = install
            .string(hero.guid("m_0EDCE350"))
            .map(|value| value.trim_end_matches(' ').to_owned())
            .unwrap_or_default();
        let class = nullable_guid_name(hero.guid("m_category")).unwrap_or_default();
        let key = guid_hex(*guid);
        game_heroes.insert(
            key.clone(),
            GameHero {
                name,
                class,
                body: guid_hex(body),
            },
        );
        hero_stats.insert(
            key,
            extract_stat_group(asset, hero, "m_FC833C02", "m_A341183E", &mut used_stats),
        );
    }

    if game_heroes.is_empty() {
        return Err(asset_error("no playable 0x075 heroes derived"));
    }

    let settings_guid = guid_from_parts(GENERIC_SETTINGS_TYPE, PLAYER_STATS_SETTINGS_INDEX);
    let settings_asset = install.stu(settings_guid)?;
    let settings_root = settings_asset
        .instance(STU_PLAYER_STATS)
        .ok_or_else(|| asset_error("0051.054 is not STU_13047F85"))?;
    let player_stats = extract_stat_group(
        &settings_asset,
        settings_root,
        "m_FC833C02",
        "m_A38A50B4",
        &mut used_stats,
    );

    let stat_guids: Vec<u64> = used_stats.into_iter().collect();
    let mut stats = BTreeMap::new();
    for (guid, result) in install.stu_all(&stat_guids) {
        let display_type = result.ok().and_then(|asset| {
            asset
                .instance(STU_STAT)
                .and_then(|s| s.i64("m_displayType"))
        });
        stats.insert(guid_hex(guid), display_type);
    }

    if stats.is_empty() {
        return Err(asset_error("no 0x062 gameplay stats derived"));
    }

    let game_stats = GameStats {
        player: player_stats,
        heroes: hero_stats,
        stats,
    };

    Ok(vec![
        Output::json_typed(GAME_HEROES, &game_heroes),
        Output::json_typed(GAME_STATS, &game_stats),
    ])
}
