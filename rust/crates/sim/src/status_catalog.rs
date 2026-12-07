//! CASC-derived `0x053` status effect -> `0x01B` StateScript graph catalog.
//!
//! Loaded exclusively from `data/status_scripts_174.json` derived from retail
//! 104319 CASC assets (zero static defaults or hardcoded hero tables).

use std::{
    collections::HashMap,
    fs, io,
    path::Path,
    sync::{Arc, LazyLock},
};

use orpheus_runtime::format::parse_guid;
use serde::Deserialize;

const MAX_CATALOG_BYTES: usize = 256 * 1024;

static EMPTY_CATALOG: LazyLock<Arc<StatusScriptsCatalog>> =
    LazyLock::new(|| Arc::new(StatusScriptsCatalog::default()));

/// Mapping from retail `0x04A0...` (`0x053`) status effect GUIDs to their
/// CASC-derived `0x01B` StateScript graph indices.
#[derive(Clone, Debug, Default)]
pub struct StatusScriptsCatalog {
    on_apply: HashMap<u64, u32>,
}

impl StatusScriptsCatalog {
    /// Returns a shared empty catalog when no runtime pack is loaded.
    pub fn empty_shared() -> Arc<Self> {
        Arc::clone(&EMPTY_CATALOG)
    }

    /// Load `data/status_scripts_174.json` from a derived runtime pack.
    /// Returns an empty catalog when the file is absent (e.g. headless unit fixtures).
    pub fn load(path: impl AsRef<Path>) -> io::Result<Arc<Self>> {
        #[derive(Deserialize)]
        struct RawStatusScripts {
            version: u32,
            on_apply: HashMap<String, u32>,
        }

        let bytes = match fs::read(path.as_ref()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::empty_shared());
            }
            Err(error) => return Err(error),
        };
        if bytes.len() > MAX_CATALOG_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "status script catalog exceeds size limit",
            ));
        }
        let catalog: RawStatusScripts = serde_json::from_slice(&bytes).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid status script catalog: {e}"),
            )
        })?;
        if catalog.version != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "unsupported status script catalog version {}",
                    catalog.version
                ),
            ));
        }
        let mut on_apply = HashMap::with_capacity(catalog.on_apply.len());
        for (effect, graph) in catalog.on_apply {
            let key = parse_guid(&effect).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid status effect GUID {effect}"),
                )
            })?;
            if key >> 48 != 0x04a0 || graph == 0 || on_apply.insert(key, graph).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid status effect binding {effect} / {graph}"),
                ));
            }
        }
        Ok(Arc::new(Self { on_apply }))
    }

    /// Return the CASC-derived `0x01B` graph index for a `0x04A0...` status effect.
    pub fn graph_for(&self, effect: u64) -> Option<u32> {
        self.on_apply.get(&effect).copied()
    }
}
