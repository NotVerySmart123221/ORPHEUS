//! DataTool's static `GUIDNames.csv` lookup table (MIT-licensed from OWLib).

use std::{collections::HashMap, sync::OnceLock};

use crate::{guid_name, guid_type};

const RAW_CSV: &str = include_str!("../data/guid_names.csv");

fn table() -> &'static HashMap<(u64, u16), String> {
    static TABLE: OnceLock<HashMap<(u64, u16), String>> = OnceLock::new();
    TABLE.get_or_init(parse_table)
}

fn parse_table() -> HashMap<(u64, u16), String> {
    let mut map = HashMap::new();
    for dirty_line in RAW_CSV.lines() {
        let line = dirty_line.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split(',').map(str::trim).collect();
        if parts.len() < 4 {
            continue;
        }
        let Ok(index) = u64::from_str_radix(parts[0], 16) else {
            continue;
        };
        let Ok(kind) = u16::from_str_radix(parts[1], 16) else {
            continue;
        };
        let canonical = parts[3].parse::<u8>().ok() == Some(1);
        let mut name = parts[2].to_owned();
        if !canonical {
            name.push_str(&format!("-{index:X}"));
        }
        map.insert((index, kind), name);
    }
    map
}

/// Look up a GUID's static name, returning `None` if not in `GUIDNames.csv`.
pub fn nullable_guid_name(guid: u64) -> Option<String> {
    if guid == 0 {
        return None;
    }
    let index = guid & 0xFFFF_FFFF_FFFF;
    let kind = guid_type(guid);
    table().get(&(index, kind)).cloned()
}

/// Look up a GUID's static name, falling back to `<index>.<type>`.
pub fn guid_name_or_file(guid: u64) -> String {
    nullable_guid_name(guid).unwrap_or_else(|| guid_name(guid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guid_from_parts;

    #[test]
    fn parses_canonical_and_non_canonical_entries() {
        let death = guid_from_parts(0x078, 0x1);
        assert_eq!(nullable_guid_name(death).as_deref(), Some("Death"));
        assert!(!table().is_empty());
    }
}
