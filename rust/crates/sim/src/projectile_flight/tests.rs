use super::*;
use crate::collision_index::{SceneTriangle, TriangleIndex};

const LOADOUT: u64 = 0x0b90_0000_0000_008e;

fn helix() -> ProjectileBallistics {
    let hit = HitDefinition {
        tags: crate::game_hitscan::DamageTags::EMPTY,
        amount: 40.0,
        loadout: Some(LOADOUT),
        critical: 1.0,
        falloff: None,
    };
    ProjectileBallistics {
        speed: 50.0,
        lifetime: 2.0,
        max_distance: None,
        terrain_rebound: None,
        terrain_radius: 0.0,
        radius: 0.0,
        definition: Some(0x0400_0000_0000_072c),
        direct: Some(hit),
        blast: Some(Blast {
            hit: HitDefinition {
                tags: crate::game_hitscan::DamageTags::EMPTY,
                amount: 80.0,
                ..hit
            },
            rings: vec![(1.0, 1.0), (3.0, 0.5)],
            self_damage_scale: 0.0,
            self_knockback_scale: 0.0,
            knockback: None,
            detonate_on_expiry: false,
        }),
    }
}

fn target(x: f64, z: f64) -> TargetPose {
    TargetPose {
        feet: [x, 0.0, z],
        height: 2.0,
        radius: 0.5,
        eye: 1.55,
    }
}

#[test]
fn direct_projectile_uses_authored_falloff_over_the_entire_flight() {
    #[derive(serde::Deserialize)]
    struct Case {
        contact_distance: f64,
        damage: f64,
        without_falloff: bool,
    }
    #[derive(serde::Deserialize)]
    struct Contract {
        fields: Json,
        cases: Vec<Case>,
    }
    let contract: Contract = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/projectile-direct-falloff-v1.json"
    ))
    .unwrap();
    for case in contract.cases {
        let mut fields = contract.fields.clone();
        if case.without_falloff {
            fields["m_6396149F"]
                .as_object_mut()
                .unwrap()
                .remove("m_157E5BC5");
        }
        let profile = ProjectileBallistics::from_fields(&fields, |value| {
            crate::script_expr::evaluate(value, &mut crate::script_expr::EmptyContext)
        })
        .unwrap()
        .unwrap();
        let mut flight =
            ProjectileFlight::new(profile, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(0)).unwrap();
        let targets = [(1, target(0.0, case.contact_distance + 0.5))];
        assert!(
            flight
                .advance(1, &targets, |_, _, _| Ok(None))
                .unwrap()
                .is_none()
        );
        let segment_origin = flight.position;
        let end = flight
            .advance(20, &targets, |_, _, _| Ok(None))
            .unwrap()
            .unwrap();
        assert!((end.point[2] - case.contact_distance).abs() < EPSILON);
        assert_eq!(end.contact, Some(1));
        let [impact] = end.impacts.as_slice() else {
            panic!("expected one direct projectile impact");
        };
        assert!((impact.damage - case.damage).abs() < EPSILON);
        assert_eq!(
            impact.geometry,
            Some(ImpactGeometry::Direct {
                origin: segment_origin,
                point: end.point,
                direction: [0.0, 0.0, 1.0],
                normal: [0.0, 0.0, -1.0],
            })
        );
    }
}

#[test]
fn expanded_projectile_records_the_target_surface_separately_from_the_sweep_centre() {
    let profile = ProjectileBallistics {
        radius: 0.25,
        ..helix()
    };
    let mut flight =
        ProjectileFlight::new(profile, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(10)).unwrap();
    let end = flight
        .advance(15, &[(1, target(0.0, 3.0))], |_, _, _| Ok(None))
        .unwrap()
        .unwrap();
    assert_eq!(end.point, [0.0, 1.0, 2.25]);
    assert_eq!(
        end.impacts[0].geometry,
        Some(ImpactGeometry::Direct {
            origin: [0.0, 1.0, 0.0],
            point: [0.0, 1.0, 2.5],
            direction: [0.0, 0.0, 1.0],
            normal: [0.0, 0.0, -1.0],
        })
    );
}

#[test]
fn helix_sweeps_missed_ticks_and_applies_direct_damage_before_splash() {
    let targets = [
        (1, target(0.0, 3.0)),
        (2, target(2.5, 2.5)),
        (3, target(4.0, 2.5)),
    ];
    let mut flight =
        ProjectileFlight::new(helix(), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], None).unwrap();
    assert!(
        flight
            .advance(1000, &targets, |_, _, _| Ok(None))
            .unwrap()
            .is_none()
    );
    assert!(
        flight
            .advance(1000, &targets, |_, _, _| panic!("duplicate tick"))
            .unwrap()
            .is_none()
    );
    let end = flight
        .advance(1004, &targets, |_, _, _| Ok(None))
        .unwrap()
        .unwrap();
    assert_eq!(end.point, [0.0, 1.0, 2.5]);
    assert!((end.travelled - 0.05).abs() < 1e-12);
    assert_eq!(
        end.impacts
            .iter()
            .map(|hit| (hit.entity, hit.damage, hit.critical))
            .collect::<Vec<_>>(),
        [(1, 40.0, false), (1, 80.0, false), (2, 60.0, false)]
    );
    assert!(
        end.impacts
            .iter()
            .all(|impact| impact.loadout == Some(LOADOUT))
    );
    assert!(
        flight
            .advance(1005, &targets, |_, _, _| panic!("already ended"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn gravity_nodes_apply_only_the_enabled_authored_accelerations() {
    let fixture: Json = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/projectile-expiry-v1.json"
    ))
    .unwrap();
    let evaluate =
        |value: &Json| crate::script_expr::evaluate(value, &mut crate::script_expr::EmptyContext);
    for case in fixture["gravity_cases"].as_array().unwrap() {
        let motions: Vec<_> = case["accelerations"]
            .as_array()
            .unwrap()
            .iter()
            .zip(case["disabled"].as_array().unwrap())
            .map(|(value, disabled)| {
                serde_json::json!({
                    "$": "STU_E1A5B579",
                    "m_599AB8D7": value,
                    "m_D0C4CF49": {"$":"STUConfigVarBool","m_value":disabled},
                })
            })
            .collect();
        let mut fields = serde_json::json!({"m_projectileMotions":motions});
        assert_eq!(
            authored_gravity(&fields, evaluate).unwrap(),
            case["net"].as_f64().map(|value| value as f32),
        );
        fields["m_projectileMotions"][0]["$"] = serde_json::json!("UnknownMotion");
        assert!(authored_gravity(&fields, evaluate).is_err());
    }
}

#[test]
fn expiry_blast_uses_splash_radius_occlusion_and_once_only_retirement() {
    let fixture: Json = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/projectile-expiry-v1.json"
    ))
    .unwrap();
    let input = &fixture["input"];
    let expected = &fixture["expected"];
    let range = input["range"].as_f64().unwrap();
    let speed = input["speed"].as_f64().unwrap();
    let splash_damage = input["splash_damage"].as_f64().unwrap();
    for enabled in [false, true] {
        for blocked in [false, true] {
            let fields = serde_json::json!({
                "m_projectileSpeed": speed,
                "m_projectileLifetime": 1.0,
                "m_FEC435C6": range,
                "m_projectileMotions":[{"$":"STU_E1A5B579","m_599AB8D7":input["gravity"]}],
                "m_D2D11CE9": {
                    "$": "STU_4AA6CA44",
                    "m_modifyHealth": {"m_amount": splash_damage},
                    "m_0D30E40C": [{"m_radius": input["splash_radius"], "m_B399CACB": 1.0}],
                    "m_EEB99E41": {"$": "STUConfigVarBool", "m_value": enabled},
                },
            });
            let evaluate = |value: &Json| {
                crate::script_expr::evaluate(value, &mut crate::script_expr::EmptyContext)
            };
            let data = ProjectileBallistics::from_fields(&fields, evaluate)
                .unwrap()
                .unwrap();
            let gravity = authored_gravity(&fields, evaluate).unwrap().unwrap();
            let direction =
                lifted_direction([0.0, 0.0, 1.0], input["lift"].as_f64().unwrap()).unwrap();
            let mut flight = ProjectileFlight::new(data, [0.0, 1.55, 0.0], direction, Some(0))
                .unwrap()
                .with_gravity(gravity);
            // The target is off the flight axis but inside the range-end blast.
            let visible = expected["visible_target"].as_u64().unwrap() as u32;
            let out_of_range = expected["out_of_range_target"].as_u64().unwrap() as u32;
            let targets = [
                (visible, target(2.0, range)),
                (out_of_range, target(5.0, range)),
            ];
            let end = (1..=30)
                .find_map(|tick| {
                    flight
                        .advance(tick, &targets, |_, _, reach| {
                            Ok((blocked && reach > 1.0).then_some(0.5))
                        })
                        .unwrap()
                })
                .expect("range expiry");
            assert!(end.expired);
            assert_eq!(end.impact, enabled);
            assert!(end.point[1] < 1.55);
            assert!((flight.distance_travelled - range).abs() < 1e-9);
            assert!((end.point[2] - expected["range_end_z"].as_f64().unwrap()).abs() < 1e-6);
            let hits: Vec<_> = end
                .impacts
                .iter()
                .map(|hit| (hit.entity, hit.damage))
                .collect();
            assert_eq!(
                hits,
                if enabled && !blocked {
                    vec![(visible, splash_damage)]
                } else {
                    vec![]
                }
            );
            assert!(
                flight
                    .advance(31, &targets, |_, _, _| panic!("already retired"))
                    .unwrap()
                    .is_none()
            );
        }
    }
}

#[test]
fn gravity_flight_sweeps_each_segment_across_a_tick_gap() {
    let mut flight = ProjectileFlight::new(helix(), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(10))
        .unwrap()
        .with_gravity(20.0);
    let mut sweeps = Vec::new();
    assert!(
        flight
            .advance(13, &[], |origin, direction, length| {
                sweeps.push((origin, direction, length));
                Ok(None)
            })
            .unwrap()
            .is_none()
    );
    assert_eq!(sweeps.len(), 3);
    assert!(
        sweeps
            .windows(2)
            .all(|pair| pair[1].0[1] < pair[0].0[1] && pair[1].1[1] < pair[0].1[1])
    );
    assert!((flight.position[1] - 0.96928).abs() < 1e-8);
    assert!((flight.position[2] - 2.4).abs() < 1e-12);
    assert!(
        flight
            .advance(13, &[], |_, _, _| panic!("duplicate tick"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn walls_win_closer_impact_and_last_partial_tick_is_swept() {
    let world = TriangleIndex::new([SceneTriangle {
        vertices: [[-5.0, 0.0, 1.0], [5.0, 0.0, 1.0], [0.0, 5.0, 1.0]],
        mask: 0x18,
        surface: 0,
    }])
    .unwrap();
    let mut flight =
        ProjectileFlight::new(helix(), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(1000)).unwrap();
    let end = flight
        .advance(
            1002,
            &[(1, target(0.0, 3.0)), (2, target(1.0, 0.5))],
            |origin, direction, reach| {
                world
                    .cast_ray(origin, direction, reach, 0x18)
                    .map(|hit| hit.map(|hit| hit.distance))
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(end.point, [0.0, 1.0, 1.0]);
    assert!(!end.expired);
    assert_eq!(end.impacts.len(), 1);
    assert_eq!((end.impacts[0].entity, end.impacts[0].damage), (2, 80.0));
    let short = ProjectileBallistics {
        lifetime: 0.01,
        ..helix()
    };
    let mut flight =
        ProjectileFlight::new(short.clone(), [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], None).unwrap();
    let end = flight
        .advance(1000, &[(1, target(0.0, 1.0))], |_, _, _| Ok(None))
        .unwrap()
        .unwrap();
    assert_eq!((end.point[2], end.travelled), (0.5, 0.01));
    assert_eq!(end.impacts[0].damage, 40.0);
    assert!(!end.expired);
    let mut flight = ProjectileFlight::new(short, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], None).unwrap();
    let end = flight
        .advance(1000, &[(1, target(1.0, 1.0))], |_, _, _| Ok(None))
        .unwrap()
        .unwrap();
    assert_eq!((end.point[2], end.travelled), (0.5, 0.01));
    assert!(end.impacts.is_empty());
    assert!(end.expired);
    assert!(!end.impact);
}

#[test]
fn authored_terrain_hull_contacts_early_without_widening_blast_visibility() {
    use crate::{
        collision_cache::{CollisionCache, Mesh, Triangle},
        collision_scene::CollisionScene,
        contact_world::ContactWorld,
        mover_settings::MoverCatalog,
        scene_assets::BotQueries,
    };

    let fixture: Json = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/projectile-terrain-hull-v1.json"
    ))
    .unwrap();
    let input = &fixture["input"];
    let expected = &fixture["expected"];
    let cache = CollisionCache {
        header: serde_json::from_str(
            r#"{"meshes":[[4,2]],"hulls":0,"models":0,"placements":0,"identifiers":[]}"#,
        )
        .unwrap(),
        meshes: vec![Mesh {
            vertices: serde_json::from_value(input["wall"].clone()).unwrap(),
            triangles: [[0, 1, 2], [0, 2, 3]]
                .map(|corners| Triangle {
                    corners,
                    wings: [-1; 3],
                    mask: 0x18,
                    surface: 0,
                })
                .to_vec(),
        }],
        hulls: vec![],
        models: vec![],
        placements: vec![],
    };
    let ids = Default::default();
    let ground = CollisionScene::movement_probe(&cache, &ids).unwrap();
    let contacts = std::sync::Arc::new(ContactWorld::from_movement_cache(cache, &ids).unwrap());
    let movers = MoverCatalog::default();
    let queries = BotQueries::new(false, &movers, &ground, Some(&contacts));
    let mut fields = serde_json::json!({
        "m_projectileSpeed": input["speed"],
        "m_8236947A": {
            "$": "STU_20C861FB",
            "m_9655ED90": {"$": "STUConfigVarFloat", "m_value": input["terrain_radius"]},
        },
        "m_D2D11CE9": {
            "m_modifyHealth": {"m_amount": input["splash_damage"]},
            "m_0D30E40C": [{"m_radius": input["splash_radius"], "m_B399CACB": 1.0}],
        },
    });
    let evaluate =
        |value: &Json| crate::script_expr::evaluate(value, &mut crate::script_expr::EmptyContext);
    let origin = serde_json::from_value(input["origin"].clone()).unwrap();
    let direction = serde_json::from_value(input["direction"].clone()).unwrap();
    let exposed = expected["exposed_target"].as_u64().unwrap() as u32;
    let occluded = expected["occluded_target"].as_u64().unwrap() as u32;
    let targets = [(exposed, target(0.25, 1.2)), (occluded, target(1.75, 0.25))];

    let profile = ProjectileBallistics::from_fields(&fields, evaluate)
        .unwrap()
        .unwrap();
    let mut flight = ProjectileFlight::new(profile, origin, direction, Some(0)).unwrap();
    let mut radii = Vec::new();
    let end = flight
        .advance_combat(1, &targets, None, |origin, direction, reach, radius| {
            radii.push(radius);
            queries.projectile_wall(origin, direction, reach, radius)
        })
        .unwrap()
        .unwrap();
    let [low, high]: [f64; 2] =
        serde_json::from_value(expected["contact_centre_x"].clone()).unwrap();
    assert!((low..=high).contains(&end.point[0]), "{end:?}");
    assert!(end.impact && !end.expired && end.contact.is_none());
    let [hit] = end.impacts.as_slice() else {
        panic!("expected one exposed actor, got {:?}", end.impacts);
    };
    assert_eq!(hit.entity, exposed);
    assert_eq!(hit.damage, input["splash_damage"].as_f64().unwrap());
    assert_eq!(radii[0], input["terrain_radius"].as_f64().unwrap() as f32);
    assert!(!radii[1..].is_empty() && radii[1..].iter().all(|&radius| radius == 0.0));

    // With the same motion and no declared terrain hull, first contact
    // with this wall occurs in the next tick at the centreline crossing.
    fields["m_8236947A"] = Json::Null;
    let profile = ProjectileBallistics::from_fields(&fields, evaluate)
        .unwrap()
        .unwrap();
    let mut flight = ProjectileFlight::new(profile, origin, direction, Some(0)).unwrap();
    let wall = |origin, direction, reach, radius| {
        queries.projectile_wall(origin, direction, reach, radius)
    };
    assert!(
        flight
            .advance_combat(1, &targets, None, wall)
            .unwrap()
            .is_none()
    );
    let end = flight
        .advance_combat(2, &targets, None, wall)
        .unwrap()
        .unwrap();
    assert_eq!(end.point[0], 1.0);
}

#[test]
fn projectile_definition_does_not_override_its_authored_floor_response() {
    let floor = TriangleIndex::new([SceneTriangle {
        vertices: [[-3.0, 0.0, -3.0], [0.0, 0.0, 3.0], [3.0, 0.0, -3.0]],
        mask: 0x18,
        surface: 0,
    }])
    .unwrap();
    let sweep = |origin, direction, reach, _| {
        floor.cast_ray(origin, direction, reach, 0x18).map(|hit| {
            hit.map(|hit| SurfaceHit {
                distance: hit.distance,
                normal: hit.normal,
            })
        })
    };
    let targets: &[(u32, TargetPose)] = &[];
    let mut positions = Vec::new();
    for definition in [0x0400_0000_0000_2578_u64, 0x0400_0000_0000_00a3] {
        for enabled in [true, false] {
            let fields = serde_json::json!({
                "m_projectileSpeed": 20.0,
                "m_projectileEntity": {
                    "m_entityDef": {"$": "STU_8556841E", "m_entityDef": format!("0x{definition:016X}")}
                },
                "m_E365DB20": {
                    "$": "STU_3FE1A93B",
                    "m_D9EFD182": {"$":"STUConfigVarBool", "m_value": i32::from(enabled)},
                    "m_360294F0": {"$":"STUConfigVarInt", "m_value": 2},
                    "m_0D20DAFD": 0.5
                }
            });
            let profile = ProjectileBallistics::from_fields(&fields, |value| {
                crate::script_expr::evaluate(value, &mut crate::script_expr::EmptyContext)
            })
            .unwrap()
            .unwrap();
            assert_eq!(profile.definition, Some(definition));
            let mut flight =
                ProjectileFlight::new(profile, [0.0, 0.1, 0.0], [0.0, -1.0, 0.0], Some(0)).unwrap();
            let impact = flight.advance_combat(1, targets, None, sweep).unwrap();
            if enabled {
                assert!(impact.is_none());
                assert_eq!(flight.terrain_rebounds, 1);
                assert!(flight.position[1] > 0.0 && flight.velocity[1] > 0.0);
                positions.push(flight.position);
            } else {
                assert!(impact.unwrap().impact);
                assert_eq!(flight.terrain_rebounds, 0);
            }
        }
    }
    assert_eq!(positions[0], positions[1]);
}

#[test]
fn authored_rebound_preserves_sweep_order_and_remaining_time_and_range() {
    let fixture: Json = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/projectile-terrain-rebound-v1.json"
    ))
    .unwrap();
    let input = &fixture["input"];
    let expected = &fixture["expected"];
    let start = serde_json::from_value(input["origin"].clone()).unwrap();
    let direction = serde_json::from_value(input["direction"].clone()).unwrap();
    let front = input["front_wall"].as_f64().unwrap();
    let back = input["back_wall"].as_f64().unwrap();
    let world = TriangleIndex::new([front, back].map(|z| SceneTriangle {
        vertices: [[-6.0, -3.0, z], [6.0, -3.0, z], [0.0, 7.0, z]],
        mask: 0x18,
        surface: 0,
    }))
    .unwrap();
    let wall = |origin, direction, length, _| {
        world.cast_ray(origin, direction, length, 0x18).map(|hit| {
            hit.map(|hit| SurfaceHit {
                distance: hit.distance,
                normal: hit.normal,
            })
        })
    };
    let mut fields = serde_json::json!({
        "m_projectileSpeed": input["speed"],
        "m_E365DB20": {
            "$": "STU_3FE1A93B",
            "m_D9EFD182": {"$": "STUConfigVarBool", "m_value": 1},
            "m_360294F0": {"$": "STUConfigVarInt", "m_value": input["count"]},
            "m_0D20DAFD": input["normal_retention"],
            "m_C29D35E8": input["tangent_retention"],
            "m_CE33458D": input["tangent_loss"],
        },
    });
    let evaluate =
        |value: &Json| crate::script_expr::evaluate(value, &mut crate::script_expr::EmptyContext);
    let profile = ProjectileBallistics::from_fields(&fields, evaluate)
        .unwrap()
        .unwrap();
    let no_targets: [(u32, TargetPose); 0] = [];
    let mut flight = ProjectileFlight::new(profile.clone(), start, direction, Some(0)).unwrap();
    assert!(
        flight
            .advance_combat(1, &no_targets, None, wall)
            .unwrap()
            .is_none()
    );
    for (actual, expected) in flight
        .position
        .into_iter()
        .zip(expected["after_first_tick"].as_array().unwrap())
    {
        assert!((actual - expected.as_f64().unwrap()).abs() < 1e-9);
    }
    assert!(
        flight
            .advance_combat(2, &no_targets, None, wall)
            .unwrap()
            .is_none()
    );
    let end = flight
        .advance_combat(3, &no_targets, None, wall)
        .unwrap()
        .unwrap();
    assert!(end.impact && !end.expired && end.contact.is_none());
    assert!((end.point[2] - back).abs() < 1e-9);
    assert!((end.travelled - expected["elapsed_at_second_wall"].as_f64().unwrap()).abs() < 1e-9);
    assert!(
        flight
            .advance_combat(4, &no_targets, None, wall)
            .unwrap()
            .is_none()
    );

    let intervening_actor = [(
        42,
        TargetPose {
            radius: 0.1,
            ..target(0.25, 0.3)
        },
    )];
    let mut flight = ProjectileFlight::new(profile.clone(), start, direction, Some(0)).unwrap();
    let end = flight
        .advance_combat(1, &intervening_actor, None, wall)
        .unwrap()
        .unwrap();
    assert_eq!(end.contact, Some(42));
    assert_eq!(flight.terrain_rebounds, 0);

    let short = ProjectileBallistics {
        max_distance: expected["short_range"].as_f64(),
        ..profile
    };
    let mut flight = ProjectileFlight::new(short, start, direction, Some(0)).unwrap();
    let end = flight
        .advance_combat(1, &no_targets, None, wall)
        .unwrap()
        .unwrap();
    assert!(end.expired && !end.impact);
    assert_eq!(flight.terrain_rebounds, 1);
    assert!((flight.distance_travelled - expected["short_range"].as_f64().unwrap()).abs() < 1e-9);

    fields["m_E365DB20"]["m_D9EFD182"]["m_value"] = serde_json::json!(0);
    let disabled = ProjectileBallistics::from_fields(&fields, evaluate)
        .unwrap()
        .unwrap();
    let mut flight = ProjectileFlight::new(disabled, start, direction, Some(0)).unwrap();
    let end = flight
        .advance_combat(1, &no_targets, None, wall)
        .unwrap()
        .unwrap();
    assert!((end.point[2] - front).abs() < 1e-9);
    assert!(end.impact && !end.expired);
    assert_eq!(flight.terrain_rebounds, 0);
}

#[test]
fn glancing_impact_blocks_blast_damage_and_force_on_the_far_side() {
    let fixture: Json = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/projectile-glancing-wall-v1.json"
    ))
    .unwrap();
    let vertices = serde_json::from_value(fixture["wall"].clone()).unwrap();
    let world = TriangleIndex::new([SceneTriangle {
        vertices,
        mask: 0x18,
        surface: 0,
    }])
    .unwrap();
    let input = &fixture["input"];
    let incidence = input["incidence"].as_f64().unwrap();
    let offset = input["start_offset"].as_f64().unwrap();
    let target_offset = input["target_offset"].as_f64().unwrap();
    let along_wall = (1.0 - incidence * incidence).sqrt();
    let impact_z = along_wall * offset / incidence;
    let fields = serde_json::json!({
        "m_projectileSpeed": 50.0,
        "m_D2D11CE9": {
            "m_modifyHealth": {
                "m_amount": input["damage"],
                "m_E33EFEE1": input["horizontal_impulse"],
                "m_10399AE7": input["upward_impulse"],
            },
            "m_0D30E40C": [{"m_radius": 2.0, "m_B399CACB": 1.0}]
        }
    });
    let profile = ProjectileBallistics::from_fields(&fields, |value| {
        crate::script_expr::evaluate(value, &mut crate::script_expr::EmptyContext)
    })
    .unwrap()
    .unwrap();
    for side in [-1.0, 1.0] {
        let mut flight = ProjectileFlight::new(
            profile.clone(),
            [side * offset, 1.0, 0.0],
            [-side * incidence, 0.0, along_wall],
            Some(0),
        )
        .unwrap();
        let end = flight
            .advance_combat(
                2,
                &[
                    (1, target(side * target_offset, impact_z)),
                    (2, target(-side * target_offset, impact_z)),
                ],
                None,
                |origin, direction, reach, _| {
                    world.cast_ray(origin, direction, reach, 0x18).map(|hit| {
                        hit.map(|hit| SurfaceHit {
                            distance: hit.distance,
                            normal: hit.normal,
                        })
                    })
                },
            )
            .unwrap()
            .unwrap();
        assert!(end.impact && !end.expired && end.contact.is_none());
        assert!(end.point[0].abs() < 1e-12);
        assert!((end.point[2] - impact_z).abs() < 1e-12);
        let [near] = end.impacts.as_slice() else {
            panic!("expected only the exposed target, got {:?}", end.impacts);
        };
        assert_eq!(near.entity, 1);
        assert_eq!(near.damage, input["damage"].as_f64().unwrap());
        assert_eq!(
            near.geometry,
            Some(ImpactGeometry::Blast { origin: end.point })
        );
        let [x, y, z] = near.impulse.unwrap();
        assert_eq!(x, side * input["horizontal_impulse"].as_f64().unwrap());
        assert_eq!(y, input["upward_impulse"].as_f64().unwrap());
        assert!(z.abs() < 1e-12, "unexpected impulse along the wall: {z}");
    }
}

#[test]
fn authored_self_splash_reuses_damage_falloff_and_occlusion_without_blocking_the_flight() {
    let fixture: Json = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/projectile-self-splash-v1.json"
    ))
    .unwrap();
    let input = &fixture["input"];
    let expected = &fixture["expected"];
    let mut fields = serde_json::json!({
        "m_projectileSpeed": input["projectile_speed"],
        "m_D2D11CE9": {
            "m_8A3E3883": input["self_damage_scale"],
            "m_modifyHealth": { "m_amount": input["blast_damage"] },
            "m_0D30E40C": [{ "m_radius": input["blast_radius"], "m_B399CACB": 1.0 }]
        }
    });
    let shooter = (1, target(0.0, 0.0).into());
    let targets = [(2, target(1.2, 0.75))];
    let fire = |fields: &Json, obstructed: bool| {
        let profile = ProjectileBallistics::from_fields(fields, |config| {
            Ok(config.as_f64().map_or(Value::Null, Value::Float))
        })
        .unwrap()
        .unwrap();
        let mut flight =
            ProjectileFlight::new(profile, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], None).unwrap();
        flight
            .advance_with_wall(
                1,
                &targets,
                Some(shooter.clone()),
                |_, direction, reach, _| {
                    if direction == [0.0, 0.0, 1.0] && reach >= 0.75 {
                        Ok(Some(WallContact {
                            distance: 0.75,
                            normal: None,
                        }))
                    } else if obstructed && direction[2] < -0.9 {
                        Ok(Some(WallContact {
                            distance: reach / 2.0,
                            normal: None,
                        }))
                    } else {
                        Ok(None)
                    }
                },
            )
            .unwrap()
            .unwrap()
    };
    let hit = fire(&fields, false);
    assert_eq!(hit.point, [0.0, 1.0, 0.75]);
    assert_eq!(hit.contact, None);
    assert_eq!(
        hit.impacts
            .iter()
            .map(|hit| (hit.entity, hit.damage))
            .collect::<Vec<_>>(),
        [
            (2, expected["enemy_damage"].as_f64().unwrap()),
            (1, expected["owner_damage"].as_f64().unwrap())
        ],
    );
    let obscured = fire(&fields, true);
    assert_eq!(obscured.impacts, hit.impacts[..1]);
    fields["m_D2D11CE9"]["m_8A3E3883"] = Json::Null;
    assert_eq!(fire(&fields, false).impacts, hit.impacts[..1]);

    fields["m_D2D11CE9"]["m_modifyHealth"]["m_10399AE7"] = serde_json::json!(4.0);
    assert_eq!(fire(&fields, false).impacts.len(), 1);
    fields["m_D2D11CE9"]["m_49F60FB8"] = serde_json::json!(1);
    fields["m_D2D11CE9"]["m_2FE97560"] = serde_json::json!(0.5);
    let impulse_only = fire(&fields, false);
    assert_eq!(impulse_only.impacts[1].entity, shooter.0);
    assert_eq!(impulse_only.impacts[1].damage, 0.0);
    assert_eq!(impulse_only.impacts[1].impulse, Some([0.0, 2.0, 0.0]));
    assert_eq!(fire(&fields, true).impacts.len(), 1);
}

#[test]
fn projectile_radius_expands_actor_hit_envelope_without_inflating_wall_rays() {
    let fields = serde_json::json!({
        "m_projectileSpeed": 50.0,
        "m_projectileLifetime": 2.0,
        "m_6396149F": {
            "m_57DAE1B5": 0.2,
            "m_modifyHealth": {
                "m_amount": 40.0
            }
        }
    });
    let authored = ProjectileBallistics::from_fields(&fields, |config| {
        Ok(config.as_f64().map_or(Value::Null, Value::Float))
    })
    .unwrap()
    .unwrap();
    assert_eq!(authored.radius, 0.2);

    // Target capsule radius 0.5 at x = 0.6: zero-radius ray misses, 0.2m projectile hits.
    let targets = [(1, target(0.6, 1.5))];
    let zero_radius = ProjectileBallistics {
        radius: 0.0,
        ..authored.clone()
    };
    let mut missed =
        ProjectileFlight::new(zero_radius, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(100)).unwrap();
    assert!(
        missed
            .advance(103, &targets, |_, _, _| Ok(None))
            .unwrap()
            .is_none()
    );

    let mut grazed =
        ProjectileFlight::new(authored, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(100)).unwrap();
    let end = grazed
        .advance(103, &targets, |_, _, _| Ok(None))
        .unwrap()
        .unwrap();
    assert!(!end.expired);
    assert_eq!(end.impacts.len(), 1);
    assert_eq!((end.impacts[0].entity, end.impacts[0].damage), (1, 40.0));
}

#[test]
fn piercing_projectile_hits_multiple_aligned_targets_until_wall() {
    let fields = serde_json::json!({
        "m_projectileSpeed": 25.0,
        "m_projectileLifetime": 2.0,
        "m_6396149F": {
            "m_57DAE1B5": 0.4,
            "m_0A5ED456": 1,
            "m_modifyHealth": {
                "m_amount": 100.0
            }
        }
    });
    let authored = ProjectileBallistics::from_fields(&fields, |config| {
        Ok(config.as_f64().map_or(Value::Null, Value::Float))
    })
    .unwrap()
    .unwrap();
    let targets = [(1, target(0.0, 2.0)), (2, target(0.0, 4.0))];
    let mut flight = ProjectileFlight::new(authored, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], Some(100))
        .unwrap()
        .with_piercing(true);
    let mut hit_entities = Vec::new();
    let mut wall_hit = None;
    for tick in 101..=130 {
        let end = flight
            .advance(tick, &targets, |origin, dir, reach| {
                let wall_z = 6.0;
                if dir[2] > 0.0 && origin[2] <= wall_z && origin[2] + dir[2] * reach >= wall_z {
                    Ok(Some((wall_z - origin[2]) / dir[2]))
                } else {
                    Ok(None)
                }
            })
            .unwrap();
        for impact in flight.drain_piercing_impacts() {
            hit_entities.push((impact.entity, impact.damage));
        }
        if let Some(end) = end {
            wall_hit = Some(end);
            break;
        }
    }
    assert_eq!(hit_entities, vec![(1, 100.0), (2, 100.0)]);
    let end = wall_hit.expect("piercing projectile terminates at wall");
    assert!(!end.expired);
    assert!(end.impact);
    assert_eq!(end.contact, None);
}

#[test]
fn hit_target_policy_distinguishes_enemy_pure_heal_and_dual_team_volleys() {
    use crate::game_hitscan::HitTargetPolicy;
    // Standard enemy-only volley (default)
    let enemy = HitTargetPolicy::from_authored(&serde_json::json!({}));
    assert!(!enemy.healing && !enemy.affects_allies && enemy.affects_enemies);
    // Pure healing volley (e.g. Baptiste RMB / Moira spray): m_93CDFD2F = 0
    let pure_heal = HitTargetPolicy::from_authored(&serde_json::json!({
        "m_modifyHealth": { "m_93CDFD2F": 0 }
    }));
    assert!(pure_heal.healing && pure_heal.affects_allies && !pure_heal.affects_enemies);
    // Dual ally-heal + enemy-damage volley (e.g. Ana Rifle / Biotic Grenade)
    let dual = HitTargetPolicy::from_authored(&serde_json::json!({
        "m_09528B11": 1,
        "m_50C84E9E": 1,
        "m_3E7A533D": 1
    }));
    assert!(!dual.healing && dual.affects_allies && dual.affects_enemies);
    // Ashe / Wrecking Ball m_09528B11=1 with m_50C84E9E=0 is NOT healing
    let non_heal = HitTargetPolicy::from_authored(&serde_json::json!({
        "m_09528B11": 1,
        "m_50C84E9E": 0,
        "m_3E7A533D": 1
    }));
    assert!(!non_heal.healing && !non_heal.affects_allies && non_heal.affects_enemies);
}

#[test]
fn projectile_definition_maps_explicit_null_stu_to_none_and_rejects_malformed_zero() {
    let fixture: Json = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/projectile-tokenless-v1.json"
    ))
    .unwrap();
    let evaluate =
        |config: &Json| crate::script_expr::evaluate(config, &mut crate::script_expr::EmptyContext);
    let ballistics = ProjectileBallistics::from_fields(&fixture["fields"], evaluate)
        .unwrap()
        .unwrap();
    assert_eq!(ballistics.definition, None);
    assert_eq!(
        ballistics.direct.unwrap().amount,
        fixture["expected_damage"].as_f64().unwrap()
    );

    let mut malformed = fixture["fields"].clone();
    malformed["m_projectileEntity"]["m_entityDef"] = serde_json::json!({"$": "Other"});
    assert!(matches!(
        ProjectileBallistics::from_fields(&malformed, |config| {
            if config.get("$").and_then(Json::as_str) == Some("Other") {
                Ok(Value::Asset(0))
            } else {
                evaluate(config)
            }
        }),
        Err(EvalError::MalformedConfig("projectile entity definition"))
    ));
}

#[test]
fn terrain_response_applies_authored_directional_loss_and_retention() {
    let contract: Json = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/projectile-directional-rebound-v1.json"
    ))
    .unwrap();
    for case in contract["input"]["cases"].as_array().unwrap() {
        let mut config = case["config"].clone();
        config["$"] = Json::from("STU_3FE1A93B");
        config["m_D9EFD182"] = serde_json::json!({"$": "STUConfigVarBool", "m_value": true});
        config["m_360294F0"] = serde_json::json!({"$": "STUConfigVarInt", "m_value": 50});
        let response = TerrainRebound::from_authored(Some(&config), &mut |value| {
            crate::script_expr::evaluate(value, &mut crate::script_expr::EmptyContext)
        })
        .unwrap()
        .unwrap();
        let incident: Vec3 = serde_json::from_value(case["incident"].clone()).unwrap();
        let normal: Vec3 = serde_json::from_value(case["normal"].clone()).unwrap();
        let expected: Vec3 = serde_json::from_value(case["expected"].clone()).unwrap();
        let actual = response.reflect(incident, normal);
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() < 1e-6,
                "{}: {actual:?} != {expected:?}",
                case["name"]
            );
        }
    }
}
