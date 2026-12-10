use super::*;
use crate::Object;

#[test]
fn value_clone_cost_exact_and_repeated() {
    let value = Value::Array(vec![
        Value::Object(Object::new(7, vec![(1, Value::String("é💙".into()))])),
        Value::Floats(vec![1.0, 2.0]),
        Value::Bytes(vec![1, 2, 3]),
        Value::Map(vec![(2, Some(3))]),
        Value::Instance(9),
    ]);
    let memory = 5 * size_of::<Value>()
        + size_of::<(u32, Value)>()
        + 6
        + 2 * size_of::<f32>()
        + 3
        + size_of::<(u64, Option<usize>)>();
    let elements = 7 + 5 + 1 + 6 + 2 + 3 + 1;
    let operations = 7 + memory;
    let mut exact = Budget::new(memory, elements, operations, 3);
    assert_eq!(charge_value(&value, &mut exact), Ok(()));
    assert_eq!(charge_value(&value, &mut exact), Err(BoundError::Limit));
    for (m, e, o) in [
        (memory - 1, elements, operations),
        (memory, elements - 1, operations),
        (memory, elements, operations - 1),
    ] {
        assert_eq!(
            charge_value(&value, &mut Budget::new(m, e, o, 3)),
            Err(BoundError::Limit)
        );
    }
    let mut twice = Budget::new(memory * 2, elements * 2, operations * 2, 3);
    assert_eq!(charge_value(&value, &mut twice), Ok(()));
    assert_eq!(charge_value(&value, &mut twice), Ok(()));
    assert_eq!(charge_value(&value, &mut twice), Err(BoundError::Limit));
}

#[test]
fn value_failures_keep_prior_charges_and_bound_depth() {
    let malformed = Value::Object(Object {
        class: 0,
        fields: vec![],
        stored: 1,
    });
    let mut budget = Budget::new(0, 2, 2, 1);
    assert_eq!(
        charge_value(&malformed, &mut budget),
        Err(BoundError::Malformed)
    );
    assert_eq!(
        charge_value(&malformed, &mut budget),
        Err(BoundError::Malformed)
    );
    assert_eq!(
        charge_value(&Value::Null, &mut budget),
        Err(BoundError::Limit)
    );
    let nested = Value::Array(vec![Value::Null]);
    let mut budget = Budget::new(size_of::<Value>(), 3, size_of::<Value>() + 2, 1);
    assert_eq!(charge_value(&nested, &mut budget), Err(BoundError::Limit));
    assert_eq!(charge_value(&nested, &mut budget), Err(BoundError::Limit));
    let mut deep = Value::Null;
    for _ in 0..VALUE_MAX_DEPTH {
        deep = Value::Array(vec![deep]);
    }
    assert_eq!(
        charge_value(
            &deep,
            &mut Budget::new(usize::MAX, usize::MAX, usize::MAX, usize::MAX)
        ),
        Err(BoundError::Limit)
    );
    assert_eq!(
        charge_buffer::<u64>(
            usize::MAX,
            &mut Budget::new(usize::MAX, usize::MAX, usize::MAX, 0)
        ),
        Err(BoundError::Limit)
    );
    assert_eq!(
        charge_buffer::<u8>(
            isize::MAX as usize + 1,
            &mut Budget::new(usize::MAX, usize::MAX, usize::MAX, 0)
        ),
        Err(BoundError::Limit)
    );
}

fn put(bytes: &mut [u8], at: usize, value: i32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn allowance() -> Budget {
    Budget::new(1024, 100, 100, 4)
}

fn v2_fields() -> Vec<u8> {
    let mut bytes = vec![0; 120];
    put(&mut bytes, 0, 2);
    put(&mut bytes, 4, 36);
    put(&mut bytes, 16, 1);
    put(&mut bytes, 20, 68);
    put(&mut bytes, 32, 92);
    put(&mut bytes, 36, 123);
    put(&mut bytes, 48, 16);
    put(&mut bytes, 52, 456);
    put(&mut bytes, 64, 12);
    put(&mut bytes, 68, 2);
    put(&mut bytes, 72, 76);
    put(&mut bytes, 76, 10);
    put(&mut bytes, 80, 4);
    put(&mut bytes, 84, 20);
    put(&mut bytes, 88, 0);
    put(&mut bytes, 92, 0);
    put(&mut bytes, 96, 42);
    put(&mut bytes, 100, 4);
    put(&mut bytes, 104, 99);
    put(&mut bytes, 108, 0);
    put(&mut bytes, 112, 43);
    put(&mut bytes, 116, 0);
    bytes
}

#[test]
fn stored_values_use_dynamic_offsets_and_strict_references() {
    let mut bytes = v2_fields();
    bytes.resize(200, 0);
    put(&mut bytes, 24, 64);
    put(&mut bytes, 28, 120);
    // array header at dynamic offset 0, elements at offset 16
    put(&mut bytes, 120, 2);
    bytes[128..136].copy_from_slice(&16i64.to_le_bytes());
    put(&mut bytes, 136, 0);
    put(&mut bytes, 144, -1);
    let mut budget = Budget::new(4096, 4096, 4096, 8);
    let tables = parse_v2(&bytes, &mut budget).unwrap();
    let offset = 0i32.to_le_bytes();
    let array = FieldType {
        kind: Kind::Embed,
        array: true,
    };
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&offset),
            0,
            array,
            ArrayEncoding::Dynamic,
            &mut budget
        ),
        Ok(Value::Array(vec![Value::Instance(0), Value::Null]))
    );
    let ty = FieldType {
        kind: Kind::Embed,
        array: false,
    };
    for index in [-2i32, 2] {
        assert_eq!(
            tables.stored_value(
                &mut Cursor::new(&index.to_le_bytes()),
                0,
                ty,
                ArrayEncoding::Dynamic,
                &mut budget
            ),
            Err(BoundError::Malformed)
        );
    }
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&offset),
            0,
            array,
            ArrayEncoding::Dynamic,
            &mut Budget::new(0, 100, 100, 8)
        ),
        Err(BoundError::Limit)
    );
}

#[test]
fn array_encoding_and_wire_spans_are_checked_before_allocation() {
    let ty = FieldType {
        kind: Kind::Embed,
        array: true,
    };
    let mut bytes = v2_fields();
    bytes.resize(152, 0);
    put(&mut bytes, 24, 32);
    put(&mut bytes, 28, 120);
    put(&mut bytes, 120, 2);
    bytes[128..136].copy_from_slice(&24i64.to_le_bytes());
    let mut parse_budget = Budget::new(1000, 1000, 1000, 8);
    let tables = parse_v2(&bytes, &mut parse_budget).unwrap();
    let field = 0i32.to_le_bytes();
    let mut cursor = Cursor::new(&field);
    assert_eq!(cursor.stored_len(), 4);
    assert_eq!(
        tables.stored_value(
            &mut cursor,
            0,
            ty,
            ArrayEncoding::Inline,
            &mut Budget::new(1000, 1000, 1000, 8)
        ),
        Err(BoundError::Unsupported)
    );
    assert_eq!(cursor.position, 0);
    // Only eight of sixteen element bytes fit: malformed takes precedence
    // over an insufficient allocation allowance.
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&field),
            0,
            ty,
            ArrayEncoding::Dynamic,
            &mut Budget::new(0, 1000, 1000, 8)
        ),
        Err(BoundError::Malformed)
    );
    for kind in [Kind::Embed, Kind::String] {
        assert_eq!(
            tables.stored_value(
                &mut Cursor::new(&field),
                0,
                FieldType { kind, array: true },
                ArrayEncoding::Dynamic,
                &mut Budget::new(4096, 4096, 4096, 8)
            ),
            Err(BoundError::Malformed)
        );
    }
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&(-1i32).to_le_bytes()),
            0,
            ty,
            ArrayEncoding::Dynamic,
            &mut Budget::new(0, 100, 100, 8)
        ),
        Ok(Value::Array(vec![]))
    );
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&(-2i32).to_le_bytes()),
            0,
            ty,
            ArrayEncoding::Dynamic,
            &mut Budget::new(1000, 1000, 1000, 8)
        ),
        Err(BoundError::Malformed)
    );
    put(&mut bytes, 120, -1);
    let tables = parse_v2(&bytes, &mut parse_budget).unwrap();
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&field),
            0,
            ty,
            ArrayEncoding::Dynamic,
            &mut Budget::new(1000, 1000, 1000, 8)
        ),
        Err(BoundError::Malformed)
    );
    put(&mut bytes, 120, 1);
    bytes[128..136].copy_from_slice(&(-1i64).to_le_bytes());
    let tables = parse_v2(&bytes, &mut parse_budget).unwrap();
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&field),
            0,
            ty,
            ArrayEncoding::Dynamic,
            &mut Budget::new(1000, 1000, 1000, 8)
        ),
        Err(BoundError::Malformed)
    );
}

#[test]
fn stored_string_scalar_and_bad_spans() {
    let mut bytes = v2_fields();
    bytes.resize(160, 0);
    put(&mut bytes, 24, 40);
    put(&mut bytes, 28, 120);
    put(&mut bytes, 120, 3);
    bytes[128..136].copy_from_slice(&16i64.to_le_bytes());
    bytes[136..139].copy_from_slice(b"abc");
    let mut budget = Budget::new(4096, 4096, 4096, 8);
    let tables = parse_v2(&bytes, &mut budget).unwrap();
    let offset = 0i32.to_le_bytes();
    let string = FieldType {
        kind: Kind::String,
        array: false,
    };
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&offset),
            0,
            string,
            ArrayEncoding::Dynamic,
            &mut budget
        ),
        Ok(Value::String("abc".into()))
    );
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&offset),
            0,
            string,
            ArrayEncoding::Dynamic,
            &mut Budget::new(0, 100, 100, 8)
        ),
        Err(BoundError::Limit)
    );
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&39i32.to_le_bytes()),
            0,
            string,
            ArrayEncoding::Dynamic,
            &mut budget
        ),
        Err(BoundError::Malformed)
    );
    let scalar = FieldType {
        kind: Kind::Int {
            bytes: 2,
            signed: true,
        },
        array: false,
    };
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&[0xff, 0xff]),
            0,
            scalar,
            ArrayEncoding::Dynamic,
            &mut budget
        ),
        Ok(Value::Int(-1))
    );
    assert_eq!(
        tables.stored_value(
            &mut Cursor::new(&[0xff]),
            0,
            scalar,
            ArrayEncoding::Dynamic,
            &mut budget
        ),
        Err(BoundError::Malformed)
    );
}

#[test]
fn lossy_strings_match_legacy_and_require_exact_budget() {
    for input in [
        &b"abc"[..],
        &b"\xc3\xa9!"[..],
        &b"\xffa\xe2\x82"[..],
        &b"\xe2\x28\xa1"[..],
    ] {
        let mut bytes = v2_fields();
        bytes.resize(160, 0);
        put(&mut bytes, 24, 40);
        put(&mut bytes, 28, 120);
        put(&mut bytes, 120, input.len() as i32);
        bytes[128..136].copy_from_slice(&16i64.to_le_bytes());
        bytes[136..136 + input.len()].copy_from_slice(input);
        let tables = parse_v2(&bytes, &mut Budget::new(1000, 1000, 1000, 8)).unwrap();
        let ty = FieldType {
            kind: Kind::String,
            array: false,
        };
        let capacity = input.len() * 3;
        let offset = 0i32.to_le_bytes();
        let mut exact = Budget::new(capacity, capacity + 1, capacity + 6, 0);
        assert_eq!(
            tables.stored_value(
                &mut Cursor::new(&offset),
                0,
                ty,
                ArrayEncoding::Dynamic,
                &mut exact
            ),
            Ok(Value::String(String::from_utf8_lossy(input).into_owned()))
        );
        for mut budget in [
            Budget::new(capacity - 1, capacity + 1, capacity + 6, 0),
            Budget::new(capacity, capacity, capacity + 6, 0),
            Budget::new(capacity, capacity + 1, capacity + 5, 0),
        ] {
            assert_eq!(
                tables.stored_value(
                    &mut Cursor::new(&offset),
                    0,
                    ty,
                    ArrayEncoding::Dynamic,
                    &mut budget
                ),
                Err(BoundError::Limit)
            );
        }
    }
}

#[test]
fn stored_string_is_read_inside_instance_field_span() {
    let mut bytes = v2_fields();
    bytes.resize(160, 0);
    put(&mut bytes, 24, 40);
    put(&mut bytes, 28, 120);
    put(&mut bytes, 96, 0);
    put(&mut bytes, 120, 3);
    bytes[128..136].copy_from_slice(&16i64.to_le_bytes());
    bytes[136..139].copy_from_slice(b"abc");
    let mut budget = Budget::new(4096, 4096, 4096, 8);
    let tables = parse_v2(&bytes, &mut budget).unwrap();
    let mut found = None;
    tables
        .visit_instance(0, &mut budget, |hash, _size, cursor, budget| {
            if hash == 10 {
                found = Some(tables.stored_value(
                    cursor,
                    0,
                    FieldType {
                        kind: Kind::String,
                        array: false,
                    },
                    ArrayEncoding::Dynamic,
                    budget,
                )?);
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(found, Some(Value::String("abc".into())));
}

#[test]
fn visits_known_and_skips_unknown_within_instance() {
    let bytes = v2_fields();
    let mut budget = allowance();
    let tables = parse_v2(&bytes, &mut budget).unwrap();
    let mut seen = Vec::new();
    assert_eq!(
        tables.visit_instance(0, &mut budget, |hash, _size, field, budget| {
            if hash == 10 {
                seen.push(field.read(4, budget)?);
                assert_eq!(field.read(1, budget), Err(BoundError::Malformed));
            }
            Ok(())
        }),
        Ok(123)
    );
    assert_eq!(seen, vec![&bytes[96..100]]);
    assert_eq!(
        tables.visit_instance(1, &mut budget, |_, _, _, _| Ok(())),
        Ok(456)
    );
}

#[test]
fn field_sizes_bags_and_instance_boundaries_are_checked() {
    for (at, value) in [(80, -1), (100, -1), (100, 5), (92, -2), (92, 1), (48, -1)] {
        let mut bytes = v2_fields();
        put(&mut bytes, at, value);
        let mut budget = allowance();
        let result = parse_v2(&bytes, &mut budget)
            .and_then(|tables| tables.visit_instance(0, &mut budget, |_, _, _, _| Ok(())));
        assert_eq!(result, Err(BoundError::Malformed), "at {at}, value {value}");
    }
    let mut bytes = v2_fields();
    put(&mut bytes, 92, -1);
    let mut budget = allowance();
    let tables = parse_v2(&bytes, &mut budget).unwrap();
    assert_eq!(
        tables.visit_instance(0, &mut budget, |_, _, _, _| panic!("empty bag")),
        Ok(123)
    );
    assert_eq!(
        tables.visit_instance(2, &mut budget, |_, _, _, _| Ok(())),
        Err(BoundError::Malformed)
    );
}

#[test]
fn repeated_bag_visits_and_reads_cost_budget() {
    let mut bytes = v2_fields();
    put(&mut bytes, 64, 16);
    bytes.resize(124, 0);
    put(&mut bytes, 116, 4);
    put(&mut bytes, 120, 100);
    let mut budget = allowance();
    let tables = parse_v2(&bytes, &mut budget).unwrap();
    let mut exact = Budget::new(0, 9, 21, 1);
    for index in 0..2 {
        assert!(
            tables
                .visit_instance(index, &mut exact, |_, _size, field, budget| {
                    field.read(4, budget)?;
                    Ok(())
                })
                .is_ok()
        );
    }
    assert_eq!(
        tables.visit_instance(0, &mut exact, |_, _, _, _| Ok(())),
        Err(BoundError::Limit)
    );
    assert_eq!(
        tables.visit_instance(0, &mut Budget::new(0, 100, 1, 1), |_, _, _, _| Ok(())),
        Err(BoundError::Limit)
    );
}

#[test]
fn cursor_bounds_nested_fields_and_instances() {
    let bytes = [1, 2, 3, 4];
    let mut cursor = Cursor::new(&bytes);
    let mut budget = Budget::new(0, 0, 10, 2);
    cursor
        .subspan(2, &mut budget, |instance, budget| {
            instance.subspan(1, budget, |field, budget| {
                assert_eq!(field.read(1, budget), Ok(&bytes[..1]));
                assert_eq!(field.read(1, budget), Err(BoundError::Malformed));
                Ok(())
            })?;
            assert_eq!(instance.read(1, budget), Ok(&bytes[1..2]));
            assert_eq!(instance.read(1, budget), Err(BoundError::Malformed));
            Ok(())
        })
        .unwrap();
    assert_eq!(cursor.read(2, &mut budget), Ok(&bytes[2..]));
    assert_eq!(cursor.read(0, &mut budget), Ok(&bytes[4..]));
}

#[test]
fn cursor_failures_are_atomic_and_overflow_checked() {
    let bytes = [1, 2];
    let mut cursor = Cursor::new(&bytes);
    let mut budget = Budget::new(0, 0, 1, 1);
    assert_eq!(
        cursor.read(usize::MAX, &mut budget),
        Err(BoundError::Malformed)
    );
    assert_eq!(
        cursor.subspan(3, &mut budget, |_, _| Ok(())),
        Err(BoundError::Malformed)
    );
    assert_eq!(cursor.read(1, &mut budget), Ok(&bytes[..1]));
    assert_eq!(cursor.read(1, &mut budget), Err(BoundError::Limit));
    assert_eq!(cursor.position, 1);
    let mut budget = Budget::new(0, 0, 1, 1);
    assert_eq!(
        cursor.read(usize::MAX, &mut budget),
        Err(BoundError::Malformed)
    );
    assert_eq!(cursor.read(1, &mut budget), Ok(&bytes[1..]));
}

#[test]
fn cursor_reprocessing_and_depth_are_charged() {
    let bytes = [1, 2];
    let mut cursor = Cursor::new(&bytes);
    let mut budget = Budget::new(0, 0, 4, 1);
    for _ in 0..2 {
        assert_eq!(
            cursor.subspan(1, &mut budget, |child, budget| {
                assert_eq!(child.read(1, budget), Ok(&bytes[..1]));
                Err::<(), _>(BoundError::Malformed)
            }),
            Err(BoundError::Malformed)
        );
        assert_eq!(cursor.position, 0);
    }
    assert_eq!(cursor.read(1, &mut budget), Err(BoundError::Limit));
    let mut budget = Budget::new(0, 0, 2, 1);
    assert_eq!(
        cursor.subspan(1, &mut budget, |child, budget| {
            child.subspan(1, budget, |_, _| Ok(()))
        }),
        Err(BoundError::Limit)
    );
    assert_eq!(cursor.position, 0);
    assert_eq!(cursor.read(1, &mut budget), Ok(&bytes[..1]));
}

#[test]
fn v2_empty_headers_and_v1_rejection() {
    let bytes = [0; 36];
    assert_eq!(
        parse_v2(&bytes, &mut allowance()).expect("empty").data,
        0..36
    );
    assert_eq!(
        parse_v2(&bytes[..35], &mut allowance()),
        Err(BoundError::Malformed)
    );
    let mut empty_dynamic = bytes;
    put(&mut empty_dynamic, 28, -1);
    assert_eq!(
        parse_v2(&empty_dynamic, &mut allowance()).unwrap().dynamic,
        0..0
    );
    for magic in [b"DUTS", b"STUD"] {
        let mut v1 = bytes;
        v1[..4].copy_from_slice(magic);
        assert_eq!(parse_v2(&v1, &mut allowance()), Err(BoundError::Malformed));
    }
}

#[test]
fn v2_checks_tables_buffers_and_instance_extents() {
    let mut bytes = [0; 80];
    put(&mut bytes, 0, 1);
    put(&mut bytes, 4, 36);
    put(&mut bytes, 32, 76);
    put(&mut bytes, 48, 4);
    assert!(parse_v2(&bytes, &mut allowance()).is_ok());
    put(&mut bytes, 48, 5);
    assert_eq!(
        parse_v2(&bytes, &mut allowance()),
        Err(BoundError::Malformed)
    );
    put(&mut bytes, 48, -1);
    assert_eq!(
        parse_v2(&bytes, &mut allowance()),
        Err(BoundError::Malformed)
    );
    put(&mut bytes, 48, 0);
    put(&mut bytes, 4, i32::MAX);
    assert_eq!(
        parse_v2(&bytes, &mut allowance()),
        Err(BoundError::Malformed)
    );
    put(&mut bytes, 4, 36);
    put(&mut bytes, 24, 2);
    put(&mut bytes, 28, 79);
    assert_eq!(
        parse_v2(&bytes, &mut allowance()),
        Err(BoundError::Malformed)
    );
    put(&mut bytes, 24, -1);
    assert_eq!(
        parse_v2(&bytes, &mut allowance()),
        Err(BoundError::Malformed)
    );
    put(&mut bytes, 24, 0);
    put(&mut bytes, 32, 81);
    assert_eq!(
        parse_v2(&bytes, &mut allowance()),
        Err(BoundError::Malformed)
    );
}

#[test]
fn v2_nested_overlaps_and_reused_budget() {
    let mut bytes = [0; 68];
    put(&mut bytes, 16, 2);
    put(&mut bytes, 20, 36);
    put(&mut bytes, 36, 1);
    put(&mut bytes, 40, 52);
    put(&mut bytes, 44, 1);
    put(&mut bytes, 48, 52);
    let mut exact = Budget::new(0, 4, 5, 0);
    assert!(parse_v2(&bytes, &mut exact).is_ok());
    assert_eq!(parse_v2(&bytes, &mut exact), Err(BoundError::Limit));
    assert_eq!(
        parse_v2(&bytes, &mut Budget::new(0, 3, 5, 0)),
        Err(BoundError::Limit)
    );
    put(&mut bytes, 40, 65);
    assert_eq!(
        parse_v2(&bytes, &mut allowance()),
        Err(BoundError::Malformed)
    );
    put(&mut bytes, 40, 52);
    put(&mut bytes, 36, -1);
    assert_eq!(
        parse_v2(&bytes, &mut allowance()),
        Err(BoundError::Malformed)
    );
    put(&mut bytes, 36, i32::MAX);
    assert_eq!(
        parse_v2(&bytes, &mut allowance()),
        Err(BoundError::Malformed)
    );
}

#[test]
fn exact_limits_and_one_over_are_atomic() {
    let mut budget = Budget::new(10, 3, 2, 1);
    assert_eq!(budget.charge(11, 0, 0), Err(BoundError::Limit));
    assert_eq!(budget.charge(0, 4, 0), Err(BoundError::Limit));
    assert_eq!(budget.charge(0, 0, 3), Err(BoundError::Limit));
    assert_eq!(budget.charge(10, 3, 2), Ok(()));
    assert_eq!(budget.charge(1, 0, 0), Err(BoundError::Limit));
    assert_eq!(budget.charge(0, 1, 0), Err(BoundError::Limit));
    assert_eq!(budget.charge(0, 0, 1), Err(BoundError::Limit));
    assert_eq!(budget.charge(0, 0, 0), Ok(()));
}

#[test]
fn repeated_region_is_charged_each_time() {
    let mut budget = Budget::new(8, 2, 2, 0);
    let region = span(1, 4, 1, 5).expect("valid span");
    for _ in 0..2 {
        assert_eq!(budget.charge(region.len(), 1, 1), Ok(()));
    }
    assert_eq!(budget.charge(region.len(), 1, 1), Err(BoundError::Limit));
}

#[test]
fn failed_charge_never_recovers_spent_budget() {
    let mut budget = Budget::new(3, 2, 1, 0);
    assert_eq!(budget.charge(2, 1, 1), Ok(()));
    assert_eq!(budget.charge(2, 0, 0), Err(BoundError::Limit));
    assert_eq!(budget.charge(1, 1, 0), Ok(()));
    assert_eq!(budget.charge(1, 0, 0), Err(BoundError::Limit));
}

#[test]
fn depth_is_bounded_and_restored_on_error() {
    let mut budget = Budget::new(0, 0, 0, 2);
    assert_eq!(
        budget.nested(|b| b.nested(|b| b.nested(|_| Ok(())))),
        Err(BoundError::Limit)
    );
    assert_eq!(budget.nested(|b| b.nested(|_| Ok(()))), Ok(()));
    assert_eq!(
        budget.nested::<()>(|_| Err(BoundError::Malformed)),
        Err(BoundError::Malformed)
    );
    assert_eq!(budget.nested(|_| Ok(())), Ok(()));
    assert_eq!(
        Budget::new(0, 0, 0, 0).nested(|_| Ok(())),
        Err(BoundError::Limit)
    );
}

#[test]
fn checked_conversions_and_spans() {
    assert_eq!(nonnegative(-1), Err(BoundError::Malformed));
    assert_eq!(nonnegative(0), Ok(0));
    assert_eq!(
        nonnegative(i64::MAX),
        usize::try_from(i64::MAX).map_err(|_| BoundError::Malformed)
    );
    assert_eq!(span(2, 2, 3, 8), Ok(2..8));
    assert_eq!(span(8, 0, 1, 8), Ok(8..8));
    assert_eq!(span(9, 0, 1, 8), Err(BoundError::Malformed));
    assert_eq!(span(2, 2, 3, 7), Err(BoundError::Malformed));
    assert_eq!(
        span(0, usize::MAX, 2, usize::MAX),
        Err(BoundError::Malformed)
    );
    assert_eq!(
        span(usize::MAX, 1, 1, usize::MAX),
        Err(BoundError::Malformed)
    );
}
