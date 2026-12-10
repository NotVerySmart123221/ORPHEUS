//! Pure-Rust native `raycast_receiver` producer for `data/game_graphs_174.json.gz`.
//!
//! Extracts model-space ray-receiver geometry (only shapes mounted under
//! `0x0006_6F4C`, transformed by the `.00C` `mskl` reference skeleton) and raw
//! `.098` `STURayCastReceiver` policy directly from installed CASC `.003`,
//! `.00C`, and `.098` assets, attaching identical receiver records across
//! `bodies`, `entities`, and `persistent_projectiles`.
//!
//! Ported from donor `scripts/runtime_receivers.py` and `ow174/game/props.py`
//! without altering the shared STU reader or static collision geometry.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use orpheus_stu::{Asset, Object, Value};
use serde::Serialize;
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};

use crate::{Install, Result, asset_error, guid_name};

const BUILD: u32 = 104_319;
const DEFINITION_TABLES: [&str; 3] = ["bodies", "entities", "persistent_projectiles"];
const ENTITY_INDEX_MASK: u64 = 0xFFFF_FFFF_FFFF;

// STU classes & fields for `.003` entity definitions and `.098` raycast receivers.
const STU_ENTITY_DEFINITION: u32 = 0x73BB_2F3A;
const STU_MODEL_COMPONENT: u32 = 0x1918_35F9;
const STU_RAYCAST_RECEIVER_COMPONENT: u32 = 0x5ECE_FF67;
const STU_RAYCAST_RECEIVER: u32 = 0x39B5_90A9;
const STU_RAYCAST_RECEIVER_OVERRIDE: u32 = 0x82E6_31CB;
const STU_RAYCAST_RECEIVER_RESULT: u32 = 0x0051_316E;

const FIELD_RAYCAST_RECEIVER: u32 = 0x6ADA_2BDF;
const FIELD_RECEIVER_OVERRIDES: u32 = 0x6228_373E;
const FIELD_RECEIVER_DEFAULTS: u32 = 0xDE33_92C3;
const FIELD_OVERRIDE_QUERIES: u32 = 0x354C_DA7A;
const FIELD_OVERRIDE_8EB25F67: u32 = 0x8EB2_5F67;
const FIELD_OVERRIDE_C258455A: u32 = 0xC258_455A;
const FIELD_RESULT_FLAGS: u32 = 0x7EEF_B57A;

// `.00C` MSTU shape descriptors (receiver holder only; static collision is untouched).
const RAY_MESH_HOLDER: u32 = 0x0006_6F4C;
const SHAPES: u32 = 0xCB4D_298D;
const SHAPE: u32 = 0xB7C8_314A;
const HOLDER: u32 = 0x9B04_24EB;
const NODE: u32 = 0x30F9_25F4;
const FLAGS: u32 = 0xCBCB_2AB9;

const MESH: u32 = 0x537E_56E4;
const CONVEX: u32 = 0xB380_0E70;
const CAPSULE: u32 = 0x4C8D_9F5E;
const SPHERE: u32 = 0x4614_D0E5;

const VERTICES: u32 = 0x88FC_ECD7;
const TRIANGLES: u32 = 0x0D50_490E;
const HALF_EDGES: u32 = 0x036F_F5AD;
const FACES: u32 = 0xDEBE_73A9;
const POINT_A: u32 = 0x10EF_DE90;
const POINT_B: u32 = 0xC320_C90B;
const CENTRE: u32 = 0xA8D1_2F28;
const RADIUS: u32 = 0xED61_D926;
const PLANES: u32 = 0x0674_FD43;

const FLAG_FIELDS: [u32; 13] = [
    0xED81_9119,
    0x3485_8FD7,
    0x1E5E_EC85,
    0x7E48_C526,
    0xE552_CFAA,
    0xB975_96D2,
    0x27CD_5BF8,
    0x61BB_5D6E,
    0xDEF2_CFF6,
    0xA4F2_490B,
    0xD7E9_C136,
    0x13F1_77D2,
    0xD608_21FE,
];
const FLAG_BITS: [u8; 13] = [0, 8, 12, 7, 6, 5, 2, 9, 1, 3, 4, 10, 11];
const DEFAULT_MASK: u16 = 0x1FDF;
const ALL_CATEGORIES: u16 = 0xFFFF;
const PRISM_SIDES: usize = 12;

type Triangle = [[f64; 3]; 3];

/// Column-major 4x4 matrix matching donor `ow174/game/props.py::ModelPose`.
const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReceiverOverrideRecord {
    pub queries: Vec<String>,
    #[serde(rename = "m_8EB25F67")]
    pub flags_8eb25f67: Option<u32>,
    #[serde(rename = "m_C258455A")]
    pub flags_c258455a: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReceiverPolicy {
    pub default_flags: u32,
    pub overrides: Vec<ReceiverOverrideRecord>,
}

/// Extract `(model_guid, receiver_guid)` from a `.003` `STUEntityDefinition`
/// when both `STURayCastReceiverComponent::m_raycastReceiver` and
/// `STUModelComponent::m_model` are present.
pub fn entity_receiver_refs(asset: &Asset) -> Result<Option<(u64, u64)>> {
    let root = asset
        .root()
        .filter(|obj| obj.class == STU_ENTITY_DEFINITION)
        .ok_or_else(|| asset_error("expected an STUEntityDefinition root"))?;
    let Some(Value::Map(entries)) = root.get("m_componentMap") else {
        return Ok(None);
    };
    let mut receiver: Option<u64> = None;
    let mut model: Option<u64> = None;
    for &(_, idx) in entries {
        let Some(component) = idx
            .and_then(|i| asset.instances.get(i))
            .and_then(Option::as_ref)
        else {
            continue;
        };
        if component.class == STU_RAYCAST_RECEIVER_COMPONENT && receiver.is_none() {
            let guid = component
                .stored(FIELD_RAYCAST_RECEIVER)
                .and_then(as_guid)
                .unwrap_or(0);
            if guid != 0 {
                receiver = Some(guid);
            }
        } else if component.class == STU_MODEL_COMPONENT && model.is_none() {
            let guid = component.guid("m_model");
            if guid != 0 {
                model = Some(guid);
            }
        }
    }
    match (model, receiver) {
        (Some(model_guid), Some(receiver_guid)) => {
            if (model_guid & ENTITY_INDEX_MASK) == 0 {
                return Err(asset_error(format!(
                    "invalid zero-index model GUID 0x{model_guid:016X} on ray receiver entity"
                )));
            }
            if (receiver_guid & ENTITY_INDEX_MASK) == 0 {
                return Err(asset_error(format!(
                    "invalid zero-index receiver GUID 0x{receiver_guid:016X} on ray receiver entity"
                )));
            }
            Ok(Some((model_guid, receiver_guid)))
        }
        _ => Ok(None),
    }
}

/// Decode a `.098` `STURayCastReceiver` asset into raw `default_flags` and query `overrides`.
pub fn receiver_policy(asset: &Asset) -> Result<ReceiverPolicy> {
    let root = asset
        .root()
        .filter(|obj| obj.class == STU_RAYCAST_RECEIVER)
        .ok_or_else(|| asset_error("expected an STURayCastReceiver root"))?;
    let default_flags = match root.stored(FIELD_RECEIVER_DEFAULTS) {
        Some(value) => read_result_flags(asset, value)?,
        None => 0,
    };
    let mut overrides = Vec::new();
    if let Some(value) = root.stored(FIELD_RECEIVER_OVERRIDES) {
        let Value::Array(items) = value else {
            return Err(asset_error(
                "STURayCastReceiver.m_6228373E must be an array of overrides",
            ));
        };
        for item in items {
            let Some(ov) = asset.resolve(item) else {
                return Err(asset_error("unresolved STURayCastReceiverOverride entry"));
            };
            if ov.class != STU_RAYCAST_RECEIVER_OVERRIDE {
                return Err(asset_error(format!(
                    "unexpected override class 0x{:08X} in STURayCastReceiver",
                    ov.class
                )));
            }
            let queries = match ov.stored(FIELD_OVERRIDE_QUERIES) {
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|entry| {
                        let guid = as_guid(entry).ok_or_else(|| {
                            asset_error("non-GUID query entry in STURayCastReceiverOverride")
                        })?;
                        Ok(guid_name(guid))
                    })
                    .collect::<Result<Vec<_>>>()?,
                None => Vec::new(),
                Some(_) => {
                    return Err(asset_error(
                        "STURayCastReceiverOverride.m_354CDA7A must be a GUID array",
                    ));
                }
            };
            let flags_8eb25f67 = match ov.stored(FIELD_OVERRIDE_8EB25F67) {
                Some(v) => Some(read_result_flags(asset, v)?),
                None => None,
            };
            let flags_c258455a = match ov.stored(FIELD_OVERRIDE_C258455A) {
                Some(v) => Some(read_result_flags(asset, v)?),
                None => None,
            };
            overrides.push(ReceiverOverrideRecord {
                queries,
                flags_8eb25f67,
                flags_c258455a,
            });
        }
    }
    Ok(ReceiverPolicy {
        default_flags,
        overrides,
    })
}

/// Extract model-space receiver triangles from a `.00C` model's `MSTU` chunk
/// (filtered strictly to `RAY_MESH_HOLDER = 0x0006_6F4C`) with `mskl`
/// reference-bone transforms applied.
///
/// Rejects truncated headers, invalid skeleton hierarchies, missing reference
/// bones, unsupported receiver shape classes, malformed meshes/hulls/capsules,
/// and non-finite vertices rather than silently dropping broken geometry.
fn receiver_chunks(data: &[u8]) -> Result<HashMap<[u8; 4], &[u8]>> {
    if data.len() < 16 || u32_le(data, 0) != 0xF123_456F {
        return Err(asset_error("invalid chunked .00C header"));
    }
    let total = usize::try_from(i32::from_le_bytes(
        data[8..12]
            .try_into()
            .map_err(|_| asset_error("invalid chunk size"))?,
    ))
    .map_err(|_| asset_error("negative chunked .00C size"))?;
    if total < 16 || total > data.len() {
        return Err(asset_error("truncated chunked .00C container"));
    }
    let mut out = HashMap::new();
    let mut pos = 16usize;
    while pos < total {
        let start = pos
            .checked_add(16)
            .filter(|&end| end <= total)
            .ok_or_else(|| asset_error("truncated .00C chunk header"))?;
        let serialized = usize::try_from(i32::from_le_bytes(
            data[pos + 4..pos + 8]
                .try_into()
                .map_err(|_| asset_error("invalid serialized chunk size"))?,
        ))
        .map_err(|_| asset_error("negative serialized chunk size"))?;
        let length = usize::try_from(i32::from_le_bytes(
            data[pos + 8..pos + 12]
                .try_into()
                .map_err(|_| asset_error("invalid chunk size"))?,
        ))
        .map_err(|_| asset_error("negative chunk size"))?;
        if u16_le(data, pos + 12) != 0xC65C {
            return Err(asset_error("invalid .00C chunk tag"));
        }
        let end = start
            .checked_add(length)
            .filter(|&end| end <= total)
            .ok_or_else(|| asset_error("truncated .00C chunk payload"))?;
        let next = start
            .checked_add(serialized.max(length))
            .filter(|&next| next <= total)
            .ok_or_else(|| asset_error("truncated .00C serialized chunk"))?;
        let id = [data[pos + 3], data[pos + 2], data[pos + 1], data[pos]];
        out.entry(id).or_insert(&data[start..end]);
        pos = next;
    }
    Ok(out)
}

pub fn model_receiver_triangles(data: &[u8]) -> Result<Vec<[[f64; 3]; 3]>> {
    let chunk_map = receiver_chunks(data)?;
    let bone_matrices = match chunk_map.get(b"mskl") {
        Some(&skeleton) => parse_reference_bone_matrices(skeleton)?,
        None => HashMap::new(),
    };
    let Some(&payload) = chunk_map.get(b"MSTU") else {
        return Ok(Vec::new());
    };
    if payload.len() < 16 {
        return Err(asset_error("truncated MSTU header in .00C model"));
    }
    let offset = i64_le(payload, 0);
    let size = i64_le(payload, 8);
    if offset < 0 || size <= 0 {
        return Err(asset_error("invalid MSTU offset or size in .00C model"));
    }
    let start =
        usize::try_from(offset).map_err(|_| asset_error("invalid MSTU offset in .00C model"))?;
    let len = usize::try_from(size).map_err(|_| asset_error("invalid MSTU size in .00C model"))?;
    let end = start
        .checked_add(len)
        .filter(|&end| end <= payload.len())
        .ok_or_else(|| asset_error("MSTU payload slice exceeds chunk bounds"))?;
    let stu = orpheus_stu::read(&payload[start..end])
        .map_err(|error| asset_error(format!("MSTU STU decode failed: {error}")))?;
    model_receiver_triangles_from_stu(&stu, &bone_matrices)
}

pub(crate) fn model_receiver_triangles_from_stu(
    stu: &Asset,
    bone_matrices: &HashMap<u32, [f64; 16]>,
) -> Result<Vec<[[f64; 3]; 3]>> {
    let Some(root) = stu.root() else {
        return Ok(Vec::new());
    };
    let Some(Value::Array(entries)) = root.stored(SHAPES) else {
        return Ok(Vec::new());
    };

    let mut triangles = Vec::new();
    for item in entries {
        let Some(wrapper) = stu.resolve(item) else {
            continue;
        };
        let Some(holder) = wrapper.stored(HOLDER).and_then(|v| stu.resolve(v)) else {
            continue;
        };
        if holder.class != RAY_MESH_HOLDER {
            continue;
        }
        let shape = wrapper
            .stored(SHAPE)
            .and_then(|v| stu.resolve(v))
            .ok_or_else(|| asset_error("receiver shape holder is missing its shape object"))?;
        let raw_tris = extract_receiver_shape_triangles(stu, shape, holder)?;
        if raw_tris.is_empty() {
            continue;
        }
        let bone = match wrapper.stored(NODE) {
            None => None,
            Some(Value::Int(value)) => Some(
                i32::try_from(*value).map_err(|_| asset_error("invalid receiver bone ID"))? as u32,
            ),
            Some(value) => {
                Some(as_u32(value).ok_or_else(|| asset_error("invalid receiver bone ID"))?)
            }
        };
        let matrix = match bone {
            None => IDENTITY,
            Some(bone_id) => *bone_matrices.get(&bone_id).ok_or_else(|| {
                asset_error(format!(
                    "receiver shape lacks reference bone 0x{bone_id:08X}"
                ))
            })?,
        };
        for [a, b, c] in raw_tris {
            let tri = [
                transform_point(&matrix, a),
                transform_point(&matrix, b),
                transform_point(&matrix, c),
            ];
            if tri.iter().flatten().any(|axis| !axis.is_finite()) {
                return Err(asset_error("nonfinite native receiver triangle"));
            }
            triangles.push(tri);
        }
    }
    Ok(triangles)
}

/// Attach `raycast_receiver` records to every matching entry across `bodies`,
/// `entities`, and `persistent_projectiles` in `bundle`, plus
/// `raycast_receiver_metadata`.
pub fn attach_raycast_receivers(install: &Install, bundle: &mut Json) -> Result<Vec<String>> {
    attach_raycast_receivers_with_loader(
        bundle,
        |guid| install.stu(guid),
        |guid| install.raw(guid),
        |guid| install.stu(guid),
    )
}

/// Testable core of [`attach_raycast_receivers`] using caller-supplied asset loaders.
pub fn attach_raycast_receivers_with_loader(
    bundle: &mut Json,
    mut read_entity: impl FnMut(u64) -> Result<Asset>,
    mut read_model: impl FnMut(u64) -> Result<Vec<u8>>,
    mut read_receiver: impl FnMut(u64) -> Result<Asset>,
) -> Result<Vec<String>> {
    let Some(root) = bundle.as_object() else {
        return Err(asset_error("graph bundle root must be a JSON object"));
    };
    let mut definitions = BTreeSet::new();
    for table in DEFINITION_TABLES {
        if let Some(map) = root.get(table).and_then(Json::as_object) {
            definitions.extend(map.keys().cloned());
        }
    }

    let mut model_cache: HashMap<u64, (Vec<Triangle>, String)> = HashMap::new();
    let mut policy_cache: HashMap<u64, ReceiverPolicy> = HashMap::new();
    let mut records: BTreeMap<String, Json> = BTreeMap::new();

    for guid_key in definitions {
        let entity_guid = parse_hex_guid(&guid_key)?;
        let entity_asset = read_entity(entity_guid)?;
        let Some((model_guid, receiver_guid)) = entity_receiver_refs(&entity_asset)? else {
            continue;
        };
        if let std::collections::hash_map::Entry::Vacant(entry) = model_cache.entry(model_guid) {
            let model_bytes = read_model(model_guid)?;
            let triangles = model_receiver_triangles(&model_bytes)?;
            let sha256 = sha256_hex(&model_bytes);
            entry.insert((triangles, sha256));
        }
        let (triangles, model_sha256) = &model_cache[&model_guid];
        if triangles.is_empty() {
            continue;
        }
        if let std::collections::hash_map::Entry::Vacant(entry) = policy_cache.entry(receiver_guid)
        {
            let receiver_asset = read_receiver(receiver_guid)?;
            let policy = receiver_policy(&receiver_asset)?;
            entry.insert(policy);
        }
        let policy = &policy_cache[&receiver_guid];
        let record = json!({
            "model": guid_name(model_guid),
            "resource": guid_name(receiver_guid),
            "model_sha256": model_sha256,
            "triangles": triangles,
            "default_flags": policy.default_flags,
            "overrides": policy.overrides,
        });
        records.insert(guid_key, record);
    }

    // Publish only after every required model and policy decoded cleanly.
    let imported: Vec<String> = records.keys().cloned().collect();
    let catalog_sha256 = receiver_catalog_sha256(bundle)?;
    let root = bundle
        .as_object_mut()
        .ok_or_else(|| asset_error("graph bundle root must be a JSON object"))?;
    for table in DEFINITION_TABLES {
        if let Some(map) = root.get_mut(table).and_then(Json::as_object_mut) {
            for (guid, entry) in map.iter_mut() {
                let Some(obj) = entry.as_object_mut() else {
                    continue;
                };
                if let Some(record) = records.get(guid) {
                    obj.insert("raycast_receiver".into(), record.clone());
                } else {
                    obj.remove("raycast_receiver");
                }
            }
        }
    }
    root.insert(
        "raycast_receiver_metadata".into(),
        json!({
            "version": 1,
            "build": BUILD,
            "definition_catalog_sha256": catalog_sha256,
            "imported": imported,
        }),
    );
    Ok(imported)
}

fn receiver_catalog_sha256(bundle: &Json) -> Result<String> {
    let mut catalog = Map::new();
    for table in DEFINITION_TABLES {
        let mut keys: Vec<String> = bundle
            .get(table)
            .and_then(Json::as_object)
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        catalog.insert(table.into(), json!(keys));
    }
    let bytes = serde_json::to_vec(&Json::Object(catalog))
        .map_err(|e| asset_error(format!("serialize receiver catalog: {e}")))?;
    Ok(sha256_hex(&bytes))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn parse_hex_guid(text: &str) -> Result<u64> {
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .ok_or_else(|| asset_error(format!("expected 0x-prefixed GUID, got {text:?}")))?;
    u64::from_str_radix(hex, 16).map_err(|_| asset_error(format!("invalid hex GUID {text:?}")))
}

fn read_result_flags(asset: &Asset, value: &Value) -> Result<u32> {
    let result = asset
        .resolve(value)
        .ok_or_else(|| asset_error("unresolved STURayCastReceiverResult reference"))?;
    if result.class != STU_RAYCAST_RECEIVER_RESULT {
        return Err(asset_error(format!(
            "unexpected result class 0x{:08X} in STURayCastReceiver",
            result.class
        )));
    }
    match result.stored(FIELD_RESULT_FLAGS) {
        Some(v) => as_u32(v)
            .ok_or_else(|| asset_error("invalid m_flags value in STURayCastReceiverResult")),
        None => Ok(0),
    }
}

fn parse_reference_bone_matrices(skeleton: &[u8]) -> Result<HashMap<u32, [f64; 16]>> {
    if skeleton.len() < 94 {
        return Err(asset_error("truncated model skeleton header"));
    }
    let count = usize::from(u16_le(skeleton, 92));
    if count == 0 {
        return Ok(HashMap::new());
    }
    let hierarchy = i64_le(skeleton, 0);
    let transforms = i64_le(skeleton, 32);
    let ids = i64_le(skeleton, 48);
    for (offset, stride) in [(hierarchy, 6usize), (transforms, 48usize), (ids, 4usize)] {
        let valid = usize::try_from(offset)
            .ok()
            .filter(|&off| off > 0)
            .and_then(|off| count.checked_mul(stride)?.checked_add(off))
            .is_some_and(|end| end <= skeleton.len());
        if !valid {
            return Err(asset_error("truncated model skeleton table"));
        }
    }
    let hierarchy_off = hierarchy as usize;
    let transforms_off = transforms as usize;
    let ids_off = ids as usize;

    let mut names = Vec::with_capacity(count);
    for i in 0..count {
        names.push(u32_le(skeleton, ids_off + 4 * i));
    }

    let mut matrices: HashMap<u32, [f64; 16]> = HashMap::with_capacity(count);
    for (index, &bone) in names.iter().enumerate() {
        let parent = i16_le(skeleton, hierarchy_off + 6 * index + 4);
        if parent < -1
            || (parent >= 0 && (parent as usize) >= index)
            || matrices.contains_key(&bone)
        {
            return Err(asset_error("invalid model skeleton hierarchy"));
        }
        let base = transforms_off + 48 * index;
        let rot = [
            f64::from(f32_le(skeleton, base)),
            f64::from(f32_le(skeleton, base + 4)),
            f64::from(f32_le(skeleton, base + 8)),
            f64::from(f32_le(skeleton, base + 12)),
        ];
        let scale = [
            f64::from(f32_le(skeleton, base + 16)),
            f64::from(f32_le(skeleton, base + 20)),
            f64::from(f32_le(skeleton, base + 24)),
        ];
        let trans = [
            f64::from(f32_le(skeleton, base + 32)),
            f64::from(f32_le(skeleton, base + 36)),
            f64::from(f32_le(skeleton, base + 40)),
        ];
        if rot
            .into_iter()
            .chain(scale)
            .chain(trans)
            .any(|v| !v.is_finite())
        {
            return Err(asset_error("invalid model skeleton transform"));
        }
        let local = bone_local_matrix(rot, scale, trans);
        let outer = if parent >= 0 {
            matrices[&names[parent as usize]]
        } else {
            IDENTITY
        };
        matrices.insert(bone, mul_col_major(&outer, &local));
    }
    Ok(matrices)
}

/// Column-major local transform matrix matching `ow174/game/props.py::BoneTransform::matrix()`.
fn bone_local_matrix(rot: [f64; 4], scale: [f64; 3], trans: [f64; 3]) -> [f64; 16] {
    let [x, y, z, w] = rot;
    let [sx, sy, sz] = scale;
    let [tx, ty, tz] = trans;
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    let xy = x * y;
    let xz = x * z;
    let yz = y * z;
    let wx = w * x;
    let wy = w * y;
    let wz = w * z;
    [
        (1.0 - 2.0 * (yy + zz)) * sx,
        2.0 * (xy + wz) * sx,
        2.0 * (xz - wy) * sx,
        0.0,
        2.0 * (xy - wz) * sy,
        (1.0 - 2.0 * (xx + zz)) * sy,
        2.0 * (yz + wx) * sy,
        0.0,
        2.0 * (xz + wy) * sz,
        2.0 * (yz - wx) * sz,
        (1.0 - 2.0 * (xx + yy)) * sz,
        0.0,
        tx,
        ty,
        tz,
        1.0,
    ]
}

fn mul_col_major(outer: &[f64; 16], local: &[f64; 16]) -> [f64; 16] {
    let mut out = [0.0f64; 16];
    for column in 0..4 {
        for row in 0..4 {
            out[4 * column + row] = (0..4)
                .map(|k| outer[4 * k + row] * local[4 * column + k])
                .sum();
        }
    }
    out
}

fn transform_point(matrix: &[f64; 16], [x, y, z]: [f64; 3]) -> [f64; 3] {
    [
        matrix[0] * x + matrix[4] * y + matrix[8] * z + matrix[12],
        matrix[1] * x + matrix[5] * y + matrix[9] * z + matrix[13],
        matrix[2] * x + matrix[6] * y + matrix[10] * z + matrix[14],
    ]
}

fn holder_mask(stu: &Asset, holder: &Object) -> u16 {
    let flags_obj = holder.stored(FLAGS).and_then(|v| stu.resolve(v));
    let mut mask = DEFAULT_MASK;
    for (&field, &bit) in FLAG_FIELDS.iter().zip(FLAG_BITS.iter()) {
        if let Some(val) = flags_obj.and_then(|obj| obj.stored(field)).and_then(as_u8) {
            if val != 0 {
                mask |= 1u16 << bit;
            } else {
                mask &= !(1u16 << bit);
            }
        }
    }
    mask
}

fn extract_receiver_shape_triangles(
    stu: &Asset,
    shape: &Object,
    holder: &Object,
) -> Result<Vec<[[f64; 3]; 3]>> {
    let mask = holder_mask(stu, holder);
    match shape.class {
        MESH => {
            let vertices = vec3_array(shape.stored(VERTICES))?;
            let raw = byte_array(shape.stored(TRIANGLES))?;
            if raw.len() % 32 != 0 {
                return Err(asset_error(
                    "truncated triangle record buffer in receiver mesh shape",
                ));
            }
            let mut out = Vec::new();
            let mut k = 0usize;
            while k + 32 <= raw.len() {
                let a = u32_le(&raw, k) as usize;
                let b = u32_le(&raw, k + 4) as usize;
                let c = u32_le(&raw, k + 8) as usize;
                let own = u16_le(&raw, k + 28);
                if a >= vertices.len() || b >= vertices.len() || c >= vertices.len() {
                    return Err(asset_error(
                        "out-of-bounds vertex index in receiver mesh shape",
                    ));
                }
                if (own & ALL_CATEGORIES) != 0 {
                    out.push([vertices[a], vertices[b], vertices[c]]);
                }
                k += 32;
            }
            Ok(out)
        }
        _ if (mask & ALL_CATEGORIES) == 0 => Ok(Vec::new()),
        CONVEX => {
            let vertices = vec3_array(shape.stored(VERTICES))?;
            let planes = vec4_array(shape.stored(PLANES))?;
            let edges_raw = byte_array(shape.stored(HALF_EDGES))?;
            if edges_raw.len() % 4 != 0 {
                return Err(asset_error(
                    "truncated half-edge buffer in receiver convex hull",
                ));
            }
            let mut half_edges = Vec::with_capacity(edges_raw.len() / 4);
            let mut n = 0usize;
            while n + 4 <= edges_raw.len() {
                half_edges.push((
                    edges_raw[n] as i8,
                    edges_raw[n + 1],
                    edges_raw[n + 2],
                    edges_raw[n + 3],
                ));
                n += 4;
            }
            let faces = byte_array(shape.stored(FACES))?;
            if vertices.is_empty() || planes.len() != faces.len() || half_edges.is_empty() {
                return Err(asset_error("malformed receiver convex hull geometry"));
            }
            let mut out = Vec::new();
            for &first in &faces {
                let mut loop_pts = Vec::new();
                let mut edge = usize::from(first);
                let mut closed = false;
                for _ in 0..half_edges.len() {
                    let &(_, origin, _, following) = half_edges.get(edge).ok_or_else(|| {
                        asset_error("out-of-bounds half-edge in receiver convex hull")
                    })?;
                    let pt = *vertices.get(usize::from(origin)).ok_or_else(|| {
                        asset_error("out-of-bounds vertex in receiver convex hull")
                    })?;
                    loop_pts.push(pt);
                    edge = usize::from(following);
                    if edge == usize::from(first) {
                        closed = true;
                        break;
                    }
                }
                if !closed || loop_pts.len() < 3 {
                    return Err(asset_error("unclosed or degenerate face in receiver hull"));
                }
                for k in 1..(loop_pts.len() - 1) {
                    out.push([loop_pts[0], loop_pts[k], loop_pts[k + 1]]);
                }
            }
            Ok(out)
        }
        CAPSULE => {
            let a = vec3_stored(shape, POINT_A)?;
            let b = vec3_stored(shape, POINT_B)?;
            let radius = f64_stored(shape, RADIUS)?;
            if !radius.is_finite() || radius <= 0.0 {
                return Err(asset_error("invalid radius in receiver capsule shape"));
            }
            Ok(prism(a, b, radius, PRISM_SIDES))
        }
        SPHERE => {
            let centre = vec3_stored(shape, CENTRE)?;
            let radius = f64_stored(shape, RADIUS)?;
            if !radius.is_finite() || radius <= 0.0 {
                return Err(asset_error("invalid radius in receiver sphere shape"));
            }
            Ok(prism(centre, centre, radius, PRISM_SIDES))
        }
        other => Err(asset_error(format!(
            "unsupported receiver shape class 0x{other:08X}"
        ))),
    }
}

/// Closed prism around capsule segment `[a, b]` (or sphere when `a == b`),
/// matching `ow174/game/props.py::prism`.
fn prism(a: [f64; 3], b: [f64; 3], radius: f64, sides: usize) -> Vec<[[f64; 3]; 3]> {
    let raw_axis = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let length =
        (raw_axis[0] * raw_axis[0] + raw_axis[1] * raw_axis[1] + raw_axis[2] * raw_axis[2]).sqrt();
    let axis = if length > 1e-6 {
        [
            raw_axis[0] / length,
            raw_axis[1] / length,
            raw_axis[2] / length,
        ]
    } else {
        [0.0, 1.0, 0.0]
    };
    let a = [
        a[0] - axis[0] * radius,
        a[1] - axis[1] * radius,
        a[2] - axis[2] * radius,
    ];
    let b = [
        b[0] + axis[0] * radius,
        b[1] + axis[1] * radius,
        b[2] + axis[2] * radius,
    ];
    let seed = if axis[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let dot = seed[0] * axis[0] + seed[1] * axis[1] + seed[2] * axis[2];
    let u_raw = [
        seed[0] - axis[0] * dot,
        seed[1] - axis[1] * dot,
        seed[2] - axis[2] * dot,
    ];
    let u_norm = (u_raw[0] * u_raw[0] + u_raw[1] * u_raw[1] + u_raw[2] * u_raw[2]).sqrt();
    let u = [u_raw[0] / u_norm, u_raw[1] / u_norm, u_raw[2] / u_norm];
    let v = [
        axis[1] * u[2] - axis[2] * u[1],
        axis[2] * u[0] - axis[0] * u[2],
        axis[0] * u[1] - axis[1] * u[0],
    ];
    let reach = radius / (std::f64::consts::PI / sides as f64).cos();
    let mut ring_a = Vec::with_capacity(sides);
    let mut ring_b = Vec::with_capacity(sides);
    for k in 0..sides {
        let angle = std::f64::consts::TAU * (k as f64) / (sides as f64);
        let (sin_a, cos_a) = angle.sin_cos();
        let offset = [
            reach * (cos_a * u[0] + sin_a * v[0]),
            reach * (cos_a * u[1] + sin_a * v[1]),
            reach * (cos_a * u[2] + sin_a * v[2]),
        ];
        ring_a.push([a[0] + offset[0], a[1] + offset[1], a[2] + offset[2]]);
        ring_b.push([b[0] + offset[0], b[1] + offset[1], b[2] + offset[2]]);
    }
    let mut out = Vec::with_capacity(sides * 4);
    for k in 0..sides {
        let j = (k + 1) % sides;
        out.push([ring_a[k], ring_a[j], ring_b[j]]);
        out.push([ring_a[k], ring_b[j], ring_b[k]]);
    }
    for k in 1..(sides - 1) {
        out.push([ring_a[0], ring_a[k], ring_a[k + 1]]);
        out.push([ring_b[0], ring_b[k + 1], ring_b[k]]);
    }
    out
}

fn vec3_array(val: Option<&Value>) -> Result<Vec<[f64; 3]>> {
    match val {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Floats(vals) if vals.len() >= 3 => {
                    let pt = [f64::from(vals[0]), f64::from(vals[1]), f64::from(vals[2])];
                    if pt.into_iter().all(f64::is_finite) {
                        Ok(pt)
                    } else {
                        Err(asset_error("nonfinite vertex in receiver shape"))
                    }
                }
                _ => Err(asset_error("malformed vec3 entry in receiver shape")),
            })
            .collect(),
        Some(_) => Err(asset_error("expected vec3 array in receiver shape")),
    }
}

fn vec4_array(val: Option<&Value>) -> Result<Vec<[f64; 4]>> {
    match val {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Floats(vals) if vals.len() >= 4 => {
                    let p = [
                        f64::from(vals[0]),
                        f64::from(vals[1]),
                        f64::from(vals[2]),
                        f64::from(vals[3]),
                    ];
                    if p.into_iter().all(f64::is_finite) {
                        Ok(p)
                    } else {
                        Err(asset_error("nonfinite plane in receiver hull"))
                    }
                }
                _ => Err(asset_error("malformed vec4 entry in receiver hull")),
            })
            .collect(),
        Some(_) => Err(asset_error("expected vec4 array in receiver hull")),
    }
}

fn byte_array(val: Option<&Value>) -> Result<Vec<u8>> {
    match val {
        None => Ok(Vec::new()),
        Some(Value::Bytes(bytes)) => Ok(bytes.clone()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                as_u8(item).ok_or_else(|| asset_error("non-byte entry in receiver shape buffer"))
            })
            .collect(),
        Some(_) => Err(asset_error("expected byte buffer in receiver shape")),
    }
}

fn vec3_stored(obj: &Object, hash: u32) -> Result<[f64; 3]> {
    match obj.stored(hash) {
        None => Ok([0.0; 3]),
        Some(Value::Floats(vals)) if vals.len() >= 3 => {
            let pt = [f64::from(vals[0]), f64::from(vals[1]), f64::from(vals[2])];
            if pt.into_iter().all(f64::is_finite) {
                Ok(pt)
            } else {
                Err(asset_error("nonfinite vec3 field in receiver shape"))
            }
        }
        Some(_) => Err(asset_error("malformed vec3 field in receiver shape")),
    }
}

fn f64_stored(obj: &Object, hash: u32) -> Result<f64> {
    match obj.stored(hash) {
        None => Ok(0.0),
        Some(Value::Float(v)) => Ok(*v),
        Some(_) => Err(asset_error("malformed float field in receiver shape")),
    }
}

fn as_guid(val: &Value) -> Option<u64> {
    match val {
        Value::Guid(g) | Value::UInt(g) => Some(*g),
        Value::Int(i) => u64::try_from(*i).ok(),
        _ => None,
    }
}

fn as_u32(val: &Value) -> Option<u32> {
    match val {
        Value::UInt(u) | Value::Guid(u) => u32::try_from(*u).ok(),
        Value::Int(i) => u32::try_from(*i).ok(),
        _ => None,
    }
}

fn as_u8(val: &Value) -> Option<u8> {
    match val {
        Value::UInt(u) => u8::try_from(*u).ok(),
        Value::Int(i) => u8::try_from(*i).ok(),
        _ => None,
    }
}

fn u16_le(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([data[off], data[off + 1]])
}

fn i16_le(data: &[u8], off: usize) -> i16 {
    i16::from_le_bytes([data[off], data[off + 1]])
}

fn u32_le(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

fn i64_le(data: &[u8], off: usize) -> i64 {
    i64::from_le_bytes([
        data[off],
        data[off + 1],
        data[off + 2],
        data[off + 3],
        data[off + 4],
        data[off + 5],
        data[off + 6],
        data[off + 7],
    ])
}

fn f32_le(data: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(class: u32, fields: Vec<(u32, Value)>) -> Option<Object> {
        let stored = fields.len();
        Some(Object {
            class,
            fields,
            stored,
        })
    }

    fn make_chunked_00c(chunks_in: &[([u8; 4], &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for &(tag, data) in chunks_in {
            // Chunks store reversed 4-byte ASCII tag in header.
            body.extend_from_slice(&[tag[3], tag[2], tag[1], tag[0]]);
            let len = data.len() as i32;
            body.extend_from_slice(&len.to_le_bytes());
            body.extend_from_slice(&len.to_le_bytes());
            body.extend_from_slice(&0xC65Cu16.to_le_bytes());
            body.extend_from_slice(&0u16.to_le_bytes());
            body.extend_from_slice(data);
        }
        let mut out = Vec::with_capacity(16 + body.len());
        out.extend_from_slice(&0xF123_456Fu32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&((16 + body.len()) as i32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn receiver_rejects_truncated_chunk_container_instead_of_empty_success() {
        let empty = make_chunked_00c(&[]);
        assert!(model_receiver_triangles(&empty).unwrap().is_empty());
        let mut truncated = make_chunked_00c(&[(*b"MSTU", &[0; 16])]);
        truncated.truncate(truncated.len() - 1);
        assert!(model_receiver_triangles(&truncated).is_err());
        let mut bad_tail = make_chunked_00c(&[(*b"TEST", &[0; 4]), (*b"NEXT", &[0; 4])]);
        let second_tag = 16 + 16 + 4 + 12;
        bad_tail[second_tag..second_tag + 2].copy_from_slice(&0u16.to_le_bytes());
        assert!(model_receiver_triangles(&bad_tail).is_err());
    }

    #[test]
    fn receiver_prism_caps_keep_donor_winding_for_sphere_and_capsule() {
        for (a, b) in [([0.0; 3], [0.0; 3]), ([0.0; 3], [1.0, 2.0, 3.0])] {
            let triangles = prism(a, b, 1.0, 12);
            assert_eq!(triangles.len(), 44);
            assert_eq!(
                triangles[24],
                [triangles[0][0], triangles[0][1], triangles[2][1]]
            );
            assert_eq!(
                triangles[25],
                [triangles[1][2], triangles[2][2], triangles[0][2]]
            );
        }
    }

    type TestBone = (u32, i16, [f32; 4], [f32; 3], [f32; 3]);

    fn make_mskl(bones: &[TestBone]) -> Vec<u8> {
        let count = bones.len();
        let header_len = 96usize;
        let hierarchy_off = header_len;
        let transforms_off = hierarchy_off + count * 6;
        let ids_off = transforms_off + count * 48;
        let total = ids_off + count * 4;
        let mut buf = vec![0u8; total];
        buf[0..8].copy_from_slice(&(hierarchy_off as i64).to_le_bytes());
        buf[32..40].copy_from_slice(&(transforms_off as i64).to_le_bytes());
        buf[48..56].copy_from_slice(&(ids_off as i64).to_le_bytes());
        buf[92..94].copy_from_slice(&(count as u16).to_le_bytes());
        for (i, &(id, parent, rot, scale, trans)) in bones.iter().enumerate() {
            let h = hierarchy_off + 6 * i;
            buf[h + 4..h + 6].copy_from_slice(&parent.to_le_bytes());
            let t = transforms_off + 48 * i;
            let row = [
                rot[0], rot[1], rot[2], rot[3], scale[0], scale[1], scale[2], 0.0, trans[0],
                trans[1], trans[2], 0.0,
            ];
            for (lane, val) in row.into_iter().enumerate() {
                buf[t + 4 * lane..t + 4 * lane + 4].copy_from_slice(&val.to_le_bytes());
            }
            buf[ids_off + 4 * i..ids_off + 4 * i + 4].copy_from_slice(&id.to_le_bytes());
        }
        buf
    }

    fn mesh_tri_record(a: u32, b: u32, c: u32, own_mask: u16) -> Vec<u8> {
        let mut rec = vec![0u8; 32];
        rec[0..4].copy_from_slice(&a.to_le_bytes());
        rec[4..8].copy_from_slice(&b.to_le_bytes());
        rec[8..12].copy_from_slice(&c.to_le_bytes());
        rec[28..30].copy_from_slice(&own_mask.to_le_bytes());
        rec
    }

    fn make_entity_asset(model_guid: Option<u64>, receiver_guid: Option<u64>) -> Asset {
        let types = orpheus_stu::Types::get();
        let comp_map_hash = types
            .field_named(STU_ENTITY_DEFINITION, "m_componentMap")
            .expect("m_componentMap")
            .hash;
        let model_field_hash = types
            .field_named(STU_MODEL_COMPONENT, "m_model")
            .expect("m_model")
            .hash;

        let mut instances = Vec::new();
        let mut map_entries = Vec::new();
        instances.push(None); // placeholder for root at 0
        if let Some(m) = model_guid {
            let idx = instances.len();
            instances.push(obj(
                STU_MODEL_COMPONENT,
                vec![(model_field_hash, Value::Guid(m))],
            ));
            map_entries.push((u64::from(STU_MODEL_COMPONENT), Some(idx)));
        }
        if let Some(r) = receiver_guid {
            let idx = instances.len();
            instances.push(obj(
                STU_RAYCAST_RECEIVER_COMPONENT,
                vec![(FIELD_RAYCAST_RECEIVER, Value::Guid(r))],
            ));
            map_entries.push((u64::from(STU_RAYCAST_RECEIVER_COMPONENT), Some(idx)));
        }
        instances[0] = obj(
            STU_ENTITY_DEFINITION,
            vec![(comp_map_hash, Value::Map(map_entries))],
        );
        Asset { instances }
    }

    fn make_receiver_policy_asset(
        default_flags: u32,
        overrides: &[(Vec<u64>, Option<u32>, Option<u32>)],
    ) -> Asset {
        let mut instances = Vec::new();
        instances.push(None); // root at 0
        let default_idx = instances.len();
        instances.push(obj(
            STU_RAYCAST_RECEIVER_RESULT,
            vec![(FIELD_RESULT_FLAGS, Value::UInt(u64::from(default_flags)))],
        ));
        let mut ov_refs = Vec::new();
        for (queries, f1, f2) in overrides {
            let mut fields = vec![(
                FIELD_OVERRIDE_QUERIES,
                Value::Array(queries.iter().map(|&g| Value::Guid(g)).collect()),
            )];
            if let Some(flag) = *f1 {
                let idx = instances.len();
                instances.push(obj(
                    STU_RAYCAST_RECEIVER_RESULT,
                    vec![(FIELD_RESULT_FLAGS, Value::UInt(u64::from(flag)))],
                ));
                fields.push((FIELD_OVERRIDE_8EB25F67, Value::Instance(idx)));
            }
            if let Some(flag) = *f2 {
                let idx = instances.len();
                instances.push(obj(
                    STU_RAYCAST_RECEIVER_RESULT,
                    vec![(FIELD_RESULT_FLAGS, Value::UInt(u64::from(flag)))],
                ));
                fields.push((FIELD_OVERRIDE_C258455A, Value::Instance(idx)));
            }
            let ov_idx = instances.len();
            instances.push(obj(STU_RAYCAST_RECEIVER_OVERRIDE, fields));
            ov_refs.push(Value::Instance(ov_idx));
        }
        instances[0] = obj(
            STU_RAYCAST_RECEIVER,
            vec![
                (FIELD_RECEIVER_DEFAULTS, Value::Instance(default_idx)),
                (FIELD_RECEIVER_OVERRIDES, Value::Array(ov_refs)),
            ],
        );
        Asset { instances }
    }

    #[test]
    fn reference_bone_hierarchy_composes_parent_and_child_and_rejects_corrupt_mskl() {
        // Parent rotates +90deg around Y and translates (+10, 0, 0);
        // child translates (+2, 1, 0) in parent space and scales by 2.
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let mskl = make_mskl(&[
            (
                0x100,
                -1,
                [0.0, s, 0.0, s],
                [1.0, 1.0, 1.0],
                [10.0, 0.0, 0.0],
            ),
            (
                0x200,
                0,
                [0.0, 0.0, 0.0, 1.0],
                [2.0, 2.0, 2.0],
                [2.0, 1.0, 0.0],
            ),
        ]);
        let mats = parse_reference_bone_matrices(&mskl).unwrap();
        // Local point (1, 0, 0) on child -> child space (4, 1, 0) -> rotated +90deg around Y = (0, 1, -4) -> + (10, 0, 0) = (10, 1, -4).
        let pt = transform_point(&mats[&0x200], [1.0, 0.0, 0.0]);
        assert!((pt[0] - 10.0).abs() < 1e-4, "got {pt:?}");
        assert!((pt[1] - 1.0).abs() < 1e-4, "got {pt:?}");
        assert!((pt[2] + 4.0).abs() < 1e-4, "got {pt:?}");

        // Truncated header -> explicit error.
        assert!(parse_reference_bone_matrices(&[0u8; 32]).is_err());
        // Invalid parent >= index -> explicit error.
        let bad_parent = make_mskl(&[(0x100, 0, [0.0, 0.0, 0.0, 1.0], [1.0; 3], [0.0; 3])]);
        assert!(parse_reference_bone_matrices(&bad_parent).is_err());
        // Duplicate bone ID -> explicit error.
        let dup_bone = make_mskl(&[
            (0x100, -1, [0.0, 0.0, 0.0, 1.0], [1.0; 3], [0.0; 3]),
            (0x100, 0, [0.0, 0.0, 0.0, 1.0], [1.0; 3], [0.0; 3]),
        ]);
        assert!(parse_reference_bone_matrices(&dup_bone).is_err());
        // Non-finite bone transform -> explicit error.
        let nan_bone = make_mskl(&[(
            0x100,
            -1,
            [0.0, 0.0, 0.0, 1.0],
            [1.0; 3],
            [f32::NAN, 0.0, 0.0],
        )]);
        assert!(parse_reference_bone_matrices(&nan_bone).is_err());
    }

    #[test]
    fn receiver_shapes_filter_only_ray_holder_and_reject_corrupt_or_unsupported_geometry() {
        let bone_id = 0x8000_0042u32;
        let mskl = make_mskl(&[(
            bone_id,
            -1,
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 2.0, 0.0],
        )]);
        let bones = parse_reference_bone_matrices(&mskl).unwrap();

        // Model with one RAY_MESH_HOLDER mesh on a high-bit bone ID and one static collision holder (0x897B_ADC9)
        // that must NOT be selected as a raycast receiver.
        let tri_bytes = mesh_tri_record(0, 1, 2, 0xFFFF);
        let stu = Asset {
            instances: vec![
                obj(
                    0x1111,
                    vec![(
                        SHAPES,
                        Value::Array(vec![Value::Instance(1), Value::Instance(4)]),
                    )],
                ),
                // Wrapper 1: RAY_MESH_HOLDER + MESH on the signed STU representation of the bone ID.
                obj(
                    0x2222,
                    vec![
                        (SHAPE, Value::Instance(2)),
                        (HOLDER, Value::Instance(3)),
                        (NODE, Value::Int(i64::from(bone_id as i32))),
                    ],
                ),
                obj(
                    MESH,
                    vec![
                        (
                            VERTICES,
                            Value::Array(vec![
                                Value::Floats(vec![-1.0, 0.0, 0.0]),
                                Value::Floats(vec![1.0, 0.0, 0.0]),
                                Value::Floats(vec![0.0, 1.0, 0.0]),
                            ]),
                        ),
                        (TRIANGLES, Value::Bytes(tri_bytes.clone())),
                    ],
                ),
                obj(RAY_MESH_HOLDER, vec![]),
                // Wrapper 4: ordinary static collision holder -> ignored
                obj(
                    0x2222,
                    vec![(SHAPE, Value::Instance(2)), (HOLDER, Value::Instance(5))],
                ),
                obj(0x897B_ADC9, vec![]),
            ],
        };
        let tris = model_receiver_triangles_from_stu(&stu, &bones).unwrap();
        assert_eq!(tris.len(), 1);
        assert_eq!(
            tris[0],
            [[-1.0, 2.0, 0.0], [1.0, 2.0, 0.0], [0.0, 3.0, 0.0]]
        );

        // Missing reference bone -> explicit error.
        assert!(model_receiver_triangles_from_stu(&stu, &HashMap::new()).is_err());

        // Unsupported shape class under RAY_MESH_HOLDER -> explicit error.
        let bad_class = Asset {
            instances: vec![
                obj(
                    0x1111,
                    vec![(SHAPES, Value::Array(vec![Value::Instance(1)]))],
                ),
                obj(
                    0x2222,
                    vec![(SHAPE, Value::Instance(2)), (HOLDER, Value::Instance(3))],
                ),
                obj(0xDEAD_BEEF, vec![]),
                obj(RAY_MESH_HOLDER, vec![]),
            ],
        };
        assert!(model_receiver_triangles_from_stu(&bad_class, &bones).is_err());

        // Out-of-bounds vertex index in mesh -> explicit error.
        let bad_mesh = Asset {
            instances: vec![
                obj(
                    0x1111,
                    vec![(SHAPES, Value::Array(vec![Value::Instance(1)]))],
                ),
                obj(
                    0x2222,
                    vec![(SHAPE, Value::Instance(2)), (HOLDER, Value::Instance(3))],
                ),
                obj(
                    MESH,
                    vec![
                        (
                            VERTICES,
                            Value::Array(vec![Value::Floats(vec![0.0, 0.0, 0.0])]),
                        ),
                        (TRIANGLES, Value::Bytes(mesh_tri_record(0, 1, 2, 0xFFFF))),
                    ],
                ),
                obj(RAY_MESH_HOLDER, vec![]),
            ],
        };
        assert!(model_receiver_triangles_from_stu(&bad_mesh, &bones).is_err());

        // Invalid capsule radius <= 0 -> explicit error.
        let bad_capsule = Asset {
            instances: vec![
                obj(
                    0x1111,
                    vec![(SHAPES, Value::Array(vec![Value::Instance(1)]))],
                ),
                obj(
                    0x2222,
                    vec![(SHAPE, Value::Instance(2)), (HOLDER, Value::Instance(3))],
                ),
                obj(
                    CAPSULE,
                    vec![
                        (POINT_A, Value::Floats(vec![0.0, 0.0, 0.0])),
                        (POINT_B, Value::Floats(vec![0.0, 1.0, 0.0])),
                        (RADIUS, Value::Float(0.0)),
                    ],
                ),
                obj(RAY_MESH_HOLDER, vec![]),
            ],
        };
        assert!(model_receiver_triangles_from_stu(&bad_capsule, &bones).is_err());

        // Truncated MSTU chunk in .00C -> explicit error.
        let bad_00c = make_chunked_00c(&[(*b"MSTU", &[1, 2, 3, 4])]);
        assert!(model_receiver_triangles(&bad_00c).is_err());
    }

    #[test]
    fn entity_refs_policy_and_graph_store_roundtrip_work_across_all_three_tables() {
        let entity_guid = crate::guid_from_parts(0x003, 0x7110);
        let plain_guid = crate::guid_from_parts(0x003, 0x7111);
        let model_guid = crate::guid_from_parts(0x00C, 0x7110);
        let receiver_guid = crate::guid_from_parts(0x098, 0x7110);
        let crossing_query = crate::guid_from_parts(0x097, 0x010B);

        let entity_asset = make_entity_asset(Some(model_guid), Some(receiver_guid));
        assert_eq!(
            entity_receiver_refs(&entity_asset).unwrap(),
            Some((model_guid, receiver_guid))
        );
        let plain_asset = make_entity_asset(Some(model_guid), None);
        assert_eq!(entity_receiver_refs(&plain_asset).unwrap(), None);

        let policy_asset =
            make_receiver_policy_asset(0, &[(vec![crossing_query], Some(1), Some(1))]);
        let policy = receiver_policy(&policy_asset).unwrap();
        assert_eq!(policy.default_flags, 0);
        assert_eq!(policy.overrides.len(), 1);
        assert_eq!(policy.overrides[0].queries, vec!["00000000010B.097"]);
        assert_eq!(policy.overrides[0].flags_8eb25f67, Some(1));
        assert_eq!(policy.overrides[0].flags_c258455a, Some(1));

        // Corrupt policy root class -> explicit error.
        let bad_policy = Asset {
            instances: vec![obj(0xDEAD_BEEF, vec![])],
        };
        assert!(receiver_policy(&bad_policy).is_err());

        // Missing MSTU in .00C produces empty triangles (not an error, no fallback hull).
        let no_mstu_00c = make_chunked_00c(&[(*b"mskl", &make_mskl(&[]))]);
        assert!(model_receiver_triangles(&no_mstu_00c).unwrap().is_empty());

        // Verify GraphStore consumer parses our exact produced JSON across bodies/entities/persistent_projectiles.
        let key = format!("0x{entity_guid:016X}");
        let plain_key = format!("0x{plain_guid:016X}");
        let mut bundle = json!({
            "version": 1,
            "bodies": { (key.clone()): { "name": "test", "weapons": [], "graphs": [], "components": [] } },
            "entities": {
                (key.clone()): { "name": "test", "weapons": [], "graphs": [], "components": [] },
                (plain_key.clone()): { "name": "plain", "weapons": [], "graphs": [], "components": [], "raycast_receiver": { "stale": true } }
            },
            "persistent_projectiles": { (key.clone()): { "graphs": [], "components": [] } },
            "graphs": [],
            "missing": []
        });
        // Attach using a valid empty-MSTU model -> should cleanly strip stale receiver and record metadata.
        let imported = attach_raycast_receivers_with_loader(
            &mut bundle,
            |g| {
                if g == entity_guid {
                    Ok(make_entity_asset(Some(model_guid), Some(receiver_guid)))
                } else {
                    Ok(make_entity_asset(Some(model_guid), None))
                }
            },
            |_| Ok(no_mstu_00c.clone()),
            |_| {
                Ok(make_receiver_policy_asset(
                    0,
                    &[(vec![crossing_query], Some(1), Some(1))],
                ))
            },
        )
        .unwrap();
        assert!(imported.is_empty());
        assert!(
            bundle["entities"][&plain_key]
                .get("raycast_receiver")
                .is_none()
        );
        assert_eq!(bundle["raycast_receiver_metadata"]["version"], 1);
        assert_eq!(bundle["raycast_receiver_metadata"]["build"], BUILD);

        // Verify produced record JSON format deserializes cleanly into orpheus_statescript::GraphStore.
        let record = json!({
            "model": guid_name(model_guid),
            "resource": guid_name(receiver_guid),
            "model_sha256": sha256_hex(&no_mstu_00c),
            "triangles": [[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 2.0, 0.0]]],
            "default_flags": policy.default_flags,
            "overrides": policy.overrides,
        });
        for table in DEFINITION_TABLES {
            bundle[table][&key]["raycast_receiver"] = record.clone();
        }
        let store =
            orpheus_statescript::script_graph::GraphStore::from_json(bundle.to_string().as_bytes())
                .unwrap();
        let parsed = store
            .raycast_receiver(entity_guid)
            .expect("GraphStore must load produced raycast_receiver");
        assert_eq!(parsed.model, "000000007110.00C");
        assert_eq!(parsed.resource, "000000007110.098");
        assert_eq!(parsed.default_flags, 0);
        assert_eq!(parsed.overrides.len(), 1);
        assert_eq!(parsed.overrides[0].queries, vec!["00000000010B.097"]);
        assert_eq!(parsed.triangles.len(), 1);
    }
}
