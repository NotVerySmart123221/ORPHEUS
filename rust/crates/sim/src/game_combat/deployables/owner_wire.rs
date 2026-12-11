#![cfg(test)]

use super::*;
use crate::world::{ComponentValue, Operation};

fn owner(create: &crate::world::Create) -> Option<u32> {
    create
        .components
        .iter()
        .find(|c| c.index == 72)
        .map(|component| {
            let [Some(ComponentValue::Entity(entity))] = component.fields.as_slice() else {
                panic!("unexpected component 72 fields");
            };
            *entity
        })
}

#[test]
fn component_72_keeps_zero_and_rejects_invalid_ids() {
    for (raw, expected) in [
        (None, None),
        (Some(0), Some(0)),
        (Some(0xa000_0202), Some(0xa000_0202)),
        (Some(u32::MAX), None),
    ] {
        let update = entity_create_update_ext(
            0xc008_9001,
            0,
            0,
            0x0400_0000_0000_0223,
            None,
            [1.0, 2.0, 3.0],
            0,
            None,
            None,
            (false, false),
            raw,
            false,
        )
        .unwrap();
        let Some(Operation::Create(create)) = update.operation else {
            panic!("expected create");
        };
        assert_eq!(owner(&create), expected);
    }
}

#[test]
fn authored_owner_survives_late_join_and_creator_transfer() {
    use crate::script_graph::RoomSpatialNeeds;
    const CREATOR: u32 = 0xa000_0101;
    const AUTHORED: u32 = 0xa000_0202;
    const MARKED: u64 = 0x0400_0000_0000_0aa1;
    const UNMARKED: u64 = 0x0400_0000_0000_0aa2;
    let bundle = serde_json::json!({"version":1,"missing":[],"bodies":{},"graphs":[],"entities":{
        format!("0x{MARKED:016X}"):{"name":"Synthetic pet","weapons":[],"graphs":[],"components":["STUPetComponent"]},
        format!("0x{UNMARKED:016X}"):{"name":"Synthetic entity","weapons":[],"graphs":[],"components":[]}
    }});
    let mut sim = RoomSimulation::new(Vec::new()).unwrap();
    sim.set_script_graphs(
        Arc::new(GraphStore::from_json(&serde_json::to_vec(&bundle).unwrap()).unwrap()),
        1,
    );
    let ids: Vec<_> = (0..4).map(|_| next_pet_wire_id()).collect();
    for (index, (definition, authored)) in [
        (MARKED, Some(AUTHORED)),
        (MARKED, Some(0)),
        (MARKED, None),
        (UNMARKED, Some(AUTHORED)),
    ]
    .into_iter()
    .enumerate()
    {
        sim.spawn_room_pet_with_owner(
            CREATOR,
            0,
            ids[index],
            definition,
            None,
            [index as f64, 0.0, 0.0],
            0,
            None,
            None,
            10,
            authored,
        );
    }
    let created = sim.take_created();
    for (id, expected) in ids
        .iter()
        .zip([Some(AUTHORED), Some(0), Some(CREATOR), None])
    {
        let update = created.iter().find(|update| update.entity == *id).unwrap();
        let Some(Operation::Create(create)) = &update.operation else {
            panic!("expected create");
        };
        assert_eq!(owner(create), expected);
    }
    let owner_for = |sim: &RoomSimulation, wire| {
        let update = sim
            .initial_deployable_creates()
            .find(|update| update.entity == wire)
            .unwrap();
        let Some(Operation::Create(create)) = update.operation else {
            panic!("expected create");
        };
        owner(&create)
    };
    for (id, expected) in ids
        .iter()
        .zip([Some(AUTHORED), Some(0), Some(CREATOR), None])
    {
        assert_eq!(owner_for(&sim, *id), expected);
    }
    sim.enable_spatial_queries(
        false,
        Arc::new(crate::game_combat::tests::fixture_ground()),
        RoomSpatialNeeds::EntityFacts,
    );
    sim.prepare_spatial_frame(20).unwrap();
    let frame = sim.spatial_frame().unwrap();
    for (id, expected) in ids
        .iter()
        .zip([Some(AUTHORED), Some(0), Some(CREATOR), None])
    {
        assert_eq!(frame.actor_owner(*id), expected);
        assert_eq!(frame.actor_creator(*id), Some(CREATOR));
    }
    drop(frame);
    let replacement = 0xa000_0301;
    sim.transfer_owner_pets_and_deployables(CREATOR, replacement);
    sim.prepare_spatial_frame(21).unwrap();
    let frame = sim.spatial_frame().unwrap();
    for (id, expected) in ids
        .iter()
        .zip([Some(AUTHORED), Some(0), Some(replacement), None])
    {
        assert_eq!(owner_for(&sim, *id), expected);
        assert_eq!(frame.actor_owner(*id), expected);
        assert_eq!(frame.actor_creator(*id), Some(replacement));
    }
}
