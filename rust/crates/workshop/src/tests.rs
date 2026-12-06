use crate::{
    WorkshopEffect, WorkshopEvent, WorkshopEventKind, WorkshopPlayerState, WorkshopValue,
    WorkshopVm, WorkshopWorldSnapshot, parse_workshop,
};

#[test]
fn parses_and_executes_ow1_workshop_parkour_and_damage_rules() {
    let source = r#"
variables
{
    global:
        0: MatchScore
    player:
        0: Jumps
}

rule("Init Global Score")
{
    event
    {
        Ongoing - Global;
    }
    actions
    {
        Set Global Variable(MatchScore, 10);
        Small Message(Null, Custom String("Workshop Ready"));
    }
}

rule("Jump Pad Boost")
{
    event
    {
        Ongoing - Each Player;
        All;
        All;
    }
    conditions
    {
        Is Button Held(Event Player, Button(Jump)) == True;
        Is On Ground(Event Player) == True;
    }
    actions
    {
        Modify Player Variable(Event Player, Jumps, Add, 1);
        Apply Impulse(Event Player, Vector(0, 1, 0), 14, To World, Cancel Contrary Motion);
        Wait(0.16, Ignore Condition);
        Modify Global Variable(MatchScore, Add, 1);
    }
}

rule("Vampiric Damage")
{
    event
    {
        Player Dealt Damage;
        All;
        All;
    }
    conditions
    {
        Event Damage >= 20;
    }
    actions
    {
        Heal(Attacker, Attacker, Event Damage * 0.5);
        Event Player.Jumps += 2;
    }
}
"#;
    let program = parse_workshop(source).expect("parse authentic OW1 workshop");
    assert_eq!(program.rules.len(), 3);
    assert_eq!(program.global_vars, vec![(0, String::from("MatchScore"))]);
    assert_eq!(program.player_vars, vec![(0, String::from("Jumps"))]);

    let mut vm = WorkshopVm::new(program);
    let mut world = WorkshopWorldSnapshot {
        tick: 1,
        players: vec![WorkshopPlayerState {
            entity: 0x0400_0001,
            team: 0,
            hero_name: String::from("Soldier: 76"),
            health: 150.0,
            max_health: 200.0,
            alive: true,
            grounded: true,
            held_buttons: 0x0040, // Jump
            ..WorkshopPlayerState::default()
        }],
    };

    let effects = vm.step_tick(&world);
    assert_eq!(
        vm.global_var("MatchScore"),
        Some(&WorkshopValue::Number(10.0))
    );
    assert_eq!(
        vm.player_var(0x0400_0001, "Jumps"),
        Some(&WorkshopValue::Number(1.0))
    );
    assert!(effects.iter().any(|e| matches!(
        e,
        WorkshopEffect::ApplyImpulse { entity: 0x0400_0001, velocity }
        if (velocity[1] - 14.0).abs() < 1e-6
    )));
    assert_eq!(vm.status().pending_waits, 1);

    // Advance 10 ticks (~0.16s at 62.5Hz) to resume Wait() and increment Global.MatchScore.
    world.tick = 11;
    let _ = vm.step_tick(&world);
    assert_eq!(
        vm.global_var("MatchScore"),
        Some(&WorkshopValue::Number(11.0))
    );
    assert_eq!(vm.status().pending_waits, 0);

    // Dispatch Player Dealt Damage (40 damage -> 20 heal + Jumps += 2 -> 3).
    let dmg_effects = vm.dispatch_event(
        &world,
        WorkshopEvent {
            kind: WorkshopEventKind::PlayerDealtDamage,
            event_player: Some(0x0400_0001),
            attacker: Some(0x0400_0001),
            victim: Some(0x0400_0002),
            healer: None,
            damage: 40.0,
        },
    );
    assert!(dmg_effects.iter().any(|e| matches!(
        e,
        WorkshopEffect::Heal { target: 0x0400_0001, amount, .. }
        if (*amount - 20.0).abs() < 1e-6
    )));
    assert_eq!(
        vm.player_var(0x0400_0001, "Jumps"),
        Some(&WorkshopValue::Number(3.0))
    );
}

#[test]
fn arrays_hud_text_and_chase_variables_execute_deterministically() {
    let source = r#"
rule("Array Operations")
{
    event
    {
        Ongoing - Global;
    }
    actions
    {
        Set Global Variable(A, Empty Array);
        Modify Global Variable(A, Append To Array, 10);
        Modify Global Variable(A, Append To Array, 25);
        Modify Global Variable(A, Append To Array, 5);
        Set Global Variable(B, Filtered Array(Global.A, Current Array Element >= 10));
        Set Global Variable(C, Count Of(Global.B));
        Set Global Variable(D, Value In Array(Global.B, 1));
        Set Global Variable(E, First Of(Global.B));
        Set Global Variable(F, Last Of(Global.B));
        Set Global Variable(G, Array Contains(Global.B, 25));
        Modify Global Variable(B, Remove From Array By Value, 10);
        Set Global Variable(H, Count Of(Global.B));
    }
}

rule("HUD Text Lifecycle")
{
    event
    {
        Ongoing - Global;
    }
    actions
    {
        Create HUD Text(Null, "Score", "Round 1", Global.C, Left, 0);
        Set Global Variable(T, Last Text ID);
    }
}

rule("Chase Over Time And Rate")
{
    event
    {
        Ongoing - Global;
    }
    actions
    {
        Set Global Variable(X, 0);
        Chase Global Variable Over Time(X, 100, 1.0);
        Set Global Variable(Y, 0);
        Chase Global Variable At Rate(Y, 10, 20);
    }
}
"#;
    let program = parse_workshop(source).expect("parse arrays/hud/chase");
    let mut vm = WorkshopVm::new(program);
    let snap = WorkshopWorldSnapshot {
        tick: 1,
        players: Vec::new(),
    };
    let effects = vm.step_tick(&snap);
    assert_eq!(vm.global_var("C"), Some(&WorkshopValue::Number(2.0)));
    assert_eq!(vm.global_var("D"), Some(&WorkshopValue::Number(25.0)));
    assert_eq!(vm.global_var("E"), Some(&WorkshopValue::Number(10.0)));
    assert_eq!(vm.global_var("F"), Some(&WorkshopValue::Number(25.0)));
    assert_eq!(vm.global_var("G"), Some(&WorkshopValue::Bool(true)));
    assert_eq!(vm.global_var("H"), Some(&WorkshopValue::Number(1.0)));
    assert_eq!(vm.global_var("T"), Some(&WorkshopValue::Number(1.0)));
    assert_eq!(vm.hud_texts().len(), 1);
    assert!(effects
        .iter()
        .any(|e| matches!(e, WorkshopEffect::CreateHudText { hud } if hud.id == 1 && hud.header == "Score")));
    assert_eq!(vm.status().active_hud_texts, 1);
    assert_eq!(vm.status().active_chases, 2);

    // Advance 63 ticks (~1.008s at 62.5 Hz): both X (100 over 1.0s) and Y (10 at 20/s) reach destination.
    for tick in 2..=65 {
        let s = WorkshopWorldSnapshot {
            tick,
            players: Vec::new(),
        };
        let _ = vm.step_tick(&s);
    }
    assert_eq!(vm.global_var("X"), Some(&WorkshopValue::Number(100.0)));
    assert_eq!(vm.global_var("Y"), Some(&WorkshopValue::Number(10.0)));
    assert_eq!(vm.status().active_chases, 0);
}
