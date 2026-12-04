//! Local 104319 install wrapper exposing raw CASC bytes, decoded STUv2 assets,
//! localized `0x07C` display strings, and `_retail_/Overwatch.exe`.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use orpheus_casc::{Game, RecordLocation};
pub use orpheus_casc::{guid_from_parts, guid_name, guid_type, install_root};

use crate::{Result, asset_error};

/// Asset type of localized display strings.
const STRING: u16 = 0x07C;
/// STU class hash for `STU_96ABC153` (description text container).
const STU_DESCRIPTION: u32 = 0x96AB_C153;

pub struct Install {
    game: Game,
    locale: String,
    speech_locale: String,
    root: PathBuf,
    strings: OnceLock<HashMap<u64, String>>,
    english_strings: OnceLock<HashMap<u64, String>>,
}

impl Install {
    /// Open the install with the text and speech manifests of `locale`.
    pub fn open(install: &Path, locale: &str) -> Result<Self> {
        Self::open_locales(install, locale, locale)
    }

    /// Open the install with explicit `(text, speech)` manifest locales.
    pub fn open_locales(install: &Path, text_locale: &str, speech_locale: &str) -> Result<Self> {
        let root = install_root(install).to_path_buf();
        let game = Game::open_locales(&root, text_locale, speech_locale)
            .map_err(|error| asset_error(format!("{}: {error}", root.display())))?;
        Ok(Self {
            game,
            locale: text_locale.to_owned(),
            speech_locale: speech_locale.to_owned(),
            root,
            strings: OnceLock::new(),
            english_strings: OnceLock::new(),
        })
    }

    /// Open the install using the best readable local `(text, speech)` manifests
    /// matching `preferred_text` and `preferred_speech`.
    pub fn open_resolved(
        install: &Path,
        preferred_text: &str,
        preferred_speech: &str,
    ) -> Result<Self> {
        let root = install_root(install).to_path_buf();
        let (game, locale, speech_locale) =
            Game::open_resolved(&root, preferred_text, preferred_speech)
                .map_err(|error| asset_error(format!("{}: {error}", root.display())))?;
        Ok(Self {
            game,
            locale,
            speech_locale,
            root,
            strings: OnceLock::new(),
            english_strings: OnceLock::new(),
        })
    }

    /// Open the install using the user's configured locale (env overrides ->
    /// Battle.net registry on Windows -> OS locale -> `enUS`), falling back to
    /// the best locally readable text and speech manifests.
    pub fn open_any_locale(install: &Path) -> Result<Self> {
        let (preferred_text, preferred_speech) = detect_preferred_locales();
        Self::open_resolved(install, &preferred_text, &preferred_speech)
    }

    /// Locate `_retail_/Overwatch.exe` or `Overwatch.exe` under the install root.
    pub fn client_program(&self) -> PathBuf {
        locate_client_program(&self.root)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn game(&self) -> &Game {
        &self.game
    }

    /// The direct or bundled CASC record JSON for `guid` (matching `CascRecords` /
    /// `collision_keys_174.json` / `collision_props_174.json`).
    pub fn record_json(&self, guid: u64) -> Result<serde_json::Value> {
        let location = self
            .game
            .record_location(guid)
            .map_err(|error| asset_error(format!("{}: {error}", guid_name(guid))))?;
        Ok(match location {
            RecordLocation::Encoded { ckey, ekey, size } => serde_json::json!({
                "ckey": hex_lower(&ckey),
                "ekey": hex_lower(&ekey),
                "size": size,
            }),
            RecordLocation::Bundled { ckey, size, bundle } => serde_json::json!({
                "ckey": hex_lower(&ckey),
                "size": size,
                "bundle": {
                    "ckey": hex_lower(&bundle.ckey),
                    "ekey": hex_lower(&bundle.ekey),
                    "offset": bundle.offset,
                    "size": bundle.size,
                },
            }),
        })
    }

    pub fn locale(&self) -> &str {
        &self.locale
    }

    pub fn speech_locale(&self) -> &str {
        &self.speech_locale
    }

    /// Every GUID of one asset type, sorted.
    pub fn guids(&self, kind: u16) -> Vec<u64> {
        self.game.guids(kind)
    }

    /// Every stored GUID of one asset type, sorted.
    pub fn stored_guids(&self, kind: u16) -> Vec<u64> {
        self.game
            .guids(kind)
            .into_iter()
            .filter(|guid| self.game.is_stored(*guid))
            .collect()
    }

    /// An asset's raw bytes, verified against its MD5 content key.
    pub fn raw(&self, guid: u64) -> Result<Vec<u8>> {
        self.game
            .read(guid)
            .map_err(|error| asset_error(format!("{}: {error}", guid_name(guid))))
    }

    /// Decode a single STUv2 asset.
    pub fn stu(&self, guid: u64) -> Result<orpheus_stu::Asset> {
        decode(guid, &self.raw(guid)?)
    }

    /// Batch-decode several STUv2 assets (each bundle is read once).
    pub fn stu_all(&self, guids: &[u64]) -> Vec<(u64, Result<orpheus_stu::Asset>)> {
        self.game
            .read_all(guids)
            .into_iter()
            .map(|(guid, bytes)| {
                let asset = bytes
                    .map_err(|error| asset_error(format!("{}: {error}", guid_name(guid))))
                    .and_then(|bytes| decode(guid, &bytes));
                (guid, asset)
            })
            .collect()
    }

    /// Read a localized `0x07C` display string (2-byte header + UTF-8 trimmed of NULs).
    /// All `0x07C` strings are loaded once via [`Game::read_all`] so each bundle is decoded once.
    pub fn string(&self, guid: u64) -> Option<String> {
        if guid == 0 || guid_type(guid) != STRING {
            return None;
        }
        let table = self.strings.get_or_init(|| {
            let guids = self.game.guids(STRING);
            self.game
                .read_all(&guids)
                .into_iter()
                .filter_map(|(id, bytes)| {
                    let bytes = bytes.ok()?;
                    let text = String::from_utf8_lossy(bytes.get(2..)?);
                    Some((id, text.trim_end_matches('\0').to_owned()))
                })
                .collect()
        });
        table.get(&guid).cloned()
    }

    /// Read an English (`enUS`, falling back to the best available locale) `0x07C`
    /// display string. Used for queue/card metadata that matches English Arcade tags.
    pub fn english_string(&self, guid: u64) -> Option<String> {
        if guid == 0 || guid_type(guid) != STRING {
            return None;
        }
        if self.locale.eq_ignore_ascii_case("enUS") {
            return self.string(guid);
        }
        let table = self.english_strings.get_or_init(|| {
            let Ok((en_game, _, _)) = Game::open_resolved(&self.root, "enUS", &self.speech_locale)
            else {
                return HashMap::new();
            };
            let guids = en_game.guids(STRING);
            en_game
                .read_all(&guids)
                .into_iter()
                .filter_map(|(id, bytes)| {
                    let bytes = bytes.ok()?;
                    let text = String::from_utf8_lossy(bytes.get(2..)?);
                    Some((id, text.trim_end_matches('\0').to_owned()))
                })
                .collect()
        });
        table.get(&guid).cloned()
    }

    /// Read an `STU_96ABC153` description container's localized `m_94672A2A` string.
    pub fn description_string(&self, guid: u64) -> Option<String> {
        if guid == 0 {
            return None;
        }
        let asset = self.stu(guid).ok()?;
        let desc = asset.instance(STU_DESCRIPTION)?;
        self.string(desc.guid("m_94672A2A"))
    }
}

pub fn locate_client_program(install: &Path) -> PathBuf {
    let root = install_root(install);
    let retail = root.join("_retail_").join("Overwatch.exe");
    if retail.is_file() {
        retail
    } else {
        root.join("Overwatch.exe")
    }
}

fn decode(guid: u64, bytes: &[u8]) -> Result<orpheus_stu::Asset> {
    orpheus_stu::read(bytes).map_err(|error| asset_error(format!("{}: {error}", guid_name(guid))))
}

/// Format a GUID in ORPHEUS's canonical `0x0000000000000000` hex form.
pub fn guid_hex(guid: u64) -> String {
    format!("0x{guid:016X}")
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn normalize_locale_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let base = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .split('@')
        .next()
        .unwrap_or(trimmed);
    let cleaned: String = base
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect();
    if cleaned.len() >= 4 {
        let mut chars = cleaned.chars();
        let a = chars.next()?.to_ascii_lowercase();
        let b = chars.next()?.to_ascii_lowercase();
        let c = chars.next()?.to_ascii_uppercase();
        let d = chars.next()?.to_ascii_uppercase();
        Some(format!("{a}{b}{c}{d}"))
    } else if cleaned.len() >= 2 {
        Some(cleaned[..2].to_ascii_lowercase())
    } else {
        None
    }
}

fn env_locale(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .and_then(|value| normalize_locale_tag(&value))
}

#[cfg(windows)]
fn query_reg_value(key: &str, value_name: &str) -> Option<String> {
    let output = std::process::Command::new("reg")
        .args(["query", key, "/v", value_name])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        let trimmed = line.trim();
        let mut parts = trimmed.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        if !name.eq_ignore_ascii_case(value_name) {
            continue;
        }
        let _reg_type = parts.next()?;
        let data: Vec<&str> = parts.collect();
        if !data.is_empty() {
            return normalize_locale_tag(&data.join(" "));
        }
    }
    None
}

pub fn detect_preferred_locales() -> (String, String) {
    let env_both = env_locale("ORPHEUS_LOCALE");
    let env_text = env_locale("ORPHEUS_TEXT_LOCALE").or_else(|| env_both.clone());
    let env_speech = env_locale("ORPHEUS_SPEECH_LOCALE").or(env_both);
    if let (Some(text), Some(speech)) = (&env_text, &env_speech) {
        return (text.clone(), speech.clone());
    }

    #[cfg(windows)]
    let (os_text, os_speech) = {
        const BNET_PRO: &str =
            r"HKCU\SOFTWARE\Blizzard Entertainment\Battle.net\Launch Options\Pro";
        const INTL: &str = r"HKCU\Control Panel\International";
        let bnet_text = query_reg_value(BNET_PRO, "LOCALE");
        let bnet_speech = query_reg_value(BNET_PRO, "LOCALE_AUDIO").or_else(|| bnet_text.clone());
        if bnet_text.is_some() || bnet_speech.is_some() {
            (bnet_text, bnet_speech)
        } else {
            let sys = query_reg_value(INTL, "LocaleName");
            (sys.clone(), sys)
        }
    };

    #[cfg(not(windows))]
    let (os_text, os_speech) = {
        let sys = env_locale("LC_ALL")
            .or_else(|| env_locale("LC_MESSAGES"))
            .or_else(|| env_locale("LANG"));
        (sys.clone(), sys)
    };

    let text = env_text.or(os_text).unwrap_or_else(|| "enUS".to_owned());
    let speech = env_speech.or(os_speech).unwrap_or_else(|| text.clone());
    (text, speech)
}
