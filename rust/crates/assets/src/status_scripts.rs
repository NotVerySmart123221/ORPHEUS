//! Derives `data/status_scripts_174.json` directly from CASC `0x053`
//! (`STU_76F2C784`) status definitions, eliminating the `StuXml.csproj` `053` pass.

use std::path::Path;

use orpheus_stu::Value;
use serde_json::{Map, json};

use crate::{Install, Output, Result, asset_error, guid_hex, guid_name, guid_type};

pub const STATUS_SCRIPTS: &str = "data/status_scripts_174.json";

const STATUS_KIND: u16 = 0x053;
const GRAPH_KIND: u16 = 0x01B;
const STU_STATUS_EFFECT: u32 = 0x76F2_C784;
const FIELD_PRIMARY: u32 = 0x5A40_51BC;
const FIELD_SECONDARY: u32 = 0x14AA_219A;

pub(crate) fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    let guids = install.stored_guids(STATUS_KIND);
    let mut on_apply = Map::new();

    for (guid, asset) in install.stu_all(&guids) {
        let asset = asset?;
        let Some(root) = asset.root() else {
            continue;
        };
        if root.class != STU_STATUS_EFFECT {
            continue;
        }
        let mut refs = Vec::new();
        for field_hash in [FIELD_PRIMARY, FIELD_SECONDARY] {
            if let Some(Value::Guid(target)) = root.stored(field_hash) {
                if *target != 0 {
                    refs.push(*target);
                }
            }
        }
        if refs.is_empty() {
            continue;
        }
        if refs.len() != 1 {
            return Err(asset_error(format!(
                "ambiguous on-apply script fields in {}",
                guid_name(guid)
            )));
        }
        let target = refs[0];
        if guid_type(target) != GRAPH_KIND {
            return Err(asset_error(format!(
                "expected 0x01B on-apply script in {}, found {}",
                guid_name(guid),
                guid_name(target)
            )));
        }
        let index = target & 0xFFFF_FFFF_FFFF;
        if index == 0 || index > u64::from(u32::MAX) {
            return Err(asset_error(format!(
                "invalid native script index in {}: {}",
                guid_name(guid),
                guid_name(target)
            )));
        }
        on_apply.insert(guid_hex(guid), json!(index));
    }

    if on_apply.is_empty() {
        return Err(asset_error(
            "no valid 0x053 status on-apply bindings found in install",
        ));
    }

    Ok(vec![Output::json(
        STATUS_SCRIPTS,
        &json!({
            "version": 1,
            "on_apply": on_apply,
        }),
    )])
}
