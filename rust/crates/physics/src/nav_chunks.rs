//! Runtime loader for derived `0x12` map navigation data (`data/navigation/<XXXX>.json.gz`
//! tactical volume maps and `data/aicells/<XXXX>.bin.gz` AI cell grids).

use std::{
    fs,
    io::{self, Read},
    path::Path,
};

use flate2::read::GzDecoder;
use serde::Deserialize;

/// Binary header magic for derived `data/aicells/<XXXX>.bin.gz` payloads.
pub const AICELL_MAGIC: &[u8; 4] = b"AICE";

/// Tactical navigation volume entry decoded from `data/navigation/<XXXX>.json.gz`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TacticalVolume {
    #[serde(default)]
    pub bounds: [[f64; 3]; 2],
    #[serde(default)]
    pub flags: u32,
}

/// Tactical navigation map loaded from `data/navigation/<XXXX>.json.gz`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct MapNavigation {
    #[serde(default)]
    pub map: String,
    #[serde(default)]
    pub volumes: Vec<TacticalVolume>,
}

/// Decoded header summary for a `data/aicells/<XXXX>.bin.gz` grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiCellsBlob {
    pub version: u32,
    pub cell_count: u32,
    pub payload_bytes: usize,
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
pub fn load_ai_cells(runtime_dir: &Path, map_hex: &str) -> io::Result<AiCellsBlob> {
    let path = runtime_dir
        .join("data")
        .join("aicells")
        .join(format!("{map_hex}.bin.gz"));
    let compressed = fs::read(&path)?;
    let mut raw = Vec::new();
    GzDecoder::new(compressed.as_slice()).read_to_end(&mut raw)?;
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
        cell_count,
        payload_bytes: raw.len(),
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
            .write_all(br#"{"map":"0688","volumes":[{"bounds":[[-1,-2,-3],[4,5,6]],"flags":3}]}"#)
            .unwrap();
        fs::write(nav_dir.join("0688.json.gz"), nav_gz.finish().unwrap()).unwrap();

        let mut cell_bytes = Vec::new();
        cell_bytes.extend_from_slice(AICELL_MAGIC);
        cell_bytes.extend_from_slice(&1u32.to_le_bytes());
        cell_bytes.extend_from_slice(&42u32.to_le_bytes());
        let mut cell_gz = GzEncoder::new(Vec::new(), Compression::fast());
        cell_gz.write_all(&cell_bytes).unwrap();
        fs::write(cell_dir.join("0688.bin.gz"), cell_gz.finish().unwrap()).unwrap();

        let nav = load_map_navigation(dir.path(), "0688").unwrap();
        assert_eq!(nav.map, "0688");
        assert_eq!(nav.volumes.len(), 1);
        assert_eq!(nav.volumes[0].flags, 3);

        let cells = load_ai_cells(dir.path(), "0688").unwrap();
        assert_eq!(cells.version, 1);
        assert_eq!(cells.cell_count, 42);
        assert_eq!(cells.payload_bytes, 12);
    }
}
