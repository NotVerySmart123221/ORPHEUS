use super::*;
use crate::{
    game_clock::TICK_PERIOD,
    game_content::{JUNKENSTEIN_MAP, JunkensteinCard, MapCatalog},
    vitals::Death,
};

const DVA_HERO: u64 = 0x02e0_0000_0000_007a;
const DVA_MEKA_BODY: u64 = 0x0400_0000_0000_0407;
const DVA_PILOT_BODY: u64 = 0x0400_0000_0000_040a;
const DVA_PILOT_GRAPH: u32 = 618;
const DVA_CAMERA_ATTACH_STATE: u16 = 8;

fn has_pilot_camera_lock(body: &PlayerBodyState) -> bool {
    let Some(snapshot) = body.runtime.as_ref().and_then(|rt| rt.snapshot()) else {
        return false;
    };
    snapshot.instances.values().any(|instance| {
        instance.graph == DVA_PILOT_GRAPH
            && instance
                .states
                .get(&DVA_CAMERA_ATTACH_STATE)
                .is_some_and(|state| state.active)
    })
}

#[test]
#[ignore = "requires local 104319 runtime"]
fn prepared_dva_spawns_into_meka_without_black_screen_in_practice_and_junkenstein() {
    let runtime_dir = std::path::PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
    let assets = SceneAssets::load(&runtime_dir).unwrap();

    // 1. Practice Range spawn: Pilot D.Va immediately swaps pre-wire to MEKA (600 HP).
    let mut practice = assets.prepare(GameMap::practice_range()).unwrap();
    let viewer = PlayerAppearance {
        entity: OWNER,
        slot: 0,
        team: 0,
        card: &PlayerCard::default(),
    };
    let (mut world, id, mut tick) =
        select_practice_hero(&mut practice, &viewer, DVA_HERO, &mut GameEgress::default());
    {
        let body = practice.simulation().player_body(id).unwrap();
        assert_eq!(
            body.body_template, DVA_MEKA_BODY,
            "D.Va should spawn pre-wire into MEKA (0x0407), got {:016X}",
            body.body_template
        );
        let max_hp = body.vitals().map_or(0.0, |v| v.maximum());
        assert!(
            (max_hp - 600.0).abs() < 1e-3,
            "D.Va MEKA should have 600 total HP (300 HP + 300 Armor), got {max_hp}"
        );
        assert!(
            !has_pilot_camera_lock(body),
            "MEKA body must not hold Pilot D.Va camera-attach state 8"
        );
    }

    // 2. Lethal damage (0 HP MEKA): ejects to Pilot D.Va (150 HP) without recording a player death
    //    or spawning a Self-Destruct bomb, and Pilot D.Va stays out of MEKA without black screen.
    tick += 1;
    let now = TICK_PERIOD * tick;
    let damaged = practice
        .simulation_mut()
        .apply_test_damage(
            id.entity,
            700.0,
            Death {
                time: now.as_secs_f64(),
                frame: tick,
                killer: 0,
            },
            now,
        )
        .unwrap();
    assert!(damaged, "lethal test damage should apply to MEKA");
    assert!(
        practice.simulation_mut().take_player_deaths().is_empty(),
        "0-HP MEKA destruction must eject to Pilot instead of killing the player"
    );
    world
        .advance_body_swap(&mut practice, &viewer, tick, RETAIL_QUANTA, now)
        .unwrap();
    let pilot_id = world
        .active_body_id()
        .expect("active Pilot D.Va body after demech");
    assert_ne!(pilot_id, id);
    assert_eq!(
        practice.simulation().active_room_pets(),
        0,
        "0-HP MEKA destruction must not leave an unpossessed MEKA pet"
    );
    {
        let pilot = practice.simulation().player_body(pilot_id).unwrap();
        assert_eq!(
            pilot.body_template, DVA_PILOT_BODY,
            "demech should transfer to Pilot D.Va (0x040A), got {:016X}",
            pilot.body_template
        );
        let max_hp = pilot.vitals().map_or(0.0, |v| v.maximum());
        assert!(
            (max_hp - 150.0).abs() < 1e-3,
            "Pilot D.Va should have 150 HP, got {max_hp}"
        );
        assert!(
            !has_pilot_camera_lock(pilot),
            "ejected Pilot D.Va must not activate Graph 618 state 8 camera lock"
        );
    }
    // Advance several frames: Pilot must NOT auto-respawn a free MEKA.
    for _ in 0..5 {
        tick += 1;
        let step_now = TICK_PERIOD * tick;
        practice
            .simulation_mut()
            .prepare_movement_frame(tick)
            .unwrap();
        practice
            .simulation_mut()
            .prepare_spatial_frame(tick)
            .unwrap();
        world
            .advance_body_swap(&mut practice, &viewer, tick, RETAIL_QUANTA, step_now)
            .unwrap();
    }
    assert_eq!(
        practice
            .simulation()
            .player_body(world.active_body_id().unwrap())
            .unwrap()
            .body_template,
        DVA_PILOT_BODY,
        "Pilot D.Va must remain on foot after ejecting instead of re-spawning MEKA"
    );

    // 3. Self-Destruct (Q / button 37) on a fresh Practice Range MEKA: allow Graph 630's 1.0s
    //    cockpit entry lock (630:57 -> 56) and 0.1s startup wait (630:52) to complete, charge
    //    ult to 100%, press Q, and verify immediate eject MEKA -> Pilot D.Va + 1 Self-Destruct bomb.
    let mut ult_scene = assets.prepare(GameMap::practice_range()).unwrap();
    let (mut ult_world, _ult_id, mut ult_tick) = select_practice_hero(
        &mut ult_scene,
        &viewer,
        DVA_HERO,
        &mut GameEgress::default(),
    );
    for _ in 0..70 {
        ult_tick += 1;
        let step_now = TICK_PERIOD * ult_tick;
        ult_scene
            .simulation_mut()
            .prepare_movement_frame(ult_tick)
            .unwrap();
        ult_scene
            .simulation_mut()
            .prepare_spatial_frame(ult_tick)
            .unwrap();
        ult_world.queue_commands(
            ult_tick,
            &[Command {
                frame: ult_tick,
                ..Command::default()
            }],
        );
        ult_world
            .advance_input(&mut ult_scene, &viewer, RETAIL_QUANTA, 16)
            .unwrap();
        ult_world
            .advance_body_swap(&mut ult_scene, &viewer, ult_tick, RETAIL_QUANTA, step_now)
            .unwrap();
    }
    let active_meka_id = ult_world.active_body_id().unwrap();
    ult_scene
        .simulation_mut()
        .player_body_mut(active_meka_id)
        .unwrap()
        .runtime
        .as_mut()
        .unwrap()
        .set_ult_charge_percent(100.0)
        .unwrap();
    let ult_mask = crate::script_runtime::held_button_mask(37).unwrap();
    let mut ejected_by_ult = false;
    for step in 0..20 {
        ult_tick += 1;
        let step_now = TICK_PERIOD * ult_tick;
        ult_scene
            .simulation_mut()
            .prepare_movement_frame(ult_tick)
            .unwrap();
        ult_scene
            .simulation_mut()
            .prepare_spatial_frame(ult_tick)
            .unwrap();
        let command = Command {
            frame: ult_tick,
            buttons: if step < 3 { ult_mask } else { 0 },
            ..Command::default()
        };
        ult_world.queue_commands(ult_tick, &[command]);
        ult_world
            .advance_input(&mut ult_scene, &viewer, RETAIL_QUANTA, 16)
            .unwrap();
        ult_world
            .advance_body_swap(&mut ult_scene, &viewer, ult_tick, RETAIL_QUANTA, step_now)
            .unwrap();
        if let Some(current_id) = ult_world.active_body_id() {
            if ult_scene
                .simulation()
                .player_body(current_id)
                .is_some_and(|b| b.body_template == DVA_PILOT_BODY)
            {
                ejected_by_ult = true;
                break;
            }
        }
    }
    assert!(
        ejected_by_ult,
        "D.Va Self-Destruct (button 37) should eject MEKA -> Pilot D.Va"
    );
    assert_eq!(
        ult_scene.simulation().active_room_pets(),
        1,
        "D.Va Self-Destruct eject should retain the unpossessed MEKA (.003) entity running 0x0b2f"
    );

    // 4. Junkenstein's Revenge spawn: D.Va also swaps pre-wire into MEKA with 600 HP and no camera lock.
    let card = JunkensteinCard::from_index(0x3c).unwrap();
    let junkenstein_map = MapCatalog::load(runtime_dir.join("data/game_maps_174.json"))
        .unwrap()
        .game_map(
            JUNKENSTEIN_MAP,
            card.mode,
            "Junkenstein's Revenge",
            false,
            &[4, 0],
        )
        .unwrap();
    let mut junkenstein = assets
        .prepare_junkenstein(junkenstein_map, card, 0)
        .unwrap();
    let (_j_world, j_id, _j_tick) = select_practice_hero(
        &mut junkenstein,
        &viewer,
        DVA_HERO,
        &mut GameEgress::default(),
    );
    let j_body = junkenstein.simulation().player_body(j_id).unwrap();
    assert_eq!(j_body.body_template, DVA_MEKA_BODY);
    assert!((j_body.vitals().map_or(0.0, |v| v.maximum()) - 600.0).abs() < 1e-3);
    assert!(!has_pilot_camera_lock(j_body));
}
