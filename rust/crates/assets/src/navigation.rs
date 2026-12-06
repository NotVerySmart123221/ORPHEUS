//! Pure-Rust map `0x12` navigation chunk derivation:
//! - `data/navigation/<XXXX>.json.gz`: AI tactical volumes (document 1, `STU_5AE64839`, 77 maps)
//! - `data/aicells/<XXXX>.bin.gz`: client AI cell path grids (document 0, `STU_3BC32A6E`, 78 maps)
//!
//! Adapted from `imunproductive/lucy` (`9e86d7b0`, MIT license) `navigation.rs`
//! and `ai_cells.rs`.

use std::{collections::BTreeMap, io::Write, path::Path};

use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};

use crate::{Install, Output, Result, asset_error, guid_from_parts, guid_hex, guid_name};

const MAP_CHUNK: u16 = 0x0BC;
const MAP_TYPE: u16 = 0x002;
const NAVIGATION_KIND: u16 = 0x12;

/// Document 0 root class (`STUAICellData` / `STU_3BC32A6E`).
const CELL_DATA_CLASS: u32 = 0x3BC3_2A6E;
const CELLS_OFFSET: usize = 0x08;
const BYTES_OFFSET: usize = 0x18;
const CELL_STRIDE: usize = 24;
const CELL_INDEX_OFFSET: usize = 16;
const AI_CELL_SECTIONS: usize = 17;
const AI_CELL_HEADER: usize = 160;
const AI_CELL_MAGIC: &[u8; 8] = b"ORPHAIC1";

/// Document 1 root class (`STUAITacticalVolumes` / `STU_5AE64839`).
const TACTICAL_VOLUMES_CLASS: u32 = 0x5AE6_4839;
const PROXY_COUNT_OFFSET: usize = 0x20;
const VOLUMES_OFFSET: usize = 0x28;
const VOLUME_STRIDE: usize = 0x68;
const WALKABLE_OFFSET: usize = 0x00;
const NEIGHBOURS_OFFSET: usize = 0x20;
const FLOOR_OFFSET: usize = 0x30;
const ID_OFFSET: usize = 0x54;
const ORIGIN_OFFSET: usize = 0x58;
const SIZE_OFFSET: usize = 0x5E;

/// Derive both `data/navigation/<XXXX>.json.gz` (77 maps) and
/// `data/aicells/<XXXX>.bin.gz` (78 maps) from every map's `0x12` chunk.
pub fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    derive_with_progress(
        install,
        out,
        crate::ProgressCtx {
            step_index: 1,
            total_steps: 1,
            step_name: "navigation",
            sink: &crate::NoopProgress,
        },
    )
}

pub fn derive_with_progress(
    install: &Install,
    _out: &Path,
    progress: crate::ProgressCtx<'_>,
) -> Result<Vec<Output>> {
    let chunks: Vec<u64> = install
        .guids(MAP_CHUNK)
        .into_iter()
        .filter(|&guid| ((guid >> 32) as u16) == NAVIGATION_KIND)
        .collect();
    let total = chunks.len().max(1);
    progress.report(0, total, "0x12 nav chunks");
    let mut outputs = Vec::new();
    for (idx, chunk) in chunks.into_iter().enumerate() {
        let index = chunk & 0xFFFF_FFFF;
        let data = install.raw(chunk)?;

        if let Some((blocks, keys)) = parse_ai_cells(&data)
            .map_err(|reason| asset_error(format!("{}: {reason}", guid_name(chunk))))?
        {
            let mut bytes = AI_CELL_MAGIC.to_vec();
            bytes.extend_from_slice(&count_u32(blocks.len()));
            for block in &blocks {
                bytes.extend_from_slice(&count_u32(block.len()));
                bytes.extend_from_slice(block);
            }
            bytes.extend_from_slice(&count_u32(keys.len()));
            for (key, block) in keys {
                bytes.extend_from_slice(&key.to_le_bytes());
                bytes.extend_from_slice(&block.to_le_bytes());
            }
            let mut encoder = GzEncoder::new(Vec::new(), Compression::new(9));
            encoder.write_all(&bytes)?;
            outputs.push(Output {
                path: format!("data/aicells/{index:04X}.bin.gz"),
                bytes: encoder.finish()?,
            });
        }

        if let Some(volumes) = parse_tactical_volumes(&data)
            .map_err(|reason| asset_error(format!("{}: {reason}", guid_name(chunk))))?
        {
            let map = guid_from_parts(MAP_TYPE, index);
            let file = json!({
                "map": guid_hex(map),
                "chunk": guid_hex(chunk),
                "volumes": volumes,
            });
            let text = serde_json::to_vec(&file).expect("JSON values serialize");
            let mut encoder = GzEncoder::new(Vec::new(), Compression::new(9));
            encoder.write_all(&text)?;
            outputs.push(Output {
                path: format!("data/navigation/{index:04X}.json.gz"),
                bytes: encoder.finish()?,
            });
        }
        progress.report(idx + 1, total, format!("{index:04X}"));
    }
    Ok(outputs)
}

fn count_u32(value: usize) -> [u8; 4] {
    u32::try_from(value)
        .expect("navigation counts fit in u32")
        .to_le_bytes()
}

type AiCells<'a> = (Vec<&'a [u8]>, BTreeMap<u32, u32>);

fn parse_ai_cells(data: &[u8]) -> std::result::Result<Option<AiCells<'_>>, String> {
    let offset = data
        .get(..8)
        .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok())
        .map(u64::from_le_bytes)
        .ok_or("chunk header cut short")?;
    if offset == 0 {
        return Ok(None);
    }
    let start = usize::try_from(offset).map_err(|_| "document 0 offset overflow")?;
    let stu = StuV1::new(data, start).ok_or("document 0 is not STUv1")?;
    let root = stu.root().ok_or("document 0 has no root")?;
    if stu.class(root) != Some(CELL_DATA_CLASS) {
        return Err(format!(
            "document 0 root is {:08X}",
            stu.class(root).unwrap_or(0)
        ));
    }
    let (cell_count, first_cell) = stu.array(root + CELLS_OFFSET).ok_or("no m_cellData")?;
    let (byte_count, first_bytes) = stu.array(root + BYTES_OFFSET).ok_or("no m_cellBytes")?;
    let mut blocks = Vec::new();
    let mut by_index = BTreeMap::new();
    let mut keys = BTreeMap::new();
    for cell in 0..cell_count {
        let at = first_cell + CELL_STRIDE * cell;
        let key = stu.u64(at).ok_or("m_cellData cut short")?;
        let key = u32::try_from(key).map_err(|_| format!("cell key {key:X} past 32 bits"))?;
        let index = stu
            .u32(at + CELL_INDEX_OFFSET)
            .ok_or("m_cellData cut short")? as usize;
        if index >= byte_count {
            return Err(format!("cell {key:08X} names block {index} past the end"));
        }
        let block = match by_index.get(&index) {
            Some(&block) => block,
            None => {
                let (length, rel_off) = stu
                    .array(first_bytes + 16 * index)
                    .ok_or_else(|| format!("block {index} has no bytes"))?;
                let bytes = data
                    .get(start + rel_off..start + rel_off + length)
                    .ok_or_else(|| format!("block {index} runs past the chunk"))?;
                check_ai_cell_block(bytes).map_err(|reason| format!("block {index}: {reason}"))?;
                blocks.push(bytes);
                let block = u32::try_from(blocks.len() - 1).expect("blocks fit in u32");
                by_index.insert(index, block);
                block
            }
        };
        if keys.insert(key, block).is_some() {
            return Err(format!("cell {key:08X} listed twice"));
        }
    }
    Ok(Some((blocks, keys)))
}

fn check_ai_cell_block(block: &[u8]) -> std::result::Result<(), String> {
    if block.len() < AI_CELL_HEADER {
        return Err("shorter than its header".into());
    }
    let mut last = AI_CELL_HEADER as u64;
    for section in 0..AI_CELL_SECTIONS {
        let offset = u64::from_le_bytes(
            block[8 * section..8 * section + 8]
                .try_into()
                .map_err(|_| "ai cell section header cut short")?,
        );
        if offset < last || offset > block.len() as u64 {
            return Err(format!("section {section} at {offset} out of order"));
        }
        last = offset;
    }
    Ok(())
}

fn parse_tactical_volumes(data: &[u8]) -> std::result::Result<Option<Vec<Value>>, String> {
    let offset = data
        .get(8..16)
        .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok())
        .map(u64::from_le_bytes)
        .ok_or("chunk header cut short")?;
    if offset == 0 {
        return Ok(None);
    }
    let start = usize::try_from(offset).map_err(|_| "document 1 offset overflow")?;
    let stu = StuV1::new(data, start).ok_or("document 1 is not STUv1")?;
    let root = stu.root().ok_or("document 1 has no root")?;
    if stu.class(root) != Some(TACTICAL_VOLUMES_CLASS) {
        return Err(format!(
            "document 1 root is {:08X}",
            stu.class(root).unwrap_or(0)
        ));
    }
    let Some((count, first)) = stu.array(root + VOLUMES_OFFSET) else {
        return Ok(None);
    };
    if stu.i32(root + PROXY_COUNT_OFFSET) != i32::try_from(count).ok() {
        return Err("the AABB tree's proxy count isn't the volume count".into());
    }
    (0..count)
        .map(|index| parse_volume(&stu, first + VOLUME_STRIDE * index, index, count))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map(Some)
}

fn parse_volume(
    stu: &StuV1<'_>,
    at: usize,
    index: usize,
    count: usize,
) -> std::result::Result<Value, String> {
    let cut = || format!("volume {index} cut short");
    if stu.i32(at + ID_OFFSET) != i32::try_from(index).ok() {
        return Err(format!("volume {index} has another id"));
    }
    let floor = (0..3)
        .map(|axis| stu.f32(at + FLOOR_OFFSET + 4 * axis).map(short_f32))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(cut)?;
    let shorts = |base: usize| {
        (0..3)
            .map(|axis| stu.i16(at + base + 2 * axis))
            .collect::<Option<Vec<_>>>()
    };
    let origin = shorts(ORIGIN_OFFSET).ok_or_else(cut)?;
    let size = shorts(SIZE_OFFSET).ok_or_else(cut)?;
    if size.iter().any(|&side| side <= 0) {
        return Err(format!("volume {index} has an empty size"));
    }
    let cells: usize = size.iter().map(|&side| side as usize).product();
    let walkable = words(stu, at + WALKABLE_OFFSET).ok_or_else(cut)?;
    if walkable.len() != cells.div_ceil(32) {
        return Err(format!("volume {index}'s mask doesn't fit its size"));
    }
    let neighbours = words(stu, at + NEIGHBOURS_OFFSET).ok_or_else(cut)?;
    if neighbours.iter().any(|&other| other as usize >= count) {
        return Err(format!("volume {index} links a volume past the end"));
    }
    Ok(json!({
        "floor": floor,
        "origin": origin,
        "size": size,
        "neighbours": neighbours,
        "walkable": walkable,
    }))
}

fn words(stu: &StuV1<'_>, at: usize) -> Option<Vec<u32>> {
    let Some((count, first)) = stu.array(at) else {
        return Some(Vec::new());
    };
    (0..count).map(|k| stu.u32(first + 4 * k)).collect()
}

fn short_f32(v: f32) -> f64 {
    format!("{v}").parse::<f64>().unwrap_or(f64::from(v))
}

#[derive(Clone, Copy)]
struct StuV1<'a> {
    data: &'a [u8],
    start: usize,
}

impl<'a> StuV1<'a> {
    fn new(data: &'a [u8], start: usize) -> Option<Self> {
        (data.get(start..start + 4)? == b"DUTS").then_some(Self { data, start })
    }

    fn root(&self) -> Option<usize> {
        if self.u32(4)? == 0 {
            return None;
        }
        let offset = self.i32(8)?;
        (offset > 0).then_some(offset as usize)
    }

    fn class(&self, instance: usize) -> Option<u32> {
        self.u32(instance)
    }

    fn i16(&self, at: usize) -> Option<i16> {
        let at = self.start.checked_add(at)?;
        let bytes: [u8; 2] = self.data.get(at..at + 2)?.try_into().ok()?;
        Some(i16::from_le_bytes(bytes))
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let at = self.start.checked_add(at)?;
        let bytes: [u8; 4] = self.data.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_le_bytes(bytes))
    }

    fn i32(&self, at: usize) -> Option<i32> {
        self.u32(at).map(|v| v as i32)
    }

    fn u64(&self, at: usize) -> Option<u64> {
        let at = self.start.checked_add(at)?;
        let bytes: [u8; 8] = self.data.get(at..at + 8)?.try_into().ok()?;
        Some(u64::from_le_bytes(bytes))
    }

    fn i64(&self, at: usize) -> Option<i64> {
        self.u64(at).map(|v| v as i64)
    }

    fn f32(&self, at: usize) -> Option<f32> {
        self.u32(at).map(f32::from_bits)
    }

    /// Read an STUv1 array field at `at`: `{i32 header_offset, ...}` pointing
    /// to `{i64 count, i64 elements_offset}`.
    fn array(&self, at: usize) -> Option<(usize, usize)> {
        let header = self.i32(at)?;
        if header <= 0 {
            return None;
        }
        let header = header as usize;
        let count = self.i64(header)?;
        let elems = self.i64(header + 8)?;
        if count <= 0 || elems <= 0 {
            return None;
        }
        Some((usize::try_from(count).ok()?, usize::try_from(elems).ok()?))
    }
}
