use super::*;
use serde_json::json;

#[test]
fn starter_boxes_and_ids_match_the_python_profile() {
    let mut profile = new_profile();
    assert_eq!(profile.loot_boxes.len(), 140);
    assert_eq!(profile.next_box_id, 141);
    assert_eq!(profile.loot_boxes[49].box_type, 0);
    assert_eq!(profile.loot_boxes[50].box_type, 1);
    assert_eq!(profile.loot_boxes[139].box_type, 12);
    profile.next_box_id = 3;
    let added = profile.add_boxes(99, 2).unwrap();
    assert_eq!(
        added[0],
        LootBox {
            id: 141,
            box_type: 99,
            name: "Type 99".into()
        }
    );
    assert_eq!(added[1].id, 142);
    assert_eq!(profile.next_box_id, 143);
}

#[test]
fn reads_old_guid_encodings_and_migrates_unlocks_once() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("old.json");
    fs::write(
        &path,
        br#"{
        "icon_guid": "0x02500000000002F7",
        "frame_guid": 42,
        "ratings": null,
        "unlocked_items": ["0x10"],
        "settings": {"+0x78": {"list": [1, true, "0xA"]}},
        "unknown": 5
    }"#,
    )
    .unwrap();
    let mut profile = load_or_create_profile(&path).unwrap();
    assert_eq!(profile.icon_guid, DEFAULT_ICON);
    assert_eq!(profile.frame_guid, 42);
    assert!(profile.unlocked_items.is_empty());
    assert!(profile.ratings.is_empty());
    assert_eq!(profile.settings["+0x78"], json!({"list": [1, true, "0xA"]}));
    profile.unlocked_items = vec![json!("0x10"), json!(17), json!("bad")];
    save_profile(&profile, &path).unwrap();
    let on_disk: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(on_disk["frame_guid"], "0x000000000000002A");
    assert_eq!(on_disk[UNLOCKS_RESET_MARKER], true);
    assert!(!on_disk.as_object().unwrap().contains_key("unknown"));
    let again = load_or_create_profile(&path).unwrap();
    assert_eq!(again, profile);
    assert_eq!(again.unlocked_guids(), HashSet::from([16, 17]));
}

#[test]
fn accounts_keep_nicknames_and_identity_across_restarts() {
    let directory = tempfile::tempdir().unwrap();
    let template = directory.path().join("template.json");
    save_profile(
        &Profile {
            credits: 123,
            ..Profile::default()
        },
        &template,
    )
    .unwrap();
    let profiles = directory.path().join("profiles");
    let registry = Accounts::new(&profiles, &template).unwrap();
    let account = registry.get("  Alpha  ").unwrap();
    assert_eq!(account.account_lo, 0x10e0_396a);
    assert_eq!(
        account.account_id_fields()[&0],
        JamValue::Unsigned(0x10e0_396a)
    );
    assert_eq!(account.profile().credits, 123);
    assert_eq!(account.profile().player_name, "Alpha");
    assert!(account.created > 0);
    assert!(Arc::ptr_eq(&account, &registry.get("alpha").unwrap()));
    account.profile().player_name = "NewNick".into();
    account.save().unwrap();

    let registry = Accounts::new(profiles, template).unwrap();
    let again = registry.get("alpha").unwrap();
    assert_eq!(again.profile().player_name, "NewNick");
    assert_eq!(again.account_lo, account.account_lo);
    let tag = again.battle_tag();
    assert!(Arc::ptr_eq(
        &again,
        &registry
            .by_battle_tag(&tag.to_uppercase())
            .unwrap()
            .unwrap()
    ));
    assert!(Arc::ptr_eq(
        &again,
        &registry.by_id(again.account_lo).unwrap().unwrap()
    ));
    assert!(registry.bot.is_virtual());
    assert_eq!(registry.bot.profile().level, 250);
}

#[test]
fn a_login_cannot_escape_the_profiles_directory() {
    let directory = tempfile::tempdir().unwrap();
    let profiles = directory.path().join("profiles");
    let registry = Accounts::new(&profiles, directory.path().join("missing.json")).unwrap();
    let account = registry.get("../ A/B\\ ? ").unwrap();
    let expected_id = account_id_for("../ A/B\\ ? ");
    let expected_file = format!("AB-{expected_id:08x}.json");
    assert_eq!(
        account.path.as_deref(),
        Some(profiles.join(expected_file).as_path())
    );
    assert_eq!(account.profile().player_name, "../ A/B\\ ?");
    let plain = registry.get("AB").unwrap();
    assert_ne!(account.path, plain.path);
    assert_ne!(account.account_lo, plain.account_lo);
    assert_eq!(registry.all_saved().unwrap().len(), 2);
    assert_eq!(account.profile().loot_boxes.len(), 140);
}

#[test]
fn python_import_keeps_legacy_greetings_and_inventory_without_clobbering() {
    let source = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let path = source.path().join("ImportProbe.json");
    let fixture = include_bytes!("../../../../../fixtures/behavior/python-profile-import-v1.json");
    fs::write(&path, fixture).unwrap();

    assert_eq!(
        import_python_profiles(source.path(), state.path()).unwrap(),
        (1, 0)
    );
    let registry = Accounts::new(
        state.path().join("profiles"),
        state.path().join("profile.json"),
    )
    .unwrap();
    let account = registry.get("ImportProbe").unwrap();
    {
        let profile = account.profile();
        assert_eq!(profile.player_name, "Migration Probe");
        assert_eq!(profile.credits, 125);
        assert_eq!(
            profile.greeted_events,
            [
                GreetedEvent::Id(7),
                GreetedEvent::Name("synthetic-event".into())
            ]
        );
        assert!(profile.unlocked_guids().contains(&0x0250_0000_0000_00aa));
    }
    account
        .edit_profile(|profile| {
            profile.credits = 250;
            Ok(Some(()))
        })
        .unwrap();
    assert_eq!(
        import_python_profiles(source.path(), state.path()).unwrap(),
        (0, 1)
    );
    let saved = load_existing_profile(account.path.as_deref().unwrap())
        .unwrap()
        .0;
    assert_eq!(saved.credits, 250);
    assert_eq!(saved.greeted_events, account.profile().greeted_events);
    assert_eq!(fs::read(path).unwrap(), fixture);
}

#[test]
fn corrupt_profile_is_backed_up_and_not_overwritten_by_default() {
    let directory = tempfile::tempdir().unwrap();
    let profiles = directory.path().join("profiles");
    fs::create_dir_all(&profiles).unwrap();
    let path = profiles.join("CorruptUser.json");
    let raw_corrupt = b"{not valid json";
    fs::write(&path, raw_corrupt).unwrap();
    let registry = Accounts::new(&profiles, directory.path().join("missing.json")).unwrap();
    let err = match registry.get("CorruptUser") {
        Ok(_) => panic!("corrupt profile must fail instead of resetting to default"),
        Err(err) => err,
    };
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(fs::read(&path).unwrap(), raw_corrupt);
    let backups: Vec<_> = fs::read_dir(&profiles)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("CorruptUser.corrupt.") && n.ends_with(".bak"))
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(&backups[0]).unwrap(), raw_corrupt);
}

#[test]
fn equipped_loadout_and_loot_box_count_persist_across_accounts_restart() {
    let directory = tempfile::tempdir().unwrap();
    let profiles = directory.path().join("profiles");
    let template = directory.path().join("template.json");
    let registry = Accounts::new(&profiles, &template).unwrap();
    let account = registry.get("rust").unwrap();
    let initial_boxes = account.profile().loot_boxes.len();
    account
        .edit_profile(|profile| {
            profile.loot_boxes.pop();
            profile.loadouts.insert(
                "0x02E0000000000003".into(),
                json!({ "+0x38": "0x0250000000004D33" }),
            );
            Ok(Some(()))
        })
        .unwrap();
    drop(registry);

    let reopened = Accounts::new(&profiles, &template).unwrap();
    let reloaded = reopened.get("rust").unwrap();
    assert_eq!(reloaded.profile().loot_boxes.len(), initial_boxes - 1);
    assert_eq!(
        reloaded.profile().loadouts["0x02E0000000000003"]["+0x38"],
        json!("0x0250000000004D33")
    );
}

#[test]
fn career_match_records_persist_per_hero_all_heroes_sums_and_maximums_across_restart() {
    use orpheus_content::career as c;
    use orpheus_content::game_progression::{CareerMatchRecord, HeroCareerDelta, MatchXpBreakdown};

    let directory = tempfile::tempdir().unwrap();
    let profiles = directory.path().join("profiles");
    let template = directory.path().join("template.json");
    let registry = Accounts::new(&profiles, &template).unwrap();
    let account = registry.get("CareerTester").unwrap();
    let soldier = 0x02e0_0000_0000_006eu64;
    let mercy = 0x02e0_0000_0000_0004u64;

    let match1 = CareerMatchRecord {
        mode_name: "Competitive".into(),
        mode_guid: 0x0230_0000_0000_0017,
        completed: true,
        won: true,
        card_awarded: true,
        duration_secs: 300.0,
        eliminations: 15,
        deaths: 3,
        hero_damage: 8500,
        all_damage: 10_000,
        barrier_damage: 1500,
        healing: 400,
        final_blows: 9,
        solo_kills: 4,
        kill_streak_best: 8,
        gold_medals: 2,
        silver_medals: 1,
        per_hero: std::collections::BTreeMap::from([(
            soldier,
            HeroCareerDelta {
                time_played_secs: 300.0,
                eliminations: 15,
                deaths: 3,
                hero_damage: 8500.0,
                all_damage: 10_000.0,
                barrier_damage: 1500.0,
                healing: 400.0,
                final_blows: 9,
                solo_kills: 4,
                kill_streak_best: 8,
                shots_fired: 100,
                shots_hit: 45,
                ..HeroCareerDelta::default()
            },
        )]),
        xp: MatchXpBreakdown {
            total_xp: 2000,
            ..MatchXpBreakdown::default()
        },
        ..CareerMatchRecord::default()
    };
    account.record_career_match(&match1).unwrap();

    // Second match: fewer elims (6) on Soldier -> cumulative sums increase (21),
    // while Maximum best-in-game stays at 15! Also partial leave on Mercy adds time
    // without adding a bogus completed game or win.
    let match2 = CareerMatchRecord {
        mode_name: "Practice Range".into(),
        mode_guid: 0x0230_0000_0000_0018,
        completed: false,
        won: false,
        duration_secs: 120.0,
        eliminations: 6,
        hero_damage: 3000,
        per_hero: std::collections::BTreeMap::from([
            (
                soldier,
                HeroCareerDelta {
                    time_played_secs: 60.0,
                    eliminations: 6,
                    hero_damage: 3000.0,
                    kill_streak_best: 4,
                    ..HeroCareerDelta::default()
                },
            ),
            (
                mercy,
                HeroCareerDelta {
                    time_played_secs: 60.0,
                    healing: 1200.0,
                    ..HeroCareerDelta::default()
                },
            ),
        ]),
        ..CareerMatchRecord::default()
    };
    account.record_career_match(&match2).unwrap();
    drop(registry);

    let reopened = Accounts::new(&profiles, &template).unwrap();
    let reloaded = reopened.get("CareerTester").unwrap();
    let p = reloaded.profile();
    let skey = format!("0x{soldier:016X}");
    let akey = format!("0x{:016X}", c::ALL_HEROES);
    assert_eq!(
        p.career[&skey][&format!("0x{:016X}", c::TIME_PLAYED_HERO)].as_f64(),
        Some(360.0)
    );
    assert_eq!(
        p.career[&skey][&format!("0x{:016X}", c::ELIMINATIONS_HERO)].as_f64(),
        Some(21.0)
    );
    assert_eq!(
        p.career[&skey][&format!("0x{:016X}", c::ELIMINATIONS_BEST_HERO)].as_f64(),
        Some(15.0)
    );
    assert_eq!(
        p.career[&skey][&format!("0x{:016X}", c::KILL_STREAK_BEST_HERO)].as_f64(),
        Some(8.0)
    );
    assert_eq!(
        p.career[&akey][&format!("0x{:016X}", c::GAMES_PLAYED)].as_f64(),
        Some(1.0)
    );
    assert_eq!(
        p.career[&akey][&format!("0x{:016X}", c::GAMES_WON)].as_f64(),
        Some(1.0)
    );
    assert_eq!(
        p.career[&akey][&format!("0x{:016X}", c::CARDS)].as_f64(),
        Some(1.0)
    );
    assert!(p.career_modes.contains_key("competitive"));
    assert!(p.career_modes.contains_key("practice"));
}
