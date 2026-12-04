//! Pure-Rust `.00C` model physics shapes, entity model refs, and `0x0B` ENTITY
//! chunk client placements.
//!
//! Ported from `ow174/game/props.py` and `ow174/game/contacts.py` (exact `f32`
//! vector/quaternion operations) for both `game_maps_174.json` /
//! `collision_props_174.json` and `.col` / `.rays.col` collision caches.

use std::collections::{HashMap, HashSet};

use orpheus_stu::{Asset, Object, Value};

use crate::{Result, asset_error, model::chunks};

pub const MOVER: u16 = 0x18;
pub const ALL_CATEGORIES: u16 = 0xFFFF;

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

const SHAPES: u32 = 0xCB4D_298D;
const SHAPE: u32 = 0xB7C8_314A;
const HOLDER: u32 = 0x9B04_24EB;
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
const CENTROID: u32 = 0x7D1F_C63E;

const MOTION: u32 = 0x89AA_BA94;
const NODE: u32 = 0x30F9_25F4;
const NODE_BONE: u32 = 0xCB79_EE74;
const NODE_HARDPOINT: u32 = 0xBE9D_DFDF;
const NODE_ID: u32 = 0xEDF0_511C;
const PARENT: u32 = 0xFF59_2924;
const TRANSLATION: u32 = 0x7DC1_550F;
const ROTATION: u32 = 0xAF9D_3A0C;

const STATIC: u32 = 0xB4D8_D9BB;
const SENSOR: u32 = 0x8BE6_9838;

const STU_ENTITY_DEFINITION: u32 = 0x73BB_2F3A;
const STU_MODEL_COMPONENT: u32 = 0x1918_35F9;

#[derive(Clone, Debug)]
pub struct TriangleRecord {
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub w0: i32,
    pub w1: i32,
    pub w2: i32,
    pub mask: u16,
    pub surface: u16,
}

#[derive(Clone, Debug)]
pub enum ModelShape {
    Mesh {
        mask: u16,
        vertices: Vec<[f32; 3]>,
        triangles: Vec<TriangleRecord>,
    },
    Hull {
        mask: u16,
        centroid: [f32; 3],
        vertices: Vec<[f32; 3]>,
        planes: Vec<[f32; 4]>,
        faces: Vec<u8>,
        half_edges: Vec<(i8, u8, u8, u8)>,
    },
    Capsule {
        mask: u16,
        a: [f32; 3],
        b: [f32; 3],
        radius: f32,
    },
    Sphere {
        mask: u16,
        centre: [f32; 3],
        radius: f32,
    },
}

impl ModelShape {
    /// Serialize in `ow174/game/props.py` JSON tuple shape (widening `f32` to `f64`).
    pub fn to_json(&self) -> serde_json::Value {
        let v3 = |v: [f32; 3]| -> serde_json::Value {
            serde_json::json!([f64::from(v[0]), f64::from(v[1]), f64::from(v[2])])
        };
        let v4 = |v: [f32; 4]| -> serde_json::Value {
            serde_json::json!([
                f64::from(v[0]),
                f64::from(v[1]),
                f64::from(v[2]),
                f64::from(v[3])
            ])
        };
        match self {
            Self::Mesh {
                mask,
                vertices,
                triangles,
            } => {
                let pts: Vec<serde_json::Value> = vertices.iter().copied().map(v3).collect();
                let tris: Vec<serde_json::Value> = triangles
                    .iter()
                    .map(|t| {
                        serde_json::json!([t.a, t.b, t.c, t.w0, t.w1, t.w2, t.mask, t.surface])
                    })
                    .collect();
                serde_json::json!(["mesh", *mask, pts, tris])
            }
            Self::Hull {
                mask,
                centroid,
                vertices,
                planes,
                faces,
                half_edges,
            } => {
                let pts: Vec<serde_json::Value> = vertices.iter().copied().map(v3).collect();
                let pls: Vec<serde_json::Value> = planes.iter().copied().map(v4).collect();
                let he: Vec<serde_json::Value> = half_edges
                    .iter()
                    .map(|&(t, o, f, n)| serde_json::json!([t, o, f, n]))
                    .collect();
                serde_json::json!(["hull", *mask, v3(*centroid), pts, pls, faces, he])
            }
            Self::Capsule { mask, a, b, radius } => {
                serde_json::json!(["capsule", *mask, v3(*a), v3(*b), f64::from(*radius)])
            }
            Self::Sphere {
                mask,
                centre,
                radius,
            } => serde_json::json!(["sphere", *mask, v3(*centre), f64::from(*radius)]),
        }
    }
}

/// Client-instantiated prop placement from a map's `0x0B` ENTITY chunk.
#[derive(Clone, Copy, Debug)]
pub struct ClientPlacement {
    pub definition: u64,
    pub identifier: u64,
    pub translation: [f32; 3],
    pub scale: [f32; 3],
    pub rotation: [f32; 4],
}

/// Exact `f32` vector helpers matching `ow174/game/contacts.py`.
pub fn add32(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn sub32(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn scale32(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

pub fn dot32(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] * b[0] + a[1] * b[1]) + a[2] * b[2]
}

pub fn cross32(q: [f32; 3], p: [f32; 3]) -> [f32; 3] {
    [
        q[1] * p[2] - q[2] * p[1],
        q[2] * p[0] - q[0] * p[2],
        q[0] * p[1] - q[1] * p[0],
    ]
}

/// `v` turned by quaternion `q = (x, y, z, w)` in `f32`: `v + 2 q x (w v + q x v)`.
pub fn rotate32(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let qv = [q[0], q[1], q[2]];
    let t = add32(scale32(v, q[3]), cross32(qv, v));
    let c = cross32(qv, t);
    add32(add32(c, c), v)
}

/// `v` turned back by quaternion `q` (conjugate) in `f32`.
pub fn unrotate32(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let qv = [q[0], q[1], q[2]];
    let t = add32(scale32(v, q[3]), cross32(v, qv));
    let c = cross32(t, qv);
    add32(add32(c, c), v)
}

fn rotate32_props(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [x, y, z, w] = q.map(f64::from);
    let [vx, vy, vz] = v.map(f64::from);
    let cx = f64::from((y * vz - z * vy) as f32);
    let cy = f64::from((z * vx - x * vz) as f32);
    let cz = f64::from((x * vy - y * vx) as f32);
    let ux = f64::from((f64::from((w * vx) as f32) + cx) as f32);
    let uy = f64::from((f64::from((w * vy) as f32) + cy) as f32);
    let uz = f64::from((f64::from((w * vz) as f32) + cz) as f32);
    let tx = f64::from((y * uz - z * uy) as f32);
    let ty = f64::from((z * ux - x * uz) as f32);
    let tz = f64::from((x * uy - y * ux) as f32);
    [
        (vx + f64::from((tx + tx) as f32)) as f32,
        (vy + f64::from((ty + ty) as f32)) as f32,
        (vz + f64::from((tz + tz) as f32)) as f32,
    ]
}

fn moved(point: [f32; 3], frame: ([f32; 3], [f32; 4])) -> [f32; 3] {
    let (t, q) = frame;
    let [x, y, z] = rotate32_props(q, point);
    [x + t[0], y + t[1], z + t[2]]
}

pub type EntityModelRefs = (Vec<(u64, bool)>, Vec<(u64, u64, u64)>);

type NodeTransform = ([f32; 3], [f32; 4], Option<u32>);
type NodeTable = HashMap<u32, NodeTransform>;

/// Read a `.003` `STUEntityDefinition`'s direct `(model_guid, client_only)` and
/// `(child_def, hardpoint, identifier)` references.
pub fn entity_model_refs(asset: &Asset) -> Result<EntityModelRefs> {
    let root = asset
        .root()
        .filter(|obj| obj.class == STU_ENTITY_DEFINITION)
        .ok_or_else(|| asset_error("expected an STUEntityDefinition root"))?;
    let mut models = Vec::new();
    if let Some(Value::Map(entries)) = root.get("m_componentMap") {
        for &(_, idx) in entries {
            let Some(component) = idx
                .and_then(|i| asset.instances.get(i))
                .and_then(Option::as_ref)
            else {
                continue;
            };
            if component.class != STU_MODEL_COMPONENT {
                continue;
            }
            let model = component.guid("m_model");
            if model != 0 && (model >> 48) != 0x0D00 {
                return Err(asset_error("invalid root model GUID"));
            }
            let client_only = component
                .get("m_breakableConfig")
                .and_then(|val| asset.resolve(val))
                .and_then(|cfg| cfg.stored(0xE1B0_C07F))
                .and_then(as_u8)
                .unwrap_or(0)
                == 1;
            models.push((model, client_only));
        }
    }
    let mut children = Vec::new();
    if let Some(Value::Array(items)) = root.get("m_childEntityData") {
        for item in items {
            let Some(obj) = asset.resolve(item) else {
                continue;
            };
            children.push((
                obj.guid("m_436BEFE6"),
                obj.guid("m_2D3CDFA9"),
                obj.guid("m_49F782CE"),
            ));
        }
    }
    Ok((models, children))
}

/// Read the client-instantiated (`client_id != 0`) placements from an `0x0B` ENTITY chunk.
pub fn placements(data: &[u8]) -> Vec<ClientPlacement> {
    if data.len() < 12 {
        return Vec::new();
    }
    let count = u32_le(data, 0) as usize;
    let mut position = u32_le(data, 8) as usize;
    let mut out = Vec::new();
    for _ in 0..count {
        if position + 24 + 112 > data.len() {
            break;
        }
        let size = u32_le(data, position + 20) as usize;
        let body = position + 24;
        let definition = u64_le(data, body);
        let identifier = u64_le(data, body + 8);
        let client_id = u16_le(data, body + 104);
        if client_id != 0 {
            out.push(ClientPlacement {
                definition,
                identifier,
                translation: [
                    f32_le(data, body + 24),
                    f32_le(data, body + 28),
                    f32_le(data, body + 32),
                ],
                scale: [
                    f32_le(data, body + 36),
                    f32_le(data, body + 40),
                    f32_le(data, body + 44),
                ],
                rotation: [
                    f32_le(data, body + 48),
                    f32_le(data, body + 52),
                    f32_le(data, body + 56),
                    f32_le(data, body + 60),
                ],
            });
        }
        if size == 0 {
            break;
        }
        position = position.saturating_add(size);
    }
    out
}

/// Extract static physics shapes (and optionally breakable motion=2 shape slot indices)
/// from a `.00C` model's `MSTU` chunk.
pub fn model_shapes_with_breakables(
    data: &[u8],
    category: u16,
) -> Result<(Vec<ModelShape>, Vec<usize>)> {
    let chunk_map = chunks(data).ok_or_else(|| asset_error("not a chunked .00C model"))?;
    let Some(&payload) = chunk_map.get(b"MSTU") else {
        return Ok((Vec::new(), Vec::new()));
    };
    if payload.len() < 16 {
        return Ok((Vec::new(), Vec::new()));
    }
    let offset = i64_le(payload, 0);
    let size = i64_le(payload, 8);
    if offset < 0 || size <= 0 || (offset as usize) + (size as usize) > payload.len() {
        return Err(asset_error("invalid MSTU payload slice in .00C model"));
    }
    let stu = orpheus_stu::read(&payload[offset as usize..(offset + size) as usize])
        .map_err(|error| asset_error(format!("MSTU STU decode failed: {error}")))?;
    let Some(root) = stu.root() else {
        return Ok((Vec::new(), Vec::new()));
    };
    let Some(Value::Array(entries)) = root.stored(SHAPES) else {
        return Ok((Vec::new(), Vec::new()));
    };

    let mut out = Vec::new();
    let mut breakable_slots = Vec::new();
    let mut node_table: Option<NodeTable> = None;

    for item in entries {
        let Some(wrapper) = stu.resolve(item) else {
            continue;
        };
        let Some(shape) = wrapper.stored(SHAPE).and_then(|v| stu.resolve(v)) else {
            continue;
        };
        let Some(holder) = wrapper.stored(HOLDER).and_then(|v| stu.resolve(v)) else {
            continue;
        };
        if !static_part(wrapper, holder) {
            continue;
        }
        let Some(geometry) = shape_geometry(&stu, shape, holder, category) else {
            continue;
        };
        let slot = out.len();
        if byte_stored(wrapper, MOTION, 0) == 2 {
            breakable_slots.push(slot);
        }
        let node_id = wrapper.stored(NODE).and_then(as_u32);
        let table = node_table.get_or_insert_with(|| collect_nodes(&stu));
        let frame = node_frame(table, node_id);
        out.push(match frame {
            Some(frame) => at_node(geometry, frame),
            None => geometry,
        });
    }
    Ok((out, breakable_slots))
}

pub fn model_shapes(data: &[u8], category: u16) -> Result<Vec<ModelShape>> {
    Ok(model_shapes_with_breakables(data, category)?.0)
}

fn static_part(wrapper: &Object, holder: &Object) -> bool {
    let motion = byte_stored(wrapper, MOTION, 0);
    let (holder_class, made_field, static_default) = match motion {
        0 => (0x897B_ADC9u32, 0x983E_B565u32, 1u8),
        2 => (0xE62A_2EFCu32, 0xE5FB_1A8Bu32, 1u8),
        4 => (0x82C2_BA2Cu32, 0x8C9E_3EE1u32, 0u8),
        _ => return false,
    };
    if holder.class != holder_class {
        return false;
    }
    if byte_stored(holder, made_field, 3) == 0 || byte_stored(holder, STATIC, static_default) == 0 {
        return false;
    }
    !(holder_class == 0x897B_ADC9 && byte_stored(holder, SENSOR, 0) != 0)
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

fn shape_geometry(
    stu: &Asset,
    shape: &Object,
    holder: &Object,
    category: u16,
) -> Option<ModelShape> {
    let mask = holder_mask(stu, holder);
    match shape.class {
        MESH => {
            let vertices = vec3_array(shape.stored(VERTICES));
            let raw = byte_array(shape.stored(TRIANGLES));
            let mut triangles = Vec::new();
            let mut k = 0usize;
            while k + 32 <= raw.len() {
                let a = u32_le(&raw, k);
                let b = u32_le(&raw, k + 4);
                let c = u32_le(&raw, k + 8);
                let w0 = i32_le(&raw, k + 12);
                let w1 = i32_le(&raw, k + 16);
                let w2 = i32_le(&raw, k + 20);
                let surface = u16_le(&raw, k + 26);
                let own = u16_le(&raw, k + 28);
                let len = vertices.len() as u32;
                if (own & category) != 0 && a.max(b).max(c) < len {
                    let norm_w = |w: i32| {
                        if w >= 0 && (w as usize) < vertices.len() {
                            w
                        } else {
                            -1
                        }
                    };
                    triangles.push(TriangleRecord {
                        a,
                        b,
                        c,
                        w0: norm_w(w0),
                        w1: norm_w(w1),
                        w2: norm_w(w2),
                        mask: own,
                        surface,
                    });
                }
                k += 32;
            }
            (!triangles.is_empty()).then_some(ModelShape::Mesh {
                mask,
                vertices,
                triangles,
            })
        }
        _ if (mask & category) == 0 => None,
        CONVEX => {
            let vertices = vec3_array(shape.stored(VERTICES));
            let planes = vec4_array(shape.stored(PLANES));
            let edges_raw = byte_array(shape.stored(HALF_EDGES));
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
            let faces = byte_array(shape.stored(FACES));
            if !vertices.is_empty() && planes.len() == faces.len() {
                Some(ModelShape::Hull {
                    mask,
                    centroid: vec3_stored(shape, CENTROID),
                    vertices,
                    planes,
                    faces,
                    half_edges,
                })
            } else {
                None
            }
        }
        CAPSULE => Some(ModelShape::Capsule {
            mask,
            a: vec3_stored(shape, POINT_A),
            b: vec3_stored(shape, POINT_B),
            radius: f32_stored(shape, RADIUS),
        }),
        SPHERE => Some(ModelShape::Sphere {
            mask,
            centre: vec3_stored(shape, CENTRE),
            radius: f32_stored(shape, RADIUS),
        }),
        _ => None,
    }
}

fn collect_nodes(stu: &Asset) -> NodeTable {
    let mut out = HashMap::new();
    for obj in stu.instances.iter().flatten() {
        if obj.class != NODE_BONE && obj.class != NODE_HARDPOINT {
            continue;
        }
        let Some(id) = obj.stored(NODE_ID).and_then(as_u32) else {
            continue;
        };
        let translation = vec3_stored(obj, TRANSLATION);
        let rotation = obj
            .stored(ROTATION)
            .and_then(|v| match v {
                Value::Floats(vals) if vals.len() >= 4 => {
                    Some([vals[0], vals[1], vals[2], vals[3]])
                }
                _ => None,
            })
            .unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let parent = obj.stored(PARENT).and_then(as_u32);
        out.insert(id, (translation, rotation, parent));
    }
    out
}

fn node_frame(table: &NodeTable, mut number: Option<u32>) -> Option<([f32; 3], [f32; 4])> {
    let mut translation = [0.0f32; 3];
    let mut rotation = [0.0f32, 0.0, 0.0, 1.0];
    let mut seen = HashSet::new();
    while let Some(id) = number {
        if !seen.insert(id) {
            break;
        }
        let Some(&(t, q, parent)) = table.get(&id) else {
            break;
        };
        let rot_t = rotate32_props(q, translation);
        translation = [rot_t[0] + t[0], rot_t[1] + t[1], rot_t[2] + t[2]];
        let [x1, y1, z1, w1] = q.map(f64::from);
        let [x2, y2, z2, w2] = rotation.map(f64::from);
        rotation = [
            (w1 * x2 + x1 * w2 + y1 * z2 - z1 * y2) as f32,
            (w1 * y2 - x1 * z2 + y1 * w2 + z1 * x2) as f32,
            (w1 * z2 + x1 * y2 - y1 * x2 + z1 * w2) as f32,
            (w1 * w2 - x1 * x2 - y1 * y2 - z1 * z2) as f32,
        ];
        number = parent;
    }
    if rotation == [0.0, 0.0, 0.0, 1.0] && translation.iter().all(|v| f64::from(*v).abs() < 1e-12) {
        None
    } else {
        Some((translation, rotation))
    }
}

fn at_node(shape: ModelShape, frame: ([f32; 3], [f32; 4])) -> ModelShape {
    match shape {
        ModelShape::Mesh {
            mask,
            vertices,
            triangles,
        } => ModelShape::Mesh {
            mask,
            vertices: vertices.into_iter().map(|p| moved(p, frame)).collect(),
            triangles,
        },
        ModelShape::Hull {
            mask,
            centroid,
            vertices,
            planes,
            faces,
            half_edges,
        } => {
            let (t, q) = frame;
            let turned = planes
                .into_iter()
                .map(|[nx, ny, nz, w]| {
                    let n = rotate32_props(q, [nx, ny, nz]);
                    let d = w + (((n[0] * t[0]) + (n[1] * t[1])) + (n[2] * t[2]));
                    [n[0], n[1], n[2], d]
                })
                .collect();
            ModelShape::Hull {
                mask,
                centroid: moved(centroid, frame),
                vertices: vertices.into_iter().map(|p| moved(p, frame)).collect(),
                planes: turned,
                faces,
                half_edges,
            }
        }
        ModelShape::Capsule { mask, a, b, radius } => ModelShape::Capsule {
            mask,
            a: moved(a, frame),
            b: moved(b, frame),
            radius,
        },
        ModelShape::Sphere {
            mask,
            centre,
            radius,
        } => ModelShape::Sphere {
            mask,
            centre: moved(centre, frame),
            radius,
        },
    }
}

fn byte_stored(obj: &Object, field: u32, default: u8) -> u8 {
    obj.stored(field).and_then(as_u8).unwrap_or(default)
}

fn as_u8(val: &Value) -> Option<u8> {
    match val {
        Value::UInt(v) => Some(*v as u8),
        Value::Int(v) => Some(*v as u8),
        _ => None,
    }
}

fn as_u32(val: &Value) -> Option<u32> {
    match val {
        Value::UInt(v) => Some(*v as u32),
        Value::Int(v) => Some(*v as u32),
        Value::Guid(v) => Some(*v as u32),
        _ => None,
    }
}

fn vec3_stored(obj: &Object, field: u32) -> [f32; 3] {
    match obj.stored(field) {
        Some(Value::Floats(vals)) if vals.len() >= 3 => [vals[0], vals[1], vals[2]],
        _ => [0.0, 0.0, 0.0],
    }
}

fn f32_stored(obj: &Object, field: u32) -> f32 {
    match obj.stored(field) {
        Some(Value::Float(v)) => *v as f32,
        _ => 0.0,
    }
}

fn vec3_array(val: Option<&Value>) -> Vec<[f32; 3]> {
    let Some(Value::Array(items)) = val else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| match item {
            Value::Floats(v) if v.len() >= 3 => [v[0], v[1], v[2]],
            _ => [0.0, 0.0, 0.0],
        })
        .collect()
}

fn vec4_array(val: Option<&Value>) -> Vec<[f32; 4]> {
    let Some(Value::Array(items)) = val else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| match item {
            Value::Floats(v) if v.len() >= 4 => [v[0], v[1], v[2], v[3]],
            _ => [0.0, 0.0, 0.0, 0.0],
        })
        .collect()
}

fn byte_array(val: Option<&Value>) -> Vec<u8> {
    let Some(Value::Array(items)) = val else {
        return Vec::new();
    };
    items.iter().filter_map(as_u8).collect()
}

fn u16_le(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().expect("2 bytes"))
}

fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

fn i32_le(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

fn u64_le(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

fn i64_le(bytes: &[u8], at: usize) -> i64 {
    i64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

fn f32_le(bytes: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}
