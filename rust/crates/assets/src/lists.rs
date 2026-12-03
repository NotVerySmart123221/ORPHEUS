//! Pure-Rust derivation of the four DataTool JSON catalogs:
//! - `data/extracted_heroes.json` (`list-heroes`)
//! - `data/extracted_maps.json` (`list-maps`)
//! - `data/extracted_items.json` (`list-unlocks`)
//! - `data/extracted_general_unlocks.json` (`list-general-unlocks`)
//!
//! Ported from OWLib/DataTool (`7afe5f52`, MIT).

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

use orpheus_stu::{Asset, Object, Value};
use serde::Serialize;

use crate::{
    Install, Output, Result, asset_error, guid_from_parts, guid_name,
    guid_names::{guid_name_or_file, nullable_guid_name},
};

pub const EXTRACTED_HEROES: &str = "data/extracted_heroes.json";
pub const EXTRACTED_MAPS: &str = "data/extracted_maps.json";
pub const EXTRACTED_ITEMS: &str = "data/extracted_items.json";
pub const EXTRACTED_GENERAL_UNLOCKS: &str = "data/extracted_general_unlocks.json";

const HERO_TYPE: u16 = 0x075;
const MAP_HEADER_TYPE: u16 = 0x09F;
const UNLOCK_TYPE: u16 = 0x0A5;
const GENERIC_SETTINGS_TYPE: u16 = 0x054;

const STU_HERO: u32 = 0x7C34_57DC;
const STU_LOADOUT: u32 = 0x07A0_E32F;
const STU_MAP_HEADER: u32 = 0x0251_4B6A;
const STU_GAME_MODE: u32 = 0x494C_33C4;
const STU_PLAYER_PROGRESSION: u32 = 0xC881_FD3B;
const STU_PROGRESSION_UNLOCKS: u32 = 0x8CE1_D110;
const STU_UNLOCK_BASE: u32 = 0x3021_DDED;
const STU_TEAM_DEFINITION: u32 = 0x73AE_9738;

const STU_UNLOCK_SKIN_THEME: u32 = 0xE05E_4446;
const STU_UNLOCK_AVATAR_PORTRAIT: u32 = 0x54BC_2188;
const STU_UNLOCK_EMOTE: u32 = 0x0B51_7D2E;
const STU_UNLOCK_POSE: u32 = 0xC6A7_2877;
const STU_UNLOCK_VOICE_LINE: u32 = 0x8A9D_1F89;
const STU_UNLOCK_SPRAY_PAINT: u32 = 0x8451_5D93;
const STU_UNLOCK_CURRENCY: u32 = 0x614B_C677;
const STU_UNLOCK_PORTRAIT_FRAME: u32 = 0x6FE9_1269;
const STU_UNLOCK_WEAPON: u32 = 0xC23F_89EB;
const STU_UNLOCK_POTG_ANIMATION: u32 = 0x8E77_E8A1;
const STU_UNLOCK_HERO_MOD: u32 = 0x6F39_A144;
const STU_UNLOCK_COMPETITIVE_CURRENCY: u32 = 0x136D_45F1;
const STU_UNLOCK_OWL_TOKEN: u32 = 0xF2E7_4AF9;
const STU_UNLOCK_LOOT_BOX: u32 = 0xC294_A43B;

pub fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    let hero_guids = install.guids(HERO_TYPE);
    let hero_assets = install.stu_all(&hero_guids);

    let extracted_heroes = derive_heroes(install, &hero_assets);
    let extracted_maps = derive_maps(install);
    let unlock_cache = build_unlock_cache(install);
    let extracted_items = derive_items(install, &hero_assets, &unlock_cache);
    let extracted_general = derive_general_unlocks(install, &unlock_cache)?;

    Ok(vec![
        Output::json_typed(EXTRACTED_HEROES, &extracted_heroes),
        Output::json_typed(EXTRACTED_MAPS, &extracted_maps),
        Output::json_typed(EXTRACTED_ITEMS, &extracted_items),
        Output::json_typed(EXTRACTED_GENERAL_UNLOCKS, &extracted_general),
    ])
}

fn opt_guid(guid: u64) -> Option<String> {
    (guid != 0).then(|| guid_name(guid))
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct ColorRgba {
    R: f32,
    G: f32,
    B: f32,
    A: f32,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct LoadoutLite {
    Name: Option<String>,
    Description: Option<String>,
    Category: String,
    MovieGUID: Option<String>,
    TextureGUID: Option<String>,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct HeroImage {
    Id: Option<String>,
    TextureGUID: Option<String>,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct HeroEntry {
    GUID: String,
    Name: Option<String>,
    Description: Option<String>,
    Class: Option<String>,
    Gender: String,
    Size: String,
    Color: String,
    sRGBColor: String,
    GalleryColor: ColorRgba,
    IsHero: bool,
    SupportsAi: bool,
    Loadouts: Option<Vec<LoadoutLite>>,
    Images: Option<Vec<HeroImage>>,
}

fn to_hex_byte(value: f32) -> u8 {
    let rounded = f64::from(value * 255.0_f32).round_ties_even();
    (rounded as i32) as u8
}

fn color_to_hex(r: f32, g: f32, b: f32, a: f32) -> String {
    format!(
        "#{:02X}{:02X}{:02X} {a}",
        to_hex_byte(r),
        to_hex_byte(g),
        to_hex_byte(b)
    )
}

fn color_to_srgb_hex(r: f32, g: f32, b: f32, a: f32) -> String {
    let inv_gamma = f64::from(1.0_f32 / 2.2_f32);
    let nr = f64::from(r).powf(inv_gamma) as f32;
    let ng = f64::from(g).powf(inv_gamma) as f32;
    let nb = f64::from(b).powf(inv_gamma) as f32;
    color_to_hex(nr, ng, nb, a)
}

fn gender_name(value: i64) -> String {
    match value {
        1 => "Generic".to_owned(),
        2 => "Male".to_owned(),
        3 => "Female".to_owned(),
        other => other.to_string(),
    }
}

fn hero_size_name(value: i64) -> String {
    match value {
        0 => "Normal".to_owned(),
        1 => "Small".to_owned(),
        2 => "Large".to_owned(),
        other => other.to_string(),
    }
}

fn loadout_category_name(value: i64) -> String {
    match value {
        0 => "Weapon".to_owned(),
        1 => "Ability".to_owned(),
        2 => "PassiveAbility".to_owned(),
        3 => "UltimateAbility".to_owned(),
        other => other.to_string(),
    }
}

fn map_state_name(value: i64) -> String {
    match value {
        0 => "Enabled".to_owned(),
        1 => "Disabled".to_owned(),
        other => other.to_string(),
    }
}

fn map_type_name(value: i64) -> String {
    match value {
        0 => "OffenseDefenseMap".to_owned(),
        1 => "MirroredMap".to_owned(),
        2 => "PVE".to_owned(),
        other => other.to_string(),
    }
}

fn unlock_rarity_name(value: i64) -> String {
    match value {
        0 => "Common".to_owned(),
        1 => "Rare".to_owned(),
        2 => "Epic".to_owned(),
        3 => "Legendary".to_owned(),
        4 => "xBD3BA67B".to_owned(),
        5 => "xEF68A54A".to_owned(),
        -1 => "None".to_owned(),
        other => other.to_string(),
    }
}

fn lootbox_type_name(value: i64) -> String {
    match value {
        0 => "Base".to_owned(),
        1 => "SummerGames".to_owned(),
        2 => "Halloween".to_owned(),
        3 => "Winter".to_owned(),
        4 => "LunarNewYear".to_owned(),
        5 => "Archives".to_owned(),
        6 => "Anniversary".to_owned(),
        7 => "Golden".to_owned(),
        8 => "Internal".to_owned(),
        9 => "LegendaryAnniversary".to_owned(),
        10 => "Hammond".to_owned(),
        11 => "xBE88B178".to_owned(),
        12 => "Legendary".to_owned(),
        13 => "x8A0F302F".to_owned(),
        -1 => "xC1854306".to_owned(),
        other => other.to_string(),
    }
}

fn derive_heroes(
    install: &Install,
    hero_assets: &[(u64, Result<Asset>)],
) -> BTreeMap<String, HeroEntry> {
    let mut loadout_cache: HashMap<u64, Option<LoadoutLite>> = HashMap::new();
    let mut heroes = BTreeMap::new();

    for (guid, result) in hero_assets {
        let Ok(asset) = result else {
            continue;
        };
        let Some(hero) = asset.instance(STU_HERO) else {
            continue;
        };
        let name = install
            .string(hero.guid("m_0EDCE350"))
            .map(|value| value.trim_end_matches(' ').to_owned());
        let description = install.description_string(hero.guid("m_3446F580"));
        let class = nullable_guid_name(hero.guid("m_category"));
        let gender = gender_name(hero.i64("m_gender").unwrap_or(0));
        let size = hero_size_name(hero.i64("m_heroSize").unwrap_or(0));
        let (r, g, b, a) = match hero.get("m_heroColor") {
            Some(Value::Floats(values)) if values.len() == 4 => {
                (values[0], values[1], values[2], values[3])
            }
            _ => (0.0, 0.0, 0.0, 0.0),
        };
        let color = color_to_hex(r, g, b, a);
        let srgb_color = color_to_srgb_hex(r, g, b, a);
        let is_hero = hero.u64("m_62746D34").unwrap_or(0) > 0;
        let supports_ai = hero.u64("m_906C3711").unwrap_or(0) > 0;

        let loadouts = match hero.get("m_heroLoadout") {
            Some(Value::Array(items)) => {
                let mut list = Vec::new();
                for item in items {
                    let Value::Guid(loadout_guid) = item else {
                        continue;
                    };
                    if *loadout_guid == 0 {
                        continue;
                    }
                    let entry = loadout_cache.entry(*loadout_guid).or_insert_with(|| {
                        let asset = install.stu(*loadout_guid).ok()?;
                        let loadout = asset.instance(STU_LOADOUT)?;
                        Some(LoadoutLite {
                            Name: install.string(loadout.guid("m_name")),
                            Description: install.string(loadout.guid("m_description")),
                            Category: loadout_category_name(loadout.i64("m_category").unwrap_or(0)),
                            MovieGUID: opt_guid(loadout.guid("m_infoMovie")),
                            TextureGUID: opt_guid(loadout.guid("m_texture")),
                        })
                    });
                    if let Some(loadout) = entry {
                        list.push(LoadoutLite {
                            Name: loadout.Name.clone(),
                            Description: loadout.Description.clone(),
                            Category: loadout.Category.clone(),
                            MovieGUID: loadout.MovieGUID.clone(),
                            TextureGUID: loadout.TextureGUID.clone(),
                        });
                    }
                }
                Some(list)
            }
            _ => None,
        };

        let images = match hero.get("m_8203BFE1") {
            Some(Value::Array(items)) => {
                let mut list = Vec::with_capacity(items.len());
                for item in items {
                    let Some(image_set) = asset.resolve(item) else {
                        continue;
                    };
                    list.push(HeroImage {
                        Id: opt_guid(image_set.guid("m_id")),
                        TextureGUID: opt_guid(image_set.guid("m_texture")),
                    });
                }
                Some(list)
            }
            _ => None,
        };

        let key = guid_name(*guid);
        heroes.insert(
            key.clone(),
            HeroEntry {
                GUID: key,
                Name: name,
                Description: description,
                Class: class,
                Gender: gender,
                Size: size,
                Color: color,
                sRGBColor: srgb_color,
                GalleryColor: ColorRgba {
                    R: r,
                    G: g,
                    B: b,
                    A: a,
                },
                IsHero: is_hero,
                SupportsAi: supports_ai,
                Loadouts: loadouts,
                Images: images,
            },
        );
    }

    heroes
}

#[derive(Clone, Serialize)]
#[allow(non_snake_case)]
struct GameModeLite {
    GUID: String,
    Name: Option<String>,
}

#[derive(Clone, Serialize)]
#[allow(non_snake_case)]
struct MapHeaderLite {
    GUID: Option<String>,
    Name: Option<String>,
    VariantName: Option<String>,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct MapCelebrationVariant {
    Name: String,
    Virtual01C: Option<String>,
    MapInfo: MapHeaderLite,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct MapHeaderEntry {
    GUID: String,
    Name: Option<String>,
    Description: Option<String>,
    Description2: Option<String>,
    Subline: Option<String>,
    StateA: Option<String>,
    StateB: Option<String>,
    VariantName: Option<String>,
    MapGUID: Option<String>,
    GameModes: Option<Vec<GameModeLite>>,
    State: String,
    MapType: String,
    Thumbnail: Option<String>,
    Image: Option<String>,
    FlagImage: Option<String>,
    CelebrationVariants: Option<Vec<MapCelebrationVariant>>,
}

fn map_header_name(install: &Install, header: &Object) -> Option<String> {
    let map_guid = header.guid("m_map");
    let menu_guid = guid_from_parts(MAP_HEADER_TYPE, map_guid & 0xFFFF_FFFF_FFFF);
    nullable_guid_name(menu_guid).or_else(|| install.string(header.guid("m_displayName")))
}

fn derive_maps(install: &Install) -> BTreeMap<String, MapHeaderEntry> {
    let map_guids = install.guids(MAP_HEADER_TYPE);
    let map_assets = install.stu_all(&map_guids);

    // Pre-index MapHeaderLite for CelebrationVariants lookups.
    let mut lite_by_guid: HashMap<u64, MapHeaderLite> = HashMap::new();
    for (guid, result) in &map_assets {
        let Ok(asset) = result else {
            continue;
        };
        let Some(header) = asset.instance(STU_MAP_HEADER) else {
            continue;
        };
        lite_by_guid.insert(
            *guid,
            MapHeaderLite {
                GUID: opt_guid(*guid),
                Name: map_header_name(install, header),
                VariantName: install.string(header.guid("m_overrideName")),
            },
        );
    }

    let mut mode_cache: HashMap<u64, Option<GameModeLite>> = HashMap::new();
    let mut maps = BTreeMap::new();

    for (guid, result) in &map_assets {
        let Ok(asset) = result else {
            continue;
        };
        let Some(header) = asset.instance(STU_MAP_HEADER) else {
            continue;
        };

        let game_modes = match header.get("m_supportedGamemodes") {
            Some(Value::Array(items)) => {
                let mut list = Vec::new();
                for item in items {
                    let Value::Guid(mode_guid) = item else {
                        continue;
                    };
                    if *mode_guid == 0 {
                        continue;
                    }
                    let entry = mode_cache.entry(*mode_guid).or_insert_with(|| {
                        let asset = install.stu(*mode_guid).ok()?;
                        let mode = asset.instance(STU_GAME_MODE)?;
                        Some(GameModeLite {
                            GUID: guid_name(*mode_guid),
                            Name: install.string(mode.guid("m_displayName")),
                        })
                    });
                    if let Some(mode) = entry {
                        list.push(mode.clone());
                    }
                }
                Some(list)
            }
            _ => None,
        };

        let celebration_variants = match header.get("m_celebrationOverrides") {
            Some(Value::Array(items)) => {
                let mut list = Vec::with_capacity(items.len());
                for item in items {
                    let Some(row) = asset.resolve(item) else {
                        continue;
                    };
                    let target_map = row.guid("m_map");
                    let celebration_type = row.guid("m_celebrationType");
                    let hmm = guid_from_parts(MAP_HEADER_TYPE, target_map & 0xFFFF_FFFF_FFFF);
                    let map_info = lite_by_guid.get(&hmm).cloned().unwrap_or(MapHeaderLite {
                        GUID: None,
                        Name: None,
                        VariantName: None,
                    });
                    list.push(MapCelebrationVariant {
                        Name: guid_name_or_file(celebration_type),
                        Virtual01C: opt_guid(celebration_type),
                        MapInfo: map_info,
                    });
                }
                Some(list)
            }
            _ => None,
        };

        let key = guid_name(*guid);
        maps.insert(
            key.clone(),
            MapHeaderEntry {
                GUID: key,
                Name: map_header_name(install, header),
                Description: install.string(header.guid("m_389CB894")),
                Description2: install.string(header.guid("m_ACB95597")),
                Subline: install.string(header.guid("m_EBCFAD22")),
                StateA: install.string(header.guid("m_8EBADA44")),
                StateB: install.string(header.guid("m_5AFE2F61")),
                VariantName: install.string(header.guid("m_overrideName")),
                MapGUID: opt_guid(header.guid("m_map")),
                GameModes: game_modes,
                State: map_state_name(header.i64("m_A125818B").unwrap_or(0)),
                MapType: map_type_name(header.i64("m_mapType").unwrap_or(0)),
                Thumbnail: opt_guid(header.guid("m_smallMapIcon")),
                Image: opt_guid(header.guid("m_loadingScreen")),
                FlagImage: opt_guid(header.guid("m_loadingScreenFlag")),
                CelebrationVariants: celebration_variants,
            },
        );
    }

    maps
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnlockKind {
    Unknown,
    Skin,
    Icon,
    Spray,
    Emote,
    VictoryPose,
    HighlightIntro,
    VoiceLine,
    WeaponSkin,
    Lootbox,
    PortraitFrame,
    Currency,
    CompetitiveCurrency,
    OwlToken,
    HeroMod,
}

impl UnlockKind {
    fn from_class(class: u32) -> Self {
        match class {
            STU_UNLOCK_SKIN_THEME => Self::Skin,
            STU_UNLOCK_AVATAR_PORTRAIT => Self::Icon,
            STU_UNLOCK_EMOTE => Self::Emote,
            STU_UNLOCK_POSE => Self::VictoryPose,
            STU_UNLOCK_VOICE_LINE => Self::VoiceLine,
            STU_UNLOCK_SPRAY_PAINT => Self::Spray,
            STU_UNLOCK_CURRENCY => Self::Currency,
            STU_UNLOCK_PORTRAIT_FRAME => Self::PortraitFrame,
            STU_UNLOCK_WEAPON => Self::WeaponSkin,
            STU_UNLOCK_POTG_ANIMATION => Self::HighlightIntro,
            STU_UNLOCK_HERO_MOD => Self::HeroMod,
            STU_UNLOCK_COMPETITIVE_CURRENCY => Self::CompetitiveCurrency,
            STU_UNLOCK_OWL_TOKEN => Self::OwlToken,
            STU_UNLOCK_LOOT_BOX => Self::Lootbox,
            _ => Self::Unknown,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Skin => "Skin",
            Self::Icon => "Icon",
            Self::Spray => "Spray",
            Self::Emote => "Emote",
            Self::VictoryPose => "VictoryPose",
            Self::HighlightIntro => "HighlightIntro",
            Self::VoiceLine => "VoiceLine",
            Self::WeaponSkin => "WeaponSkin",
            Self::Lootbox => "Lootbox",
            Self::PortraitFrame => "PortraitFrame",
            Self::Currency => "Currency",
            Self::CompetitiveCurrency => "CompetitiveCurrency",
            Self::OwlToken => "OWLToken",
            Self::HeroMod => "HeroMod",
        }
    }

    fn is_traditional(self) -> bool {
        matches!(
            self,
            Self::Icon
                | Self::Spray
                | Self::Skin
                | Self::HighlightIntro
                | Self::VictoryPose
                | Self::VoiceLine
                | Self::Emote
        )
    }

    fn is_currency(self) -> bool {
        matches!(
            self,
            Self::Currency | Self::CompetitiveCurrency | Self::OwlToken
        )
    }
}

#[derive(Clone, Serialize)]
#[allow(non_snake_case)]
struct UnlockEntry {
    GUID: String,
    Name: Option<String>,
    Type: &'static str,
    Rarity: String,
    Description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    AvailableIn: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    SkinThemeGUID: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    IsEsportsUnlock: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    EsportsTeam: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    Categories: Option<Option<Vec<String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    Currency: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    LootBoxType: Option<String>,
}

fn build_unlock_cache(install: &Install) -> HashMap<u64, UnlockEntry> {
    let unlock_guids = install.guids(UNLOCK_TYPE);
    let unlock_assets = install.stu_all(&unlock_guids);
    let mut team_cache: HashMap<u64, Option<String>> = HashMap::new();
    let mut unlocks = HashMap::new();

    for (guid, result) in unlock_assets {
        let Ok(asset) = result else {
            continue;
        };
        let Some(unlock) = asset.instance(STU_UNLOCK_BASE) else {
            continue;
        };
        let kind = UnlockKind::from_class(unlock.class);
        let name = install
            .string(unlock.guid("m_name"))
            .map(|value| value.trim_end_matches(' ').to_owned());
        let available_in = install.string(unlock.guid("m_53145FAF"));
        let mut rarity = unlock.i64("m_rarity").unwrap_or(0);
        let description = install.description_string(unlock.guid("m_3446F580"));
        let categories = match unlock.get("m_BEE9BCDA") {
            Some(Value::Array(items)) => Some(
                items
                    .iter()
                    .filter_map(|item| match item {
                        Value::Guid(g) => Some(guid_name_or_file(*g)),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        };

        let mut currency: Option<i64> = None;
        let mut lootbox_type: Option<String> = None;
        let mut skin_theme_guid: Option<Option<String>> = None;

        match kind {
            UnlockKind::CompetitiveCurrency => {
                currency = Some(unlock.i64("m_760BF18E").unwrap_or(0));
            }
            UnlockKind::Currency => {
                currency = Some(unlock.i64("m_currency").unwrap_or(0));
            }
            UnlockKind::OwlToken => {
                currency = Some(unlock.i64("m_63A026AF").unwrap_or(0));
            }
            UnlockKind::Lootbox => {
                rarity = unlock.i64("m_2F922165").unwrap_or(0);
                lootbox_type = Some(lootbox_type_name(unlock.i64("m_lootboxType").unwrap_or(0)));
            }
            UnlockKind::Skin => {
                skin_theme_guid = Some(opt_guid(unlock.guid("m_skinTheme")));
            }
            _ => {}
        }

        let mut is_esports = false;
        let mut esports_team: Option<String> = None;
        let team_guid = unlock.guid("m_0B1BA7C1");
        if team_guid != 0 {
            let team = team_cache.entry(team_guid).or_insert_with(|| {
                let team_asset = install.stu(team_guid).ok()?;
                let def = team_asset.instance(STU_TEAM_DEFINITION)?;
                let team_name = install.string(def.guid("m_137210AF")).unwrap_or_default();
                let location = install.string(def.guid("m_4BA3B3CE")).unwrap_or_default();
                let full_name = if location == team_name {
                    location
                } else {
                    format!("{location} {team_name}")
                }
                .trim()
                .to_owned();
                Some(full_name)
            });
            if let Some(full_name) = team {
                is_esports = true;
                esports_team = Some(full_name.clone());
            }
        }

        let is_traditional = kind.is_traditional();
        unlocks.insert(
            guid,
            UnlockEntry {
                GUID: guid_name(guid),
                Name: name,
                Type: kind.as_str(),
                Rarity: unlock_rarity_name(rarity),
                Description: description,
                AvailableIn: is_traditional.then_some(available_in),
                SkinThemeGUID: (kind == UnlockKind::Skin).then(|| skin_theme_guid.flatten()),
                IsEsportsUnlock: (is_esports || kind == UnlockKind::Skin).then_some(is_esports),
                EsportsTeam: is_esports.then_some(esports_team),
                Categories: is_traditional.then_some(categories),
                Currency: kind.is_currency().then(|| currency.unwrap_or(0)),
                LootBoxType: (kind == UnlockKind::Lootbox)
                    .then(|| lootbox_type.unwrap_or_else(|| lootbox_type_name(0))),
            },
        );
    }

    unlocks
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct LootBoxUnlocks {
    Unlocks: Vec<UnlockEntry>,
    LootBoxType: String,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct LevelUnlocks {
    Unlocks: Vec<UnlockEntry>,
    Level: i64,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct ProgressionUnlocks {
    OtherUnlocks: Option<Vec<UnlockEntry>>,
    UnknownUnlocks: Option<Vec<UnlockEntry>>,
    LevelUnlocks: Option<Vec<LevelUnlocks>>,
    LootBoxesUnlocks: Option<Vec<LootBoxUnlocks>>,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct AdditionalUnlocks {
    Unlocks: Vec<UnlockEntry>,
    Level: u64,
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct PlayerProgression {
    LootBoxesUnlocks: Option<Vec<LootBoxUnlocks>>,
    AdditionalUnlocks: Option<Vec<AdditionalUnlocks>>,
    OtherUnlocks: Vec<UnlockEntry>,
}

fn unlocks_from_stu_unlocks(
    asset: &Asset,
    value: Option<&Value>,
    cache: &HashMap<u64, UnlockEntry>,
) -> Vec<UnlockEntry> {
    let Some(value) = value else {
        return Vec::new();
    };
    let guids = match value {
        Value::Array(guids) => guids,
        other => {
            let Some(container) = asset.resolve(other) else {
                return Vec::new();
            };
            match container.get("m_unlocks") {
                Some(Value::Array(guids)) => guids,
                _ => return Vec::new(),
            }
        }
    };
    guids
        .iter()
        .filter_map(|item| match item {
            Value::Guid(g) => cache.get(g).cloned(),
            _ => None,
        })
        .collect()
}

fn derive_items(
    install: &Install,
    hero_assets: &[(u64, Result<Asset>)],
    cache: &HashMap<u64, UnlockEntry>,
) -> BTreeMap<String, ProgressionUnlocks> {
    let mut items = BTreeMap::new();
    for (_guid, result) in hero_assets {
        let Ok(asset) = result else {
            continue;
        };
        let Some(hero) = asset.instance(STU_HERO) else {
            continue;
        };
        let Some(raw_name) = install.string(hero.guid("m_0EDCE350")) else {
            continue;
        };
        let prog_guid = hero.guid("m_heroProgression");
        let prog = if prog_guid == 0 {
            None
        } else {
            install.stu(prog_guid).ok()
        };
        let entry = match prog
            .as_ref()
            .and_then(|a| a.instance(STU_PROGRESSION_UNLOCKS).map(|obj| (a, obj)))
        {
            None => ProgressionUnlocks {
                OtherUnlocks: None,
                UnknownUnlocks: None,
                LevelUnlocks: None,
                LootBoxesUnlocks: None,
            },
            Some((prog_asset, prog_obj)) => {
                let loot_boxes = match prog_obj.get("m_lootBoxesUnlocks") {
                    Some(Value::Array(rows)) => Some(
                        rows.iter()
                            .filter_map(|row| prog_asset.resolve(row))
                            .map(|row| LootBoxUnlocks {
                                Unlocks: unlocks_from_stu_unlocks(
                                    prog_asset,
                                    row.get("m_unlocks"),
                                    cache,
                                ),
                                LootBoxType: lootbox_type_name(
                                    row.i64("m_lootboxType").unwrap_or(0),
                                ),
                            })
                            .collect(),
                    ),
                    _ => None,
                };
                let level_unlocks = match prog_obj.get("m_7846C401") {
                    Some(Value::Array(rows)) => Some(
                        rows.iter()
                            .filter_map(|row| prog_asset.resolve(row))
                            .map(|row| LevelUnlocks {
                                Unlocks: unlocks_from_stu_unlocks(
                                    prog_asset,
                                    row.get("m_unlocks"),
                                    cache,
                                ),
                                Level: row.i64("m_level").unwrap_or(0),
                            })
                            .collect(),
                    ),
                    _ => None,
                };
                ProgressionUnlocks {
                    OtherUnlocks: Some(unlocks_from_stu_unlocks(
                        prog_asset,
                        prog_obj.get("m_otherUnlocks"),
                        cache,
                    )),
                    UnknownUnlocks: Some(unlocks_from_stu_unlocks(
                        prog_asset,
                        prog_obj.get("m_9135A4B2"),
                        cache,
                    )),
                    LevelUnlocks: level_unlocks,
                    LootBoxesUnlocks: loot_boxes,
                }
            }
        };
        items.insert(raw_name, entry);
    }
    items
}

fn derive_general_unlocks(
    install: &Install,
    cache: &HashMap<u64, UnlockEntry>,
) -> Result<PlayerProgression> {
    let guids = install.guids(GENERIC_SETTINGS_TYPE);
    for (_guid, result) in install.stu_all(&guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(prog) = asset.instance(STU_PLAYER_PROGRESSION) else {
            continue;
        };
        let loot_boxes = match prog.get("m_lootBoxesUnlocks") {
            Some(Value::Array(rows)) => Some(
                rows.iter()
                    .filter_map(|row| asset.resolve(row))
                    .map(|row| LootBoxUnlocks {
                        Unlocks: unlocks_from_stu_unlocks(&asset, row.get("m_unlocks"), cache),
                        LootBoxType: lootbox_type_name(row.i64("m_lootboxType").unwrap_or(0)),
                    })
                    .collect(),
            ),
            _ => None,
        };
        let additional = match prog.get("m_additionalUnlocks") {
            Some(Value::Array(rows)) => Some(
                rows.iter()
                    .filter_map(|row| asset.resolve(row))
                    .map(|row| AdditionalUnlocks {
                        Unlocks: unlocks_from_stu_unlocks(&asset, row.get("m_unlocks"), cache),
                        Level: row.u64("m_level").unwrap_or(0),
                    })
                    .collect(),
            ),
            _ => None,
        };
        let other = unlocks_from_stu_unlocks(&asset, prog.get("m_otherUnlocks"), cache);
        return Ok(PlayerProgression {
            LootBoxesUnlocks: loot_boxes,
            AdditionalUnlocks: additional,
            OtherUnlocks: other,
        });
    }
    Err(asset_error(
        "no 0x054 STUGenericSettings_PlayerProgression asset found",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_gamma_and_bankers_rounding_match_datatool() {
        // Reaper GalleryColor from build 104319 oracle:
        // R=0.111932434, G=0, B=0.010329823, A=1 -> Color="#1D0003 1", sRGBColor="#5E0020 1".
        let (r, g, b, a) = (0.111_932_434_f32, 0.0_f32, 0.010_329_823_f32, 1.0_f32);
        assert_eq!(color_to_hex(r, g, b, a), "#1D0003 1");
        assert_eq!(color_to_srgb_hex(r, g, b, a), "#5E0020 1");
    }
}
