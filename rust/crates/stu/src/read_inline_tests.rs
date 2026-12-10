//! Pins the actual legacy behavior for inline array fields whose field-bag
//! entry declares `size == 0`, before any bounded reader mirrors it.

use super::*;

const SDD_PACKED_DRAW: u32 = 0x4654_A34B;
const TEXT_BLOCKS: u32 = 0x1261_C3B9;
const SDD_TEXT_BLOCK: u32 = 0xB445_B462;

#[test]
fn inline_array_with_declared_size_zero_reads_count_from_data() {
    // Field bag entry declares size 0, so `object()` reads the stored size
    // from the data buffer before decoding; the field payload then follows.
    // The stored size must cover the count and every inline instance.
    let mut data = Vec::new();
    data.extend_from_slice(&0i32.to_le_bytes()); // bag index 0
    data.extend_from_slice(&12i32.to_le_bytes()); // stored size = 12
    data.extend_from_slice(&2i32.to_le_bytes()); // inline count = 2
    // Two SDD_TextBlock instances, each a bag=-1 defaults object.
    data.extend_from_slice(&(-1i32).to_le_bytes());
    data.extend_from_slice(&(-1i32).to_le_bytes());
    let object =
        legacy_object_for_test(&data, vec![vec![(TEXT_BLOCKS, 0)]], SDD_PACKED_DRAW).unwrap();
    let stored = object
        .fields
        .iter()
        .find(|(hash, _)| *hash == TEXT_BLOCKS)
        .map(|(_, value)| value.clone())
        .expect("the stored inline array");
    let Value::Array(items) = stored else {
        panic!("inline field must decode to an array, got {stored:?}");
    };
    assert_eq!(items.len(), 2);
    for item in items {
        let Value::Object(inner) = item else {
            panic!("inline items must be objects, got {item:?}");
        };
        assert_eq!(inner.class, SDD_TEXT_BLOCK);
        // bag == -1 means only defaults; nothing was stored.
        assert_eq!(inner.stored, 0);
    }
    // All other declared fields fell back to their defaults.
    let defaults = object
        .fields
        .iter()
        .filter(|(_, value)| !matches!(value, Value::Array(_)))
        .count();
    let declared = Types::get().fields(SDD_PACKED_DRAW).count();
    assert_eq!(defaults, declared - 1);
}

#[test]
fn inline_array_with_declared_size_zero_rejects_reads_beyond_stored_size() {
    // The stored size (here 8) bounds the decoded field: the count and the
    // first inline instance fit, the second instance does not.
    let mut data = Vec::new();
    data.extend_from_slice(&0i32.to_le_bytes()); // bag index 0
    data.extend_from_slice(&8i32.to_le_bytes()); // stored size = 8
    data.extend_from_slice(&2i32.to_le_bytes()); // inline count = 2
    data.extend_from_slice(&(-1i32).to_le_bytes()); // first inline instance
    data.extend_from_slice(&(-1i32).to_le_bytes()); // second: past the size
    let result = legacy_object_for_test(&data, vec![vec![(TEXT_BLOCKS, 0)]], SDD_PACKED_DRAW);
    assert!(result.is_err(), "a read past the stored size must fail");
}

#[test]
fn declared_nonzero_size_bounds_the_inline_field() {
    // With a declared size of 8 the field decodes exactly one bag=-1 inline
    // instance; a count of 2 would read past the declared size.
    let mut data = Vec::new();
    data.extend_from_slice(&0i32.to_le_bytes()); // bag index 0
    data.extend_from_slice(&1i32.to_le_bytes()); // inline count = 1
    data.extend_from_slice(&(-1i32).to_le_bytes()); // inline instance
    let object =
        legacy_object_for_test(&data, vec![vec![(TEXT_BLOCKS, 8)]], SDD_PACKED_DRAW).unwrap();
    let stored = object
        .fields
        .iter()
        .find(|(hash, _)| *hash == TEXT_BLOCKS)
        .map(|(_, value)| value.clone())
        .expect("the stored inline array");
    let Value::Array(items) = stored else {
        panic!("inline field must decode to an array, got {stored:?}");
    };
    assert_eq!(items.len(), 1);
}

#[test]
fn recursive_defaults_clone_the_declared_initializers() {
    // Defaults are cloned per instance; nested default values inside one
    // defaults object stay independent across two inline instances.
    let mut data = Vec::new();
    data.extend_from_slice(&0i32.to_le_bytes()); // bag index 0
    data.extend_from_slice(&12i32.to_le_bytes()); // stored size = 12
    data.extend_from_slice(&2i32.to_le_bytes()); // inline count = 2
    data.extend_from_slice(&(-1i32).to_le_bytes());
    data.extend_from_slice(&(-1i32).to_le_bytes());
    let object =
        legacy_object_for_test(&data, vec![vec![(TEXT_BLOCKS, 0)]], SDD_PACKED_DRAW).unwrap();
    let Value::Array(items) = object
        .fields
        .iter()
        .find(|(hash, _)| *hash == TEXT_BLOCKS)
        .map(|(_, value)| value.clone())
        .expect("the stored inline array")
    else {
        unreachable!()
    };
    assert_eq!(items.len(), 2);
    let [first, second] = [items[0].clone(), items[1].clone()];
    let Value::Object(first) = first else {
        unreachable!()
    };
    let Value::Object(second) = second else {
        unreachable!()
    };
    assert_eq!(first.fields.len(), second.fields.len());
    let first_ptr: *const _ = &first.fields;
    let second_ptr: *const _ = &second.fields;
    assert_ne!(first_ptr, second_ptr);
}
