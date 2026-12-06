use super::*;

fn sample_ctx() -> ModRoomContext {
    ModRoomContext {
        tick: 120,
        elapsed_secs: 1.92,
        map_guid: 0x0800_0000_0000_0688,
        mode_guid: 0x0B00_0000_0000_0001,
        player_count: 1,
        sender_entity: Some(1),
        players: vec![sample_player()],
        bots: vec![sample_bot()],
        ..ModRoomContext::default()
    }
}

fn sample_player() -> ModPlayerSnapshot {
    ModPlayerSnapshot {
        entity: 1,
        name: String::from("Researcher"),
        team: 0,
        hero_guid: 0x02E0_0000_0000_006E,
        hero_name: String::from("Soldier: 76"),
        health: 200.0,
        max_health: 200.0,
        position: [1.0, 2.0, 3.0],
        facing: [0.0, 0.0, 1.0],
        alive: true,
        ..ModPlayerSnapshot::default()
    }
}

fn sample_bot() -> ModPlayerSnapshot {
    ModPlayerSnapshot {
        entity: 0xc000_1000,
        name: String::from("Training Bot"),
        team: 1,
        hero_guid: 0x02E0_0000_0000_016B,
        hero_name: String::from("Training Bot"),
        health: 200.0,
        max_health: 200.0,
        position: [5.0, 2.0, 3.0],
        facing: [0.0, 0.0, -1.0],
        alive: true,
        is_bot: true,
        ..ModPlayerSnapshot::default()
    }
}

struct StubWorldView;
impl ModWorldView for StubWorldView {
    fn raycast(
        &self,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
    ) -> Option<ModRaycastHit> {
        let d = max_distance.min(10.0);
        Some(ModRaycastHit {
            distance: d,
            point: [
                origin[0] + direction[0] * d,
                origin[1] + direction[1] * d,
                origin[2] + direction[2] * d,
            ],
            normal: [0.0, 1.0, 0.0],
        })
    }

    fn players_in_radius(
        &self,
        _center: [f64; 3],
        _radius: f64,
        _team: Option<u8>,
    ) -> Vec<ModPlayerSnapshot> {
        vec![sample_player(), sample_bot()]
    }

    fn get_entity(&self, entity: u32) -> Option<ModPlayerSnapshot> {
        if entity == 1 {
            Some(sample_player())
        } else {
            None
        }
    }

    fn find_hero(&self, query: &str) -> Option<ModHeroInfo> {
        if query.eq_ignore_ascii_case("tracer") {
            Some(ModHeroInfo {
                guid: 0x02E0_0000_0000_0003,
                name: String::from("Tracer"),
                role: String::from("Damage"),
            })
        } else {
            None
        }
    }
}

#[test]
fn mod_sandbox_blocks_os_io_and_enforces_abi_and_budgets() {
    let probe = ModScript::from_source(
            "=sandbox.lua",
            r#"
            if os ~= nil or io ~= nil or require ~= nil or debug ~= nil or load ~= nil or string.dump ~= nil then
                error("sandbox leak")
            end
            assert(type(string.lower("HELLO")) == "string")
            assert(table.concat({"a", "b"}, "-") == "a-b")
            assert(math.round(2.6) == 3)
            local v = vec3.normalize(vec3.add({3, 0, 0}, {0, 4, 0}))
            assert(math.abs(vec3.len(v) - 1.0) < 1e-6)
            return { abi = 2, info = { name = "Sandbox OK" } }
            "#,
        )
        .unwrap();
    assert_eq!(probe.info().name, "Sandbox OK");
    assert_eq!(probe.abi_version(), 2);

    let bad_abi = ModScript::from_source("=bad_abi.lua", "return { abi = 99 }");
    assert!(matches!(
        bad_abi,
        Err(ModScriptError::UnsupportedAbi {
            found: 99,
            expected: MOD_ABI_VERSION
        })
    ));

    let oom = ModScript::from_source(
        "=oom.lua",
        r#"
            local s = "0123456789abcdef"
            for i = 1, 18 do s = s .. s end
            return { abi = 1 }
            "#,
    );
    assert!(matches!(oom, Err(ModScriptError::MemoryLimitExceeded)));

    let rep_abuse = ModScript::from_source(
        "=rep.lua",
        r#"local s = string.rep("x", 100000); return { abi = 2 }"#,
    );
    assert!(matches!(rep_abuse, Err(ModScriptError::Runtime(_))));

    let inf_loop = ModScript::from_source("=loop.lua", "while true do end");
    assert!(matches!(
        inf_loop,
        Err(ModScriptError::InstructionBudgetExceeded {
            phase: ModExecutionPhase::Init
        })
    ));
}

#[test]
fn mod_host_hot_reload_and_per_room_vm_isolation() {
    let mut host = ModHost::from_source(
        "=v1.lua",
        r#"
            local counter = 0
            return {
                abi = 2,
                info = { name = "V1", version = "1.0" },
                rules = { gravity_scale = 0.5 },
                on_chat = function(ctx, sender, text)
                    counter = counter + 1
                    return { { kind = "broadcast_chat", text = tostring(counter) } }
                end
            }
            "#,
    )
    .unwrap();
    assert_eq!(host.script().rules().gravity_scale, 0.5);

    // Two rooms instantiated from the same ModHost MUST have completely isolated Lua state.
    let (gen_a, room_a) = host.instantiate_for_room().unwrap();
    let (gen_b, room_b) = host.instantiate_for_room().unwrap();
    assert_eq!(gen_a, 1);
    assert_eq!(gen_b, 1);
    let ctx = sample_ctx();
    assert_eq!(
        room_a.on_chat(&ctx, "A", "ping").unwrap(),
        vec![ModAction::BroadcastChat { text: "1".into() }]
    );
    assert_eq!(
        room_a.on_chat(&ctx, "A", "ping").unwrap(),
        vec![ModAction::BroadcastChat { text: "2".into() }]
    );
    // Room B still starts at 1!
    assert_eq!(
        room_b.on_chat(&ctx, "B", "ping").unwrap(),
        vec![ModAction::BroadcastChat { text: "1".into() }]
    );

    let err = host
        .reload_source("=broken.lua", "return { abi = 1, info = ")
        .unwrap_err();
    assert!(matches!(err, ModScriptError::Syntax(_)));
    assert_eq!(host.script().info().name, "V1");
    assert_eq!(host.status(false).generation, 1);

    let status = host
        .reload_source(
            "=v2.lua",
            r#"
                return {
                    abi = 2,
                    info = { name = "V2", version = "2.0" },
                    rules = { gravity_scale = 0.75 },
                }
                "#,
        )
        .unwrap();
    assert!(status.changed);
    assert_eq!(status.generation, 2);
    assert_eq!(host.script().info().name, "V2");
    assert_eq!(host.script().rules().gravity_scale, 0.75);
}

#[test]
fn abi_v2_world_queries_dance_and_workshop_actions() {
    let script = ModScript::from_source(
            "=workshop.lua",
            r#"
            return {
                abi = 2,
                info = { name = "Workshop Probe", version = "2.0" },
                on_chat = function(ctx, sender, text, world)
                    if text == "!dance" then
                        return {
                            { kind = "play_emote", entity = ctx.sender_entity, slot = 2 },
                            { kind = "set_bot_ai", entity = ctx.bots[1].entity, mode = OW.BOT_AI.DANCE },
                        }
                    elseif text == "!tp" then
                        local p = world.get_entity(ctx.sender_entity)
                        local hit = world.raycast(p.position, p.facing, 30)
                        if hit.hit then
                            return { { kind = "teleport", entity = p.entity, position = hit.point } }
                        end
                    elseif text == "!tracer" then
                        local h = world.find_hero("tracer")
                        return {
                            { kind = "set_hero", entity = ctx.sender_entity, hero = h.name },
                            { kind = "set_ult_charge", entity = ctx.sender_entity, percent = 100 },
                            { kind = "reset_cooldowns", entity = ctx.sender_entity },
                            { kind = "set_status", entity = ctx.sender_entity, status = OW.STATUS.CC_IMMUNE, duration = 5.0 },
                            { kind = "set_time_scale", scale = 0.5 },
                        }
                    end
                    return {}
                end
            }
            "#,
        )
        .unwrap();
    let ctx = sample_ctx();
    let actions = script
        .on_chat_with_world(&ctx, "Researcher", "!dance", &StubWorldView)
        .unwrap();
    assert_eq!(
        actions,
        vec![
            ModAction::PlayEmote { entity: 1, slot: 2 },
            ModAction::SetBotAi {
                entity: 0xc000_1000,
                mode: String::from("dance"),
            },
        ]
    );
    let tp = script
        .on_chat_with_world(&ctx, "Researcher", "!tp", &StubWorldView)
        .unwrap();
    assert_eq!(
        tp,
        vec![ModAction::Teleport {
            entity: 1,
            position: [1.0, 2.0, 13.0],
        }]
    );
    let kit = script
        .on_chat_with_world(&ctx, "Researcher", "!tracer", &StubWorldView)
        .unwrap();
    assert_eq!(kit.len(), 5);
    assert!(matches!(kit[0], ModAction::SetHero { entity: 1, ref hero } if hero == "Tracer"));
    assert!(matches!(kit[1], ModAction::SetUltCharge { entity: 1, percent } if percent == 100.0));
    assert!(matches!(kit[2], ModAction::ResetCooldowns { entity: 1 }));
    assert!(matches!(kit[4], ModAction::SetTimeScale { scale } if (scale - 0.5).abs() < 1e-6));
}

#[test]
fn example_mods_compile_and_execute_all_hooks() {
    let ctx = sample_ctx();
    let player = sample_player();

    let low_grav = ModScript::from_source(
        "=low_gravity_arena.lua",
        include_str!("../../../../assets/mods/low_gravity_arena.lua"),
    )
    .unwrap();
    assert_eq!(low_grav.info().name, "Low-Gravity Arena");
    assert!((low_grav.rules().gravity_scale - 0.45).abs() < 1e-6);
    assert_eq!(
        low_grav.on_button(&ctx, &player, "jump").unwrap(),
        vec![ModAction::ApplyImpulse {
            entity: 1,
            velocity: [0.0, 4.5, 0.0],
        }]
    );
    let chat_actions = low_grav.on_chat(&ctx, "Researcher", "!grav").unwrap();
    assert!(matches!(
        chat_actions.first(),
        Some(ModAction::SetRoomRule { key, value }) if key == "gravity_scale" && (*value - 0.45).abs() < 1e-6
    ));

    let hs = ModScript::from_source(
        "=headshot_only_practice.lua",
        include_str!("../../../../assets/mods/headshot_only_practice.lua"),
    )
    .unwrap();
    assert_eq!(hs.info().name, "Headshot-Only Practice");

    let body_shot = hs
        .on_damage(
            &ctx,
            &ModDamageEvent {
                attacker: 1,
                victim: 2,
                damage: 40.0,
                headshot: false,
                melee: false,
                ability_slot: 0,
            },
        )
        .unwrap();
    assert_eq!(body_shot.damage, 0.0);
    assert!(body_shot.actions.is_empty());

    let crit_shot = hs
        .on_damage(
            &ctx,
            &ModDamageEvent {
                attacker: 1,
                victim: 2,
                damage: 80.0,
                headshot: true,
                melee: false,
                ability_slot: 0,
            },
        )
        .unwrap();
    assert_eq!(crit_shot.damage, 80.0);
    assert_eq!(
        crit_shot.actions,
        vec![ModAction::Heal {
            entity: 1,
            amount: 25.0,
        }]
    );

    let kill_actions = hs
        .on_kill(
            &ctx,
            &ModKillEvent {
                killer: 1,
                victim: 2,
                headshot: true,
            },
        )
        .unwrap();
    assert_eq!(kill_actions.len(), 1);
    assert!(matches!(
        hs.on_chat(&ctx, "Researcher", "!hs").unwrap().as_slice(),
        [ModAction::BroadcastChat { text }] if text.contains('1')
    ));

    let dance = ModScript::from_source(
        "=dance_party_workshop.lua",
        include_str!("../../../../assets/mods/dance_party_workshop.lua"),
    )
    .unwrap();
    assert_eq!(dance.abi_version(), 2);
    let dance_all = dance
        .on_chat_with_world(&ctx, "Researcher", "!danceall", &StubWorldView)
        .unwrap();
    assert!(
        dance_all
            .iter()
            .any(|a| matches!(a, ModAction::PlayEmote { entity: 1, .. }))
    );
    assert!(
        dance_all
            .iter()
            .any(|a| matches!(a, ModAction::SetBotAi { mode, .. } if mode == "dance"))
    );
}
