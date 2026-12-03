//! Derives `data/resource_keys_174.json` directly from CASC `0x090`
//! (`STUResourceKey`) assets and the active local CASC keyring.

use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write as _,
    path::Path,
};

use orpheus_stu::Value;
use serde_json::{Map, json};

use crate::{Install, Output, Result, asset_error};

pub const RESOURCE_KEYS: &str = "data/resource_keys_174.json";

const RESOURCE_KEY_KIND: u16 = 0x090;
const STU_RESOURCE_KEY: u32 = 0x1DA7_C021;
const KEY_BYTES: usize = 16;

pub(crate) fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    let guids = install.stored_guids(RESOURCE_KEY_KIND);
    let mut records: BTreeMap<u64, (Option<String>, String)> = BTreeMap::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    for (guid, asset) in install.stu_all(&guids) {
        let Ok(asset) = asset else {
            continue;
        };
        let Some(root) = asset.root() else {
            continue;
        };
        if root.class != STU_RESOURCE_KEY {
            continue;
        }
        let Some(key_bytes) = read_key_bytes(root.get("m_key")) else {
            continue;
        };
        let key_hex = hex_upper(&key_bytes);
        let mut name = match root.get("m_keyID") {
            Some(Value::String(text)) => reverse_key_id(text),
            _ => None,
        };
        if name.is_none() {
            if let Some(id) = install.game().storage().key_name(&key_bytes) {
                name = Some(format!("{id:016X}"));
            }
        }
        if let Some(ref resolved) = name {
            seen_names.insert(resolved.clone());
        }
        let index = guid & 0xFFFF_FFFF_FFFF;
        records.insert(index, (name, key_hex));
    }

    if records.is_empty() {
        return Err(asset_error(
            "no valid 0x090 STUResourceKey records found in install",
        ));
    }

    // Append any active CASC keyring entries not represented by a 0x090 record
    // so lobby 20504 delivers every decryption key required by local CASC archives.
    let mut next_id = records.keys().next_back().copied().unwrap_or(0) + 1;
    let mut keyring_by_name: Vec<(String, String)> = install
        .game()
        .storage()
        .keyring_entries()
        .into_iter()
        .map(|(name, key)| (format!("{name:016X}"), hex_upper(&key)))
        .collect();
    keyring_by_name.sort_by(|a, b| a.0.cmp(&b.0));
    for (name_hex, key_hex) in keyring_by_name {
        if !seen_names.contains(&name_hex) {
            seen_names.insert(name_hex.clone());
            records.insert(next_id, (Some(name_hex), key_hex));
            next_id += 1;
        }
    }

    let mut table = Map::new();
    for (index, (name, key_hex)) in records {
        table.insert(
            format!("{index:X}"),
            json!({
                "name": name,
                "key": key_hex,
                "note": "",
            }),
        );
    }
    Ok(vec![Output::json(RESOURCE_KEYS, &table.into())])
}

fn read_key_bytes(value: Option<&Value>) -> Option<[u8; KEY_BYTES]> {
    let Value::Array(items) = value? else {
        return None;
    };
    if items.len() != KEY_BYTES {
        return None;
    }
    let mut out = [0u8; KEY_BYTES];
    for (slot, item) in out.iter_mut().zip(items) {
        let byte = match item {
            Value::UInt(v) if *v <= u64::from(u8::MAX) => *v as u8,
            Value::Int(v) if (0..=i64::from(u8::MAX)).contains(v) => *v as u8,
            _ => return None,
        };
        *slot = byte;
    }
    Some(out)
}

fn reverse_key_id(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.len() != 16 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut raw = [0u8; 8];
    for (slot, pair) in raw.iter_mut().zip(trimmed.as_bytes().chunks_exact(2)) {
        let s = std::str::from_utf8(pair).ok()?;
        *slot = u8::from_str_radix(s, 16).ok()?;
    }
    if raw.iter().all(|&b| b == 0) {
        return None;
    }
    raw.reverse();
    Some(hex_upper(&raw))
}

fn hex_upper(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02X}");
        out
    })
}
