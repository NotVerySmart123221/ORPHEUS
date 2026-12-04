//! Pure-Rust Overwatch 1.74.0.0.104319 CASC storage reader.
//!
//! The path from a GUID to its bytes:
//! 1. `.build.info` names the active retail build config and keyring under `data/casc/config`;
//! 2. the build config names the encoding table and the root file;
//! 3. the root file names the content manifests (`.cmf`), which map GUIDs to content keys;
//! 4. the encoding table maps a content key to an encoding key;
//! 5. the local indices map an encoding key to an archive `data.NNN`, an offset and a size;
//! 6. the archive holds a 30-byte header and the file in BLTE form.
//!
//! Ported from TACTLib (`a00459fe`, MIT) and `imunproductive/lucy` (`9e86d7b0`, MIT).

#![forbid(unsafe_code)]

mod blte;
mod bundle;
mod config;
mod encoding;
mod error;
mod index;
mod manifest;
mod md5;
pub mod mini_install;
mod salsa20;

use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    path::{Path, PathBuf},
};

pub use config::BuildInfo;
pub use error::Error;
pub use manifest::{Asset, BUILD};

use config::{Config, Keyring, hex_key};
use encoding::Encoding;
use error::format;
use index::Index;

pub type Result<T> = std::result::Result<T, Error>;

/// Each bundled asset's bundle and offset.
type BundleTable = HashMap<u64, (u64, u32)>;

/// One asset of [`Game::read_all`]: its GUID and its bytes.
pub type Read = (u64, Result<Vec<u8>>);

/// Where a bundled asset sits inside its containing `0x09C` bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundleSlice {
    pub ckey: [u8; 16],
    pub ekey: [u8; 16],
    pub offset: u32,
    pub size: u32,
}

/// The storage record describing how to read a single CASC asset directly by key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordLocation {
    Encoded {
        ckey: [u8; 16],
        ekey: [u8; 16],
        size: u32,
    },
    Bundled {
        ckey: [u8; 16],
        size: u32,
        bundle: BundleSlice,
    },
}

/// The asset type of a GUID, such as `0x01B` for statescript graphs. It sits
/// bit-reversed, minus one, at bits 48..59.
pub fn guid_type(guid: u64) -> u16 {
    let raw = ((guid >> 48) & 0xFFF) as u16;
    (raw.reverse_bits() >> 4) + 1
}

/// Build a GUID from its asset type (`0x01B`, `0x003`, ...) and 48-bit index.
pub fn guid_from_parts(kind: u16, index: u64) -> u64 {
    let raw = ((kind - 1) << 4).reverse_bits();
    (u64::from(raw) << 48) | (index & 0xFFFF_FFFF_FFFF)
}

/// The GUID DataTool names `<index>.<type>`, such as `000000001D8E.01C`.
pub fn guid_name(guid: u64) -> String {
    format!("{:012X}.{:03X}", guid & 0xFFFF_FFFF_FFFF, guid_type(guid))
}

/// Resolve either `<Overwatch>` or `<Overwatch>/_retail_` to the root install folder.
pub fn install_root(path: &Path) -> &Path {
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("_retail_"))
    {
        if let Some(parent) = path.parent() {
            if parent.join(".build.info").is_file() {
                return parent;
            }
        }
    }
    path
}

/// The manifests' region tag TACTLib and DataTool read by default.
const REGION: &str = "RDEV";
const BUNDLE_TYPE: u16 = 0x09C;

/// The local CASC storage under `<install>/data/casc`.
pub struct Storage {
    info: BuildInfo,
    build_config: Config,
    archives: Vec<Option<File>>,
    index: Index,
    encoding: Encoding,
    keys: Keyring,
}

impl Storage {
    pub fn open(install: &Path) -> Result<Storage> {
        let install = install_root(install);
        let info = BuildInfo::read(install)?;
        let casc = install.join("data").join("casc");
        let build_key = info
            .get("BuildKey")
            .ok_or_else(|| format(".build.info has no build key"))?;
        let build_config = Config::read(&casc, build_key)?;
        let keys = match info.get("Keyring") {
            Some(hash) => Keyring::from_config(&Config::read(&casc, hash)?),
            None => Keyring::default(),
        };
        let data = casc.join("data");
        let archives = archives(&data)?;
        let index = Index::load(&data, |archive| {
            archives
                .get(usize::from(archive))?
                .as_ref()
                .map(|(_, size)| *size)
        })?;
        let archives = archives
            .into_iter()
            .map(|archive| archive.map(|(file, _)| file))
            .collect();
        let mut storage = Storage {
            info,
            build_config,
            archives,
            index,
            encoding: Encoding::default(),
            keys,
        };
        let ekey = storage
            .build_config
            .values("encoding")
            .and_then(|values| values.get(1))
            .and_then(|text| hex_key(text))
            .ok_or_else(|| format("the build config has no encoding key"))?;
        storage.encoding = Encoding::parse(&storage.read_ekey(&ekey)?)?;
        Ok(storage)
    }

    pub fn info(&self) -> &BuildInfo {
        &self.info
    }

    /// The name the install's keyring gives `key`, if it has it.
    pub fn key_name(&self, key: &[u8; 16]) -> Option<u64> {
        self.keys.name_of(key)
    }

    /// All `(name, key)` entries declared in the install's own keyring config.
    pub fn keyring_entries(&self) -> Vec<(u64, [u8; 16])> {
        self.keys.install_entries()
    }

    /// The decoded file with this encoding key.
    pub fn read_ekey(&self, ekey: &[u8; 16]) -> Result<Vec<u8>> {
        let location = self
            .index
            .find(ekey)
            .ok_or_else(|| Error::NotFound(format!("encoding key {} is not stored", hex(ekey))))?;
        let file = self
            .archives
            .get(usize::from(location.archive))
            .and_then(Option::as_ref)
            .ok_or_else(|| {
                Error::NotFound(format!("archive data.{:03} is missing", location.archive))
            })?;
        let mut record = vec![0; location.size as usize];
        read_at(file, &mut record, location.offset.into())
            .map_err(Error::io(format!("data.{:03}", location.archive)))?;
        // {encoding key reversed, u32 size, 10 bytes} then the BLTE file.
        if record.len() < 30 || record[16..20] != location.size.to_le_bytes() {
            return Err(format(format!("archive entry of {} is damaged", hex(ekey))));
        }
        blte::decode(&record[30..], &self.keys)
    }

    /// Whether this content key is mapped to a locally stored encoding key.
    pub fn has_ckey(&self, ckey: &[u8; 16]) -> bool {
        self.encoding
            .find(ckey)
            .and_then(|ekey| self.index.find(&ekey))
            .is_some()
    }

    /// The file with this content key, checked against it.
    pub fn read_ckey(&self, ckey: &[u8; 16]) -> Result<Vec<u8>> {
        let ekey = self.encoding.find(ckey).ok_or_else(|| {
            Error::NotFound(format!(
                "content key {} is not in the encoding table",
                hex(ckey)
            ))
        })?;
        let content = self.read_ekey(&ekey)?;
        check(&content, ckey)?;
        Ok(content)
    }
}

/// The game's assets by GUID, through the 104319 content manifests.
pub struct Game {
    storage: Storage,
    /// The text, speech and root manifests, searched in that order as TACTLib does.
    manifests: Vec<Vec<Asset>>,
    /// The RDEV resource graph (`.trg`) filename and content key, if present.
    trg: Option<(String, [u8; 16])>,
    bundled: BundleTable,
    unreadable: Vec<(u64, Error)>,
}

impl Game {
    /// Open the install with the text and speech manifests of `locale`.
    pub fn open(install: &Path, locale: &str) -> Result<Game> {
        Self::open_locales(install, locale, locale)
    }

    /// Open the install with separate text and speech manifest locales.
    pub fn open_locales(install: &Path, text_locale: &str, speech_locale: &str) -> Result<Game> {
        let storage = Storage::open(install)?;
        let entries = root_entries(&storage)?;
        Self::open_with_storage(storage, &entries, text_locale, speech_locale)
    }

    /// Open the install using the best readable local `(text, speech)` manifests
    /// matching `preferred_text` and `preferred_speech`.
    pub fn open_resolved(
        install: &Path,
        preferred_text: &str,
        preferred_speech: &str,
    ) -> Result<(Game, String, String)> {
        let storage = Storage::open(install)?;
        let entries = root_entries(&storage)?;
        let (text, speech) =
            find_readable_locales(&storage, &entries, preferred_text, preferred_speech);
        let text = text.unwrap_or_else(|| preferred_text.to_owned());
        let speech = speech.unwrap_or_else(|| preferred_speech.to_owned());
        let game = Self::open_with_storage(storage, &entries, &text, &speech)?;
        Ok((game, text, speech))
    }

    /// Open the install using `enUS` if locally readable, otherwise the first readable locale.
    pub fn open_any_locale(install: &Path) -> Result<Game> {
        let (game, _, _) = Self::open_resolved(install, "enUS", "enUS")?;
        Ok(game)
    }

    /// Readable `(text_locales, speech_locales)` present in this storage.
    pub fn available_locales(storage: &Storage) -> Result<(Vec<String>, Vec<String>)> {
        let entries = root_entries(storage)?;
        let collect = |kind: &str| {
            let mut tags: Vec<String> = entries
                .iter()
                .filter_map(|entry| {
                    let file = Path::new(&entry.name).file_name()?.to_str()?;
                    let stem = file.strip_suffix(".cmf")?;
                    let mut tokens = stem.split('_');
                    if !tokens.clone().any(|tok| tok == REGION) || !tokens.any(|tok| tok == kind) {
                        return None;
                    }
                    let tag = manifest::locale(stem)?;
                    storage.has_ckey(&entry.ckey).then(|| tag.to_owned())
                })
                .collect();
            tags.sort();
            tags.dedup();
            tags
        };
        Ok((collect("text"), collect("speech")))
    }

    /// Choose the best readable `(text, speech)` locale pair from this storage.
    pub fn resolve_locales(
        storage: &Storage,
        preferred_text: &str,
        preferred_speech: &str,
    ) -> Result<(String, String)> {
        let entries = root_entries(storage)?;
        let (text, speech) =
            find_readable_locales(storage, &entries, preferred_text, preferred_speech);
        let text = text.ok_or_else(|| {
            Error::NotFound("no readable local text manifest in this installation".into())
        })?;
        let speech = speech.ok_or_else(|| {
            Error::NotFound("no readable local speech manifest in this installation".into())
        })?;
        Ok((text, speech))
    }

    fn open_with_storage(
        storage: Storage,
        entries: &[manifest::RootEntry],
        text_locale: &str,
        speech_locale: &str,
    ) -> Result<Game> {
        let (mut text, mut speech, mut base, mut trg) = (None, None, None, None);
        for entry in entries {
            let Some(file) = Path::new(&entry.name)
                .file_name()
                .and_then(|name| name.to_str())
            else {
                continue;
            };
            if let Some(stem) = file.strip_suffix(".trg") {
                if stem.contains(REGION) {
                    trg = Some((file.to_owned(), entry.ckey));
                }
                continue;
            }
            let Some(stem) = file
                .strip_suffix(".cmf")
                .filter(|stem| stem.contains(REGION))
            else {
                continue;
            };
            let is_speech = stem.contains("speech");
            let is_text = stem.contains("text");
            if let Some(tag) = manifest::locale(stem) {
                let wanted = if is_speech {
                    speech_locale
                } else {
                    text_locale
                };
                if tag != wanted {
                    continue;
                }
            }
            let slot = if is_speech {
                &mut speech
            } else if is_text {
                &mut text
            } else {
                &mut base
            };
            let assets = manifest::content_manifest(&storage.read_ckey(&entry.ckey)?, file)?;
            *slot = Some(assets);
        }
        let base =
            base.ok_or_else(|| format(format!("the install has no {REGION} root manifest")))?;
        let manifests: Vec<Vec<Asset>> = [text, speech, Some(base)].into_iter().flatten().collect();
        let mut game = Game {
            storage,
            manifests,
            trg,
            bundled: HashMap::new(),
            unreadable: Vec::new(),
        };
        (game.bundled, game.unreadable) = game.bundle_table()?;
        Ok(game)
    }

    /// Skin override table (`skin_guid -> [(src_guid, dst_guid)]`) from the RDEV `.trg`.
    pub fn skin_overrides(&self) -> Result<BTreeMap<u64, Vec<(u64, u64)>>> {
        let (name, ckey) = self.trg.as_ref().ok_or_else(|| {
            Error::NotFound(format!("the install has no {REGION} resource graph"))
        })?;
        let data = self.storage.read_ckey(ckey)?;
        manifest::resource_graph_skins(&data, name)
    }

    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// The manifest record of a GUID.
    pub fn asset(&self, guid: u64) -> Option<Asset> {
        self.manifests.iter().find_map(|assets| {
            assets
                .binary_search_by_key(&guid, |asset| asset.guid)
                .ok()
                .map(|at| assets[at])
        })
    }

    /// Every GUID of one asset type, sorted.
    pub fn guids(&self, kind: u16) -> Vec<u64> {
        let mut guids: Vec<u64> = self
            .manifests
            .iter()
            .flatten()
            .map(|asset| asset.guid)
            .filter(|guid| guid_type(*guid) == kind)
            .collect();
        guids.sort_unstable();
        guids.dedup();
        guids
    }

    /// Whether the asset's bytes are stored, directly or in a readable bundle.
    pub fn is_stored(&self, guid: u64) -> bool {
        self.bundled.contains_key(&guid)
            || self
                .asset(guid)
                .is_some_and(|asset| self.storage.encoding.find(&asset.ckey).is_some())
    }

    /// The direct or bundled storage record (content key, encoding key, size,
    /// and optional bundle slice) for a locally stored asset.
    pub fn record_location(&self, guid: u64) -> Result<RecordLocation> {
        let asset = self.record(guid)?;
        if let Some(&(bundle_guid, offset)) = self.bundled.get(&guid) {
            let bundle_asset = self.record(bundle_guid)?;
            let bundle_ekey = self
                .storage
                .encoding
                .find(&bundle_asset.ckey)
                .ok_or_else(|| {
                    Error::NotFound(format!(
                        "bundle {} has no encoding entry",
                        guid_name(bundle_guid)
                    ))
                })?;
            if self.storage.index.find(&bundle_ekey).is_none() {
                return Err(Error::NotFound(format!(
                    "bundle {} is not stored in local archives",
                    guid_name(bundle_guid)
                )));
            }
            return Ok(RecordLocation::Bundled {
                ckey: asset.ckey,
                size: asset.size,
                bundle: BundleSlice {
                    ckey: bundle_asset.ckey,
                    ekey: bundle_ekey,
                    offset,
                    size: bundle_asset.size,
                },
            });
        }
        let ekey =
            self.storage.encoding.find(&asset.ckey).ok_or_else(|| {
                Error::NotFound(format!("{} has no encoding entry", guid_name(guid)))
            })?;
        if self.storage.index.find(&ekey).is_none() {
            return Err(Error::NotFound(format!(
                "{} is not stored in local archives",
                guid_name(guid)
            )));
        }
        Ok(RecordLocation::Encoded {
            ckey: asset.ckey,
            ekey,
            size: asset.size,
        })
    }

    /// The asset's bytes, checked against its content key.
    pub fn read(&self, guid: u64) -> Result<Vec<u8>> {
        let asset = self.record(guid)?;
        match self.bundled.get(&guid) {
            Some(&(bundle, offset)) => slice(&self.read(bundle)?, asset, offset),
            None => self.storage.read_ckey(&asset.ckey),
        }
    }

    /// Several assets, sorted by GUID, decoding each bundle once.
    pub fn read_all(&self, guids: &[u64]) -> Vec<Read> {
        let mut out = Vec::with_capacity(guids.len());
        let mut by_bundle: BTreeMap<u64, Vec<(u64, u32)>> = BTreeMap::new();
        for &guid in guids {
            match self.bundled.get(&guid) {
                Some(&(bundle, offset)) => {
                    by_bundle.entry(bundle).or_default().push((guid, offset))
                }
                None => out.push((guid, self.read(guid))),
            }
        }
        for (bundle, members) in by_bundle {
            let container = self.read(bundle).map_err(|error| error.to_string());
            for (guid, offset) in members {
                let result = match &container {
                    Ok(container) => self
                        .record(guid)
                        .and_then(|asset| slice(container, asset, offset)),
                    Err(error) => Err(format(format!("bundle {}: {error}", guid_name(bundle)))),
                };
                out.push((guid, result));
            }
        }
        out.sort_unstable_by_key(|(guid, _)| *guid);
        out
    }

    fn record(&self, guid: u64) -> Result<Asset> {
        self.asset(guid)
            .ok_or_else(|| Error::NotFound(format!("{} is not in the manifests", guid_name(guid))))
    }

    /// Bundles the storage could not read, with the reason; their assets
    /// are unavailable.
    pub fn unreadable_bundles(&self) -> &[(u64, Error)] {
        &self.unreadable
    }

    /// Where each bundled asset sits. Bundles whose content can't be read
    /// are skipped, as in TACTLib.
    fn bundle_table(&self) -> Result<(BundleTable, Vec<(u64, Error)>)> {
        let mut table = HashMap::new();
        let mut unreadable = Vec::new();
        for bundle in self.guids(BUNDLE_TYPE) {
            let data = match self.read(bundle) {
                Ok(data) => data,
                Err(error) => {
                    unreadable.push((bundle, error));
                    continue;
                }
            };
            for (guid, offset) in bundle::entries(&data)? {
                table.insert(guid, (bundle, offset));
            }
        }
        Ok((table, unreadable))
    }
}

fn root_entries(storage: &Storage) -> Result<Vec<manifest::RootEntry>> {
    let root = storage
        .build_config
        .values("root")
        .and_then(|values| values.first())
        .and_then(|text| hex_key(text))
        .ok_or_else(|| format("the build config has no root key"))?;
    let root = storage.read_ckey(&root)?;
    let root = std::str::from_utf8(&root).map_err(|_| format("the root file is not text"))?;
    manifest::root_entries(root)
}

fn find_readable_locales(
    storage: &Storage,
    entries: &[manifest::RootEntry],
    preferred_text: &str,
    preferred_speech: &str,
) -> (Option<String>, Option<String>) {
    let pick = |kind: &str, preferred: &str| -> Option<String> {
        let mut candidates: Vec<(&str, [u8; 16])> = entries
            .iter()
            .filter_map(|entry| {
                let file = Path::new(&entry.name).file_name()?.to_str()?;
                let stem = file.strip_suffix(".cmf")?;
                let has_region = stem.split('_').any(|tok| tok == REGION);
                let has_kind = stem.split('_').any(|tok| tok == kind);
                if !has_region || !has_kind {
                    return None;
                }
                let tag = manifest::locale(stem)?;
                Some((tag, entry.ckey))
            })
            .collect();
        let rank = |tag: &str| -> u8 {
            if tag.eq_ignore_ascii_case(preferred) {
                0
            } else if preferred.len() >= 2
                && tag.len() >= 2
                && tag[..2].eq_ignore_ascii_case(&preferred[..2])
            {
                1
            } else {
                2
            }
        };
        candidates.sort_by(|(a, _), (b, _)| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
        for (tag, ckey) in candidates {
            if storage.has_ckey(&ckey) && storage.read_ckey(&ckey).is_ok_and(|b| !b.is_empty()) {
                return Some(tag.to_owned());
            }
        }
        None
    };
    (
        pick("text", preferred_text),
        pick("speech", preferred_speech),
    )
}

/// The archives `data.NNN` by number, with their sizes.
fn archives(data: &Path) -> Result<Vec<Option<(File, u64)>>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(data).map_err(Error::io(data))? {
        let path: PathBuf = entry.map_err(Error::io(data))?.path();
        let number = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("data."))
            .filter(|digits| digits.len() == 3)
            .and_then(|digits| digits.parse::<usize>().ok());
        let Some(number) = number else {
            continue;
        };
        let file = File::open(&path).map_err(Error::io(&path))?;
        let size = file.metadata().map_err(Error::io(&path))?.len();
        if files.len() <= number {
            files.resize_with(number + 1, || None);
        }
        files[number] = Some((file, size));
    }
    Ok(files)
}

/// A bundled asset: its manifest size from its offset, checked against its content key.
fn slice(container: &[u8], asset: Asset, offset: u32) -> Result<Vec<u8>> {
    let start = offset as usize;
    let bytes = container
        .get(start..start + asset.size as usize)
        .ok_or_else(|| format(format!("{} runs past its bundle", guid_name(asset.guid))))?;
    check(bytes, &asset.ckey)?;
    Ok(bytes.to_vec())
}

fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buffer, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buffer.len() {
            match file.seek_read(&mut buffer[done..], offset + done as u64)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                read => done += read,
            }
        }
        Ok(())
    }
}

fn check(content: &[u8], ckey: &[u8; 16]) -> Result<()> {
    if md5::digest(content) == *ckey {
        Ok(())
    } else {
        Err(format(format!(
            "content does not match its key {}",
            hex(ckey)
        )))
    }
}

fn hex(key: &[u8]) -> String {
    key.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_types_match_datatool_names() {
        assert_eq!(guid_type(0x0D80_0000_0000_1D8E), 0x01C);
        assert_eq!(guid_name(0x0D80_0000_0000_1D8E), "000000001D8E.01C");
        assert_eq!(guid_type(0x0D90_0000_0000_0001), BUNDLE_TYPE);
        assert_eq!(guid_from_parts(0x01C, 0x1D8E), 0x0D80_0000_0000_1D8E);
    }
}
