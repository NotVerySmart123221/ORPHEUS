use super::*;

fn fixture() -> Vec<u8> {
    let mut bytes = vec![0; 168];
    bytes[0..4].copy_from_slice(&2i32.to_le_bytes());
    bytes[4..8].copy_from_slice(&36i32.to_le_bytes());
    bytes[24..28].copy_from_slice(&100i32.to_le_bytes());
    bytes[28..32].copy_from_slice(&68i32.to_le_bytes());
    bytes[32..36].copy_from_slice(&68i32.to_le_bytes());
    let dynamic = &mut bytes[68..];
    dynamic[0..4].copy_from_slice(&2i32.to_le_bytes());
    dynamic[8..16].copy_from_slice(&24i64.to_le_bytes());
    dynamic[16..24].copy_from_slice(&32i64.to_le_bytes());
    dynamic[28..32].copy_from_slice(&2u32.to_le_bytes());
    dynamic[32..40].copy_from_slice(&17u64.to_le_bytes());
    dynamic[40..48].copy_from_slice(&1u64.to_le_bytes());
    dynamic[48..56].copy_from_slice(&99u64.to_le_bytes());
    dynamic[56..64].copy_from_slice(&u64::from(u32::MAX).to_le_bytes());
    bytes
}

fn decode(bytes: &[u8], offset: i32, budget: &mut Budget) -> Result<Value, BoundError> {
    let tables = parse_v2(bytes, &mut Budget::new(0, 100, 100, 0)).unwrap();
    tables.stored_value(
        &mut Cursor::new(&offset.to_le_bytes()),
        0,
        FieldType {
            kind: Kind::Map,
            array: false,
        },
        ArrayEncoding::Dynamic,
        budget,
    )
}

fn ample() -> Budget {
    Budget::new(4096, 4096, 4096, 4)
}

#[test]
fn matches_legacy_for_supported_maps_and_empty_forms() {
    let bytes = fixture();
    let expected = Value::Map(vec![(17, Some(1)), (99, None)]);
    for offset in [0, -1] {
        let value = decode(&bytes, offset, &mut ample()).unwrap();
        assert_eq!(
            value,
            crate::read::legacy_map_for_test(&offset.to_le_bytes(), &bytes[68..], 2).unwrap()
        );
        assert_eq!(
            value,
            if offset == 0 {
                expected.clone()
            } else {
                Value::Map(vec![])
            }
        );
    }
    let mut empty = bytes.clone();
    empty[68..72].copy_from_slice(&0i32.to_le_bytes());
    assert_eq!(decode(&empty, 0, &mut ample()), Ok(Value::Map(vec![])));
    assert_eq!(
        crate::read::legacy_map_for_test(&0i32.to_le_bytes(), &empty[68..], 2).unwrap(),
        Value::Map(vec![])
    );
    let tables = parse_v2(&bytes, &mut ample()).unwrap();
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&0i32.to_le_bytes()),
            0,
            FieldType {
                kind: Kind::Map,
                array: true
            },
            ArrayEncoding::Dynamic,
            &mut ample()
        ),
        Err(BoundError::Unsupported)
    );
}

#[test]
fn signed_offsets_spans_and_last_slot_are_checked() {
    let bytes = fixture();
    assert_eq!(decode(&bytes, -2, &mut ample()), Err(BoundError::Malformed));
    assert_eq!(decode(&bytes, 99, &mut ample()), Err(BoundError::Malformed));
    for (at, value) in [(68, -1i64), (76, -1), (84, -1), (76, 98), (84, 99)] {
        let mut bad = bytes.clone();
        if at == 68 {
            bad[at..at + 4].copy_from_slice(&(value as i32).to_le_bytes());
        } else {
            bad[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(
            decode(&bad, 0, &mut ample()),
            Err(BoundError::Malformed),
            "at {at}: {value}"
        );
    }
    let mut bad = bytes.clone();
    bad[96..100].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        decode(&bad, 0, &mut Budget::new(0, 100, 100, 0)),
        Err(BoundError::Malformed)
    );
    let mut short = bytes.clone();
    short[24..28].copy_from_slice(&63i32.to_le_bytes());
    assert_eq!(decode(&short, 0, &mut ample()), Err(BoundError::Malformed));
}

#[test]
fn strict_references_and_unknown_high_bits() {
    for (raw, expected) in [
        (2u64, BoundError::Malformed),
        (0xffff_fffe, BoundError::Malformed),
        (1u64 << 32, BoundError::Unsupported),
        (u64::MAX, BoundError::Unsupported),
        (0x1_ffff_ffff, BoundError::Unsupported),
    ] {
        let mut bytes = fixture();
        bytes[124..132].copy_from_slice(&raw.to_le_bytes());
        assert_eq!(decode(&bytes, 0, &mut ample()), Err(expected), "{raw:x}");
    }
}

#[test]
fn budget_is_exact_and_cumulative() {
    let bytes = fixture();
    let memory = 2 * size_of::<(u64, Option<usize>)>();
    let elements = 3;
    let operations = memory + 11;
    let mut exact = Budget::new(memory, elements, operations, 0);
    assert!(decode(&bytes, 0, &mut exact).is_ok());
    assert_eq!(decode(&bytes, 0, &mut exact), Err(BoundError::Limit));
    for mut budget in [
        Budget::new(memory - 1, elements, operations, 0),
        Budget::new(memory, elements - 1, operations, 0),
        Budget::new(memory, elements, operations - 1, 0),
    ] {
        assert_eq!(decode(&bytes, 0, &mut budget), Err(BoundError::Limit));
    }
    let mut twice = Budget::new(memory * 2, elements * 2, operations * 2, 0);
    assert!(decode(&bytes, 0, &mut twice).is_ok());
    assert!(decode(&bytes, 0, &mut twice).is_ok());
    assert_eq!(decode(&bytes, 0, &mut twice), Err(BoundError::Limit));
}
