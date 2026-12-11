use std::{collections::HashMap, sync::Arc};

use super::*;
use crate::game_combat::tests::fixture_ground;

#[test]
fn room_cues_reach_only_selected_live_player_generations() {
    use crate::{
        contact_world::ContactWorld, game_combat::tests::fixture_bots, mover::Mover,
        mover_settings::MoverSettings, script_graph::RoomSpatialNeeds,
    };

    let bots = fixture_bots();
    let speaker = bots[0].entity;
    let mut room = RoomSimulation::new(bots).unwrap();
    let first = BodyId {
        entity: 30,
        generation: 1,
    };
    let second = BodyId {
        entity: 31,
        generation: 1,
    };
    let outsider = BodyId {
        entity: 32,
        generation: 1,
    };
    let spawn = |room: &mut RoomSimulation, id, owner, slot| {
        let mover = Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(Vec::new()).unwrap()),
            [1.0, 0.0, 0.0],
            0,
            8,
        )
        .unwrap();
        room.spawn_player_body(PlayerBodyState::new(
            id, owner, slot, 1, 1, mover, None, 1, None,
        ))
        .unwrap();
    };
    spawn(&mut room, first, 2, 0);
    spawn(&mut room, second, 3, 1);
    spawn(&mut room, outsider, 4, 2);
    room.enable_spatial_queries(false, Arc::new(fixture_ground()), RoomSpatialNeeds::Queries);
    room.prepare_spatial_frame(1).unwrap();

    let frame = &room.spatial().spatial_frame.as_ref().unwrap().1;
    let source = frame.script_targets[&speaker].entity;
    let sender = SampledBody {
        wire: speaker,
        entity: source,
    };
    let cue = RoomCue {
        stimulus: 41,
        line: 42,
        speaker: RoomCueSpeaker::Actor,
    };
    let mode_cue = RoomCue {
        speaker: RoomCueSpeaker::Mode,
        ..cue
    };
    let mut outbox = RoomScriptRequests::default();
    assert!(outbox.queue_cue(
        frame,
        speaker,
        &[first.entity, speaker, second.entity, first.entity],
        cue
    ));
    assert!(outbox.queue_cue(frame, speaker, &[second.entity], cue));
    assert!(outbox.queue_cue(frame, speaker, &[first.entity], mode_cue));
    assert!(outbox.queue_cue(frame, speaker, &[], cue));
    let [
        valid,
        expires_after_settlement,
        expires_before_settlement,
        mode,
    ]: [RoomScriptRequest; 4] = outbox.take().try_into().ok().unwrap();
    assert_eq!(valid.wire, first.entity);
    assert_eq!(expires_after_settlement.wire, second.entity);

    for request in [valid, expires_after_settlement, mode] {
        room.settle_script_request(request, sender, 1, Duration::ZERO)
            .unwrap();
    }
    assert!(room.retire_player_body(second));
    spawn(
        &mut room,
        BodyId {
            generation: 2,
            ..second
        },
        3,
        1,
    );
    room.settle_script_request(expires_before_settlement, sender, 1, Duration::ZERO)
        .unwrap();
    assert_eq!(
        room.take_player_cues(),
        [
            PlayerRoomCue {
                owner: 2,
                listener: first,
                source: sender.identity(),
                notice: CombatNotice::Voice {
                    anchor: speaker,
                    speaker,
                    listener: first.entity,
                    stimulus: 41,
                    line: 42,
                },
            },
            PlayerRoomCue {
                owner: 2,
                listener: first,
                source: sender.identity(),
                notice: CombatNotice::Voice {
                    anchor: GAME_MODE_ENTITY,
                    speaker: GAME_MODE_ENTITY,
                    listener: first.entity,
                    stimulus: 41,
                    line: 42,
                },
            }
        ]
    );
    assert!(room.take_player_cues().is_empty());

    room.prepare_spatial_frame(2).unwrap();
    let frame = &room.spatial().spatial_frame.as_ref().unwrap().1;
    assert!(outbox.queue_cue(frame, outsider.entity, &[first.entity], mode_cue));
    let request = outbox.take().pop().unwrap();
    let outsider_sender = room.sample_health_body(outsider.entity).unwrap();
    room.settle_script_request(request, outsider_sender, 2, Duration::ZERO)
        .unwrap();
    assert!(room.retire_player_body(outsider));
    spawn(
        &mut room,
        BodyId {
            generation: 2,
            ..outsider
        },
        4,
        2,
    );
    assert!(room.take_player_cues().is_empty());
}

fn request_frame(bodies: &[(u32, bool, bool)]) -> RoomSpatialFrame {
    let mut world = bevy_ecs::world::World::new();
    let mut target = |candidate_index, health, messages| RoomScriptTarget {
        pet_owner: None,
        creator_body: None,
        entity: world.spawn_empty().id(),
        hero: 0,
        model: None,
        controller: None,
        candidate_index: Some(candidate_index),
        position: [0.0; 3],
        angles: [0; 2],
        velocity: [0.0; 3],
        eye_position: None,
        filter_flags: None,
        script_state: Default::default(),
        health,
        health_snapshot: None,
        messages,
        cue_listener: health,
        voice: None,
    };
    RoomSpatialFrame {
        candidates: bodies
            .iter()
            .map(|&(entity, _, _)| crate::script_expr::SpatialCandidate {
                entity,
                position: [0.0; 3],
                team: None,
            })
            .collect(),
        actor_capsules: None,
        entity_facts: None,
        dead_positions: HashMap::new(),
        dead_voice: HashMap::new(),
        script_targets: bodies
            .iter()
            .enumerate()
            .map(|(index, &(wire, health, messages))| (wire, target(index, health, messages)))
            .collect(),
        player_wires: HashMap::new(),
        persistent_messages: Vec::new(),
        ground: Arc::new(fixture_ground()),
        breakables: None,
        actor_voice: None,
        map_guid: None,
        retired: Arc::default(),
        captured_tick: 0,
        debug_rays: Arc::default(),
    }
}

#[test]
fn play_on_pending_pet_is_bounded_and_keeps_queue_order() {
    use crate::script_init::{PlayScript, Site};
    #[derive(serde::Deserialize)]
    struct Case {
        owner: u32,
        other: u32,
        pending_pet: u32,
        unrelated_target: u32,
        definition: u64,
        graph: u32,
    }
    let case: Case = serde_json::from_str(include_str!(
        "../../../../../../fixtures/behavior/pending-pet-script-v1.json"
    ))
    .unwrap();
    let frame = request_frame(&[(case.owner, true, true), (case.other, true, true)]);
    let site = Site {
        entity: case.owner,
        instance: 1,
        graph: case.graph,
        node: None,
    };
    let play = || PlayScript {
        graph: case.graph,
        source: case.owner,
        policy: 0,
        overrides: vec![],
        parameters: vec![],
        auto_retire: false,
    };
    let mut outbox = RoomScriptRequests::default();
    assert!(!outbox.queue_play_script(&frame, site, case.pending_pet, play()));
    assert!(outbox.queue_spawn_pet(
        &frame,
        case.owner,
        case.pending_pet,
        None,
        case.definition,
        None,
        [0.0; 3],
        0,
        None,
        None
    ));
    assert!(!outbox.queue_play_script(&frame, site, case.unrelated_target, play()));
    assert!(outbox.queue_play_script(&frame, site, case.pending_pet, play()));
    assert_eq!(outbox.work_len(), 2);
    assert!(outbox.queue_health(&frame, case.other, -1.0));
    assert!(!outbox.queue_play_script(&frame, site, case.pending_pet, play()));
    for _ in 0..MAX_BODY_SCRIPT_REQUESTS - 3 {
        assert!(outbox.queue_health(&frame, case.other, -1.0));
    }
    assert!(!outbox.queue_health(&frame, case.other, -1.0));
    assert_eq!(outbox.work_len(), MAX_BODY_SCRIPT_REQUESTS);
}

#[test]
fn invalid_batches_leave_mixed_outbox_work_and_capacity_intact() {
    let frame = request_frame(&[(1, true, false), (2, true, false), (3, false, true)]);
    let mut outbox = RoomScriptRequests::default();
    let message = RoomMessage {
        id: 71,
        parameters: Default::default(),
    };
    assert!(outbox.queue_message(&frame, 3, message));

    for invalid in [(0, -2.0), (3, -2.0), (2, f64::NAN), (2, 0.0), (1, 2.0)] {
        assert!(!outbox.queue_health_changes(&frame, &[(1, -1.0), invalid]));
        assert_eq!(outbox.0.len(), 1);
    }
    for _ in 0..MAX_BODY_SCRIPT_REQUESTS - 2 {
        assert!(outbox.queue_health(&frame, 1, -1.0));
    }
    assert!(!outbox.queue_health_changes(&frame, &[(1, -1.0), (2, 2.0)]));
    assert_eq!(outbox.0.len(), MAX_BODY_SCRIPT_REQUESTS - 1);
    assert!(outbox.queue_health_changes(&frame, &[(2, 2.0)]));
    assert!(outbox.queue_health_changes(&frame, &[]));
    assert!(!outbox.queue_cue(
        &frame,
        3,
        &[2],
        RoomCue {
            stimulus: 9,
            line: 10,
            speaker: RoomCueSpeaker::Actor,
        }
    ));

    let queued = outbox.take();
    assert_eq!(queued.len(), MAX_BODY_SCRIPT_REQUESTS);
    assert!(matches!(queued[0].effect, ScriptEffect::Message(_)));
    assert_eq!(queued.last().unwrap().wire, 2);
}

#[test]
fn room_script_broadcast_is_ordered_and_atomic_at_capacity() {
    #[derive(serde::Deserialize)]
    struct Case {
        sender: u32,
        message_id: u64,
        message_receivers: Vec<u32>,
        cue_only_listener: u32,
        expected_recipients: Vec<u32>,
    }
    let case: Case = serde_json::from_str(include_str!(
        "../../../../../../fixtures/behavior/script-room-broadcast-v1.json"
    ))
    .unwrap();
    let mut bodies: Vec<_> = case
        .message_receivers
        .iter()
        .map(|&wire| (wire, false, true))
        .collect();
    bodies.push((case.cue_only_listener, true, false));
    let message = RoomMessage {
        id: case.message_id,
        parameters: Default::default(),
    };
    let needed = case.expected_recipients.len();
    let first = request_frame(&bodies);
    bodies.reverse();
    for frame in [first, request_frame(&bodies)] {
        for available in [needed - 1, needed] {
            let mut outbox = RoomScriptRequests::default();
            let queued = MAX_BODY_SCRIPT_REQUESTS - available;
            for _ in 0..queued {
                assert!(outbox.queue_health(&frame, case.cue_only_listener, -1.0));
            }
            let accepted = outbox.queue_broadcast_others(&frame, case.sender, message.clone());
            assert_eq!(accepted, available == needed);
            let requests = outbox.take();
            assert!(requests[..queued].iter().all(|request| {
                request.wire == case.cue_only_listener
                    && matches!(request.effect, ScriptEffect::Health(_, _))
            }));
            let delivered: Vec<_> = requests[queued..]
                .iter()
                .map(|request| {
                    assert!(matches!(&request.effect, ScriptEffect::Message(m) if m == &message));
                    assert_eq!(request.entity, frame.script_targets[&request.wire].entity);
                    request.wire
                })
                .collect();
            if accepted {
                assert_eq!(delivered, case.expected_recipients);
            } else {
                assert!(delivered.is_empty());
            }
        }
    }
}

#[test]
fn room_script_broadcast_without_receivers_uses_no_capacity() {
    let frame = request_frame(&[(1, false, true), (2, true, false)]);
    let mut outbox = RoomScriptRequests::default();
    for _ in 0..MAX_BODY_SCRIPT_REQUESTS {
        assert!(outbox.queue_health(&frame, 2, -1.0));
    }
    let message = RoomMessage {
        id: 0,
        parameters: Default::default(),
    };
    assert!(!outbox.queue_broadcast_others(&frame, 1, message.clone()));
    assert!(outbox.queue_broadcast_others(&frame, 1, RoomMessage { id: 5, ..message }));
    assert_eq!(outbox.take().len(), MAX_BODY_SCRIPT_REQUESTS);
}
