//! Runtime loader for derived `0x12` map navigation data (`data/navigation/<XXXX>.json.gz`
//! tactical volume maps and `data/aicells/<XXXX>.bin.gz` AI cell grids).

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::Path,
};

use flate2::read::GzDecoder;
use serde::Deserialize;

/// Binary header magic for derived `data/aicells/<XXXX>.bin.gz` payloads produced by `orpheus-assets`.
pub const ORPHAIC1_MAGIC: &[u8; 8] = b"ORPHAIC1";
/// Legacy synthetic test magic kept for unit-test compatibility.
pub const AICELL_MAGIC: &[u8; 4] = b"AICE";

/// Tactical navigation volume entry decoded from `data/navigation/<XXXX>.json.gz`.
///
/// Retail 104319 `STUAITacticalVolumes` (`STU_5AE64839`) stores each volume's
/// world floor origin, integer voxel grid origin/size, walkable bitmask words,
/// and neighbour volume indices.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TacticalVolume {
    #[serde(default)]
    pub floor: [f64; 3],
    #[serde(default)]
    pub origin: [i16; 3],
    #[serde(default)]
    pub size: [i16; 3],
    #[serde(default)]
    pub neighbours: Vec<u32>,
    #[serde(default)]
    pub walkable: Vec<u32>,
    /// Optional legacy AABB bounds used by synthetic tests.
    #[serde(default)]
    pub bounds: Option<[[f64; 3]; 2]>,
    #[serde(default)]
    pub flags: u32,
}

impl TacticalVolume {
    /// World-space anchor point representing this volume's walkable floor center.
    pub fn anchor(&self) -> [f64; 3] {
        if let Some([lo, hi]) = self.bounds {
            return [0.5 * (lo[0] + hi[0]), lo[1], 0.5 * (lo[2] + hi[2])];
        }
        self.floor
    }

    /// True if this volume has at least one walkable cell (or synthetic bounds).
    pub fn has_walkable_cells(&self) -> bool {
        if self.bounds.is_some() {
            return true;
        }
        if self.walkable.is_empty() {
            return self.size.iter().all(|&s| s > 0) || self.floor != [0.0, 0.0, 0.0];
        }
        self.walkable.iter().any(|&word| word != 0)
    }

    /// Number of set walkable bits in `walkable`.
    pub fn walkable_cell_count(&self) -> u32 {
        self.walkable.iter().map(|w| w.count_ones()).sum()
    }
}

/// Tactical navigation map loaded from `data/navigation/<XXXX>.json.gz`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct MapNavigation {
    #[serde(default)]
    pub map: String,
    #[serde(default)]
    pub chunk: String,
    #[serde(default)]
    pub volumes: Vec<TacticalVolume>,
}

/// Decoded summary + key index for a `data/aicells/<XXXX>.bin.gz` grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiCellsBlob {
    pub version: u32,
    pub block_count: u32,
    pub cell_count: u32,
    pub payload_bytes: usize,
    pub cell_keys: BTreeMap<u32, u32>,
}

/// Load `data/navigation/<map_hex>.json.gz` from a prepared runtime pack.
pub fn load_map_navigation(runtime_dir: &Path, map_hex: &str) -> io::Result<MapNavigation> {
    let path = runtime_dir
        .join("data")
        .join("navigation")
        .join(format!("{map_hex}.json.gz"));
    let compressed = fs::read(&path)?;
    let mut text = Vec::new();
    GzDecoder::new(compressed.as_slice()).read_to_end(&mut text)?;
    serde_json::from_slice(&text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Load and validate `data/aicells/<map_hex>.bin.gz` from a prepared runtime pack.
///
/// Supports both retail `ORPHAIC1` binary grids (78 maps) and legacy `AICE` test fixtures.
pub fn load_ai_cells(runtime_dir: &Path, map_hex: &str) -> io::Result<AiCellsBlob> {
    let path = runtime_dir
        .join("data")
        .join("aicells")
        .join(format!("{map_hex}.bin.gz"));
    let compressed = fs::read(&path)?;
    let mut raw = Vec::new();
    GzDecoder::new(compressed.as_slice()).read_to_end(&mut raw)?;
    decode_ai_cells_bytes(&raw, &path)
}

pub fn decode_ai_cells_bytes(raw: &[u8], path: &Path) -> io::Result<AiCellsBlob> {
    if raw.len() >= 12 && &raw[0..8] == ORPHAIC1_MAGIC {
        let mut cursor = 8usize;
        let read_u32 = |buf: &[u8], pos: &mut usize| -> io::Result<u32> {
            let end = pos.checked_add(4).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "aicells cursor overflow")
            })?;
            let slice = buf.get(*pos..end).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: truncated ORPHAIC1 payload", path.display()),
                )
            })?;
            *pos = end;
            Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
        };
        let block_count = read_u32(raw, &mut cursor)?;
        for _ in 0..block_count {
            let block_len = read_u32(raw, &mut cursor)? as usize;
            cursor = cursor.checked_add(block_len).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "aicells block overflow")
            })?;
            if cursor > raw.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: truncated ORPHAIC1 block", path.display()),
                ));
            }
        }
        let key_count = read_u32(raw, &mut cursor)?;
        let mut cell_keys = BTreeMap::new();
        for _ in 0..key_count {
            let key = read_u32(raw, &mut cursor)?;
            let block = read_u32(raw, &mut cursor)?;
            cell_keys.insert(key, block);
        }
        return Ok(AiCellsBlob {
            version: 1,
            block_count,
            cell_count: key_count,
            payload_bytes: raw.len(),
            cell_keys,
        });
    }
    if raw.len() < 12 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: truncated AI cells payload", path.display()),
        ));
    }
    if &raw[0..4] != AICELL_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: invalid AI cells magic", path.display()),
        ));
    }
    let version = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let cell_count = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    Ok(AiCellsBlob {
        version,
        block_count: 0,
        cell_count,
        payload_bytes: raw.len(),
        cell_keys: BTreeMap::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    #[test]
    fn loads_synthetic_navigation_and_ai_cells() {
        let dir = tempfile::tempdir().unwrap();
        let nav_dir = dir.path().join("data/navigation");
        let cell_dir = dir.path().join("data/aicells");
        fs::create_dir_all(&nav_dir).unwrap();
        fs::create_dir_all(&cell_dir).unwrap();

        let mut nav_gz = GzEncoder::new(Vec::new(), Compression::fast());
        nav_gz
            .write_all(
                br#"{"map":"0688","volumes":[{"floor":[1.0,2.0,3.0],"origin":[0,0,0],"size":[2,1,2],"neighbours":[],"walkable":[15],"bounds":[[-1,-2,-3],[4,5,6]],"flags":3}]}"#,
            )
            .unwrap();
        fs::write(nav_dir.join("0688.json.gz"), nav_gz.finish().unwrap()).unwrap();

        let mut cell_bytes = Vec::new();
        cell_bytes.extend_from_slice(ORPHAIC1_MAGIC);
        cell_bytes.extend_from_slice(&1u32.to_le_bytes()); // 1 block
        cell_bytes.extend_from_slice(&4u32.to_le_bytes()); // 4 bytes
        cell_bytes.extend_from_slice(&[1, 2, 3, 4]);
        cell_bytes.extend_from_slice(&2u32.to_le_bytes()); // 2 keys
        cell_bytes.extend_from_slice(&0x100u32.to_le_bytes());
        cell_bytes.extend_from_slice(&0u32.to_le_bytes());
        cell_bytes.extend_from_slice(&0x101u32.to_le_bytes());
        cell_bytes.extend_from_slice(&0u32.to_le_bytes());
        let mut cell_gz = GzEncoder::new(Vec::new(), Compression::fast());
        cell_gz.write_all(&cell_bytes).unwrap();
        fs::write(cell_dir.join("0688.bin.gz"), cell_gz.finish().unwrap()).unwrap();

        let nav = load_map_navigation(dir.path(), "0688").unwrap();
        assert_eq!(nav.map, "0688");
        assert_eq!(nav.volumes.len(), 1);
        assert_eq!(nav.volumes[0].flags, 3);
        assert_eq!(nav.volumes[0].walkable_cell_count(), 4);

        let cells = load_ai_cells(dir.path(), "0688").unwrap();
        assert_eq!(cells.version, 1);
        assert_eq!(cells.block_count, 1);
        assert_eq!(cells.cell_count, 2);
        assert_eq!(cells.cell_keys.get(&0x101), Some(&0));
    }
}
