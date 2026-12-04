//! Pure-Rust Junkenstein PvE NPC catalog (`data/junkenstein/junkenstein-npcs.json`)
//! and Junkenstein map world (`data/junkenstein/junkenstein-map-world.json`).
//!
//! Ported from `tools/extract_pve_npcs.py` and `tools/extract_map_world.py`.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

use orpheus_stu::{Asset, Object, Types, Value};
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};

use crate::{
    Install, Output, Result, asset_error, guid_from_parts, guid_hex, guid_name, guid_type,
};

pub const JUNKENSTEIN_NPCS: &str = "data/junkenstein/junkenstein-npcs.json";
pub const JUNKENSTEIN_MAP_WORLD: &str = "data/junkenstein/junkenstein-map-world.json";

const JUNKENSTEIN_MAP_INDEX: u64 = 0x06C9;
const JUNKENSTEIN_ENTITY_CHUNK: u64 = 0x0DD0_000B_0000_0000 | JUNKENSTEIN_MAP_INDEX;

const STU_HERO: u32 = 0x7C34_57DC;
const STU_STATESCRIPT_COMPONENT: u32 = 0xFD02_4F42;
const STU_HEALTH_POOL: u32 = 0x8CC3_BD5A;
const STU_ACTION_SET_VAR: u32 = 0x7500_1A77;
const STU_CONFIG_VAR_DYNAMIC: u32 = 0x4B09_3107;
const STU_ENTITY_DEFINITION: u32 = 0x73BB_2F3A;

const NPC_SELECTIONS: [(&str, u64, &str); 3] = [
    ("1", 0x175, "Zomnic"),
    ("2", 0x176, "Shock-Tire"),
    ("3", 0x177, "Zombardier"),
];

pub fn derive(install: &Install, _out: &Path) -> Result<Vec<Output>> {
    let npcs = derive_npcs(install)?;
    let world = derive_map_world(install)?;
    Ok(vec![
        Output::json(JUNKENSTEIN_NPCS, &npcs),
        Output::json_compact(JUNKENSTEIN_MAP_WORLD, &world),
    ])
}

fn derive_npcs(install: &Install) -> Result<Json> {
    let mut rows = Vec::with_capacity(NPC_SELECTIONS.len());
    let mut sources = Map::new();

    for &(key, hero_index, name) in &NPC_SELECTIONS {
        let hero_guid = guid_from_parts(0x075, hero_index);
        let hero_raw = install.raw(hero_guid)?;
        sources.insert(guid_name(hero_guid), Json::String(sha256_hex(&hero_raw)));
        let hero_asset = orpheus_stu::read(&hero_raw)
            .map_err(|e| asset_error(format!("{}: {e}", guid_name(hero_guid))))?;
        let hero_obj = hero_asset
            .instance(STU_HERO)
            .ok_or_else(|| asset_error(format!("missing STUHero in {}", guid_name(hero_guid))))?;
        let body_guid = hero_obj.guid("m_gameplayEntity");
        if body_guid == 0 || guid_type(body_guid) != 0x003 {
            return Err(asset_error(format!(
                "NPC hero {} has no .003 body reference",
                guid_name(hero_guid)
            )));
        }

        let body_raw = install.raw(body_guid)?;
        sources.insert(guid_name(body_guid), Json::String(sha256_hex(&body_raw)));
        let body_asset = orpheus_stu::read(&body_raw)
            .map_err(|e| asset_error(format!("{}: {e}", guid_name(body_guid))))?;

        let mut pools: BTreeMap<i64, Json> = BTreeMap::new();
        let mut evidence: Vec<Json> = Vec::new();
        let mut unapplied: Vec<Json> = Vec::new();

        if let Some(script) = body_asset.instance(STU_STATESCRIPT_COMPONENT) {
            if let Some(Value::Array(graphs)) = script.get("m_B634821A") {
                for graph_val in graphs {
                    let Some(entry_obj) = body_asset.resolve(graph_val) else {
                        continue;
                    };
                    let graph_guid = entry_obj.guid("m_graph");
                    if graph_guid == 0 {
                        continue;
                    }
                    let graph_index = graph_guid & 0xFFFF_FFFF_FFFF;
                    let graph_raw = install.raw(graph_guid)?;
                    let graph_asset = orpheus_stu::read(&graph_raw)
                        .map_err(|e| asset_error(format!("{}: {e}", guid_name(graph_guid))))?;

                    let Some(root) = graph_asset.root() else {
                        continue;
                    };
                    let item_pos = graph_item_positions(&graph_asset, root);
                    let nodes: Vec<(usize, usize, &Object)> = match root.get("m_nodes") {
                        Some(Value::Array(items)) => items
                            .iter()
                            .filter_map(|v| {
                                let Value::Instance(inst_idx) = *v else {
                                    return None;
                                };
                                let obj = graph_asset.instances.get(inst_idx)?.as_ref()?;
                                let pos = *item_pos.get(&inst_idx)?;
                                Some((inst_idx, pos, obj))
                            })
                            .collect(),
                        _ => Vec::new(),
                    };

                    let health_nodes: Vec<(usize, usize, &Object)> = nodes
                        .iter()
                        .copied()
                        .filter(|(_, _, obj)| obj.class == STU_HEALTH_POOL)
                        .collect();
                    if health_nodes.is_empty() {
                        continue;
                    }
                    sources.insert(guid_name(graph_guid), Json::String(sha256_hex(&graph_raw)));

                    let mut values = HashMap::new();
                    if let Some(schema) = root
                        .get("m_publicSchema")
                        .and_then(|v| graph_asset.resolve(v))
                    {
                        collect_schema_numbers(&graph_asset, schema.get("m_entries"), &mut values);
                    }
                    collect_schema_numbers(&body_asset, entry_obj.get("m_1EB5A024"), &mut values);

                    for (_, pool_pos, pool_node) in health_nodes {
                        let amount_obj = pool_node
                            .get("m_amount")
                            .and_then(|v| graph_asset.resolve(v));
                        let Some(amount_key) = amount_obj.and_then(dynamic_var_key) else {
                            unapplied.push(json!({
                                "graph": graph_index,
                                "node": pool_pos,
                                "reason": "dynamic or conditional pool outside base-schema extraction",
                            }));
                            continue;
                        };
                        let begin_plug_idx = match pool_node.get("m_beginPlug") {
                            Some(Value::Instance(idx)) => Some(*idx),
                            _ => None,
                        };
                        let setters: Vec<(usize, &Object)> = nodes
                            .iter()
                            .filter(|(_, _, node)| {
                                if node.class != STU_ACTION_SET_VAR {
                                    return false;
                                }
                                let out_var_key = node
                                    .get("m_out_Var")
                                    .and_then(|v| graph_asset.resolve(v))
                                    .and_then(dynamic_var_key);
                                if out_var_key != Some(amount_key) {
                                    return false;
                                }
                                let Some(target_plug) = begin_plug_idx else {
                                    return false;
                                };
                                plug_links_to(&graph_asset, node.get("m_outPlug"), target_plug)
                            })
                            .map(|&(_, pos, node)| (pos, node))
                            .collect();
                        if setters.len() != 1 {
                            return Err(asset_error(
                                "NPC pool needs an unambiguous directly wired amount setter",
                            ));
                        }
                        let (setter_pos, setter) = setters[0];
                        let source_obj = setter
                            .get("m_value")
                            .and_then(|v| graph_asset.resolve(v))
                            .ok_or_else(|| asset_error("setter missing m_value"))?;
                        let Some((var, scope)) = dynamic_var_key(source_obj) else {
                            return Err(asset_error(
                                "NPC pool amount is not a static instance-schema variable",
                            ));
                        };
                        if scope != 0 {
                            return Err(asset_error(
                                "NPC pool amount is not a static instance-schema variable",
                            ));
                        }
                        let kind = pool_node.i64("m_7E8B666C").unwrap_or(-1);
                        let Some(val) = values.get(&u64::from(var)).cloned() else {
                            return Err(asset_error(
                                "NPC pool type/default is unsupported or ambiguous",
                            ));
                        };
                        if !matches!(kind, 0..=2) || pools.contains_key(&kind) {
                            return Err(asset_error(
                                "NPC pool type/default is unsupported or ambiguous",
                            ));
                        }
                        pools.insert(kind, val);
                        evidence.push(json!({
                            "graph": graph_index,
                            "pool_node": pool_pos,
                            "setter_node": setter_pos,
                            "variable": var,
                            "pool_kind": kind,
                        }));
                    }
                }
            }
        }

        rows.push(json!({
            "key": key,
            "hero": guid_hex(hero_guid),
            "body": guid_hex(body_guid),
            "name": name,
            "health": pools.get(&0).cloned().unwrap_or_else(|| json!(0)),
            "armour": pools.get(&1).cloned().unwrap_or_else(|| json!(0)),
            "shields": pools.get(&2).cloned().unwrap_or_else(|| json!(0)),
            "pool_evidence": evidence,
            "unapplied_pool_nodes": unapplied,
        }));
    }

    Ok(json!({
        "format_version": 1,
        "definitions": rows,
        "source_sha256": sources,
        "limits": [
            "Base body pools only; no mission difficulty scaling, AI or client acceptance."
        ],
    }))
}

fn graph_item_positions(asset: &Asset, root: &Object) -> HashMap<usize, usize> {
    let mut map = HashMap::new();
    let Some(graph) = root.get("m_graph").and_then(|v| asset.resolve(v)) else {
        return map;
    };
    if let Some(Value::Array(items)) = graph.get("m_items") {
        for (pos, item) in items.iter().enumerate() {
            if let Value::Instance(idx) = *item {
                map.entry(idx).or_insert(pos);
            }
        }
    }
    map
}

fn dynamic_var_key(obj: &Object) -> Option<(u16, u8)> {
    if obj.class != STU_CONFIG_VAR_DYNAMIC {
        return None;
    }
    let id = obj.u64("m_identifier")? as u16;
    let scope = obj.u64("m_60DB8F99").unwrap_or(0) as u8;
    Some((id, scope))
}

fn plug_links_to(asset: &Asset, plug_val: Option<&Value>, target_plug: usize) -> bool {
    let Some(plug) = plug_val.and_then(|v| asset.resolve(v)) else {
        return false;
    };
    let Some(Value::Array(links)) = plug.get("m_links") else {
        return false;
    };
    links.iter().any(|link_val| {
        let Some(link) = asset.resolve(link_val) else {
            return false;
        };
        matches!(link.get("m_inputPlug"), Some(Value::Instance(idx)) if *idx == target_plug)
    })
}

fn collect_schema_numbers(
    asset: &Asset,
    entries_val: Option<&Value>,
    out: &mut HashMap<u64, Json>,
) {
    let Some(Value::Array(entries)) = entries_val else {
        return;
    };
    for entry_val in entries {
        let Some(entry) = asset.resolve(entry_val) else {
            continue;
        };
        let var_id = entry.guid("m_0D09D2D9") & 0xFFFF_FFFF_FFFF;
        if var_id == 0 {
            continue;
        }
        let Some(val_obj) = entry.get("m_value").and_then(|v| asset.resolve(v)) else {
            continue;
        };
        match val_obj.class_name() {
            Some("STUConfigVarInt") => {
                if let Some(n) = val_obj.i64("m_value") {
                    out.insert(var_id, json!(n));
                }
            }
            Some("STUConfigVarFloat") => {
                if let Some(f) = val_obj.f32("m_value") {
                    out.insert(var_id, f32_scalar_json(f));
                }
            }
            _ => {}
        }
    }
}

fn derive_map_world(install: &Install) -> Result<Json> {
    let raw = install.raw(JUNKENSTEIN_ENTITY_CHUNK)?;
    if raw.len() < 16 {
        return Err(asset_error("Junkenstein ENTITY header is truncated"));
    }
    let count = u32_le(&raw, 0) as usize;
    let mut offset = u32_le(&raw, 8) as usize;
    if offset < 16 || offset > raw.len() {
        return Err(asset_error("Junkenstein ENTITY records offset is invalid"));
    }

    let mut records = Vec::with_capacity(count);
    let mut def_order: Vec<u64> = Vec::new();
    let mut seen_defs: HashSet<u64> = HashSet::new();

    for index in 0..count {
        if offset + 24 > raw.len() {
            return Err(asset_error(format!(
                "entity {index}: record header is truncated"
            )));
        }
        let size = u32_le(&raw, offset + 20) as usize;
        if size < 136 || offset + size > raw.len() {
            return Err(asset_error(format!("entity {index}: invalid record size")));
        }
        let body = offset + 24;
        let def_guid = u64_le(&raw, body);
        let first = u64_le(&raw, body + 8);
        let second = u64_le(&raw, body + 16);
        if (def_guid >> 48) != 0x0400 {
            return Err(asset_error(format!(
                "entity {index}: definition is not a 003 asset"
            )));
        }
        let position = [
            f64::from(f32_le(&raw, body + 24)),
            f64::from(f32_le(&raw, body + 28)),
            f64::from(f32_le(&raw, body + 32)),
        ];
        let scale = [
            f64::from(f32_le(&raw, body + 36)),
            f64::from(f32_le(&raw, body + 40)),
            f64::from(f32_le(&raw, body + 44)),
        ];
        let rotation = [
            f64::from(f32_le(&raw, body + 48)),
            f64::from(f32_le(&raw, body + 52)),
            f64::from(f32_le(&raw, body + 56)),
            f64::from(f32_le(&raw, body + 60)),
        ];
        if position
            .iter()
            .chain(scale.iter())
            .chain(rotation.iter())
            .any(|v| !v.is_finite())
        {
            return Err(asset_error(format!("entity {index}: nonfinite transform")));
        }
        let comp_count = u32_le(&raw, body + 64) as usize;
        if 136 + comp_count * 8 > size {
            return Err(asset_error(format!(
                "entity {index}: component table is truncated"
            )));
        }
        let mut components = Vec::with_capacity(comp_count);
        for number in 0..comp_count {
            let entry = body + 112 + number * 8;
            let kind = u32_le(&raw, entry);
            let relative = u32_le(&raw, entry + 4) as usize;
            let blob = entry + relative;
            if blob + 12 > raw.len() || &raw[blob..blob + 4] != b"DUTS" {
                return Err(asset_error(format!(
                    "entity {index}: invalid component blob"
                )));
            }
            let instance_count = u32_le(&raw, blob + 4);
            let relative_instance = u32_le(&raw, blob + 8) as usize;
            let table_size = 8 + (instance_count as usize) * 8;
            if instance_count == 0 || blob + table_size > raw.len() {
                return Err(asset_error(format!(
                    "entity {index}: invalid immutable STU instance table"
                )));
            }
            let instance = blob + relative_instance;
            if relative_instance < table_size || instance + 8 > raw.len() {
                return Err(asset_error(format!(
                    "entity {index}: invalid immutable STU instance offset"
                )));
            }
            let stu_hash = u32_le(&raw, instance);
            let comp_asset = orpheus_stu::read(&raw[blob..])
                .map_err(|e| asset_error(format!("entity {index} component {number}: {e}")))?;
            let root = comp_asset.root().ok_or_else(|| {
                asset_error(format!(
                    "entity {index} component {number}: unknown STU class {stu_hash:08X}"
                ))
            })?;
            let class_name = root.class_name().unwrap_or("STUInstance");
            let mut encoding = HashSet::new();
            let fields = object_to_world_json(&comp_asset, root, &[], &mut encoding)?;
            components.push(json!({
                "class": class_name,
                "fields": fields,
                "source": {
                    "type": kind,
                    "blob_offset": blob,
                    "stu_format": "V1",
                    "instance_count": instance_count,
                    "instance_offset": instance,
                    "stu_hash": format!("{stu_hash:08X}"),
                },
            }));
        }

        if seen_defs.insert(def_guid) {
            def_order.push(def_guid);
        }
        records.push(json!({
            "index": index,
            "definition": guid_hex(def_guid),
            "placeable_header": hex_lower(&raw[offset..offset + 20]),
            "record_metadata": hex_lower(&raw[body + 68..body + 112]),
            "identifiers": [guid_hex(first), guid_hex(second)],
            "position": position,
            "scale": scale,
            "rotation": rotation,
            "components": components,
        }));
        offset += size;
    }

    let raw_defs: HashMap<u64, Vec<u8>> = install
        .game()
        .read_all(&def_order)
        .into_iter()
        .map(|(g, res)| {
            let bytes = res.map_err(|e| asset_error(format!("{}: {e}", guid_name(g))))?;
            Ok((g, bytes))
        })
        .collect::<Result<_>>()?;

    let mut definitions = Map::new();
    for def_guid in def_order {
        let bytes = &raw_defs[&def_guid];
        let asset = orpheus_stu::read(bytes)
            .map_err(|e| asset_error(format!("{}: {e}", guid_name(def_guid))))?;
        let root = asset
            .root()
            .filter(|r| r.class == STU_ENTITY_DEFINITION)
            .ok_or_else(|| {
                asset_error(format!(
                    "{}: expected STUEntityDefinition",
                    guid_name(def_guid)
                ))
            })?;
        let mut encoding = HashSet::new();
        let fields = fields_to_world_json(&asset, root, &["m_componentMap"], &mut encoding)?;
        let components = match root.get("m_componentMap") {
            Some(Value::Map(entries)) => {
                let val_type = Types::get()
                    .field_named(root.class, "m_componentMap")
                    .and_then(|f| map_value_type(f.type_name))
                    .unwrap_or("STUEntityComponent");
                let mut rows = Vec::with_capacity(entries.len());
                for &(key, inst_idx) in entries {
                    let val_json = match inst_idx {
                        Some(idx) => value_to_world_json(
                            &asset,
                            &Value::Instance(idx),
                            val_type,
                            &mut encoding,
                        )?,
                        None => Json::Null,
                    };
                    rows.push(json!({ "key": key, "value": val_json }));
                }
                json!({
                    "$": "map",
                    "key_type": "UInt64",
                    "value_type": val_type,
                    "entries": rows,
                })
            }
            _ => Json::Null,
        };
        definitions.insert(
            guid_hex(def_guid),
            json!({
                "source": {
                    "name": guid_name(def_guid),
                    "sha256": sha256_hex(bytes),
                },
                "fields": fields,
                "components": components,
            }),
        );
    }

    Ok(json!({
        "version": 1,
        "map": guid_hex(0x0800_0000_0000_0000 | JUNKENSTEIN_MAP_INDEX),
        "sources": {
            "entities": {
                "name": format!("{:012X}.0BC", JUNKENSTEIN_ENTITY_CHUNK & 0xFFFF_FFFF_FFFF),
                "sha256": sha256_hex(&raw),
            },
            "chunk": {
                "name": format!("{:012X}.0BC", JUNKENSTEIN_ENTITY_CHUNK & 0xFFFF_FFFF_FFFF),
                "sha256": sha256_hex(&raw),
            },
        },
        "entities": records,
        "definitions": definitions,
        "entity_records_end": offset,
        "chunk_size": raw.len(),
        "executable": false,
        "limitations": [
            "Definition defaults and placed overrides are separate; no merge semantics inferred",
            "Native component behavior, entity lifetimes and network allocation are not implemented",
        ],
    }))
}

fn object_to_world_json(
    asset: &Asset,
    obj: &Object,
    skip: &[&str],
    encoding: &mut HashSet<usize>,
) -> Result<Json> {
    let mut map = fields_to_world_json(asset, obj, skip, encoding)?;
    let class_name = obj.class_name().unwrap_or("STUInstance");
    map.insert("$".into(), Json::String(class_name.into()));
    Ok(Json::Object(map))
}

fn fields_to_world_json(
    asset: &Asset,
    obj: &Object,
    skip: &[&str],
    encoding: &mut HashSet<usize>,
) -> Result<Map<String, Json>> {
    let types = Types::get();
    let mut map = Map::new();
    for (hash, val) in &obj.fields {
        let Some(field) = types.field(obj.class, *hash) else {
            continue;
        };
        if skip.contains(&field.name) {
            continue;
        }
        let encoded = value_to_world_json(asset, val, field.type_name, encoding)?;
        map.insert(field.name.to_owned(), encoded);
    }
    Ok(map)
}

fn value_to_world_json(
    asset: &Asset,
    val: &Value,
    type_name: &str,
    encoding: &mut HashSet<usize>,
) -> Result<Json> {
    Ok(match val {
        Value::Null => Json::Null,
        Value::Int(n) => json!(*n),
        Value::UInt(n) => json!(*n),
        Value::Float(f) => f32_scalar_json(*f as f32),
        Value::String(s) => json!({
            "$": "teString",
            "Value": s,
            "Mutability": "NONE",
        }),
        Value::Guid(g) => Json::String(guid_hex(*g)),
        Value::Floats(vals) => match (type_name, vals.as_slice()) {
            ("teVec2", [x, y, ..]) => json!({
                "$": "teVec2",
                "X": f32_scalar_json(*x),
                "Y": f32_scalar_json(*y),
            }),
            ("teVec3", [x, y, z, ..]) => json!({
                "$": "teVec3",
                "X": f32_scalar_json(*x),
                "Y": f32_scalar_json(*y),
                "Z": f32_scalar_json(*z),
            }),
            ("teVec3A", [x, y, z, a, ..]) => json!({
                "$": "teVec3A",
                "X": f32_scalar_json(*x),
                "Y": f32_scalar_json(*y),
                "Z": f32_scalar_json(*z),
                "A": f32_scalar_json(*a),
            }),
            ("teVec4" | "teQuat", [x, y, z, w, ..]) => json!({
                "$": type_name,
                "X": f32_scalar_json(*x),
                "Y": f32_scalar_json(*y),
                "Z": f32_scalar_json(*z),
                "W": f32_scalar_json(*w),
            }),
            ("teColorRGB", [r, g, b, ..]) => json!({
                "$": "teColorRGB",
                "R": f32_scalar_json(*r),
                "G": f32_scalar_json(*g),
                "B": f32_scalar_json(*b),
            }),
            ("teColorRGBA", [r, g, b, a, ..]) => json!({
                "$": "teColorRGBA",
                "R": f32_scalar_json(*r),
                "G": f32_scalar_json(*g),
                "B": f32_scalar_json(*b),
                "A": f32_scalar_json(*a),
            }),
            _ => Json::Array(vals.iter().map(|&v| f32_scalar_json(v)).collect()),
        },
        Value::Bytes(bytes) => match (type_name, bytes.len()) {
            ("teUUID", 16) => json!({
                "$": "teUUID",
                "Value": format_dotnet_uuid(bytes),
            }),
            _ => Json::String(hex_lower(bytes)),
        },
        Value::Instance(idx) => {
            if !encoding.insert(*idx) {
                return Err(asset_error("reference cycle in world STU object"));
            }
            let result = match asset.instances.get(*idx).and_then(Option::as_ref) {
                Some(child) => object_to_world_json(asset, child, &[], encoding),
                None => Ok(Json::Null),
            };
            encoding.remove(idx);
            result?
        }
        Value::Object(child) => object_to_world_json(asset, child, &[], encoding)?,
        Value::Array(items) => {
            if items.is_empty() {
                Json::Null
            } else {
                let mut arr = Vec::with_capacity(items.len());
                for item in items {
                    arr.push(value_to_world_json(asset, item, type_name, encoding)?);
                }
                Json::Array(arr)
            }
        }
        Value::Map(entries) => {
            let val_type = map_value_type(type_name).unwrap_or("STUInstance");
            let mut rows = Vec::with_capacity(entries.len());
            for &(key, inst_idx) in entries {
                let v = match inst_idx {
                    Some(idx) => {
                        value_to_world_json(asset, &Value::Instance(idx), val_type, encoding)?
                    }
                    None => Json::Null,
                };
                rows.push(json!({ "key": key, "value": v }));
            }
            json!({
                "$": "map",
                "key_type": "UInt64",
                "value_type": val_type,
                "entries": rows,
            })
        }
    })
}

fn map_value_type(type_name: &str) -> Option<&str> {
    type_name
        .strip_prefix("teStructuredDataHashMap<")
        .and_then(|s| s.strip_suffix('>'))
}

fn f32_scalar_json(v: f32) -> Json {
    let text = format!("{v}");
    let parsed = text.parse::<f64>().unwrap_or_else(|_| f64::from(v));
    if parsed.is_finite() && parsed.fract() == 0.0 && parsed.abs() < 1e15 {
        json!(parsed as i64)
    } else {
        json!(parsed)
    }
}

fn format_dotnet_uuid(bytes: &[u8]) -> String {
    let d1 = u32::from_le_bytes(bytes[0..4].try_into().expect("4 bytes"));
    let d2 = u16::from_le_bytes(bytes[4..6].try_into().expect("2 bytes"));
    let d3 = u16::from_le_bytes(bytes[6..8].try_into().expect("2 bytes"));
    format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

fn u64_le(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

fn f32_le(bytes: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}
