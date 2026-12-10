//! The bounded inline-object path against the semantics pinned in
//! `read_inline_tests.rs` and the legacy reader itself.

use super::*;
use crate::read::legacy_object_for_test;

const SDD_PACKED_DRAW: u32 = 0x4654_A34B;
const TEXT_BLOCKS: u32 = 0x1261_C3B9;
const SDD_TEXT_BLOCK: u32 = 0xB445_B462;

fn put(bytes: &mut [u8], at: usize, value: i32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// One `SDD_PackedDraw` instance whose single field bag entry declares
/// size 0, so the stored size follows in the instance data. `instance` is
/// the instance payload: bag index, stored size, then the field payload.
fn v2_inline(instance: &[i32]) -> Vec<u8> {
    let instance_len = instance.len() * 4;
    let total = 72 + instance_len;
    assert!(instance_len >= 8);
    let mut bytes = vec![0u8; total];
    put(&mut bytes, 0, 1); // instances count
    put(&mut bytes, 4, 36); // instances offset
    put(&mut bytes, 8, 0); // inline types count
    put(&mut bytes, 12, 0); // inline types offset
    put(&mut bytes, 16, 1); // field bags count
    put(&mut bytes, 20, 52); // field bags offset
    put(&mut bytes, 24, 0); // dynamic size (empty sentinel offset -1)
    put(&mut bytes, 28, -1);
    put(&mut bytes, 32, 72); // data offset
    put_u32(&mut bytes, 36, SDD_PACKED_DRAW); // instance class
    put(&mut bytes, 48, i32::try_from(instance_len).unwrap()); // instance size
    put(&mut bytes, 52, 1); // bag entry count
    put(&mut bytes, 56, 64); // bag entries offset
    put_u32(&mut bytes, 64, TEXT_BLOCKS);
    put(&mut bytes, 68, 0); // declared size 0: stored size follows in data
    for (index, value) in instance.iter().enumerate() {
        put(&mut bytes, 72 + 4 * index, *value);
    }
    bytes
}

fn ample() -> Budget {
    Budget::new(1 << 16, 1 << 12, 1 << 16, 16)
}

/// Walks one instance through the bounded path the way the future top-level
/// reader will: resolve the field type, pick the encoding by the legacy rule,
/// decode inside the field span.
fn decode_inline(bytes: &[u8], budget: &mut Budget) -> Result<Value, BoundError> {
    let tables = parse_v2(bytes, &mut Budget::new(0, 100, 100, 0)).unwrap();
    let mut decoded = Value::Null;
    let class = tables.visit_instance(0, budget, |hash, size, field, budget| {
        let Some(definition) = Types::get().field(SDD_PACKED_DRAW, hash) else {
            // Unknown fields are skipped inside their span, like the legacy reader.
            return Ok(());
        };
        let encoding = if size == 0 || matches!(definition.ty.kind, Kind::Inline(_)) {
            ArrayEncoding::Inline
        } else {
            ArrayEncoding::Dynamic
        };
        decoded = tables.stored_value(field, hash, definition.ty, encoding, budget)?;
        Ok(())
    })?;
    assert_eq!(class, SDD_PACKED_DRAW);
    Ok(decoded)
}

fn legacy_inline(instance: &[i32]) -> Object {
    let data: Vec<u8> = instance
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    legacy_object_for_test(&data, vec![vec![(TEXT_BLOCKS, 0)]], SDD_PACKED_DRAW).unwrap()
}

#[test]
fn inline_array_matches_legacy_including_defaults() {
    let bytes = v2_inline(&[0, 12, 2, -1, -1]);
    let bounded = decode_inline(&bytes, &mut ample()).unwrap();
    let legacy = legacy_inline(&[0, 12, 2, -1, -1]);
    let expected = legacy
        .fields
        .iter()
        .find(|(hash, _)| *hash == TEXT_BLOCKS)
        .map(|(_, value)| value.clone())
        .expect("the legacy object stores the inline array");
    assert_eq!(bounded, expected);
    let Value::Array(items) = bounded else {
        unreachable!();
    };
    assert_eq!(items.len(), 2);
    for item in items {
        let Value::Object(block) = item else {
            unreachable!();
        };
        assert_eq!(block.class, SDD_TEXT_BLOCK);
        // bag == -1 stored nothing; every field is a default.
        assert_eq!(block.stored, 0);
    }
    // The legacy object also filled the remaining declared defaults.
    assert_eq!(legacy.stored, 1);
    assert!(legacy.fields.len() > 1);
}

#[test]
fn inline_array_past_the_stored_size_is_rejected() {
    // The stored size (8) fits the count and one element only.
    let bytes = v2_inline(&[0, 8, 2, -1, -1]);
    assert_eq!(
        decode_inline(&bytes, &mut ample()),
        Err(BoundError::Malformed)
    );
}

#[test]
fn negative_inline_count_is_rejected_instead_of_empty() {
    let bytes = v2_inline(&[0, 4, -1]);
    assert_eq!(
        decode_inline(&bytes, &mut ample()),
        Err(BoundError::Malformed)
    );
}

#[test]
fn inline_defaults_are_independent_copies() {
    let bytes = v2_inline(&[0, 12, 2, -1, -1]);
    let bounded = decode_inline(&bytes, &mut ample()).unwrap();
    let Value::Array(items) = bounded else {
        unreachable!();
    };
    let [first, second] = [&items[0], &items[1]];
    assert_eq!(first, second);
    let (Value::Object(first), Value::Object(second)) = (first, second) else {
        unreachable!();
    };
    let first_fields: *const _ = &first.fields;
    let second_fields: *const _ = &second.fields;
    assert_ne!(first_fields, second_fields);
}

#[test]
fn scalar_inline_defaults_object_matches_legacy() {
    const STU_AI_BEHAVIOR: u32 = 0x8FE6_74F9;
    const FIELD_M_9325CAD8: u32 = 0x9325_CAD8;
    let definition = Types::get()
        .field_named(STU_AI_BEHAVIOR, "m_9325CAD8")
        .expect("declared inline field");
    let Kind::Inline(inner_class) = definition.ty.kind else {
        panic!("expected an inline kind, got {:?}", definition.ty);
    };
    let bytes = v2_inline(&[0, 12, 2, -1, -1]);
    let tables = parse_v2(&bytes, &mut Budget::new(0, 100, 100, 0)).unwrap();
    let bounded = tables
        .stored_value(
            &mut Cursor::new(&(-1i32).to_le_bytes()),
            FIELD_M_9325CAD8,
            definition.ty,
            ArrayEncoding::Dynamic,
            &mut ample(),
        )
        .unwrap();
    let legacy = legacy_object_for_test(&(-1i32).to_le_bytes(), vec![], inner_class).unwrap();
    assert_eq!(bounded, Value::Object(legacy));
}

#[test]
fn inline_object_bag_indices_are_validated() {
    const STU_AI_BEHAVIOR: u32 = 0x8FE6_74F9;
    let definition = Types::get()
        .field_named(STU_AI_BEHAVIOR, "m_9325CAD8")
        .expect("declared inline field");
    let bytes = v2_inline(&[0, 12, 2, -1, -1]);
    let tables = parse_v2(&bytes, &mut Budget::new(0, 100, 100, 0)).unwrap();
    for bag in [5i32, -2] {
        assert_eq!(
            tables.stored_value(
                &mut Cursor::new(&bag.to_le_bytes()),
                0x9325_CAD8,
                definition.ty,
                ArrayEncoding::Dynamic,
                &mut ample(),
            ),
            Err(BoundError::Malformed),
            "bag index {bag}"
        );
    }
}

#[test]
fn unknown_inline_fields_are_skipped_within_their_span() {
    const UNKNOWN_HASH: u32 = 0xDEAD_BEEF;
    // One bag with two entries: an unknown field of declared size 4 that
    // must be skipped without decoding, then the inline array.
    let instance = &[0, 99, 12, 2, -1, -1]; // bag 0, unknown payload 99, size 12, count 2, two objects
    let instance_len = instance.len() * 4;
    let total = 80 + instance_len;
    let mut bytes = vec![0u8; total];
    put(&mut bytes, 0, 1);
    put(&mut bytes, 4, 36);
    put(&mut bytes, 8, 0);
    put(&mut bytes, 12, 0);
    put(&mut bytes, 16, 1);
    put(&mut bytes, 20, 52);
    put(&mut bytes, 24, 0);
    put(&mut bytes, 28, -1);
    put(&mut bytes, 32, 80);
    put_u32(&mut bytes, 36, SDD_PACKED_DRAW);
    put(&mut bytes, 48, i32::try_from(instance_len).unwrap());
    put(&mut bytes, 52, 2); // bag entry count
    put(&mut bytes, 56, 64); // bag entries offset
    put_u32(&mut bytes, 64, UNKNOWN_HASH);
    put(&mut bytes, 68, 4); // declared size 4: payload consumed, not decoded
    put_u32(&mut bytes, 72, TEXT_BLOCKS);
    put(&mut bytes, 76, 0);
    for (index, value) in instance.iter().enumerate() {
        put(&mut bytes, 80 + 4 * index, *value);
    }
    let bounded = decode_inline(&bytes, &mut ample()).unwrap();
    let data: Vec<u8> = instance
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    let legacy = legacy_object_for_test(
        &data,
        vec![vec![(UNKNOWN_HASH, 4), (TEXT_BLOCKS, 0)]],
        SDD_PACKED_DRAW,
    )
    .unwrap();
    let expected = legacy
        .fields
        .iter()
        .find(|(hash, _)| *hash == TEXT_BLOCKS)
        .map(|(_, value)| value.clone())
        .expect("the legacy object stores the inline array");
    assert_eq!(bounded, expected);
    // Neither reader stored the unknown field.
    assert!(legacy.fields.iter().all(|(hash, _)| *hash != UNKNOWN_HASH));
}

#[test]
fn bounded_clones_are_charged_and_depth_capped() {
    // Floats: node charge (1 element, 1 op) plus 4 f32 (16 bytes, 16 ops).
    let value = Value::Floats(vec![1.0; 4]);
    let mut exact = Budget::new(16, 5, 17, 1);
    assert_eq!(clone_bounded(&value, &mut exact), Ok(value.clone()));
    assert_eq!(clone_bounded(&value, &mut exact), Err(BoundError::Limit));
    // Deeper nesting than the cap is rejected without cloning.
    let mut deep = Value::Null;
    for _ in 0..=VALUE_MAX_DEPTH {
        deep = Value::Array(vec![deep]);
    }
    let mut unlimited = Budget::new(usize::MAX, usize::MAX, usize::MAX, usize::MAX);
    assert_eq!(clone_bounded(&deep, &mut unlimited), Err(BoundError::Limit));
    // Exactly one level below the cap still clones.
    let mut ok = Value::Null;
    for _ in 0..VALUE_MAX_DEPTH - 1 {
        ok = Value::Array(vec![ok]);
    }
    assert!(clone_bounded(&ok, &mut unlimited).is_ok());
}
