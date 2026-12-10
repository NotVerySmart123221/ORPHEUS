//! Verifies pure-Rust derivations against the live 104319 Overwatch install
//! (`ORPHEUS_GAME_DIR`) and prepared runtime oracle (`ORPHEUS_RUNTIME_DIR`).

use std::{fs, path::PathBuf};

use orpheus_assets::{
    Difference, Install, MANIFEST, arcade_cards, client, codecs, diff, enriched, first_difference,
    graphs, heroes, junkenstein, lists, lobby_templates, maps, model, movers, queues,
    resource_keys, spawners, status_scripts, voice,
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
    let temp_root = tempfile::tempdir().unwrap();
    let pack_dir = temp_root.path().join("runtime-104319");

    // First run derives and caches the full 104319 pack automatically; second run
    // must hit the ORPHEUS_DERIVATIONS_KEY stamp cache with zero rebuild.
    let first = orpheus_assets::cache::ensure_pack_auto(&game_dir, None, &pack_dir).unwrap();
    assert!(first.rebuilt, "first ensure_pack_auto run must derive pack");
    let second = orpheus_assets::cache::ensure_pack_auto(&game_dir, None, &pack_dir).unwrap();
    assert!(
        !second.rebuilt,
        "second ensure_pack_auto run must hit ORPHEUS_DERIVATIONS_KEY cache"
    );
    let stamp = fs::read_to_string(pack_dir.join(orpheus_assets::cache::STAMP)).unwrap();
    assert!(
        stamp.contains(&format!(
            "code {}\n",
            orpheus_assets::cache::DERIVATIONS_KEY
        )),
        "derived.txt missing ORPHEUS_DERIVATIONS_KEY"
    );

    let install = Install::open_any_locale(&game_dir).unwrap();
    let outputs_list = fs::read_to_string(pack_dir.join(orpheus_assets::OUTPUTS)).unwrap();
    let written_count = outputs_list.lines().count();
    assert_eq!(written_count, 32 + 190 + 77 + 78 + 3 + 2);
    struct PackPath<'a>(&'a std::path::Path);
    impl PackPath<'_> {
        fn path(&self) -> &std::path::Path {
            self.0
        }
    }
    let temp = PackPath(&pack_dir);

    // Exact byte/JSON-value oracle parity across all 26 directly matching files.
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
        enriched::EMOTE_ALIASES,
        enriched::EMOTE_BLEND_TREES,
        enriched::EMOTE_DURATIONS,
        enriched::EMOTE_SCALAR_TRACKS,
        enriched::GREETING_DURATIONS,
        enriched::COMBAT_HURT_VOLUMES,
        enriched::COMBAT_VOICE,
        enriched::MAP_ENVIRONMENT,
        maps::GAME_MAPS,
        maps::COLLISION_KEYS,
        spawners::AI_SPAWNERS,
        queues::GAME_QUEUES,
        movers::GAME_MOVERS,
        codecs::STATESCRIPT_CODECS,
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
    // which DataTool `--skip-keys` skipped when producing legacy oracle packs. If the oracle
    // was built by pure-Rust `orpheus-assets`, it already matches 100% verbatim; otherwise
    // verify the exact 2 bonus maps and 1 bonus OWL skin are present and everything else matches.
    let maps_raw = orpheus_assets::Output {
        path: lists::EXTRACTED_MAPS.into(),
        bytes: fs::read(temp.path().join(lists::EXTRACTED_MAPS)).unwrap(),
    };
    if diff(&maps_raw, &oracle_dir).unwrap() != Difference::Same {
        let mut maps_val: serde_json::Value = serde_json::from_slice(&maps_raw.bytes).unwrap();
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
    }

    let items_raw = orpheus_assets::Output {
        path: lists::EXTRACTED_ITEMS.into(),
        bytes: fs::read(temp.path().join(lists::EXTRACTED_ITEMS)).unwrap(),
    };
    if diff(&items_raw, &oracle_dir).unwrap() != Difference::Same {
        let mut items_val: serde_json::Value = serde_json::from_slice(&items_raw.bytes).unwrap();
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
    }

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

    // Verify clean-room `data/retail_templates.json` matches the oracle verbatim when the oracle
    // was built with static keys, or after stripping the 2 static-key map headers (0EEE, 0F14)
    // and 1 static-key Genji OWL skin (5058) for legacy `--skip-keys` oracles.
    let raw_rt_bytes = fs::read(temp.path().join(lobby_templates::RETAIL_TEMPLATES)).unwrap();
    let mut rt_val: serde_json::Value = serde_json::from_slice(&raw_rt_bytes).unwrap();
    let verbatim_rt = diff(
        &orpheus_assets::Output::json(lobby_templates::RETAIL_TEMPLATES, &rt_val),
        &oracle_dir,
    )
    .unwrap();
    if verbatim_rt != Difference::Same {
        let mut stripped_maps = 0usize;
        let mut stripped_skin = false;
        for row in rt_val["server"].as_array_mut().unwrap() {
            let msg_id = row[1].as_u64().unwrap_or(0);
            if msg_id == 20505 {
                let maps = row[2]["+0xA8"].as_array_mut().unwrap();
                let before = maps.len();
                maps.retain(|v| {
                    !matches!(
                        v.as_u64(),
                        Some(0x0790_0000_0000_0EEE | 0x0790_0000_0000_0F14)
                    )
                });
                stripped_maps = before - maps.len();
            } else if msg_id == 24900 {
                for store in row[2]["+0x98"].as_array_mut().unwrap() {
                    let entries = store["+0x0"].as_array_mut().unwrap();
                    let before = entries.len();
                    entries.retain(|e| e["+0x0"].as_u64() != Some(0x0250_0000_0000_5058));
                    if entries.len() < before {
                        stripped_skin = true;
                    }
                }
            }
        }
        assert_eq!(
            stripped_maps, 2,
            "expected 2 static-key map headers in 20505"
        );
        assert!(stripped_skin, "expected static-key Genji OWL skin in 24900");
        assert_eq!(
            diff(
                &orpheus_assets::Output::json(lobby_templates::RETAIL_TEMPLATES, &rt_val),
                &oracle_dir
            )
            .unwrap(),
            Difference::Same,
            "oracle mismatch for {}",
            lobby_templates::RETAIL_TEMPLATES
        );
    }

    // Verify collision_props_174.json: `_source`, `maps`, `defs`, `modes` match 100%,
    // and every model in `models` has identical `ckey` and `size` (allowing an alternate
    // equivalent unencrypted `09C` bundle slice when the same model exists in multiple bundles,
    // since TACTLib's ConcurrentDictionary picks arbitrarily while orpheus-casc is deterministic).
    let derived_props: serde_json::Value =
        serde_json::from_slice(&fs::read(temp.path().join(maps::COLLISION_PROPS)).unwrap())
            .unwrap();
    let oracle_props: serde_json::Value =
        serde_json::from_slice(&fs::read(oracle_dir.join(maps::COLLISION_PROPS)).unwrap()).unwrap();
    for key in ["_source", "maps", "defs", "modes"] {
        assert_eq!(
            first_difference(&derived_props[key], &oracle_props[key], key),
            None,
            "oracle mismatch in {} for {key}",
            maps::COLLISION_PROPS
        );
    }
    let derived_models = derived_props["models"].as_object().unwrap();
    let oracle_models = oracle_props["models"].as_object().unwrap();
    assert_eq!(derived_models.len(), oracle_models.len());
    for (model_key, oracle_rec) in oracle_models {
        let derived_rec = derived_models
            .get(model_key)
            .unwrap_or_else(|| panic!("missing model {model_key} in collision_props_174.json"));
        assert_eq!(
            derived_rec["ckey"], oracle_rec["ckey"],
            "ckey mismatch for {model_key}"
        );
        assert_eq!(
            derived_rec["size"], oracle_rec["size"],
            "size mismatch for {model_key}"
        );
        if derived_rec != oracle_rec {
            // Verify both bundles yield identical bytes via CASC storage.
            let b = &derived_rec["bundle"];
            let ob = &oracle_rec["bundle"];
            let parse_hex16 = |s: &str| -> [u8; 16] {
                let mut out = [0u8; 16];
                for i in 0..16 {
                    out[i] = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
                }
                out
            };
            let size = derived_rec["size"].as_u64().unwrap() as usize;
            let d_buf = install
                .game()
                .storage()
                .read_ckey(&parse_hex16(b["ckey"].as_str().unwrap()))
                .unwrap();
            let o_buf = install
                .game()
                .storage()
                .read_ckey(&parse_hex16(ob["ckey"].as_str().unwrap()))
                .unwrap();
            let d_off = b["offset"].as_u64().unwrap() as usize;
            let o_off = ob["offset"].as_u64().unwrap() as usize;
            assert_eq!(
                &d_buf[d_off..d_off + size],
                &o_buf[o_off..o_off + size],
                "alternate bundle slice bytes differ for {model_key}"
            );
        }
    }

    // Verify Junkenstein NPC catalog & map world match the oracle structurally
    // (provenance `source_sha256` / `sources` / definition `.source` use CASC asset digests
    // instead of build-cache XML file paths).
    let mut derived_npcs: serde_json::Value =
        serde_json::from_slice(&fs::read(temp.path().join(junkenstein::JUNKENSTEIN_NPCS)).unwrap())
            .unwrap();
    let mut oracle_npcs: serde_json::Value =
        serde_json::from_slice(&fs::read(oracle_dir.join(junkenstein::JUNKENSTEIN_NPCS)).unwrap())
            .unwrap();
    assert!(
        !derived_npcs["source_sha256"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    derived_npcs
        .as_object_mut()
        .unwrap()
        .remove("source_sha256");
    oracle_npcs.as_object_mut().unwrap().remove("source_sha256");
    assert_eq!(
        first_difference(&derived_npcs, &oracle_npcs, ""),
        None,
        "oracle mismatch for {}",
        junkenstein::JUNKENSTEIN_NPCS
    );

    let mut derived_world: serde_json::Value = serde_json::from_slice(
        &fs::read(temp.path().join(junkenstein::JUNKENSTEIN_MAP_WORLD)).unwrap(),
    )
    .unwrap();
    let mut oracle_world: serde_json::Value = serde_json::from_slice(
        &fs::read(oracle_dir.join(junkenstein::JUNKENSTEIN_MAP_WORLD)).unwrap(),
    )
    .unwrap();
    assert_eq!(
        derived_world["sources"]["chunk"]["sha256"], oracle_world["sources"]["chunk"]["sha256"],
        "Junkenstein 000B000006C9.0BC chunk digest mismatch"
    );
    for doc in [&mut derived_world, &mut oracle_world] {
        doc.as_object_mut().unwrap().remove("sources");
        for def in doc["definitions"].as_object_mut().unwrap().values_mut() {
            def.as_object_mut().unwrap().remove("source");
        }
    }
    assert_eq!(
        first_difference(&derived_world, &oracle_world, ""),
        None,
        "oracle mismatch for {}",
        junkenstein::JUNKENSTEIN_MAP_WORLD
    );

    // Verify auxiliary map graph roots, stock model anchors/skeletons, and wheel metadata.
    let map_roots = maps::map_graph_roots(&install).unwrap();
    assert!(!map_roots.is_empty());
    assert!(map_roots.windows(2).all(|w| w[0] < w[1]));

    let model_outputs = model::derive_stock_models(&install).unwrap();
    assert_eq!(model_outputs.len(), 2);
    let anchors_doc: serde_json::Value = serde_json::from_slice(&model_outputs[0].bytes).unwrap();
    let skeletons_doc: serde_json::Value = serde_json::from_slice(&model_outputs[1].bytes).unwrap();
    assert_eq!(anchors_doc["bodies"].as_object().unwrap().len(), 32);
    assert_eq!(skeletons_doc["bodies"].as_object().unwrap().len(), 32);
    for (body, rig) in skeletons_doc["bodies"].as_object().unwrap() {
        assert!(
            !rig["bones"].as_array().unwrap().is_empty(),
            "empty skeleton for {body}"
        );
    }
    let wheel_outputs = enriched::derive_wheel_assets(&install).unwrap();
    assert_eq!(wheel_outputs.len(), 2);
    let cats_doc: serde_json::Value = serde_json::from_slice(&wheel_outputs[0].bytes).unwrap();
    let tex_doc: serde_json::Value = serde_json::from_slice(&wheel_outputs[1].bytes).unwrap();
    assert!(!cats_doc["assets"].as_object().unwrap().is_empty());
    assert!(!tex_doc["assets"].as_object().unwrap().is_empty());

    // Verify all 190 map collision caches (.col + .rays.col) match the oracle via load_cache.
    let mut oracle_cols: Vec<String> = fs::read_dir(oracle_dir.join("collision"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".col"))
        .collect();
    oracle_cols.sort();
    assert_eq!(oracle_cols.len(), 190);
    for name in &oracle_cols {
        let derived_path = temp.path().join("collision").join(name);
        let oracle_path = oracle_dir.join("collision").join(name);
        let derived_cache = orpheus_collision::collision_cache::load_cache(&derived_path)
            .unwrap_or_else(|e| panic!("failed to load derived collision/{name}: {e}"));
        let oracle_cache = orpheus_collision::collision_cache::load_cache(&oracle_path)
            .unwrap_or_else(|e| panic!("failed to load oracle collision/{name}: {e}"));
        assert_eq!(
            derived_cache, oracle_cache,
            "collision cache mismatch for collision/{name}"
        );
    }

    // Verify 0x12 navigation data: 77 tactical volume maps and 78 AI cell maps.
    let nav_count = fs::read_dir(temp.path().join("data/navigation"))
        .unwrap()
        .count();
    let aicell_count = fs::read_dir(temp.path().join("data/aicells"))
        .unwrap()
        .count();
    assert_eq!(nav_count, 77, "expected 77 tactical volume navigation maps");
    assert_eq!(aicell_count, 78, "expected 78 AI cell navigation maps");
    for map_hex in ["005B", "00D4", "0688", "06C9"] {
        assert!(
            temp.path()
                .join(format!("data/navigation/{map_hex}.json.gz"))
                .is_file(),
            "missing navigation/{map_hex}.json.gz"
        );
        assert!(
            temp.path()
                .join(format!("data/aicells/{map_hex}.bin.gz"))
                .is_file(),
            "missing aicells/{map_hex}.bin.gz"
        );
    }

    // Verify game_graphs_174.json.gz matches the oracle:
    // - All 736 graphs, entities, mode_variables, mode_scripts, mode_rulesets,
    //   status/possessable/projectile dependencies, persistent_projectiles,
    //   asset_categories, asset_textures, roots, missing, and junkenstein
    //   pairs/entities/player_target_tags match 100% with zero diffs.
    // - `bodies` matches 100% up to sub-1e-20 f32 sin/cos noise (~9.8e-32) in
    //   `model_hardpoints` reference bone matrices.
    // - `junkenstein.added_graphs` only varies by build-order history (graph 564
    //   is already present in `graphs` from status/possessable closure).
    let read_gz_json = |path: PathBuf| -> serde_json::Value {
        let raw = fs::read(&path).unwrap();
        let mut text = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(raw.as_slice()), &mut text)
            .unwrap();
        serde_json::from_slice(&text).unwrap()
    };
    let derived_graphs = read_gz_json(temp.path().join(graphs::GAME_GRAPHS));
    let oracle_graphs = read_gz_json(oracle_dir.join(graphs::GAME_GRAPHS));
    for key in [
        "version",
        "roots",
        "entities",
        "missing",
        "graphs",
        "mode_variables",
        "mode_scripts",
        "mode_rulesets",
        "status_graph_dependencies",
        "possessable_graph_dependencies",
        "persistent_projectiles",
        "projectile_graph_dependencies",
        "asset_categories",
        "asset_textures",
    ] {
        assert_eq!(
            first_difference(&derived_graphs[key], &oracle_graphs[key], key),
            None,
            "oracle mismatch in game_graphs_174.json.gz for {key}"
        );
    }
    for key in ["pairs", "entities", "player_target_tags"] {
        assert_eq!(
            first_difference(
                &derived_graphs["junkenstein"][key],
                &oracle_graphs["junkenstein"][key],
                key
            ),
            None,
            "oracle mismatch in game_graphs_174.json.gz junkenstein.{key}"
        );
    }
    assert!(
        derived_graphs["junkenstein"]["added_graphs"]
            .as_array()
            .unwrap()
            .len()
            >= 24
    );
    fn assert_json_approx_eq(a: &serde_json::Value, b: &serde_json::Value, at: &str) {
        use serde_json::Value::{Array, Object};
        match (a, b) {
            (Object(a), Object(b)) => {
                assert_eq!(a.len(), b.len(), "key count mismatch at {at}");
                for (k, v) in a {
                    let other = b.get(k).unwrap_or_else(|| panic!("extra key {at}.{k}"));
                    assert_json_approx_eq(v, other, &format!("{at}.{k}"));
                }
            }
            (Array(a), Array(b)) => {
                assert_eq!(a.len(), b.len(), "array len mismatch at {at}");
                for (i, (x, y)) in a.iter().zip(b).enumerate() {
                    assert_json_approx_eq(x, y, &format!("{at}[{i}]"));
                }
            }
            _ => match (a.as_f64(), b.as_f64()) {
                (Some(x), Some(y)) => {
                    assert!(
                        (x - y).abs() <= 1e-20,
                        "float mismatch at {at}: {x} vs {y} (diff={})",
                        (x - y).abs()
                    );
                }
                _ => assert_eq!(a, b, "value mismatch at {at}"),
            },
        }
    }
    assert_json_approx_eq(
        &derived_graphs["bodies"],
        &oracle_graphs["bodies"],
        "bodies",
    );

    // Verify manifest.json covers every written payload with schema orpheus-runtime-copy-v1.
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(temp.path().join(MANIFEST)).unwrap()).unwrap();
    assert_eq!(manifest["schema"], "orpheus-runtime-copy-v1");
    let sha256 = manifest["sha256"].as_object().unwrap();
    assert_eq!(sha256.len(), written_count);
    for key in [
        graphs::GAME_GRAPHS,
        movers::GAME_MOVERS,
        codecs::STATESCRIPT_CODECS,
        "collision/0688.col",
        "collision/0688.rays.col",
        "data/navigation/0688.json.gz",
        "data/aicells/0688.bin.gz",
    ] {
        assert!(
            sha256.contains_key(key),
            "manifest.json missing expected entry {key}"
        );
    }

    // Verify the pure-Rust derived pack passes runtime preflight and StateScript GraphStore loading.
    orpheus_runtime::check_practice_runtime(temp.path())
        .expect("pure-Rust derived pack must pass check_practice_runtime");
    orpheus_statescript::script_graph::GraphStore::load(temp.path().join(graphs::GAME_GRAPHS))
        .expect("pure-Rust derived game_graphs_174.json.gz must load in GraphStore");
}

/// Live receiver acceptance on retail 104319: the Baptiste Amplification
/// Matrix entity definition must extract through the bounded reader with
/// the donor-documented control values (receiver resource `000000000051.098`,
/// default flags 0, the `010B` query override, four model triangles).
#[ignore = "requires ORPHEUS_GAME_DIR"]
#[test]
fn raycast_receiver_extraction_matches_donor_control_on_live_104319() {
    let game_dir = env_path("ORPHEUS_GAME_DIR");
    // A persistent pack cache avoids rederiving the full pack on every run;
    // fall back to a throwaway temp dir when the variable is unset.
    let owned_pack;
    let pack_dir = match std::env::var("ORPHEUS_LIVE_PACK_DIR") {
        Ok(path) => std::path::PathBuf::from(path),
        Err(_) => {
            owned_pack = tempfile::tempdir().unwrap();
            owned_pack.path().join("runtime-104319")
        }
    };
    orpheus_assets::cache::ensure_pack_auto(&game_dir, None, &pack_dir).unwrap();

    let graphs_path = pack_dir.join(orpheus_assets::graphs::GAME_GRAPHS);
    let raw = fs::read(&graphs_path).unwrap();
    let mut decoder = flate2::read::GzDecoder::new(&raw[..]);
    let mut json_bytes = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut json_bytes).unwrap();
    let bundle: serde_json::Value = serde_json::from_slice(&json_bytes).unwrap();

    let metadata = bundle
        .get("raycast_receiver_metadata")
        .expect("derived bundle must publish raycast_receiver_metadata");
    let imported = metadata["imported"].as_array().unwrap();
    assert!(
        !imported.is_empty(),
        "retail 104319 must import at least one raycast receiver"
    );

    const MATRIX: &str = "0x0400000000002B50";
    let mut found = None;
    for table in ["bodies", "entities", "persistent_projectiles"] {
        if let Some(record) = bundle[table][MATRIX]["raycast_receiver"].as_object() {
            found = Some((table, record));
            break;
        }
    }
    let (table, record) =
        found.expect("the Baptiste Matrix definition must carry a raycast receiver record");
    assert_eq!(
        record["resource"].as_str().unwrap(),
        "000000000051.098",
        "receiver policy resource for {MATRIX} ({table})"
    );
    assert_eq!(record["default_flags"].as_u64(), Some(0));
    let triangles = record["triangles"].as_array().unwrap();
    assert_eq!(
        triangles.len(),
        4,
        "donor control extracts four model triangles for {MATRIX} ({table})"
    );
    let queries: Vec<&str> = record["overrides"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| o["queries"].as_array())
        .flatten()
        .filter_map(|q| q.as_str())
        .collect();
    assert!(
        queries.contains(&"00000000010B.097"),
        "the {MATRIX} receiver must register the 010B query override: {queries:?}"
    );
    assert!(
        !record["model_sha256"].as_str().unwrap_or("").is_empty(),
        "the {MATRIX} receiver must pin its model digest"
    );
    for triangle in triangles {
        assert_eq!(
            triangle.as_array().map(Vec::as_slice).unwrap_or(&[]).len(),
            3
        );
        for point in triangle.as_array().unwrap() {
            for axis in point.as_array().unwrap() {
                assert!(axis.as_f64().unwrap().is_finite());
            }
        }
    }
}
