use super::*;

fn obj(class: u32, fields: Vec<(u32, Value)>) -> Option<Object> {
    let stored = fields.len();
    Some(Object {
        class,
        fields,
        stored,
    })
}

fn make_chunked_00c(chunks_in: &[([u8; 4], &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for &(tag, data) in chunks_in {
        // Chunks store reversed 4-byte ASCII tag in header.
        body.extend_from_slice(&[tag[3], tag[2], tag[1], tag[0]]);
        let len = data.len() as i32;
        body.extend_from_slice(&len.to_le_bytes());
        body.extend_from_slice(&len.to_le_bytes());
        body.extend_from_slice(&0xC65Cu16.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(data);
    }
    let mut out = Vec::with_capacity(16 + body.len());
    out.extend_from_slice(&0xF123_456Fu32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&((16 + body.len()) as i32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

#[test]
fn receiver_malformed_containers_degrade_to_no_receiver_never_abort() {
    // The container walk mirrors the proven legacy `model::chunks` policy:
    // real 104319 files carry trailing chunks that overrun the buffer, so a
    // malformed container stops the walk and yields no MSTU (a recorded
    // skip at the attach level) instead of failing the whole derivation.
    let empty = make_chunked_00c(&[]);
    assert!(model_receiver_triangles(&empty).unwrap().is_empty());
    let mut truncated = make_chunked_00c(&[(*b"MSTU", &[0; 16])]);
    truncated.truncate(truncated.len() - 1);
    assert!(model_receiver_triangles(&truncated).unwrap().is_empty());
    let mut bad_tail = make_chunked_00c(&[(*b"TEST", &[0; 4]), (*b"NEXT", &[0; 4])]);
    let second_tag = 16 + 16 + 4 + 12;
    bad_tail[second_tag..second_tag + 2].copy_from_slice(&0u16.to_le_bytes());
    assert!(model_receiver_triangles(&bad_tail).unwrap().is_empty());
    // A present, well-formed MSTU still decodes strictly (covered by the
    // binary capsule test); corruption inside it still errors, not skips.
    let short_mstu = make_chunked_00c(&[(*b"MSTU", &[0; 8])]);
    assert!(model_receiver_triangles(&short_mstu).is_err());
}

#[test]
fn receiver_prism_caps_keep_donor_winding_for_sphere_and_capsule() {
    for (a, b) in [([0.0; 3], [0.0; 3]), ([0.0; 3], [1.0, 2.0, 3.0])] {
        let triangles = prism(a, b, 1.0, 12);
        assert_eq!(triangles.len(), 44);
        assert_eq!(
            triangles[24],
            [triangles[0][0], triangles[0][1], triangles[2][1]]
        );
        assert_eq!(
            triangles[25],
            [triangles[1][2], triangles[2][2], triangles[0][2]]
        );
    }
}

type TestBone = (u32, i16, [f32; 4], [f32; 3], [f32; 3]);

fn make_mskl(bones: &[TestBone]) -> Vec<u8> {
    let count = bones.len();
    let header_len = 96usize;
    let hierarchy_off = header_len;
    let transforms_off = hierarchy_off + count * 6;
    let ids_off = transforms_off + count * 48;
    let total = ids_off + count * 4;
    let mut buf = vec![0u8; total];
    buf[0..8].copy_from_slice(&(hierarchy_off as i64).to_le_bytes());
    buf[32..40].copy_from_slice(&(transforms_off as i64).to_le_bytes());
    buf[48..56].copy_from_slice(&(ids_off as i64).to_le_bytes());
    buf[92..94].copy_from_slice(&(count as u16).to_le_bytes());
    for (i, &(id, parent, rot, scale, trans)) in bones.iter().enumerate() {
        let h = hierarchy_off + 6 * i;
        buf[h + 4..h + 6].copy_from_slice(&parent.to_le_bytes());
        let t = transforms_off + 48 * i;
        let row = [
            rot[0], rot[1], rot[2], rot[3], scale[0], scale[1], scale[2], 0.0, trans[0], trans[1],
            trans[2], 0.0,
        ];
        for (lane, val) in row.into_iter().enumerate() {
            buf[t + 4 * lane..t + 4 * lane + 4].copy_from_slice(&val.to_le_bytes());
        }
        buf[ids_off + 4 * i..ids_off + 4 * i + 4].copy_from_slice(&id.to_le_bytes());
    }
    buf
}

fn mesh_tri_record(a: u32, b: u32, c: u32, own_mask: u16) -> Vec<u8> {
    let mut rec = vec![0u8; 32];
    rec[0..4].copy_from_slice(&a.to_le_bytes());
    rec[4..8].copy_from_slice(&b.to_le_bytes());
    rec[8..12].copy_from_slice(&c.to_le_bytes());
    rec[28..30].copy_from_slice(&own_mask.to_le_bytes());
    rec
}

fn make_entity_asset(model_guid: Option<u64>, receiver_guid: Option<u64>) -> Asset {
    let types = orpheus_stu::Types::get();
    let comp_map_hash = types
        .field_named(STU_ENTITY_DEFINITION, "m_componentMap")
        .expect("m_componentMap")
        .hash;
    let model_field_hash = types
        .field_named(STU_MODEL_COMPONENT, "m_model")
        .expect("m_model")
        .hash;

    let mut instances = Vec::new();
    let mut map_entries = Vec::new();
    instances.push(None); // placeholder for root at 0
    if let Some(m) = model_guid {
        let idx = instances.len();
        instances.push(obj(
            STU_MODEL_COMPONENT,
            vec![(model_field_hash, Value::Guid(m))],
        ));
        map_entries.push((u64::from(STU_MODEL_COMPONENT), Some(idx)));
    }
    if let Some(r) = receiver_guid {
        let idx = instances.len();
        instances.push(obj(
            STU_RAYCAST_RECEIVER_COMPONENT,
            vec![(FIELD_RAYCAST_RECEIVER, Value::Guid(r))],
        ));
        map_entries.push((u64::from(STU_RAYCAST_RECEIVER_COMPONENT), Some(idx)));
    }
    instances[0] = obj(
        STU_ENTITY_DEFINITION,
        vec![(comp_map_hash, Value::Map(map_entries))],
    );
    Asset { instances }
}

fn make_receiver_policy_asset(
    default_flags: u32,
    overrides: &[(Vec<u64>, Option<u32>, Option<u32>)],
) -> Asset {
    let mut instances = Vec::new();
    instances.push(None); // root at 0
    let default_idx = instances.len();
    instances.push(obj(
        STU_RAYCAST_RECEIVER_RESULT,
        vec![(FIELD_RESULT_FLAGS, Value::UInt(u64::from(default_flags)))],
    ));
    let mut ov_refs = Vec::new();
    for (queries, f1, f2) in overrides {
        let mut fields = vec![(
            FIELD_OVERRIDE_QUERIES,
            Value::Array(queries.iter().map(|&g| Value::Guid(g)).collect()),
        )];
        if let Some(flag) = *f1 {
            let idx = instances.len();
            instances.push(obj(
                STU_RAYCAST_RECEIVER_RESULT,
                vec![(FIELD_RESULT_FLAGS, Value::UInt(u64::from(flag)))],
            ));
            fields.push((FIELD_OVERRIDE_8EB25F67, Value::Instance(idx)));
        }
        if let Some(flag) = *f2 {
            let idx = instances.len();
            instances.push(obj(
                STU_RAYCAST_RECEIVER_RESULT,
                vec![(FIELD_RESULT_FLAGS, Value::UInt(u64::from(flag)))],
            ));
            fields.push((FIELD_OVERRIDE_C258455A, Value::Instance(idx)));
        }
        let ov_idx = instances.len();
        instances.push(obj(STU_RAYCAST_RECEIVER_OVERRIDE, fields));
        ov_refs.push(Value::Instance(ov_idx));
    }
    instances[0] = obj(
        STU_RAYCAST_RECEIVER,
        vec![
            (FIELD_RECEIVER_DEFAULTS, Value::Instance(default_idx)),
            (FIELD_RECEIVER_OVERRIDES, Value::Array(ov_refs)),
        ],
    );
    Asset { instances }
}

#[test]
fn reference_bone_hierarchy_composes_parent_and_child_and_rejects_corrupt_mskl() {
    // Parent rotates +90deg around Y and translates (+10, 0, 0);
    // child translates (+2, 1, 0) in parent space and scales by 2.
    let s = std::f32::consts::FRAC_1_SQRT_2;
    let mskl = make_mskl(&[
        (
            0x100,
            -1,
            [0.0, s, 0.0, s],
            [1.0, 1.0, 1.0],
            [10.0, 0.0, 0.0],
        ),
        (
            0x200,
            0,
            [0.0, 0.0, 0.0, 1.0],
            [2.0, 2.0, 2.0],
            [2.0, 1.0, 0.0],
        ),
    ]);
    let mats = parse_reference_bone_matrices(&mskl).unwrap();
    // Local point (1, 0, 0) on child -> child space (4, 1, 0) -> rotated +90deg around Y = (0, 1, -4) -> + (10, 0, 0) = (10, 1, -4).
    let pt = transform_point(&mats[&0x200], [1.0, 0.0, 0.0]);
    assert!((pt[0] - 10.0).abs() < 1e-4, "got {pt:?}");
    assert!((pt[1] - 1.0).abs() < 1e-4, "got {pt:?}");
    assert!((pt[2] + 4.0).abs() < 1e-4, "got {pt:?}");

    // Truncated header -> explicit error.
    assert!(parse_reference_bone_matrices(&[0u8; 32]).is_err());
    // Invalid parent >= index -> explicit error.
    let bad_parent = make_mskl(&[(0x100, 0, [0.0, 0.0, 0.0, 1.0], [1.0; 3], [0.0; 3])]);
    assert!(parse_reference_bone_matrices(&bad_parent).is_err());
    // Duplicate bone ID -> explicit error.
    let dup_bone = make_mskl(&[
        (0x100, -1, [0.0, 0.0, 0.0, 1.0], [1.0; 3], [0.0; 3]),
        (0x100, 0, [0.0, 0.0, 0.0, 1.0], [1.0; 3], [0.0; 3]),
    ]);
    assert!(parse_reference_bone_matrices(&dup_bone).is_err());
    // Non-finite bone transform -> explicit error.
    let nan_bone = make_mskl(&[(
        0x100,
        -1,
        [0.0, 0.0, 0.0, 1.0],
        [1.0; 3],
        [f32::NAN, 0.0, 0.0],
    )]);
    assert!(parse_reference_bone_matrices(&nan_bone).is_err());
}

#[test]
fn receiver_shapes_filter_only_ray_holder_and_reject_corrupt_or_unsupported_geometry() {
    let bone_id = 0x8000_0042u32;
    let mskl = make_mskl(&[(
        bone_id,
        -1,
        [0.0, 0.0, 0.0, 1.0],
        [1.0, 1.0, 1.0],
        [0.0, 2.0, 0.0],
    )]);
    let bones = parse_reference_bone_matrices(&mskl).unwrap();

    // Model with one RAY_MESH_HOLDER mesh on a high-bit bone ID and one static collision holder (0x897B_ADC9)
    // that must NOT be selected as a raycast receiver.
    let tri_bytes = mesh_tri_record(0, 1, 2, 0xFFFF);
    let stu = Asset {
        instances: vec![
            obj(
                0x1111,
                vec![(
                    SHAPES,
                    Value::Array(vec![Value::Instance(1), Value::Instance(4)]),
                )],
            ),
            // Wrapper 1: RAY_MESH_HOLDER + MESH on the signed STU representation of the bone ID.
            obj(
                0x2222,
                vec![
                    (SHAPE, Value::Instance(2)),
                    (HOLDER, Value::Instance(3)),
                    (NODE, Value::Int(i64::from(bone_id as i32))),
                ],
            ),
            obj(
                MESH,
                vec![
                    (
                        VERTICES,
                        Value::Array(vec![
                            Value::Floats(vec![-1.0, 0.0, 0.0]),
                            Value::Floats(vec![1.0, 0.0, 0.0]),
                            Value::Floats(vec![0.0, 1.0, 0.0]),
                        ]),
                    ),
                    (TRIANGLES, Value::Bytes(tri_bytes.clone())),
                ],
            ),
            obj(RAY_MESH_HOLDER, vec![]),
            // Wrapper 4: ordinary static collision holder -> ignored
            obj(
                0x2222,
                vec![(SHAPE, Value::Instance(2)), (HOLDER, Value::Instance(5))],
            ),
            obj(0x897B_ADC9, vec![]),
        ],
    };
    let tris = model_receiver_triangles_from_stu(&stu, &bones).unwrap();
    assert_eq!(tris.len(), 1);
    assert_eq!(
        tris[0],
        [[-1.0, 2.0, 0.0], [1.0, 2.0, 0.0], [0.0, 3.0, 0.0]]
    );

    // Missing reference bone -> explicit error.
    assert!(model_receiver_triangles_from_stu(&stu, &HashMap::new()).is_err());

    // Unsupported shape class under RAY_MESH_HOLDER -> explicit error.
    let bad_class = Asset {
        instances: vec![
            obj(
                0x1111,
                vec![(SHAPES, Value::Array(vec![Value::Instance(1)]))],
            ),
            obj(
                0x2222,
                vec![(SHAPE, Value::Instance(2)), (HOLDER, Value::Instance(3))],
            ),
            obj(0xDEAD_BEEF, vec![]),
            obj(RAY_MESH_HOLDER, vec![]),
        ],
    };
    assert!(model_receiver_triangles_from_stu(&bad_class, &bones).is_err());

    // Out-of-bounds vertex index in mesh -> explicit error.
    let bad_mesh = Asset {
        instances: vec![
            obj(
                0x1111,
                vec![(SHAPES, Value::Array(vec![Value::Instance(1)]))],
            ),
            obj(
                0x2222,
                vec![(SHAPE, Value::Instance(2)), (HOLDER, Value::Instance(3))],
            ),
            obj(
                MESH,
                vec![
                    (
                        VERTICES,
                        Value::Array(vec![Value::Floats(vec![0.0, 0.0, 0.0])]),
                    ),
                    (TRIANGLES, Value::Bytes(mesh_tri_record(0, 1, 2, 0xFFFF))),
                ],
            ),
            obj(RAY_MESH_HOLDER, vec![]),
        ],
    };
    assert!(model_receiver_triangles_from_stu(&bad_mesh, &bones).is_err());

    // Invalid capsule radius <= 0 -> explicit error.
    let bad_capsule = Asset {
        instances: vec![
            obj(
                0x1111,
                vec![(SHAPES, Value::Array(vec![Value::Instance(1)]))],
            ),
            obj(
                0x2222,
                vec![(SHAPE, Value::Instance(2)), (HOLDER, Value::Instance(3))],
            ),
            obj(
                CAPSULE,
                vec![
                    (POINT_A, Value::Floats(vec![0.0, 0.0, 0.0])),
                    (POINT_B, Value::Floats(vec![0.0, 1.0, 0.0])),
                    (RADIUS, Value::Float(0.0)),
                ],
            ),
            obj(RAY_MESH_HOLDER, vec![]),
        ],
    };
    assert!(model_receiver_triangles_from_stu(&bad_capsule, &bones).is_err());

    // Truncated MSTU chunk in .00C -> explicit error.
    let bad_00c = make_chunked_00c(&[(*b"MSTU", &[1, 2, 3, 4])]);
    assert!(model_receiver_triangles(&bad_00c).is_err());
}

#[test]
fn entity_refs_policy_and_graph_store_roundtrip_work_across_all_three_tables() {
    let entity_guid = crate::guid_from_parts(0x003, 0x7110);
    let plain_guid = crate::guid_from_parts(0x003, 0x7111);
    let model_guid = crate::guid_from_parts(0x00C, 0x7110);
    let receiver_guid = crate::guid_from_parts(0x098, 0x7110);
    let crossing_query = crate::guid_from_parts(0x097, 0x010B);

    let entity_asset = make_entity_asset(Some(model_guid), Some(receiver_guid));
    assert_eq!(
        entity_receiver_refs(&entity_asset).unwrap(),
        Some((model_guid, receiver_guid))
    );
    let plain_asset = make_entity_asset(Some(model_guid), None);
    assert_eq!(entity_receiver_refs(&plain_asset).unwrap(), None);

    let policy_asset = make_receiver_policy_asset(0, &[(vec![crossing_query], Some(1), Some(1))]);
    let policy = receiver_policy(&policy_asset).unwrap();
    assert_eq!(policy.default_flags, 0);
    assert_eq!(policy.overrides.len(), 1);
    assert_eq!(policy.overrides[0].queries, vec!["00000000010B.097"]);
    assert_eq!(policy.overrides[0].flags_8eb25f67, Some(1));
    assert_eq!(policy.overrides[0].flags_c258455a, Some(1));

    // Corrupt policy root class -> explicit error.
    let bad_policy = Asset {
        instances: vec![obj(0xDEAD_BEEF, vec![])],
    };
    assert!(receiver_policy(&bad_policy).is_err());

    // Missing MSTU in .00C produces empty triangles (not an error, no fallback hull).
    let no_mstu_00c = make_chunked_00c(&[(*b"mskl", &make_mskl(&[]))]);
    assert!(model_receiver_triangles(&no_mstu_00c).unwrap().is_empty());

    // Verify GraphStore consumer parses our exact produced JSON across bodies/entities/persistent_projectiles.
    let key = format!("0x{entity_guid:016X}");
    let plain_key = format!("0x{plain_guid:016X}");
    let mut bundle = json!({
        "version": 1,
        "bodies": { (key.clone()): { "name": "test", "weapons": [], "graphs": [], "components": [] } },
        "entities": {
            (key.clone()): { "name": "test", "weapons": [], "graphs": [], "components": [] },
            (plain_key.clone()): { "name": "plain", "weapons": [], "graphs": [], "components": [], "raycast_receiver": { "stale": true } }
        },
        "persistent_projectiles": { (key.clone()): { "graphs": [], "components": [] } },
        "graphs": [],
        "missing": []
    });
    // Attach using a valid empty-MSTU model -> should cleanly strip stale receiver and record metadata.
    let imported = attach_raycast_receivers_with_loader(
        &mut bundle,
        |g| {
            if g == entity_guid {
                Ok(make_entity_asset(Some(model_guid), Some(receiver_guid)))
            } else {
                Ok(make_entity_asset(Some(model_guid), None))
            }
        },
        |_| Ok(no_mstu_00c.clone()),
        |_| {
            Ok(make_receiver_policy_asset(
                0,
                &[(vec![crossing_query], Some(1), Some(1))],
            ))
        },
    )
    .unwrap();
    assert!(imported.is_empty());
    assert!(
        bundle["entities"][&plain_key]
            .get("raycast_receiver")
            .is_none()
    );
    assert_eq!(bundle["raycast_receiver_metadata"]["version"], 2);
    assert_eq!(bundle["raycast_receiver_metadata"]["build"], BUILD);

    // Verify produced record JSON format deserializes cleanly into orpheus_statescript::GraphStore.
    let record = json!({
        "model": guid_name(model_guid),
        "resource": guid_name(receiver_guid),
        "model_sha256": sha256_hex(&no_mstu_00c),
        "triangles": [[[-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 2.0, 0.0]]],
        "default_flags": policy.default_flags,
        "overrides": policy.overrides,
    });
    for table in DEFINITION_TABLES {
        bundle[table][&key]["raycast_receiver"] = record.clone();
    }
    let store =
        orpheus_statescript::script_graph::GraphStore::from_json(bundle.to_string().as_bytes())
            .unwrap();
    let parsed = store
        .raycast_receiver(entity_guid)
        .expect("GraphStore must load produced raycast_receiver");
    assert_eq!(parsed.model, "000000007110.00C");
    assert_eq!(parsed.resource, "000000007110.098");
    assert_eq!(parsed.default_flags, 0);
    assert_eq!(parsed.overrides.len(), 1);
    assert_eq!(parsed.overrides[0].queries, vec!["00000000010B.097"]);
    assert_eq!(parsed.triangles.len(), 1);
}

#[test]
fn shared_model_without_receiver_geometry_records_each_skipped_definition() {
    let first = crate::guid_from_parts(0x003, 0x7201);
    let second = crate::guid_from_parts(0x003, 0x7202);
    let model = crate::guid_from_parts(0x00C, 0x7201);
    let receiver = crate::guid_from_parts(0x098, 0x7201);
    let keys = [format!("0x{first:016X}"), format!("0x{second:016X}")];

    for model_bytes in [
        make_chunked_00c(&[]),
        make_chunked_00c(&[(*b"MSTU", &[0; 8])]),
    ] {
        let mut bundle = json!({"entities": { (keys[0].clone()): {}, (keys[1].clone()): {} }});
        let imported = attach_raycast_receivers_with_loader(
            &mut bundle,
            |_| Ok(make_entity_asset(Some(model), Some(receiver))),
            |_| Ok(model_bytes.clone()),
            |_| panic!("empty geometry must not load receiver policy"),
        )
        .unwrap();
        assert!(imported.is_empty());
        let skipped = bundle["raycast_receiver_metadata"]["skipped"]
            .as_array()
            .unwrap();
        let skipped_guids: Vec<_> = skipped
            .iter()
            .map(|entry| entry["guid"].as_str().unwrap())
            .collect();
        assert_eq!(
            skipped_guids,
            keys.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert!(skipped.iter().all(|entry| entry["stage"] == "triangles"));
    }
}

/// A full `.00C` model whose `MSTU` is real STUv2 bytes: the root
/// `STU_2DD96D6D` references a wrapper instance by embed, the wrapper
/// points at a capsule shape and the ray holder, and a reference bone
/// translates the result. This exercises the production bounded decode
/// end to end instead of a hand-built `Asset`.
#[test]
fn binary_mstu_capsule_decodes_through_the_bounded_reader() {
    const ROOT_CLASS: u32 = 0x871B_D3D0; // STUModel owns m_CB4D298D (the shapes array)
    const WRAPPER_CLASS: u32 = 0x2DD9_6D6D;
    let put = |bytes: &mut [u8], at: usize, value: i32| {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    let put_u32 = |bytes: &mut [u8], at: usize, value: u32| {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    let put_i64 = |bytes: &mut [u8], at: usize, value: i64| {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    };
    let put_f32 = |bytes: &mut [u8], at: usize, value: f32| {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };

    let mut stu = vec![0u8; 272];
    // Header: four instances, three field bags, one dynamic array.
    put(&mut stu, 0, 4);
    put(&mut stu, 4, 36);
    put(&mut stu, 8, 0);
    put(&mut stu, 12, 0);
    put(&mut stu, 16, 3);
    put(&mut stu, 20, 100);
    put(&mut stu, 24, 24);
    put(&mut stu, 28, 188);
    put(&mut stu, 32, 212);
    // Instance table: class at +0, size at +12.
    put_u32(&mut stu, 36, ROOT_CLASS);
    put(&mut stu, 48, 8); // root: bag index + shapes offset
    put_u32(&mut stu, 52, WRAPPER_CLASS);
    put(&mut stu, 64, 16); // wrapper: bag index + three i32 fields
    put_u32(&mut stu, 68, CAPSULE);
    put(&mut stu, 80, 32); // capsule: bag index + two vec3 + radius
    put_u32(&mut stu, 84, RAY_MESH_HOLDER);
    put(&mut stu, 96, 4); // holder: bag index -1
    // Field bags at 100, 108 and 116; entries live further on.
    put(&mut stu, 100, 1);
    put(&mut stu, 104, 132);
    put(&mut stu, 108, 3);
    put(&mut stu, 112, 140);
    put(&mut stu, 116, 3);
    put(&mut stu, 120, 164);
    // Bag entries.
    put_u32(&mut stu, 132, SHAPES);
    put(&mut stu, 136, 4); // embed array, dynamic offset follows
    put_u32(&mut stu, 140, SHAPE);
    put(&mut stu, 144, 4);
    put_u32(&mut stu, 148, HOLDER);
    put(&mut stu, 152, 4);
    put_u32(&mut stu, 156, NODE);
    put(&mut stu, 160, 4);
    put_u32(&mut stu, 164, POINT_A);
    put(&mut stu, 168, 12);
    put_u32(&mut stu, 172, POINT_B);
    put(&mut stu, 176, 12);
    put_u32(&mut stu, 180, RADIUS);
    put(&mut stu, 184, 4);
    // Dynamic: {count, u32, elements offset} is a 16-byte header, so the
    // single embed element starts at offset 16, after it.
    put(&mut stu, 188, 1);
    put(&mut stu, 192, 0);
    put_i64(&mut stu, 196, 16);
    put(&mut stu, 204, 1); // wrapper index
    put(&mut stu, 208, 0); // embed padding
    // Instance payloads, laid out sequentially.
    put(&mut stu, 212, 0); // root bag 0
    put(&mut stu, 216, 0); // shapes -> dynamic offset 0
    put(&mut stu, 220, 1); // wrapper bag 1
    put(&mut stu, 224, 2); // shape -> capsule instance
    put(&mut stu, 228, 3); // holder -> ray holder instance
    put(&mut stu, 232, 0x42); // node -> reference bone
    put(&mut stu, 236, 2); // capsule bag 2
    put_f32(&mut stu, 240, 0.0); // point A
    put_f32(&mut stu, 244, 0.0);
    put_f32(&mut stu, 248, 0.0);
    put_f32(&mut stu, 252, 0.0); // point B
    put_f32(&mut stu, 256, 1.0);
    put_f32(&mut stu, 260, 0.0);
    put_f32(&mut stu, 264, 0.5); // radius
    put(&mut stu, 268, -1); // holder bag: defaults only

    // A real MSTU chunk prefixes its STUv2 payload with {i64 offset, i64 size}.
    let mut mstu = Vec::new();
    mstu.extend_from_slice(&16i64.to_le_bytes());
    mstu.extend_from_slice(&(stu.len() as i64).to_le_bytes());
    mstu.extend_from_slice(&stu);
    // Both readers must agree on the receiver-shaped bytes.
    let bounded = orpheus_stu::read_bounded(&stu, RECEIVER_STU_LIMITS).unwrap();
    let legacy = orpheus_stu::read(&stu).unwrap();
    assert_eq!(bounded.instances.len(), legacy.instances.len());
    for (index, (bounded, legacy)) in bounded.instances.iter().zip(&legacy.instances).enumerate() {
        match (bounded, legacy) {
            (Some(bounded), Some(legacy)) => assert_eq!(bounded, legacy, "instance {index}"),
            (None, None) => {}
            _ => panic!("instance {index} disagrees between the readers"),
        }
    }

    let mskl = make_mskl(&[(
        0x42,
        -1,
        [0.0, 0.0, 0.0, 1.0],
        [1.0, 1.0, 1.0],
        [0.0, 2.0, 0.0],
    )]);
    let data = make_chunked_00c(&[(*b"mskl", &mskl), (*b"MSTU", &mstu)]);
    let triangles = model_receiver_triangles(&data).unwrap();
    assert_eq!(triangles.len(), 44);

    // The bone translates the donor-shaped prism by +2 on Y.
    let matrix = parse_reference_bone_matrices(&mskl)
        .unwrap()
        .get(&0x42)
        .copied()
        .expect("reference bone");
    let expected: Vec<Triangle> = prism([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], 0.5, PRISM_SIDES)
        .into_iter()
        .map(|tri| tri.map(|pt| transform_point(&matrix, pt)))
        .collect();
    assert_eq!(triangles, expected);
}
