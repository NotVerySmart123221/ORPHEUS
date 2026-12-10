use super::*;

fn put(bytes: &mut [u8], at: usize, value: i32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn allowance() -> Budget {
    Budget::new(1024, 100, 100, 4)
}

#[test]
fn guid_wire_matches_legacy_and_enforces_limits() {
    const SCALAR: u32 = 0x939a_bb2c;
    const ARRAY: u32 = 0xaa8e_1bb0;
    fn encode(value: u64, hash: u32, checksum: u64) -> u64 {
        if value == 0 {
            return 0;
        }
        let mut bytes = value.to_le_bytes();
        for (a, b) in [(0, 3), (7, 1), (2, 6), (4, 5)] {
            bytes.swap(a, b);
        }
        u64::from_le_bytes(bytes) ^ (u64::from(hash) * 0x1_0000_0001) ^ checksum
    }
    for variant in 0..2 {
        let mut bytes = vec![0; 192];
        put(&mut bytes, 0, 2);
        put(&mut bytes, 4, 36);
        put(&mut bytes, 16, 2);
        put(&mut bytes, 20, 68);
        put(&mut bytes, 24, 48);
        put(&mut bytes, 28, 144);
        put(&mut bytes, 32, 108 + variant * 4);
        put(&mut bytes, 36, 0x8880_fcb0u32 as i32);
        put(&mut bytes, 48, 12);
        put(&mut bytes, 52, 0x6410_0592);
        put(&mut bytes, 64, 8);
        put(&mut bytes, 68, 1);
        put(&mut bytes, 72, 84);
        put(&mut bytes, 76, 1);
        put(&mut bytes, 80, 92);
        put(&mut bytes, 84, SCALAR as i32);
        put(&mut bytes, 88, 8);
        put(&mut bytes, 92, ARRAY as i32);
        put(&mut bytes, 96, 4);
        let data = (108 + variant * 4) as usize;
        put(&mut bytes, data, 0);
        put(&mut bytes, data + 12, 1);
        put(&mut bytes, data + 16, 0);
        put(&mut bytes, 144, 2);
        bytes[152..160].copy_from_slice(&16i64.to_le_bytes());
        bytes[160..168].copy_from_slice(&0xdead_beef_u64.to_le_bytes());
        bytes[176..184].copy_from_slice(&0x1234_u64.to_le_bytes());
        let checksum = crc64(&bytes[..36]);
        let value = 0x1234_5678_9abc_def0;
        bytes[data + 4..data + 12].copy_from_slice(&encode(value, SCALAR, checksum).to_le_bytes());
        bytes[168..176].copy_from_slice(&encode(value, ARRAY, checksum).to_le_bytes());
        let legacy = crate::read::read(&bytes).unwrap();
        let tables = parse_v2(&bytes, &mut allowance()).unwrap();
        let mut budget = Budget::new(4096, 4096, 4096, 8);
        for (index, array) in [(0, false), (1, true)] {
            let mut result = None;
            tables
                .visit_instance(index, &mut budget, |hash, _size, cursor, budget| {
                    result = Some(tables.stored_value(
                        cursor,
                        hash,
                        FieldType {
                            kind: Kind::Guid,
                            array,
                        },
                        ArrayEncoding::Dynamic,
                        budget,
                    )?);
                    Ok(())
                })
                .unwrap();
            let hash = if array { ARRAY } else { SCALAR };
            assert_eq!(
                result.as_ref(),
                legacy.instances[index]
                    .as_ref()
                    .unwrap()
                    .fields
                    .iter()
                    .find(|(h, _)| *h == hash)
                    .map(|(_, v)| v)
            );
            assert_eq!(
                result,
                Some(if array {
                    Value::Array(vec![Value::Guid(value), Value::Guid(0)])
                } else {
                    Value::Guid(value)
                })
            );
        }
        let ty = FieldType {
            kind: Kind::Guid,
            array: true,
        };
        let offset = 0i32.to_le_bytes();
        assert_eq!(
            tables.stored_value(
                &mut Cursor::new(&[0; 8]),
                SCALAR,
                FieldType {
                    kind: Kind::Guid,
                    array: false
                },
                ArrayEncoding::Dynamic,
                &mut allowance()
            ),
            Ok(Value::Guid(0))
        );
        assert_eq!(
            tables.stored_value(
                &mut Cursor::new(&(-1i32).to_le_bytes()),
                ARRAY,
                ty,
                ArrayEncoding::Dynamic,
                &mut allowance()
            ),
            Ok(Value::Array(vec![]))
        );
        assert_eq!(
            tables.stored_value(
                &mut Cursor::new(&offset),
                ARRAY,
                ty,
                ArrayEncoding::Dynamic,
                &mut Budget::new(0, 100, 100, 8)
            ),
            Err(BoundError::Limit)
        );
        let mut exact = Budget::new(2 * size_of::<Value>(), 5, 2 * size_of::<Value>() + 11, 1);
        assert!(
            tables
                .stored_value(
                    &mut Cursor::new(&offset),
                    ARRAY,
                    ty,
                    ArrayEncoding::Dynamic,
                    &mut exact
                )
                .is_ok()
        );
        assert_eq!(
            tables.stored_value(
                &mut Cursor::new(&offset),
                ARRAY,
                ty,
                ArrayEncoding::Dynamic,
                &mut exact
            ),
            Err(BoundError::Limit)
        );
        assert_eq!(
            tables.stored_value(
                &mut Cursor::new(&[0; 7]),
                SCALAR,
                FieldType {
                    kind: Kind::Guid,
                    array: false
                },
                ArrayEncoding::Dynamic,
                &mut allowance()
            ),
            Err(BoundError::Malformed)
        );
        bytes[152..160].copy_from_slice(&17i64.to_le_bytes());
        let truncated = parse_v2(&bytes, &mut allowance()).unwrap();
        assert_eq!(
            truncated.stored_value(
                &mut Cursor::new(&offset),
                ARRAY,
                ty,
                ArrayEncoding::Dynamic,
                &mut Budget::new(0, 100, 100, 8)
            ),
            Err(BoundError::Malformed)
        );
    }
}
