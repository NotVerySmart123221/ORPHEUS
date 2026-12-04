use super::*;

#[test]
fn on_fire_ignites_at_250_and_decays_smoothly_after_idle_window() {
    let mut fire = OnFireState::default();
    assert!(!fire.add_score(100.0, 1.0));
    assert!(!fire.on_fire);
    assert!(fire.add_score(160.0, 2.0));
    assert!(fire.on_fire);
    fire.mark_published();
    // Within 3.0s idle delay: no decay yet.
    assert!(!fire.tick(2.0, 4.0));
    assert!(fire.on_fire);
    // Simulate 62.5Hz ticks after the 3s idle window; smooth decay must dirty
    // periodically (even though each 16ms tick decays only 0.08 points).
    let dt = 0.016;
    let mut now = 5.0;
    let mut dirty_ticks = 0;
    let mut extinguished = false;
    for _ in 0..1000 {
        now += dt;
        if fire.tick(dt, now) {
            dirty_ticks += 1;
            fire.mark_published();
            if !fire.on_fire {
                extinguished = true;
            }
        }
    }
    assert!(
        dirty_ticks >= 50,
        "expected smooth decay publishes, got {dirty_ticks}"
    );
    assert!(extinguished);
    assert!(!fire.on_fire);
    assert!(fire.score < ON_FIRE_EXIT_THRESHOLD);
}

#[test]
fn scoreboard_tracks_stats_medals_cards_voting_assists_popups_and_xp() {
    let catalog = StatsCatalog::from_json(
        r#"{
            "player": {"default": [["0x0860000000000025",0],["0x08600000000004B8",0],["0x08600000000001D1",0],["0x0860000000000029",1]], "modes": {}},
            "heroes": {},
            "stats": {}
        }"#,
    )
    .unwrap();
    let mut board = MatchScoreboard::default();
    board.register_player(1, 0, 0x10, "Alice".into(), 0.0);
    board.register_player(2, 0, 0x20, "Bob".into(), 0.0);
    board.register_player(3, 0, 0x30, "Mercy".into(), 0.0);
    // Non-lethal damage records HERO_DAMAGE & credit without directly awarding fire.
    board.record_damage(1, 99, 150.0, true, 1.0);
    assert_eq!(board.player(1).unwrap().on_fire.score, 0.0);
    assert_eq!(board.preview_elimination_fire(1, 99), 100);
    board.record_damage(2, 99, 50.0, false, 1.2);
    assert_eq!(board.preview_elimination_fire(1, 99), 75);
    assert_eq!(board.preview_elimination_fire(2, 99), 25);
    // Mercy heals Alice -> defensive assist link + healing fire & popup.
    board.record_defensive_assist_link(3, 1, 1.3);
    board.record_heal(3, 150.0, 4.0);
    let popups = board.take_score_popups();
    assert_eq!(
        popups,
        vec![ScorePopupEvent {
            owner: 3,
            score: 30,
            label: SCORE_LABEL_HEAL,
        }]
    );
    // Alice finishes victim 99 on objective: Alice gets 75+25, Bob gets 25+25 (both
    // direct eliminations, is_assist=false), Mercy gets +25 defensive assist (is_assist=true).
    let awards = board.record_elimination(1, 99, true, 4.5);
    assert_eq!(awards.len(), 3);
    let alice = awards.iter().find(|a| a.owner == 1).unwrap();
    let bob = awards.iter().find(|a| a.owner == 2).unwrap();
    let mercy = awards.iter().find(|a| a.owner == 3).unwrap();
    assert_eq!((alice.fire, alice.is_assist), (75, false));
    assert_eq!((bob.fire, bob.is_assist), (25, false));
    assert_eq!((mercy.fire, mercy.is_assist), (25, true));
    // Blocking & discrete retail score events
    board.record_damage_blocked(2, 500.0, 5.0);
    board.record_score_event(1, 50, SCORE_LABEL_ULTIMATE_SHUTDOWN, 5.1);
    let popups = board.take_score_popups();
    assert!(
        popups
            .iter()
            .any(|p| p.label == SCORE_LABEL_BLOCKING && p.score == 25)
    );
    assert!(
        popups
            .iter()
            .any(|p| p.label == SCORE_LABEL_ULTIMATE_SHUTDOWN && p.score == 50)
    );
    // Push Alice over 250 -> ignites On-Fire and emits an observer-safe ON_FIRE update!
    board.record_score_event(1, 150, SCORE_LABEL_RESURRECTION, 5.2);
    assert!(board.player(1).unwrap().on_fire.on_fire);
    let (owner_updates, observer_updates) =
        board.collect_board_updates_with_observers(&catalog, 0, 62, 10);
    assert_eq!(owner_updates.len(), 3);
    assert_eq!(observer_updates.len(), 1);
    assert_eq!(observer_updates[0].0, 1);
    let cards = board.generate_commendation_cards();
    assert!(!cards.is_empty());
    for voter in 1..=5 {
        board.vote_card(voter, 0);
    }
    assert!(board.cards[0].epic());
    let career = board
        .build_career_record(&catalog, 0, "quickplay", 1, true, true, 120.0)
        .unwrap();
    assert_eq!(career.eliminations, 1);
    assert_eq!(career.gold_medals, 2);
    assert!(career.xp.total_xp >= 1000);
}

#[test]
fn scoreboard_tracks_live_hero_stats_hero_switches_and_leave_flush_without_double_count() {
    let catalog = StatsCatalog::from_json(
        r#"{
            "player": {"default": [["0x0860000000000025",0],["0x08600000000004B8",0],["0x08600000000001D1",0],["0x0860000000000029",1]], "modes": {}},
            "heroes": {
                "0x02E000000000006E": {"default": [["0x086000000000002F",1],["0x0860000000000223",1],["0x086000000000002B",1],["0x08600000000003E6",1]], "modes": {}},
                "0x02E0000000000007": {"default": [["0x0860000000000259",1],["0x0860000000000223",1]], "modes": {}}
            },
            "stats": {"0x086000000000002F": 2}
        }"#,
    )
    .unwrap();
    let soldier = 0x02e0_0000_0000_006eu64;
    let rein = 0x02e0_0000_0000_0007u64;
    let mut board = MatchScoreboard::default();
    board.register_player(1, 0, soldier, "Soldier".into(), 10.0);

    // 4 shots fired, 2 hits -> 0.50 weapon accuracy fraction.
    for t in 0..4 {
        board.record_shot_fired(1, 11.0 + f64::from(t) * 0.2);
    }
    board.record_shot_hit(1, 11.0);
    board.record_shot_hit(1, 11.2);
    board.record_damage(1, 50, 200.0, true, 12.0);
    board.record_elimination(1, 50, false, 12.1);
    board.record_damage(1, 51, 200.0, false, 13.0);
    board.record_elimination(1, 51, false, 13.2);
    board.record_self_heal(1, 120.0, 14.0);
    board.record_death(1, 100);
    board.record_damage(1, 52, 200.0, false, 25.0);
    board.record_elimination(1, 52, false, 25.2);

    let p = board.player(1).unwrap();
    assert!((p.stats.value(WEAPON_ACCURACY) - 0.5).abs() < 1e-6);
    assert_eq!(p.stats.value(KILL_STREAK_BEST_HERO), 2.0);
    assert_eq!(p.stats.value(FINAL_BLOWS_HERO), 3.0);
    assert_eq!(p.stats.value(SELF_HEALING), 120.0);
    assert_eq!(p.best_multikill, 2);
    assert_eq!(p.multikills, 1);

    // Switch hero at t=40s (30s played on Soldier) -> play Rein until t=85s (45s on Rein).
    board.register_player(1, 0, rein, "Soldier".into(), 40.0);
    board.record_damage_blocked(1, 600.0, 50.0);
    assert_eq!(
        board.player(1).unwrap().stats.value(0x0860_0000_0000_0259),
        600.0
    );

    let leave = board
        .build_leave_career_record(0x0230_0000_0000_0018, "Practice Range", 1, 85.0)
        .expect("partial leave career record");
    assert!(!leave.completed);
    assert!(!leave.won);
    assert_eq!(leave.xp.total_xp, 0);
    assert_eq!(leave.per_hero.len(), 2);
    assert!((leave.per_hero[&soldier].time_played_secs - 30.0).abs() < 1e-6);
    assert_eq!(leave.per_hero[&soldier].eliminations, 3);
    assert!((leave.per_hero[&rein].time_played_secs - 45.0).abs() < 1e-6);
    assert_eq!(leave.per_hero[&rein].damage_blocked, 600.0);

    // Calling leave flush again must not double-count.
    assert!(
        board
            .build_leave_career_record(0x0230_0000_0000_0018, "Practice Range", 1, 90.0)
            .is_none()
    );
    let _ = catalog;
}
