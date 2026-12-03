//! Verifies pure-Rust derivations against the live 104319 Overwatch install
//! (`ORPHEUS_GAME_DIR`) and prepared runtime oracle (`ORPHEUS_RUNTIME_DIR`).

use std::{fs, path::PathBuf};

use orpheus_assets::{
    Difference, Install, arcade_cards, build, client, diff, heroes, lists, resource_keys,
    status_scripts, voice,
};
use prost_reflect::DescriptorPool;

fn env_path(key: &str) -> PathBuf {
    PathBuf::from(
        std::env::var_os(key)
            .unwrap_or_else(|| panic!("set {key} before running ignored 104319 tests")),
    )
}

#[test]
#[ignore = "requires ORPHEUS_GAME_DIR and ORPHEUS_RUNTIME_DIR"]
fn pure_rust_derivations_match_runtime_104319_oracle() {
    let game_dir = env_path("ORPHEUS_GAME_DIR");
    let oracle_dir = env_path("ORPHEUS_RUNTIME_DIR");
    let temp = tempfile::tempdir().unwrap();

    let install = Install::open_any_locale(&game_dir).unwrap();
    let written = build(&install, temp.path()).unwrap();
    assert_eq!(written.len(), 15);

    // Exact byte/JSON-value oracle parity across all 11 directly matching files.
    for relative in [
        client::LOBBY_SCHEMAS,
        client::GAME_SCHEMAS,
        client::LOBBY_STATE_BLOB_KEY,
        status_scripts::STATUS_SCRIPTS,
        lists::EXTRACTED_HEROES,
        lists::EXTRACTED_GENERAL_UNLOCKS,
        arcade_cards::ARCADE_CARDS,
        heroes::GAME_HEROES,
        heroes::GAME_STATS,
        voice::PLAYER_VOICE,
        voice::VOICE_EFFECTS,
    ] {
        let output = orpheus_assets::Output {
            path: relative.into(),
            bytes: fs::read(temp.path().join(relative)).unwrap(),
        };
        assert_eq!(
            diff(&output, &oracle_dir).unwrap(),
            Difference::Same,
            "oracle mismatch for {relative}"
        );
    }

    // `orpheus-casc` decrypts TACTLib's static [1.74] Salsa20 key (0x28B8_EBB4_62B8_3EEA),
    // which DataTool `--skip-keys` skipped when producing the oracle pack. Verify the exact
    // 2 bonus maps and 1 bonus OWL skin are present and every remaining entry matches 100%.
    let mut maps_val: serde_json::Value =
        serde_json::from_slice(&fs::read(temp.path().join(lists::EXTRACTED_MAPS)).unwrap())
            .unwrap();
    let maps_obj = maps_val.as_object_mut().unwrap();
    for bonus in ["000000000EEE.09F", "000000000F14.09F"] {
        assert!(
            maps_obj.remove(bonus).is_some(),
            "expected static-key-decrypted map {bonus}"
        );
    }
    assert_eq!(
        diff(
            &orpheus_assets::Output::json(lists::EXTRACTED_MAPS, &maps_val),
            &oracle_dir
        )
        .unwrap(),
        Difference::Same,
        "oracle mismatch for {}",
        lists::EXTRACTED_MAPS
    );

    let mut items_val: serde_json::Value =
        serde_json::from_slice(&fs::read(temp.path().join(lists::EXTRACTED_ITEMS)).unwrap())
            .unwrap();
    let mut removed_bonus_skin = false;
    for prog in items_val.as_object_mut().unwrap().values_mut() {
        if let Some(other) = prog.get_mut("OtherUnlocks").and_then(|v| v.as_array_mut()) {
            let before = other.len();
            other.retain(|entry| {
                entry.get("GUID").and_then(|g| g.as_str()) != Some("000000005058.0A5")
            });
            if other.len() < before {
                removed_bonus_skin = true;
            }
        }
    }
    assert!(
        removed_bonus_skin,
        "expected static-key-decrypted OWL skin 000000005058.0A5"
    );
    assert_eq!(
        diff(
            &orpheus_assets::Output::json(lists::EXTRACTED_ITEMS, &items_val),
            &oracle_dir
        )
        .unwrap(),
        Difference::Same,
        "oracle mismatch for {}",
        lists::EXTRACTED_ITEMS
    );

    // Verify Battle.net FileDescriptorSet decodes cleanly and exposes all messages used by bnet_protocol.rs.
    let descriptors = fs::read(temp.path().join(client::BNET_DESCRIPTORS)).unwrap();
    let pool = DescriptorPool::decode(descriptors.as_slice()).unwrap();
    assert!(
        pool.get_service_by_name("bgs.protocol.connection.v1.ConnectionService")
            .is_some(),
        "missing ConnectionService in derived descriptors.pb"
    );
    for message in [
        "bgs.protocol.Header",
        "bgs.protocol.connection.v1.ConnectRequest",
        "bgs.protocol.connection.v1.ConnectResponse",
        "bgs.protocol.authentication.v1.LogonRequest",
        "bgs.protocol.authentication.v1.LogonResult",
        "bgs.protocol.game_utilities.v2.client.ProcessTaskRequest",
        "bgs.protocol.game_utilities.v2.client.ProcessTaskResponse",
    ] {
        assert!(
            pool.get_message_by_name(message).is_some(),
            "missing Battle.net message {message} in derived descriptors.pb"
        );
    }

    // Verify every resource key in the oracle pack is reproduced with identical name and key
    // (plus 1A3, which orpheus-casc decodes via TACTLib's static 1.74 key).
    let derived_keys: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&fs::read(temp.path().join(resource_keys::RESOURCE_KEYS)).unwrap())
            .unwrap();
    let oracle_keys: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&fs::read(oracle_dir.join(resource_keys::RESOURCE_KEYS)).unwrap())
            .unwrap();
    let mut oracle_by_key: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    for entry in oracle_keys.values() {
        let key = entry["key"].as_str().unwrap().to_owned();
        let name = entry["name"].as_str().map(str::to_owned);
        oracle_by_key.insert(key, name);
    }
    let mut derived_by_key: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    for entry in derived_keys.values() {
        let key = entry["key"].as_str().unwrap().to_owned();
        let name = entry["name"].as_str().map(str::to_owned);
        derived_by_key.insert(key, name);
    }
    for (key_hex, expected_name) in &oracle_by_key {
        let found = derived_by_key
            .get(key_hex)
            .unwrap_or_else(|| panic!("missing oracle resource key {key_hex}"));
        assert_eq!(
            found, expected_name,
            "name mismatch for resource key {key_hex}"
        );
    }
    assert!(
        derived_keys.contains_key("1A3"),
        "expected static-key-decrypted 1A3 resource key in pure-Rust output"
    );
}
