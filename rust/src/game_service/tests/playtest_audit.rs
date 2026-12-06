//! Phase 7C regression tests: unified ECS combat actors and comprehensive
//! 104319 live playtest audit across all 32 heroes and Practice Range.

use std::path::PathBuf;

use crate::{
    commands::{Command, FIRE, SECONDARY},
    game_bots::Bot,
    game_combat::RoomSimulation,
    game_content::{GameMap, PRACTICE_RANGE_MAP, PRACTICE_RANGE_MODE},
    game_instance::RETAIL_QUANTA,
    game_replication::BodyStep,
    scene_assets::SceneAssets,
    script_player::OwnerBodySpawn,
    sim_ecs::CombatActorKind,
    world::Movement,
};

#[test]
fn ecs_combat_actor_query_unifies_player_and_bot_families() {
    let bot = Bot::practice_target(
        0x1000_0001,
        0x02E0_0000_0000_0003,
        0x0400_0000_0000_0003,
        "Tracer".into(),
        150.0,
        [0.0, 0.0, 0.0],
        0.0,
        crate::game_bots::BotWalk::from_mover(5.5, 40.0, 40.0),
        1,
    );
    let mut sim = RoomSimulation::new(vec![bot]).unwrap();
    let actors = sim.query_ecs_combat_actors();
    assert_eq!(actors.len(), 1);
    assert_eq!(actors[0].wire_entity, 0x1000_0001);
    assert_eq!(actors[0].kind, CombatActorKind::StockBot);
    assert_eq!(actors[0].team, 1);
    assert!(actors[0].alive);
}

#[test]
#[ignore = "requires the 104319 runtime in ORPHEUS_RUNTIME_DIR"]
fn audit_104319_all_32_heroes_practice_range_and_tolerated_unknowns() {
    let runtime = PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
    let assets = SceneAssets::load(&runtime).unwrap();
    let maps =
        crate::game_content::MapCatalog::load(runtime.join("data/game_maps_174.json")).unwrap();
    let practice_map = maps
        .game_map(
            PRACTICE_RANGE_MAP,
            PRACTICE_RANGE_MODE,
            "Practice Range",
            false,
            &[1, 0],
        )
        .unwrap_or_else(GameMap::practice_range);
    let mut scene = assets.prepare(practice_map).unwrap();
    assert!(
        scene.movement_ready(),
        "Practice Range must be movement-ready"
    );

    // 1. Verify Practice Range bots are synchronized into unified ECS actors.
    let ecs_actors = scene.simulation_mut().query_ecs_combat_actors();
    assert!(
        ecs_actors.len() >= 10,
        "expected Practice Range stock bots in unified ECS query, got {}",
        ecs_actors.len()
    );
    scene.simulation_mut().set_team_member_counts(
        crate::game_instance::TeamMemberCounts::from_teams(false, [1]),
    );
    scene.simulation_mut().prepare_spatial_frame(10).unwrap();

    // 2. Exercise all 32 retail heroes: compile, spawn, tick primary/secondary/Shift/E/Q/melee/reload.
    let heroes: Vec<_> = assets.heroes().heroes().cloned().collect();
    assert_eq!(heroes.len(), 32, "expected 32 retail 104319 heroes");
    // Retail action bitmasks: primary, secondary, ability1 (0x08), ability2 (0x10), ultimate (0x20), melee (0x0800), reload (0x0400)
    let buttons_sequence: [u32; 7] = [FIRE, SECONDARY, 0x08, 0x10, 0x20, 0x0800, 0x0400];

    for (idx, hero) in heroes.iter().enumerate() {
        let entity = 0x1000_0100 + (idx as u32) * 2;
        let controller = entity + 1;
        let mover = scene
            .player_spawn_mover_at(hero.body, 0, [0.0, 2.0, 0.0], 0)
            .unwrap();
        let spawn = OwnerBodySpawn {
            entity,
            controller,
            slot: 0,
            frame: 10,
            pose: Movement::default(),
            eye_position: Some([0.0, 3.6, 0.0]),
            quanta: RETAIL_QUANTA,
            body_filter: 1 | 0x0080_0000,
            skin: 0,
        };
        let mut body = scene
            .owner_body_runtime(hero, spawn)
            .unwrap_or_else(|e| {
                panic!(
                    "hero {} (0x{:016X}) failed to start: {e}",
                    hero.name, hero.guid
                )
            })
            .unwrap_or_else(|| {
                panic!(
                    "hero {} (0x{:016X}) has no owner body runtime",
                    hero.name, hero.guid
                )
            });
        for (step_idx, &buttons) in buttons_sequence.iter().enumerate() {
            let frame = 11 + step_idx as u32;
            let cmd = Command {
                frame,
                buttons,
                yaw: 0,
                pitch: 0,
                forward: 0,
                right: 0,
                action: 0,
                extra: 0,
                click: None,
            };
            body.advance(cmd, &mover, BodyStep::Posed)
                .unwrap_or_else(|e| {
                    panic!(
                        "hero {} (0x{:016X}) failed on buttons=0x{buttons:x}: {e}",
                        hero.name, hero.guid
                    )
                });
        }
        assert!(
            body.snapshot().is_some(),
            "hero {} must keep an active snapshot after ability inputs",
            hero.name
        );
    }

    eprintln!("[audit] 32/32 retail 104319 heroes compiled & exercised cleanly");
}
