//! Runtime 104319 `0x0D8` (`0x01C` `STUIdentifier`) difficulty parameter catalog.
//!
//! Loaded from `data/game_params_174.json` (pure-Rust derived from CASC
//! `STUAIBehaviorComponent.m_difficultyProfiles`) so `STU_4049CF77` evaluates
//! directly against authored retail data without hardcoded numeric tables.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader},
    path::Path,
};

use serde::Deserialize;

use orpheus_core::parse_guid;

#[derive(Deserialize)]
struct RawGameParamsFile {
    #[serde(default)]
    entity_difficulty_params: BTreeMap<String, BTreeMap<String, BTreeMap<String, f64>>>,
    #[serde(default)]
    global_difficulty_params: BTreeMap<String, BTreeMap<String, f64>>,
}

/// Indexed `0x0D8` GameParam lookup catalog derived from 104319 CASC.
#[derive(Clone, Debug, Default)]
pub struct GameParamsCatalog {
    /// `controller_guid -> difficulty_guid -> param_identifier_guid -> value`
    entity_params: BTreeMap<u64, BTreeMap<u64, BTreeMap<u64, f64>>>,
    /// `difficulty_guid -> param_identifier_guid -> value`
    global_params: BTreeMap<u64, BTreeMap<u64, f64>>,
}

impl GameParamsCatalog {
    /// Load `data/game_params_174.json`. Returns `Ok(Default::default())` when
    /// the file does not exist (for minimal synthetic test runtimes).
    pub fn load_optional(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        match File::open(path) {
            Ok(file) => Self::from_reader(BufReader::new(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::from_reader(BufReader::new(File::open(path)?))
    }

    fn from_reader(reader: impl io::Read) -> io::Result<Self> {
        let raw: RawGameParamsFile = serde_json::from_reader(reader)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let mut entity_params = BTreeMap::new();
        for (entity_key, diffs) in raw.entity_difficulty_params {
            let Some(entity_guid) = parse_guid(&entity_key) else {
                continue;
            };
            let mut diff_map = BTreeMap::new();
            for (diff_key, params) in diffs {
                let Some(diff_guid) = parse_guid(&diff_key) else {
                    continue;
                };
                let mut param_map = BTreeMap::new();
                for (param_key, value) in params {
                    if let Some(param_guid) = parse_guid(&param_key) {
                        param_map.insert(param_guid, value);
                    }
                }
                if !param_map.is_empty() {
                    diff_map.insert(diff_guid, param_map);
                }
            }
            if !diff_map.is_empty() {
                entity_params.insert(entity_guid, diff_map);
            }
        }

        let mut global_params = BTreeMap::new();
        for (diff_key, params) in raw.global_difficulty_params {
            let Some(diff_guid) = parse_guid(&diff_key) else {
                continue;
            };
            let mut param_map = BTreeMap::new();
            for (param_key, value) in params {
                if let Some(param_guid) = parse_guid(&param_key) {
                    param_map.insert(param_guid, value);
                }
            }
            if !param_map.is_empty() {
                global_params.insert(diff_guid, param_map);
            }
        }

        Ok(Self {
            entity_params,
            global_params,
        })
    }

    pub fn lookup_entity_param(
        &self,
        controller_guid: u64,
        difficulty_guid: u64,
        param_guid: u64,
    ) -> Option<f64> {
        self.entity_params
            .get(&controller_guid)?
            .get(&difficulty_guid)?
            .get(&param_guid)
            .copied()
    }

    pub fn lookup_global_param(&self, difficulty_guid: u64, param_guid: u64) -> Option<f64> {
        self.global_params
            .get(&difficulty_guid)?
            .get(&param_guid)
            .copied()
    }

    pub fn is_empty(&self) -> bool {
        self.entity_params.is_empty() && self.global_params.is_empty()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn test_env_cached() -> &'static Self {
        static CACHED: std::sync::OnceLock<GameParamsCatalog> = std::sync::OnceLock::new();
        CACHED.get_or_init(|| {
            std::env::var_os("ORPHEUS_RUNTIME_DIR")
                .map(|dir| {
                    Self::load_optional(Path::new(&dir).join("data/game_params_174.json"))
                        .unwrap_or_default()
                })
                .unwrap_or_default()
        })
    }
}
