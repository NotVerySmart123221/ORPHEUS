//! Pure-Rust map static collision caches (`collision/<XXXX>.col` and
//! `collision/<XXXX>.rays.col`, format `OW174COL` v5).
//!
//! Ported from `ow174/game/collision.py` and the `breakable_model_shapes`
//! annotation in `scripts/runtime_install.py`. Reads each map's `0x11`
//! collision chunk and `0x0B` entity placeable chunk plus `.00C` prop physics
//! shapes directly from CASC and compresses the geometry payload with pure-Rust
//! `lzma-rust2` (`XzWriter`).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::Write,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use lzma_rust2::{XzOptions, XzWriter};
use serde_json::{Map, Value as Json, json};

use crate::{
    Install, Output, Result, asset_error, guid_hex,
    maps::{self, COLLISION_KEYS, COLLISION_PROPS, GAME_MAPS, PRACTICE_RANGE_MAP},
    prop_shapes::{self, ALL_CATEGORIES, MOVER, ModelShape, TriangleRecord},
};

pub const MAGIC: &[u8; 8] = b"OW174COL";
pub const VERSION: u32 = 5;
pub const RAY_GEOMETRY: &str = "expanded-static-rays";
pub const RAY_PROP_SCOPE: &str = "indexed-static-models";

const ENTITY_CHUNK_TYPE: u64 = 0x0B;
const COLLISION_CHUNK_TYPE: u64 = 0x11;
const PRACTICE_RANGE_NAME: &str = "Practice Range";

const KIND_SPHERE: u8 = 0;
const KIND_CAPSULE: u8 = 1;
const KIND_HULL: u8 = 2;
const KIND_MESH: u8 = 3;

#[derive(Clone, Debug)]
struct ChunkMesh {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<MeshTriangle>,
}

#[derive(Clone, Copy, Debug)]
struct MeshTriangle {
    corners_and_wings: [i32; 6],
    mask: u16,
    surface: u16,
}

#[derive(Clone, Debug)]
struct ChunkHull {
    mask: u16,
    centroid: [f32; 3],
    vertices: Vec<[f32; 3]>,
    planes: Vec<[f32; 4]>,
    faces: Vec<u8>,
    half_edges: Vec<(i8, u8, u8, u8)>,
}

struct PlacementRecord {
    model: u32,
    group: u16,
    translation: [f32; 3],
    scale: [f32; 3],
    rotation: [f32; 4],
}

type ModelCache = HashMap<(u64, u16), (Vec<ModelShape>, Vec<usize>)>;

struct KeptPlacement {
    model: u32,
    identifier: u64,
    translation: [f32; 3],
    scale: [f32; 3],
    rotation: [f32; 4],
}

pub fn chunk_guid(map_guid: u64) -> u64 {
    0x0DD0_0000_0000_0000 | (COLLISION_CHUNK_TYPE << 32) | (map_guid & 0xFFFF_FFFF)
}

fn entity_chunk_guid(map_guid: u64) -> u64 {
    0x0DD0_0000_0000_0000 | (ENTITY_CHUNK_TYPE << 32) | (map_guid & 0xFFFF_FFFF)
}

pub fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    derive_with_progress(
        install,
        out,
        crate::ProgressCtx {
            step_index: 1,
            total_steps: 1,
            step_name: "collision",
            sink: &crate::NoopProgress,
        },
    )
}

pub fn derive_with_progress(
    install: &Install,
    out: &Path,
    progress: crate::ProgressCtx<'_>,
) -> Result<Vec<Output>> {
    progress.report(0, 1, "loading map catalogs");
    let (game_maps, collision_keys, collision_props) = load_map_catalogs(install, out)?;
    let map_table = game_maps
        .as_object()
        .ok_or_else(|| asset_error("game_maps_174.json: expected a JSON object"))?;
    let keys_table = collision_keys
        .as_object()
        .ok_or_else(|| asset_error("collision_keys_174.json: expected a JSON object"))?;

    let mut hosted: BTreeSet<u64> = map_table.keys().filter_map(|k| parse_hex_guid(k)).collect();
    hosted.insert(PRACTICE_RANGE_MAP);

    let mut selected: Vec<u64> = keys_table
        .keys()
        .filter_map(|k| parse_hex_guid(k))
        .filter(|guid| hosted.contains(guid))
        .collect();
    selected.sort_unstable();

    let props_index = PropsIndex::parse(&collision_props)?;
    let mut model_cache: ModelCache = HashMap::new();
    let mut jobs: Vec<(String, Vec<u8>, Vec<u8>)> = Vec::with_capacity(selected.len() * 2);

    for map_guid in selected {
        let map_hex = guid_hex(map_guid);
        let name = if map_guid == PRACTICE_RANGE_MAP {
            PRACTICE_RANGE_NAME.to_owned()
        } else {
            map_table
                .get(&map_hex)
                .and_then(|row| row.get("name"))
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .map_or_else(|| format!("0x{map_guid:X}"), str::to_owned)
        };
        let ckey = keys_table
            .get(&map_hex)
            .and_then(|row| row.get("ckey"))
            .and_then(Json::as_str)
            .ok_or_else(|| asset_error(format!("missing collision ckey for {map_hex}")))?;

        let chunk_bytes = install.raw(chunk_guid(map_guid))?;
        let placed = if props_index.maps.contains(&map_guid) {
            let entity_bytes = install.raw(entity_chunk_guid(map_guid))?;
            prop_shapes::placements(&entity_bytes)
        } else {
            Vec::new()
        };

        for ray_geometry in [false, true] {
            let (header_bytes, raw_payload) = prepare_map_payload(
                install,
                map_guid,
                &name,
                ckey,
                &chunk_bytes,
                &placed,
                &props_index,
                &mut model_cache,
                ray_geometry,
            )?;
            let index = map_guid & 0xFFFF_FFFF;
            let path = if ray_geometry {
                format!("collision/{index:04X}.rays.col")
            } else {
                format!("collision/{index:04X}.col")
            };
            jobs.push((path, header_bytes, raw_payload));
        }
    }

    let total_jobs = jobs.len().max(1);
    progress.report(0, total_jobs, "compressing map .col");
    let workers = thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .min(jobs.len().max(1));
    let next = AtomicUsize::new(0);
    let completed = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<Result<Output>>>> =
        (0..jobs.len()).map(|_| Mutex::new(None)).collect();

    thread::scope(|scope| {
        for _ in 0..workers {
            let jobs_ref = &jobs;
            let next_ref = &next;
            let completed_ref = &completed;
            let results_ref = &results;
            scope.spawn(move || {
                loop {
                    let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= jobs_ref.len() {
                        break;
                    }
                    let (ref path, ref header_bytes, ref raw_payload) = jobs_ref[idx];
                    let res = compress_map_blob(header_bytes, raw_payload).map(|bytes| Output {
                        path: path.clone(),
                        bytes,
                    });
                    *results_ref[idx].lock().expect("result lock") = Some(res);
                    let done = completed_ref.fetch_add(1, Ordering::Relaxed) + 1;
                    progress.report(done, total_jobs, path.as_str());
                }
            });
        }
    });

    let mut outputs = Vec::with_capacity(jobs.len());
    for slot in results {
        let res = slot
            .into_inner()
            .expect("result lock")
            .expect("every job completed")?;
        outputs.push(res);
    }

    Ok(outputs)
}

/// Build a single map's `.col` or `.rays.col` cache bytes on demand.
pub fn build_single_map(
    install: &Install,
    map_guid: u64,
    name: &str,
    ray_geometry: bool,
    collision_keys: &Json,
    collision_props: &Json,
) -> Result<Vec<u8>> {
    let map_hex = guid_hex(map_guid);
    let ckey = collision_keys
        .get(&map_hex)
        .and_then(|row| row.get("ckey"))
        .and_then(Json::as_str)
        .ok_or_else(|| asset_error(format!("no collision chunk known for {map_hex}")))?;
    let props_index = PropsIndex::parse(collision_props)?;
    let chunk_bytes = install.raw(chunk_guid(map_guid))?;
    let placed = if props_index.maps.contains(&map_guid) {
        let entity_bytes = install.raw(entity_chunk_guid(map_guid))?;
        prop_shapes::placements(&entity_bytes)
    } else {
        Vec::new()
    };
    let mut model_cache = HashMap::new();
    let (header_bytes, raw_payload) = prepare_map_payload(
        install,
        map_guid,
        name,
        ckey,
        &chunk_bytes,
        &placed,
        &props_index,
        &mut model_cache,
        ray_geometry,
    )?;
    compress_map_blob(&header_bytes, &raw_payload)
}

struct PropsIndex {
    maps: BTreeSet<u64>,
    defs: HashMap<u64, u64>,
}

impl PropsIndex {
    fn parse(props: &Json) -> Result<Self> {
        let maps_obj = props
            .get("maps")
            .and_then(Json::as_object)
            .ok_or_else(|| asset_error("collision_props_174.json: missing maps"))?;
        let defs_obj = props
            .get("defs")
            .and_then(Json::as_object)
            .ok_or_else(|| asset_error("collision_props_174.json: missing defs"))?;
        let maps = maps_obj.keys().filter_map(|k| parse_hex_guid(k)).collect();
        let mut defs = HashMap::with_capacity(defs_obj.len());
        for (def_k, model_v) in defs_obj {
            if let (Some(def_guid), Some(model_guid)) = (
                parse_hex_guid(def_k),
                model_v.as_str().and_then(parse_hex_guid),
            ) {
                defs.insert(def_guid, model_guid);
            }
        }
        Ok(Self { maps, defs })
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_map_payload(
    install: &Install,
    map_guid: u64,
    name: &str,
    ckey: &str,
    chunk_bytes: &[u8],
    placed: &[prop_shapes::ClientPlacement],
    props_index: &PropsIndex,
    model_cache: &mut ModelCache,
    ray_geometry: bool,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let category = if ray_geometry { ALL_CATEGORIES } else { MOVER };
    let (meshes, hulls) = parse_chunk(chunk_bytes, category)?;

    let mut seen_models: HashMap<u64, u32> = HashMap::new();
    let mut models: Vec<Vec<ModelShape>> = Vec::new();
    let mut breakable_map: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut kept_placed: Vec<KeptPlacement> = Vec::new();

    for p in placed {
        let Some(&model_guid) = props_index.defs.get(&p.definition) else {
            continue;
        };
        let (shapes, breakable_slots) = match model_cache.get(&(model_guid, category)) {
            Some(cached) => cached,
            None => {
                let raw = install.raw(model_guid)?;
                let decoded = prop_shapes::model_shapes_with_breakables(&raw, category)?;
                model_cache.insert((model_guid, category), decoded);
                model_cache
                    .get(&(model_guid, category))
                    .expect("just inserted")
            }
        };
        if shapes.is_empty() {
            continue;
        }
        let midx = match seen_models.get(&model_guid) {
            Some(&idx) => idx,
            None => {
                let idx = u32::try_from(models.len())
                    .map_err(|_| asset_error("collision model count overflow"))?;
                seen_models.insert(model_guid, idx);
                models.push(shapes.clone());
                if !breakable_slots.is_empty() {
                    breakable_map.insert(idx.to_string(), breakable_slots.clone());
                }
                idx
            }
        };
        kept_placed.push(KeptPlacement {
            model: midx,
            identifier: p.identifier,
            translation: p.translation,
            scale: p.scale,
            rotation: p.rotation,
        });
    }

    let mut id_set: BTreeSet<u64> = BTreeSet::new();
    for item in &kept_placed {
        if item.identifier != 0 {
            id_set.insert(item.identifier);
        }
    }
    let identifiers: Vec<u64> = id_set.into_iter().collect();

    let mut placements = Vec::with_capacity(kept_placed.len());
    for item in kept_placed {
        let group = if item.identifier == 0 {
            0
        } else {
            let idx = identifiers
                .binary_search(&item.identifier)
                .expect("identifier present");
            u16::try_from(idx + 1).map_err(|_| asset_error("identifier group overflow"))?
        };
        placements.push(PlacementRecord {
            model: item.model,
            group,
            translation: item.translation,
            scale: item.scale,
            rotation: item.rotation,
        });
    }

    let raw_payload = pack_geometry(&meshes, &hulls, &models, &placements)?;

    let mut header = Map::new();
    if !breakable_map.is_empty() {
        header.insert("breakable_model_shapes".into(), json!(breakable_map));
    }
    if ray_geometry {
        header.insert("category_mask".into(), json!(category));
        header.insert("geometry".into(), json!(RAY_GEOMETRY));
        header.insert("prop_scope".into(), json!(RAY_PROP_SCOPE));
    }
    header.insert("chunk".into(), json!(guid_hex(chunk_guid(map_guid))));
    header.insert("ckey".into(), json!(ckey));
    header.insert("hulls".into(), json!(hulls.len()));
    header.insert(
        "identifiers".into(),
        json!(identifiers.iter().map(|&v| guid_hex(v)).collect::<Vec<_>>()),
    );
    header.insert("map".into(), json!(guid_hex(map_guid)));
    header.insert(
        "meshes".into(),
        json!(
            meshes
                .iter()
                .map(|m| [m.vertices.len(), m.triangles.len()])
                .collect::<Vec<_>>()
        ),
    );
    header.insert("models".into(), json!(models.len()));
    header.insert("name".into(), json!(name));
    header.insert("placements".into(), json!(placements.len()));
    header.insert("props".into(), json!(placements.len()));
    let triangles: usize = meshes.iter().map(|m| m.triangles.len()).sum();
    header.insert("triangles".into(), json!(triangles));

    let header_bytes = serde_json::to_vec(&Json::Object(header))
        .map_err(|e| asset_error(format!("header JSON serialize failed: {e}")))?;
    Ok((header_bytes, raw_payload))
}

fn compress_map_blob(header_bytes: &[u8], raw_payload: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = XzWriter::new(Vec::new(), XzOptions::with_preset(0))
        .map_err(|e| asset_error(format!("XZ encoder init failed: {e}")))?;
    encoder.write_all(raw_payload)?;
    let payload = encoder
        .finish()
        .map_err(|e| asset_error(format!("XZ finish failed: {e}")))?;

    let header_len = u32::try_from(header_bytes.len())
        .map_err(|_| asset_error("collision header exceeds u32"))?;
    let mut blob = Vec::with_capacity(16 + header_bytes.len() + payload.len());
    blob.extend_from_slice(MAGIC);
    blob.extend_from_slice(&VERSION.to_le_bytes());
    blob.extend_from_slice(&header_len.to_le_bytes());
    blob.extend_from_slice(header_bytes);
    blob.extend_from_slice(&payload);
    Ok(blob)
}

fn parse_chunk(data: &[u8], category: u16) -> Result<(Vec<ChunkMesh>, Vec<ChunkHull>)> {
    if data.len() < 48 {
        return Err(asset_error("collision chunk shorter than 48-byte header"));
    }
    let counts = [
        u32_le(data, 0),
        u32_le(data, 4),
        u32_le(data, 8),
        u32_le(data, 12),
    ];
    let offsets = [
        u64_le(data, 16) as usize,
        u64_le(data, 24) as usize,
        u64_le(data, 32) as usize,
        u64_le(data, 40) as usize,
    ];

    let mut hulls = Vec::new();
    for number in 0..counts[2] as usize {
        let base = offsets[2] + 88 * number;
        if base + 88 > data.len() {
            return Err(asset_error("polytope record runs past chunk"));
        }
        let verts = u64_le(data, base) as usize;
        let planes = u64_le(data, base + 8) as usize;
        let edges = u64_le(data, base + 16) as usize;
        let faces_off = u64_le(data, base + 24) as usize;
        let centroid = [
            f32_le(data, base + 32),
            f32_le(data, base + 36),
            f32_le(data, base + 40),
        ];
        let vert_count = u32_le(data, base + 44) as usize;
        let face_count = u32_le(data, base + 48) as usize;
        let edge_count = u32_le(data, base + 52) as usize;
        let mask = u16_le(data, base + 76);
        if (mask & category) == 0 {
            continue;
        }
        if verts + 12 * vert_count > data.len()
            || planes + 16 * face_count > data.len()
            || edges + 4 * edge_count > data.len()
            || faces_off + face_count > data.len()
        {
            return Err(asset_error("polytope arrays run past chunk"));
        }
        let mut points = Vec::with_capacity(vert_count);
        for n in 0..vert_count {
            let p = verts + 12 * n;
            points.push([f32_le(data, p), f32_le(data, p + 4), f32_le(data, p + 8)]);
        }
        let mut half = Vec::with_capacity(edge_count);
        for n in 0..edge_count {
            let e = edges + 4 * n;
            half.push((data[e] as i8, data[e + 1], data[e + 2], data[e + 3]));
        }
        for face in 0..face_count {
            let first = data[faces_off + face];
            let mut edge = first;
            for _ in 0..edge_count {
                let &(_twin, _origin, owner, following) = half
                    .get(edge as usize)
                    .ok_or_else(|| asset_error("polytope half-edge index out of bounds"))?;
                if usize::from(owner) != face {
                    return Err(asset_error("polytope face loop leaves its face"));
                }
                edge = following;
                if edge == first {
                    break;
                }
            }
        }
        let mut plane_list = Vec::with_capacity(face_count);
        for n in 0..face_count {
            let p = planes + 16 * n;
            plane_list.push([
                f32_le(data, p),
                f32_le(data, p + 4),
                f32_le(data, p + 8),
                f32_le(data, p + 12),
            ]);
        }
        let faces = data[faces_off..faces_off + face_count].to_vec();
        hulls.push(ChunkHull {
            mask,
            centroid,
            vertices: points,
            planes: plane_list,
            faces,
            half_edges: half,
        });
    }

    let mut meshes = Vec::with_capacity(counts[3] as usize);
    for mesh_idx in 0..counts[3] as usize {
        let base = offsets[3] + 56 * mesh_idx;
        if base + 56 > data.len() {
            return Err(asset_error("mesh record runs past chunk"));
        }
        let verts = u64_le(data, base + 8) as usize;
        let tris = u64_le(data, base + 16) as usize;
        let vert_count = u32_le(data, base + 28) as usize;
        let tri_count = u32_le(data, base + 32) as usize;
        if verts + 16 * vert_count > data.len() || tris + 32 * tri_count > data.len() {
            return Err(asset_error("mesh runs past the chunk"));
        }
        let mut numbers: HashMap<u32, i32> = HashMap::new();
        let mut kept = Vec::new();
        for t in 0..tri_count {
            let off = tris + 32 * t;
            let a = u32_le(data, off);
            let b = u32_le(data, off + 4);
            let c = u32_le(data, off + 8);
            let w0 = i32_le(data, off + 12);
            let w1 = i32_le(data, off + 16);
            let w2 = i32_le(data, off + 20);
            let surface = u16_le(data, off + 26);
            let mask = u16_le(data, off + 28);
            if (mask & category) == 0 {
                continue;
            }
            let raw_verts = [
                i64::from(a),
                i64::from(b),
                i64::from(c),
                i64::from(w0),
                i64::from(w1),
                i64::from(w2),
            ];
            let mut renamed = [-1i32; 6];
            for (slot, &v) in raw_verts.iter().enumerate() {
                if v < 0 || v >= vert_count as i64 {
                    renamed[slot] = -1;
                    continue;
                }
                let v_u32 = v as u32;
                let next_id = numbers.len() as i32;
                let id = *numbers.entry(v_u32).or_insert(next_id);
                renamed[slot] = id;
            }
            if renamed[0] < 0 || renamed[1] < 0 || renamed[2] < 0 {
                return Err(asset_error("triangle corner out of the mesh"));
            }
            kept.push(MeshTriangle {
                corners_and_wings: renamed,
                mask,
                surface,
            });
        }
        let mut vertices = vec![[0.0f32; 3]; numbers.len()];
        for (orig, renamed_idx) in numbers {
            let p = verts + 16 * (orig as usize);
            vertices[renamed_idx as usize] =
                [f32_le(data, p), f32_le(data, p + 4), f32_le(data, p + 8)];
        }
        meshes.push(ChunkMesh {
            vertices,
            triangles: kept,
        });
    }

    Ok((meshes, hulls))
}

fn pack_geometry(
    meshes: &[ChunkMesh],
    hulls: &[ChunkHull],
    models: &[Vec<ModelShape>],
    placements: &[PlacementRecord],
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for mesh in meshes {
        write_chunk_mesh(&mut out, mesh);
    }
    for hull in hulls {
        write_hull(
            &mut out,
            hull.mask,
            hull.centroid,
            &hull.vertices,
            &hull.planes,
            &hull.faces,
            &hull.half_edges,
        )?;
    }
    for shapes in models {
        let count = u16::try_from(shapes.len())
            .map_err(|_| asset_error("model shape count exceeds u16"))?;
        out.extend_from_slice(&count.to_le_bytes());
        for shape in shapes {
            match shape {
                ModelShape::Mesh {
                    mask,
                    vertices,
                    triangles,
                } => {
                    out.push(KIND_MESH);
                    out.extend_from_slice(&mask.to_le_bytes());
                    out.extend_from_slice(
                        &u32::try_from(vertices.len())
                            .map_err(|_| asset_error("prop mesh vertex count exceeds u32"))?
                            .to_le_bytes(),
                    );
                    out.extend_from_slice(
                        &u32::try_from(triangles.len())
                            .map_err(|_| asset_error("prop mesh triangle count exceeds u32"))?
                            .to_le_bytes(),
                    );
                    write_prop_mesh(&mut out, vertices, triangles);
                }
                ModelShape::Hull {
                    mask,
                    centroid,
                    vertices,
                    planes,
                    faces,
                    half_edges,
                } => {
                    out.push(KIND_HULL);
                    write_hull(
                        &mut out, *mask, *centroid, vertices, planes, faces, half_edges,
                    )?;
                }
                ModelShape::Capsule { mask, a, b, radius } => {
                    out.push(KIND_CAPSULE);
                    out.extend_from_slice(&mask.to_le_bytes());
                    write_f32s(&mut out, a);
                    write_f32s(&mut out, b);
                    out.extend_from_slice(&radius.to_le_bytes());
                }
                ModelShape::Sphere {
                    mask,
                    centre,
                    radius,
                } => {
                    out.push(KIND_SPHERE);
                    out.extend_from_slice(&mask.to_le_bytes());
                    write_f32s(&mut out, centre);
                    out.extend_from_slice(&radius.to_le_bytes());
                }
            }
        }
    }
    for p in placements {
        out.extend_from_slice(&p.model.to_le_bytes());
        out.extend_from_slice(&p.group.to_le_bytes());
        write_f32s(&mut out, &p.translation);
        write_f32s(&mut out, &p.scale);
        write_f32s(&mut out, &p.rotation);
    }
    Ok(out)
}

fn write_f32s(out: &mut Vec<u8>, values: &[f32]) {
    for &v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn write_chunk_mesh(out: &mut Vec<u8>, mesh: &ChunkMesh) {
    for v in &mesh.vertices {
        write_f32s(out, v);
    }
    for t in &mesh.triangles {
        for &idx in &t.corners_and_wings {
            out.extend_from_slice(&idx.to_le_bytes());
        }
    }
    for t in &mesh.triangles {
        out.extend_from_slice(&t.mask.to_le_bytes());
    }
    for t in &mesh.triangles {
        out.extend_from_slice(&t.surface.to_le_bytes());
    }
}

fn write_prop_mesh(out: &mut Vec<u8>, vertices: &[[f32; 3]], triangles: &[TriangleRecord]) {
    for v in vertices {
        write_f32s(out, v);
    }
    for t in triangles {
        for idx in [t.a as i32, t.b as i32, t.c as i32, t.w0, t.w1, t.w2] {
            out.extend_from_slice(&idx.to_le_bytes());
        }
    }
    for t in triangles {
        out.extend_from_slice(&t.mask.to_le_bytes());
    }
    for t in triangles {
        out.extend_from_slice(&t.surface.to_le_bytes());
    }
}

fn write_hull(
    out: &mut Vec<u8>,
    mask: u16,
    centroid: [f32; 3],
    vertices: &[[f32; 3]],
    planes: &[[f32; 4]],
    faces: &[u8],
    half_edges: &[(i8, u8, u8, u8)],
) -> Result<()> {
    out.extend_from_slice(&mask.to_le_bytes());
    out.extend_from_slice(
        &u16::try_from(vertices.len())
            .map_err(|_| asset_error("hull vertex count exceeds u16"))?
            .to_le_bytes(),
    );
    out.extend_from_slice(
        &u16::try_from(planes.len())
            .map_err(|_| asset_error("hull plane count exceeds u16"))?
            .to_le_bytes(),
    );
    out.extend_from_slice(
        &u16::try_from(half_edges.len())
            .map_err(|_| asset_error("hull half-edge count exceeds u16"))?
            .to_le_bytes(),
    );
    write_f32s(out, &centroid);
    for v in vertices {
        write_f32s(out, v);
    }
    for p in planes {
        write_f32s(out, p);
    }
    out.extend_from_slice(faces);
    for &(twin, origin, face, next) in half_edges {
        out.push(twin as u8);
        out.push(origin);
        out.push(face);
        out.push(next);
    }
    Ok(())
}

fn load_map_catalogs(install: &Install, out: &Path) -> Result<(Json, Json, Json)> {
    let gm_path = out.join(GAME_MAPS);
    let ck_path = out.join(COLLISION_KEYS);
    let cp_path = out.join(COLLISION_PROPS);
    if gm_path.is_file() && ck_path.is_file() && cp_path.is_file() {
        return Ok((
            read_json(&gm_path)?,
            read_json(&ck_path)?,
            read_json(&cp_path)?,
        ));
    }
    let outputs = maps::derive(install, out)?;
    let find = |rel: &str| -> Result<Json> {
        let output = outputs
            .iter()
            .find(|o| o.path == rel)
            .ok_or_else(|| asset_error(format!("maps::derive did not emit {rel}")))?;
        serde_json::from_slice(&output.bytes).map_err(|e| asset_error(format!("{rel}: {e}")))
    };
    Ok((
        find(GAME_MAPS)?,
        find(COLLISION_KEYS)?,
        find(COLLISION_PROPS)?,
    ))
}

fn read_json(path: &Path) -> Result<Json> {
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(|e| asset_error(format!("{}: {e}", path.display())))
}

fn parse_hex_guid(text: &str) -> Option<u64> {
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    u64::from_str_radix(hex, 16).ok()
}

fn u16_le(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}

fn u32_le(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn i32_le(data: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn u64_le(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
        data[offset + 4],
        data[offset + 5],
        data[offset + 6],
        data[offset + 7],
    ])
}

fn f32_le(data: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}
