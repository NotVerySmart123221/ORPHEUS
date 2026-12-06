//! 104319 bilingual (EN/ZH) skin name and GUID fuzzy resolver over `extracted_items.json`.
//!
//! Powers Lua Super-Mod ABI v3 `set_skin(slot, "<name_or_guid>")` and in-game
//! `!skin <名称或GUID>` commands using retail 104319 `0x0A5` skin theme GUIDs.

use std::{collections::HashMap, io, path::Path};

use crate::catalog::{ItemDb, SKIN_THEME_BASE};

/// One indexed 104319 hero skin entry from `extracted_items.json`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SkinEntry {
    pub hero: String,
    pub name: String,
    pub normalized_name: String,
    pub unlock_guid: u64,
    pub skin_theme_guid: u64,
}

/// Bilingual exact/fuzzy skin lookup table over 104319 `ItemDb` / `extracted_items.json`.
#[derive(Clone, Debug, Default)]
pub struct SkinResolver {
    entries: Vec<SkinEntry>,
    hero_names: HashMap<u64, String>,
}

impl SkinResolver {
    /// Load directly from a runtime `data/` directory (`extracted_items.json` + `extracted_heroes.json`).
    pub fn load(data_dir: impl AsRef<Path>) -> io::Result<Self> {
        let db = ItemDb::load(data_dir.as_ref())?;
        Ok(Self::from_item_db(&db))
    }

    /// Build a skin resolver from an already-loaded [`ItemDb`].
    pub fn from_item_db(db: &ItemDb) -> Self {
        let mut entries = Vec::new();
        for unlock in db.unlocks.values() {
            if !unlock.item_type.eq_ignore_ascii_case("Skin") || unlock.skin_theme == 0 {
                continue;
            }
            let hero = unlock.hero.clone().unwrap_or_default();
            entries.push(SkinEntry {
                hero,
                normalized_name: normalize_query(&unlock.name),
                name: unlock.name.clone(),
                unlock_guid: unlock.guid,
                skin_theme_guid: unlock.skin_theme,
            });
        }
        let hero_names = db
            .hero_names
            .iter()
            .map(|(&guid, name)| (guid, name.clone()))
            .collect();
        Self {
            entries,
            hero_names,
        }
    }

    pub fn resolve_for_hero_guid(&self, query: &str, hero_guid: u64) -> Option<u64> {
        let hint = self.hero_names.get(&hero_guid).map(String::as_str);
        self.resolve(query, hint)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Resolve a skin query (hex GUID, DataTool `XXXX.0A5`, `"default"`/`"默认"`/`"经典"`,
    /// or exact/substring localized name) to a retail `0x0A5...` skin theme GUID.
    ///
    /// When `hero_hint` is provided (e.g. `"天使"` or `"Mercy"`), skins belonging to
    /// that hero are prioritized before cross-hero fallback matches.
    pub fn resolve(&self, query: &str, hero_hint: Option<&str>) -> Option<u64> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        if matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "default" | "classic" | "none" | "reset"
        ) || matches!(trimmed, "默认" | "经典" | "重置")
        {
            return Some(0);
        }
        if let Some(guid) = parse_skin_guid(trimmed) {
            return Some(guid);
        }

        let needle = normalize_query(trimmed);
        if needle.is_empty() {
            return None;
        }
        let hero_norm = hero_hint.map(normalize_query).filter(|s| !s.is_empty());

        let hero_matches = |entry: &SkinEntry| -> bool {
            match &hero_norm {
                Some(h) => {
                    let eh = normalize_query(&entry.hero);
                    eh == *h || eh.contains(h.as_str()) || h.contains(eh.as_str())
                }
                None => false,
            }
        };

        // 1. Exact name match on the active hero.
        if hero_norm.is_some() {
            if let Some(entry) = self
                .entries
                .iter()
                .find(|e| hero_matches(e) && e.normalized_name == needle)
            {
                return Some(entry.skin_theme_guid);
            }
            // 2. Substring fuzzy match on the active hero (shortest name wins).
            if let Some(entry) = self
                .entries
                .iter()
                .filter(|e| hero_matches(e) && e.normalized_name.contains(&needle))
                .min_by_key(|e| e.normalized_name.len())
            {
                return Some(entry.skin_theme_guid);
            }
        }

        // 3. Exact name match across all heroes.
        if let Some(entry) = self.entries.iter().find(|e| e.normalized_name == needle) {
            return Some(entry.skin_theme_guid);
        }

        // 4. Substring fuzzy match across all heroes (shortest name wins).
        self.entries
            .iter()
            .filter(|e| e.normalized_name.contains(&needle))
            .min_by_key(|e| e.normalized_name.len())
            .map(|e| e.skin_theme_guid)
    }
}

fn normalize_query(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|ch| !ch.is_whitespace() && !matches!(ch, '-' | '_' | '\'' | '’' | ':' | '·'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn parse_skin_guid(raw: &str) -> Option<u64> {
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        let val = u64::from_str_radix(hex, 16).ok()?;
        if val & !0xFFFF_FFFF_FFFF == 0 && val != 0 {
            return Some(SKIN_THEME_BASE | val);
        }
        return Some(val);
    }
    if let Some((index_hex, ext)) = raw.split_once('.') {
        if ext.eq_ignore_ascii_case("0A5") {
            let index = u64::from_str_radix(index_hex, 16).ok()?;
            return Some(SKIN_THEME_BASE | (index & 0xFFFF_FFFF_FFFF));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn resolves_default_guids_and_bilingual_fuzzy_names() {
        let resolver = SkinResolver {
            entries: vec![
                SkinEntry {
                    hero: "Mercy".into(),
                    name: "Witch".into(),
                    normalized_name: normalize_query("Witch"),
                    unlock_guid: 0x0250_0000_0000_196a,
                    skin_theme_guid: 0x0a50_0000_0000_196a,
                },
                SkinEntry {
                    hero: "天使".into(),
                    name: "窈窕女巫".into(),
                    normalized_name: normalize_query("窈窕女巫"),
                    unlock_guid: 0x0250_0000_0000_196a,
                    skin_theme_guid: 0x0a50_0000_0000_196a,
                },
                SkinEntry {
                    hero: "Genji".into(),
                    name: "Blackwatch".into(),
                    normalized_name: normalize_query("Blackwatch"),
                    unlock_guid: 0x0250_0000_0000_2001,
                    skin_theme_guid: 0x0a50_0000_0000_2001,
                },
            ],
            hero_names: HashMap::new(),
        };
        assert_eq!(resolver.resolve("default", None), Some(0));
        assert_eq!(resolver.resolve("默认", None), Some(0));
        assert_eq!(
            resolver.resolve("0x0A5000000000196A", None),
            Some(0x0a50_0000_0000_196a)
        );
        assert_eq!(
            resolver.resolve("00000000196A.0A5", None),
            Some(0x0a50_0000_0000_196a)
        );
        assert_eq!(
            resolver.resolve("女巫", Some("天使")),
            Some(0x0a50_0000_0000_196a)
        );
        assert_eq!(
            resolver.resolve("black watch", Some("Genji")),
            Some(0x0a50_0000_0000_2001)
        );
    }

    #[test]
    #[ignore = "requires 104319 extracted_items.json in ORPHEUS_RUNTIME_DIR"]
    fn resolves_live_104319_skins_from_extracted_items_json() {
        let runtime = PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
        let resolver = SkinResolver::load(runtime.join("data")).unwrap();
        assert!(
            resolver.len() >= 300,
            "expected >= 300 retail 104319 skins, got {}",
            resolver.len()
        );
        let sample = &resolver.entries[0];
        assert_eq!(
            resolver.resolve(&sample.name, Some(&sample.hero)),
            Some(sample.skin_theme_guid)
        );
    }
}
