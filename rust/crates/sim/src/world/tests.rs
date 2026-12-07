use super::*;
use crate::bits::BitReader;

fn hex(encoded: &str) -> Vec<u8> {
    encoded
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn movement_writes_body_pitch_independently_of_aim() {
    let case: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/escort-assembly-seat-pose-v1.json"
    ))
    .unwrap();
    let input = &case["input"]["movement"];
    let expected = &case["expected"];
    let movement = Movement {
        position: std::array::from_fn(|i| input["position"][i].as_f64().unwrap()),
        yaw: input["yaw"].as_i64().unwrap() as i32,
        body_pitch: input["body_pitch"].as_i64().unwrap() as i32,
        pitch: input["aim_pitch"].as_i64().unwrap() as i32,
        ..Movement::default()
    };
    let mut out = BitWriter::new();
    write_movement(&mut out, &movement, None, None, None).unwrap();
    assert_eq!(
        out.bit_len() as u64,
        expected["movement_bits"].as_u64().unwrap()
    );
    assert_eq!(
        out.as_bytes(),
        hex(expected["movement_bytes"].as_str().unwrap())
    );
}

fn entity(entity: u32, operation: Operation) -> EntityUpdate {
    EntityUpdate {
        entity,
        operation: Some(operation),
        ..EntityUpdate::default()
    }
}

fn component<const N: usize>(index: u8, fields: [Option<ComponentValue>; N]) -> Component {
    Component {
        index,
        fields: fields.into(),
    }
}

fn moving() -> Movement {
    Movement {
        position: [1.5, -2.25, 3.0],
        yaw: 33067,
        body_pitch: 0,
        pitch: -32769,
        velocity: [0.5, 2.0, -1.25],
        flags: 0x8010_0405,
        throttles: [-128, 73],
        input_frame: Some(4997),
        input_throttles: [5, 6],
        air_ticks: 9,
        gravity: 1.75,
        frame: Some(4997),
        crouch_frame: Some(4996),
        spring: [-130, -3000],
        spring_speed: 1.625,
        fall: -3.5,
    }
}

#[test]
fn controller_emote_fields_match_the_reference_cosmetics_update() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/wheel-emote-presentation-v1.json"
    ))
    .unwrap();
    let mut slots = [None, None, None, None, None, None, None, None, None];
    for (field, guid) in slots[5..].iter_mut().zip(
        fixture["input"]["emote_slots"]
            .as_array()
            .unwrap()
            .iter()
            .chain(std::iter::once(&serde_json::Value::String("0x0".into()))),
    ) {
        *field = Some(ComponentValue::Id(
            orpheus_core::parse_guid(guid.as_str().unwrap()).unwrap(),
        ));
    }
    let mut writer = BitWriter::new();
    write_components(&mut writer, 0, &[component(EQUIPPED_COSMETICS, slots)]).unwrap();
    assert_eq!(
        writer.into_bytes(),
        hex(fixture["expected"]["controller_cosmetics_update_hex"]
            .as_str()
            .unwrap())
    );
}

#[test]
fn placeable_create_and_pose_match_python() {
    // The fixtures in tests/test_game_world.py, emitted by Python world.py.
    let item = entity(0x8000_0088, Operation::Placeable(0x88));
    assert_eq!(
        frame(1234, 1234, &[], &[], &[&item]).unwrap(),
        hex("a509509a005000884b5301220200000000")
    );
    let pose = movement_record(
        &Movement {
            position: [54.56507, 1.0, 42.14788],
            yaw: -31000,
            ..Movement::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(pose.bit_len(), 148);
    assert_eq!(
        pose.as_bytes(),
        hex("94000024ba2139a40d9000040079890a000000")
    );
}

#[test]
fn movement_timing_sentinels_and_signed_fields_match_python() {
    let record = movement_record(&moving(), Some(5000)).unwrap();
    assert_eq!(record.bit_len(), 476);
    assert_eq!(
        record.as_bytes(),
        hex(concat!(
            "dce1820421027ae4ff5f139000070044380100107052ae04920006000970ff9f",
            "000c00134000200110001260ff1f80fa7d021a0024127d0500000306",
        ))
    );
    let never_moved = Movement {
        position: [1.0, 2.0, 3.0],
        input_frame: Some(NO_INPUT),
        input_throttles: [0, 127],
        ..Movement::default()
    };
    let old = Movement {
        frame: Some(3976),
        gravity: 0.5 / POSITION_UNITS, // Ties round to zero, as Python round() does.
        ..never_moved
    };
    let record = movement_record(&old, Some(5000)).unwrap();
    assert_eq!(record.bit_len(), 174);
    assert_eq!(
        record.as_bytes(),
        hex("ae800010000000c13f24000140022000240003000000")
    );

    let mut record = BitWriter::new();
    write_movement(&mut record, &never_moved, Some(0), Some(CREATE_BASE), None).unwrap();
    assert_eq!(record.bit_len(), 116);
    assert_eq!(record.as_bytes(), hex("00000940009000080009c000000000"));
    assert!(matches!(
        movement_record(&never_moved, None),
        Err(WorldError::InputFrameNeedsRecordFrame)
    ));
    assert!(matches!(
        movement_record(&old, Some(3975)),
        Err(WorldError::FutureMovement {
            frame: 3976,
            tick: 3975
        })
    ));
}

#[test]
fn observer_movement_uses_the_room_clock_without_retiming_owner_corrections() {
    #[derive(serde::Deserialize)]
    struct Case {
        command_frame: u32,
        input_frame: Option<u32>,
        crouch_frame: Option<u32>,
        sample_tick: u32,
        packet_tick: u32,
        observed_input_frame: Option<u32>,
        observed_crouch_frame: Option<u32>,
    }
    #[derive(serde::Deserialize)]
    struct Contract {
        cases: Vec<Case>,
    }
    let contract: Contract = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/observer-movement-clock-v1.json"
    ))
    .unwrap();
    for case in contract.cases {
        let owner_pose = Movement {
            frame: Some(case.command_frame),
            input_frame: case.input_frame,
            crouch_frame: case.crouch_frame,
            ..moving()
        };
        let observer_pose = owner_pose.for_observer(case.sample_tick);
        assert_eq!(
            observer_pose,
            Movement {
                frame: None,
                input_frame: case.observed_input_frame,
                crouch_frame: case.observed_crouch_frame,
                ..owner_pose
            },
        );
        let record = movement_record(&observer_pose, Some(case.packet_tick)).unwrap();
        assert_eq!(
            record,
            movement_record(&observer_pose, Some(case.packet_tick + 3)).unwrap(),
        );
        if case.command_frame > case.packet_tick {
            assert!(matches!(
                movement_record(&owner_pose, Some(case.packet_tick)),
                Err(WorldError::FutureMovement { .. })
            ));
        }
    }
}

#[test]
fn sparse_pool_update_distinguishes_depletion_removal_and_omission() {
    let component = pool_component([
        (SHIELDS_POOL * POOLS + 15, [0; 20]),
        (
            ARMOUR_POOL * POOLS + 1,
            pool(2, ARMOUR_POOL as u32, 50.0, 0.0),
        ),
    ]);
    let record = update(0, &[component]).unwrap();
    // The frozen world.update emits fields 17 and 47 in mask order.
    assert_eq!(record.bit_len(), 400);
    assert_eq!(
        record.as_bytes(),
        hex(concat!(
            "01330700000200008000",
            "0200000000004842000000000100000000010001",
            "0000000000000000000000000000000000000000",
        ))
    );
}

#[test]
fn mixed_frame_matches_python_at_every_component_and_channel_boundary() {
    use ComponentValue::*;

    let mut pools = health(125.0, 200.0, 25.0, 50.0);
    pools.fields.extend([
        Some(U32(0xabc)),
        Some(U32(0xdef)),
        Some(Entity(0x8000_0100)),
        Some(U8(1)),
        Some(U8(2)),
    ]);
    let components = vec![
        component(26, [Some(Id(0x80_0000))]),
        component(
            29,
            [
                Some(DbId(0x100, 0x1_2000_0000)),
                Some(Text("Ä#1".into())),
                Some(U32(7)),
                Some(I32(-1)),
                Some(I32(2)),
                Some(I32(-3)),
                Some(I32(4)),
                Some(I16(-1500)),
                Some(I16(21)),
                Some(I8(-2)),
                Some(U8(3)),
            ],
        ),
        component(
            44,
            [Some(Entity(0xa000_0102)), Some(Entity(0x8000_0077)), None],
        ),
        pools,
        component(
            74,
            [
                Some(Id(0x4003_0000_0000_0000)),
                Some(I16(-102)),
                Some(I8(-3)),
                Some(U8(1)),
                None,
                Some(I8(-7)),
                Some(U8(2)),
                Some(U8(3)),
                Some(U8(4)),
            ],
        ),
        component(
            75,
            [
                Some(Id(1)),
                None,
                Some(Id(3)),
                None,
                Some(Id(0)),
                Some(Id(0xdead_beef_0000_0001)),
            ],
        ),
        component(
            114,
            [
                Some(U32Array(vec![1, 2, u32::MAX])),
                Some(Id(0x0240_0000_0000_0001)),
                None,
                Some(U64(0x0011_2233_4455_6677)),
                Some(U64(0)),
                Some(U64(1)),
                Some(U64(2)),
                Some(I32(-77)),
                Some(F32(1.25)),
                Some(F32(-2.5)),
                Some(U32(0xffff)),
                Some(U8(1)),
            ],
        ),
        component(123, [Some(Id(0x02e0_0000_0000_006e))]),
        component(
            90,
            [Some(Leases(vec![LeaseBlock {
                definition: 0x0400_0000_0000_01f1,
                start: 4,
                stop: 7,
                first_id: 0xa000_0001,
                per_frame: 2,
            }]))],
        ),
    ];
    let mut body = Create::new(0x0400_0000_0000_012f, components);
    body.position = [1.5, -2.25, 3.0];
    body.rotation = [0.0, 0.5, 0.0, 1.0];
    body.movement = Some(moving());
    body.skin = SkinTheme {
        guid: 0x0a50_0000_0000_467c,
        golden: true,
    };
    body.movement_parent = Some(0xa000_00e0);

    let mut chunk = BitWriter::new();
    chunk.bits(0b1011, 4).unwrap();
    let mut ch2 = BitWriter::new();
    ch2.bits(0b101, 3).unwrap();
    let create = EntityUpdate {
        chunk: Some(chunk.clone()),
        ch2: Some(ch2),
        ..entity(0xa000_0100, Operation::Create(Box::new(body)))
    };
    let update = entity(
        0x8000_0077,
        Operation::Update(vec![component(44, [None, Some(Entity(0xa000_0001))])]),
    );
    let destroy = entity(0xa000_0110, Operation::Destroy);
    let chunk_only = EntityUpdate {
        entity: 0xa000_0111,
        chunk: Some(chunk),
        ..EntityUpdate::default()
    };
    let empty = EntityUpdate {
        entity: 0xa000_0112,
        ..EntityUpdate::default()
    };
    let payload = frame(
        0x1234_5678,
        0x0004_0001,
        &[(7, EncodedMessage::from_bytes(vec![0, 2, 0xab]))],
        &[EncodedMessage::from_bytes(vec![2, 1, 0xcd])],
        &[&create, &update, &destroy, &chunk_only, &empty],
    )
    .unwrap();
    // Python world.frame on the same synthetic components, inputs and raw channel fragments.
    let expected = hex(concat!(
        "e059d1488c00070000000002ab0201cd060010800a051070bbad90f1259ef88c0000020000ff000040000300000101000000000000fc",
        "00000000000000fe000000fe000000fe000000fe5c9020444087fcff6b0212e000c00a270000229c000008386941835c0924010c0012",
        "e0fe3f0118002680004002200024c0fe3f80e00000a000000000f5fb0434004824fa0a0000062c4103010104801d02ff070201182001",
        "04000000c384233107000000ffffffff02000000fdffffff0400000024fa1500fe032c0103020100a07700008033070100010001001f",
        "03000000000048430000fa420000000000010001020000000000c8410000c84101000000000100010100000000004842000048420200",
        "000000010001bc0a0000ef0d00000001008001024a02ef01c003409afffd01f90203044b01350101010300f101efbeadde7203fb0f00",
        "030000000100000002000000ffffffffc10140027766554433221100000000000000000001000000000000000200000000000000b3ff",
        "ffff0000a03f000020c0ffff0000017b0101c16ee0025a010101000000f1010000000000040400000007000000010000a00270b7d421",
        "2080050102010000a00a2260e92a22e056490404",
    ));
    assert_eq!(payload, expected);
}

#[test]
fn budget_reuses_trimmed_space_and_only_displaces_remote_movement() {
    let reliable = [
        (1, EncodedMessage::from_bytes(vec![0; 720])),
        (2, EncodedMessage::from_bytes(vec![0; 700])),
    ];
    let unreliable = [
        EncodedMessage::from_bytes(vec![0; 300]),
        EncodedMessage::from_bytes(vec![0; 200]),
    ];
    let queued = [entity(0x8000_0077, Operation::Placeable(0x77))];
    let mut chunk = BitWriter::new();
    chunk.raw(&[0; 180]);
    let movements = [
        EntityUpdate {
            entity: 0x8000_0080,
            chunk: Some(chunk.clone()),
            ..EntityUpdate::default()
        },
        EntityUpdate {
            entity: 0x8000_0081,
            chunk: Some(chunk),
            ..EntityUpdate::default()
        },
        EntityUpdate {
            entity: 0xa000_0100,
            movement: Some(moving()),
            ..EntityUpdate::default()
        },
    ];
    let ack = |records: &[&EntityUpdate]| {
        u32::from(records.iter().any(|record| record.entity == 0xa000_0100))
    };
    let result = select_frame(
        FrameCandidates {
            tick: 5000,
            reliable: &reliable,
            unreliable: &unreliable,
            queued: &queued,
            movements: &movements,
            owner_correction: true,
            reliable_only: false,
        },
        ack,
    )
    .unwrap();
    assert_eq!((result.reliable_count, result.unreliable_count), (1, 1));
    assert_eq!(result.entities, [&queued[0], &movements[2]]);
    assert_eq!(
        result.payload,
        frame(5000, 1, &reliable[..1], &unreliable[..1], &result.entities).unwrap()
    );
    assert!(result.payload.len() <= MAX_PAYLOAD);
}

#[test]
fn record_cap_keeps_fifo_and_allows_a_valid_owner_replacement() {
    let queued: Vec<_> = (1..=127)
        .map(|id| EntityUpdate {
            entity: 0x8000_0000 | id,
            ..EntityUpdate::default()
        })
        .collect();
    let movements = [
        EntityUpdate {
            entity: 0x8000_0080,
            ..EntityUpdate::default()
        },
        EntityUpdate {
            entity: 0xa000_0100,
            movement: Some(Movement::default()),
            ..EntityUpdate::default()
        },
    ];
    for count in [126, 127] {
        let result = select_frame(
            FrameCandidates {
                tick: 5000,
                reliable: &[],
                unreliable: &[],
                queued: &queued[..count],
                movements: &movements,
                owner_correction: true,
                reliable_only: false,
            },
            |records| {
                u32::from(
                    records
                        .last()
                        .is_some_and(|record| record.entity == 0xa000_0100),
                )
            },
        )
        .unwrap();
        assert_eq!(result.entities.len(), MAX_ENTITY_RECORDS);
        assert!(
            result.entities[..count]
                .iter()
                .zip(&queued)
                .all(|(&selected, original)| std::ptr::eq(selected, original))
        );
        let has_owner = count == 126;
        assert_eq!(
            result.entities[126].entity,
            if has_owner { 0xa000_0100 } else { 0x8000_007f }
        );
        let mut reader = BitReader::new(&result.payload);
        assert_eq!(reader.var_a().unwrap(), 5000);
        assert!(!reader.bit().unwrap()); // Empty message channel.
        assert_eq!(reader.var_a().unwrap(), u32::from(has_owner));
    }
}

#[test]
fn rejects_over_budget_oldest_records_and_malformed_components() {
    let reliable = [(1, EncodedMessage::from_bytes(vec![0; MAX_PAYLOAD]))];
    let oversized = [entity(
        0x8000_0077,
        Operation::Update(vec![component(
            29,
            [None, Some(ComponentValue::Text("x".repeat(MAX_PAYLOAD)))],
        )]),
    )];
    let candidates = FrameCandidates {
        tick: 5000,
        reliable: &reliable,
        unreliable: &[],
        queued: &oversized,
        movements: &[],
        owner_correction: false,
        reliable_only: false,
    };
    assert!(matches!(
        select_frame(candidates, |_| 0),
        Err(WorldError::ReliableMessageDoesNotFit)
    ));
    let candidates = FrameCandidates {
        tick: 5000,
        reliable: &[],
        unreliable: &[],
        queued: &oversized,
        movements: &[],
        owner_correction: false,
        reliable_only: false,
    };
    assert!(matches!(
        select_frame(candidates, |_| 0),
        Err(WorldError::QueuedDataDoesNotFit)
    ));
    assert!(matches!(
        update(3, &[component(26, [Some(ComponentValue::U32(0))])]),
        Err(WorldError::FieldType {
            component: 26,
            field: 0
        })
    ));
    let oversized = entity(
        0x8000_0077,
        Operation::Update(vec![component(
            29,
            [None, Some(ComponentValue::Text("x".repeat(2048)))],
        )]),
    );
    assert!(matches!(
        frame(0, 0, &[], &[], &[&oversized]),
        Err(WorldError::EntityRecordTooLong)
    ));
}

#[test]
fn bool_ending_reliable_notice_resumes_world_header_at_exact_bit() {
    use crate::game_messages::{encode, read_channel};
    use crate::jam_codec::{Fields, Schemas, Value};

    // Matches the 104319 25005 layout whose trailing Bool (+0x89) caused the
    // captured post-kill misalignment at frame 6906 when byte-padded to bit 224.
    let schemas = Schemas::from_json(
        r#"{
            "8F89E0DF": {
                "25005": [
                    {"type":8,"off":120,"count":0,"array":false},
                    {"type":14,"off":128,"count":0,"array":false,"fields":[
                        {"type":6,"off":0,"count":0,"array":false}
                    ]},
                    {"type":14,"off":132,"count":0,"array":false,"fields":[
                        {"type":6,"off":0,"count":0,"array":false}
                    ]},
                    {"type":2,"off":136,"count":0,"array":false},
                    {"type":0,"off":137,"count":0,"array":false}
                ]
            }
        }"#,
    )
    .unwrap();
    let entity_field = |id: u32| Value::Struct(Fields::from([(0, Value::Unsigned(u64::from(id)))]));
    let elim = encode(
        &schemas,
        25005,
        &Fields::from([
            (0x78, Value::Unsigned(0)),
            (0x80, entity_field(0xa000_0101)),
            (0x84, entity_field(0xc000_1005)),
            (0x88, Value::Unsigned(0)),
            (0x89, Value::Bool(true)),
        ]),
    )
    .unwrap();
    assert_eq!(elim.bit_len(), 153);

    let destroy = entity(0xc000_1005, Operation::Destroy);
    let payload = frame(6906, 6905, &[(0, elim)], &[], &[&destroy]).unwrap();

    let mut reader = BitReader::new(&payload);
    assert_eq!(reader.var_a().unwrap(), 6906);
    let channel = read_channel(&mut reader, &schemas).unwrap();
    assert_eq!(channel.reliable[0].message.fields[&0x89], Value::Bool(true));
    // var_a(6906) = 20 bits + 9 channel header bits aligned to bit 32
    // + 32 seq bits + 153 msg bits = bit 217.
    assert_eq!(reader.position(), 217);
    assert_eq!(reader.var_a().unwrap(), 6905);
    assert_eq!(reader.bits(4).unwrap(), 0);
    assert!(!reader.bit().unwrap());
    assert!(reader.bit().unwrap());
    assert!(!reader.bit().unwrap());
    assert_eq!(reader.bits(7).unwrap(), 1);
    assert_eq!(reader.entity_id().unwrap(), Some(0xc000_1005));
}
