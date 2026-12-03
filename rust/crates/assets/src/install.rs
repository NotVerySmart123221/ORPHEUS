//! Local 104319 install wrapper exposing raw CASC bytes, decoded STUv2 assets,
//! localized `0x07C` display strings, and `_retail_/Overwatch.exe`.

use std::path::{Path, PathBuf};

use orpheus_casc::Game;
pub use orpheus_casc::{guid_from_parts, guid_name, guid_type, install_root};

use crate::{Result, asset_error};

/// Asset type of localized display strings.
const STRING: u16 = 0x07C;

pub struct Install {
    game: Game,
    locale: String,
    root: PathBuf,
}

impl Install {
    /// Open the install with the text/speech manifests of `locale`.
    pub fn open(install: &Path, locale: &str) -> Result<Self> {
        let root = install_root(install).to_path_buf();
        let game = Game::open(&root, locale)
            .map_err(|error| asset_error(format!("{}: {error}", root.display())))?;
        Ok(Self {
            game,
            locale: locale.to_owned(),
            root,
        })
    }

    /// Open the install using `enUS` if present, otherwise the first installed locale.
    pub fn open_any_locale(install: &Path) -> Result<Self> {
        let root = install_root(install).to_path_buf();
        let game = Game::open_any_locale(&root)
            .map_err(|error| asset_error(format!("{}: {error}", root.display())))?;
        let locales = game.storage().info().installed_locales();
        let locale = if locales.iter().any(|tag| tag == "enUS") {
            "enUS".to_owned()
        } else {
            locales
                .into_iter()
                .next()
                .unwrap_or_else(|| "enUS".to_owned())
        };
        Ok(Self { game, locale, root })
    }

    /// Locate `_retail_/Overwatch.exe` or `Overwatch.exe` under the install root.
    pub fn client_program(&self) -> PathBuf {
        locate_client_program(&self.root)
    }

    pub fn game(&self) -> &Game {
        &self.game
    }

    pub fn locale(&self) -> &str {
        &self.locale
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
    pub fn string(&self, guid: u64) -> Option<String> {
        if guid == 0 || guid_type(guid) != STRING {
            return None;
        }
        let bytes = self.game.read(guid).ok()?;
        let text = String::from_utf8_lossy(bytes.get(2..)?);
        Some(text.trim_end_matches('\0').to_owned())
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
