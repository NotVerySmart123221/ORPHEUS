use super::*;
use serde_json::json;

fn fixture() -> Value {
    let node = |pos, rid, client_only, fields: Value| {
        json!({
            "pos": pos, "uid": 0, "rid": rid, "remote": 0, "state": null,
            "class": "Node", "client_only": client_only, "server_only": 0, "fields": fields
        })
    };
    let body = json!({
        "hero": null, "name": "Fixture", "manager": null, "weapons": [null, 42],
        "graphs": [{"graph": 42, "m_1EB5A024": null, "m_75408640": 0}]
    });
    json!({
        "version": 1,
        "graphs": [{
            "index": 42,
            "header": {"m_nodesBitCount": 4, "m_statesBitCount": 3,
                "m_remoteSyncNodesBitCount": 3, "m_syncVarsBitCount": 3},
            "fields": {"ref": "0x058000000000001A", "ignored": "0x058000000000001b"},
            "items": 5, "containers": {"3": "Opaque"}, "unknown_nodes": [8],
            "nodes": [
                node(0, 3, false, json!({
                    "m_2BBEEAB8": true,
                    "entries": [{"trigger": {"$": "Plug", "links": [[2, "input"], [null, "unknown"]]} }],
                    "related": ["0x058000000000002B", "0x040000000000002A"]
                })),
                node(1, 5, true, json!({"m_2BBEEAB8": true})),
                node(2, 6, false, json!({"m_ADEB6E05": true}))
            ],
            "states": [0, 1, null, 0],
            "entries": [0, 3, 2, null],
            "remote": [2, null, 1, 0],
            "sync_vars": [[null, 0, 0], [12, 1, 0], [3, 0, 1], [42, 0, 0]]
        }],
        "bodies": {"0x0400000000000001": body.clone()},
        "entities": {"0x0400000000000002": body},
        "mode_variables": {"0x0230000000000018": {
            "1": false, "2": 3, "3": "0x0D8000000000195F"
        }},
        "missing": [43]
    })
}

#[test]
fn owner_only_instance_variables_validate_identity_and_synchronization_scope() {
    let fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../fixtures/behavior/script-owner-instance-visibility-v1.json"
    )))
    .unwrap();
    let source = &fixture["input"]["bundle"];
    let load = |bundle: &Value| GraphStore::from_json(&serde_json::to_vec(bundle).unwrap());
    let graphs = load(source).unwrap();
    assert_eq!(
        graphs.graph(121).unwrap().owner_only_instance_vars(),
        [871, 872]
    );
    assert_eq!(graphs.graph(122).unwrap().owner_only_instance_vars(), [871]);
    for invalid_ids in [
        json!(null),
        json!(true),
        json!({}),
        json!(0),
        json!([0]),
        json!([871, 871]),
        json!([-1]),
        json!([true]),
        json!([1.5]),
        json!(["871"]),
        json!([4294967296_u64]),
    ] {
        let mut bundle = source.clone();
        bundle["graphs"][0]["owner_only_instance_vars"] = invalid_ids;
        assert!(load(&bundle).is_err());
    }
    for invalid_sync in [
        json!([[871, 1, 0]]),
        json!([[871, 2, 0]]),
        json!([[871, 0, 0], [871, 0, 1]]),
        json!([[871, 0, 0], [871, 1, 0]]),
    ] {
        let mut bundle = source.clone();
        bundle["graphs"][0]["sync_vars"] = invalid_sync;
        assert!(load(&bundle).is_err());
    }
    let mut legacy = source.clone();
    legacy["graphs"][0]
        .as_object_mut()
        .unwrap()
        .remove("owner_only_instance_vars");
    assert!(
        load(&legacy)
            .unwrap()
            .graph(121)
            .unwrap()
            .owner_only_instance_vars()
            .is_empty()
    );
    let mut extras = source.clone();
    extras["graphs"][0]["owner_only_instance_vars"] = json!([u32::MAX]);
    assert_eq!(
        load(&extras)
            .unwrap()
            .graph(121)
            .unwrap()
            .owner_only_instance_vars(),
        [u32::MAX]
    );
}

#[test]
fn directed_numeric_server_senders_require_a_terminal_single_body_route() {
    const PARAMETER: u64 = 0x0a40_0000_0000_0563;
    let variable =
        |id, scope| json!({"$":"STUConfigVarDynamic", "m_identifier":id, "m_60DB8F99":scope});
    let raw = json!({
        "pos":0, "uid":0, "rid":0, "remote":-1, "state":null,
        "class":"STUStatescriptActionSendGameMessage", "client_only":false, "server_only":true,
        "fields":{
            "m_ADEB6E05":1,
            "m_gameMessage":{"$":"STUConfigVarGameMessage","m_gameMessage":"0x0240000000000564"},
            "m_targets":variable(91, 1),
            "m_params":[{
                "$":"STU_814D595E", "m_B5051BCE":format!("0x{PARAMETER:016X}"), "m_value":variable(92, 0)
            }],
            "m_outPlug":{"$":"STUStatescriptOutputPlug","links":[]}
        }
    });
    let route = |record: &Value| {
        let node: Node = serde_json::from_value(record.clone()).unwrap();
        directed_numeric_shape(&node, PARAMETER)
    };
    assert!(matches!(
        route(&raw),
        Some(DirectedNumericRoute::Sender(0x563))
    ));

    let mut possession = raw.clone();
    possession["fields"]["m_targets"] = json!({
        "$":"STU_0AC15F78", "m_EE729DCB":0,
        "m_entity":{"$":"STU_B5A0CAF0", "m_EE729DCB":0}
    });
    assert!(matches!(
        route(&possession),
        Some(DirectedNumericRoute::Sender(0x563))
    ));
    possession["fields"]["m_targets"]["m_entity"] = variable(91, 1);
    assert!(route(&possession).is_none());

    for (key, replacement) in [
        ("m_targets", variable(91, 0)),
        ("m_targets", variable(0, 1)),
        (
            "m_outPlug",
            json!({"$":"STUStatescriptOutputPlug","links":[[0,"m_inPlug"]]}),
        ),
        (
            "m_params",
            json!([{"$":"STU_814D595E","m_B5051BCE":format!("0x{PARAMETER:016X}"),"m_value":variable(92, 1)}]),
        ),
    ] {
        let mut invalid = raw.clone();
        invalid["fields"][key] = replacement;
        assert!(route(&invalid).is_none(), "{key} accepted");
    }

    let mut networked = raw;
    networked["server_only"] = json!(false);
    assert!(route(&networked).is_none());
    networked["fields"]["m_targets"] = variable(91, 0);
    assert!(matches!(
        route(&networked),
        Some(DirectedNumericRoute::Sender(0x563))
    ));
}

#[test]
fn runtime_state_metadata_checks_node_identity_and_preserves_wire_scope() {
    let mut data = fixture();
    let graph = &mut data["graphs"][0];
    graph["nodes"][0]["state"] = json!(0);
    graph["nodes"][1]["state"] = json!(1);
    graph["nodes"][1]["client_only"] = json!(false);
    let load = |value: &Value| GraphStore::from_json(&serde_json::to_vec(value).unwrap());
    let baseline = load(&data).unwrap();
    let baseline = baseline.graph(42).unwrap();

    let row = json!({"graph": 42, "state": 1, "rid": 5, "class": "Node"});
    data["runtime_state_metadata"] = json!({
        "plain_classes": ["Node"],
        "client_states": [row.clone()],
    });
    let store = load(&data).unwrap();
    let graph = store.graph(42).unwrap();
    assert!(graph.node(0).unwrap().declares_runtime_plain_state());
    let client = graph.node(1).unwrap();
    assert!(!client.declares_runtime_plain_state() && !client.runs_on_server());
    assert!(client.is_networked() && !client.client_only && !client.server_only);
    assert_eq!(client.class, "Node");
    assert!(!graph.node(2).unwrap().declares_runtime_plain_state());
    assert_eq!(graph.owner_positions(), baseline.owner_positions());
    assert_eq!(graph.remote_positions(), baseline.remote_positions());

    for (field, value) in [
        ("rid", json!(3)),
        ("class", json!("OtherState")),
        ("state", json!(2)),
        ("graph", json!(43)),
        ("unexpected", json!(true)),
    ] {
        let mut invalid = data.clone();
        invalid["runtime_state_metadata"]["client_states"][0][field] = value;
        assert_eq!(
            load(&invalid).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    for (field, value) in [
        ("client_states", json!([row.clone(), row.clone()])),
        ("plain_classes", json!(["Node", "Node"])),
        ("plain_classes", json!(["authored.state"])),
        ("plain_classes", json!(["N".repeat(129)])),
    ] {
        let mut invalid = data.clone();
        invalid["runtime_state_metadata"][field] = value;
        assert_eq!(
            load(&invalid).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    for (field, value) in [
        ("server_only", json!(true)),
        ("state_behavior", json!("plain")),
        ("fields", json!({})),
    ] {
        let mut invalid = data.clone();
        invalid["graphs"][0]["nodes"][1][field] = value;
        assert_eq!(
            load(&invalid).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[test]
fn body_contact_set_extracts_authored_index_or_returns_none() {
    let mut data = fixture();
    data["bodies"]["0x0400000000000001"] = json!({
        "hero": null, "name": "Human", "manager": null, "weapons": [],
        "graphs": [{
            "graph": 42,
            "m_1EB5A024": [{
                "$": "STUStatescriptSchemaEntry",
                "m_0D09D2D9": "0x0D800000000002A3",
                "m_value": {"$": "STUConfigVarContactSet", "m_contactSet": "0x01200000000005EE"}
            }],
            "m_75408640": 0
        }]
    });
    data["bodies"]["0x0400000000000002"] = json!({
        "hero": null, "name": "Omnic", "manager": null, "weapons": [],
        "graphs": [{
            "graph": 42,
            "m_1EB5A024": [{
                "$": "STUStatescriptSchemaEntry",
                "m_0D09D2D9": "0x0D800000000002A3",
                "m_value": {"$": "STUConfigVarContactSet", "m_contactSet": "0x01200000000000D5"}
            }],
            "m_75408640": 0
        }]
    });
    let catalog = GraphStore::from_json(data.to_string().as_bytes()).unwrap();
    assert_eq!(
        catalog.body_contact_set(0x0400_0000_0000_0001),
        Some(0x05ee)
    );
    assert_eq!(
        catalog.body_contact_set(0x0400_0000_0000_0002),
        Some(0x00d5)
    );
    assert_eq!(catalog.body_contact_set(0x0400_0000_0000_0099), None);
}

#[test]
fn body_server_graphs_preserve_public_roots_and_bind_variables_in_order() {
    use crate::{
        script_init::{Root, body_roots, player_roots},
        script_wire::Value as ScriptValue,
    };

    const BODY: &str = "0x0400000000000001";
    let mut data = fixture();
    let body = &mut data["bodies"][BODY];
    body["manager"] = json!(42);
    body["graphs"].as_array_mut().unwrap().extend([
        json!({"graph":null,"m_75408640":0}),
        json!({"graph":42,"m_75408640":0}),
    ]);
    body["server_graphs"] = json!([
        {"graph":42,"m_75408640":0,"m_1EB5A024":[{"m_0D09D2D9":"0x0000000000000017","m_value":11}]},
        {"graph":42,"m_75408640":0,"m_1EB5A024":[{"m_0D09D2D9":"0x0000000000000017","m_value":12}]}
    ]);
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let store = load(&data).unwrap();
    let body = &store.bodies()[&0x0400_0000_0000_0001];
    let ids = |roots: &[Root]| roots.iter().map(|root| root.id).collect::<Vec<_>>();
    let body = body_roots(body).unwrap();
    assert_eq!(ids(&body), [1, 3, 0, 0]);
    let player = player_roots(&store.bodies()[&0x0400_0000_0000_0001], &store).unwrap();
    assert_eq!(ids(&player), [1, 3, 4, 5, 0, 0]);
    assert_eq!(player[3].variables[&28], ScriptValue::Integer(1));
    for roots in [&body, &player] {
        let seeded = roots
            .iter()
            .filter(|root| root.is_server_only())
            .map(|root| &root.variables[&23])
            .collect::<Vec<_>>();
        assert_eq!(
            seeded,
            [&ScriptValue::Integer(11), &ScriptValue::Integer(12)]
        );
    }
    for invalid in [Value::Null, json!(43)] {
        data["bodies"][BODY]["server_graphs"][0]["graph"] = invalid;
        assert_eq!(load(&data).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}

#[test]
fn authored_charge_route_requires_a_single_private_player_health_event_root() {
    const BODY: &str = "0x040000000000B013";
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/script-authored-charge-route-v1.json"
    ))
    .unwrap();
    assert_eq!(fixture["schema_version"], 1);
    assert_eq!(
        fixture["case_id"],
        "script-authored-charge-route.synthetic.v1"
    );
    let bundle = &fixture["input"]["bundle"];
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let graphs = load(bundle).unwrap();
    assert_eq!(
        graphs.bodies()[&0x0400_0000_0000_b013].authored_charge_graph,
        Some(612)
    );
    assert_eq!(
        graphs.bodies()[&0x0400_0000_0000_b014].authored_charge_graph,
        None
    );

    let root = bundle["bodies"][BODY]["server_graphs"][0].clone();
    for (field, value) in [
        ("authored_charge_graph", json!(612)),
        ("authored_charge_graph", json!("0x0400000000000264")),
        ("authored_charge_graph", json!("0x0580000100000264")),
        ("authored_charge_graph", json!("0x0580000000000265")),
        ("hero", Value::Null),
        ("server_graphs", json!([])),
        ("server_graphs", json!([root.clone(), root.clone()])),
        ("graphs", json!([root])),
        ("manager", json!(612)),
        ("weapons", json!([612])),
    ] {
        let mut data = bundle.clone();
        data["bodies"][BODY][field] = value;
        assert_eq!(
            load(&data).unwrap_err().kind(),
            io::ErrorKind::InvalidData,
            "{field}"
        );
    }

    let mut data = bundle.clone();
    let entry = data["graphs"][0]["nodes"][0].as_object_mut().unwrap();
    entry.remove("host_event_entry");
    entry.insert("class".into(), json!("STUStatescriptEntry"));
    assert!(
        load(&data)
            .unwrap_err()
            .to_string()
            .contains("requires a server health_applied entry")
    );

    let mut data = bundle.clone();
    data["graphs"][0]["nodes"][0]["server_only"] = json!(false);
    assert_eq!(load(&data).unwrap_err().kind(), io::ErrorKind::InvalidData);

    let mut data = bundle.clone();
    data["entities"] = json!({BODY: bundle["bodies"][BODY]});
    assert!(
        load(&data)
            .unwrap_err()
            .to_string()
            .contains("cannot declare a player authored charge graph")
    );
    let mut data = bundle.clone();
    data["junkenstein"] = json!({"entities": {BODY: bundle["bodies"][BODY]}});
    assert!(
        load(&data)
            .unwrap_err()
            .to_string()
            .contains("cannot declare a player authored charge graph")
    );
}

#[test]
fn invalid_or_duplicate_mode_rulesets_fail_loading() {
    let mut data = fixture();
    let mode = "0x00000000000000AA";
    let body = "0x00000000000000BA";
    let valid = json!({"mode": mode, "rules": [{"id": 7, "value": false}]});
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    assert_eq!(load(&data).unwrap().mode_ruleset_value(0xaa, 0xba, 7), None);
    for invalid_table in [
        json!([valid.clone(), valid.clone()]),
        json!([{"mode": "0x0000000000000000", "rules": []}]),
        json!([{"mode": "0x00000000000000aa", "rules": []}]),
        json!([{"mode": mode, "rules": [{"id": 7, "body": null, "value": 12}]}]),
        json!([{"mode": mode, "rules": [{"id": 7, "body": "BA", "value": 12}]}]),
        json!([{"mode": mode, "rules": [{"id": 7, "body": "0x0000000000000000", "value": 12}]}]),
        json!([{"mode": mode, "rules": [{"id": 7, "value": [1]}]}]),
        json!([{"mode": mode, "rules": [{"id": 7, "value": "0x0000000000000000"}]}]),
        json!([{"mode": mode, "rules": [{"id": 7, "value": "bad"}]}]),
        json!([{"mode": mode, "rules": [{"id": 7, "value": u64::MAX}]}]),
        json!([{"mode": mode, "rules": [{"id": 7}]}]),
        json!([{"mode": mode, "rules": [{"id": 7, "value": 1, "boddy": body}]}]),
        json!([{"mode": mode, "rules": [{"id": 7, "value": 1}, {"id": 7, "value": 2}]}]),
        json!([{"mode": mode, "rules": [
            {"id": 7, "body": body, "value": 1}, {"id": 7, "body": body, "value": 2}
        ]}]),
    ] {
        data["mode_rulesets"] = invalid_table;
        assert_eq!(
            load(&data).unwrap_err().kind(),
            io::ErrorKind::InvalidData,
            "{}",
            data["mode_rulesets"]
        );
    }
}

#[test]
fn mode_engine_settings_keep_types_and_table_availability() {
    use crate::script_wire::Value as ScriptValue;

    let contract: Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/script-mode-rulesets-v1.json"
    ))
    .unwrap();
    let bundle = serde_json::to_vec(&contract["input"]["bundle"]).unwrap();
    let graphs = GraphStore::from_json(&bundle).unwrap();
    for (key, value) in [
        (101, ScriptValue::Bool(false)),
        (102, ScriptValue::Integer(-9007199254740993)),
        (103, ScriptValue::Float(1.0)),
        (104, ScriptValue::Null),
        (u32::MAX, ScriptValue::Integer(0)),
    ] {
        assert_eq!(
            graphs.mode_engine_setting(0xa1, key),
            Some(EngineSetting::Present(value))
        );
    }
    assert_eq!(
        graphs.mode_engine_setting(0xa1, 105),
        Some(EngineSetting::Missing)
    );
    assert_eq!(graphs.mode_engine_setting(0xa2, 102), None);
    assert_eq!(
        graphs.mode_engine_setting(0xa3, 101),
        Some(EngineSetting::Missing)
    );
    assert_eq!(
        graphs.mode_engine_setting(0xa4, 101),
        Some(EngineSetting::Present(ScriptValue::Bool(true)))
    );
    assert_eq!(graphs.mode_engine_setting(0xa5, 101), None);
    assert_eq!(
        graphs.mode_ruleset_value(0xa1, 0xb2, 101),
        Some(ScriptValue::Bool(true))
    );
    assert_eq!(graphs.mode_ruleset_value(0xa4, 0xb2, 101), None);
}

#[test]
fn invalid_or_duplicate_mode_engine_settings_fail_loading() {
    let mut data = fixture();
    let mode = "0x00000000000000AA";
    for table in [
        json!(null),
        json!({"id": 7, "value": true}),
        json!([{"id": 7, "value": true, "body": "0x00000000000000BA"}]),
        json!([{"id": -1, "value": true}]),
        json!([{"id": u64::from(u32::MAX) + 1, "value": true}]),
        json!([{"id": 7.0, "value": true}]),
        json!([{"id": 7, "value": [true]}]),
        json!([{"id": 7, "value": u64::MAX}]),
        json!([{"id": 7}]),
        json!([{"id": 7, "value": true}, {"id": 7, "value": null}]),
    ] {
        data["mode_rulesets"] = json!([{"mode": mode, "engine_settings": table}]);
        let result = GraphStore::from_json(&serde_json::to_vec(&data).unwrap());
        assert_eq!(
            result.unwrap_err().kind(),
            io::ErrorKind::InvalidData,
            "{}",
            data["mode_rulesets"]
        );
    }
}

#[test]
fn rule_integer_tokens_do_not_round_into_floats() {
    let mut data = fixture();
    data["mode_rulesets"] = json!([
        {"mode": "0x00000000000000AA", "rules": [{"id": 7, "value": "replace-numeric-token"}]}
    ]);
    let data = serde_json::to_string(&data).unwrap();
    for token in ["-9223372036854775809", "18446744073709551616", "1e309"] {
        let invalid = data.replace("\"replace-numeric-token\"", token);
        let result = GraphStore::from_json(invalid.as_bytes());
        assert_eq!(
            result.unwrap_err().kind(),
            io::ErrorKind::InvalidData,
            "{token}"
        );
    }
    let key = "\"replace-numeric-token\"";
    let integer =
        GraphStore::from_json(data.replace(key, "-9223372036854775808").as_bytes()).unwrap();
    let float = GraphStore::from_json(data.replace(key, "7e0").as_bytes()).unwrap();
    assert_eq!(
        integer.mode_ruleset_value(0xaa, 0, 7),
        Some(crate::script_wire::Value::Integer(i64::MIN))
    );
    assert_eq!(
        float.mode_ruleset_value(0xaa, 0, 7),
        Some(crate::script_wire::Value::Float(7.0))
    );
}

#[test]
fn body_target_tags_distinguish_unknown_empty_and_invalid_data() {
    let mut data = fixture();
    let body = "0x0400000000000001";
    let entity = "0x0400000000000002";
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());

    assert!(
        load(&data).unwrap().bodies()[&0x0400_0000_0000_0001]
            .target_tags
            .is_none()
    );
    data["bodies"][body]["target_tags"] = json!([]);
    data["entities"][entity]["target_tags"] = json!([
        "0x0D60000000000159",
        "0x0D60000000000109",
        "0x0D60000000000159"
    ]);
    let parsed = load(&data).unwrap();
    assert_eq!(
        parsed.bodies()[&0x0400_0000_0000_0001].target_tags,
        Some(BTreeSet::new())
    );
    assert_eq!(
        parsed
            .entity_body(0x0400_0000_0000_0002)
            .unwrap()
            .target_tags,
        Some(BTreeSet::from([
            0x0d60_0000_0000_0109,
            0x0d60_0000_0000_0159
        ]))
    );
    data["bodies"][body]["target_tags"] = json!(["0x0400000000000109"]);
    assert_eq!(load(&data).unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn body_model_hardpoints_keep_exact_skin_membership_and_validate_catalog() {
    const BODY: u64 = 0x0400_0000_0000_0001;
    const SKIN: u64 = 0x0a60_0000_0000_002a;
    const HARDPOINT: u64 = 0x0dc0_0000_0000_0042;
    let mut data = fixture();
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let body = format!("0x{BODY:016X}");
    assert!(
        load(&data).unwrap().bodies()[&BODY]
            .model_hardpoints(0)
            .is_none()
    );

    data["bodies"][&body]["model_hardpoints"] = json!([
        {"skin": "0x0000000000000000", "hardpoints": []},
        {"skin": "0x0A6000000000002A", "hardpoints": ["0x0DC0000000000042"],
         "reference_positions":{"0x0DC0000000000042":[0.4, 0.75, -0.2]}},
    ]);
    let parsed = load(&data).unwrap();
    let definition = &parsed.bodies()[&BODY];
    assert!(definition.model_hardpoints(0).unwrap().is_empty());
    assert_eq!(
        *definition.model_hardpoints(SKIN).unwrap(),
        BTreeSet::from([HARDPOINT])
    );
    assert!(definition.model_hardpoints(SKIN + 1).is_none());
    assert!(
        !definition
            .model_geometry(0)
            .unwrap()
            .has_reference_positions()
    );
    assert_eq!(
        definition
            .model_geometry(SKIN)
            .unwrap()
            .reference_position(HARDPOINT),
        Some([0.4, 0.75, -0.2])
    );

    for invalid in [
        json!([
            {"skin": "0x0000000000000000", "hardpoints": []},
            {"skin": "0x0000000000000000", "hardpoints": ["0x0DC0000000000042"]},
        ]),
        json!([{"skin": "0x0A6000000000002A", "hardpoints": ["0x0400000000000042"]}]),
        json!([{"skin": "0x0A6000000000002A", "hardpoints": ["0x0DC0000000000000"]}]),
        json!([{"skin": "0xINVALID", "hardpoints": []}]),
        json!([{"skin":"0x0000000000000000","hardpoints":[],
                    "reference_positions":{"0x0DC0000000000042":[1,2,3]}}]),
    ] {
        data["bodies"][&body]["model_hardpoints"] = invalid;
        assert_eq!(load(&data).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}

#[test]
fn bone_reference_point_respects_model_skin_resource_type_and_matrix_convention() {
    let contract: Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/owner-model-hardpoints-v1.json"
    ))
    .unwrap();
    let input = &contract["input"];
    let mut data = fixture();
    let body_key = "0x0400000000000001";
    let body = asset_guid(&json!(body_key)).unwrap();
    let bone = asset_guid(&input["bone"]).unwrap();
    let local = serde_json::from_value(input["bone_local_point"].clone()).unwrap();
    let expected =
        serde_json::from_value(contract["expected"]["bone_reference_point"].clone()).unwrap();
    let load = |d: &Value| GraphStore::from_json(&serde_json::to_vec(d).unwrap());
    assert_eq!(
        load(&data)
            .unwrap()
            .bone_reference_point(body, 0, bone, local),
        None
    );
    data["bodies"][body_key]["model_hardpoints"] = input["model_hardpoints"].clone();
    let graphs = load(&data).unwrap();
    assert_eq!(
        graphs.bone_reference_point(body, 0, bone, local),
        Some(expected)
    );
    assert_eq!(
        graphs.bone_reference_point(body, 0, bone | (1 << 32), local),
        Some(expected)
    );
    assert_eq!(graphs.bone_reference_point(body, 1, bone, local), None);
    let old_skin = asset_guid(&input["model_hardpoints"][1]["skin"]).unwrap();
    assert_eq!(
        graphs.bone_reference_point(body, old_skin, bone, local),
        None
    );
    assert_eq!(graphs.bone_reference_point(body, 0, bone + 1, local), None);
    assert_eq!(
        graphs.bone_reference_point(body, 0, 0xdc0_0000_0000_00ab, local),
        None
    );
    assert_eq!(
        graphs.bone_reference_point(body, 0, bone, [f64::NAN; 3]),
        None
    );
    let row = &input["model_hardpoints"][0]["reference_bones"][0];
    for malformed in [json!([row, row]), json!([[3, [1.0, 2.0]]]), {
        let mut projective = row.clone();
        projective[1][3] = json!(1);
        json!([projective])
    }] {
        data["bodies"][body_key]["model_hardpoints"][0]["reference_bones"] = malformed;
        assert!(load(&data).is_err());
    }
}

#[test]
fn enemy_pairs_keep_encounter_definitions_separate_and_validate_associations() {
    let hero = "0x02E0000000000175";
    let body = "0x040000000000000a";
    let controller = "0x040000000000000b";
    let mut data = fixture();
    let mut actor = data["bodies"]["0x0400000000000001"].clone();
    actor["hero"] = json!(hero);
    actor["ai_association"] = json!(0x0400_0000_0000_000bu64);
    actor["target_tags"] = json!([0x0d60_0000_0000_0109u64, "0x0D60000000000109"]);
    let control = data["entities"]["0x0400000000000002"].clone();
    data["junkenstein"] = json!({
        "pairs":{hero:{"body":body,"controller":controller}},
        "entities":{body:actor,controller:control}
    });
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let parsed = load(&data).unwrap();
    assert_eq!(
        parsed.enemy_pair(0x02e0_0000_0000_0175),
        Some(EnemyPair {
            body: 0x0400_0000_0000_000a,
            controller: 0x0400_0000_0000_000b,
        })
    );
    assert!(parsed.entity_body(0x0400_0000_0000_000a).is_none());
    assert_eq!(
        parsed
            .enemy_body(0x0400_0000_0000_000a)
            .unwrap()
            .target_tags,
        Some(BTreeSet::from([0x0d60_0000_0000_0109]))
    );
    for (field, value) in [
        ("ai_association", json!(0x0400_0000_0000_000cu64)),
        ("hero", json!("0x02E0000000000176")),
        ("target_tags", json!([0x0400_0000_0000_0109u64])),
    ] {
        let mut bad = data.clone();
        bad["junkenstein"]["entities"][body][field] = value;
        assert!(load(&bad).is_err());
    }
    let mut missing = data.clone();
    missing["junkenstein"]["entities"]
        .as_object_mut()
        .unwrap()
        .remove(controller);
    assert!(load(&missing).is_err());
    let mut duplicated = data.clone();
    duplicated["junkenstein"]["entities"]["0x040000000000000A"] =
        duplicated["junkenstein"]["entities"][body].clone();
    assert!(load(&duplicated).is_err());
    // Playable boss definitions use the explicit encounter pair instead of an AI association.
    data["junkenstein"]["entities"][body]["ai_association"] = Value::Null;
    assert!(load(&data).is_ok());
}

#[test]
fn duplicate_graph_identities_are_rejected() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());

    let mut duplicate_position = fixture();
    duplicate_position["graphs"][0]["nodes"][2]["pos"] = json!(0);
    let error = load(&duplicate_position).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("node position 0"));

    let mut duplicate_graph = fixture();
    let duplicate = duplicate_graph["graphs"][0].clone();
    duplicate_graph["graphs"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    let error = load(&duplicate_graph).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("graph 42"));
}

#[test]
fn authored_class_catalog_rejects_ambiguous_declarations() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let mut data = fixture();
    assert_eq!(
        load(&data).unwrap().graph(42).unwrap().owner_positions(),
        [0, 0]
    );

    for (declarations, message) in [
        (
            json!([{"class":"authored.latch","behavior":"plain_state"},
                       {"class":"authored.latch","behavior":"client_only"}]),
            "duplicate authored class",
        ),
        (
            json!([{"class":"STUStatescriptState","behavior":"client_only"}]),
            "must use an authored.",
        ),
        (
            json!([{"class":"authored.","behavior":"client_only"}]),
            "must use an authored.",
        ),
        (
            json!([{"class":"authored.latch","behavior":"unknown"}]),
            "unknown variant",
        ),
        (
            json!([{"class":"authored.latch","behavior":"plain_state","typo":true}]),
            "unknown field",
        ),
    ] {
        data["authored_classes"] = declarations;
        let error = load(&data).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains(message), "{error}");
    }
}

#[test]
fn authored_class_catalog_reuses_node_validation() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let mut data = fixture();
    data["authored_classes"] = json!([
        {"class":"authored.latch","behavior":"plain_state"},
        {"class":"authored.overlay","behavior":"client_only"},
        {"class":"authored.forward","behavior":"forward_action"}
    ]);
    let nodes = &mut data["graphs"][0]["nodes"];
    nodes[0]["class"] = json!("authored.latch");
    nodes[0]["state"] = json!(0);
    nodes[0]["state_behavior"] = json!("plain");
    nodes[0]["server_only"] = json!(true);
    nodes[1]["class"] = json!("authored.overlay");
    nodes[2]["class"] = json!("authored.forward");
    nodes[2]["fields"]["m_outPlug"] = json!({"$":"Plug","links":[]});
    let error = load(&data).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("occupy its state slot exactly once")
    );
    data["graphs"][0]["states"][3] = Value::Null;

    let store = load(&data).unwrap();
    let graph = store.graph(42).unwrap();
    assert!(graph.owner_positions().is_empty());
    assert!(graph.remote_positions().is_empty());
    assert!(graph.node(1).unwrap().client_only);

    for (position, field, value, message) in [
        (0, "client_only", json!(true), "graph 42 at node 0"),
        (0, "action_behavior", json!("forward"), "graph 42 at node 0"),
        (0, "state", json!(1), "occupy its state slot"),
        (1, "server_only", json!(true), "graph 42 at node 1"),
        (1, "state_behavior", json!("plain"), "graph 42 at node 1"),
        (2, "fields", json!({}), "output plug"),
    ] {
        let mut malformed = data.clone();
        malformed["graphs"][0]["nodes"][position][field] = value;
        let error = load(&malformed).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains(message), "{error}");
    }

    data["graphs"][0]["states"][2] = json!(2);
    let error = load(&data).unwrap_err();
    assert!(error.to_string().contains("no state slot"), "{error}");
}

#[test]
fn local_message_action_rejects_invalid_routes_and_parameter_slots() {
    let mut data = fixture();
    let node = &mut data["graphs"][0]["nodes"][2];
    node["server_only"] = json!(true);
    node["action_behavior"] = json!("local_message");
    node["fields"] = json!({
        "m_gameMessage": {"m_gameMessage":"0xF100000000000001"},
        "m_params": [{"m_B5051BCE":"0xF200000000000007", "m_value":12}],
        "m_outPlug": {"$":"Plug", "links":[]}
    });
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let valid = load(&data).unwrap();
    assert_eq!(
        valid.graph(42).unwrap().node(2).unwrap().game_message_id(),
        Some(0xf100_0000_0000_0001)
    );
    for (field, invalid_value) in [
        (
            "m_gameMessage",
            json!({"m_gameMessage":"0x0000000000000000"}),
        ),
        ("m_gameMessage", json!({})),
        ("m_target", json!(12)),
        ("m_targets", json!([])),
        ("m_params", json!(false)),
        ("m_params", json!([{"m_B5051BCE":"0xF200000000000007"}])),
        (
            "m_params",
            json!([{"m_B5051BCE":"0xF200000000000000","m_value":12}]),
        ),
        (
            "m_params",
            json!([
                {"m_B5051BCE":"0xF100000000000007","m_value":12},
                {"m_B5051BCE":"0xF200000000000007","m_value":13}
            ]),
        ),
    ] {
        let mut malformed = data.clone();
        malformed["graphs"][0]["nodes"][2]["fields"][field] = invalid_value;
        let error = load(&malformed).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error
                .to_string()
                .contains("local message action in graph 42 at node 2")
        );
    }
    data["graphs"][0]["nodes"][2]["client_only"] = json!(true);
    assert!(
        load(&data)
            .unwrap_err()
            .to_string()
            .contains("must be server-only")
    );
}

#[test]
fn forward_action_declarations_require_a_server_action_and_valid_output() {
    let mut data = fixture();
    let node = &mut data["graphs"][0]["nodes"][2];
    node["action_behavior"] = json!("forward");
    node["server_only"] = json!(true);
    node["fields"] = json!({"m_outPlug": {"$": "Plug", "links": [[null, "input"]]}});
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let store = load(&data).unwrap();
    let forward = store.graph(42).unwrap().node(2).unwrap();
    assert!(forward.is_action());
    assert!(!forward.is_state());
    assert!(!forward.is_networked());

    for (field, value) in [
        ("server_only", json!(false)),
        ("client_only", json!(true)),
        ("state", json!(0)),
        ("state_behavior", json!("plain")),
        ("action_behavior", json!("unknown")),
        ("fields", json!({"m_outPlug": {"links": []}})),
        (
            "fields",
            json!({"m_outPlug": {"$": "Plug", "links": [[3, false]]}}),
        ),
    ] {
        let mut malformed = data.clone();
        malformed["graphs"][0]["nodes"][2][field] = value;
        assert_eq!(
            load(&malformed).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    data["graphs"][0]["states"][2] = json!(2);
    assert_eq!(load(&data).unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn room_spatial_service_is_requested_by_server_graph_operands() {
    let mut data = fixture();
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap()).unwrap();
    assert!(!load(&data).uses_room_spatial_frame());
    assert!(load(&data).room_spatial_needs() < RoomSpatialNeeds::EntityFacts);

    data["graphs"][0]["nodes"][0]["fields"]["nested"] =
        json!([{"value":{"$":"EntitiesInRadius","center":null,"radius":1}}]);
    assert!(load(&data).uses_room_spatial_frame());
    assert!(load(&data).room_spatial_needs() < RoomSpatialNeeds::EntityFacts);

    let value = &mut data["graphs"][0]["nodes"][0]["fields"]["nested"][0]["value"];
    value["filter"] = json!({"relation":"ally","source":null});
    assert!(load(&data).room_spatial_needs() < RoomSpatialNeeds::EntityFacts);

    for (predicate, needs) in [
        (
            json!({"$":"EntityPosition","entity":null}),
            RoomSpatialNeeds::Queries,
        ),
        (
            json!({"$":"EntityDirection","entity":null}),
            RoomSpatialNeeds::Queries,
        ),
        (
            json!({"$":"SegmentClear","origin":null,"target":null}),
            RoomSpatialNeeds::Queries,
        ),
        (
            json!({"$":"RayCast","origin":null,"direction":null,"max_distance":1}),
            RoomSpatialNeeds::Queries,
        ),
        (
            json!({"$":"EntityRayCast","origin":null,"direction":null,"max_distance":1}),
            RoomSpatialNeeds::Queries,
        ),
        (
            json!({"$":"EntityRayCast","origin":null,"direction":null,"max_distance":1,"filter":{"alive":true}}),
            RoomSpatialNeeds::EntityFacts,
        ),
        (
            json!({"$":"EntityRayCast","origin":null,"direction":null,"max_distance":1,"filter":{"tags":{}}}),
            RoomSpatialNeeds::EntityTags,
        ),
        (
            json!({"$":"EntitiesInRadius","center":null,"radius":1,"filter":{"alive":true}}),
            RoomSpatialNeeds::EntityFacts,
        ),
        (
            json!({"$":"EntitiesInRadius","center":null,"radius":1,"filter":{"tags":{}}}),
            RoomSpatialNeeds::EntityTags,
        ),
        (
            json!({"$":"EntityMatches","entity":null,"filter":{"alive":true}}),
            RoomSpatialNeeds::EntityFacts,
        ),
        (
            json!({"$":"EntityMatches","entity":null,"filter":{"tags":{}}}),
            RoomSpatialNeeds::EntityTags,
        ),
    ] {
        let actor_rays = predicate.get("$").and_then(Value::as_str) == Some("EntityRayCast");
        data["graphs"][0]["nodes"][0]["fields"]["nested"][0]["value"] = predicate;
        let parsed = load(&data);
        assert!(parsed.uses_room_spatial_frame());
        assert_eq!(parsed.room_spatial_needs(), needs);
        assert_eq!(parsed.uses_spatial_actor_rays(), actor_rays);
    }

    let wrapper = json!({
        "$":"ClientOnly",
        "value":{"$":"EntityMatches","entity":null,"filter":{"tags":{}}}
    });
    data["graphs"][0]["nodes"][0]["fields"]["nested"][0]["value"] = wrapper;
    assert_eq!(load(&data).room_spatial_needs(), RoomSpatialNeeds::None);
    data["graphs"][0]["nodes"][0]["fields"]["nested"][0]["value"]["server_fallback"] =
        json!({"$":"SegmentClear","origin":null,"target":null});
    assert_eq!(load(&data).room_spatial_needs(), RoomSpatialNeeds::Queries);

    data["graphs"][0]["nodes"][0]["fields"]["nested"][0]["value"]["server_fallback"] =
        json!({"$":"RayCast","origin":null,"direction":null,"max_distance":1});
    assert_eq!(load(&data).room_spatial_needs(), RoomSpatialNeeds::Queries);

    data["graphs"][0]["nodes"][0]["fields"]["nested"][0]["value"] = json!({
        "$":"ClientOnly",
        "value":{"$":"EntityRayCast","origin":null,"direction":null,"max_distance":1}
    });
    assert!(!load(&data).uses_spatial_actor_rays());
    assert_eq!(load(&data).room_spatial_needs(), RoomSpatialNeeds::None);
    data["graphs"][0]["nodes"][0]["fields"]["nested"][0]["value"]["server_fallback"] =
        json!({"$":"EntityRayCast","origin":null,"direction":null,"max_distance":1});
    assert!(load(&data).uses_spatial_actor_rays());
    assert_eq!(load(&data).room_spatial_needs(), RoomSpatialNeeds::Queries);

    data["graphs"][0]["nodes"][0]["client_only"] = json!(true);
    assert!(!load(&data).uses_spatial_actor_rays());
    assert!(!load(&data).uses_room_spatial_frame());
    assert!(load(&data).room_spatial_needs() < RoomSpatialNeeds::EntityFacts);
}

#[test]
fn native_direct_target_tags_request_frozen_facts_for_foreign_operands() {
    let contract: Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/actor-direct-target-tags-v1.json"
    ))
    .unwrap();
    let input = &contract["input"];
    let predicate = |entity: &Value| json!({"$":"STU_25ECB55F", "m_entity":entity, "m_88B0050A":input["tags"]["base"]});
    let owner = &input["owner"];
    let foreign = &input["foreign"];
    let client_only =
        |fallback: &Value| json!({"$":"ClientOnly", "value":foreign, "server_fallback":fallback});
    let mut invalid_tag = predicate(foreign);
    invalid_tag["m_88B0050A"] = json!("0x0400000000001101");
    let mut invalid_header = predicate(foreign);
    invalid_header["m_EE729DCB"] = json!(1);

    let mut data = fixture();
    for (case, config, client_only_node) in [
        ("owner", predicate(owner), false),
        ("foreign", predicate(foreign), false),
        ("owner_fallback", predicate(&client_only(owner)), false),
        ("foreign_fallback", predicate(&client_only(foreign)), false),
        ("null_selector", predicate(&Value::Null), false),
        ("invalid_tag", invalid_tag, false),
        ("invalid_header", invalid_header, false),
        ("client_only_node", predicate(foreign), true),
    ] {
        let node = &mut data["graphs"][0]["nodes"][0];
        node["fields"]["native_tag"] = config;
        node["client_only"] = json!(client_only_node);
        let store = GraphStore::from_json(&serde_json::to_vec(&data).unwrap()).unwrap();
        let needs = if contract["expected"]["requires_tags"][case]
            .as_bool()
            .unwrap()
        {
            RoomSpatialNeeds::EntityTags
        } else {
            RoomSpatialNeeds::None
        };
        assert_eq!(store.room_spatial_needs(), needs, "{case}");
        assert!(!store.uses_spatial_actor_rays(), "{case}");
    }
}

#[test]
fn native_pose_operands_request_spatial_data_for_possible_foreign_entities() {
    use RoomSpatialNeeds::{None as NoQueries, Queries};

    let contract: Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/behavior/script-native-pose-demand-v1.json"
    ))
    .unwrap();
    assert_eq!(contract["schema_version"], 1);
    assert_eq!(
        contract["case_id"],
        "script-native-pose-demand.synthetic.v1"
    );
    assert_eq!(contract["evidence"], "synthetic-rust");
    let mut data = fixture();
    let assert_needs = |data: &Value, case: &str| {
        let expected = match contract["expected"][case].as_str().unwrap() {
            "none" => NoQueries,
            "queries" => Queries,
            other => panic!("unexpected demand in {case}: {other}"),
        };
        let store = GraphStore::from_json(&serde_json::to_vec(data).unwrap()).unwrap();
        assert_eq!(store.room_spatial_needs(), expected, "{case}");
        assert_eq!(
            store.uses_room_spatial_frame(),
            expected != NoQueries,
            "{case}"
        );
    };
    let own = &contract["input"]["owner"];
    let foreign = &contract["input"]["dynamic"];
    let client_only = |fallback: Option<&Value>| {
        let mut operand = json!({"$":"ClientOnly","value":foreign});
        if let Some(fallback) = fallback {
            operand["server_fallback"] = fallback.clone();
        }
        operand
    };

    for class in contract["input"]["pose_classes"].as_array().unwrap() {
        let pose = |entity: &Value| json!({"$":class,"m_entity":entity,"m_EE729DCB":0});
        data["graphs"][0]["nodes"][0]["client_only"] = json!(false);
        for (case, operand) in [
            ("owner", pose(own)),
            ("dynamic", pose(foreign)),
            ("owner_fallback", pose(&client_only(Some(own)))),
            ("dynamic_fallback", pose(&client_only(Some(foreign)))),
            ("no_selector_fallback", pose(&client_only(None))),
            (
                "invalid_selector_wrapper",
                pose(&json!({"$":"ClientOnly","server_fallback":foreign})),
            ),
            ("null_selector", pose(&Value::Null)),
            ("untyped_selector", pose(&json!(29))),
            ("missing_selector", json!({"$":class})),
            (
                "extra_pose_field",
                json!({"$":class,"m_entity":foreign,"extra":null}),
            ),
            (
                "invalid_pose_header",
                json!({"$":class,"m_entity":foreign,"m_EE729DCB":1}),
            ),
            (
                "no_pose_fallback",
                json!({"$":"ClientOnly","value":pose(foreign)}),
            ),
            (
                "pose_fallback",
                json!({"$":"ClientOnly","value":null,"server_fallback":pose(foreign)}),
            ),
            (
                "invalid_pose_wrapper",
                json!({"$":"ClientOnly","server_fallback":pose(foreign)}),
            ),
        ] {
            data["graphs"][0]["nodes"][0]["fields"]["value"] = operand;
            assert_needs(&data, case);
        }

        data["graphs"][0]["nodes"][0]["client_only"] = json!(true);
        data["graphs"][0]["nodes"][0]["fields"]["value"] = pose(foreign);
        assert_needs(&data, "client_only_node");
    }
}

#[test]
fn branch_action_declarations_require_a_condition_and_both_outputs() {
    let mut data = fixture();
    let node = &mut data["graphs"][0]["nodes"][2];
    node["action_behavior"] = json!("branch");
    node["server_only"] = json!(true);
    node["fields"] = json!({
        "m_condition": false,
        "m_truePlug": {"$": "Plug", "links": [[null, "input"]]},
        "m_falsePlug": {"$": "Plug", "links": []},
    });
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let store = load(&data).unwrap();
    let branch = store.graph(42).unwrap().node(2).unwrap();
    assert!(branch.declares_branch_action() && branch.is_action() && !branch.is_networked());
    assert!(!branch.is_state());
    for field in ["m_condition", "m_truePlug", "m_falsePlug"] {
        let mut invalid = data.clone();
        invalid["graphs"][0]["nodes"][2]["fields"][field] = Value::Null;
        let result = load(&invalid).unwrap_err();
        assert_eq!(result.kind(), io::ErrorKind::InvalidData);
        assert!(
            result
                .to_string()
                .contains("branch action in graph 42 at node 2")
        );
        assert!(result.to_string().contains(field));
    }
}

#[test]
fn health_change_action_requires_server_scope_and_operands() {
    let mut data = fixture();
    let node = &mut data["graphs"][0]["nodes"][2];
    node["action_behavior"] = json!("health_change");
    node["server_only"] = json!(true);
    node["fields"] = json!({
        "target": {"$": "STUConfigVarDynamic", "m_identifier": 1, "m_60DB8F99": false},
        "delta": -1,
        "m_outPlug": {"$": "Plug", "links": []},
    });
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let store = load(&data).unwrap();
    assert!(store.uses_room_spatial_frame());
    let action = store.graph(42).unwrap().node(2).unwrap();
    assert!(action.declares_health_change_action() && action.is_action());
    assert!(!action.is_networked() && !action.is_state());
    assert_eq!(action.class, "ActionHealthChange");

    for field in ["target", "delta", "m_outPlug"] {
        let mut invalid = data.clone();
        invalid["graphs"][0]["nodes"][2]["fields"][field] = Value::Null;
        let error = load(&invalid).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error
                .to_string()
                .contains("health change action in graph 42 at node 2")
        );
        assert!(error.to_string().contains(field));
    }
    data["graphs"][0]["nodes"][2]["server_only"] = json!(false);
    let error = load(&data).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(
        error
            .to_string()
            .contains("must be server-only with no state slot")
    );
}

#[test]
fn radial_health_action_requires_a_server_radius_and_delta() {
    let mut data = fixture();
    let node = &mut data["graphs"][0]["nodes"][2];
    node["action_behavior"] = json!("radial_health");
    node["server_only"] = json!(true);
    node["fields"] = json!({
        "area": {"$":"EntitiesInRadius","center":{"$":"EntityPosition","entity":null},"radius":4},
        "delta": -5,
        "m_outPlug": {"$":"Plug","links":[]},
    });

    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let store = load(&data).unwrap();
    assert_eq!(store.room_spatial_needs(), RoomSpatialNeeds::Queries);
    let action = store.graph(42).unwrap().node(2).unwrap();
    assert!(action.declares_radial_health_action() && action.is_action());
    assert!(!action.is_networked() && !action.is_state());

    for field in ["area", "delta", "edge_scale", "m_outPlug"] {
        let mut invalid = data.clone();
        invalid["graphs"][0]["nodes"][2]["fields"][field] = Value::Null;
        let error = load(&invalid).unwrap_err().to_string();
        assert!(error.contains("radial health action in graph 42 at node 2"));
    }
    data["graphs"][0]["nodes"][2]["server_only"] = json!(false);
    let error = load(&data).unwrap_err().to_string();
    assert!(error.contains("must be server-only with no state slot"));
}

#[test]
fn room_cue_requires_an_authored_server_action_audience_and_assets() {
    let mut data = fixture();
    let node = &mut data["graphs"][0]["nodes"][2];
    node["action_behavior"] = json!("room_cue");
    node["server_only"] = json!(true);
    node["fields"] = json!({
        "audience": [17],
        "stimulus": "0x00000000000000A1",
        "line": "0x00000000000000B2",
        "m_outPlug": {"$": "Plug", "links": []},
    });

    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let store = load(&data).unwrap();
    let action = store.graph(42).unwrap().node(2).unwrap();
    assert_eq!(action.class, "ActionRoomCue");
    assert!(action.is_action() && !action.is_networked() && !action.is_state());
    assert_eq!(
        action.room_cue(),
        Some(RoomCue {
            stimulus: 0xA1,
            line: 0xB2,
            speaker: RoomCueSpeaker::Actor,
        })
    );
    assert_eq!(store.room_spatial_needs(), RoomSpatialNeeds::Queries);

    for (field, value, diagnostic) in [
        ("audience", Value::Null, "audience expression"),
        ("stimulus", json!("0x0000000000000000"), "asset GUIDs"),
        ("stimulus", json!("0x00000000000000a1"), "asset GUIDs"),
        ("line", json!(178), "asset GUIDs"),
        ("line", json!("0xB2"), "asset GUIDs"),
        ("speaker", json!("other"), "actor or mode speaker"),
        ("speaker", Value::Null, "actor or mode speaker"),
        ("m_outPlug", Value::Null, "m_outPlug output plug"),
    ] {
        let mut malformed = data.clone();
        malformed["graphs"][0]["nodes"][2]["fields"][field] = value;
        let error = load(&malformed).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let error = error.to_string();
        assert!(error.contains("room cue action in graph 42 at node 2"));
        assert!(error.contains(diagnostic), "{error}");
    }

    data["graphs"][0]["nodes"][2]["server_only"] = json!(false);
    let error = load(&data).unwrap_err().to_string();
    assert!(error.contains("must be server-only with no state slot"));

    let node = &mut data["graphs"][0]["nodes"][2];
    node["action_behavior"] = Value::Null;
    node["class"] = json!("ActionRoomCue");
    let store = load(&data).unwrap();
    let action = store.graph(42).unwrap().node(2).unwrap();
    assert!(!action.declares_room_cue_action());
    assert_eq!(action.room_cue(), None);
    assert_eq!(store.room_spatial_needs(), RoomSpatialNeeds::None);

    let node = &mut data["graphs"][0]["nodes"][2];
    node["class"] = json!("authored.cue");
    node["fields"]["audience"] = json!({
        "$": "EntitiesInRadius",
        "center": {"$": "EntityPosition", "entity": null},
        "radius": 10,
        "filter": {"tags": {"all": ["0xF100000000000007"]}},
    });
    node["fields"]["speaker"] = json!("mode");
    data["authored_classes"] = json!([{"class": "authored.cue", "behavior": "room_cue_action"}]);
    let store = load(&data).unwrap();
    let action = store.graph(42).unwrap().node(2).unwrap();
    assert_eq!(action.class, "ActionRoomCue");
    assert!(action.server_only && action.declares_room_cue_action());
    assert_eq!(
        action.room_cue(),
        Some(RoomCue {
            stimulus: 0xA1,
            line: 0xB2,
            speaker: RoomCueSpeaker::Mode,
        })
    );
    assert_eq!(store.room_spatial_needs(), RoomSpatialNeeds::EntityTags);
}

#[test]
fn plain_state_declarations_require_a_unique_server_state_slot() {
    let mut data = fixture();
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let legacy = load(&data).unwrap();
    let graph = legacy.graph(42).unwrap();
    assert_eq!(graph.state(0).unwrap().pos, graph.state(3).unwrap().pos);

    let node = &mut data["graphs"][0]["nodes"][0];
    node["state"] = json!(0);
    node["server_only"] = json!(true);
    node["state_behavior"] = json!("plain");
    let error = load(&data).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("graph 42 at node 0"));
    assert!(
        error
            .to_string()
            .contains("occupy its state slot exactly once")
    );
    data["graphs"][0]["states"][3] = Value::Null;

    let store = load(&data).unwrap();
    let graph = store.graph(42).unwrap();
    let plain = graph.state(0).unwrap();
    assert!(plain.is_state());
    assert!(!plain.is_networked());
    assert!(graph.owner_positions().is_empty());

    for (field, value) in [
        ("server_only", json!(false)),
        ("client_only", json!(true)),
        ("state", json!(1)),
        ("state", Value::Null),
        ("state_behavior", json!("unrecognized")),
    ] {
        let mut malformed = data.clone();
        malformed["graphs"][0]["nodes"][0][field] = value;
        assert_eq!(
            load(&malformed).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    data["graphs"][0]["nodes"][0]["fields"]["m_ADEB6E05"] = json!(true);
    assert_eq!(load(&data).unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn plain_state_declarations_validate_optional_lifecycle_plugs() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let mut data = fixture();
    data["graphs"][0]["states"][3] = Value::Null;
    let node = &mut data["graphs"][0]["nodes"][0];
    node["state"] = json!(0);
    node["server_only"] = json!(true);
    node["state_behavior"] = json!("plain");

    for path in [
        "m_onBeginPlug",
        "m_onEndPlug",
        "m_onAbortPlug",
        "m_onFinishedPlug",
    ] {
        let mut sample = data.clone();
        sample["graphs"][0]["nodes"][0]["fields"][path] =
            json!({"$": "Plug", "links": [[2, "input"], [null, "unresolved"]]});
        assert!(load(&sample).is_ok());

        for malformed in [
            json!({"$": "Plug"}),
            json!({"$": 1, "links": []}),
            json!({"$": "Plug", "links": [[2, 3]]}),
        ] {
            sample["graphs"][0]["nodes"][0]["fields"][path] = malformed;
            let error = load(&sample).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("graph 42 at node 0"));
            assert!(error.to_string().contains(path));

            sample["graphs"][0]["nodes"][0]["state_behavior"] = Value::Null;
            assert!(load(&sample).is_ok());
            sample["graphs"][0]["nodes"][0]["state_behavior"] = json!("plain");
        }
        sample["graphs"][0]["nodes"][0]["fields"][path] = Value::Null;
        assert!(load(&sample).is_ok());
    }
}

#[test]
fn observe_state_declarations_require_a_writable_output_and_valid_change_plug() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let mut data = fixture();
    data["graphs"][0]["states"][3] = Value::Null;
    let node = &mut data["graphs"][0]["nodes"][0];
    node["state"] = json!(0);
    node["server_only"] = json!(true);
    node["state_behavior"] = json!("observe");
    node["fields"] = json!({
        "value": false,
        "output": {"$": "STUConfigVarDynamic", "m_identifier": 7, "m_60DB8F99": true},
        "on_change": {"$": "Plug", "links": [[2, "input"]]},
    });

    for (field, invalid, message) in [
        ("value", Value::Null, "value expression"),
        ("output", json!(3), "writable output"),
        (
            "on_change",
            json!({"$": "Plug", "links": [[2, 3]]}),
            "on_change",
        ),
    ] {
        let mut sample = data.clone();
        sample["graphs"][0]["nodes"][0]["fields"][field] = invalid;
        let error = load(&sample).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("graph 42 at node 0"));
        assert!(error.to_string().contains(message), "{error}");
    }

    let graph = load(&data).unwrap();
    let observe = graph.graph(42).unwrap().state(0).unwrap();
    assert!(observe.declares_observe_state() && observe.is_state() && !observe.is_networked());
    assert_eq!(observe.class, "StateObserve");

    data["authored_classes"] = json!([
        {"class": "authored.sample", "behavior": "observe_state"}
    ]);
    let node = &mut data["graphs"][0]["nodes"][0];
    node["class"] = json!("authored.sample");
    node["state_behavior"] = Value::Null;
    node["server_only"] = json!(false);
    node["fields"]["on_change"] = Value::Null;
    assert!(load(&data).is_ok());

    for plug in [Value::Null, json!({"$":"Plug","links":[]})] {
        data["graphs"][0]["nodes"][0]["fields"]["on_sample"] = plug;
        assert!(load(&data).is_ok());
    }
    data["graphs"][0]["nodes"][0]["fields"]["on_sample"] = json!({"$":"Plug","links":[[0,false]]});
    let error = load(&data).unwrap_err();
    assert!(error.to_string().contains("invalid on_sample output plug"));

    data["graphs"][0]["nodes"][0]["fields"]["on_sample"] = Value::Null;
    for plug in [Value::Null, json!({"$":"Plug","links":[]})] {
        data["graphs"][0]["nodes"][0]["fields"]["on_unavailable"] = plug;
        assert!(load(&data).is_ok());
    }
    data["graphs"][0]["nodes"][0]["fields"]["on_unavailable"] =
        json!({"$":"Plug","links":[[0,false]]});
    let error = load(&data).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("invalid on_unavailable output plug")
    );
}

#[test]
fn interval_state_declarations_require_scope_period_and_output() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let rejects = |data: &Value, expected: &str| {
        let error = load(data).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let message = error.to_string();
        assert!(message.contains("graph 42 at node 0"), "{message}");
        assert!(message.contains(expected), "{message}");
    };
    let mut data = fixture();
    data["graphs"][0]["states"][3] = Value::Null;
    let node = &mut data["graphs"][0]["nodes"][0];
    node["state"] = json!(0);
    node["server_only"] = json!(true);
    node["state_behavior"] = json!("interval");
    node["fields"] = json!({
        "interval_frames": 1,
        "on_interval": {"$": "Plug", "links": []},
    });

    let graph = load(&data).unwrap();
    let interval = graph.graph(42).unwrap().state(0).unwrap();
    assert_eq!(interval.class, "StateInterval");
    assert!(interval.is_state() && !interval.is_networked());
    assert_eq!(interval.interval_frames().map(NonZeroU32::get), Some(1));

    for period in [
        Value::Null,
        json!(0),
        json!(-1),
        json!(1.0),
        json!(true),
        json!("1"),
        json!(u64::from(u32::MAX) + 1),
    ] {
        let mut bad = data.clone();
        bad["graphs"][0]["nodes"][0]["fields"]["interval_frames"] = period;
        rejects(&bad, "interval_frames");
    }
    for plug in [
        Value::Null,
        json!({"$": "Plug"}),
        json!({"$": "Plug", "links": [[2, 3]]}),
    ] {
        let mut bad = data.clone();
        bad["graphs"][0]["nodes"][0]["fields"]["on_interval"] = plug;
        rejects(&bad, "on_interval");
    }
    let mut missing_plug = data.clone();
    missing_plug["graphs"][0]["nodes"][0]["fields"]
        .as_object_mut()
        .unwrap()
        .remove("on_interval");
    rejects(&missing_plug, "on_interval");
    for (field, invalid) in [
        ("server_only", json!(false)),
        ("client_only", json!(true)),
        ("state", Value::Null),
    ] {
        let mut bad = data.clone();
        bad["graphs"][0]["nodes"][0][field] = invalid;
        rejects(&bad, "server-only and occupy its state slot exactly once");
    }
    let mut bad_lifecycle = data.clone();
    bad_lifecycle["graphs"][0]["nodes"][0]["fields"]["m_onBeginPlug"] = json!(3);
    rejects(&bad_lifecycle, "m_onBeginPlug");

    let node = &mut data["graphs"][0]["nodes"][0];
    node["state_behavior"] = Value::Null;
    node["class"] = json!("StateInterval");
    let graph = load(&data).unwrap();
    assert!(
        graph
            .graph(42)
            .unwrap()
            .state(0)
            .unwrap()
            .interval_frames()
            .is_none()
    );

    data["authored_classes"] = json!([{"class": "authored.timer", "behavior": "interval_state"}]);
    let node = &mut data["graphs"][0]["nodes"][0];
    node["class"] = json!("authored.timer");
    node["server_only"] = json!(false);
    node["fields"]["interval_frames"] = json!(u32::MAX);
    let graph = load(&data).unwrap();
    let interval = graph.graph(42).unwrap().state(0).unwrap();
    assert_eq!(interval.class, "StateInterval");
    assert!(interval.server_only && !interval.client_only);
    assert_eq!(
        interval.interval_frames().map(NonZeroU32::get),
        Some(u32::MAX)
    );
}

fn held_input_fixture() -> Value {
    let node = |position, class, state, server_only, fields| {
        json!({
            "pos":position,"rid":position,"uid":position,"remote":-1,"state":state,
            "class":class,"server_only":server_only,"client_only":false,"fields":fields,
        })
    };
    let mut input = node(
        0,
        "authored.aim_input",
        0,
        true,
        json!({"button":29,"held_states":[1],"idle_states":[2]}),
    );
    input["state_behavior"] = json!("held_input");
    json!({"version":1,"bodies":{},"missing":[],"graphs":[{
        "index":42,"items":4,"containers":{},"unknown_nodes":[],
        "states":[0,1,2,3],"entries":[],"remote":[],"sync_vars":[],
        "header":{"m_nodesBitCount":3,"m_statesBitCount":3,
            "m_remoteSyncNodesBitCount":3,"m_syncVarsBitCount":3},
        "fields":{"m_680A2CB2":[3,3,null,"ignored",-1,65536]},
        "nodes":[input,
            node(1,"STUStatescriptState",1,false,json!({"m_2BBEEAB8":true})),
            node(2,"STUStatescriptState",2,true,json!({"m_2BBEEAB8":true})),
            node(3,"STUStatescriptStateLogicalButton",3,false,json!({
                "m_2BBEEAB8":true,"m_logicalButton":20}))
        ]
    }]})
}

#[test]
fn authored_held_input_lowers_owned_stages_without_rewriting_legacy_dispatch() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let data = held_input_fixture();
    let graphs = load(&data).unwrap();
    let graph = graphs.graph(42).unwrap();
    assert_eq!(graph.fields, data["graphs"][0]["fields"]);
    assert_eq!(graph.logical_button_slots().collect::<Vec<_>>(), [3, 3, 0]);
    let input = graph.state(0).unwrap();
    assert_eq!(input.class, "STUStatescriptStateLogicalButton");
    assert!(input.is_state() && input.server_only && !input.is_networked());
    assert_eq!(
        input.field("m_logicalButton"),
        Some(&json!({
            "$":"STUConfigVarLogicalButton","m_logicalButton":29}))
    );
    assert_eq!(
        input.field("m_80AF45FB"),
        Some(&json!({
            "$":"Plug","links":[[1,"m_beginPlug"]],"m_FF3DAF1E":[1]}))
    );
    assert_eq!(
        input.field("m_1C9EF058"),
        Some(&json!({
            "$":"Plug","links":[[2,"m_beginPlug"]],"m_FF3DAF1E":[2]}))
    );
    assert_eq!(input.field("m_5AE05408"), Some(&json!(false)));
    for name in ["m_onGoingDownPlug", "m_onComingUpPlug"] {
        assert_eq!(input.field(name), Some(&json!({"$":"Plug","links":[]})));
    }

    let mut registered = data.clone();
    registered["graphs"][0]["fields"]["m_680A2CB2"] = json!([3, 0, 3, 0]);
    let graphs = load(&registered).unwrap();
    assert_eq!(
        graphs
            .graph(42)
            .unwrap()
            .logical_button_slots()
            .collect::<Vec<_>>(),
        [3, 0, 3, 0]
    );
    let mut automatic = data.clone();
    automatic["graphs"][0]["fields"] = json!({});
    let graphs = load(&automatic).unwrap();
    assert_eq!(
        graphs
            .graph(42)
            .unwrap()
            .logical_button_slots()
            .collect::<Vec<_>>(),
        [0]
    );
    let mut multiple = automatic;
    let second = &mut multiple["graphs"][0]["nodes"][3];
    second["server_only"] = json!(true);
    second["state_behavior"] = json!("held_input");
    second["fields"] = json!({"button":20,"held_states":[2]});
    multiple["graphs"][0]["nodes"]
        .as_array_mut()
        .unwrap()
        .reverse();
    let graphs = load(&multiple).unwrap();
    assert_eq!(
        graphs
            .graph(42)
            .unwrap()
            .logical_button_slots()
            .collect::<Vec<_>>(),
        [0, 3]
    );

    let mut alias = data;
    alias["authored_classes"] = json!([
            {"class":"authored.aim_input","behavior":"held_input_state"}]);
    let input = &mut alias["graphs"][0]["nodes"][0];
    input["state_behavior"] = Value::Null;
    input["server_only"] = json!(false);
    input["fields"]
        .as_object_mut()
        .unwrap()
        .remove("idle_states");
    input["fields"]["allow_dead"] = json!(true);
    input["fields"]["on_press"] = json!({"$":"Plug","links":[[3,"m_beginPlug"]]});
    input["fields"]["on_release"] = json!({"$":"Plug","links":[]});
    let graphs = load(&alias).unwrap();
    let input = graphs.graph(42).unwrap().state(0).unwrap();
    assert!(input.server_only && !input.client_only);
    assert_eq!(input.field("m_5AE05408"), Some(&json!(true)));
    assert_eq!(
        input.field("m_onGoingDownPlug"),
        Some(&json!({
            "$":"Plug","links":[[3,"m_beginPlug"]]}))
    );
    assert_eq!(
        input.field("m_1C9EF058"),
        Some(&json!({
            "$":"Plug","links":[],"m_FF3DAF1E":[]}))
    );
}

#[test]
fn authored_held_input_rejects_malformed_or_conflicting_configuration() {
    let source = held_input_fixture();
    let rejects = |data: &Value| {
        let error = GraphStore::from_json(&serde_json::to_vec(data).unwrap()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error
                .to_string()
                .contains("held input state in graph 42 at node 0"),
            "{error}"
        );
    };
    for (name, invalid) in [
        ("button", json!(null)),
        ("button", json!(0)),
        ("button", json!(256)),
        ("button", json!(-1)),
        ("button", json!(29.0)),
        ("button", json!(true)),
        ("button", json!("29")),
        ("held_states", json!(null)),
        ("held_states", json!([])),
        ("held_states", json!({})),
        ("held_states", json!([null])),
        ("held_states", json!([1.0])),
        ("held_states", json!([-1])),
        ("held_states", json!([65536])),
        ("held_states", json!([0])),
        ("held_states", json!([1, 1])),
        ("held_states", json!([9])),
        ("idle_states", json!(null)),
        ("idle_states", json!([1])),
        ("allow_dead", json!(null)),
        ("allow_dead", json!(1)),
        ("allow_dead", json!("false")),
        ("on_press", json!(null)),
        ("on_press", json!({"$":"Plug"})),
        ("on_release", json!({"$":"Plug","links":[[1,7]]})),
    ] {
        let mut invalid_data = source.clone();
        invalid_data["graphs"][0]["nodes"][0]["fields"][name] = invalid;
        rejects(&invalid_data);
    }
    for name in ["button", "held_states"] {
        let mut missing = source.clone();
        missing["graphs"][0]["nodes"][0]["fields"]
            .as_object_mut()
            .unwrap()
            .remove(name);
        rejects(&missing);
    }
    for name in [
        "m_logicalButton",
        "m_80AF45FB",
        "m_1C9EF058",
        "m_onGoingDownPlug",
        "m_onComingUpPlug",
        "m_5AE05408",
        "m_53C4B6A6",
        "m_246438AD",
    ] {
        let mut conflicting = source.clone();
        conflicting["graphs"][0]["nodes"][0]["fields"][name] = Value::Null;
        rejects(&conflicting);
    }
    for (name, invalid) in [
        ("server_only", json!(false)),
        ("client_only", json!(true)),
        ("state", json!(null)),
    ] {
        let mut invalid_data = source.clone();
        invalid_data["graphs"][0]["nodes"][0][name] = invalid;
        rejects(&invalid_data);
    }
    let mut conflict = source;
    conflict["authored_classes"] = json!([
            {"class":"authored.aim_input","behavior":"plain_state"}]);
    assert!(
        GraphStore::from_json(&serde_json::to_vec(&conflict).unwrap())
            .unwrap_err()
            .to_string()
            .contains("conflicts with scope or behavior")
    );
}

#[test]
fn authored_held_input_requires_real_unambiguous_stage_targets() {
    let source = held_input_fixture();
    let rejects = |data: &Value| {
        let error = GraphStore::from_json(&serde_json::to_vec(data).unwrap()).unwrap_err();
        assert!(error.to_string().contains("held_states slot 1"), "{error}");
    };
    for (name, invalid) in [
        ("client_only", json!(true)),
        ("state", json!(2)),
        ("fields", json!({"m_2BBEEAB8":false})),
        ("fields", json!({"m_2BBEEAB8":true,"m_ADEB6E05":true})),
    ] {
        let mut invalid_data = source.clone();
        invalid_data["graphs"][0]["nodes"][1][name] = invalid;
        rejects(&invalid_data);
    }
    for position in [json!(null), json!(99)] {
        let mut invalid_data = source.clone();
        invalid_data["graphs"][0]["states"][1] = position;
        rejects(&invalid_data);
    }
    let mut duplicated = source.clone();
    duplicated["graphs"][0]["states"]
        .as_array_mut()
        .unwrap()
        .push(json!(1));
    rejects(&duplicated);
    let mut duplicate_own = source.clone();
    duplicate_own["graphs"][0]["states"]
        .as_array_mut()
        .unwrap()
        .push(json!(0));
    assert!(
        GraphStore::from_json(&serde_json::to_vec(&duplicate_own).unwrap())
            .unwrap_err()
            .to_string()
            .contains("occupy its state slot exactly once")
    );

    // A runnable legacy state is permitted; network visibility is independent
    // of stage ownership, and no engine-specific class list is imposed here.
    let mut legacy_target = source;
    legacy_target["graphs"][0]["nodes"][0]["fields"]["held_states"] = json!([3]);
    let graphs = GraphStore::from_json(&serde_json::to_vec(&legacy_target).unwrap()).unwrap();
    assert_eq!(
        graphs
            .graph(42)
            .unwrap()
            .state(0)
            .unwrap()
            .field("m_80AF45FB"),
        Some(&json!({"$":"Plug","links":[[3,"m_beginPlug"]],"m_FF3DAF1E":[3]}))
    );
}

#[test]
fn authored_button_lock_requires_server_scope_and_valid_config() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let mut data = fixture();
    data["graphs"][0]["states"][3] = Value::Null;
    let node = &mut data["graphs"][0]["nodes"][0];
    node["state"] = json!(0);
    node["server_only"] = json!(true);
    node["state_behavior"] = json!("button_lock");
    node["fields"] = json!({"button": 255});

    let graphs = load(&data).unwrap();
    let lock = graphs.graph(42).unwrap().state(0).unwrap();
    assert_eq!(lock.class, "StateButtonLock");
    assert_eq!(lock.button_lock(), Some((255, None)));
    assert!(lock.is_state() && !lock.is_networked());

    for (field, invalid) in [
        ("button", json!(0)),
        ("button", json!(256)),
        ("button", json!(-1)),
        ("button", json!(1.0)),
        ("duration_frames", Value::Null),
        ("duration_frames", json!(0)),
        ("duration_frames", json!(1.0)),
        ("duration_frames", json!(u64::from(u32::MAX) + 1)),
    ] {
        let mut bad = data.clone();
        bad["graphs"][0]["nodes"][0]["fields"][field] = invalid;
        let error = load(&bad).unwrap_err().to_string();
        assert!(
            error.contains("button lock state in graph 42 at node 0"),
            "{error}"
        );
        assert!(error.contains(field), "{error}");
    }
    for (field, invalid) in [("server_only", false), ("client_only", true)] {
        let mut bad = data.clone();
        bad["graphs"][0]["nodes"][0][field] = json!(invalid);
        assert!(load(&bad).unwrap_err().to_string().contains("server-only"));
    }

    data["authored_classes"] = json!([{"class": "authored.lock", "behavior": "button_lock_state"}]);
    let node = &mut data["graphs"][0]["nodes"][0];
    node["class"] = json!("authored.lock");
    node["state_behavior"] = Value::Null;
    node["server_only"] = json!(false);
    node["fields"] = json!({"button": 1, "duration_frames": u32::MAX});
    let graphs = load(&data).unwrap();
    let lock = graphs.graph(42).unwrap().state(0).unwrap();
    assert_eq!(lock.class, "StateButtonLock");
    assert_eq!(lock.button_lock(), Some((1, NonZeroU32::new(u32::MAX))));
    assert!(lock.server_only && !lock.client_only);
}

#[test]
fn authored_movement_scale_validates_scope_factor_duration_and_alias() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let mut data = fixture();
    data["graphs"][0]["states"][3] = Value::Null;
    let node = &mut data["graphs"][0]["nodes"][0];
    node["state"] = json!(0);
    node["server_only"] = json!(true);
    node["state_behavior"] = json!("movement_scale");
    node["fields"] = json!({"factor": 0});

    let graphs = load(&data).unwrap();
    let scale = graphs.graph(42).unwrap().state(0).unwrap();
    assert_eq!(scale.class, "StateMovementScale");
    assert_eq!(scale.movement_scale(), Some((0.0, None)));
    assert!(scale.is_state() && !scale.is_networked());

    for fields in [
        json!({}),
        json!({"factor":-0.01}),
        json!({"factor":1.01}),
        json!({"factor":"0.5"}),
        json!({"factor":true}),
        json!({"factor":null}),
        json!({"factor":0.5,"duration_frames":null}),
        json!({"factor":0.5,"duration_frames":0}),
        json!({"factor":0.5,"duration_frames":1.0}),
        json!({"factor":0.5,"duration_frames":u64::from(u32::MAX) + 1}),
    ] {
        let mut bad = data.clone();
        bad["graphs"][0]["nodes"][0]["fields"] = fields;
        let error = load(&bad).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error
                .to_string()
                .contains("movement scale state in graph 42 at node 0"),
            "{error}"
        );
    }
    let mut bad = data.clone();
    bad["graphs"][0]["nodes"][0]["server_only"] = json!(false);
    assert!(load(&bad).unwrap_err().to_string().contains("server-only"));

    data["authored_classes"] =
        json!([{"class": "authored.scale", "behavior": "movement_scale_state"}]);
    let node = &mut data["graphs"][0]["nodes"][0];
    node["class"] = json!("authored.scale");
    node["state_behavior"] = Value::Null;
    node["server_only"] = json!(false);
    node["fields"] = json!({"factor": 1.0, "duration_frames": u32::MAX});
    let graphs = load(&data).unwrap();
    let scale = graphs.graph(42).unwrap().state(0).unwrap();
    assert_eq!(scale.class, "StateMovementScale");
    assert_eq!(
        scale.movement_scale(),
        Some((1.0, NonZeroU32::new(u32::MAX)))
    );
    assert!(scale.server_only && !scale.client_only);
}

#[test]
fn authored_facing_claim_requires_direction_and_explicit_priority() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let mut data = fixture();
    data["graphs"][0]["states"][3] = Value::Null;
    let node = &mut data["graphs"][0]["nodes"][0];
    node["state"] = json!(0);
    node["server_only"] = json!(true);
    node["state_behavior"] = json!("facing_claim");
    node["fields"] = json!({
        "direction":{"$":"EntityDirection","entity":null},
        "priority":{"level":-3,"above_equals":true}
    });
    let graphs = load(&data).unwrap();
    let claim = graphs.graph(42).unwrap().state(0).unwrap();
    assert_eq!(claim.class, "StateFacingClaim");
    assert!(claim.declares_facing_claim() && claim.is_state() && !claim.is_networked());
    assert_eq!(
        claim.facing_claim_priority(),
        Some(StackPriority {
            level: -3,
            above_equals: true
        })
    );

    for (field, value) in [
        ("direction", Value::Null),
        ("priority", Value::Null),
        ("priority", json!({"level":128,"above_equals":true})),
        ("priority", json!({"level":-129,"above_equals":true})),
        ("priority", json!({"level":1.5,"above_equals":true})),
        ("priority", json!({"level":1,"above_equals":1})),
        ("priority", json!({"level":1})),
        (
            "priority",
            json!({"level":1,"above_equals":true,"extra":false}),
        ),
        ("m_onAbortPlug", json!({"$":"Plug","links":[[0,false]]})),
    ] {
        let mut bad = data.clone();
        bad["graphs"][0]["nodes"][0]["fields"][field] = value;
        let error = load(&bad).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(
            error
                .to_string()
                .contains("facing claim state in graph 42 at node 0")
        );
    }
    for field in ["direction", "priority"] {
        let mut bad = data.clone();
        bad["graphs"][0]["nodes"][0]["fields"]
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert_eq!(load(&bad).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
    let mut bad = data.clone();
    bad["graphs"][0]["nodes"][0]["server_only"] = json!(false);
    assert!(load(&bad).unwrap_err().to_string().contains("server-only"));

    data["authored_classes"] = json!([{"class":"authored.facing","behavior":"facing_claim_state"}]);
    let node = &mut data["graphs"][0]["nodes"][0];
    node["class"] = json!("authored.facing");
    node["state_behavior"] = Value::Null;
    node["server_only"] = json!(false);
    let graphs = load(&data).unwrap();
    let claim = graphs.graph(42).unwrap().state(0).unwrap();
    assert!(claim.declares_facing_claim() && claim.server_only && !claim.client_only);
    assert_eq!(claim.class, "StateFacingClaim");
}

#[test]
fn authored_stack_claim_validates_binding_and_keeps_null_as_a_value() {
    use crate::script_expr::Scope;

    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let mut data = fixture();
    data["graphs"][0]["states"][3] = Value::Null;
    let node = &mut data["graphs"][0]["nodes"][0];
    node["state"] = json!(0);
    node["server_only"] = json!(true);
    node["state_behavior"] = json!("stack_claim");
    node["fields"] = json!({
        "variable":{"scope":"entity","id":9},
        "priority":{"level":-3,"above_equals":true},
        "value":null,
        "duration_frames":3,
        "m_topSubgraphPlug":{"$":"Plug","links":[]},
        "m_underSubgraphPlug":null
    });
    let graphs = load(&data).unwrap();
    let claim = graphs.graph(42).unwrap().state(0).unwrap();
    assert_eq!(claim.class, "StateStackClaim");
    assert!(claim.is_state() && !claim.is_networked());
    assert_eq!(claim.stack_value(), Some(&Value::Null));
    assert_eq!(
        claim.stack_claim(),
        Some((
            Variable {
                scope: Scope::Entity,
                id: 9
            },
            StackPriority {
                level: -3,
                above_equals: true
            },
            NonZeroU32::new(3),
        ))
    );
    for (field, bad_value) in [
        ("variable", json!({"scope":"entity","id":0})),
        ("priority", json!({"level":128,"above_equals":true})),
        ("duration_frames", json!(0)),
        ("m_topSubgraphPlug", json!({"$":"Plug","links":[[0,false]]})),
    ] {
        let mut bad = data.clone();
        bad["graphs"][0]["nodes"][0]["fields"][field] = bad_value;
        let error = load(&bad).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("stack claim state in graph 42 at node 0")
        );
    }
    let mut missing = data.clone();
    missing["graphs"][0]["nodes"][0]["fields"]
        .as_object_mut()
        .unwrap()
        .remove("value");
    assert_eq!(
        load(&missing).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    data["authored_classes"] = json!([{"class":"authored.claim","behavior":"stack_claim_state"}]);
    let node = &mut data["graphs"][0]["nodes"][0];
    node["class"] = json!("authored.claim");
    node["server_only"] = json!(false);
    node["state_behavior"] = Value::Null;
    node["fields"]["variable"]["scope"] = json!("instance");
    let graphs = load(&data).unwrap();
    let claim = graphs.graph(42).unwrap().state(0).unwrap();
    assert_eq!(claim.class, "StateStackClaim");
    assert!(claim.server_only && !claim.client_only);
    assert_eq!(claim.stack_claim().unwrap().0.scope, Scope::Instance);
}

#[test]
fn track_entities_state_validates_child_bindings_after_loading_all_graphs() {
    let load = |data: &Value| GraphStore::from_json(&serde_json::to_vec(data).unwrap());
    let rejects = |data: &Value, expected: &str| {
        let error = load(data).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let message = error.to_string();
        assert!(message.contains("graph 42 at node 0"), "{message}");
        assert!(message.contains(expected), "{message}");
    };

    let mut data = fixture();
    let mut child = data["graphs"][0].clone();
    child["index"] = json!(0);
    data["graphs"][0]["states"][3] = Value::Null;
    let node = &mut data["graphs"][0]["nodes"][0];
    node["state"] = json!(0);
    node["server_only"] = json!(true);
    node["state_behavior"] = json!("track_entities");
    node["fields"] = json!({
        "targets": {"$": "STUConfigVarDynamic", "m_identifier": 3, "m_60DB8F99": false},
        "child_graph": 0,
        "target_variable": u32::MAX,
    });
    rejects(&data, "references missing child_graph 0");
    data["graphs"].as_array_mut().unwrap().push(child);

    let graphs = load(&data).unwrap();
    let node = graphs.graph(42).unwrap().state(0).unwrap();
    assert_eq!(node.class, "StateTrackEntities");
    assert_eq!(node.target_child_binding(), Some((0, u32::MAX)));
    assert!(node.is_state() && !node.is_networked());
    assert!(!node.tracks_room_actor_identity());
    assert_eq!(graphs.room_spatial_needs(), RoomSpatialNeeds::None);

    let mut room_actor = data.clone();
    room_actor["graphs"][0]["nodes"][0]["fields"]["identity"] = json!("room_actor");
    let graphs = load(&room_actor).unwrap();
    assert!(
        graphs
            .graph(42)
            .unwrap()
            .state(0)
            .unwrap()
            .tracks_room_actor_identity()
    );
    assert_eq!(graphs.room_spatial_needs(), RoomSpatialNeeds::Queries);

    for (field, invalid) in [
        ("targets", Value::Null),
        ("child_graph", json!(-1)),
        ("child_graph", json!(0.0)),
        ("child_graph", json!(u64::from(u32::MAX) + 1)),
        ("target_variable", json!(0)),
        ("target_variable", json!(true)),
        ("target_variable", json!(u64::from(u32::MAX) + 1)),
        ("identity", Value::Null),
        ("identity", json!(true)),
        ("identity", json!("unknown")),
    ] {
        let mut bad = data.clone();
        bad["graphs"][0]["nodes"][0]["fields"][field] = invalid;
        rejects(&bad, field);
    }
    let mut bad_scope = data.clone();
    bad_scope["graphs"][0]["nodes"][0]["client_only"] = json!(true);
    rejects(
        &bad_scope,
        "server-only and occupy its state slot exactly once",
    );

    let node = &mut data["graphs"][0]["nodes"][0];
    node["state_behavior"] = Value::Null;
    node["class"] = json!("StateTrackEntities");
    let graphs = load(&data).unwrap();
    assert!(
        graphs
            .graph(42)
            .unwrap()
            .state(0)
            .unwrap()
            .target_child_binding()
            .is_none()
    );

    data["authored_classes"] =
        json!([{"class": "authored.members", "behavior": "track_entities_state"}]);
    let node = &mut data["graphs"][0]["nodes"][0];
    node["class"] = json!("authored.members");
    node["server_only"] = json!(false);
    let graphs = load(&data).unwrap();
    let node = graphs.graph(42).unwrap().state(0).unwrap();
    assert_eq!(node.class, "StateTrackEntities");
    assert_eq!(node.target_child_binding(), Some((0, u32::MAX)));
    assert!(node.server_only && !node.client_only);
}

#[test]
fn dangling_link_report_preserves_unresolved_links_and_data_order() {
    let mut data = fixture();
    let links = &mut data["graphs"][0]["nodes"][0]["fields"]["entries"][0]["trigger"]["links"];
    *links = json!([
        [2, "input"],
        [null, "unresolved"],
        [3, "container"],
        [4, "empty slot"],
        [9, "outside table"],
    ]);
    let store = GraphStore::from_json(&serde_json::to_vec(&data).unwrap()).unwrap();
    let plug = "entries[0].trigger";
    assert_eq!(
        store.dangling_links().collect::<Vec<_>>(),
        [(3, 4), (4, 9)].map(|(link_index, target)| DanglingLink {
            graph: 42,
            source: 0,
            plug: plug.into(),
            link_index,
            target,
        })
    );
    let graph = store.graph(42).unwrap();
    assert_eq!(
        graph.node(0).unwrap().links(plug).collect::<Vec<_>>(),
        [
            (Some(2), "input"),
            (None, "unresolved"),
            (Some(3), "container"),
            (Some(4), "empty slot"),
            (Some(9), "outside table"),
        ]
    );
    assert_eq!(graph.owner_positions(), [0, 0]);
}

#[test]
fn builds_wire_slots_and_keeps_data_order_through_holes() {
    let store = GraphStore::from_json(&serde_json::to_vec(&fixture()).unwrap()).unwrap();
    let graph = store.graph(42).unwrap();
    assert_eq!(graph.owner_positions(), [0, 0]);
    assert_eq!(graph.remote_positions(), [0]);
    assert_eq!(graph.owner_slot(0), Some(0));
    assert_eq!(graph.owner_slot(3), Some(0));
    assert_eq!(graph.owner_slot(1), None);
    assert_eq!(graph.remote_slot(0), None);
    assert_eq!(graph.remote_slot(3), Some(0));
    assert_eq!(graph.presence_bit(42), Some(1));
    assert_eq!(graph.presence_bit(12), None);
    assert_eq!(graph.graph_refs(), BTreeSet::from([26, 43]));
    assert_eq!(graph.by_rid(6).unwrap().pos, 2);
    assert_eq!(graph.node_ref(&json!({"node": 2})).unwrap().rid, 6);
    assert!(graph.node(3).is_none());

    let node = graph.node(0).unwrap();
    let plug_path = "entries[0].trigger";
    assert_eq!(node.plugs().keys().next().unwrap(), plug_path);
    assert_eq!(
        node.links(plug_path).collect::<Vec<_>>(),
        [(Some(2), "input"), (None, "unknown")]
    );
    for invalid in [
        "entries[-1].trigger",
        "entries[0]x",
        ".entries[0]",
        "entries[1]",
    ] {
        assert_eq!(node.field(invalid), None);
    }
    assert_eq!(store.missing(), [43]);
    assert_eq!(
        store.bodies()[&0x0400_0000_0000_0001].graphs[0].graph,
        Some(42)
    );
    assert_eq!(
        store.entity_body(0x0400_0000_0000_0002).unwrap().name,
        "Fixture"
    );
    assert_eq!(
        store.mode_variables(0x0230_0000_0000_0018).unwrap(),
        &BTreeMap::from([
            (1, ModeValue::Bool(false)),
            (2, ModeValue::Integer(3)),
            (3, ModeValue::Asset(0x0d80_0000_0000_195f)),
        ])
    );
}

#[test]
fn reads_gzip_and_rejects_truncated_or_inconsistent_data() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(&serde_json::to_vec(&fixture()).unwrap())
        .unwrap();
    let bytes = encoder.finish().unwrap();
    assert!(
        GraphStore::from_gzip(bytes.as_slice())
            .unwrap()
            .graph(42)
            .is_some()
    );
    assert!(GraphStore::from_gzip(&bytes[..bytes.len() - 4]).is_err());
    let mut bad = fixture();
    bad["graphs"][0]["nodes"][0]["pos"] = json!(6);
    assert!(GraphStore::from_json(&serde_json::to_vec(&bad).unwrap()).is_err());
    bad["version"] = json!(2);
    assert!(GraphStore::from_json(&serde_json::to_vec(&bad).unwrap()).is_err());
}

#[test]
#[ignore = "requires a prepared 104319 state graph bundle"]
fn whole_retail_wire_index_matches_the_python_reference() {
    use sha2::{Digest, Sha256};
    let root = std::path::PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
    let store = GraphStore::load(root.join("data/game_graphs_174.json.gz")).unwrap();
    let mut digest = Sha256::new();
    fn sequence(digest: &mut Sha256, items: impl IntoIterator<Item = u64>) {
        let items: Vec<_> = items.into_iter().collect();
        digest.update((items.len() as u64).to_le_bytes());
        for item in items {
            digest.update(item.to_le_bytes());
        }
    }
    for index in store.graph_indexes() {
        let graph = store.graph(index).unwrap();
        sequence(
            &mut digest,
            [
                u64::from(index),
                u64::from(graph.items),
                u64::from(graph.header.nodes_bits),
                u64::from(graph.header.states_bits),
                u64::from(graph.header.remote_bits),
                u64::from(graph.header.sync_vars_bits),
                graph.nodes.len() as u64,
            ],
        );
        sequence(
            &mut digest,
            graph.owner_positions().iter().copied().map(u64::from),
        );
        sequence(
            &mut digest,
            graph.remote_positions().iter().copied().map(u64::from),
        );
        sequence(
            &mut digest,
            graph.presence_vars().flat_map(|(index, var)| {
                [
                    index as u64,
                    u64::from(var.0.unwrap()),
                    u64::from(var.1),
                    u64::from(var.2),
                ]
            }),
        );
        sequence(&mut digest, graph.graph_refs());
        sequence(
            &mut digest,
            graph.unknown_rids.iter().copied().map(u64::from),
        );
    }
    assert_eq!(store.bodies().len(), 32);
    let expected = match store.graphs.len() {
        373 => Some("f54fb85e91d33b669c73239ddc77fb0f8f7fa6e6d0f04b83532bc1f953a4ac7c"),
        405 => {
            assert_eq!(store.entities.len(), 8);
            assert_eq!(store.mode_variables.len(), 25);
            Some("eab09343964a53d44a53baa8d990ff9c2a3eea8922d9eb1927136fb7b661fc94")
        }
        699 => {
            assert_eq!(store.entities.len(), 6);
            assert_eq!(store.mode_variables.len(), 25);
            Some("585ab3b69f4eb0966dd755171b33b227f8eac7de595f6f5ec7392939c92229df")
        }
        700 => {
            assert_eq!(store.entities.len(), 6);
            assert_eq!(store.mode_variables.len(), 25);
            assert!(store.graph(0x0b92).is_some());
            assert_eq!(store.enemies.pairs.len(), 8);
            assert_eq!(store.enemies.entities.len(), 19);
            assert_eq!(
                store.enemy_pair(0x02e0_0000_0000_0175),
                Some(EnemyPair {
                    body: 0x0400_0000_0000_16be,
                    controller: 0x0400_0000_0000_16c0,
                })
            );
            for (definition, expected) in [
                (0x0400_0000_0000_16be, vec![0x0be2, 0x0c89, 0x0cb8, 0x0cbf]),
                (0x0400_0000_0000_16c0, vec![0x0c87, 0x0cf3]),
            ] {
                let roots =
                    crate::script_init::body_roots(store.enemy_body(definition).unwrap()).unwrap();
                assert_eq!(
                    roots.iter().map(|root| root.graph).collect::<Vec<_>>(),
                    expected
                );
                assert!(roots.iter().all(|root| store.graph(root.graph).is_some()));
            }
            Some("8834709ac62f67287938b1eb747a0039131abc73f6fd6568b008d8689c2d9c22")
        }
        count @ (736 | 793) => {
            assert!(store.entities.len() >= 6);
            if count == 793 {
                assert!(store.entities.len() >= 272);
            }
            assert!(store.mode_variables.len() >= 25);
            assert!(store.graph(0x0b92).is_some());
            assert_eq!(store.enemies.pairs.len(), 8);
            assert_eq!(store.enemies.entities.len(), 19);
            assert_eq!(
                store.enemy_pair(0x02e0_0000_0000_0175),
                Some(EnemyPair {
                    body: 0x0400_0000_0000_16be,
                    controller: 0x0400_0000_0000_16c0,
                })
            );
            for (definition, expected) in [
                (0x0400_0000_0000_16be, vec![0x0be2, 0x0c89, 0x0cb8, 0x0cbf]),
                (0x0400_0000_0000_16c0, vec![0x0c87, 0x0cf3]),
            ] {
                let roots =
                    crate::script_init::body_roots(store.enemy_body(definition).unwrap()).unwrap();
                assert_eq!(
                    roots.iter().map(|root| root.graph).collect::<Vec<_>>(),
                    expected
                );
                assert!(roots.iter().all(|root| store.graph(root.graph).is_some()));
            }
            None
        }
        count => panic!("no Python reference vector for the {count}-graph bundle"),
    };
    let actual = format!("{:x}", digest.finalize());
    if let Some(expected) = expected {
        assert_eq!(actual, expected);
    } else {
        assert_eq!(actual.len(), 64);
    }
}
