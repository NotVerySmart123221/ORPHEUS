//! Chunked model (`0x00C`), skeleton (`mskl`), model STU (`MSTU`), model bounds (`MDLC`),
//! animation (`0x006` `teAnimation`), row-vector `Mat4` math matching SharpDX, and stock
//! model anchor/skeleton derivation (`ModelAnchors.csproj` port).
//!
//! Ported from OWLib/TankLib (`7afe5f52`, MIT) and `scripts/tools/model_anchors/Program.cs`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use orpheus_stu::{Asset, Value};
use serde::Serialize;

use crate::{Install, Output, Result, asset_error, guid_hex};

const CHUNKED_MAGIC: u32 = 0xF123_456F;
const CHUNK_TAG: u16 = 0xC65C;

const HERO_TYPE: u16 = 0x075;
const STU_HERO: u32 = 0x7C34_57DC;
const STU_MODEL_COMPONENT: u32 = 0x1918_35F9;
const STU_MODEL: u32 = 0x871B_D3D0;
const BUILD: u32 = 104_319;
const DEFAULT_SKIN: &str = "0x0000000000000000";

/// Top-level chunks of a `teChunkedData` file (`0x00C` model), keyed by reversed
/// 4-byte ASCII tag (e.g. `*b"mskl"`, `*b"MSTU"`, `*b"MDLC"`).
pub(crate) fn chunks(data: &[u8]) -> Option<HashMap<[u8; 4], &[u8]>> {
    if data.len() < 16 {
        return None;
    }
    let magic = u32::from_le_bytes(data[0..4].try_into().ok()?);
    if magic != CHUNKED_MAGIC {
        return None;
    }
    let total_size = usize::try_from(i32::from_le_bytes(data[8..12].try_into().ok()?)).ok()?;
    let limit = total_size.min(data.len());
    let mut out = HashMap::new();
    let mut pos = 16usize;
    while pos + 16 <= limit {
        let serialized = i32::from_le_bytes(data[pos + 4..pos + 8].try_into().ok()?);
        let length = i32::from_le_bytes(data[pos + 8..pos + 12].try_into().ok()?);
        let tag = u16::from_le_bytes(data[pos + 12..pos + 14].try_into().ok()?);
        if tag != CHUNK_TAG || serialized < 0 || length < 0 {
            break;
        }
        let id = [data[pos + 3], data[pos + 2], data[pos + 1], data[pos]];
        let start = pos + 16;
        let len_usize = length as usize;
        let end = start.checked_add(len_usize)?;
        if end > data.len() {
            break;
        }
        out.entry(id).or_insert(&data[start..end]);
        pos = start.checked_add(serialized.max(length) as usize)?;
    }
    Some(out)
}

/// Row-vector, row-major 4x4 matrix matching `SharpDX.Matrix` (`f32`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Mat4(pub [f32; 16]);

impl Mat4 {
    pub const IDENTITY: Self = Self([
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0,
    ]);

    pub fn scaling(s: [f32; 3]) -> Self {
        Self([
            s[0], 0.0, 0.0, 0.0, //
            0.0, s[1], 0.0, 0.0, //
            0.0, 0.0, s[2], 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ])
    }

    pub fn translation(t: [f32; 3]) -> Self {
        Self([
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            t[0], t[1], t[2], 1.0,
        ])
    }

    pub fn rotation_quat(q: [f32; 4]) -> Self {
        let [x, y, z, w] = q;
        let xx = x * x;
        let yy = y * y;
        let zz = z * z;
        let xy = x * y;
        let zw = z * w;
        let zx = z * x;
        let yw = y * w;
        let yz = y * z;
        let xw = x * w;
        Self([
            1.0 - 2.0 * (yy + zz),
            2.0 * (xy + zw),
            2.0 * (zx - yw),
            0.0,
            2.0 * (xy - zw),
            1.0 - 2.0 * (zz + xx),
            2.0 * (yz + xw),
            0.0,
            2.0 * (zx + yw),
            2.0 * (yz - xw),
            1.0 - 2.0 * (yy + xx),
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
        ])
    }

    pub fn mul(&self, rhs: &Self) -> Self {
        let a = &self.0;
        let b = &rhs.0;
        let mut out = [0.0f32; 16];
        for r in 0..4 {
            for c in 0..4 {
                out[4 * r + c] = a[4 * r] * b[c]
                    + a[4 * r + 1] * b[4 + c]
                    + a[4 * r + 2] * b[8 + c]
                    + a[4 * r + 3] * b[12 + c];
            }
        }
        Self(out)
    }

    pub fn transform_coord(&self, v: [f32; 3]) -> [f32; 3] {
        let m = &self.0;
        let rx = v[0] * m[0] + v[1] * m[4] + v[2] * m[8] + m[12];
        let ry = v[0] * m[1] + v[1] * m[5] + v[2] * m[9] + m[13];
        let rz = v[0] * m[2] + v[1] * m[6] + v[2] * m[10] + m[14];
        let rw = 1.0 / (v[0] * m[3] + v[1] * m[7] + v[2] * m[11] + m[15]);
        [rx * rw, ry * rw, rz * rw]
    }

    pub fn invert(&self) -> Option<Self> {
        let m = &self.0;
        let b0 = m[8] * m[13] - m[9] * m[12];
        let b1 = m[8] * m[14] - m[10] * m[12];
        let b2 = m[11] * m[12] - m[8] * m[15];
        let b3 = m[9] * m[14] - m[10] * m[13];
        let b4 = m[11] * m[13] - m[9] * m[15];
        let b5 = m[10] * m[15] - m[11] * m[14];

        let d11 = m[5] * b5 + m[6] * b4 + m[7] * b3;
        let d12 = m[4] * b5 + m[6] * b2 + m[7] * b1;
        let d13 = m[4] * -b4 + m[5] * b2 + m[7] * b0;
        let d14 = m[4] * b3 + m[5] * -b1 + m[6] * b0;

        let det = m[0] * d11 - m[1] * d12 + m[2] * d13 - m[3] * d14;
        if det.abs() == 0.0 || !det.is_finite() {
            return None;
        }
        let inv_det = 1.0 / det;

        let a0 = m[0] * m[5] - m[1] * m[4];
        let a1 = m[0] * m[6] - m[2] * m[4];
        let a2 = m[3] * m[4] - m[0] * m[7];
        let a3 = m[1] * m[6] - m[2] * m[5];
        let a4 = m[3] * m[5] - m[1] * m[7];
        let a5 = m[2] * m[7] - m[3] * m[6];

        let d21 = m[1] * b5 + m[2] * b4 + m[3] * b3;
        let d22 = m[0] * b5 + m[2] * b2 + m[3] * b1;
        let d23 = m[0] * -b4 + m[1] * b2 + m[3] * b0;
        let d24 = m[0] * b3 + m[1] * -b1 + m[2] * b0;

        let d31 = m[13] * a5 + m[14] * a4 + m[15] * a3;
        let d32 = m[12] * a5 + m[14] * a2 + m[15] * a1;
        let d33 = m[12] * -a4 + m[13] * a2 + m[15] * a0;
        let d34 = m[12] * a3 + m[13] * -a1 + m[14] * a0;

        let d41 = m[9] * a5 + m[10] * a4 + m[11] * a3;
        let d42 = m[8] * a5 + m[10] * a2 + m[11] * a1;
        let d43 = m[8] * -a4 + m[9] * a2 + m[11] * a0;
        let d44 = m[8] * a3 + m[9] * -a1 + m[10] * a0;

        Some(Self([
            d11 * inv_det,
            -d21 * inv_det,
            d31 * inv_det,
            -d41 * inv_det,
            -d12 * inv_det,
            d22 * inv_det,
            -d32 * inv_det,
            d42 * inv_det,
            d13 * inv_det,
            -d23 * inv_det,
            d33 * inv_det,
            -d43 * inv_det,
            -d14 * inv_det,
            d24 * inv_det,
            -d34 * inv_det,
            d44 * inv_det,
        ]))
    }

    /// Decompose an affine row-vector transform into `(scale, rotation_quat, translation)`,
    /// matching `SharpDX.Matrix.Decompose`.
    pub fn decompose(&self) -> Option<([f32; 3], [f32; 4], [f32; 3])> {
        let m = &self.0;
        let t = [m[12], m[13], m[14]];
        let sx = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt();
        let sy = (m[4] * m[4] + m[5] * m[5] + m[6] * m[6]).sqrt();
        let sz = (m[8] * m[8] + m[9] * m[9] + m[10] * m[10]).sqrt();
        if sx.abs() < 1e-6 || sy.abs() < 1e-6 || sz.abs() < 1e-6 {
            return None;
        }
        let r00 = m[0] / sx;
        let r01 = m[1] / sx;
        let r02 = m[2] / sx;
        let r10 = m[4] / sy;
        let r11 = m[5] / sy;
        let r12 = m[6] / sy;
        let r20 = m[8] / sz;
        let r21 = m[9] / sz;
        let r22 = m[10] / sz;

        let trace = r00 + r11 + r22;
        let q = if trace > 0.0 {
            let s = (trace + 1.0).sqrt();
            let inv = 0.5 / s;
            [
                (r12 - r21) * inv,
                (r20 - r02) * inv,
                (r01 - r10) * inv,
                0.5 * s,
            ]
        } else if r00 >= r11 && r00 >= r22 {
            let s = (1.0 + r00 - r11 - r22).sqrt();
            let inv = 0.5 / s;
            [
                0.5 * s,
                (r01 + r10) * inv,
                (r02 + r20) * inv,
                (r12 - r21) * inv,
            ]
        } else if r11 > r22 {
            let s = (1.0 + r11 - r00 - r22).sqrt();
            let inv = 0.5 / s;
            [
                (r10 + r01) * inv,
                0.5 * s,
                (r21 + r12) * inv,
                (r20 - r02) * inv,
            ]
        } else {
            let s = (1.0 + r22 - r00 - r11).sqrt();
            let inv = 0.5 / s;
            [
                (r20 + r02) * inv,
                (r21 + r12) * inv,
                0.5 * s,
                (r01 - r10) * inv,
            ]
        };
        Some(([sx, sy, sz], q, t))
    }
}

/// Decoded `mskl` skeleton chunk (`teModelChunk_Skeleton`).
pub(crate) struct Skeleton {
    pub bones_abs: usize,
    pub hierarchy: Vec<i16>,
    pub ids: Vec<u32>,
    pub world: Vec<Mat4>,
}

impl Skeleton {
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 94 {
            return None;
        }
        let hierarchy1_offset = i64::from_le_bytes(data[0..8].try_into().ok()?);
        let matrix43_offset = i64::from_le_bytes(data[24..32].try_into().ok()?);
        let id_offset = i64::from_le_bytes(data[48..56].try_into().ok()?);
        let bones_abs = usize::from(u16::from_le_bytes(data[92..94].try_into().ok()?));

        let mut hierarchy = vec![0i16; bones_abs];
        if hierarchy1_offset > 0 {
            let base = usize::try_from(hierarchy1_offset).ok()?;
            for (i, slot) in hierarchy.iter_mut().enumerate() {
                let at = base.checked_add(6 * i + 4)?;
                *slot = i16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?);
            }
        }

        let mut ids = vec![0u32; bones_abs];
        if id_offset > 0 {
            let base = usize::try_from(id_offset).ok()?;
            for (i, slot) in ids.iter_mut().enumerate() {
                let at = base.checked_add(4 * i)?;
                *slot = u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?);
            }
        }

        let mut world = vec![Mat4::IDENTITY; bones_abs];
        if matrix43_offset > 0 {
            let base = usize::try_from(matrix43_offset).ok()?;
            for (i, slot) in world.iter_mut().enumerate() {
                let at = base.checked_add(48 * i)?;
                let slice = data.get(at..at + 48)?;
                let f = |idx: usize| -> f32 {
                    f32::from_le_bytes(slice[4 * idx..4 * idx + 4].try_into().expect("four bytes"))
                };
                let rot = [f(0), f(1), f(2), f(3)];
                let scale = [f(4), f(5), f(6)];
                let trans = [f(8), f(9), f(10)];
                *slot = Mat4::scaling(scale)
                    .mul(&Mat4::rotation_quat(rot))
                    .mul(&Mat4::translation(trans));
            }
        }

        Some(Self {
            bones_abs,
            hierarchy,
            ids,
            world,
        })
    }
}

/// Decode the `MSTU` chunk of a `0x00C` model into an STUv2 [`Asset`].
pub(crate) fn parse_model_stu(chunk: &[u8]) -> Option<Asset> {
    if chunk.len() < 16 {
        return None;
    }
    let offset = usize::try_from(i64::from_le_bytes(chunk[0..8].try_into().ok()?)).ok()?;
    let size = usize::try_from(i64::from_le_bytes(chunk[8..16].try_into().ok()?)).ok()?;
    let end = offset.checked_add(size)?;
    orpheus_stu::read(chunk.get(offset..end)?).ok()
}

/// Read the `MDLC` chunk's 16-float `BoundingBox` header.
pub(crate) fn parse_model_bounds(chunk: &[u8]) -> Option<[f32; 16]> {
    if chunk.len() < 64 {
        return None;
    }
    let mut bb = [0.0f32; 16];
    for (i, slot) in bb.iter_mut().enumerate() {
        *slot = f32::from_le_bytes(chunk[4 * i..4 * i + 4].try_into().ok()?);
    }
    Some(bb)
}

/// First-frame pose sample for one bone in a `0x006` `teAnimation`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BoneFirstFrame {
    pub position: Option<[f32; 3]>,
    pub rotation: Option<[f32; 4]>,
    pub scale: Option<[f32; 3]>,
}

/// Parse a `0x006` `teAnimation` and return the earliest-frame `(pos, rot, scale)`
/// keyed by bone ID (`u32`).
pub(crate) fn parse_animation_first_frames(data: &[u8]) -> Option<HashMap<u32, BoneFirstFrame>> {
    if data.len() < 80 {
        return None;
    }
    let bone_count = usize::from(u16::from_le_bytes(data[2..4].try_into().ok()?));
    if bone_count == 0 {
        return None;
    }
    let duration = f32::from_le_bytes(data[16..20].try_into().ok()?);
    let fps = f32::from_le_bytes(data[24..28].try_into().ok()?);
    let info_table_size = ((fps * duration) as i32) + 1;
    if info_table_size <= 0 {
        return None;
    }
    let bone_list_offset =
        usize::try_from(i64::from_le_bytes(data[48..56].try_into().ok()?)).ok()?;
    let info_table_offset =
        usize::try_from(i64::from_le_bytes(data[72..80].try_into().ok()?)).ok()?;

    let mut bone_ids = Vec::with_capacity(bone_count);
    for bi in 0..bone_count {
        let at = bone_list_offset.checked_add(4 * bi)?;
        let id = i32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?);
        bone_ids.push(id as u32);
    }

    let read_indices = |base: usize, count: usize| -> Option<Vec<i32>> {
        let mut out = Vec::with_capacity(count);
        for j in 0..count {
            let idx = if info_table_size <= 255 {
                i32::from(*data.get(base.checked_add(j)?)?)
            } else {
                let at = base.checked_add(2 * j)?;
                i32::from(i16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
            };
            out.push(idx);
        }
        Some(out)
    };

    let rel_pos = |stream_pos: usize, offset_dwords: i32| -> Option<usize> {
        let signed = (stream_pos as i64).checked_add(i64::from(offset_dwords) * 4)?;
        usize::try_from(signed).ok()
    };

    let mut tracks = HashMap::with_capacity(bone_count);
    for (bi, &bone_id) in bone_ids.iter().enumerate() {
        let stream_pos = info_table_offset.checked_add(32 * bi)?;
        let tbl = data.get(stream_pos..stream_pos + 32)?;
        let scale_count = usize::from(u16::from_le_bytes(tbl[0..2].try_into().ok()?));
        let pos_count = usize::from(u16::from_le_bytes(tbl[2..4].try_into().ok()?));
        let rot_count = usize::from(u16::from_le_bytes(tbl[4..6].try_into().ok()?));
        let scale_idx_off = i32::from_le_bytes(tbl[8..12].try_into().ok()?);
        let pos_idx_off = i32::from_le_bytes(tbl[12..16].try_into().ok()?);
        let rot_idx_off = i32::from_le_bytes(tbl[16..20].try_into().ok()?);
        let scale_data_off = i32::from_le_bytes(tbl[20..24].try_into().ok()?);
        let pos_data_off = i32::from_le_bytes(tbl[24..28].try_into().ok()?);
        let rot_data_off = i32::from_le_bytes(tbl[28..32].try_into().ok()?);

        let scale = if scale_count > 0 {
            let idx_base = rel_pos(stream_pos, scale_idx_off)?;
            let data_base = rel_pos(stream_pos, scale_data_off)?;
            let indices = read_indices(idx_base, scale_count)?;
            let mut map = BTreeMap::new();
            for (j, &raw_idx) in indices.iter().enumerate() {
                let frame = raw_idx.wrapping_abs() % info_table_size;
                let at = data_base.checked_add(6 * j)?;
                let s = data.get(at..at + 6)?;
                let a = u16::from_le_bytes(s[0..2].try_into().ok()?);
                let b = u16::from_le_bytes(s[2..4].try_into().ok()?);
                let c = u16::from_le_bytes(s[4..6].try_into().ok()?);
                map.insert(frame, unpack_scale(a, b, c));
            }
            map.values().next().copied()
        } else {
            None
        };

        let position = if pos_count > 0 {
            let idx_base = rel_pos(stream_pos, pos_idx_off)?;
            let data_base = rel_pos(stream_pos, pos_data_off)?;
            let indices = read_indices(idx_base, pos_count)?;
            let mut map = BTreeMap::new();
            for (j, &raw_idx) in indices.iter().enumerate() {
                let frame = raw_idx.wrapping_abs() % info_table_size;
                let at = data_base.checked_add(12 * j)?;
                let p = data.get(at..at + 12)?;
                let x = f32::from_le_bytes(p[0..4].try_into().ok()?);
                let y = f32::from_le_bytes(p[4..8].try_into().ok()?);
                let z = f32::from_le_bytes(p[8..12].try_into().ok()?);
                map.insert(frame, [x, y, z]);
            }
            map.values().next().copied()
        } else {
            None
        };

        let rotation = if rot_count > 0 {
            let idx_base = rel_pos(stream_pos, rot_idx_off)?;
            let data_base = rel_pos(stream_pos, rot_data_off)?;
            let indices = read_indices(idx_base, rot_count)?;
            let mut map = BTreeMap::new();
            for (j, &raw_idx) in indices.iter().enumerate() {
                let frame = raw_idx.wrapping_abs() % info_table_size;
                let at = data_base.checked_add(6 * j)?;
                let r = data.get(at..at + 6)?;
                let a = u16::from_le_bytes(r[0..2].try_into().ok()?);
                let b = u16::from_le_bytes(r[2..4].try_into().ok()?);
                let c = u16::from_le_bytes(r[4..6].try_into().ok()?);
                map.insert(frame, unpack_rotation(a, b, c));
            }
            map.values().next().copied()
        } else {
            None
        };

        tracks.insert(
            bone_id,
            BoneFirstFrame {
                position,
                rotation,
                scale,
            },
        );
    }

    Some(tracks)
}

fn unpack_scale(a: u16, b: u16, c: u16) -> [f32; 3] {
    let axis = |v: u16| -> f32 {
        let x = f64::from(v) / 1024.0;
        let delta = (1.0 - x) / 1024.0;
        (delta + 1.0) as f32
    };
    [axis(a), axis(b), axis(c)]
}

#[allow(clippy::approx_constant)]
fn unpack_rotation(a: u16, b: u16, c: u16) -> [f32; 4] {
    let axis1 = a >> 15;
    let axis2 = b >> 15;
    let axis = (axis2 << 1) | axis1;
    let a = a & 0x7FFF;
    let b = b & 0x7FFF;
    let x = 1.41421 * (f64::from(a) - 16384.0) / 32768.0;
    let y = 1.41421 * (f64::from(b) - 16384.0) / 32768.0;
    let z = 1.41421 * (f64::from(c) - 32768.0) / 65536.0;
    let w = (1.0 - x * x - y * y - z * z).max(0.0).sqrt();
    match axis {
        0 => [w as f32, x as f32, y as f32, z as f32],
        1 => [x as f32, w as f32, y as f32, z as f32],
        2 => [x as f32, y as f32, w as f32, z as f32],
        _ => [x as f32, y as f32, z as f32, w as f32],
    }
}

#[derive(Serialize)]
struct AnchorSkinRow {
    skin: &'static str,
    hardpoints: BTreeSet<String>,
    reference_positions: BTreeMap<String, [f32; 3]>,
    reference_frames: BTreeMap<String, [f32; 16]>,
}

#[derive(Serialize)]
struct StockModelAnchorsDoc {
    build: u32,
    bodies: BTreeMap<String, Vec<AnchorSkinRow>>,
}

#[derive(Serialize)]
struct BoneRecord {
    id: u32,
    parent_index: i16,
    model_reference_matrix: [f32; 16],
}

#[derive(Serialize)]
struct HardpointBinding {
    bone_index: Option<usize>,
    local_position: [f32; 3],
    local_rotation: [f32; 4],
}

#[derive(Serialize)]
struct SkeletonBodyRow {
    model: String,
    skin: &'static str,
    bones: Vec<BoneRecord>,
    hardpoint_bindings: BTreeMap<String, HardpointBinding>,
}

#[derive(Serialize)]
struct StockSkeletonsDoc {
    build: u32,
    units: &'static str,
    pose: &'static str,
    matrix_convention: &'static str,
    bodies: BTreeMap<String, SkeletonBodyRow>,
}

/// Derive `stock-model-anchors.json` and `stock-skeletons.json` for all playable
/// hero default bodies (`ModelAnchors.csproj` pure-Rust port).
pub fn derive_stock_models(install: &Install) -> Result<Vec<Output>> {
    let hero_guids = install.guids(HERO_TYPE);
    let mut body_ids = BTreeSet::new();
    for (_guid, result) in install.stu_all(&hero_guids) {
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
        if body != 0 {
            body_ids.insert(body);
        }
    }
    if body_ids.is_empty() {
        return Err(asset_error(
            "no playable hero bodies found for stock models",
        ));
    }

    let body_list: Vec<u64> = body_ids.iter().copied().collect();
    let mut body_to_model: BTreeMap<u64, u64> = BTreeMap::new();
    let mut model_guids = BTreeSet::new();
    for (body, result) in install.stu_all(&body_list) {
        let asset = result?;
        let comp = asset.instance(STU_MODEL_COMPONENT).ok_or_else(|| {
            asset_error(format!("missing STUModelComponent for {}", guid_hex(body)))
        })?;
        let model_guid = comp.guid("m_model");
        if model_guid == 0 {
            return Err(asset_error(format!(
                "missing default model for body {}",
                guid_hex(body)
            )));
        }
        body_to_model.insert(body, model_guid);
        model_guids.insert(model_guid);
    }

    let model_list: Vec<u64> = model_guids.into_iter().collect();
    let model_bytes: HashMap<u64, Vec<u8>> = install
        .game()
        .read_all(&model_list)
        .into_iter()
        .filter_map(|(guid, res)| res.ok().map(|b| (guid, b)))
        .collect();

    let mut anchors_bodies: BTreeMap<String, Vec<AnchorSkinRow>> = BTreeMap::new();
    let mut rigs_bodies: BTreeMap<String, SkeletonBodyRow> = BTreeMap::new();

    for (body, model_guid) in body_to_model {
        let bytes = model_bytes.get(&model_guid).ok_or_else(|| {
            asset_error(format!(
                "cannot open default model {} for body {}",
                guid_hex(model_guid),
                guid_hex(body)
            ))
        })?;
        let chunk_map = chunks(bytes).ok_or_else(|| {
            asset_error(format!("invalid chunked model {}", guid_hex(model_guid)))
        })?;
        let skeleton = chunk_map.get(b"mskl").and_then(|c| Skeleton::parse(c));
        let model_stu = chunk_map
            .get(b"MSTU")
            .and_then(|c| parse_model_stu(c))
            .ok_or_else(|| {
                asset_error(format!("missing MSTU chunk for body {}", guid_hex(body)))
            })?;
        let stu_model = model_stu.instance(STU_MODEL).ok_or_else(|| {
            asset_error(format!(
                "missing STUModel instance for body {}",
                guid_hex(body)
            ))
        })?;
        let Some(Value::Array(hardpoints)) = stu_model.get("m_hardPoints") else {
            return Err(asset_error(format!(
                "missing hardpoint data for body {}",
                guid_hex(body)
            )));
        };

        let mut names = BTreeSet::new();
        let mut positions = BTreeMap::new();
        let mut frames = BTreeMap::new();
        let mut bindings = BTreeMap::new();

        for item in hardpoints {
            let Some(point) = model_stu.resolve(item) else {
                continue;
            };
            let hp_id = point.u64_or_guid("m_EDF0511C");
            let key = guid_hex(hp_id);
            names.insert(key.clone());

            let parent_id = point.u64_or_guid("m_FF592924");
            let mut parent = Mat4::IDENTITY;
            let mut bone_index = None;
            if parent_id != 0 {
                let target_idx = parent_id & 0xFFFF_FFFF_FFFF;
                let found = skeleton
                    .as_ref()
                    .and_then(|skel| skel.ids.iter().position(|&id| u64::from(id) == target_idx));
                let Some(bone) = found else {
                    continue;
                };
                if let Some(skel) = &skeleton {
                    parent = skel.world[bone];
                }
                bone_index = Some(bone);
            }
            let rot = point.quat("m_rotation").unwrap_or([0.0, 0.0, 0.0, 1.0]);
            let pos = point.vec3("m_position").unwrap_or([0.0, 0.0, 0.0]);
            let transform = Mat4::rotation_quat(rot)
                .mul(&Mat4::translation(pos))
                .mul(&parent);
            if !transform.0.iter().all(|v| v.is_finite()) {
                continue;
            }
            let [tx, ty, tz] = [transform.0[12], transform.0[13], transform.0[14]];
            positions.insert(key.clone(), [tx, ty, tz]);
            frames.insert(key.clone(), transform.0);
            bindings.insert(
                key,
                HardpointBinding {
                    bone_index,
                    local_position: pos,
                    local_rotation: rot,
                },
            );
        }

        let mut bones = Vec::new();
        if let Some(skel) = &skeleton {
            for i in 0..skel.ids.len() {
                bones.push(BoneRecord {
                    id: skel.ids[i],
                    parent_index: skel.hierarchy[i],
                    model_reference_matrix: skel.world[i].0,
                });
            }
        }

        let body_hex = guid_hex(body);
        anchors_bodies.insert(
            body_hex.clone(),
            vec![AnchorSkinRow {
                skin: DEFAULT_SKIN,
                hardpoints: names,
                reference_positions: positions,
                reference_frames: frames,
            }],
        );
        rigs_bodies.insert(
            body_hex,
            SkeletonBodyRow {
                model: guid_hex(model_guid),
                skin: DEFAULT_SKIN,
                bones,
                hardpoint_bindings: bindings,
            },
        );
    }

    let anchors_doc = StockModelAnchorsDoc {
        build: BUILD,
        bodies: anchors_bodies,
    };
    let skeletons_doc = StockSkeletonsDoc {
        build: BUILD,
        units: "metres",
        pose: "model reference",
        matrix_convention: "row vector, row-major; root parent is -1",
        bodies: rigs_bodies,
    };

    Ok(vec![
        Output::json_compact("stock-model-anchors.json", &anchors_doc),
        Output::json_compact("stock-skeletons.json", &skeletons_doc),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mat4_invert_and_decompose_round_trip_affine_transform() {
        let s = [1.25f32, 0.85, 1.5];
        let raw_q = [0.2f32, -0.35, 0.4, 0.82];
        let len =
            (raw_q[0] * raw_q[0] + raw_q[1] * raw_q[1] + raw_q[2] * raw_q[2] + raw_q[3] * raw_q[3])
                .sqrt();
        let q = [
            raw_q[0] / len,
            raw_q[1] / len,
            raw_q[2] / len,
            raw_q[3] / len,
        ];
        let t = [1.5f32, -2.25, 3.75];

        let m = Mat4::scaling(s)
            .mul(&Mat4::rotation_quat(q))
            .mul(&Mat4::translation(t));
        let inv = m.invert().unwrap();
        let prod = m.mul(&inv);
        for (i, (&actual, &expected)) in prod.0.iter().zip(Mat4::IDENTITY.0.iter()).enumerate() {
            assert!(
                (actual - expected).abs() < 1e-5,
                "index {i}: {actual} vs {expected}"
            );
        }

        let (ds, dq, dt) = m.decompose().unwrap();
        for ((&dsi, &si), (&dti, &ti)) in ds.iter().zip(s.iter()).zip(dt.iter().zip(t.iter())) {
            assert!((dsi - si).abs() < 1e-5);
            assert!((dti - ti).abs() < 1e-5);
        }
        let dot = dq[0] * q[0] + dq[1] * q[1] + dq[2] * q[2] + dq[3] * q[3];
        assert!(dot.abs() > 0.99999, "quat dot = {dot}");
    }

    #[test]
    fn hardpoint_transform_preserves_affine_column_and_translation_parity() {
        let q = [
            0.0f32,
            std::f32::consts::FRAC_1_SQRT_2,
            0.0,
            std::f32::consts::FRAC_1_SQRT_2,
        ];
        let pos = [0.4f32, 0.75, -0.2];
        let parent = Mat4::translation([1.0, 2.0, 3.0]);
        let frame = Mat4::rotation_quat(q)
            .mul(&Mat4::translation(pos))
            .mul(&parent)
            .0;
        assert!(frame.iter().all(|v| v.is_finite()));
        assert_eq!(
            [frame[3], frame[7], frame[11], frame[15]],
            [0.0, 0.0, 0.0, 1.0]
        );
        assert_eq!([frame[12], frame[13], frame[14]], [1.4, 2.75, 2.8]);
    }
}
