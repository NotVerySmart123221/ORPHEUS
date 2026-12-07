use super::*;
use crate::game_clock::SEND_EVERY;
use crate::game_content::PRACTICE_RANGE_MAP;
use crate::world::movement_record;
use sha2::{Digest, Sha256};

const TRAINING: u64 = 0x02e0_0000_0000_016b;
const TRAINING_BODY: u64 = 0x0400_0000_0000_1403;
const FAR_RUNNER: u64 = 0x02e0_0000_0000_016e;

pub(super) fn walker(target: [f64; 3]) -> Bot {
    Bot::new(
        BOT_ENTITY,
        Arc::new(BotSpawn {
            hero: TRAINING,
            name: "Training Bot".into(),
            body: TRAINING_BODY,
            team: 1,
            health: 200.0,
            position: [0.0; 3],
            yaw: 0,
            placement_graphs: Vec::new(),
            route: vec![[0.0; 3], target],
            initial_index: 0,
            hero_body: false,
        }),
        BotWalk::from_mover(4.5, 1.0, 15.0),
    )
}

#[test]
fn swept_bot_displacement_requires_a_live_capsule_and_preserves_motion() {
    use crate::{
        collision_cache::{Mesh, Triangle},
        contact_mesh::ContactMesh,
        contact_world::{StaticGeometry, StaticShape},
        script_init::{Relocation, SweptDisplacement},
    };

    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/native-swept-displacement-v1.json"
    ))
    .unwrap();
    assert_eq!(fixture["schema_version"], 1);
    assert_eq!(fixture["case_id"], "native-swept-displacement.synthetic.v1");
    assert_eq!(fixture["evidence"], "synthetic-native");
    let input = &fixture["input"];
    let category: u16 = input["category"].as_u64().unwrap().try_into().unwrap();
    let settings = MoverSettings {
        stand_height: input["stand_height"].as_f64().unwrap(),
        stand_radius: input["stand_radius"].as_f64().unwrap(),
        ..MoverSettings::default()
    };
    let displacement =
        SweptDisplacement::new(serde_json::from_value(input["displacement"].clone()).unwrap())
            .unwrap();
    let mut free = walker([0.0, 0.0, 10.0]);
    assert!(!free.apply_scripted_motion(1, ScriptedMotion::Sweep(displacement)));
    assert_eq!(free.position, [0.0; 3]);
    free.attach_collision(
        &settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        category,
        |_, _, _, _| Some(0.0),
    );
    free.velocity = serde_json::from_value(input["velocity"].clone()).unwrap();
    free.yaw = 8192.0;
    free.pitch = -2048;
    free.held = [21, -32];
    let before = free.movement(1);
    let input_tick = free.input_tick;
    assert!(free.apply_scripted_motion(2, ScriptedMotion::Sweep(displacement)));
    assert_eq!(free.position, displacement.delta().map(f64::from));
    let after = free.movement(2);
    assert_eq!(after.velocity, before.velocity);
    assert_eq!(
        (after.yaw, after.pitch, after.throttles),
        (before.yaw, before.pitch, before.throttles)
    );
    assert_eq!(free.input_tick, input_tick);
    assert_eq!(free.moved_tick, Some(2));
    free.dead = true;
    let stopped = free.position;
    assert!(!free.apply_scripted_motion(3, ScriptedMotion::Sweep(displacement)));
    assert_eq!(free.position, stopped);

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
    let mut blocked = walker([0.0, 0.0, 10.0]);
    blocked.attach_collision(
        &settings,
        Arc::new(ContactWorld::new(vec![shape]).unwrap()),
        category,
        |_, _, _, _| Some(0.0),
    );
    blocked.enable_contact_trace();
    blocked.velocity = before.velocity;
    blocked.yaw = f64::from(before.yaw);
    blocked.pitch = before.pitch;
    let displacement =
        SweptDisplacement::new(serde_json::from_value(input["wall_displacement"].clone()).unwrap())
            .unwrap();
    let sweep = ScriptedMotion::Sweep(displacement);
    assert!(blocked.apply_scripted_motion(10, sweep));
    assert!(blocked.position[2] > fixture["expected"]["wall_min_z"].as_f64().unwrap());
    assert!(blocked.position[2] < fixture["expected"]["wall_max_z"].as_f64().unwrap());
    assert_eq!(blocked.velocity, before.velocity);
    assert_eq!(
        (blocked.movement(10).yaw, blocked.pitch),
        (before.yaw, before.pitch)
    );
    assert_eq!(blocked.moved_tick, Some(10));
    let clip = blocked.last_contact_clip().unwrap();
    assert_eq!(clip.tick, 10);
    assert_eq!(clip.after, blocked.position);
    let stopped = blocked.position;
    assert!(blocked.apply_scripted_motion(11, sweep));
    let tolerance = fixture["expected"]["repeated_block_tolerance"]
        .as_f64()
        .unwrap();
    assert!((blocked.position[2] - stopped[2]).abs() <= tolerance);
    assert_eq!(blocked.velocity, before.velocity);

    let behind_wall = displacement.delta().map(f64::from);
    let relocation = ScriptedMotion::Relocate(Relocation::new(behind_wall).unwrap());
    assert!(blocked.apply_scripted_motion(12, relocation));
    assert_eq!(blocked.position, behind_wall);
    assert!(blocked.last_contact_clip().is_none());
    assert_eq!(blocked.velocity, before.velocity);
    assert_eq!(blocked.moved_tick, Some(12));
    let teleport = |to| ScriptedMotion::Teleport(Relocation::new(to).unwrap());
    assert!(blocked.apply_scripted_motion(13, teleport([0.0; 3])));
    assert_eq!(blocked.position, [0.0; 3]);

    let mut actor_blocked = walker([0.0, 0.0, 10.0]);
    let fallback = actor_blocked.contact_capsule(&settings);
    actor_blocked.attach_collision(
        &settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        category,
        |_, _, _, _| Some(0.0),
    );
    assert_eq!(actor_blocked.contact_capsule(&settings), fallback);
    actor_blocked.enable_contact_trace();
    actor_blocked.velocity = before.velocity;
    let actor_feet = serde_json::from_value(input["actor_feet"].clone()).unwrap();
    let actor = standing_capsule(&settings, actor_feet);
    actor_blocked.set_movement_blockers(20, vec![actor]);
    assert!(actor_blocked.apply_scripted_motion(20, sweep));
    assert!(actor_blocked.position[2] > fixture["expected"]["wall_min_z"].as_f64().unwrap());
    assert!(actor_blocked.position[2] < fixture["expected"]["wall_max_z"].as_f64().unwrap());
    assert_eq!(actor_blocked.velocity, before.velocity);
    assert_eq!(actor_blocked.moved_tick, Some(20));
    assert!(actor_blocked.last_contact_clip().is_none());
    assert_eq!(
        actor_blocked.contact_capsule(&settings),
        standing_capsule(&settings, actor_blocked.position)
    );
    let before_relocation = actor_blocked.position;
    let occupied = ScriptedMotion::Relocate(Relocation::new(actor_feet).unwrap());
    assert!(!actor_blocked.apply_scripted_motion(20, occupied));
    assert_eq!(actor_blocked.position, before_relocation);

    actor_blocked.set_movement_blockers(21, vec![actor]);
    let capsule = actor_blocked
        .collision
        .as_ref()
        .unwrap()
        .body
        .capsule_pose();
    assert!(!actor_blocked.apply_scripted_motion(21, teleport(actor_feet)));
    assert_eq!(actor_blocked.position, before_relocation);
    assert_eq!(
        actor_blocked
            .collision
            .as_ref()
            .unwrap()
            .body
            .capsule_pose(),
        capsule
    );
    assert_eq!(actor_blocked.moved_tick, Some(20));
    assert_eq!(actor_blocked.velocity, before.velocity);
    assert!(actor_blocked.apply_scripted_motion(21, teleport(behind_wall)));
    assert_eq!(actor_blocked.position, behind_wall);
    assert_eq!(actor_blocked.moved_tick, Some(21));
}

#[test]
fn patrol_catch_up_and_objective_movement_share_tick_scoped_actor_contacts() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/native-regular-actor-contact-v1.json"
    ))
    .unwrap();
    assert_eq!(fixture["evidence"], "synthetic-native");
    let input = &fixture["input"];
    let settings = MoverSettings {
        stand_height: input["stand_height"].as_f64().unwrap(),
        stand_radius: input["stand_radius"].as_f64().unwrap(),
        ..MoverSettings::default()
    };
    let actor = standing_capsule(
        &settings,
        serde_json::from_value(input["actor_feet"].clone()).unwrap(),
    );
    let world = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    let patrol = PatrolScript::load().unwrap();
    let mut blocked = walker([0.0, 0.0, 10.0]);
    let mut free = walker([0.0, 0.0, 10.0]);
    for bot in [&mut blocked, &mut free] {
        bot.attach_collision(&settings, Arc::clone(&world), 0x18, |_, _, _, _| Some(0.0));
        bot.keys = true;
        bot.target = Some([0.0, 0.0, 10.0]);
        bot.pace = bot.walk.speed;
        bot.last_tick = Some(0);
    }
    blocked.set_movement_blockers(100, vec![actor]);
    assert!(blocked.has_movement_blockers(100));
    assert_eq!(blocked.movement_blockers(100), &[actor]);
    assert!(!blocked.has_movement_blockers(99));
    assert!(blocked.movement_blockers(99).is_empty());
    blocked.step(100, &patrol, |_, _, _, _| Some(0.0)).unwrap();
    free.step(100, &patrol, |_, _, _, _| Some(0.0)).unwrap();
    let maximum_z = fixture["expected"]["maximum_z"].as_f64().unwrap();
    assert!(blocked.position[2] > fixture["expected"]["minimum_z"].as_f64().unwrap());
    assert!(blocked.position[2] < maximum_z);
    assert!(free.position[2] > maximum_z);
    let fresh = blocked.respawned(BOT_ENTITY + 1, 101);
    assert!(!fresh.has_movement_blockers(100));
    assert!(fresh.movement_blockers(100).is_empty());

    blocked.set_movement_blockers(101, vec![actor]);
    blocked.move_to_objective(101, [0.0, 0.0, 10.0], 1000.0);
    assert!(blocked.position[2] < maximum_z);
    assert!(blocked.movement_blockers(102).is_empty());
    blocked.move_to_objective(102, [0.0, 0.0, 10.0], 1000.0);
    assert!(blocked.position[2] > maximum_z);
    blocked.set_movement_blockers(103, vec![actor]);
    blocked.died(103);
    assert!(!blocked.has_movement_blockers(103));
    assert!(blocked.movement_blockers(103).is_empty());
}

#[test]
fn passive_ally_separation_respects_current_hostile_blockers() {
    #[derive(Deserialize)]
    struct Case {
        radius: f64,
        blocker_x: f64,
        separation_x: f64,
        ticks: u32,
    }
    let case: Case = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/npc-team-separation-v1.json"
    ))
    .unwrap();
    let settings = MoverSettings {
        stand_radius: case.radius,
        ..MoverSettings::default()
    };
    let blocker = standing_capsule(&settings, [case.blocker_x, 0.0, 0.0]);
    let patrol = PatrolScript::load().unwrap();
    let idle = || {
        let mut bot = walker([0.0; 3]);
        Arc::get_mut(&mut bot.spawn).unwrap().route.clear();
        bot
    };
    let mut bound = idle();
    let mut unbound = idle();
    bound.attach_collision(
        &settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        0x18,
        |_, _, _, _| Some(0.0),
    );
    let min_distance = case.radius + f64::from(blocker.radius);
    for tick in 1..=case.ticks {
        for bot in [&mut bound, &mut unbound] {
            bot.set_movement_blockers(tick, vec![blocker]);
            bot.set_ally_separation([case.separation_x, 0.0]);
            bot.step(tick, &patrol, |_, _, _, _| Some(0.0)).unwrap();
        }
        let gap = case.blocker_x - bound.position[0];
        assert!(
            gap >= min_distance - f64::from(crate::contact_triangle::TOUCH),
            "{gap}"
        );
    }
    assert!(bound.position[0] > 0.0);
    assert!(unbound.position[0] > case.blocker_x);

    // Last tick's obstacle no longer participates.
    let at_contact = bound.position[0];
    bound.set_ally_separation([case.separation_x, 0.0]);
    bound
        .step(case.ticks + 1, &patrol, |_, _, _, _| Some(0.0))
        .unwrap();
    assert!((bound.position[0] - at_contact - case.separation_x).abs() < 1.0e-6);
}

fn route_vector(bots: &mut [Bot], ticks: impl IntoIterator<Item = u32>) -> String {
    let mut digest = Sha256::new();
    let patrol = PatrolScript::load().unwrap();
    for tick in ticks {
        for bot in &mut *bots {
            bot.step(tick, &patrol, |_, _, _, _| None).unwrap();
            let bits = movement_record(&bot.movement(tick), Some(tick)).unwrap();
            digest.update(tick.to_le_bytes());
            digest.update(u32::try_from(bits.bit_len()).unwrap().to_le_bytes());
            digest.update([u8::from(bot.record_due(tick, SEND_EVERY))]);
            digest.update(bits.as_bytes());
        }
    }
    format!("{:x}", digest.finalize())
}

#[test]
fn catalogs_only_unconditional_spawners_and_preserves_the_hint_sequence() {
    let catalog = BotCatalog::from_json(r#"{
            "heroes": {
                "0x02E000000000016B": {"name":"Fixture bot","body":"0x0400000000001403","health":200}
            },
            "maps": {"0x0800000000000688": {
                "hints": {"a": [1,2,3], "b": [4,5,6]},
                "spawners": [
                    {"hero":"0x02E000000000016B","team":0,"identifier":"0xF",
                     "position":[0,0,0],"rotation":[0,0,0,1],"graphs":[]},
                    {"hero":"0x02E0000000000000","team":0,
                     "position":[0,0,0],"rotation":[0,0,0,1],"graphs":[]},
                    {"hero":"0x02E000000000016B","team":1,"identifier":null,
                     "position":[2,3,4],"rotation":[0,0.70710678118,0,0.70710678118],
                     "graphs":["0x0580000000000B8E","0x0580000000000B92"],
                     "vars":{"0x0D80000000001B23":["b","missing","a","b"],"0x0D80000000000027":2}},
                    {"hero":"0x02E000000000016B","team":0,
                     "position":[0,0,0],"rotation":[0,0,0,1],"graphs":[],
                     "vars":{"0x0D80000000001B23":["a"]}}
                ]
            }}
        }"#).unwrap();
    let bots = catalog.make(PRACTICE_RANGE_MAP, |body| {
        assert_eq!(body, TRAINING_BODY);
        BotWalk::from_mover(4.5, 1.0, 15.0)
    });
    assert_eq!(bots.len(), 2);
    assert_eq!(bots[0].entity, BOT_ENTITY);
    assert_eq!(bots[1].entity, BOT_ENTITY + 1);
    assert_eq!(bots[0].spawn.hero, TRAINING);
    assert_eq!(bots[0].spawn.name, "Fixture bot");
    assert_eq!(bots[0].spawn.team, 1);
    assert_eq!(bots[0].spawn.health, 200.0);
    assert_eq!(bots[0].position, [2.0, 3.0, 4.0]);
    assert_eq!(bots[0].yaw, 16384.0);
    assert_eq!(
        bots[0].spawn.placement_graphs,
        [0x0580_0000_0000_0b8e, 0x0580_0000_0000_0b92]
    );
    assert_eq!(
        bots[0].spawn.route,
        [[4.0, 5.0, 6.0], [1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]
    );
    assert_eq!(bots[0].index, 2);
    assert!(bots[1].spawn.placement_graphs.is_empty());
    assert!(bots[1].spawn.route.is_empty());
    assert!(catalog.make(0, |_| unreachable!()).is_empty());
}

#[test]
fn shared_flashbang_horizontal_motion_contract() {
    use crate::mover::VelocityChange;
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/flashbang-horizontal-cap-v1.json"
    ))
    .unwrap();
    let active = fixture["active_frame"].as_u64().unwrap() as u32;
    let cap = fixture["upper"].as_f64().unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let velocity: [f64; 4] = serde_json::from_value(case["input"].clone()).unwrap();
        let expected: [f64; 4] = serde_json::from_value(case["expected"].clone()).unwrap();
        let tick = case["frame"].as_u64().unwrap() as u32;
        let target = [
            velocity[0] * 100.0,
            velocity[1] * 100.0,
            velocity[2] * 100.0,
        ];
        let speed = velocity[0].hypot(velocity[1]).hypot(velocity[2]);
        let mut bot = walker(target);
        bot.attach_collision(
            &MoverSettings::default(),
            Arc::new(ContactWorld::new(vec![]).unwrap()),
            0x08,
            |_, _, _, _| Some(0.0),
        );
        bot.queue_velocity_changes(vec![(active, VelocityChange::HorizontalCap(cap))]);
        bot.move_to_objective(tick, target, speed);
        for axis in 0..3 {
            assert!(
                (bot.velocity[axis] - expected[axis]).abs() < 2e-5,
                "frame{tick} velocity {:?}, expected {expected:?}",
                bot.velocity
            );
            assert!((bot.position[axis] - expected[axis] * TICK_PERIOD.as_secs_f64()).abs() < 2e-6);
        }
        assert_eq!(bot.velocity_changes.len(), usize::from(tick < active));
        if tick == active {
            let before = bot.position;
            bot.move_to_objective(active + 1, target, speed);
            let step = std::array::from_fn::<_, 3, _>(|axis| bot.position[axis] - before[axis]);
            assert!(
                (step[0].hypot(step[2])
                    - velocity[0].hypot(velocity[2]) * TICK_PERIOD.as_secs_f64())
                .abs()
                    < 2e-5
            );
        }
    }
    let mut stopped = walker([0.0, 0.0, 10.0]);
    stopped.queue_velocity_changes(vec![(active, VelocityChange::HorizontalCap(cap))]);
    stopped.stop_objective(active);
    assert!(
        stopped.velocity_changes.is_empty(),
        "control pause expires the edit without deferred catch-up"
    );
}

#[test]
fn pending_velocity_edits_cancel_on_death_and_do_not_follow_replacement() {
    use crate::mover::VelocityChange;

    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/native-regular-actor-contact-v1.json"
    ))
    .unwrap();
    assert_eq!(fixture["evidence"], "synthetic-native");
    let input = &fixture["input"];
    let before_due: u32 = input["warmup_frame"].as_u64().unwrap().try_into().unwrap();
    let due: u32 = input["final_frame"].as_u64().unwrap().try_into().unwrap();
    assert!(before_due < due);
    let velocity: [f64; 3] = serde_json::from_value(input["velocity"].clone()).unwrap();
    let change = (due, VelocityChange::Delta(velocity));
    let mut bot = walker([0.0, 0.0, 10.0]);
    bot.velocity = velocity;
    bot.queue_velocity_changes(vec![change]);
    let resolved = bot.movement(before_due);
    bot.clear_velocity_changes();
    assert!(bot.velocity_changes.is_empty());
    assert_eq!(bot.movement(before_due), resolved);

    bot.queue_velocity_changes(vec![change]);
    let fresh = bot.respawned(BOT_ENTITY + 1, due);
    assert!(fresh.velocity_changes.is_empty());
    assert_eq!(bot.velocity_changes, vec![change]);
    let position = bot.position;
    bot.died(before_due);
    assert!(bot.velocity_changes.is_empty());
    assert_eq!(bot.position, position);
    assert_eq!(bot.velocity, [0.0; 3]);
    assert!(bot.dead);
}

#[test]
fn missing_spawner_file_leaves_an_empty_catalog() {
    let root = tempfile::tempdir().unwrap();
    let catalog = BotCatalog::load(root.path().join("ai_spawners_174.json")).unwrap();
    assert!(
        catalog
            .make(PRACTICE_RANGE_MAP, |_| unreachable!())
            .is_empty()
    );
}

#[test]
fn backward_walk_brake_and_next_leg_match_python_wire_vectors() {
    // Python tests/test_bots.py::behind(), captured at every 16 ms tick.
    let mut bot = walker([0.0, 0.0, -20.0]);
    assert_eq!(
        route_vector(std::slice::from_mut(&mut bot), 1..=750),
        "80053f3ad91f5ca2e6e9fb638a2cb5fd1ac83851602e4079a6385c9ce39a7ee7"
    );
}

#[test]
fn stun_retains_the_route_extends_and_recovers_without_paused_time_catchup() {
    let patrol = PatrolScript::load().unwrap();
    let run = |contiguous: bool| {
        let mut bot = walker([0.0, 0.0, 30.0]);
        // Begin on the active patrol leg, after the authored spawn wait.
        bot.last_tick = Some(0);
        for tick in 1..=100 {
            bot.step(tick, &patrol, |_, _, _, _| None).unwrap();
        }
        let position = bot.position;
        let target = bot.target;
        bot.stun_for(100, 50);
        bot.stun_for(110, 50);
        bot.stun_for(120, 1); // shorter hits do not shorten the active effect
        assert!(bot.is_stunned(159));
        assert!(!bot.is_stunned(160));
        for tick in 101..160 {
            if contiguous {
                bot.step(tick, &patrol, |_, _, _, _| None).unwrap();
            }
            assert_eq!(bot.position, position);
            assert_eq!(bot.target, target);
            assert_eq!(bot.velocity, [0.0; 3]);
        }
        bot.step(160, &patrol, |_, _, _, _| None).unwrap();
        assert_ne!(bot.position, position);
        assert!(norm_delta(bot.position, position) < 0.2);
        bot
    };
    fn norm_delta(a: [f64; 3], b: [f64; 3]) -> f64 {
        (a[0] - b[0]).hypot(a[1] - b[1]).hypot(a[2] - b[2])
    }
    let a = run(true);
    let b = run(false);
    assert_eq!(a.position, b.position);
    assert_eq!(a.velocity, b.velocity);
    let fresh = a.respawned(a.entity + 1, 200);
    assert!(!fresh.is_stunned(100));
    let mut dead = b;
    dead.died(161);
    dead.stun_for(162, 100);
    assert!(!dead.is_stunned(163));
}

#[test]
fn skipped_ticks_catch_up_without_replaying_a_duplicate_tick() {
    let patrol = PatrolScript::load().unwrap();
    let mut contiguous = walker([0.0, 0.0, 10.0]);
    for tick in 1..=251 {
        contiguous.step(tick, &patrol, |_, _, _, _| None).unwrap();
    }
    let mut skipped = walker([0.0, 0.0, 10.0]);
    for tick in [1, 201, 251, 251, 100] {
        skipped.step(tick, &patrol, |_, _, _, _| None).unwrap();
    }
    assert_eq!(contiguous.movement(251), skipped.movement(251));

    let mut late = walker([0.0, 0.0, 10.0]);
    let mut bounded = walker([0.0, 0.0, 10.0]);
    late.step(1, &patrol, |_, _, _, _| None).unwrap();
    late.step(10_000, &patrol, |_, _, _, _| None).unwrap();
    bounded
        .step(10_000 - CATCH_UP, &patrol, |_, _, _, _| None)
        .unwrap();
    bounded.step(10_000, &patrol, |_, _, _, _| None).unwrap();
    assert_eq!(late.movement(10_000), bounded.movement(10_000));
}

#[test]
fn terrain_probe_uses_ramp_speed_and_falls_back_to_hint_height() {
    let patrol = PatrolScript::load().unwrap();
    let mut ramp = walker([0.0, 10.0, 20.0]);
    let mut fallback = walker([0.0, 10.0, 20.0]);
    for tick in 1..=344 {
        ramp.step(tick, &patrol, |_, z, top, bottom| {
            let height = 0.5 * z;
            (bottom..=top).contains(&height).then_some(height)
        })
        .unwrap();
        fallback.step(tick, &patrol, |_, _, _, _| None).unwrap();
    }
    let [_, y, z] = ramp.position;
    assert!((y - 0.5 * z).abs() < 1.0e-12);
    let [_, vy, vz] = ramp.velocity;
    assert!((vy.hypot(vz) - 4.5).abs() < 1.0e-8);
    assert!((vz - 4.5 / 1.0_f64.hypot(0.5)).abs() < 1.0e-8);
    assert!((fallback.position[1] - 0.5 * fallback.position[2]).abs() < 1.0e-12);
}

#[test]
fn patrol_uses_the_shared_capsule_and_team_mask() {
    use crate::{
        collision_cache::{Mesh, Triangle},
        contact_mesh::ContactMesh,
        contact_world::{StaticGeometry, StaticShape},
    };

    let wall = Mesh {
        vertices: vec![
            [-10.0, 0.0, 2.0],
            [-10.0, 4.0, 2.0],
            [10.0, 0.0, 2.0],
            [10.0, 4.0, 2.0],
        ],
        triangles: vec![
            Triangle {
                corners: [0, 1, 2],
                wings: [-1, 3, -1],
                mask: 0x08,
                surface: 0,
            },
            Triangle {
                corners: [3, 2, 1],
                wings: [-1, 0, -1],
                mask: 0x08,
                surface: 0,
            },
        ],
    };
    let mesh = ContactMesh::new(wall, [1.0; 3], u16::MAX).unwrap();
    let wall = StaticShape::new(StaticGeometry::Mesh(Arc::new(mesh)), None).unwrap();
    let world = Arc::new(ContactWorld::new(vec![wall]).unwrap());
    let settings = MoverSettings::default();
    let patrol = PatrolScript::load().unwrap();
    let mut blocked = walker([0.0, 0.0, 4.0]);
    let mut traced = walker([0.0, 0.0, 4.0]);
    let mut allowed = walker([0.0, 0.0, 4.0]);
    blocked.attach_collision(&settings, Arc::clone(&world), 0x08, |_, _, _, _| Some(0.0));
    traced.attach_collision(&settings, Arc::clone(&world), 0x08, |_, _, _, _| Some(0.0));
    allowed.attach_collision(&settings, world, 0x10, |_, _, _, _| Some(0.0));
    traced.enable_contact_trace();
    allowed.enable_contact_trace();
    let mut observed_block = false;
    let mut observed_normal = false;
    for tick in 1..=295 {
        let before = traced.position;
        for bot in [&mut blocked, &mut traced, &mut allowed] {
            bot.step(tick, &patrol, |_, _, _, _| Some(0.0)).unwrap();
        }
        assert_eq!(traced.movement(tick), blocked.movement(tick));
        if let Some(clip) = traced.last_contact_clip().filter(|clip| clip.tick == tick) {
            assert_eq!(clip.proxy_id, 0);
            assert_eq!(clip.category, 0x08);
            assert!((0.0..1.0).contains(&clip.fraction));
            assert_eq!(clip.before, before);
            assert_eq!(clip.after, traced.position);
            observed_block |= clip.after[2] < clip.intended[2];
            let normals = traced.debug_contact_normals();
            observed_normal |= normals
                .iter()
                .any(|normal| normal.entity == traced.entity && normal.normal[2] < -0.5);
        }
    }
    assert!(observed_block, "no clipped approach to the synthetic wall");
    assert!(observed_normal, "expected traced patrol contact normal");
    assert!(traced.debug_route().is_some());
    assert!(blocked.last_contact_clip().is_none());
    assert!(blocked.debug_contact_normals().is_empty());
    assert!(allowed.last_contact_clip().is_none());
    assert!(
        traced
            .respawned(BOT_ENTITY + 1, 296)
            .last_contact_clip()
            .is_none()
    );
    assert!(blocked.position[2] < 2.0);
    assert!(allowed.position[2] > 3.0);
    assert!(blocked.velocity[2].abs() < 0.05);
}

#[test]
fn patrol_and_scripted_return_share_navigation_around_wide_wall() {
    use crate::collision_cache::{CollisionCache, Mesh, Triangle};
    use serde_json::json;
    use std::collections::BTreeSet;

    // Floor [-6..6, -1..9] and a 3m-wide wall [-1.5..1.5] at z=4 (wider than 2*radius = 1m).
    let floor = Mesh {
        vertices: vec![
            [-6.0, 0.0, -1.0],
            [-6.0, 0.0, 9.0],
            [6.0, 0.0, 9.0],
            [6.0, 0.0, -1.0],
        ],
        triangles: vec![
            Triangle {
                corners: [0, 1, 2],
                wings: [-1; 3],
                mask: 0x18,
                surface: 0,
            },
            Triangle {
                corners: [2, 3, 0],
                wings: [-1; 3],
                mask: 0x18,
                surface: 0,
            },
        ],
    };
    let wall = Mesh {
        vertices: vec![
            [-1.5, 0.0, 4.0],
            [-1.5, 3.0, 4.0],
            [1.5, 3.0, 4.0],
            [1.5, 0.0, 4.0],
        ],
        triangles: vec![
            Triangle {
                corners: [0, 1, 2],
                wings: [-1; 3],
                mask: 0x18,
                surface: 0,
            },
            Triangle {
                corners: [2, 3, 0],
                wings: [-1; 3],
                mask: 0x18,
                surface: 0,
            },
        ],
    };
    let cache = CollisionCache {
        header: serde_json::from_value(json!({
            "meshes": [[4, 2], [4, 2]],
            "hulls": 0,
            "models": 0,
            "placements": 0,
            "identifiers": [],
        }))
        .unwrap(),
        meshes: vec![floor, wall],
        hulls: vec![],
        models: vec![],
        placements: vec![],
    };
    let ids = BTreeSet::new();
    let scene = CollisionScene::movement_probe(&cache, &ids).unwrap();
    let world = Arc::new(ContactWorld::from_movement_cache(cache, &ids).unwrap());
    let settings = MoverSettings::default();
    let mut bot = walker([0.0, 0.0, 8.0]);
    bot.attach_scene_collision(
        &settings,
        Some(&scene),
        Arc::clone(&world),
        0x18,
        |_, _, _, _| Some(0.0),
    );
    let plans = bot.plans.as_ref().expect("planned patrol legs");
    assert!(
        plans.first[0].is_some(),
        "shared navigation should compute a detour around the 3m-wide wall: {:?}",
        plans.first
    );

    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/ai-navigation-destination-v1.json"
    ))
    .unwrap();
    let input = &fixture["wall_return"];
    let start = serde_json::from_value(input["displaced_position"].clone()).unwrap();
    let destination = serde_json::from_value(input["destination"].clone()).unwrap();
    let speed = input["speed"].as_f64().unwrap();
    let wall = input["wall_z"].as_f64().unwrap();
    let half_width = input["wall_half_width"].as_f64().unwrap();
    let mut returning = walker(destination);
    Arc::get_mut(&mut returning.spawn).unwrap().route.clear();
    returning.position = start;
    let movers = crate::mover_settings::MoverCatalog::default();
    let queries = crate::scene_assets::BotQueries::new(false, &movers, &scene, Some(&world));
    let mut crossed = false;
    let tick_budget = input["tick_budget"].as_u64().unwrap() as u32;
    for tick in 1..=tick_budget {
        let prior = returning.position;
        queries.step_ai_walk(&mut returning, tick, destination, speed);
        if prior[2] >= wall && returning.position[2] < wall {
            assert!(returning.position[0].abs() > half_width);
            assert_ne!(returning.movement(tick).throttles, [0; 2]);
            crossed = true;
        }
    }
    assert!(crossed, "scripted walk stopped at {:?}", returning.position);
    assert!(planar_distance(returning.position, destination) <= ARRIVED);
    returning.end_walk_request(tick_budget + 1);
    assert!(returning.walk_route.is_none());
    assert_eq!(returning.movement(tick_budget + 1).throttles, [0; 2]);

    let mut patrol_bot = walker(start);
    patrol_bot.position = start;
    patrol_bot.target = Some(destination);
    patrol_bot.keys = true;
    let mut ground = |_, _, top, bottom| (bottom <= 0.0 && 0.0 <= top).then_some(0.0);
    patrol_bot.attach_collision(&settings, Arc::clone(&world), 0x18, ground);
    let impulse = serde_json::from_value(input["patrol_impulse"].clone()).unwrap();
    patrol_bot.queue_velocity_changes(vec![(1, VelocityChange::Impulse(impulse))]);
    let patrol = PatrolScript::load().unwrap();
    let mut crossed = false;
    for tick in 1..=tick_budget {
        if patrol_bot.step_combat_motion(tick, &settings, &mut ground) {
            continue;
        }
        let prior = patrol_bot.position;
        queries.rejoin_patrol(&mut patrol_bot, tick, 0x18);
        patrol_bot.step(tick, &patrol, ground).unwrap();
        if prior[2] >= wall && patrol_bot.position[2] < wall {
            assert!(patrol_bot.position[0].abs() > half_width);
            assert_ne!(patrol_bot.movement(tick).throttles, [0; 2]);
            crossed = true;
        }
        if planar_distance(patrol_bot.position, destination) <= ARRIVED && !patrol_bot.keys {
            break;
        }
    }
    assert!(crossed, "patrol stopped at {:?}", patrol_bot.position);
    assert!(planar_distance(patrol_bot.position, destination) <= ARRIVED);
    assert_eq!(patrol_bot.index, 0, "the authored patrol leg is retained");
}

#[test]
fn death_stops_the_bot_and_respawn_restarts_the_route_after_create() {
    let patrol = PatrolScript::load().unwrap();
    let mut bot = walker([0.0, 0.0, 10.0]);
    bot.step(1, &patrol, |_, _, _, _| None).unwrap();
    bot.step(250, &patrol, |_, _, _, _| None).unwrap();
    assert!(bot.walking());
    let death_position = bot.position;
    bot.died(250);
    bot.step(400, &patrol, |_, _, _, _| unreachable!()).unwrap();
    assert!(!bot.walking());
    assert_eq!(bot.position, death_position);
    let state = bot.movement(250);
    assert_eq!(state.flags, DEAD_MOVEMENT_FLAG);
    assert_eq!(state.velocity, [0.0; 3]);
    assert_eq!(state.throttles, [0; 2]);
    assert_eq!(state.input_frame, None);
    assert_eq!(bot.movement(251).input_frame, Some(250));
    assert!(bot.record_due(250 + SETTLE_TICKS - 1, SEND_EVERY));

    let replacement = BOT_ENTITY + 15;
    let tick = 250
        + BOT_RESPAWN_TIME
            .as_millis()
            .div_ceil(TICK_PERIOD.as_millis()) as u32;
    let records_from = tick + BOT_RECORD_DELAY;
    let mut fresh = bot.respawned(replacement, records_from);
    assert!(Arc::ptr_eq(&fresh.spawn, &bot.spawn));
    assert_eq!(fresh.entity, replacement);
    assert!(!fresh.dead);
    assert_eq!(fresh.position, [0.0; 3]);
    assert_eq!(fresh.movement(tick).input_frame, Some(NO_INPUT));
    let turn = |at: &u32| at % SETTLE_TICKS == fresh.entity % SETTLE_TICKS;
    let before = (records_from - SETTLE_TICKS..records_from)
        .find(turn)
        .unwrap();
    let after = (records_from..records_from + SETTLE_TICKS)
        .find(turn)
        .unwrap();
    assert!(!fresh.record_due(before, 1));
    assert!(fresh.record_due(after, 1));
    fresh.step(tick, &patrol, |_, _, _, _| None).unwrap();
    fresh.step(tick + 186, &patrol, |_, _, _, _| None).unwrap();
    assert!(!fresh.walking());
    fresh.step(tick + 187, &patrol, |_, _, _, _| None).unwrap();
    assert!(fresh.walking());
}

#[cfg(feature = "lua-debug")]
#[test]
fn failed_patrol_decision_leaves_the_route_unmodified_and_only_stops_that_body() {
    let patrol = PatrolScript::from_source(
        r#"
            return {
                abi = 2,
                think = function(snapshot, events)
                    local event = events[1]
                    if event.kind == "think" then
                        if event.tick == 188 then
                            return { { kind = "patrol_slot", slot = 99 } }
                        end
                        return { { kind = "patrol_slot", slot = 1 } }
                    end
                    return { { kind = "wait", seconds = 3 } }
                end,
            }
            "#,
    )
    .unwrap();
    let mut failed = walker([0.0, 0.0, 10.0]);
    let mut other = walker([0.0, 0.0, 10.0]);
    failed.step(1, &patrol, |_, _, _, _| None).unwrap();
    assert!(
        failed
            .step(188, &patrol, |_, _, _, _| unreachable!())
            .is_err()
    );
    assert_eq!(failed.index, 0);
    assert_eq!(failed.position, [0.0; 3]);
    assert!(!failed.walking());
    failed
        .step(250, &patrol, |_, _, _, _| unreachable!())
        .unwrap();

    other.step(2, &patrol, |_, _, _, _| None).unwrap();
    other.step(189, &patrol, |_, _, _, _| None).unwrap();
    assert!(other.walking());
    let mut fresh = failed.respawned(BOT_ENTITY + 15, 300);
    fresh.step(300, &patrol, |_, _, _, _| None).unwrap();
    fresh.step(487, &patrol, |_, _, _, _| None).unwrap();
    assert!(fresh.walking());
}

#[cfg(feature = "lua-debug")]
#[test]
fn failed_release_does_not_publish_an_unapplied_input() {
    let patrol = PatrolScript::from_source(
        r#"
            return {
                abi = 2,
                think = function(snapshot, events)
                    local event = events[1]
                    if event.kind == "spawn" then
                        return { { kind = "wait", seconds = 0.016 } }
                    elseif event.kind == "think" then
                        return { { kind = "patrol_slot", slot = 1 } }
                    end
                    return {}
                end,
            }
            "#,
    )
    .unwrap();
    let target = [1.2, 0.0, 0.0];
    let mut bot = walker(target);
    for tick in 1..=188 {
        let previous = (bot.position, bot.yaw, bot.input_tick, bot.last_held);
        if let Err(error) = bot.step(tick, &patrol, |_, _, _, _| None) {
            assert!(error.to_string().contains("invalid AI command"));
            assert!(planar_distance(bot.position, target) > ARRIVED);
            assert_eq!(
                previous,
                (bot.position, bot.yaw, bot.input_tick, bot.last_held)
            );
            assert_eq!(bot.input_tick, Some(tick - 1));
            assert_eq!(bot.held, [0; 2]);
            assert!(!bot.patrol_active());
            return;
        }
    }
    panic!("expected the release policy to reject its command");
}

#[test]
#[ignore = "requires the separately prepared 104319 AI spawner and mover tables"]
fn fifteen_practice_bots_match_python_roster_and_patrol_frames() {
    use std::path::PathBuf;

    let root = std::env::var_os("ORPHEUS_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../..")).to_owned());
    let data = root.join("data");
    let catalog = BotCatalog::load(data.join("ai_spawners_174.json")).unwrap();
    let raw_movers: HashMap<String, serde_json::Value> =
        serde_json::from_str(&fs::read_to_string(data.join("game_movers_174.json")).unwrap())
            .unwrap();
    let mut bots = catalog.make(PRACTICE_RANGE_MAP, |body| {
        let values = raw_movers
            .get(&format!("0x{body:016X}"))
            .or_else(|| raw_movers.get("0x04000000000003CF"));
        let number = |key, default| {
            values
                .and_then(|values| values.get(key))
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(default)
        };
        BotWalk::from_mover(
            number("run_forward", 5.5),
            number("accel_ground", 35.0),
            number("decel_ground_base", 15.0),
        )
    });
    assert_eq!(bots.len(), 15);
    assert_eq!(bots.iter().filter(|bot| bot.spawn.team == 1).count(), 11);
    assert_eq!(bots.iter().filter(|bot| bot.spawn.team == 0).count(), 4);
    assert_eq!(
        bots.iter()
            .filter(|bot| !bot.spawn.route.is_empty())
            .count(),
        6
    );
    assert_eq!(
        bots.iter()
            .filter(|bot| bot.spawn.hero == FAR_RUNNER)
            .count(),
        4
    );

    let mut roster = Sha256::new();
    for (index, bot) in bots.iter().enumerate() {
        let spawn = &bot.spawn;
        assert_eq!(bot.entity, BOT_ENTITY + index as u32);
        roster.update(bot.entity.to_le_bytes());
        roster.update(spawn.hero.to_le_bytes());
        roster.update(spawn.body.to_le_bytes());
        roster.update([spawn.team]);
        roster.update((spawn.health as f32).to_le_bytes());
        roster.update(spawn.yaw.to_le_bytes());
        // The pinned Python roster serialized its firing-placement marker.
        roster.update([u8::from(
            spawn.placement_graphs.contains(&0x0580_0000_0000_0b92),
        )]);
        roster.update(u32::try_from(spawn.name.len()).unwrap().to_le_bytes());
        roster.update(spawn.name.as_bytes());
        for value in
            bot.position
                .into_iter()
                .chain([bot.walk.speed, bot.walk.acceleration, bot.walk.brake])
        {
            roster.update((value as f32).to_le_bytes());
        }
        roster.update(i32::try_from(spawn.initial_index).unwrap().to_le_bytes());
        roster.update(u32::try_from(spawn.route.len()).unwrap().to_le_bytes());
        for &point in &spawn.route {
            for value in point {
                roster.update((value as f32).to_le_bytes());
            }
        }
    }
    // Generated by Python bots.make and world.movement_record with no floor data
    // (enUS "Training Bot" and zhCN "训练机器人" 104319 retail locales).
    let digest = format!("{:x}", roster.finalize());
    assert!(
        matches!(
            digest.as_str(),
            "04745e4f99dbbfa08bdef514d77ccc0b8e023e769efa4f5fb58e6f794f50ac4b"
                | "b89720924506c5186bb6411f0d33e2042be3ca05c21cde99341fee369f4ae925"
        ),
        "unexpected Practice Range bot roster digest: {digest}"
    );
    assert_eq!(
        route_vector(&mut bots, (1..=1300).chain([1325, 1955, 1956, 1960])),
        "b149457ffd1e86f976def1ffb6d53c7a955582cced2fbcc03fd424c1a0a893e9"
    );
}
#[test]
fn idle_bot_combat_impulse_uses_capsule_and_ticks_once() {
    let mut bot = self::walker([0.0, 0.0, 10.0]);
    Arc::get_mut(&mut bot.spawn).unwrap().route.clear();
    assert!(!bot.patrol_active());
    let settings = MoverSettings::default();
    let mut floor = |_, _, top, bottom| (bottom <= 0.0 && 0.0 <= top).then_some(0.0);
    bot.attach_collision(
        &settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        0x08,
        floor,
    );
    let start = bot.position;
    bot.queue_velocity_changes(vec![(12, VelocityChange::Impulse([3.0, 7.0, 0.0]))]);
    assert!(!bot.step_combat_motion(11, &settings, &mut floor));
    assert!(bot.step_combat_motion(12, &settings, &mut floor));
    let first = bot.position;
    assert!(first[0] > start[0] && first[1] > start[1]);
    assert!(bot.step_combat_motion(12, &settings, &mut floor));
    assert_eq!(bot.position, first);
    assert!(bot.step_combat_motion(13, &settings, &mut floor));
    assert!(bot.position[1] > first[1]);
    assert!(bot.velocity_changes.is_empty());
}

#[test]
fn grounded_bot_moves_once_per_small_horizontal_impulse() {
    #[derive(Deserialize)]
    struct Contract {
        impulse: [f64; 3],
        arrival_ticks: Vec<u32>,
        max_travel_per_tick: f64,
    }
    let contract: Contract = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/bot-grounded-impulse-v1.json"
    ))
    .unwrap();
    let mut bot = self::walker([0.0, 0.0, 10.0]);
    let settings = MoverSettings::default();
    let mut floor = |_, _, top, bottom| (bottom <= 0.0 && 0.0 <= top).then_some(0.0);
    bot.attach_collision(
        &settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        0x08,
        floor,
    );
    for tick in contract.arrival_ticks {
        let old = bot.position;
        bot.queue_velocity_changes(vec![(tick, VelocityChange::Impulse(contract.impulse))]);
        assert!(bot.step_combat_motion(tick, &settings, &mut floor));
        let next = bot.position;
        assert!(next[0] > old[0] && next[0] - old[0] <= contract.max_travel_per_tick);
        assert_eq!(bot.velocity, [0.0; 3]);
        assert!(bot.step_combat_motion(tick, &settings, &mut floor));
        assert!(!bot.step_combat_motion(tick + 1, &settings, &mut floor));
        assert_eq!(bot.position, next);
    }
}

#[test]
fn grounded_velocity_below_movement_precision_releases_npc_steering() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/bot-grounded-impulse-v1.json"
    ))
    .unwrap();
    let settling = &fixture["settling"];
    let residue = serde_json::from_value(settling["velocity"].clone()).unwrap();
    let tick = u32::try_from(settling["tick"].as_u64().unwrap()).unwrap();
    let settings = MoverSettings::default();
    let room = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    let mut bot = self::walker([0.0, 0.0, 10.0]);
    let mut floor = |_, _, top, bottom| (bottom <= 0.0 && 0.0 <= top).then_some(0.0);
    bot.attach_collision(&settings, Arc::clone(&room), 0x18, floor);
    bot.velocity = residue;
    bot.combat_motion_tick = Some(tick - 1);
    assert!(!bot.step_combat_motion(tick, &settings, &mut floor));
    assert!(!bot.has_combat_motion());
    assert_eq!(bot.velocity, [0.0; 3]);
    let patrol = PatrolScript::load().unwrap();
    for next in tick..tick + 200 {
        bot.step(next, &patrol, floor).unwrap();
    }
    assert!(bot.position[2] > 0.1, "{:?}", bot.position);
    assert!(bot.input_tick.is_some());

    let mut airborne = self::walker([0.0, 0.0, 10.0]);
    airborne.attach_collision(&settings, room, 0x18, |_, _, _, _| None);
    airborne.velocity = residue;
    airborne.combat_motion_tick = Some(tick - 1);
    assert!(airborne.step_combat_motion(tick, &settings, &mut |_, _, _, _| None));
    assert!(airborne.has_combat_motion());
    assert!(airborne.velocity[1] < 0.0);
}

#[test]
fn scripted_walk_publishes_locomotion_only_for_horizontal_travel() {
    let input: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/ai-navigation-destination-v1.json"
    ))
    .unwrap();
    let contract = &input["observer_locomotion"];
    let target = serde_json::from_value(contract["walking_target"].clone()).unwrap();
    let throttle: [i8; 2] = serde_json::from_value(contract["walking_throttles"].clone()).unwrap();
    let yaw = contract["aim_yaw"].as_i64().unwrap() as i32;
    let speed = contract["speed"].as_f64().unwrap();
    let mut bot = self::walker(target);
    bot.yaw = f64::from(yaw);
    bot.attach_collision(
        &MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        0x18,
        |_, _, _, _| None,
    );
    bot.walk_to(10, target, speed, false, false);
    let walking = bot.movement(10);
    assert_eq!(walking.yaw, yaw);
    assert_eq!(walking.throttles, throttle);
    assert!(walking.velocity[2] > 0.0);

    let mut vertical_target = bot.position;
    vertical_target[1] = contract["vertical_target_y"].as_f64().unwrap();
    bot.move_to_objective(11, vertical_target, speed);
    let vertical = bot.movement(11);
    assert_eq!(vertical.yaw, yaw);
    assert_eq!(vertical.throttles, [0; 2]);
    assert_eq!(vertical.input_frame, Some(10));
    assert_eq!(vertical.input_throttles, throttle);
    assert!(vertical.velocity[1] > 0.0);
    assert!(bot.record_due(11, 4));
}

#[test]
fn bot_contact_separation_does_not_become_knockback_velocity() {
    #[derive(Deserialize)]
    struct Overlap {
        blocker_offset: f32,
        impulse: [f64; 3],
        minimum_separation: f64,
        horizontal_tolerance: f64,
    }
    let contract: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/bot-grounded-impulse-v1.json"
    ))
    .unwrap();
    let input: Overlap = serde_json::from_value(contract["overlap"].clone()).unwrap();
    let mut bot = self::walker([0.0, 0.0, 10.0]);
    Arc::get_mut(&mut bot.spawn).unwrap().route.clear();
    let settings = MoverSettings::default();
    let mut floor = |_, _, top, bottom| (bottom <= 0.0 && 0.0 <= top).then_some(0.0);
    bot.attach_collision(
        &settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        0x08,
        floor,
    );
    let mut overlapping = bot.contact_capsule(&settings);
    overlapping.position[0] += input.blocker_offset;
    let start = bot.position;
    bot.set_movement_blockers(12, vec![overlapping]);
    bot.queue_velocity_changes(vec![(12, VelocityChange::Impulse(input.impulse))]);
    assert!(bot.step_combat_motion(12, &settings, &mut floor));
    assert!(
        bot.position[0] < start[0] - input.minimum_separation,
        "{:?}",
        bot.position
    );
    assert!(
        bot.velocity[0].abs() < input.horizontal_tolerance,
        "{:?}",
        bot.velocity
    );
    let displaced_x = bot.position[0];
    assert!(bot.step_combat_motion(13, &settings, &mut floor));
    assert!(
        (bot.position[0] - displaced_x).abs() < input.horizontal_tolerance,
        "{:?}",
        bot.position
    );
}

#[test]
fn stationary_bot_returns_to_anchor_and_restores_spawn_yaw_after_impulse() {
    let mut bot = self::walker([0.0, 0.0, 10.0]);
    Arc::get_mut(&mut bot.spawn).unwrap().route.clear();
    let settings = MoverSettings::default();
    let mut floor = |_, _, top, bottom| (bottom <= 0.0 && 0.0 <= top).then_some(0.0);
    bot.attach_collision(
        &settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        0x08,
        floor,
    );
    bot.queue_velocity_changes(vec![(12, VelocityChange::Impulse([6.0, 0.0, 0.0]))]);
    for tick in 12..=40 {
        if !bot.step_combat_motion(tick, &settings, &mut floor) {
            break;
        }
    }
    assert!(bot.has_anchor_return());
    assert!(planar_distance(bot.position, bot.spawn.position) > ARRIVED);

    let patrol = PatrolScript::load().unwrap();
    let mut tick = 41;
    while bot.has_anchor_return() && tick < 200 {
        bot.rejoin_patrol(tick, |start, destination| {
            PathQuery::Found(vec![start, destination])
        });
        bot.step(tick, &patrol, &mut floor).unwrap();
        tick += 1;
    }
    assert!(!bot.has_anchor_return());
    assert!(planar_distance(bot.position, bot.spawn.position) <= ARRIVED);
    assert!((bot.yaw - f64::from(bot.spawn.yaw)).abs() <= EPSILON);
}

#[test]
fn respawned_bot_delays_hitbox_until_records_from() {
    let bot = self::walker([0.0, 0.0, 10.0]);
    assert!(bot.spawn_hitbox_ready(0));
    let respawned = bot.respawned(BOT_ENTITY + 1, 50);
    assert!(!respawned.spawn_hitbox_ready(49));
    assert!(respawned.spawn_hitbox_ready(50));
    assert!(respawned.spawn_hitbox_ready(51));
}

#[test]
fn same_tick_helix_impulses_merge_without_stacking() {
    let mut bot = self::walker([0.0, 0.0, 10.0]);
    let settings = MoverSettings::default();
    let mut floor = |_, _, top, bottom| (bottom <= 0.0 && 0.0 <= top).then_some(0.0);
    bot.attach_collision(
        &settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        0x08,
        floor,
    );
    bot.queue_velocity_changes(vec![
        (12, VelocityChange::Impulse([4.0, 6.0, 0.0])),
        (12, VelocityChange::Impulse([4.0, 6.0, 0.0])),
        (12, VelocityChange::Impulse([4.0, 6.0, 0.0])),
    ]);
    assert!(bot.step_combat_motion(12, &settings, &mut floor));
    assert!(bot.velocity[0] <= 4.0 + 1.0e-4, "{:?}", bot.velocity);
    assert!(bot.velocity[1] <= 6.0 + 1.0e-4, "{:?}", bot.velocity);
}

#[test]
fn combat_motion_applies_status_set_velocity_and_rejoin_backs_off() {
    let mut bot = self::walker([0.0, 0.0, 10.0]);
    let settings = MoverSettings::default();
    let mut floor = |_, _, top, bottom| (bottom <= 0.0 && 0.0 <= top).then_some(0.0);
    bot.attach_collision(
        &settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        0x08,
        floor,
    );
    bot.queue_status_velocity_changes(vec![(12, VelocityChange::SetVelocity([0.0, 1.0, -20.0]))]);
    assert!(bot.has_combat_motion());
    bot.clear_script_velocity_changes();
    assert!(bot.has_combat_motion());
    assert!(bot.step_combat_motion(12, &settings, &mut floor));
    assert!(
        bot.position[2] < 10.0 - 0.1,
        "SetVelocity knockback should move bot along -Z, got {:?}",
        bot.position
    );

    // Failed patrol rejoin must exponentially back off instead of running A* every tick.
    bot.clear_velocity_changes();
    bot.velocity = [0.0; 3];
    let mut queries = 0usize;
    bot.position = [4.0, 0.0, 10.0];
    bot.walk_route = None;
    for tick in 100..165 {
        bot.rejoin_patrol(tick, |_, _| {
            queries += 1;
            PathQuery::NoPath
        });
    }
    assert_eq!(
        queries, 2,
        "rejoin_patrol should exponentially back off after NoPath"
    );
}
