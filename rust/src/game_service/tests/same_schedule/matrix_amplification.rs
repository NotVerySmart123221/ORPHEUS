//! Compare a real owner weapon burst with and without an authored placement.
use super::*;
use std::path::Path;

fn run_trial(root: &Path, cast: bool) -> (f64, usize) {
    let assets = SceneAssets::load(root).unwrap();
    let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
    scene.clear_scripted_bots_for_test();
    let bot = scene
        .simulation()
        .bodies()
        .unwrap()
        .find(|b| b.spawn.team == 1)
        .unwrap()
        .entity;
    let hero = scene.heroes().find_hero("Baptiste").unwrap().guid;
    let schemas = Arc::new(Schemas::load(root.join("data/game_schemas_174.json")).unwrap());
    let mut state = State::new(Arc::clone(&schemas), PatrolScript::load().unwrap());
    let ticket = state
        .open_match(
            MATCH,
            GameMap::practice_range(),
            player(),
            Some(WorldStart::new(scene, PlayerCard::default())),
            Duration::ZERO,
        )
        .unwrap()
        .remove(0);
    let server = UdpSocket::bind(local()).unwrap();
    let mut client = Client::new(server.local_addr().unwrap(), &ticket);
    let setup = startup::join_observed(
        &mut state,
        &server,
        &mut client,
        &schemas,
        (bot, hero),
        &mut Default::default(),
        |_, _, _| {},
    );
    let owner = state.rooms[&MATCH].members[&ticket.conn]
        .peer
        .as_ref()
        .unwrap()
        .world
        .active_body_id()
        .unwrap();
    let origin = state.rooms[&MATCH]
        .world
        .as_ref()
        .unwrap()
        .scene
        .simulation()
        .player_body(owner)
        .unwrap()
        .mover
        .pose()
        .position;
    let target = [
        origin[0] - 0.9807852804 * 12.0,
        origin[1],
        origin[2] - 0.1950903220 * 12.0,
    ];
    let mut health_before = None;
    let mut creates = 0;
    for elapsed in 1..=240 {
        let now = setup.now + Duration::from_micros(u64::from(elapsed) * u64::from(RETAIL_QUANTA));
        let frame = setup.tick + elapsed;
        if elapsed == 70 {
            state
                .rooms
                .get_mut(&MATCH)
                .unwrap()
                .world
                .as_mut()
                .unwrap()
                .scene
                .simulation_mut()
                .player_body_mut(owner)
                .unwrap()
                .runtime
                .as_mut()
                .unwrap()
                .set_ult_charge_percent(100.0)
                .unwrap();
        }
        if elapsed < 226 {
            state
                .rooms
                .get_mut(&MATCH)
                .unwrap()
                .world
                .as_mut()
                .unwrap()
                .scene
                .simulation_mut()
                .body_mut(bot)
                .unwrap()
                .position = target;
        }
        if elapsed == 224 {
            health_before = Some(
                state.rooms[&MATCH]
                    .world
                    .as_ref()
                    .unwrap()
                    .scene
                    .simulation()
                    .body_healths()
                    .unwrap()[&bot],
            );
        }
        let buttons = if cast && (85..=88).contains(&elapsed) {
            32
        } else if cast && (150..=153).contains(&elapsed) || elapsed == 225 {
            1
        } else {
            0
        };
        let pitch = if elapsed >= 200 { 0 } else { 4800 };
        client.send(
            ACK,
            command_batch_with_pitch(frame, 1, -18432, pitch, buttons, false),
        );
        startup::receive_request(&mut state, &server, now);
        while state.advance_input(now).unwrap() {}
        let peer = state.rooms.get_mut(&MATCH).unwrap().members[&ticket.conn]
            .peer
            .as_mut()
            .unwrap();
        assert!(
            peer.observed_receipts
                .as_mut()
                .unwrap()
                .drain(..)
                .all(|r| r.packets.is_empty())
        );
        let previous = state.clock.frame();
        state.tick(&server, now, 0).unwrap();
        if state.clock.frame() / SEND_EVERY != previous / SEND_EVERY {
            let packet = client.receive();
            assert!(client.window.accept(packet.seq));
            creates += world_records(&schemas, &packet)
                .iter()
                .filter(|r| r.definition == Some(0x2b50))
                .count();
            startup::acknowledge(&mut state, &server, &mut client, now);
        }
    }
    let health_after = state.rooms[&MATCH]
        .world
        .as_ref()
        .unwrap()
        .scene
        .simulation()
        .body_healths()
        .unwrap()[&bot];
    (health_before.unwrap() - health_after, creates)
}

#[test]
#[ignore = "requires the local 104319 Practice Range and Baptiste graphs"]
fn prepared_matrix_crossing_amplifies_a_real_owner_burst() {
    let root = PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
    let (control, control_creates) = run_trial(&root, false);
    let (amplified, cast_creates) = run_trial(&root, true);
    assert_eq!(control_creates, 0);
    assert_eq!(cast_creates, 1);
    assert!(control > 0.0, "weapon control must hit the target");
    assert!(
        (amplified - control * 2.0).abs() < 0.01,
        "control={control}, amplified={amplified}"
    );
}
