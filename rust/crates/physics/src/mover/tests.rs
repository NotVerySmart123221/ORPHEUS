use std::{collections::BTreeSet, fs::File, path::PathBuf};

use super::*;
use crate::{
    collision_cache::read_movement_cache,
    collision_scene::CollisionScene,
    commands::{CROUCH, JUMP},
    mover_modifiers::Operation,
};

fn swept_fixture() -> serde_json::Value {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/native-swept-displacement-v1.json"
    ))
    .unwrap();
    assert_eq!(fixture["schema_version"], 1);
    assert_eq!(fixture["case_id"], "native-swept-displacement.synthetic.v1");
    assert_eq!(fixture["evidence"], "synthetic-native");
    fixture
}

#[test]
fn grounded_crouch_release_waits_for_clearance_from_other_actors() {
    #[derive(serde::Deserialize)]
    struct Case {
        stand_height: f64,
        stand_radius: f64,
        crouch_height: f64,
        crouch_radius: f64,
        floor_lift: f64,
        blocker_feet: [[f64; 3]; 2],
    }
    let case: Case = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/actor-stance-clearance-v1.json"
    ))
    .unwrap();
    let settings = MoverSettings {
        stand_height: case.stand_height,
        stand_radius: case.stand_radius,
        crouch_height: case.crouch_height,
        crouch_radius: case.crouch_radius,
        stand_pogo: case.floor_lift,
        crouch_pogo: case.floor_lift,
        ..MoverSettings::default()
    };
    let ground = TriangleIndex::new([crate::collision_index::SceneTriangle {
        vertices: [[-10.0, 0.0, -10.0], [0.0, 0.0, 10.0], [10.0, 0.0, -10.0]],
        mask: 0x18,
        surface: 0,
    }])
    .unwrap();
    let geometry = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    let step = |mover: &mut Mover, frame, buttons, blockers: &[CapsulePose]| {
        mover
            .step_against(
                &ground,
                Command {
                    frame,
                    buttons,
                    ..Command::default()
                },
                0.016,
                blockers,
                |_, _| {},
            )
            .unwrap();
    };
    for feet in case.blocker_feet {
        let blocker = crate::mover_ground::standing_capsule(&settings, feet);
        let mut mover = Mover::new(settings, Arc::clone(&geometry), [0.0; 3], 0, 0x18).unwrap();
        let standing = mover.contact_capsule();
        step(&mut mover, 1, CROUCH, &[]);
        assert!(mover.crouched());
        assert_eq!(mover.posture.ground(), Ground::Standing);
        let crouched = mover.contact_capsule();
        let position = mover.pose().position;
        for frame in 2..=3 {
            step(&mut mover, frame, 0, &[blocker]);
            let actual = mover.contact_capsule();
            assert!(mover.crouched(), "blocker at {feet:?}");
            assert_eq!((actual.radius, actual.top), (crouched.radius, crouched.top));
            assert_eq!(mover.pose().position, position);
            assert_eq!(mover.pose().crouch_frame, None);
            assert!(!mover.needs_owner_correction_at(frame));
        }
        step(&mut mover, 4, 0, &[]);
        let actual = mover.contact_capsule();
        assert!(!mover.crouched());
        assert_eq!((actual.radius, actual.top), (standing.radius, standing.top));
        assert_eq!(mover.pose().position, position);
        assert_eq!(mover.pose().crouch_frame, Some(4));
    }
}

#[test]
fn owner_move_takeoff_keeps_the_first_two_swept_poses() {
    use crate::{collision_index::SceneTriangle, mover_correction::CorrectionHistory};

    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/native-owner-move-takeoff-v1.json"
    ))
    .unwrap();
    let dt = fixture["input"]["dt"].as_f64().unwrap();
    let speed = fixture["input"]["speed"].as_f64().unwrap();
    let target = std::array::from_fn(|i| fixture["input"]["target"][i].as_f64().unwrap());
    let minimum_y = fixture["expected"]["minimum_second_feet_y"]
        .as_f64()
        .unwrap();
    let sample_bits = fixture["expected"]["rising_airborne_sample_bits"]
        .as_u64()
        .unwrap();
    let rays = TriangleIndex::new([SceneTriangle {
        vertices: [[-10.0, 0.0, -10.0], [0.0, 0.0, 10.0], [10.0, 0.0, -10.0]],
        mask: 0x18,
        surface: 0,
    }])
    .unwrap();
    let mut mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(vec![]).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    let key = MoveToKey {
        instance: 1,
        raw: 0,
        activation: 1,
        start_ms: 0,
    };
    mover.set_owner_move(Some((key, target, speed)));
    let mut history = CorrectionHistory::new(1, 1);
    let mut observed = Vec::new();
    for frame in 1..=2 {
        mover
            .step(
                &rays,
                Command {
                    frame,
                    ..Command::default()
                },
                dt,
                |_, _| {},
            )
            .unwrap();
        let pose = mover.pose();
        let probe = mover.last_ground_probe.unwrap();
        assert!(mover.scripted_motion_at(frame));
        history.swept_motion(frame, 16_000);
        assert!(history.record(pose));
        let correction = history.candidate(frame, true).unwrap().pose();
        assert_eq!(correction.position, pose.position);
        assert_eq!(correction.velocity, pose.velocity);
        assert_eq!(correction.flags, pose.flags);
        let sample = sample_movement_flags(&pose).unwrap();
        eprintln!(
            "frame={frame} pre_support={:?} feet={:?} velocity={:?} flags={:#x} sample={sample:#x}",
            probe.hit, pose.position, pose.velocity, pose.flags
        );
        observed.push((probe.hit, pose, sample));
    }
    assert!(
        observed[0].0.is_some(),
        "the cast begins with real floor support"
    );
    assert!(
        observed[1].1.position[1] > minimum_y,
        "the second sweep must not reseat on the old floor"
    );
    assert!(
        observed
            .iter()
            .all(|(_, _, sample)| u64::from(sample & 7) == sample_bits),
        "both committed poses are rising and airborne"
    );
    assert!(observed[1].0.is_none());
}

#[test]
fn owner_move_up_a_supported_slope_stays_standing() {
    use crate::collision_index::SceneTriangle;

    let rays = TriangleIndex::new([SceneTriangle {
        vertices: [[-10.0, -5.0, -10.0], [0.0, 0.0, 10.0], [10.0, 5.0, -10.0]],
        mask: 0x18,
        surface: 0,
    }])
    .unwrap();
    let mut mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(vec![]).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    let key = MoveToKey {
        instance: 1,
        raw: 0,
        activation: 1,
        start_ms: 0,
    };
    mover.set_owner_move(Some((key, [4.0, 2.0, 0.0], 20.0)));
    for frame in 1..=2 {
        mover
            .step(
                &rays,
                Command {
                    frame,
                    ..Command::default()
                },
                0.016,
                |_, _| {},
            )
            .unwrap();
        assert!(mover.last_ground_probe.unwrap().grounded);
        let pose = mover.pose();
        assert!(pose.velocity[1] > 0.0);
        assert!((pose.position[1] - pose.position[0] * 0.5).abs() <= SCRIPT_STEP);
        assert_eq!(sample_movement_flags(&pose).unwrap() & 7, 6);
    }
}

#[test]
fn owner_move_supported_arrival_only_retires_forward_drive() {
    use crate::collision_index::SceneTriangle;

    // Reduced replay of the last 104319 cast: the final pose of a
    // diagonal upward drive reaching the height of a walkable shelf.
    let start = [31.10546875, 12.328125, 15.21875];
    let target = [30.985521803373274, 12.500020027160645, 15.357037517438323];
    for (surface, buttons, initial_y, should_settle) in [
        (0, 0, 0.0, true),
        (0, 0, 4.0, true),
        (0, 0, -4.0, true),
        (1, 0, 0.0, false),
        (0, JUMP, 0.0, false),
    ] {
        let rays = TriangleIndex::new([SceneTriangle {
            vertices: [[27.0, 12.5, 14.0], [31.02, 12.5, 20.0], [31.02, 12.5, 14.0]],
            mask: 0x18,
            surface,
        }])
        .unwrap();
        let mut mover = Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(vec![]).unwrap()),
            start,
            0,
            0x18,
        )
        .unwrap();
        mover.pose.velocity[1] = initial_y;
        let key = MoveToKey {
            instance: 8,
            raw: 5,
            activation: 1,
            start_ms: 0,
        };
        mover.set_owner_move(Some((key, target, 20.0)));
        mover
            .step(
                &rays,
                Command {
                    frame: 1,
                    buttons,
                    ..Command::default()
                },
                0.016,
                |_, _| {},
            )
            .unwrap();
        assert_eq!(
            mover.owner_move_result(1),
            Some((key, MoveOutcome::Arrived))
        );
        let terminal = mover.pose();
        mover.set_owner_move(None);
        mover
            .step(
                &rays,
                Command {
                    frame: 2,
                    ..Command::default()
                },
                0.016,
                |_, _| {},
            )
            .unwrap();
        if should_settle {
            assert_eq!(
                terminal.velocity, [0.0; 3],
                "the arrival sweep consists entirely of drive motion"
            );
            assert_eq!(
                mover.pose().position,
                terminal.position,
                "the first free pose must stay on the shelf"
            );
        } else {
            assert!(
                terminal.velocity[1] > 10.0,
                "unsupported or jump poses retain their drive carry"
            );
        }
    }
}

#[test]
#[ignore = "requires a prepared 104319 Practice Range movement cache"]
fn practice_range_owner_move_replays_last_promoted_arrival() {
    let root = PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
    let cache = read_movement_cache(File::open(root.join("collision/0688.col")).unwrap()).unwrap();
    let ids = BTreeSet::new();
    let scene = CollisionScene::movement_probe(&cache, &ids).unwrap();
    let world = Arc::new(ContactWorld::from_movement_cache(cache, &ids).unwrap());
    let target = [30.985521803373274, 12.500020027160645, 15.357037517438323];
    let key = MoveToKey {
        instance: 8,
        raw: 5,
        activation: 1,
        start_ms: 0,
    };
    let mut mover = Mover::new(
        MoverSettings::default(),
        world,
        [38.00390625, 2.4716796875, 7.30859375],
        -7501,
        0x18,
    )
    .unwrap();
    mover.pose.velocity = [0.0, -4.0634765625, 0.0];
    mover.set_owner_move(Some((key, target, 20.0)));
    let mut arrival = None;
    for frame in 1..=90 {
        mover
            .step(
                scene.triangles(),
                Command {
                    frame,
                    yaw: -7501,
                    pitch: -7047,
                    ..Command::default()
                },
                0.016,
                |_, _| {},
            )
            .unwrap();
        if let Some((_, outcome)) = mover.owner_move_result(frame) {
            assert_eq!(
                outcome,
                MoveOutcome::Arrived,
                "frame {frame}, pose {:?}",
                mover.pose()
            );
            arrival = Some(frame);
            break;
        }
    }
    let frame = arrival.expect("drive must reach the live target");
    let at = mover.pose();
    mover.set_owner_move(None);
    for frame in frame + 1..=frame + 60 {
        mover
            .step(
                scene.triangles(),
                Command {
                    frame,
                    yaw: -7501,
                    pitch: -7047,
                    ..Command::default()
                },
                0.016,
                |_, _| {},
            )
            .unwrap();
    }
    let settled = mover.pose();
    println!(
        "terminal frame={frame} feet={:?} velocity={:?}; settled feet={:?} velocity={:?}",
        at.position, at.velocity, settled.position, settled.velocity
    );
    assert!(
        distance(at.velocity) <= SCRIPT_STEP,
        "drive carry at arrival: {:?}",
        at.velocity
    );
    assert!(distance(std::array::from_fn(|i| settled.position[i] - at.position[i])) <= SCRIPT_STEP);
    assert_eq!(settled.velocity, [0.0; 3]);
    assert_eq!(mover.posture.ground(), Ground::Standing);
}

#[test]
fn swept_displacement_waits_for_one_actual_pose_and_first_pending_request_wins() {
    let fixture = swept_fixture();
    let input = &fixture["input"];
    let due: u32 = input["due_frame"].as_u64().unwrap().try_into().unwrap();
    let delta: [f64; 3] = serde_json::from_value(input["displacement"].clone()).unwrap();
    let displacement = SweptDisplacement::new(delta).unwrap();
    let second = SweptDisplacement::new(
        serde_json::from_value(input["rejected_second_displacement"].clone()).unwrap(),
    )
    .unwrap();
    let rays = TriangleIndex::new([]).unwrap();
    let world = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    let make = || {
        Mover::new(
            MoverSettings {
                gravity_scale: 0.0,
                ..MoverSettings::default()
            },
            Arc::clone(&world),
            [0.0; 3],
            0,
            0x18,
        )
        .unwrap()
    };
    let mut moved = make();
    let mut reference = make();
    let velocity = serde_json::from_value(input["velocity"].clone()).unwrap();
    moved.pose.velocity = velocity;
    reference.pose.velocity = velocity;
    assert!(moved.queue_swept_displacement(due, displacement));
    assert!(!moved.queue_swept_displacement(due, second));
    assert!(moved.has_pending_script_motion());
    for frame in 1..=due + 2 {
        let command = Command {
            frame,
            ..Command::default()
        };
        if frame == due {
            let mut pending = moved.pending_poses(command);
            assert_eq!(
                moved
                    .step_pending(&rays, &mut pending, 0.016, 0, Vec::new, |_, _| {})
                    .unwrap(),
                0
            );
            assert!(moved.has_pending_script_motion());
            assert!(!moved.scripted_motion_at(frame));
        }
        if frame == due + 1 {
            assert!(moved.queue_swept_displacement(frame, second));
            moved.clear_pending_script_motion();
            assert!(!moved.has_pending_script_motion());
            assert!(moved.scripted_motion_at(due));
            assert!(!moved.scripted_motion_at(frame));
        }
        moved.step(&rays, command, 0.016, |_, _| {}).unwrap();
        reference.step(&rays, command, 0.016, |_, _| {}).unwrap();
        let expected = if frame >= due { delta } else { [0.0; 3] };
        assert_eq!(
            moved.pose.position,
            std::array::from_fn(|axis| reference.pose.position[axis] + expected[axis])
        );
        assert_eq!(moved.pose.velocity, reference.pose.velocity);
        assert_eq!(moved.pose.flags, reference.pose.flags);
        assert_eq!(moved.pose.frame, reference.pose.frame);
        assert_eq!(moved.has_pending_script_motion(), frame < due);
        assert_eq!(moved.scripted_motion_at(frame), frame == due);
    }
}

#[test]
fn swept_displacement_marker_excludes_rounded_and_canceled_requests() {
    let rays = TriangleIndex::new([]).unwrap();
    let mut mover = Mover::new(
        MoverSettings {
            gravity_scale: 0.0,
            ..MoverSettings::default()
        },
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    let tiny = SweptDisplacement::new([0.000_001, 0.0, 0.0]).unwrap();
    assert!(mover.queue_swept_displacement(1, tiny));
    mover
        .step(
            &rays,
            Command {
                frame: 1,
                ..Command::default()
            },
            0.016,
            |_, _| {},
        )
        .unwrap();
    assert_eq!(mover.pose.position[0], 0.0);
    assert!(!mover.has_pending_script_motion());
    assert!(!mover.scripted_motion_at(1));
    assert!(mover.queue_swept_displacement(2, SweptDisplacement::new([2.0, 0.0, 0.0]).unwrap()));
    mover.clear_pending_script_motion();
    mover
        .step(
            &rays,
            Command {
                frame: 2,
                ..Command::default()
            },
            0.016,
            |_, _| {},
        )
        .unwrap();
    assert_eq!(mover.pose.position[0], 0.0);
    assert!(!mover.has_pending_script_motion());
    assert!(!mover.scripted_motion_at(2));
}

#[test]
fn posed_batches_sample_actor_capsules_without_empty_or_zero_budget_work() {
    let fixture = swept_fixture();
    let input = &fixture["input"];
    let due: u32 = input["due_frame"].as_u64().unwrap().try_into().unwrap();
    let settings = MoverSettings {
        gravity_scale: 0.0,
        stand_height: input["stand_height"].as_f64().unwrap(),
        stand_radius: input["stand_radius"].as_f64().unwrap(),
        ..MoverSettings::default()
    };
    let blocker = crate::mover_ground::standing_capsule(
        &settings,
        serde_json::from_value(input["actor_feet"].clone()).unwrap(),
    );
    let displacement =
        SweptDisplacement::new(serde_json::from_value(input["wall_displacement"].clone()).unwrap())
            .unwrap();
    let rays = TriangleIndex::new([]).unwrap();
    let mut mover = Mover::new(
        settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    assert!(mover.queue_swept_displacement(due, displacement));
    let mut samples = 0;
    for frame in 1..=due + 1 {
        let command = Command {
            frame,
            ..Command::default()
        };
        let mut pending = mover.pending_poses(command);
        if frame == due {
            mover
                .step_pending(
                    &rays,
                    &mut pending,
                    0.016,
                    0,
                    || {
                        samples += 1;
                        vec![blocker]
                    },
                    |_, _| {},
                )
                .unwrap();
            assert_eq!(samples, frame - 1);
        }
        mover
            .step_pending(
                &rays,
                &mut pending,
                0.016,
                usize::MAX,
                || {
                    samples += 1;
                    vec![blocker]
                },
                |_, _| {},
            )
            .unwrap();
        assert_eq!(samples, frame);
        assert_eq!(mover.scripted_motion_at(frame), frame == due);
    }
    assert!(mover.pose.position[2] > fixture["expected"]["wall_min_z"].as_f64().unwrap());
    assert!(mover.pose.position[2] < fixture["expected"]["wall_max_z"].as_f64().unwrap());
    assert_eq!(mover.contact_capsule(), mover.body.capsule_pose());
    assert!(!mover.has_pending_script_motion());
    let before = mover.pose.position;
    assert!(mover.queue_swept_displacement(due + 2, displacement));
    mover.clear_pending_script_motion();
    let mut pending = mover.pending_poses(Command {
        frame: due + 2,
        ..Command::default()
    });
    mover
        .step_pending(
            &rays,
            &mut pending,
            0.016,
            usize::MAX,
            || {
                samples += 1;
                vec![blocker]
            },
            |_, _| {},
        )
        .unwrap();
    assert_eq!(mover.pose.position, before);
    assert_eq!(samples, due + 2);
    mover
        .step_pending(
            &rays,
            &mut pending,
            0.016,
            usize::MAX,
            || -> Vec<CapsulePose> { panic!("exhausted poses must not sample actor capsules") },
            |_, _| {},
        )
        .unwrap();
}

#[test]
fn regular_momentum_uses_one_actor_snapshot_for_all_recovered_poses() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/native-regular-actor-contact-v1.json"
    ))
    .unwrap();
    assert_eq!(fixture["schema_version"], 1);
    assert_eq!(
        fixture["case_id"],
        "native-regular-actor-contact.synthetic.v1"
    );
    assert_eq!(fixture["evidence"], "synthetic-native");
    let input = &fixture["input"];
    let warmup_frame: u32 = input["warmup_frame"].as_u64().unwrap().try_into().unwrap();
    let final_frame: u32 = input["final_frame"].as_u64().unwrap().try_into().unwrap();
    let dt = input["dt"].as_f64().unwrap();
    let settings = MoverSettings {
        gravity_scale: 0.0,
        decel_air_per_speed: 0.0,
        stand_height: input["stand_height"].as_f64().unwrap(),
        stand_radius: input["stand_radius"].as_f64().unwrap(),
        ..MoverSettings::default()
    };
    let blocker = crate::mover_ground::standing_capsule(
        &settings,
        serde_json::from_value(input["actor_feet"].clone()).unwrap(),
    );
    let rays = TriangleIndex::new([]).unwrap();
    let world = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    let make = || Mover::new(settings, Arc::clone(&world), [0.0; 3], 0, 0x18).unwrap();
    let mut blocked = make();
    let mut free = make();
    for mover in [&mut blocked, &mut free] {
        mover
            .step(
                &rays,
                Command {
                    frame: warmup_frame,
                    ..Command::default()
                },
                dt,
                |_, _| {},
            )
            .unwrap();
        mover.pose.velocity = serde_json::from_value(input["velocity"].clone()).unwrap();
    }
    let command = Command {
        frame: final_frame,
        ..Command::default()
    };
    let mut pending = blocked.pending_poses(command);
    assert_eq!(
        pending.len(),
        fixture["expected"]["posed_frames"].as_u64().unwrap() as usize
    );
    blocked
        .step_pending(
            &rays,
            &mut pending,
            dt,
            0,
            || -> Vec<CapsulePose> { panic!("zero pose budget must not sample actors") },
            |_, _| {},
        )
        .unwrap();
    let mut samples = 0;
    let mut posed = 0;
    blocked
        .step_pending(
            &rays,
            &mut pending,
            dt,
            usize::MAX,
            || {
                samples += 1;
                vec![blocker]
            },
            |mover, command| {
                posed += 1;
                assert!(
                    mover.pose.position[2] < fixture["expected"]["maximum_z"].as_f64().unwrap()
                );
                assert!(!mover.scripted_motion_at(command.frame));
            },
        )
        .unwrap();
    free.step(&rays, command, dt, |_, _| {}).unwrap();
    assert_eq!(
        samples,
        fixture["expected"]["sample_count"].as_u64().unwrap()
    );
    assert_eq!(posed, fixture["expected"]["posed_frames"].as_u64().unwrap());
    assert!(blocked.pose.position[2] > fixture["expected"]["minimum_z"].as_f64().unwrap());
    assert!(free.pose.position[2] > fixture["expected"]["maximum_z"].as_f64().unwrap());
    assert!(!blocked.has_pending_script_motion());
}

fn swept_wall_world(input: &serde_json::Value, category: u16) -> Arc<ContactWorld> {
    use crate::{
        collision_cache::{Mesh, Triangle},
        contact_mesh::ContactMesh,
        contact_world::{StaticGeometry, StaticShape},
    };

    let wall = Mesh {
        vertices: serde_json::from_value(input["wall_vertices"].clone()).unwrap(),
        triangles: input["wall_triangles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|corners| Triangle {
                corners: serde_json::from_value(corners.clone()).unwrap(),
                wings: [-1; 3],
                mask: category,
                surface: 0,
            })
            .collect(),
    };
    let mesh = ContactMesh::new(wall, [1.0; 3], u16::MAX).unwrap();
    let shape = StaticShape::new(StaticGeometry::Mesh(Arc::new(mesh)), None).unwrap();
    Arc::new(ContactWorld::new(vec![shape]).unwrap())
}

#[test]
fn scripted_relocation_and_teleport_require_a_clear_destination() {
    let fixture = swept_fixture();
    let input = &fixture["input"];
    let category = u16::try_from(input["category"].as_u64().unwrap()).unwrap();
    let settings = MoverSettings {
        gravity_scale: 0.0,
        stand_height: input["stand_height"].as_f64().unwrap(),
        stand_radius: input["stand_radius"].as_f64().unwrap(),
        ..MoverSettings::default()
    };
    let destination = serde_json::from_value(input["wall_displacement"].clone()).unwrap();
    let blocker = crate::mover_ground::standing_capsule(&settings, destination);
    let relocation = Relocation::new(destination).unwrap();
    let rays = TriangleIndex::new([]).unwrap();
    for motion in [
        ScriptedMotion::Relocate(relocation),
        ScriptedMotion::Teleport(relocation),
    ] {
        let mut mover = Mover::new(
            settings,
            swept_wall_world(input, category),
            [0.0; 3],
            0,
            category,
        )
        .unwrap();
        assert!(mover.queue_scripted_motion(2, motion));
        assert!(!mover.queue_swept_displacement(2, SweptDisplacement::new(destination).unwrap()));
        for frame in 1..=4 {
            if frame == 3 {
                assert!(mover.queue_scripted_motion(frame, motion));
            }
            let blockers = if frame < 3 {
                std::slice::from_ref(&blocker)
            } else {
                &[]
            };
            mover
                .step_against(
                    &rays,
                    Command {
                        frame,
                        ..Command::default()
                    },
                    0.016,
                    blockers,
                    |_, _| {},
                )
                .unwrap();
            assert_eq!(mover.has_pending_script_motion(), frame == 1);
            assert_eq!(mover.scripted_motion_at(frame), frame == 3);
            assert_eq!(
                mover.pose.position,
                if frame < 3 { [0.0; 3] } else { destination }
            );
        }
    }
}

#[test]
fn elevated_hostile_capsule_does_not_push_the_owner_into_a_neighbor() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/hostile-capsule-glance-v1.json"
    ))
    .unwrap();
    let input = &fixture["vertical_clearance"];
    let feet = |key: &str| serde_json::from_value::<[f64; 3]>(input[key].clone()).unwrap();
    let settings = MoverSettings {
        gravity_scale: 0.0,
        stand_radius: 0.5,
        stand_height: 2.0,
        stand_pogo: 0.5,
        ..MoverSettings::default()
    };
    let geometry = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    let rays = TriangleIndex::new([]).unwrap();
    let elevated = crate::mover_ground::standing_capsule(&settings, feet("elevated"));
    let neighbor = crate::mover_ground::standing_capsule(&settings, feet("neighbor"));
    for blockers in [[elevated, neighbor], [neighbor, elevated]] {
        let mut owner = Mover::new(settings, Arc::clone(&geometry), [0.0; 3], 0, 0x18).unwrap();
        assert!(elevated.bounds().low[1] > owner.contact_capsule().bounds().high[1]);
        let command = Command {
            frame: 1,
            ..Command::default()
        };
        owner
            .step_against(&rays, command, 0.016, &blockers, |_, _| {})
            .unwrap();
        assert_eq!(owner.pose().position, [0.0; 3]);
        assert!(!owner.needs_owner_correction_at(command.frame));
    }

    let support = crate::mover_ground::standing_capsule(&settings, [0.0; 3]);
    let crown = f64::from(support.bounds().high[1]);
    let mut owner = Mover::new(settings, geometry, [0.0, crown, 0.0], 0, 0x18).unwrap();
    owner
        .step_against(
            &rays,
            Command {
                frame: 1,
                ..Command::default()
            },
            0.016,
            &[support],
            |_, _| {},
        )
        .unwrap();
    assert_eq!(owner.pose().position, [0.0, crown, 0.0]);
    assert!(owner.needs_owner_correction_at(1));
}

#[test]
fn repeated_hostile_contact_holds_the_boundary_and_allows_a_glance() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/hostile-capsule-glance-v1.json"
    ))
    .unwrap();
    let input = &fixture["held_contact"];
    let dt = input["step_seconds"].as_f64().unwrap();
    let tolerance = input["tolerance"].as_f64().unwrap();
    let actor_feet: [f64; 3] = serde_json::from_value(input["actor_feet"].clone()).unwrap();
    let speed = input["normal_speed"].as_f64().unwrap();
    let tangent = input["tangent_speed"].as_f64().unwrap();
    let head_on = u32::try_from(input["head_on_frames"].as_u64().unwrap()).unwrap();
    let glance = u32::try_from(input["glance_frames"].as_u64().unwrap()).unwrap();
    let settings = MoverSettings {
        gravity_scale: 0.0,
        decel_air_base: 0.0,
        decel_air_per_speed: 0.0,
        ..MoverSettings::default()
    };
    let actor = crate::mover_ground::standing_capsule(&settings, actor_feet);
    let rays = TriangleIndex::new([]).unwrap();
    let mut mover = Mover::new(
        settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    let combined_radius = f64::from(mover.contact_capsule().radius + actor.radius);
    let mut previous = 0.0;
    for frame in 1..=head_on + glance {
        let vn = if frame <= head_on { 0.0 } else { tangent };
        mover.queue_velocity_change(frame, VelocityChange::SetVelocity([vn, 0.0, speed]));
        mover
            .step_against(
                &rays,
                Command {
                    frame,
                    ..Command::default()
                },
                dt,
                &[actor],
                |_, _| {},
            )
            .unwrap();
        let [x, _, z] = mover.pose().position;
        let distance = (x - actor_feet[0]).hypot(z - actor_feet[2]);
        assert!(
            distance >= combined_radius - tolerance,
            "frame {frame} separation {distance}"
        );
        if frame <= head_on {
            assert!(
                z >= previous - tolerance,
                "frame {frame} moved back {previous} to {z}"
            );
        }
        if frame == head_on {
            assert!(
                distance <= combined_radius + 0.02,
                "stopped short: {distance}"
            );
        }
        previous = z;
    }
    assert!(mover.pose().position[0] > 0.1);
}

#[test]
fn elevated_actor_with_clearance_does_not_push_the_owner_sideways() {
    let rays = TriangleIndex::new([]).unwrap();
    let settings = MoverSettings {
        gravity_scale: 0.0,
        ..MoverSettings::default()
    };
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/movement-contact-participation-v1.json"
    ))
    .unwrap();
    let case = &fixture["input"]["elevated_enemy_capsules"];
    let feet: [f64; 3] = serde_json::from_value(case["owner_feet"].clone()).unwrap();
    let origins: Vec<[f32; 3]> = serde_json::from_value(case["blocker_origins"].clone()).unwrap();
    let world = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    for position in origins {
        let mut owner = Mover::new(settings, Arc::clone(&world), feet, 0, 0x18).unwrap();
        let pose = owner.contact_capsule();
        let blocker = CapsulePose { position, ..pose };
        assert!(
            crate::contact_round::capsule_capsule(pose.world_capsule(), blocker.world_capsule())
                .points()
                .is_empty()
        );
        owner
            .step_against(
                &rays,
                Command {
                    frame: 1,
                    ..Default::default()
                },
                0.016,
                &[blocker],
                |_, _| {},
            )
            .unwrap();
        assert_eq!(owner.pose().position[0], feet[0], "blocker {position:?}");
        assert!(!owner.needs_owner_correction_at(1));
    }
}

#[test]
fn effective_character_collision_controls_sweeps_and_regular_motion() {
    let fixture = swept_fixture();
    let input = &fixture["input"];
    let category: u16 = input["category"].as_u64().unwrap().try_into().unwrap();
    let settings = MoverSettings {
        gravity_scale: 0.0,
        decel_air_base: 0.0,
        decel_air_per_speed: 0.0,
        stand_height: input["stand_height"].as_f64().unwrap(),
        stand_radius: input["stand_radius"].as_f64().unwrap(),
        ..MoverSettings::default()
    };
    let world = swept_wall_world(input, category);
    let rays = TriangleIndex::new([]).unwrap();
    let wall_z = fixture["expected"]["wall_max_z"].as_f64().unwrap();
    let actor_z = wall_z / 2.0;
    let blocker = crate::mover_ground::standing_capsule(&settings, [0.0, 0.0, actor_z]);
    let delta = [0.0, 0.0, wall_z * 2.0];
    let dt = 0.25;
    let collision_disabled = BTreeMap::from([(
        ModifierKey {
            instance: 1,
            state: 1,
            slot: 0,
        },
        Modifier {
            index: crate::mover_modifiers::COLLISION,
            operation: Operation::Set,
            value: 0.0,
            priority: 0.0,
        },
    )]);

    for swept in [false, true] {
        let mut mover = Mover::new(settings, Arc::clone(&world), [0.0; 3], 0, category).unwrap();
        let start = mover.body.position();
        for (frame, collides) in [(1, true), (2, false), (3, true)] {
            // Reset position to exercise each interval against the same
            // blockers while keeping the real command and modifier clocks.
            mover.pose.position = [0.0; 3];
            mover.body = mover.body.fresh_at(start);
            mover.pose.velocity = [0.0; 3];
            if swept {
                assert!(
                    mover.queue_swept_displacement(frame, SweptDisplacement::new(delta).unwrap())
                );
            } else {
                mover.queue_velocity_change(
                    frame,
                    VelocityChange::Delta(delta.map(|axis| axis / dt)),
                );
            }
            mover
                .step_against(
                    &rays,
                    Command {
                        frame,
                        ..Command::default()
                    },
                    dt,
                    &[blocker],
                    |_, _| {},
                )
                .unwrap();
            let z = mover.pose.position[2];
            let range = if collides {
                0.0..actor_z
            } else {
                actor_z..wall_z
            };
            assert!(
                range.contains(&z) && z > range.start,
                "frame {frame}, swept {swept}, z {z}"
            );
            assert_eq!(mover.scripted_motion_at(frame), swept);
            if frame == 1 {
                mover.track_modifiers(frame, &collision_disabled);
            } else if frame == 2 {
                mover.track_modifiers(frame, &BTreeMap::new());
            }
        }
    }
}

#[test]
fn swept_displacement_uses_the_existing_capsule_without_clipping_velocity() {
    let fixture = swept_fixture();
    let input = &fixture["input"];
    let category: u16 = input["category"].as_u64().unwrap().try_into().unwrap();
    let mut mover = Mover::new(
        MoverSettings {
            stand_height: input["stand_height"].as_f64().unwrap(),
            stand_radius: input["stand_radius"].as_f64().unwrap(),
            ..MoverSettings::default()
        },
        swept_wall_world(input, category),
        [0.0; 3],
        8192,
        category,
    )
    .unwrap();
    mover.pose.velocity = serde_json::from_value(input["velocity"].clone()).unwrap();
    mover.pose.pitch = -2048;
    let before = mover.pose();
    let displacement =
        SweptDisplacement::new(serde_json::from_value(input["wall_displacement"].clone()).unwrap())
            .unwrap();
    mover
        .apply_swept_displacement(displacement, 0.016, &[])
        .unwrap();
    let after = mover.pose();
    assert!(after.position[2] > fixture["expected"]["wall_min_z"].as_f64().unwrap());
    assert!(after.position[2] < fixture["expected"]["wall_max_z"].as_f64().unwrap());
    assert_eq!(after.velocity, before.velocity);
    assert_eq!(
        (after.yaw, after.pitch, after.flags),
        (before.yaw, before.pitch, before.flags)
    );
    let lift = pogo(&mover.base, mover.posture.crouched()) as f32 + mover.posture.spring_offset();
    assert_eq!(
        mover.body.position(),
        [
            after.position[0] as f32,
            (after.position[1] + f64::from(lift)) as f32,
            after.position[2] as f32,
        ]
    );
    mover
        .apply_swept_displacement(displacement, 0.016, &[])
        .unwrap();
    let tolerance = fixture["expected"]["repeated_block_tolerance"]
        .as_f64()
        .unwrap();
    assert!((mover.pose.position[2] - after.position[2]).abs() <= tolerance);
    assert_eq!(mover.pose.velocity, before.velocity);
}

#[test]
fn velocity_changes_are_ordered_once_and_wait_for_their_pose() {
    let rays = TriangleIndex::new([]).unwrap();
    let mut mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    let mut reference = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    for frame in 1..=4 {
        let command = Command {
            frame,
            ..Default::default()
        };
        if frame == 3 {
            reference.pose.velocity[0] = 3.0;
            reference.pose.velocity[2] = 4.0;
        }
        mover
            .step(&rays, command, 0.016, |mover, command| {
                if command.frame == 1 {
                    mover.queue_velocity_change(3, VelocityChange::Delta([6.0, 0.0, 8.0]));
                    mover.queue_velocity_change(3, VelocityChange::HorizontalCap(5.0));
                    mover.queue_velocity_change(3, VelocityChange::Delta([f64::NAN, 0.0, 0.0]));
                }
            })
            .unwrap();
        reference.step(&rays, command, 0.016, |_, _| {}).unwrap();
        assert_eq!(mover.pose(), reference.pose());
    }
    assert!(mover.velocity_changes.is_empty());
    let mut velocity = [6.0, 7.0, 8.0];
    VelocityChange::HorizontalCap(5.0).apply(&mut velocity);
    assert_eq!(velocity, [3.0, 7.0, 4.0]);
    assert!(!VelocityChange::HorizontalCap(-1.0).valid());
}

#[test]
fn vertical_impulse_leaves_supported_ground_at_the_due_pose() {
    use crate::collision_index::SceneTriangle;

    let contract: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/script-vertical-velocity-impulse-v1.json"
    ))
    .unwrap();
    let input = &contract["input"];
    let expected = &contract["expected"];
    let change = VelocityChange::VerticalImpulse {
        vertical: input["vertical_reset"].as_f64().unwrap(),
        delta: serde_json::from_value(input["delta"].clone()).unwrap(),
    };
    let mut velocity: [f64; 3] = serde_json::from_value(input["prior_velocity"].clone()).unwrap();
    let before_physics: [f64; 3] =
        serde_json::from_value(expected["velocity_before_ground_and_gravity"].clone()).unwrap();
    assert!(change.valid());
    assert!(change.apply(&mut velocity));
    assert_eq!(velocity, before_physics);

    let extreme = f64::from(f32::MAX);
    let overflow = VelocityChange::VerticalImpulse {
        vertical: 2.0,
        delta: [extreme, 8.0, 1.0],
    };
    velocity = [extreme, -4.0, -1.5];
    assert!(overflow.valid());
    assert!(!overflow.apply(&mut velocity));
    assert_eq!(velocity, [extreme, -4.0, -1.5]);

    let rays = TriangleIndex::new([SceneTriangle {
        vertices: [[-10.0, 0.0, -10.0], [0.0, 0.0, 20.0], [10.0, 0.0, -10.0]],
        mask: 0x18,
        surface: 0,
    }])
    .unwrap();
    let mut mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    let source = input["frame"].as_u64().unwrap() as u32;
    let due = expected["apply_frame"].as_u64().unwrap() as u32;
    mover.queue_velocity_change(due, change);
    let mut step = |frame| {
        mover
            .step(
                &rays,
                Command {
                    frame,
                    ..Default::default()
                },
                0.016,
                |_, _| {},
            )
            .unwrap();
        mover.pose()
    };
    let grounded = step(source);
    assert_eq!(grounded.flags & IN_AIR, 0);
    let lifted = step(due);
    assert_ne!(lifted.flags & IN_AIR, 0);
    assert!(lifted.position[1] > grounded.position[1]);
    assert!(lifted.velocity[1] > 0.0);
    let next = step(due + 1);
    assert!(next.position[1] > lifted.position[1]);
    assert!(next.velocity[1] < lifted.velocity[1]);
    assert!(mover.velocity_changes.is_empty());
}

#[test]
fn directional_modifier_changes_live_motion_without_changing_input_records() {
    let rays = TriangleIndex::new([]).unwrap();
    let world = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    let make_mover = || {
        Mover::new(
            MoverSettings::default(),
            Arc::clone(&world),
            [0.0; 3],
            0,
            0x18,
        )
        .unwrap()
    };
    let mut modified = make_mover();
    let mut reference = make_mover();
    modified.track_modifiers(
        0,
        &BTreeMap::from([(
            ModifierKey {
                instance: 1,
                state: 1,
                slot: 0,
            },
            Modifier {
                index: 17,
                operation: Operation::Multiply,
                value: 0.5,
                priority: 0.0,
            },
        )]),
    );
    for frame in 1..=20 {
        let mut command = Command {
            frame,
            forward: 126,
            ..Command::default()
        };
        modified.step(&rays, command, 0.016, |_, _| {}).unwrap();
        command.forward = 63;
        reference.step(&rays, command, 0.016, |_, _| {}).unwrap();
        assert_eq!(modified.pose().position, reference.pose().position);
        assert_eq!(modified.pose().velocity, reference.pose().velocity);
        assert_eq!(modified.pose().throttles, [0, 126]);
        assert_eq!(modified.pose().input_throttles, [0, 126]);
    }
    assert!(modified.pose().position[2] > 0.0);
}

#[test]
fn owner_movement_sample_covers_fresh_and_live_poses() {
    let mut pose = Movement::default();
    assert_eq!(sample_movement_flags(&pose), Some(1 << 1));

    pose.frame = Some(20);
    assert_eq!(sample_movement_flags(&pose), Some(1 << 1));
    pose.flags = CROUCHED | NOT_GROUND_UNDER;
    assert_eq!(
        sample_movement_flags(&pose),
        Some((1 << 1) | (1 << 6) | (1 << 9))
    );
    pose.flags = JUMPED;
    pose.velocity = [0.0, 2.0, 0.0];
    pose.throttles = [0, -127];
    assert_eq!(
        sample_movement_flags(&pose),
        Some(1 | (1 << 2) | (1 << 4) | (1 << 5) | (1 << 11))
    );
    pose.flags = 0x800000;
    pose.velocity[1] = -2.0;
    pose.throttles = [0; 2];
    assert_eq!(sample_movement_flags(&pose), Some(1 | (1 << 3) | (1 << 4)));
    pose.flags |= 0x80;
    assert_eq!(sample_movement_flags(&pose), None);
}

#[test]
fn scripted_drive_endings_follow_the_reference_threshold_rule() {
    // Reviewer (1) + (3) on the mover alone. The production loop feeds
    // the drive from the live state each pose (`stage_scripted_motion`)
    // and drops it once a terminal was consumed; the mover itself keeps
    // no self-clearing state. Rules mirrored from `_move_to`
    // (mover.py:215, 942-946, 1502-1536): a pose that keeps closing the
    // line — a graze along a face included — keeps the drive, only a
    // pose that closes less than half a quantisation ends it (Blocked,
    // routed and plug-tested in `move_to.rs`), arrival within the
    // quantisation ends it (Arrived), and a drive too slow to cover one
    // quantisation this pose is dropped without an ending, velocity
    // zeroed. The reviewer's "stalled near an obstruction without
    // terminal" hypothesis is REFUTED for the graze: the old
    // `1 mm / 10 %` shortfall rule called the FIRST grazing pose
    // Blocked (measured before this rule change: every pull against
    // sloped geometry aborted at once), and the climb below now ends in
    // a single Arrived after sliding the whole face. A head-on press
    // against a single flat quad behaves fixture-dependently in this
    // port (skin creep / one-sided winding); that regime is closed on
    // the authored graph side (gate Wait / scope exit / kill) and its
    // solver-level forensics is a separate concern from the drive rule.
    use crate::{
        collision_cache::{Mesh, Triangle},
        contact_mesh::ContactMesh,
        contact_world::{StaticGeometry, StaticShape},
    };
    let step = MoveToKey {
        instance: 1,
        raw: 0,
        activation: 1,
        start_ms: 0,
    };
    // A 30-degree slope under the feet rising toward -y: a drive into
    // it grazes upward and reaches the destination above the edge.
    let wall = Mesh {
        vertices: vec![
            [-20.0, -10.0, 7.77],
            [-20.0, 10.0, -3.77],
            [20.0, -10.0, 7.77],
            [20.0, 10.0, -3.77],
        ],
        triangles: vec![
            Triangle {
                corners: [0, 1, 2],
                wings: [-1, 3, -1],
                mask: 0x18,
                surface: 0,
            },
            Triangle {
                corners: [3, 2, 1],
                wings: [-1, 0, -1],
                mask: 0x18,
                surface: 0,
            },
        ],
    };
    let mesh = ContactMesh::new(wall, [1.0; 3], u16::MAX).unwrap();
    let shape = StaticShape::new(StaticGeometry::Mesh(Arc::new(mesh)), None).unwrap();
    let world = Arc::new(ContactWorld::new(vec![shape]).unwrap());
    let rays = TriangleIndex::new([]).unwrap();
    let neutral = || Command {
        frame: 9,
        ..Command::default()
    };
    let mut mover = Mover::new(
        MoverSettings::default(),
        Arc::clone(&world),
        [0.0, -9.4, 7.4],
        0,
        0x18,
    )
    .unwrap();
    let destination = [0.0, -6.0, 12.0];
    mover.set_owner_move(Some((step, destination, 8.0)));
    let mut endings = Vec::new();
    for _ in 0..400 {
        mover.step(&rays, neutral(), 0.025, |_, _| {}).unwrap();
        // Reviewer (1) follow-up: each moved drive pose marks the frame
        // as scripted motion for the owner's correction window.
        assert!(mover.scripted_motion_at(9));
        if let Some((_, outcome)) = mover.owner_move_result(9) {
            endings.push(outcome);
            // The live state ends; staging re-derives None from now on.
            mover.set_owner_move(None);
            break;
        }
    }
    assert_eq!(
        endings,
        vec![MoveOutcome::Arrived],
        "grazing keeps driving to the destination, pose {:?}",
        mover.pose.position
    );
    assert!(
        mover.pose.position[2] > 11.0,
        "the graze climbed over the face, pose {:?}",
        mover.pose.position
    );
    // Degenerate pose: a drive too slow to cover a quantisation step
    // drops without an ending; the driven velocity reads zero (there is
    // no fractional world-target progress kept between poses).
    let mut slow = Mover::new(
        MoverSettings::default(),
        Arc::clone(&world),
        [0.0, -9.4, 7.4],
        0,
        0x18,
    )
    .unwrap();
    slow.set_owner_move(Some((step, destination, 0.0001)));
    slow.step(&rays, neutral(), 0.025, |_, _| {}).unwrap();
    assert_eq!(
        slow.owner_move_result(9),
        None,
        "no ending on a dropped drive"
    );
    assert_eq!(
        slow.pose.velocity,
        [0.0, 0.0, 0.0],
        "the drop zeroes the driven velocity"
    );
    // The dropped drive is ordinary motion, not scripted motion: the
    // owner's correction window must not open on this frame (the
    // pre-fix `owner_move.is_some()` marked it anyway).
    assert!(
        !slow.scripted_motion_at(9),
        "a dt-discarded drive must not mark a scripted-motion frame"
    );
}

#[test]
fn ground_probe_and_contact_normals_are_recorded_read_only() {
    use crate::{
        collision_cache::{Mesh, Triangle},
        collision_index::SceneTriangle,
        contact_mesh::ContactMesh,
        contact_world::{StaticGeometry, StaticShape},
    };

    let floor_tris = [
        SceneTriangle {
            vertices: [[-10.0, 0.0, -10.0], [-10.0, 0.0, 10.0], [10.0, 0.0, 10.0]],
            mask: 0x18,
            surface: 0,
        },
        SceneTriangle {
            vertices: [[10.0, 0.0, 10.0], [10.0, 0.0, -10.0], [-10.0, 0.0, -10.0]],
            mask: 0x18,
            surface: 0,
        },
    ];
    let rays = TriangleIndex::new(floor_tris).unwrap();
    let wall = Mesh {
        vertices: vec![
            [-5.0, 0.0, 1.0],
            [-5.0, 4.0, 1.0],
            [5.0, 0.0, 1.0],
            [5.0, 4.0, 1.0],
        ],
        triangles: vec![
            Triangle {
                corners: [0, 1, 2],
                wings: [-1, 3, -1],
                mask: 0x18,
                surface: 0,
            },
            Triangle {
                corners: [3, 2, 1],
                wings: [-1, 0, -1],
                mask: 0x18,
                surface: 0,
            },
        ],
    };
    let mesh = ContactMesh::new(wall, [1.0; 3], u16::MAX).unwrap();
    let shape = StaticShape::new(StaticGeometry::Mesh(Arc::new(mesh)), None).unwrap();
    let world = Arc::new(ContactWorld::new(vec![shape]).unwrap());
    let mut mover = Mover::new(MoverSettings::default(), world, [0.0, 0.0, 0.0], 0, 0x18).unwrap();
    assert!(mover.debug_ground_probe(42).is_none());

    let mut hit_wall = false;
    let mut last_frame = 0;
    for frame in 1..=30 {
        last_frame = frame;
        let command = Command {
            frame,
            forward: 127,
            ..Command::default()
        };
        mover.step(&rays, command, 0.016, |_, _| {}).unwrap();
        let probe = mover.debug_ground_probe(42).unwrap();
        assert_eq!(probe.entity, 42);
        assert_eq!(probe.tick, frame);
        assert!(probe.grounded);
        assert_eq!(probe.normal, Some([0.0, 1.0, 0.0]));
        let normals: Vec<_> = mover.debug_contact_normals(42).collect();
        assert!(normals.len() <= orpheus_core::motion::MAX_DEBUG_MOVER_NORMALS);
        if normals.iter().any(|contact| {
            contact.entity == 42 && contact.tick == frame && contact.normal[2] < -0.5
        }) {
            hit_wall = true;
        }
    }
    assert!(hit_wall, "expected wall contact normal against Z=1 wall");
    assert!(last_frame == 30);
}

#[test]
fn blocked_profile_change_keeps_the_active_capsule_and_can_retry() {
    use crate::{
        contact_round::{RoundShape, Sphere},
        contact_world::{StaticGeometry, StaticShape},
    };

    let obstacle = StaticShape::new(
        StaticGeometry::Round {
            shape: RoundShape::Sphere(Sphere {
                center: [0.9, 1.4, 0.0],
                radius: 0.2,
            }),
            mask: 0x18,
        },
        None,
    )
    .unwrap();
    let world = Arc::new(ContactWorld::new(vec![obstacle]).unwrap());
    let base = MoverSettings::default();
    let wider = MoverSettings {
        stand_radius: 1.0,
        ..base
    };
    let mut mover = Mover::new(base, world, [0.0; 3], 0, 0x18).unwrap();
    let initial = mover.contact_capsule();
    mover.set_mover_override(Some(wider));
    assert_eq!(mover.contact_capsule(), initial);
    assert_eq!(mover.mover_override, None);
    mover.pose.position[0] = -3.0;
    mover
        .body
        .teleport(mover.capsule_origin(mover.pose.position));
    mover.set_mover_override(Some(wider));
    assert_eq!(mover.contact_capsule().radius, 1.0);
    assert_eq!(mover.mover_override, Some(wider));
}

#[test]
fn mover_override_resizes_capsule_and_lands_cleanly_under_piledriver_slam() {
    use crate::{
        collision_cache::{Mesh, Triangle},
        collision_index::SceneTriangle,
        contact_mesh::ContactMesh,
        contact_world::{StaticGeometry, StaticShape},
    };

    let floor = TriangleIndex::new([
        SceneTriangle {
            vertices: [[-20.0, 0.0, -20.0], [-20.0, 0.0, 20.0], [20.0, 0.0, 20.0]],
            mask: 0x18,
            surface: 0,
        },
        SceneTriangle {
            vertices: [[20.0, 0.0, 20.0], [20.0, 0.0, -20.0], [-20.0, 0.0, -20.0]],
            mask: 0x18,
            surface: 0,
        },
    ])
    .unwrap();
    let floor_mesh = Mesh {
        vertices: vec![
            [-20.0, 0.0, -20.0],
            [-20.0, 0.0, 20.0],
            [20.0, 0.0, -20.0],
            [20.0, 0.0, 20.0],
        ],
        triangles: vec![
            Triangle {
                corners: [0, 1, 2],
                wings: [-1, 3, -1],
                mask: 0x18,
                surface: 0,
            },
            Triangle {
                corners: [3, 2, 1],
                wings: [-1, 0, -1],
                mask: 0x18,
                surface: 0,
            },
        ],
    };
    let mesh = ContactMesh::new(floor_mesh, [1.0; 3], u16::MAX).unwrap();
    let shape = StaticShape::new(StaticGeometry::Mesh(Arc::new(mesh)), None).unwrap();
    let world = Arc::new(ContactWorld::new(vec![shape]).unwrap());
    let crab = MoverSettings {
        stand_height: 2.0,
        stand_radius: 0.7,
        stand_pogo: 0.5,
        ..MoverSettings::default()
    };
    let ball = MoverSettings {
        stand_height: 2.0,
        stand_radius: 0.5,
        stand_pogo: 1.0,
        run_forward: 10.0,
        run_backward: 10.0,
        run_strafe: 10.0,
        ..MoverSettings::default()
    };
    let mut mover = Mover::new(crab, world, [0.0, 6.0, 0.0], 0, 0x18).unwrap();
    // Switch into Ball MoverProfile override while airborne (like Ctrl Piledriver).
    mover.set_mover_override(Some(ball));
    assert!(
        (mover.contact_capsule().radius - 0.5).abs() < 1e-4,
        "mover override must resize collision capsule to ball radius"
    );
    let slam = BTreeMap::from([
        (
            ModifierKey {
                instance: 1,
                state: 3,
                slot: 0,
            },
            Modifier {
                index: 34,
                operation: Operation::Set,
                value: -98.0,
                priority: 99.0,
            },
        ),
        (
            ModifierKey {
                instance: 1,
                state: 3,
                slot: 1,
            },
            Modifier {
                index: 33,
                operation: Operation::Set,
                value: 0.0,
                priority: 99.0,
            },
        ),
    ]);
    for frame in 2..=60u32 {
        mover.track_modifiers(frame, &slam);
        let cmd = Command {
            frame,
            ..Command::default()
        };
        mover
            .step(&floor, cmd, 0.016, |_, _| {})
            .expect("piledriver slam step");
    }
    assert_eq!(
        mover.pose().flags & crate::mover_posture::IN_AIR,
        0,
        "ball override slam must clear IN_AIR cleanly on floor impact"
    );
    assert!(
        mover.pose().position[1].abs() < 0.05,
        "ball override feet must rest on floor y=0, got {}",
        mover.pose().position[1]
    );
}

#[test]
fn status_velocity_reset_precedes_same_frame_combat_impulse() {
    let mut queue = Vec::new();
    Mover::push_merged_velocity_change(&mut queue, 10, VelocityChange::Impulse([2.0, 11.0, 0.0]));
    Mover::push_status_velocity_change(
        &mut queue,
        10,
        VelocityChange::SetAxisSpeed {
            axis: VelocityAxis::Vertical,
            value: 0.0,
        },
    );
    Mover::push_status_velocity_change(
        &mut queue,
        10,
        VelocityChange::SetAxisSpeed {
            axis: VelocityAxis::Horizontal,
            value: 0.0,
        },
    );
    let mut velocity = [-6.0, -4.0, 3.0];
    for (_, change) in queue {
        change.apply(&mut velocity);
    }
    assert_eq!(
        velocity,
        [2.0, 11.0, 0.0],
        "same-frame status velocity resets must clear prior velocity before combat knockback"
    );
}

#[test]
fn surface_target_mode_climbs_high_ground_ledge() {
    use crate::{
        collision_cache::{Mesh, Triangle},
        collision_index::SceneTriangle,
        contact_mesh::ContactMesh,
        contact_world::{StaticGeometry, StaticShape},
        script_init::SurfaceTargetMode,
    };

    // Low floor at y=0 (z in [-20, 2]), vertical ledge wall at z=2 (y in [0, 4]),
    // and high platform at y=4 (z in [2, 20]).
    let verts = vec![
        // Low floor y=0
        [-10.0, 0.0, -20.0],
        [-10.0, 0.0, 2.0],
        [10.0, 0.0, -20.0],
        [10.0, 0.0, 2.0],
        // Vertical ledge wall z=2, y=0..4
        [-10.0, 0.0, 2.0],
        [-10.0, 4.0, 2.0],
        [10.0, 0.0, 2.0],
        [10.0, 4.0, 2.0],
        // High platform y=4, z=2..20
        [-10.0, 4.0, 2.0],
        [-10.0, 4.0, 20.0],
        [10.0, 4.0, 2.0],
        [10.0, 4.0, 20.0],
    ];
    let tris = [
        [0usize, 1, 2],
        [3, 2, 1],
        [4, 5, 6],
        [7, 6, 5],
        [8, 9, 10],
        [11, 10, 9],
    ];
    let indexed: Vec<SceneTriangle> = tris
        .iter()
        .map(|&[a, b, c]| SceneTriangle {
            vertices: [
                verts[a].map(f64::from),
                verts[b].map(f64::from),
                verts[c].map(f64::from),
            ],
            mask: 0x18,
            surface: 0,
        })
        .collect();
    let rays = TriangleIndex::new(indexed).unwrap();
    let mesh_data = Mesh {
        vertices: verts,
        triangles: tris
            .iter()
            .map(|&[a, b, c]| Triangle {
                corners: [a as i32, b as i32, c as i32],
                wings: [-1; 3],
                mask: 0x18,
                surface: 0,
            })
            .collect(),
    };
    let mesh = ContactMesh::new(mesh_data, [1.0; 3], u16::MAX).unwrap();
    let shape = StaticShape::new(StaticGeometry::Mesh(Arc::new(mesh)), None).unwrap();
    let world = Arc::new(ContactWorld::new(vec![shape]).unwrap());

    let settings = MoverSettings {
        run_forward: 16.5,
        ..MoverSettings::default()
    };
    let mut mover = Mover::new(settings, world, [0.0, 0.0, 0.0], 0, 0x18).unwrap();
    mover.set_surface_target_mode(Some(SurfaceTargetMode {
        stay_under_roof: false,
        max_climb_height: 12.0,
        min_y: -20.0,
    }));
    for frame in 1..=30u32 {
        let cmd = Command {
            frame,
            forward: 127,
            ..Command::default()
        };
        mover.step(&rays, cmd, 0.016, |_, _| {}).unwrap();
    }
    assert!(
        mover.pose().position[2] > 3.5,
        "surface target mode must cross the vertical ledge onto high ground, z={}",
        mover.pose().position[2]
    );
    assert!(
        (mover.pose().position[1] - 4.0).abs() < 0.05,
        "surface target mode must snap cleanly onto the y=4.0 platform, y={}",
        mover.pose().position[1]
    );
}

#[test]
fn surface_target_mode_uses_roof_to_limit_climb() {
    use crate::{collision_index::SceneTriangle, script_init::SurfaceTargetMode};

    let quad = |y: f64, start_z: f64, end_z: f64| {
        let a = [-2.0, y, start_z];
        let b = [-2.0, y, end_z];
        let c = [2.0, y, start_z];
        let d = [2.0, y, end_z];
        [
            SceneTriangle {
                vertices: [a, b, c],
                mask: 0x18,
                surface: 0,
            },
            SceneTriangle {
                vertices: [d, c, b],
                mask: 0x18,
                surface: 0,
            },
        ]
    };
    let landing = |roof: bool, stay_under_roof: bool| {
        let mut triangles = Vec::new();
        triangles.extend(quad(0.0, -2.0, 2.0));
        triangles.extend(quad(4.0, 0.2, 2.0));
        if roof {
            triangles.extend(quad(2.0, -2.0, 1.0));
        }
        let rays = TriangleIndex::new(triangles).unwrap();
        let world = Arc::new(ContactWorld::new(Vec::new()).unwrap());
        let mut mover =
            Mover::new(MoverSettings::default(), world, [0.2, 0.0, -0.1], 0, 0x18).unwrap();
        mover.step_surface_target(
            &rays,
            [0.0, 0.0, 25.0],
            0.016,
            SurfaceTargetMode {
                stay_under_roof,
                max_climb_height: 12.0,
                min_y: -20.0,
            },
        );
        mover.pose().position
    };

    let constrained = landing(true, true);
    let unconstrained = landing(true, false);
    let open_sky = landing(false, true);
    for (case, position) in [
        ("under roof", constrained),
        ("constraint disabled", unconstrained),
        ("open sky", open_sky),
    ] {
        assert!(
            (position[2] - 0.3).abs() < 0.05,
            "{case} must advance onto the elevated footprint: {position:?}"
        );
    }
    assert!(
        constrained[1].abs() < 0.05,
        "roof must limit the selected surface to the low floor: {constrained:?}"
    );
    assert!(
        (unconstrained[1] - 4.0).abs() < 0.05,
        "without the roof constraint the elevated surface must be selected: {unconstrained:?}"
    );
    assert!(
        (open_sky[1] - 4.0).abs() < 0.05,
        "with no roof the enabled constraint must permit climbing: {open_sky:?}"
    );
}

#[test]
fn script_velocity_runs_after_friction_with_scalar_before_delta_and_server_only_flag() {
    let floor = vec![
        crate::collision_index::SceneTriangle {
            vertices: [[-20.0, 0.0, -20.0], [-20.0, 0.0, 20.0], [20.0, 0.0, -20.0]],
            mask: 0x18,
            surface: 0,
        },
        crate::collision_index::SceneTriangle {
            vertices: [[20.0, 0.0, 20.0], [20.0, 0.0, -20.0], [-20.0, 0.0, 20.0]],
            mask: 0x18,
            surface: 0,
        },
    ];
    let rays = TriangleIndex::new(floor).unwrap();
    let world = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    let mut mover = Mover::new(MoverSettings::default(), world, [0.0, 0.0, 0.0], 0, 0x18).unwrap();
    // Seed high horizontal velocity (e.g. Rocket Punch release) then queue
    // a jump-cancel impulse BEFORE the exit cap on the same tick.
    mover.pose.velocity = [0.0, 0.0, 45.0];
    mover.queue_script_velocity_change(1, VelocityChange::Impulse([0.0, 5.0, 25.0]), false);
    mover.queue_script_velocity_change(
        1,
        VelocityChange::CapAxisSpeed {
            axis: VelocityAxis::Horizontal,
            max: 6.0,
        },
        false,
    );
    mover
        .step(
            &rays,
            Command {
                frame: 1,
                ..Command::default()
            },
            0.016,
            |_, _| {},
        )
        .unwrap();
    // Scalar cap (6.0) runs before vector delta (+25.0) and after ground friction.
    assert!(
        (mover.pose().velocity[2] - 31.0).abs() < 0.05,
        "scalar cap must run before vector delta after friction (expected ~31 m/s), got {:?}",
        mover.pose().velocity
    );
    assert!(
        (mover.pose().velocity[1] - 5.0).abs() < 0.05,
        "upward delta must launch without gravity subtraction on its due pose, got {:?}",
        mover.pose().velocity
    );
    assert_ne!(
        mover.pose().flags & IN_AIR,
        0,
        "upward script velocity action must detach from ground"
    );
    // Client-predicted (`server_only = false`) script velocity must NOT open an owner correction window.
    assert!(
        !mover.needs_owner_correction_at(1),
        "srv=0 script velocity must not flag needs_owner_correction_at"
    );

    // Server-only (`server_only = true`) script velocity MUST flag an owner correction window.
    mover.queue_script_velocity_change(
        2,
        VelocityChange::CapAxisSpeed {
            axis: VelocityAxis::Horizontal,
            max: 6.0,
        },
        true,
    );
    mover
        .step(
            &rays,
            Command {
                frame: 2,
                ..Command::default()
            },
            0.016,
            |_, _| {},
        )
        .unwrap();
    assert!(
        (mover.pose().velocity[2] - 6.0).abs() < 0.05,
        "srv=1 cap must clamp velocity to 6.0 m/s, got {:?}",
        mover.pose().velocity
    );
    assert!(
        mover.needs_owner_correction_at(2),
        "srv=1 script velocity must flag needs_owner_correction_at"
    );
}

#[test]
fn owner_move_descent_clamps_to_walkable_ground_and_clears_velocity_on_block() {
    let floor = vec![
        crate::collision_index::SceneTriangle {
            vertices: [[-20.0, 0.0, -20.0], [-20.0, 0.0, 20.0], [20.0, 0.0, -20.0]],
            mask: 0x18,
            surface: 0,
        },
        crate::collision_index::SceneTriangle {
            vertices: [[20.0, 0.0, 20.0], [20.0, 0.0, -20.0], [-20.0, 0.0, 20.0]],
            mask: 0x18,
            surface: 0,
        },
    ];
    let rays = TriangleIndex::new(floor).unwrap();
    let world = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    // Start slightly above floor with an airborne downward MoveTo targeting below the floor.
    let mut mover = Mover::new(MoverSettings::default(), world, [0.0, 0.2, 0.0], 0, 0x18).unwrap();
    mover.posture.begin_velocity_launch();
    let key = MoveToKey {
        instance: 1,
        raw: 18,
        activation: 1,
        start_ms: 0,
    };
    mover.set_owner_move(Some((key, [0.0, -1.0, 0.0], 30.0)));
    mover
        .step(
            &rays,
            Command {
                frame: 1,
                ..Command::default()
            },
            0.016,
            |_, _| {},
        )
        .unwrap();
    assert!(
        mover.pose().position[1] >= -0.01,
        "downward MoveTo must clamp feet to walkable floor instead of tunneling into pogo gap: {:?}",
        mover.pose().position
    );
    // Next tick continues pushing straight down into the floor and gets Blocked with zeroed velocity.
    mover
        .step(
            &rays,
            Command {
                frame: 2,
                ..Command::default()
            },
            0.016,
            |_, _| {},
        )
        .unwrap();
    assert_eq!(
        mover.owner_move_result(2),
        Some((key, MoveOutcome::Blocked)),
        "pressing downward into clamped floor must report MoveOutcome::Blocked"
    );
    assert_eq!(
        mover.pose().velocity,
        [0.0, 0.0, 0.0],
        "blocked MoveTo must clear residual sweep velocity"
    );
}

#[test]
fn withdrawing_an_airborne_drive_preserves_external_velocity() {
    let case: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/genji-authored-dash-v1.json"
    ))
    .unwrap();
    let external: [f64; 3] =
        serde_json::from_value(case["input"]["external_velocity"].clone()).unwrap();
    let empty = TriangleIndex::new([]).unwrap();
    let mut mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(vec![]).unwrap()),
        [0.0, 5.0, 0.0],
        0,
        0x18,
    )
    .unwrap();
    let key = MoveToKey {
        instance: 1,
        raw: 0,
        activation: 1,
        start_ms: 0,
    };
    mover.set_owner_move(Some((key, [15.0, 5.0, 0.0], 50.0)));
    mover
        .step(
            &empty,
            Command {
                frame: 1,
                ..Default::default()
            },
            0.016,
            |_, _| {},
        )
        .unwrap();
    assert!(mover.pose.velocity[0] > 49.0);
    let before = mover.pose.velocity;
    let drive = mover.owner_drive_velocity;
    for axis in 0..3 {
        mover.pose.velocity[axis] += external[axis];
    }
    mover.set_owner_move(None);
    for axis in 0..3 {
        assert!(
            (mover.pose.velocity[axis] - (before[axis] - drive[axis] + external[axis])).abs()
                < 1e-8
        );
    }
    assert!(
        mover.pose.velocity[0] < 5.0,
        "the 50m/s dash must not leak into free movement"
    );
    let released = mover.pose.velocity;
    mover.set_owner_move(None);
    assert_eq!(
        mover.pose.velocity, released,
        "withdrawal consumes only one contribution"
    );

    // a request that never produced a pose owns no measured velocity
    mover.set_owner_move(Some((key, [15.0, 5.0, 0.0], 50.0)));
    mover.set_owner_move(None);
    assert_eq!(mover.pose.velocity, released);
}
