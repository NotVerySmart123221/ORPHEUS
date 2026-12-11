//! Reinhardt shield/ability recovery through the owner's production UDP ingress.
//!
//! Headless prepared-runtime regression only: this asserts the shield entity
//! create and its script records reach the casting peer, the owner runtime
//! stays alive without diagnostics, Charge displaces the body, and Fire Strike
//! and Earthshatter start and stop on their own phases.
//! It makes no claim about a visually displayed shield or actual damage.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

// snapshot instance graph indices for Reinhardt's authored abilities
// (test-only regression diagnostics; not production constants)
const FIRE_STRIKE_GRAPH: u32 = 226;
const EARTHSHATTER_GRAPH: u32 = 190;
// wire definition index of the Reinhardt barrier entity
const SHIELD_DEFINITION: u32 = 0x011a;

#[test]
#[ignore = "requires the local 104319 Practice Range runtime via ORPHEUS_RUNTIME_DIR"]
fn prepared_reinhardt_shield_and_ability_recovery() {
    let root = PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").expect("prepared runtime"));
    let assets = SceneAssets::load(&root).unwrap();
    let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
    scene.clear_scripted_bots_for_test();
    let bot = scene.simulation().bodies().unwrap().next().unwrap().entity;
    let hero = scene.heroes().find_hero("Reinhardt").unwrap().guid;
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

    let mut shield_creates = BTreeSet::new();
    let mut shield_scripted = BTreeSet::new();
    // first elapsed each tracked graph reached a running ability state
    let mut first_running: BTreeMap<u32, u32> = BTreeMap::new();
    // running graphs sampled just before the next phase starts
    let mut running_at: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut charge_before_q = None;
    let mut charge_start = None;
    let mut charge_end = None;

    for elapsed in 1..=530u32 {
        let now = setup.now + Duration::from_micros(u64::from(elapsed) * u64::from(RETAIL_QUANTA));
        let frame = setup.tick + elapsed;
        if elapsed == 425 {
            let rt = state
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
                .unwrap();
            rt.set_ult_charge_percent(100.0).unwrap();
            assert_eq!(rt.ult_charge_percent(), 100.0);
        }
        let buttons = if (85..155).contains(&elapsed) {
            0x02 // hold shield
        } else if (175..180).contains(&elapsed) {
            0x01 // primary fire
        } else if (250..258).contains(&elapsed) {
            0x08 // Charge
        } else if (350..358).contains(&elapsed) {
            0x10 // Fire Strike
        } else if (435..443).contains(&elapsed) {
            0x20 // Earthshatter
        } else {
            0
        };
        client.send(ACK, command_batch(frame, 1, 0, buttons, false));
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

        // owner runtime stays alive and diagnostic-free after every tick
        let sim = state.rooms[&MATCH]
            .world
            .as_ref()
            .unwrap()
            .scene
            .simulation();
        let player = sim.player_body(owner).expect("owner body lost");
        if elapsed == 249 {
            charge_start = Some(player.mover.pose().position);
        } else if elapsed == 349 {
            charge_end = Some(player.mover.pose().position);
        }
        assert!(player.alive(), "owner died at elapsed={elapsed}");
        let rt = player.runtime.as_ref().expect("owner runtime lost");
        let snapshot = rt.snapshot().expect("owner snapshot lost");
        assert!(
            snapshot.diagnostics.is_empty(),
            "owner diagnostics at elapsed={elapsed}: {:?}",
            snapshot.diagnostics
        );
        let running: Vec<u32> = snapshot
            .instances
            .values()
            .filter_map(|i| {
                i.states
                    .values()
                    .any(|s| s.ability_running())
                    .then_some(i.graph)
            })
            .collect();
        for &graph in &running {
            first_running.entry(graph).or_insert(elapsed);
        }
        if [84, 174, 249, 349, 434, 530].contains(&elapsed) {
            running_at.insert(elapsed, running.clone());
        }
        if elapsed == 434 {
            charge_before_q = Some(rt.ult_charge_percent());
        }

        if state.clock.frame() / SEND_EVERY == previous / SEND_EVERY {
            continue;
        }
        let packet = client.receive();
        assert!(client.window.accept(packet.seq));
        for record in world_records(&schemas, &packet) {
            if record.definition == Some(SHIELD_DEFINITION) {
                shield_creates.insert(record.entity);
            }
            if shield_creates.contains(&record.entity) && record.script.is_some() {
                shield_scripted.insert(record.entity);
            }
        }
        startup::acknowledge(&mut state, &server, &mut client, now);
    }

    let final_charge = state.rooms[&MATCH]
        .world
        .as_ref()
        .unwrap()
        .scene
        .simulation()
        .player_body(owner)
        .unwrap()
        .runtime
        .as_ref()
        .unwrap()
        .ult_charge_percent();

    assert!(
        !shield_creates.is_empty(),
        "no shield entity create delivered to the casting peer"
    );
    assert_eq!(
        shield_scripted, shield_creates,
        "shield script records not delivered for every created shield entity"
    );

    // a raw shield ability flag remaining set is not, by itself, proof that
    // other actions are blocked; verify the later actions directly instead.
    let in_window = |lo: u32, hi: u32, graph: Option<u32>| {
        first_running
            .iter()
            .filter(|(g, _)| graph.is_none_or(|want| **g == want))
            .map(|(_, at)| *at)
            .filter(|at| (lo..=hi).contains(at))
            .min()
    };
    assert!(
        in_window(85, 154, None).is_some(),
        "no ability reached running during shield hold; first_running={first_running:?}"
    );
    let (start, end) = (charge_start.unwrap(), charge_end.unwrap());
    assert!(
        (start[0] - end[0]).hypot(start[2] - end[2]) > 1.0,
        "Charge did not displace the body: {start:?} -> {end:?}"
    );

    for (graph, lo, hi, before, label) in [
        (FIRE_STRIKE_GRAPH, 350, 370, 434, "Fire Strike"),
        (EARTHSHATTER_GRAPH, 435, 460, 530, "Earthshatter"),
    ] {
        assert!(
            in_window(lo, hi, Some(graph)).is_some(),
            "{label} (graph {graph}) never reached running in {lo}..={hi}; first_running={first_running:?}"
        );
        assert!(
            !running_at[&before].contains(&graph),
            "{label} (graph {graph}) still running at elapsed={before}: {:?}",
            running_at[&before]
        );
    }
    assert_eq!(charge_before_q, Some(100.0), "ultimate charge before Q");
    assert_eq!(final_charge, 0.0, "ultimate charge after Q");
}
