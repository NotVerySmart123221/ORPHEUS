//! The assembled bounded reader against the legacy `read` on full assets.

use super::*;

const SDD_PACKED_DRAW: u32 = 0x4654_A34B;
const TEXT_BLOCKS: u32 = 0x1261_C3B9;
const SDD_PRINT: u32 = 0x2A53_1C50;
const SORT_TEXT: u32 = 0x6A74_E708;
const PRINT_TEXT: u32 = 0x3B8B_A7C7;
const TARGET_TAGS: u32 = 0xAA8E_1BB0;
const TAG_UUID: u32 = 0x2746_D7E4;
const UNKNOWN_CLASS: u32 = 0x0BAD_C0DE;

fn put(bytes: &mut [u8], at: usize, value: i32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_i64(bytes: &mut [u8], at: usize, value: i64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn encode_guid_stored(value: u64, hash: u32, checksum: u64) -> u64 {
    let mut bytes = value.to_le_bytes();
    for (a, b) in [(0, 3), (7, 1), (2, 6), (4, 5)] {
        bytes.swap(a, b);
    }
    u64::from_le_bytes(bytes) ^ (u64::from(hash) * 0x1_0000_0001) ^ checksum
}

/// Four instances: an inline-array object with defaults, an unknown class
/// that must be skipped while the data walk advances, a string object, and
/// a dynamic GUID array plus a fixed UUID.
fn full_asset() -> Vec<u8> {
    let mut bytes = vec![0u8; 324];
    // Header: instances, inline types, field bags, dynamic, data.
    put(&mut bytes, 0, 4);
    put(&mut bytes, 4, 36);
    put(&mut bytes, 8, 0);
    put(&mut bytes, 12, 0);
    put(&mut bytes, 16, 4);
    put(&mut bytes, 20, 100);
    put(&mut bytes, 24, 88);
    put(&mut bytes, 28, 172);
    put(&mut bytes, 32, 260);
    // Instance table: class at +0, size at +12.
    put_u32(&mut bytes, 36, SDD_PACKED_DRAW);
    put(&mut bytes, 48, 20);
    put_u32(&mut bytes, 52, UNKNOWN_CLASS);
    put(&mut bytes, 64, 8);
    put_u32(&mut bytes, 68, SDD_PRINT);
    put(&mut bytes, 80, 12);
    put_u32(&mut bytes, 84, 0x6410_0592);
    put(&mut bytes, 96, 24);
    // Bag headers at 100, 108, 116, 124; entries live further on.
    put(&mut bytes, 100, 1);
    put(&mut bytes, 104, 132);
    put(&mut bytes, 108, 0); // the unknown instance's bag is never read
    put(&mut bytes, 112, 0);
    put(&mut bytes, 116, 2);
    put(&mut bytes, 120, 140);
    put(&mut bytes, 124, 2);
    put(&mut bytes, 128, 156);
    // Bag entries.
    put_u32(&mut bytes, 132, TEXT_BLOCKS);
    put(&mut bytes, 136, 0);
    put_u32(&mut bytes, 140, SORT_TEXT);
    put(&mut bytes, 144, 4);
    put_u32(&mut bytes, 148, PRINT_TEXT);
    put(&mut bytes, 152, 4);
    put_u32(&mut bytes, 156, TARGET_TAGS);
    put(&mut bytes, 160, 4);
    put_u32(&mut bytes, 164, TAG_UUID);
    put(&mut bytes, 168, 16);
    // Dynamic: "sort" at 0, "text!" at 28, the GUID array at 56.
    put(&mut bytes, 172, 4);
    put(&mut bytes, 176, 0);
    put_i64(&mut bytes, 180, 24);
    bytes[196..200].copy_from_slice(b"sort");
    put(&mut bytes, 200, 5);
    put(&mut bytes, 204, 0);
    put_i64(&mut bytes, 208, 48);
    bytes[220..225].copy_from_slice(b"text!");
    put(&mut bytes, 228, 1);
    put(&mut bytes, 232, 0);
    put_i64(&mut bytes, 236, 72);
    // Data: four instances laid out sequentially.
    put(&mut bytes, 260, 0); // bag 0
    put(&mut bytes, 264, 12); // stored size of the inline array field
    put(&mut bytes, 268, 2); // inline count
    put(&mut bytes, 272, -1);
    put(&mut bytes, 276, -1);
    put(&mut bytes, 280, 7); // unknown payload, never decoded
    put(&mut bytes, 284, 7);
    put(&mut bytes, 288, 2); // bag 2
    put(&mut bytes, 292, 0); // SortText -> "sort"
    put(&mut bytes, 296, 28); // Text -> "text!"
    put(&mut bytes, 300, 3); // bag 3
    put(&mut bytes, 304, 56); // m_targetTags -> the GUID array
    bytes[308] = 0xAA; // m_2746D7E4, a raw 16-byte UUID
    bytes[323] = 0xBB;
    // The stored GUID is obfuscated with the header checksum.
    let checksum = crc64(&bytes[..36]);
    let stored = encode_guid_stored(0x0D60_0000_0000_0310, TARGET_TAGS, checksum);
    bytes[252..260].copy_from_slice(&stored.to_le_bytes());
    bytes
}

fn assert_same_asset(bounded: &Asset, legacy: &Asset) {
    assert_eq!(bounded.instances.len(), legacy.instances.len());
    for (index, (bounded, legacy)) in bounded.instances.iter().zip(&legacy.instances).enumerate() {
        match (bounded, legacy) {
            (Some(bounded), Some(legacy)) => assert_eq!(bounded, legacy, "instance {index}"),
            (None, None) => {}
            (bounded, legacy) => {
                panic!("instance {index}: bounded {bounded:?} vs legacy {legacy:?}")
            }
        }
    }
}

#[test]
fn assembled_reader_matches_legacy_on_a_full_asset() {
    let bytes = full_asset();
    let legacy = crate::read::read(&bytes).unwrap();
    let mut budget = Budget::new(1 << 16, 1 << 12, 1 << 16, 16);
    let tables = parse_v2(&bytes, &mut budget).unwrap();
    let bounded = tables.decode_instances(&mut budget).unwrap();
    assert_same_asset(&bounded, &legacy);
    // The unknown class decodes to None in both; the walk still advanced.
    assert!(bounded.instances[1].is_none());
    assert!(legacy.instances[1].is_none());
    for index in [0, 2, 3] {
        assert!(bounded.instances[index].is_some(), "instance {index}");
    }
}

#[test]
fn instance_size_overrun_is_rejected() {
    let mut bytes = full_asset();
    put(&mut bytes, 96, 25); // the last instance now spills past the buffer
    let mut budget = Budget::new(1 << 16, 1 << 12, 1 << 16, 16);
    let result =
        parse_v2(&bytes, &mut budget).and_then(|tables| tables.decode_instances(&mut budget));
    assert!(matches!(result, Err(BoundError::Malformed)));
}

#[test]
fn zero_budget_fails_before_any_allocation() {
    let bytes = full_asset();
    let mut budget = Budget::new(0, 0, 0, 0);
    assert_eq!(parse_v2(&bytes, &mut budget), Err(BoundError::Limit));
}
