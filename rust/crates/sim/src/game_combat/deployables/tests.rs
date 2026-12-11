const WRECKING_BALL_MINE_DEF: u64 = 0x0400_0000_0000_2578;
const MINE_ARM_TICKS: u32 = 94;
use super::*;
use crate::{
    mover::VelocityChange,
    mover_modifiers::{Operation as ModOp, SPEED_SLOT},
    script_init::{PetSpawn, VelocityOp},
};
use serde_json::json;

#[derive(Default)]
struct StubWorld {
    owner: u32,
    spawned: Vec<(u32, PetSpawn)>,
    despawned: Vec<u32>,
    velocity_ops: Vec<(u32, Vec<VelocityOp>)>,
}

impl crate::script_init::World for StubWorld {
    fn admits_generic_player_runtime(&self, site: Site) -> bool {
        site.entity == self.owner
    }

    fn entity_variable(&mut self, _entity: u32, _id: u32) -> Option<Value> {
        None
    }

    fn position(&mut self, entity: u32) -> Option<[f64; 3]> {
        (entity == self.owner).then_some([1.0, 2.0, 3.0])
    }

    fn spawn_pet(&mut self, site: Site, spawn: PetSpawn) -> Option<u32> {
        if site.entity != self.owner {
            return None;
        }
        let id = 0xc008_0042;
        self.spawned.push((id, spawn));
        Some(id)
    }

    fn despawn_pet(&mut self, site: Site, entity: u32) -> bool {
        if site.entity != self.owner {
            return false;
        }
        self.despawned.push(entity);
        true
    }

    fn apply_velocity_ops(&mut self, site: Site, frame: u32, ops: &[VelocityOp]) -> bool {
        if site.entity != self.owner {
            return false;
        }
        self.velocity_ops.push((frame, ops.to_vec()));
        true
    }
}

fn single_state_store(state_node: Json) -> Arc<GraphStore> {
    let bundle = json!({
        "version": 1,
        "bodies": {},
        "missing": [],
        "graphs": [{
            "index": 1,
            "items": 2,
            "states": [1],
            "entries": [0],
            "remote": [],
            "sync_vars": [],
            "containers": {},
            "unknown_nodes": [],
            "fields": {},
            "header": {
                "m_nodesBitCount": 4,
                "m_statesBitCount": 4,
                "m_remoteSyncNodesBitCount": 4,
                "m_syncVarsBitCount": 4
            },
            "nodes": [
                {
                    "pos": 0, "uid": 0, "rid": 0, "remote": -1,
                    "class": "STUStatescriptEntry",
                    "state": null, "server_only": false, "client_only": false,
                    "fields": {
                        "m_outPlug": {
                            "$": "STUStatescriptOutputPlug",
                            "links": [[1, "m_beginPlug"]]
                        }
                    }
                },
                state_node
            ]
        }]
    });
    Arc::new(GraphStore::from_json(bundle.to_string().as_bytes()).unwrap())
}

#[test]
fn pet_state_spawns_writes_output_variable_and_despawns_on_end() {
    let graphs = single_state_store(json!({
        "pos": 1, "uid": 1, "rid": 1, "remote": -1,
        "class": "STUStatescriptStatePet",
        "state": 0, "server_only": false, "client_only": false,
        "fields": {
            "m_2BBEEAB8": 1,
            "m_beginPlug": { "$": "STUStatescriptInputPlug", "links": [] },
            "m_entityDefinition": { "$": "STU_8556841E", "m_entityDef": "0x040000000000011A" },
            "m_888BCD8B": { "$": "STUConfigVarBone", "m_bone": "0x088000000000008C" },
            "m_AA26E7DD": { "$": "STU_B5A0CAF0" },
            "m_B3019338": { "$": "STUConfigVarDynamic", "m_60DB8F99": 0, "m_identifier": 38 }
        }
    }));
    let owner = 0xa000_0101;
    let mut world = StubWorld {
        owner,
        ..Default::default()
    };
    let mut component = Component::start(
        graphs,
        owner,
        Variables::new(),
        vec![Root::new(1, 1)],
        1,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert_eq!(world.spawned.len(), 1);
    assert_eq!(world.spawned[0].0, 0xc008_0042);
    assert_eq!(world.spawned[0].1.definition, 0x0400_0000_0000_011a);
    assert_eq!(world.spawned[0].1.attach, Some(owner));
    let snap = component.snapshot().unwrap();
    assert_eq!(
        snap.instances[&1].variables.get(&38),
        Some(&Value::Entity(0xc008_0042))
    );

    component.debug_end_state(1, 0, &mut world).unwrap();
    assert_eq!(world.despawned, vec![0xc008_0042]);
    let snap = component.snapshot().unwrap();
    assert_eq!(snap.instances[&1].variables.get(&38), Some(&Value::Null));
}

#[test]
fn landed_projectile_target_filter_inherits_each_owner_team() {
    use crate::world::{ComponentValue, Operation};
    use sha2::{Digest, Sha256};

    let fixture: Json = serde_json::from_str(include_str!(
        "../../../../../../fixtures/behavior/projectile-impact-spawn-v1.json"
    ))
    .unwrap();
    let mut sim = RoomSimulation::new(Vec::new()).unwrap();
    sim.set_script_graphs(proximity::fixture(WRECKING_BALL_MINE_DEF), 1);
    for case in fixture["landed_team_filters"].as_array().unwrap() {
        let team = u8::try_from(case["owner_team"].as_u64().unwrap()).unwrap();
        let expected = case["component_26"].as_u64().unwrap();
        sim.spawn_impact_deployable(
            0xa000_0101,
            team,
            ImpactSpawn {
                definition: WRECKING_BALL_MINE_DEF,
                on_spawn_graph: None,
            },
            [1.0, 2.0, 3.0],
            0,
            1,
        );
        let updates = sim.take_created();
        assert_eq!(updates.len(), 1);
        let Some(Operation::Create(create)) = &updates[0].operation else {
            panic!("expected the landed projectile create");
        };
        let filter = create.components.iter().find(|c| c.index == 26).unwrap();
        assert_eq!(filter.fields, [Some(ComponentValue::Id(expected))]);
        // The pinned Python writer accepts components in caller order. Encode 26 then 51 on both sides.
        let wire = crate::world::create(0, create).unwrap();
        assert_eq!(wire.bit_len(), 632);
        assert_eq!(
            format!("{:x}", Sha256::digest(wire.into_bytes())),
            case["aligned_create_sha256"].as_str().unwrap()
        );
        let entity = updates[0].entity;
        let damage = fixture["late_observer"]["damage"].as_f64().unwrap();
        assert_eq!(
            sim.damage_barrier_or_deployable(entity, false, damage, 2, 2, Duration::ZERO),
            damage
        );
        let current = fixture["late_observer"]["remaining_health"]
            .as_f64()
            .unwrap();
        let mut expected = create.clone();
        let health = expected
            .components
            .iter_mut()
            .find(|c| c.index == 51)
            .unwrap();
        let Some(ComponentValue::Blob20(pool)) = &mut health.fields[0] else {
            panic!("missing base health pool");
        };
        pool[8..12].copy_from_slice(&(current as f32).to_le_bytes());
        let late = sim
            .deployable_creates()
            .find(|u| u.entity == entity)
            .unwrap();
        assert_eq!(late.operation, Some(Operation::Create(expected)));
    }
}

#[test]
fn room_pet_and_impact_deployable_replicate_and_expire() {
    let mut sim = RoomSimulation::new(Vec::new()).unwrap();
    let owner = 0xa000_0101;
    let pet_id = next_pet_wire_id();
    sim.spawn_room_pet(
        owner,
        0,
        pet_id,
        0x0400_0000_0000_0223,
        None,
        [3.0, 1.0, -4.0],
        0,
        None,
        None,
        10,
    );
    assert_eq!(sim.active_room_pets(), 1);
    let created = sim.take_created();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].entity, pet_id);

    sim.spawn_impact_deployable(
        owner,
        0,
        ImpactSpawn {
            definition: 0x0400_0000_0000_14a1,
            on_spawn_graph: None,
        },
        [5.0, 0.0, 2.0],
        0,
        10,
    );
    assert_eq!(sim.active_room_deployables(), 1);
    let dep_creates = sim.take_created();
    assert_eq!(dep_creates.len(), 1);
    let dep_wire = dep_creates[0].entity;

    // Advancing past scriptless TTL retires the deployable automatically.
    sim.advance_deployables(10 + SCRIPTLESS_DEPLOYABLE_TICKS);
    assert_eq!(sim.active_room_deployables(), 0);
    assert!(sim.take_retired_enemies().contains(&dep_wire));

    // Retiring the owner cleans up active pets cleanly.
    sim.retire_owner_pets_and_deployables(owner);
    assert_eq!(sim.active_room_pets(), 0);
    assert!(sim.take_retired_enemies().contains(&pet_id));
}

#[test]
fn summoned_character_projections_expose_scripted_room_pets() {
    let body_graph: u32 = 0x0033;
    let schema = json!({
        "version": 1, "missing": [], "bodies": {},
        "graphs": [{
            "index": body_graph, "items": 0,
            "nodes": [], "states": [], "entries": [], "remote": [], "sync_vars": [],
            "containers": {}, "unknown_nodes": [],
            "header": {"m_nodesBitCount": 1, "m_statesBitCount": 1,
                "m_remoteSyncNodesBitCount": 1, "m_syncVarsBitCount": 1},
            "fields": {},
        }],
        "entities": {
            "0x0400000000000223": {
                "name": "Synthetic scripted pet", "weapons": [],
                "graphs": [{"graph": body_graph, "m_75408640": 0}]
            }
        }
    });
    let graphs = Arc::new(
        crate::script_graph::GraphStore::from_json(&serde_json::to_vec(&schema).unwrap()).unwrap(),
    );
    let mut sim = RoomSimulation::new(Vec::new()).unwrap();
    sim.set_script_graphs(graphs, 1);
    sim.set_script_codecs(Arc::new(
        crate::script_codecs::CodecTable::from_json(r#"{"classes":{}}"#).unwrap(),
    ));
    let owner = 0xa000_0101;
    let pet = next_pet_wire_id();
    sim.spawn_room_pet(
        owner,
        0,
        pet,
        0x0400_0000_0000_0223,
        None,
        [3.0, 1.0, -4.0],
        0,
        None,
        None,
        10,
    );
    assert_eq!(sim.active_room_pets(), 1);
    let projected: Vec<u32> = sim
        .summoned_character_projections()
        .map(|(projection, _)| projection.snapshot.entity)
        .collect();
    assert_eq!(projected, vec![pet]);
    #[derive(serde::Deserialize)]
    struct ModifierCase {
        stat: u64,
        value: f64,
    }
    let case: ModifierCase = serde_json::from_str(include_str!(
        "../../../../../../fixtures/behavior/pet-script-modifiers-v1.json"
    ))
    .unwrap();
    let ecs_entity = sim.actors_index().pet_entities[&pet];
    let site = Site {
        entity: pet,
        instance: 1,
        graph: body_graph,
        node: Some(1),
    };
    let entry = crate::script_init::CombatModEntry {
        stat: case.stat,
        multiplicative: false,
        value: case.value,
        cc_immune: false,
    };
    {
        let mut host = crate::room_script_world::RoomScriptWorld::new(&mut sim.world, ecs_entity);
        assert!(crate::script_init::World::set_combat_mod(
            &mut host,
            site,
            Some(entry)
        ));
    }
    assert!(
        sim.world
            .get::<crate::room_script_world::components::ScriptTagsAndModsComponent>(ecs_entity)
            .unwrap()
            .combat_mods
            .contains_key(&site)
    );
    assert!(sim.start_pet_vm_on_demand(pet).is_some());
    assert!(
        sim.world
            .get::<crate::room_script_world::components::ScriptTagsAndModsComponent>(ecs_entity)
            .unwrap()
            .combat_mods
            .contains_key(&site)
    );
    {
        let mut host = crate::room_script_world::RoomScriptWorld::new(&mut sim.world, ecs_entity);
        assert!(crate::script_init::World::set_combat_mod(
            &mut host, site, None
        ));
    }
    assert!(
        sim.world
            .get::<crate::room_script_world::components::ScriptTagsAndModsComponent>(ecs_entity)
            .unwrap()
            .combat_mods
            .is_empty()
    );
    sim.retire_owner_pets_and_deployables(owner);
    assert_eq!(sim.summoned_character_projections().count(), 0);
}

#[test]
fn revealed_unattached_pets_publish_their_pose_without_publishing_hidden_pets() {
    #[derive(serde::Deserialize)]
    struct Case {
        position: [f64; 3],
        visibility_samples: Vec<bool>,
    }
    let case: Case = serde_json::from_str(include_str!(
        "../../../../../../fixtures/behavior/pet-reveal-movement-v1.json"
    ))
    .unwrap();
    let mut sim = RoomSimulation::new(Vec::new()).unwrap();
    let pet = next_pet_wire_id();
    sim.spawn_room_pet(
        1,
        0,
        pet,
        0x0400_0000_0000_0223,
        None,
        case.position,
        0,
        None,
        None,
        1,
    );
    let entity = sim.actors_index().pet_entities[&pet];
    assert!(sim.published_pet_movements().next().is_none());
    for (hidden, expected) in case
        .visibility_samples
        .into_iter()
        .zip([false, true, false, true])
    {
        sim.world
            .get_mut::<RoomPet>(entity)
            .unwrap()
            .observe_script_hidden(hidden);
        assert_eq!(
            sim.published_pet_movements()
                .any(|update| update.entity == pet),
            expected
        );
    }
    sim.world.get_mut::<RoomPet>(entity).unwrap().attach = Some(1);
    assert!(
        sim.published_pet_movements()
            .all(|update| update.entity != pet)
    );
}

#[test]
fn late_observers_receive_live_deployables_and_their_retirement() {
    use std::borrow::Borrow;

    use crate::{
        game_egress::GameEgress,
        game_heroes::HeroCatalog,
        game_replication::WorldDelivery,
        match_scene::{PlayerAppearance, PlayerCard},
        scene_assets::PreparedScene,
        world::health,
    };

    #[derive(serde::Deserialize)]
    struct Input {
        spawn_tick: u32,
        join_tick: u32,
        expire_tick: u32,
        definition: String,
        health: f64,
        positions: [[f64; 3]; 2],
        observed_positions: [[f64; 3]; 2],
        observed_yaws: [i32; 2],
        damage_before_join: [f64; 2],
        damage_before_create_ack: f64,
    }
    let fixture: Json = serde_json::from_str(include_str!(
        "../../../../../../fixtures/behavior/late-join-deployables-v1.json"
    ))
    .unwrap();
    assert_eq!(fixture["schema_version"], 1);
    assert_eq!(fixture["evidence"], "synthetic-rust");
    let case: Input = serde_json::from_value(fixture["input"].clone()).unwrap();
    let definition = orpheus_core::parse_guid(&case.definition).unwrap();
    let body_graph: u32 = 0x0033;
    let schema = json!({
        "version": 1, "missing": [], "bodies": {},
        "graphs": [{
            "index": body_graph, "items": 0,
            "nodes": [], "states": [], "entries": [], "remote": [], "sync_vars": [],
            "containers": {}, "unknown_nodes": [],
            "header": {"m_nodesBitCount": 1, "m_statesBitCount": 1,
                "m_remoteSyncNodesBitCount": 1, "m_syncVarsBitCount": 1},
            "fields": {"m_publicSchema": {"m_entries": [{
                "m_0D09D2D9": "0x0D800000000000C7",
                "m_value": {"m_value": case.health}
            }]}}
        }],
        "entities": {
            (case.definition.clone()): {
                "name": "Synthetic deployable", "weapons": [], "graphs": [{"graph": body_graph, "m_75408640": 0}]
            }
        }
    });
    let graphs = Arc::new(GraphStore::from_json(&serde_json::to_vec(&schema).unwrap()).unwrap());
    let mut scene = PreparedScene::fixture_for_owner_admission(HeroCatalog::default());
    let sim = scene.simulation_mut();
    sim.set_script_graphs(graphs, 1);
    let peer = 0xa000_0100;
    let owner = 0xa000_0201;
    let pet = next_pet_wire_id();
    sim.spawn_room_pet(
        owner,
        1,
        pet,
        definition,
        None,
        case.positions[0],
        0,
        None,
        None,
        case.spawn_tick,
    );
    sim.spawn_impact_deployable(
        owner,
        1,
        ImpactSpawn {
            definition,
            on_spawn_graph: None,
        },
        case.positions[1],
        0,
        case.spawn_tick,
    );
    let created = sim.take_created();
    assert_eq!(created.len(), 2);
    assert_eq!(created[0].entity, pet);
    let deployable = created[1].entity;
    let wires = [pet, deployable];
    {
        let mut room_pet = sim.pet_mut(pet).unwrap();
        room_pet.position = case.observed_positions[0];
        room_pet.yaw = case.observed_yaws[0];
    }
    {
        let mut room_deployable = sim.deployable_mut(deployable).unwrap();
        room_deployable.position = case.observed_positions[1];
        room_deployable.yaw = case.observed_yaws[1];
    }
    for (index, wire) in wires.into_iter().enumerate() {
        let damage = case.damage_before_join[index];
        assert_eq!(
            sim.damage_barrier_or_deployable(
                wire,
                index == 0,
                damage,
                peer,
                case.join_tick - 1,
                Duration::ZERO
            ),
            damage
        );
    }
    assert_eq!(sim.take_scripted_health().len(), 2);
    assert!(sim.take_created().is_empty());

    let card = PlayerCard::default();
    let viewer = PlayerAppearance {
        entity: peer,
        slot: 0,
        team: 0,
        card: &card,
    };
    let mut delivery = WorldDelivery::new(peer);
    let mut egress = GameEgress::default();
    delivery.start(&scene, &viewer, case.join_tick).unwrap();
    for wire in wires {
        assert!(delivery.tracks_current_bot(wire));
        assert!(!delivery.identity_ready(wire));
    }
    let sim = scene.simulation_mut();
    assert_eq!(
        sim.damage_barrier_or_deployable(
            pet,
            true,
            case.damage_before_create_ack,
            peer,
            case.join_tick,
            Duration::ZERO
        ),
        case.damage_before_create_ack
    );
    for update in sim.take_scripted_health() {
        delivery.queue_health(update);
    }
    assert!(delivery.health_pending(pet));

    let ready = delivery.ready();
    for (index, wire) in wires.into_iter().enumerate() {
        let mut pending = ready.iter().filter_map(|item| {
            let update: &EntityUpdate = item.borrow();
            (update.entity == wire).then_some(update)
        });
        let Some(Operation::Create(create)) = &pending.next().expect("late-join create").operation
        else {
            panic!("expected durable deployable create");
        };
        assert!(pending.next().is_none(), "health must wait for create ACK");
        assert_eq!(create.definition, definition);
        assert_eq!(
            create.position,
            case.observed_positions[index].map(|axis| axis as f32)
        );
        assert_eq!(
            create.rotation,
            yaw_rotation(f64::from(case.observed_yaws[index]))
        );
        assert!(create.movement_parent.is_none());
        assert!(create.components.contains(&health(
            (case.health - case.damage_before_join[index]) as f32,
            case.health as f32,
            0.0,
            0.0
        )));
    }

    let send = |delivery: &mut WorldDelivery, egress: &mut GameEgress<_>, tick, sequence| {
        delivery
            .send_frame(tick, Vec::new(), false, None, egress, |_| {
                Ok::<_, ()>(sequence)
            })
            .unwrap();
        delivery.acknowledge(egress.acknowledge(sequence + 1, 1), Duration::ZERO);
    };
    let mut sequence = 0;
    for _ in 0..8 {
        send(&mut delivery, &mut egress, case.join_tick, sequence);
        sequence += 1;
        if wires.into_iter().all(|wire| delivery.identity_ready(wire)) {
            break;
        }
    }
    assert!(wires.into_iter().all(|wire| delivery.identity_ready(wire)));
    assert!(delivery.ready().iter().any(|item| {
        let update: &EntityUpdate = item.borrow();
        update.entity == pet && matches!(update.operation, Some(Operation::Update(_)))
    }));
    send(&mut delivery, &mut egress, case.join_tick + 1, sequence);
    assert!(!delivery.health_pending(pet));

    let sim = scene.simulation_mut();
    sim.advance_deployables(case.expire_tick);
    sim.despawn_room_pet(pet);
    let retired = sim.take_retired_enemies();
    assert_eq!(retired.len(), 2);
    for wire in wires {
        assert!(retired.contains(&wire));
        delivery.retire_enemy(wire);
        assert!(!delivery.tracks_current_bot(wire));
        assert!(delivery.identity_ready(wire));
    }
    let pending = delivery.ready();
    assert!(wires.into_iter().all(|wire| pending.iter().any(|item| {
        let update: &EntityUpdate = item.borrow();
        update.entity == wire && update.operation == Some(Operation::Destroy)
    })));
    send(&mut delivery, &mut egress, case.expire_tick, sequence + 1);
    assert!(wires.into_iter().all(|wire| !delivery.identity_ready(wire)));

    let mut later = WorldDelivery::new(peer);
    later.start(&scene, &viewer, case.expire_tick + 1).unwrap();
    assert!(
        wires
            .into_iter()
            .all(|wire| !later.tracks_current_bot(wire))
    );
}

#[test]
fn movement_mod_handles_forced_velocity_and_inline_mover_component() {
    let graphs = single_state_store(json!({
        "pos": 1, "uid": 1, "rid": 1, "remote": -1,
        "class": "STU_316CFEF2",
        "state": 0, "server_only": false, "client_only": false,
        "fields": {
            "m_2BBEEAB8": 1,
            "m_beginPlug": { "$": "STUStatescriptInputPlug", "links": [] },
            "m_BC5E91CF": [
                {
                    "$": "STU_09F9B1FE",
                    "m_CFEC5F76": 1,
                    "m_9B7A63EA": {
                        "$": "STUConfigVarDynamic",
                        "m_60DB8F99": 1,
                        "m_identifier": 100
                    }
                },
                {
                    "$": "STU_ED2B22BD",
                    "m_9B7A63EA": {
                        "$": "STUCharacterMoverComponent",
                        "m_19452F15": 11.0,
                        "m_E631BA84": 7.0,
                        "m_1FF06061": 0
                    }
                }
            ]
        }
    }));
    let owner = 0xa000_0101;
    let mut world = StubWorld {
        owner,
        ..Default::default()
    };
    let mut component = Component::start(
        graphs,
        owner,
        Variables::from([(100, Value::Vector([12.0, 99.0, -4.0]))]),
        vec![Root::new(1, 1)],
        1,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert_eq!(world.velocity_ops.len(), 1);
    assert_eq!(
        world.velocity_ops[0].1,
        vec![VelocityOp::SetHorizontalVector([12.0, -4.0])]
    );
    // Verify horizontal velocity change preserves Y component.
    let mut vel = [0.0, -7.5, 0.0];
    VelocityChange::SetHorizontalVelocity([12.0, -4.0]).apply(&mut vel);
    assert_eq!(vel, [12.0, -7.5, -4.0]);

    // Verify inline STUCharacterMoverComponent modifiers were published.
    let mods = component.movement_modifiers(&mut world).unwrap().unwrap();
    assert!(mods.values().any(|m| {
        m.index == SPEED_SLOT && m.operation == ModOp::Multiply && (m.value - 2.0).abs() < 1e-4
    }));
    assert!(mods.values().any(|m| {
        m.index == 2 && m.operation == ModOp::Multiply && (m.value - 2.0).abs() < 1e-4
    }));
    assert!(
        mods.values()
            .any(|m| m.index == 22 && m.operation == ModOp::Set && m.value == 0.0)
    );

    // Verify next tick re-applies continuous forced velocity automatically.
    component.advance_unposed(2, false, &mut world).unwrap();
    assert!(world.velocity_ops.len() >= 2);
}

#[test]
fn play_script_stun_extracts_authored_duration_from_shared_control_graph() {
    let graphs = GraphStore::from_json(
        br#"{"version":1,"graphs":[{"index":8782,"header":{"m_nodesBitCount":1,"m_statesBitCount":1,"m_remoteSyncNodesBitCount":1,"m_syncVarsBitCount":1},"fields":{"m_publicSchema":{"m_entries":[{"m_0D09D2D9":"0x0D800000000000D7","m_value":{"$":"STUConfigVarFloat","m_value":0.5}}]}},"items":0,"nodes":[],"states":[],"entries":[],"remote":[],"sync_vars":[],"containers":{},"unknown_nodes":[]}],"bodies":{},"missing":[]}"#,
    )
    .unwrap();
    let req = PlayScript {
        policy: 0,
        overrides: vec![(STUN_DURATION_VAR, Value::Float(0.8))],
        graph: 0x224e,
        source: 0xa000_0101,
        parameters: vec![],
        auto_retire: false,
    };
    assert_eq!(extract_play_script_stun_ticks(&graphs, &req), Some(50));

    let other = PlayScript {
        graph: 0x1234,
        ..req
    };
    assert_eq!(extract_play_script_stun_ticks(&graphs, &other), None);
}

#[test]
fn solid_wall_pillars_block_both_teams_and_expose_solid_capsules() {
    let mut sim = RoomSimulation::new(Vec::new()).unwrap();
    let owner = 0xa000_0101;
    let mut pillars = Vec::new();
    for idx in -2i32..=2i32 {
        let id = next_pet_wire_id();
        sim.spawn_room_pet(
            owner,
            0,
            id,
            0x0400_0000_0000_0932,
            None,
            [f64::from(idx) * 1.6, 0.0, 6.0],
            0,
            Some(400.0),
            None,
            10,
        );
        if let Some(mut pet) = sim.pet_mut(id) {
            pet.solid_wall = true;
        }
        pillars.push(id);
    }
    assert_eq!(pillars.len(), 5);
    assert_eq!(sim.solid_wall_capsules().len(), 5);
    // Rays from BOTH allied (team 0) and enemy (team 1) are blocked by the solid wall.
    assert!(
        sim.probe_barrier_ray(Some(0), false, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], 20.0)
            .is_some()
    );
    assert!(
        sim.probe_barrier_ray(Some(1), false, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], 20.0)
            .is_some()
    );
    // Breaking the center pillar opens a gap while the remaining 4 pillars stay solid.
    let center_wire = pillars[2];
    let now = Duration::from_secs(1);
    sim.damage_barrier_or_deployable(center_wire, true, 450.0, 0xa000_0201, 12, now);
    sim.advance_deployables(13);
    assert_eq!(sim.solid_wall_capsules().len(), 4);
}

#[test]
fn duplicate_expiry_and_soul_anchor_resurrect_settle_cleanly() {
    let mut sim = RoomSimulation::new(Vec::new()).unwrap();
    let owner = 0xa000_0100;
    let orig_body = 0x0400_0000_0000_2593;
    sim.start_echo_duplicate(owner, orig_body, 100);
    sim.advance_deployables(100 + 62 * 14);
    assert_eq!(sim.take_pending_duplicate_revert(owner), None);
    sim.advance_deployables(100 + 62 * 15);
    assert_eq!(sim.take_pending_duplicate_revert(owner), Some(orig_body));

    let body = crate::game_replication::BodyId {
        entity: 0xa000_0101,
        generation: 1,
    };
    sim.spawn_soul_anchor(body, None, 0, [10.0, 0.0, 10.0], 1000);
    assert!(
        sim.try_resurrect_nearest_ally(0, 0, [25.0, 0.0, 25.0], 200, Duration::from_secs(3))
            .is_none()
    );
    let revived =
        sim.try_resurrect_nearest_ally(0, 0, [12.0, 0.0, 11.0], 200, Duration::from_secs(3));
    assert_eq!(revived.map(|a| a.body), Some(body));
    let remaining_anchors = sim
        .world
        .query::<&crate::game_combat::SoulAnchorComponent>()
        .iter(&sim.world)
        .count();
    assert_eq!(remaining_anchors, 0);
}

#[test]
fn wrecking_ball_minefield_spawns_fifteen_shootable_mines_and_detonates_after_arming() {
    use crate::game_combat::tests::{fixture_bots, fixture_ground};
    use crate::game_projectiles::ImpactSpawn;
    use crate::script_graph::RoomSpatialNeeds;

    let mut enemy = fixture_bots().remove(0);
    enemy.position = [0.0, 0.0, 0.5];
    let enemy_wire = enemy.entity;
    let mut sim = RoomSimulation::new(vec![enemy]).unwrap();
    sim.enable_spatial_queries(
        false,
        Arc::new(fixture_ground()),
        RoomSpatialNeeds::EntityFacts,
    );
    sim.set_script_graphs(proximity::fixture(WRECKING_BALL_MINE_DEF), 1);
    let owner = 0xa000_0101;
    let spawn = ImpactSpawn {
        definition: WRECKING_BALL_MINE_DEF,
        on_spawn_graph: None,
    };
    // Spawn all 15 retail Minefield mines and verify none are prematurely evicted.
    for i in 0..15u32 {
        let pos = if i == 0 {
            [0.0, 0.0, 0.0]
        } else {
            [10.0 + f64::from(i), 0.0, 10.0]
        };
        sim.spawn_impact_deployable(owner, 0, spawn, pos, 0, 10);
    }
    assert_eq!(sim.active_room_deployables(), 15);
    let (first_mine, first_dep) = sim.iter_deployables().next().unwrap();
    assert_eq!(first_dep.vitals.as_ref().map(Vitals::maximum), Some(50.0));

    // Wrecking Ball shooting near his own 50 HP mine must NOT trigger Ashe Dynamite detonation.
    assert!(
        sim.detonate_owner_deployable_ray(
            owner,
            0,
            false,
            [0.0, 0.2, -2.0],
            [0.0, 0.0, 1.0],
            10.0,
            20,
            Duration::from_secs(1),
        )
        .is_none()
    );
    assert_eq!(sim.active_room_deployables(), 15);

    // Enemy shots hit the mine hitbox and destroy a 50 HP mine cleanly.
    let (shootable_wire, shootable_dep) = sim.iter_deployables().nth(1).unwrap();
    let target_pos = shootable_dep.position;
    let probe = sim.probe_barrier_ray(
        Some(1),
        false,
        [target_pos[0], target_pos[1] + 0.15, target_pos[2] - 2.0],
        [0.0, 0.0, 1.0],
        10.0,
    );
    assert_eq!(
        probe.map(|(w, is_pet, _, _)| (w, is_pet)),
        Some((shootable_wire, false))
    );
    sim.damage_barrier_or_deployable(
        shootable_wire,
        false,
        50.0,
        enemy_wire,
        25,
        Duration::from_secs(1),
    );
    sim.advance_deployables(26);
    assert!(sim.deployable(shootable_wire).is_none());
    assert_eq!(sim.active_room_deployables(), 14);

    // Before the 1.5s arming delay (`MINE_ARM_TICKS = 94`), enemy at 0.5m does NOT detonate mine 0.
    sim.prepare_spatial_frame(10 + 60).unwrap();
    sim.advance_deployables(10 + 60);
    assert!(sim.deployable(first_mine).is_some());

    // After 1.5s arming (`tick >= 10 + 94`), mine 0 arms and detonates for 130 damage (killing 100 HP bot).
    sim.prepare_spatial_frame(10 + MINE_ARM_TICKS).unwrap();
    sim.advance_deployables(10 + MINE_ARM_TICKS);
    assert!(sim.deployable(first_mine).is_none());
    let enemy_entity = sim.actors_index().by_wire[&enemy_wire];
    let enemy_state = sim
        .world
        .get::<crate::game_combat::BotState>(enemy_entity)
        .unwrap();
    assert!(
        enemy_state.vitals.death().is_some(),
        "130-dmg mine detonation must kill 100 HP bot, remaining HP = {}",
        enemy_state.vitals.total()
    );
}

#[test]
fn piledriver_velocity_slots_and_world_space_launch_direction() {
    use std::collections::BTreeMap;

    use crate::mover_modifiers::{Modifier, ModifierKey, ModifierTimeline, Operation};
    use crate::projectile_flight::direct_projectile_direction;

    // 1. Piledriver velocity slots 33 (horizontal stop) & 34 (-98 m/s straight down).
    let mut timeline = ModifierTimeline::default();
    timeline.track(
        1,
        &BTreeMap::from([
            (
                ModifierKey {
                    instance: 1,
                    state: 5,
                    slot: 0,
                },
                Modifier {
                    index: 33,
                    operation: Operation::Set,
                    value: 0.0,
                    priority: 10.0,
                },
            ),
            (
                ModifierKey {
                    instance: 1,
                    state: 5,
                    slot: 1,
                },
                Modifier {
                    index: 34,
                    operation: Operation::Set,
                    value: -98.0,
                    priority: 10.0,
                },
            ),
        ]),
    );
    let mut vel = [12.0, 4.0, -8.0];
    timeline.at(2).apply_velocity(&mut vel, 6.0);
    assert_eq!(vel, [0.0, -98.0, 0.0]);

    // 2. Minefield `m_E2FD6F04` world-space upward launch direction.
    let launch = json!({
        "$": "STU_239B571E",
        "m_E2FD6F04": { "$": "STUConfigVarVec3", "m_value": [0.0, 4.0, 0.0] }
    });
    let dir = direct_projectile_direction(&launch, [0.0, 0.0, 1.0], |cfg| {
        let v = cfg["m_value"].as_array().unwrap();
        Ok(Value::Vector([
            v[0].as_f64().unwrap(),
            v[1].as_f64().unwrap(),
            v[2].as_f64().unwrap(),
        ]))
    })
    .expect("m_E2FD6F04 upward axis must normalize");
    assert!((dir[1] - 1.0).abs() < 1e-6 && dir[0].abs() < 1e-6 && dir[2].abs() < 1e-6);
}

#[test]
#[ignore = "requires local 104319 runtime in ORPHEUS_RUNTIME_DIR"]
fn retail_104319_entities_and_statescript_mechanics_verify_without_static_rules() {
    let runtime_dir = std::path::PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
    let assets = crate::scene_assets::SceneAssets::load(&runtime_dir).unwrap();
    let mut prepared = assets
        .prepare(crate::game_content::GameMap::practice_range())
        .unwrap();
    let (graphs, _mode) = prepared
        .simulation()
        .deployable_graphs()
        .expect("prepared practice range must expose GraphStore");

    // 1. All retail deployable/mech/barrier `.003` entities are transitively derived with `.003` components.
    for (guid, label) in [
        (0x0400_0000_0000_0932u64, "Mei Ice Wall pillar"),
        (0x0400_0000_0000_103au64, "Junkrat Steel Trap"),
        (0x0400_0000_0000_0f9bu64, "Junkrat Concussion Mine"),
        (0x0400_0000_0000_0407u64, "D.Va MEKA"),
        (0x0400_0000_0000_2284u64, "Brigitte Barrier Shield"),
    ] {
        let body = graphs
            .entity_body(guid)
            .unwrap_or_else(|| panic!("missing CASC .003 entity {label} ({guid:016X})"));
        assert!(
            !body.components.is_empty(),
            "CASC .003 entity {label} ({guid:016X}) must carry derived component classes"
        );
    }

    // 2. CASC-only StatusScriptsCatalog binds retail 0x053 -> 0x01B status graphs without static tables.
    let status_scripts = &prepared.simulation().config().status_scripts;
    assert_eq!(
        status_scripts.graph_for(0x04a0_0000_0000_01f5),
        Some(0x09bc)
    );
    assert_eq!(
        status_scripts.graph_for(0x04a0_0000_0000_0286),
        Some(0x0d3c)
    );
    assert_eq!(
        status_scripts.graph_for(0x04a0_0000_0000_026f),
        Some(0x0bde)
    );
    assert_eq!(
        status_scripts.graph_for(0x04a0_0000_0000_0079),
        Some(0x0228)
    );

    // 3. Global .0C6 hero_ruleset_defaults resolves Soldier: 76 Helix knockback scalar (10626) in any mode.
    const SOLDIER_76_HERO: u64 = 0x02e0_0000_0000_006e;
    assert!(
        graphs
            .mode_ruleset_value(0x0230_0000_0000_0018, SOLDIER_76_HERO, 10626)
            .is_some(),
        "Soldier: 76 Helix knockback scalar (10626) must resolve from CASC .0C6 rulesets"
    );
    assert!(
        graphs
            .mode_ruleset_value(0x0230_0000_0000_9999, SOLDIER_76_HERO, 10626)
            .is_some(),
        "hero_ruleset_defaults must resolve Soldier: 76 ruleset 10626 even for unknown modes"
    );

    // 4. Generic `.003` Ice Wall pillar (`0x0932`) spawns as `solid_wall` purely from `.003` components
    //    and adopts 400 HP when retail `0x0636` is played via `StatusScriptOp::Play`.
    let room = prepared.simulation_mut();
    let owner = 0xa000_0101;
    let pillar_id = next_pet_wire_id();
    room.spawn_room_pet(
        owner,
        0,
        pillar_id,
        0x0400_0000_0000_0932,
        None,
        [0.0, 0.0, 8.0],
        0,
        None,
        None,
        10,
    );
    assert_eq!(room.solid_wall_capsules().len(), 1);
    let play = PlayScript {
        policy: 0,
        overrides: Vec::new(),
        graph: 0x0636,
        source: owner,
        parameters: Vec::new(),
        auto_retire: false,
    };
    let caller = Site {
        entity: owner,
        instance: 1,
        graph: 0x0622,
        node: Some(137),
    };
    room.run_status_script(
        pillar_id,
        crate::game_combat::status_scripts::StatusScriptOp::Play {
            caller,
            request: &play,
        },
    );
    room.advance_deployables(11);
    let pillar_hp = room
        .iter_pets()
        .find(|(w, _)| *w == pillar_id)
        .and_then(|(_, p)| p.vitals.as_ref().map(Vitals::maximum));
    assert_eq!(
        pillar_hp,
        Some(400.0),
        "retail 0x0636 STUStatescriptStateHealthPool must grant 400 HP to 0x0932 pillar"
    );
}
