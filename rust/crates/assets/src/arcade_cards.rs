//! Pure-Rust derivation of `data/arcade_cards_174.json` from `0x0C7` (`STU_2B8093CD`).

use std::{collections::BTreeMap, path::Path};

use orpheus_stu::{Asset, Value};
use serde::Serialize;

use crate::{Install, Output, Result, asset_error, guid_hex};

pub const ARCADE_CARDS: &str = "data/arcade_cards_174.json";

const CARD_TYPE: u16 = 0x0C7;
const STU_ARCADE_CARD: u32 = 0x2B80_93CD;

const ASSET_FLAGS: [&str; 7] = [
    "m_157AF68C",
    "m_5E1EE04A",
    "m_D66FABE0",
    "m_7F08E444",
    "m_313C5ED5",
    "m_F011ED7A",
    "m_8F862EC7",
];

#[derive(Serialize)]
struct ArcadeCard {
    identifier: String,
    display: String,
    rewards: Vec<String>,
    flags: Vec<bool>,
    roles: bool,
    passes: String,
}

fn guid_or_zero(guid: u64) -> String {
    if guid == 0 {
        "0x0".to_owned()
    } else {
        guid_hex(guid)
    }
}

fn has_role_slots(asset: &Asset) -> bool {
    for instance in asset.instances.iter().flatten() {
        if instance.guid("m_1F753B44") != 0 {
            return true;
        }
        if let Some(Value::Array(items)) = instance.get("m_66C923AF") {
            for item in items {
                if let Some(slot) = asset.resolve(item) {
                    if slot.guid("m_1F753B44") != 0 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    let guids = install.guids(CARD_TYPE);
    let mut cards = BTreeMap::new();
    for (guid, result) in install.stu_all(&guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(root) = asset.instance(STU_ARCADE_CARD) else {
            continue;
        };
        let rewards = match root.get("m_B1449DF7") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| match item {
                    Value::Guid(g) if *g != 0 => Some(guid_hex(*g)),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let flags = ASSET_FLAGS
            .iter()
            .map(|name| root.u64(name) == Some(1))
            .collect();
        let index = guid & 0xFFFF_FFFF_FFFF;
        cards.insert(
            format!("0x{index:X}"),
            ArcadeCard {
                identifier: guid_or_zero(root.guid("m_0503A846")),
                display: guid_or_zero(root.guid("m_A848F2C7")),
                rewards,
                flags,
                roles: has_role_slots(&asset),
                passes: guid_or_zero(root.guid("m_DD50F6A1")),
            },
        );
    }
    if cards.is_empty() {
        return Err(asset_error("no 0x0C7 arcade cards derived"));
    }
    Ok(vec![Output::json_typed(ARCADE_CARDS, &cards)])
}
