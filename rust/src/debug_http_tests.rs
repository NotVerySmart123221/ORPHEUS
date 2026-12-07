use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    sync::Arc,
};

use crate::{
    collision_cache::CollisionCache, collision_scene::CollisionScene,
    debug_geometry::DebugGeometry, debug_http::*, game_content::GameMap, game_debug::Snapshot,
    server::InspectorSceneGeometry,
};
use serde_json::{Value, json};

fn fixture_geometry() -> InspectorSceneGeometry {
    let cache = CollisionCache {
        header: serde_json::from_value(json!({
            "meshes": [], "hulls": 0, "models": 0, "placements": 0, "identifiers": [],
        }))
        .unwrap(),
        meshes: vec![],
        hulls: vec![],
        models: vec![],
        placements: vec![],
    };
    InspectorSceneGeometry(DebugGeometry::new(
        &GameMap::practice_range(),
        "fixture.col".into(),
        0x18,
        Arc::new(CollisionScene::movement_probe(&cache, &BTreeSet::new()).unwrap()),
        None,
    ))
}

fn request(addr: SocketAddr, raw: &str) -> String {
    let mut socket = TcpStream::connect(addr).unwrap();
    socket.set_read_timeout(Some(REQUEST_TIMEOUT)).unwrap();
    socket.write_all(raw.as_bytes()).unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    response
}

#[test]
fn serves_loopback_assets_geometry_and_live_state() {
    let mut http = DebugHttp::bind(0, fixture_geometry(), || {
        Ok(Snapshot {
            tick: 42,
            rooms: Vec::new(),
            truncated: false,
            control_enabled: false,
            timing: None,
            ai_policy: None,
            faults: vec![crate::game_debug::RoomFault {
                room: "00000000000000050000000000000008".into(),
                stage: "finish_tick",
                connection: None,
                tick: 41,
                reason: "panic",
            }],
        })
    })
    .unwrap();
    let addr = http.addr();
    assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);

    let response = request(addr, &format!("GET / HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(response.contains("Content-Security-Policy:"));
    assert!(response.contains("Cache-Control: no-store"));
    assert!(response.contains("ORPHEUS"));

    for path in ["/debug.css", "/debug.js"] {
        let response = request(
            addr,
            &format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n"),
        );
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    }
    for (route, expected) in [
        (
            "geometry",
            json!({"map": "0800000000000688", "origin_source": "first-player-spawn"}),
        ),
        (
            "state",
            json!({"tick": 42, "rooms": [], "truncated": false,
                "faults": [{"room": "00000000000000050000000000000008",
                    "stage": "finish_tick", "connection": null,
                    "tick": 41, "reason": "panic"}]}),
        ),
    ] {
        let response = request(
            addr,
            &format!(
                "GET /api/debug/v1/{route} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\n\r\n"
            ),
        );
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.contains("Content-Type: application/json"));
        let (_, body) = response.split_once("\r\n\r\n").unwrap();
        let body: Value = serde_json::from_str(body).unwrap();
        for (field, expected) in expected.as_object().unwrap() {
            assert_eq!(&body[field], expected);
        }
    }

    http.stop().unwrap();
    assert!(TcpStream::connect(addr).is_err());
    http.stop().unwrap();
}

#[test]
fn serves_requested_geometry_and_rejects_invalid_regions() {
    let http = DebugHttp::bind(0, fixture_geometry(), || -> io::Result<Snapshot> {
        unreachable!()
    })
    .unwrap();
    let addr = http.addr();
    let query = |parameters| {
        request(
            addr,
            &format!("GET /api/debug/v1/geometry?{parameters} HTTP/1.1\r\nHost: {addr}\r\n\r\n"),
        )
    };
    let response = query("half_extent=2&center=200,18,-4");
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let sample = serde_json::from_str::<Value>(body).unwrap();
    assert_eq!(sample["origin"], json!([200.0, 18.0, -4.0]));
    assert_eq!(sample["origin_source"], "requested-center");
    assert_eq!(sample["bounds"]["min"], json!([198.0, 16.0, -6.0]));
    assert_eq!(sample["bounds"]["max"], json!([202.0, 20.0, -2.0]));
    assert_eq!(sample["sources"]["movement_cache"], "fixture.col");
    assert_eq!(
        sample["truncated"],
        json!({"triangles": false, "proxies": false})
    );

    for parameters in [
        "",
        "center=0,0,0",
        "center=0,0&half_extent=2",
        "center=0,0,0,0&half_extent=2",
        "center=0,0,0&half_extent=NaN",
        "center=0,inf,0&half_extent=2",
        "center=0,0,-65537&half_extent=2",
        "center=0,0,0&half_extent=0.5",
        "center=0,0,0&half_extent=17",
        "center=0,0,0&half_extent=2&center=1,1,1",
        "center=0,0,0&half_extent=2&half_extent=3",
        "center=0,0,0&half_extent=oops&half_extent=3",
        "center=0,0,0&half_extent=2&extra=1",
    ] {
        let response = query(parameters);
        assert!(
            response.starts_with("HTTP/1.1 400 "),
            "{parameters}: {response}"
        );
    }
    let overlong = format!(
        "center=0,0,0&half_extent=2.{}",
        "0".repeat(MAX_REGION_QUERY_BYTES)
    );
    assert!(query(&overlong).starts_with("HTTP/1.1 400 "));
}

#[test]
fn caps_request_bytes_and_header_count() {
    let http = DebugHttp::bind(0, fixture_geometry(), || -> io::Result<Snapshot> {
        unreachable!()
    })
    .unwrap();
    let addr = http.addr();
    let mut request_line = format!("GET / HTTP/1.1\r\nHost: {addr}\r\nLong: ");
    request_line.push_str(&"x".repeat(MAX_REQUEST_BYTES - request_line.len()));
    let too_many = format!(
        "GET / HTTP/1.1\r\nHost: {addr}\r\n{}\r\n",
        "X: x\r\n".repeat(32)
    );
    for raw in [request_line, too_many] {
        let response = request(addr, &raw);
        assert!(response.starts_with("HTTP/1.1 431"), "{response}");
    }
}

#[test]
fn refuses_untrusted_requests_and_hides_snapshot_errors() {
    let http = DebugHttp::bind(0, fixture_geometry(), || {
        Err::<Snapshot, _>(io::Error::other("private simulation error"))
    })
    .unwrap();
    let addr = http.addr();
    let cases = [
        (format!("POST / HTTP/1.1\r\nHost: {addr}\r\n\r\n"), "405"),
        ("GET / HTTP/1.1\r\nHost: example.test\r\n\r\n".into(), "400"),
        (
            format!("GET / HTTP/1.1\r\nHost: {addr}\r\nHost: {addr}\r\n\r\n"),
            "400",
        ),
        (
            format!("GET / HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://example.test\r\n\r\n"),
            "400",
        ),
        (
            format!("GET / HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 1\r\n\r\n"),
            "400",
        ),
        (
            format!("GET / HTTP/1.1\r\nHost: {addr}\r\nTransfer-Encoding: chunked\r\n\r\n"),
            "400",
        ),
        (
            format!("GET /unknown HTTP/1.1\r\nHost: {addr}\r\n\r\n"),
            "404",
        ),
        (
            format!("GET /api/debug/v1/state HTTP/1.1\r\nHost: {addr}\r\n\r\n"),
            "503",
        ),
    ];
    for (raw, status) in cases {
        let response = request(addr, &raw);
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status}")),
            "{response}"
        );
        assert!(!response.contains("private simulation error"));
    }
}

#[test]
fn serves_physics_navigation_and_script_overlays_read_only() {
    use crate::game_debug::{
        Actor, ActorKind, DebugBotRoute, DebugContactNormal, DebugGroundProbe, DebugRay,
        DebugSpawnCandidate, EntityScriptSnapshot, NavigationOverlay, NavigationTruncation,
        PhysicsOverlay, PhysicsTruncation, Room, ScriptDiagnosticSite, ScriptInstanceSummary,
        ScriptNodeObservation, ScriptNodeObservations, ScriptStateSummary, ScriptVarSummary,
    };

    let http = DebugHttp::bind(0, fixture_geometry(), || {
        Ok(Snapshot {
            tick: 99,
            rooms: vec![Room {
                id: "00000000000000050000000000000008".into(),
                map: "0800000000000688".into(),
                name: "Practice Range".into(),
                actors: vec![Actor {
                    entity: 0xc000_1000,
                    generation: None,
                    kind: ActorKind::Bot,
                    team: 1,
                    position: [1.0, 0.0, 2.0],
                    velocity: [0.0; 3],
                    alive: true,
                    health: Some(200.0),
                    script_active: true,
                    last_contact_clip: None,
                }],
                encounter: None,
                ai_generation: Some(1),
                control: None,
                physics: Some(PhysicsOverlay {
                    rays: vec![DebugRay {
                        tick: 99,
                        source: 0xa000_0001,
                        kind: "hitscan",
                        origin: [0.0, 1.5, 0.0],
                        end: [1.0, 1.5, 2.0],
                        hit: "actor",
                        target: Some(0xc000_1000),
                        critical: true,
                        surface: None,
                        script: None,
                    }],
                    contact_normals: vec![DebugContactNormal {
                        tick: 99,
                        entity: 0xa000_0001,
                        point: [0.0, 0.0, 1.0],
                        normal: [0.0, 0.0, -1.0],
                    }],
                    ground_probes: vec![DebugGroundProbe {
                        tick: 99,
                        entity: 0xa000_0001,
                        origin: [0.0, 0.1, 0.0],
                        hit: Some([0.0, 0.0, 0.0]),
                        normal: Some([0.0, 1.0, 0.0]),
                        grounded: true,
                        non_ground_under: false,
                    }],
                    truncated: PhysicsTruncation::default(),
                }),
                navigation: Some(NavigationOverlay {
                    routes: vec![DebugBotRoute {
                        entity: 0xc000_1000,
                        kind: "patrol",
                        patrol_index: Some(0),
                        waypoints: vec![[1.0, 0.0, 2.0], [4.0, 0.0, 2.0]],
                        target: Some([4.0, 0.0, 2.0]),
                        target_entity: None,
                        path: Vec::new(),
                        truncated: false,
                    }],
                    spawn_candidates: vec![DebugSpawnCandidate {
                        tick: 99,
                        instance: 2,
                        state: 11,
                        origin: [70.0, 12.0, -100.0],
                        candidate: [72.0, 12.0, -98.0],
                        accepted: true,
                        landed: Some([72.0, 12.0, -98.0]),
                    }],
                    truncated: NavigationTruncation::default(),
                }),
                scripts: [
                    Some(ScriptNodeObservations {
                        sites: vec![
                            ScriptNodeObservation {
                                graph: 42,
                                node: 0,
                                client_scope_skipped: false,
                            },
                            ScriptNodeObservation {
                                graph: 42,
                                node: 3,
                                client_scope_skipped: true,
                            },
                        ],
                        truncated: true,
                    }),
                    Some(ScriptNodeObservations {
                        sites: Vec::new(),
                        truncated: false,
                    }),
                    None,
                ]
                .into_iter()
                .enumerate()
                .map(|(index, node_observations)| EntityScriptSnapshot {
                    entity: 0xa000_0001 + index as u32,
                    kind: "player",
                    now_ms: 1584,
                    unknowns_policy: crate::script_init::UnknownsPolicy::Refuse,
                    diagnostics: 6,
                    tolerated_unknowns: 0,
                    registration_rejections: 1,
                    registration_rejection_sites: vec![ScriptDiagnosticSite {
                        graph: 42,
                        node: Some(3),
                    }],
                    unsupported_nodes: 2,
                    node_observations,
                    instances: vec![ScriptInstanceSummary {
                        id: 1,
                        graph: "0x0043".into(),
                        parent: None,
                        active_states: vec![ScriptStateSummary {
                            raw: 6,
                            kind: "Ability",
                            activation: 1,
                            start_ms: 1500,
                            flags: Some(7),
                        }],
                        states_truncated: false,
                        variables: vec![ScriptVarSummary {
                            id: 61,
                            value: "1.000".into(),
                            resolved: true,
                        }],
                        variables_truncated: false,
                    }],
                    instances_truncated: false,
                    variables: Vec::new(),
                    variables_truncated: false,
                })
                .collect(),
                scripts_truncated: true,
                workshop: None,
                lua_mods: Vec::new(),
            }],
            truncated: false,
            control_enabled: false,
            timing: None,
            ai_policy: None,
            faults: Vec::new(),
        })
    })
    .unwrap();
    let addr = http.addr();

    let index = request(addr, &format!("GET / HTTP/1.1\r\nHost: {addr}\r\n\r\n"));
    assert!(index.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(index.contains("id=\"physics\""));
    assert!(index.contains("id=\"navigation\""));
    assert!(index.contains("id=\"vm-panel\""));

    let js = request(
        addr,
        &format!("GET /debug.js HTTP/1.1\r\nHost: {addr}\r\n\r\n"),
    );
    assert!(js.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(js.contains("renderScripts"));
    assert!(js.contains("drawPhysicsOverlay"));

    let state_res = request(
        addr,
        &format!("GET /api/debug/v1/state HTTP/1.1\r\nHost: {addr}\r\n\r\n"),
    );
    assert!(state_res.starts_with("HTTP/1.1 200 OK\r\n"));
    let (_, body) = state_res.split_once("\r\n\r\n").unwrap();
    let state_json: Value = serde_json::from_str(body).unwrap();
    assert_eq!(state_json["rooms"][0]["physics"]["rays"][0]["hit"], "actor");
    assert!(
        state_json["rooms"][0]["physics"]["rays"][0]
            .get("script")
            .is_none()
    );
    assert_eq!(
        state_json["rooms"][0]["navigation"]["spawn_candidates"][0]["accepted"],
        true
    );
    assert_eq!(
        state_json["rooms"][0]["scripts"][0]["instances"][0]["active_states"][0]["flags"],
        7
    );
    let script = &state_json["rooms"][0]["scripts"][0];
    assert_eq!(script["diagnostics"], 6);
    assert_eq!(script["registration_rejections"], 1);
    assert_eq!(
        script["registration_rejection_sites"],
        serde_json::json!([{"graph": 42, "node": 3}])
    );
    assert_eq!(script["unsupported_nodes"], 2);
    assert_eq!(
        script["node_observations"],
        serde_json::json!({
            "sites": [
                {"graph": 42, "node": 0, "client_scope_skipped": false},
                {"graph": 42, "node": 3, "client_scope_skipped": true}
            ],
            "truncated": true
        })
    );
    let scripts = &state_json["rooms"][0]["scripts"];
    assert_eq!(
        scripts[1]["node_observations"],
        serde_json::json!({"sites": [], "truncated": false})
    );
    assert_eq!(scripts[2].get("node_observations"), Some(&Value::Null));
    assert_eq!(state_json["rooms"][0]["scripts_truncated"], true);

    let denied = request(
        addr,
        &format!("POST /api/debug/v1/state HTTP/1.1\r\nHost: {addr}\r\n\r\n"),
    );
    assert!(denied.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
    assert!(denied.contains("Allow: GET\r\n"));

    let control_get_disabled = request(
        addr,
        &format!(
            "GET /api/debug/v1/rooms/00000000000000050000000000000008/control HTTP/1.1\r\nHost: {addr}\r\n\r\n"
        ),
    );
    assert!(control_get_disabled.starts_with("HTTP/1.1 404 Not Found\r\n"));

    let control_post_disabled = request(
        addr,
        &format!(
            "POST /api/debug/v1/rooms/00000000000000050000000000000008/control HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Origin: http://{addr}\r\n\
             Content-Type: application/json\r\n\
             Content-Length: 18\r\n\r\n\
             {{\"action\":\"pause\"}}"
        ),
    );
    assert!(control_post_disabled.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
    assert!(control_post_disabled.contains("Allow: GET\r\n"));
}

#[test]
fn serves_opt_in_room_control_post_and_rejects_untrusted_mutations() {
    use std::sync::Mutex;

    let calls = Arc::new(Mutex::new(Vec::<([u64; 2], RoomControlCommand)>::new()));
    let recorded = Arc::clone(&calls);
    let mut http = DebugHttp::bind_with_control(
        0,
        fixture_geometry(),
        || {
            Ok(Snapshot {
                tick: 120,
                rooms: Vec::new(),
                truncated: false,
                control_enabled: true,
                timing: None,
                ai_policy: None,
                faults: Vec::new(),
            })
        },
        move |id, command| {
            recorded.lock().unwrap().push((id, command));
            match (id, command) {
                ([0, 1], _) => Err(io::Error::new(io::ErrorKind::NotFound, "missing room")),
                ([0, 2], _) => Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unpaused room cannot step",
                )),
                ([0, 3], _) => Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "control disabled",
                )),
                ([0, 4], _) => Err(io::Error::new(io::ErrorKind::WouldBlock, "worker busy")),
                ([0, 5], _) => Err(io::Error::other("private worker failure")),
                _ => Ok(RoomControlStatus {
                    paused: !matches!(command, RoomControlCommand::Resume),
                    pending_steps: match command {
                        RoomControlCommand::Step(steps) => steps,
                        _ => 0,
                    },
                    sim_tick: 120,
                    stepped_ticks: 3,
                    max_step_budget: MAX_DEBUG_STEP_BUDGET,
                }),
            }
        },
    )
    .unwrap();
    let addr = http.addr();
    let room_hex = "00000000000000050000000000000008";
    let post = |path: &str, body: &str| {
        request(
            addr,
            &format!(
                "POST {path} HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: application/json; charset=utf-8\r\n\
                 Content-Length: {}\r\n\r\n\
                 {body}",
                body.len()
            ),
        )
    };

    // Read-only GET on /control is strictly refused with 405 Allow: POST and never mutates.
    let get_control = request(
        addr,
        &format!("GET /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\nHost: {addr}\r\n\r\n"),
    );
    assert!(get_control.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
    assert!(get_control.contains("Allow: POST\r\n"));
    assert!(calls.lock().unwrap().is_empty());

    for (payload, expected_cmd, expected_paused, expected_pending) in [
        ("{\"action\":\"pause\"}", RoomControlCommand::Pause, true, 0),
        (
            "{\"action\":\"step\"}",
            RoomControlCommand::Step(1),
            true,
            1,
        ),
        (
            "{\"action\":\"step\",\"steps\":5}",
            RoomControlCommand::Step(5),
            true,
            5,
        ),
        (
            "{\"action\":\"resume\"}",
            RoomControlCommand::Resume,
            false,
            0,
        ),
    ] {
        let response = post(&format!("/api/debug/v1/rooms/{room_hex}/control"), payload);
        assert!(
            response.starts_with("HTTP/1.1 200 OK\r\n"),
            "{payload}: {response}"
        );
        let (_, body) = response.split_once("\r\n\r\n").unwrap();
        let status: Value = serde_json::from_str(body).unwrap();
        assert_eq!(status["paused"], expected_paused);
        assert_eq!(status["pending_steps"], expected_pending);
        assert_eq!(status["sim_tick"], 120);
        assert_eq!(status["max_step_budget"], MAX_DEBUG_STEP_BUDGET);
        assert_eq!(calls.lock().unwrap().pop(), Some(([5, 8], expected_cmd)));
    }

    // Rejected mutation requests must never reach the control handler.
    let before_rejections = calls.lock().unwrap().len();
    let oversized_body = format!("{{\"action\":\"{}\"}}", "a".repeat(MAX_CONTROL_BODY_BYTES));
    let invalid_cases = [
        // Missing Origin header (CSRF guard)
        (
            format!(
                "POST /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: 18\r\n\r\n\
                 {{\"action\":\"pause\"}}"
            ),
            "400",
        ),
        // Wrong Origin header
        (
            format!(
                "POST /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://127.0.0.1:1\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: 18\r\n\r\n\
                 {{\"action\":\"pause\"}}"
            ),
            "400",
        ),
        // Wrong Content-Type
        (
            format!(
                "POST /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: text/plain\r\n\
                 Content-Length: 18\r\n\r\n\
                 {{\"action\":\"pause\"}}"
            ),
            "415",
        ),
        // Missing Content-Length
        (
            format!(
                "POST /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: application/json\r\n\r\n"
            ),
            "400",
        ),
        // Oversized payload (> 256 bytes)
        (
            format!(
                "POST /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: {}\r\n\r\n\
                 {oversized_body}",
                oversized_body.len()
            ),
            "413",
        ),
        // Trailing bytes past Content-Length
        (
            format!(
                "POST /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: 18\r\n\r\n\
                 {{\"action\":\"pause\"}}EXTRA"
            ),
            "400",
        ),
        // Unknown JSON fields / invalid action / out-of-range steps
        (
            format!(
                "POST /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: 28\r\n\r\n\
                 {{\"action\":\"pause\",\"extra\":1}}"
            ),
            "400",
        ),
        (
            format!(
                "POST /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: 28\r\n\r\n\
                 {{\"action\":\"pause\",\"steps\":1}}"
            ),
            "400",
        ),
        (
            format!(
                "POST /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: 27\r\n\r\n\
                 {{\"action\":\"step\",\"steps\":0}}"
            ),
            "400",
        ),
        (
            format!(
                "POST /api/debug/v1/rooms/{room_hex}/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: 28\r\n\r\n\
                 {{\"action\":\"step\",\"steps\":61}}"
            ),
            "400",
        ),
        // Malformed room hex ID
        (
            format!(
                "POST /api/debug/v1/rooms/not-a-valid-hex-id/control HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: 18\r\n\r\n\
                 {{\"action\":\"pause\"}}"
            ),
            "400",
        ),
        // POST to read-only route
        (
            format!(
                "POST /api/debug/v1/state HTTP/1.1\r\n\
                 Host: {addr}\r\n\
                 Origin: http://{addr}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: 18\r\n\r\n\
                 {{\"action\":\"pause\"}}"
            ),
            "405",
        ),
    ];
    for (raw, expected_status) in invalid_cases {
        let response = request(addr, &raw);
        assert!(
            response.starts_with(&format!("HTTP/1.1 {expected_status} ")),
            "expected {expected_status}, got {response}"
        );
    }
    assert_eq!(calls.lock().unwrap().len(), before_rejections);

    // Verify error mapping and private diagnostic redaction.
    for (low, expected_status) in [
        (1_u64, "404 Not Found"),
        (2_u64, "400 Bad Request"),
        (3_u64, "403 Forbidden"),
        (4_u64, "429 Too Many Requests"),
        (5_u64, "503 Service Unavailable"),
    ] {
        let id_hex = format!("{:016X}{:016X}", 0_u64, low);
        let response = post(
            &format!("/api/debug/v1/rooms/{id_hex}/control"),
            "{\"action\":\"pause\"}",
        );
        assert!(
            response.starts_with(&format!("HTTP/1.1 {expected_status}\r\n")),
            "{id_hex}: {response}"
        );
        assert!(!response.contains("private worker failure"));
    }

    http.stop().unwrap();
}

#[test]
fn collision_compare_route_returns_json_and_rejects_invalid_queries() {
    let map = GameMap::practice_range();
    let ground = Arc::new(
        crate::collision_scene::CollisionScene::movement_probe(
            &crate::collision_cache::CollisionCache {
                header: serde_json::from_value(serde_json::json!({
                    "meshes": [], "hulls": 0, "models": 0, "placements": 0, "identifiers": [],
                }))
                .unwrap(),
                meshes: vec![],
                hulls: vec![],
                models: vec![],
                placements: vec![],
            },
            &std::collections::BTreeSet::new(),
        )
        .unwrap(),
    );
    let geometry = InspectorSceneGeometry(DebugGeometry::new(
        &map,
        "0688.col".into(),
        0x18,
        ground,
        None,
    ));
    let mut http = DebugHttp::bind(0, geometry, || {
        Ok(Snapshot {
            tick: 0,
            rooms: vec![],
            truncated: false,
            control_enabled: false,
            timing: None,
            ai_policy: None,
            faults: vec![],
        })
    })
    .unwrap();
    let addr = http.addr();
    let ok = request(
        addr,
        &format!(
            "GET /api/debug/v1/collision-compare?origin=0,1,0&direction=0,0,1&length=10&mask=0x18 HTTP/1.1\r\nHost: {addr}\r\n\r\n"
        ),
    );
    assert!(ok.starts_with("HTTP/1.1 200 OK\r\n"), "{ok}");
    assert!(ok.contains("\"contacts_available\":false"), "{ok}");

    let bad = request(
        addr,
        &format!(
            "GET /api/debug/v1/collision-compare?origin=0,1,0&direction=0,0,0&length=10 HTTP/1.1\r\nHost: {addr}\r\n\r\n"
        ),
    );
    assert!(bad.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{bad}");
    http.stop().unwrap();
}

fn empty_snapshot() -> Snapshot {
    Snapshot {
        tick: 0,
        rooms: Vec::new(),
        truncated: false,
        control_enabled: false,
        timing: None,
        ai_policy: None,
        faults: Vec::new(),
    }
}

#[test]
fn host_console_enforces_security_boundaries_and_executes_all_five_endpoints() {
    // 1. Without --debug-control (bind without host console), /api/control/* returns 403 Forbidden.
    let readonly = DebugHttp::bind(0, fixture_geometry(), || Ok(empty_snapshot())).unwrap();
    let addr = readonly.addr();
    let req = format!(
        "POST /api/control/reload-mods HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Origin: http://{addr}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: 2\r\n\r\n{{}}"
    );
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).unwrap();
    assert!(
        resp.starts_with("HTTP/1.1 403 Forbidden"),
        "expected 403 when --debug-control is off, got: {resp}"
    );
    drop(readonly);

    // 2. With --debug-control enabled, cross-site Sec-Fetch-Site is rejected with 403,
    // wrong Content-Type is rejected with 415, and all 5 endpoints succeed with 200 OK.
    let server = DebugHttp::bind_with_host_console(
        0,
        fixture_geometry(),
        || Ok(empty_snapshot()),
        |_, _| Err(io::Error::new(io::ErrorKind::NotFound, "no room")),
        |action| match action {
            HostConsoleAction::Broadcast { message } => Ok(HostConsoleReply {
                ok: true,
                action: "broadcast",
                detail: message,
            }),
            HostConsoleAction::Kick { entity } => Ok(HostConsoleReply {
                ok: true,
                action: "kick",
                detail: format!("{entity}"),
            }),
            HostConsoleAction::ClearBots => Ok(HostConsoleReply {
                ok: true,
                action: "clear-bots",
                detail: "cleared".into(),
            }),
            HostConsoleAction::MatchControl { time_scale, phase } => Ok(HostConsoleReply {
                ok: true,
                action: "match",
                detail: format!("{time_scale:?}:{phase:?}"),
            }),
            HostConsoleAction::ReloadMods => Ok(HostConsoleReply {
                ok: true,
                action: "reload-mods",
                detail: "reloaded".into(),
            }),
        },
    )
    .unwrap();
    let addr = server.addr();

    let send = |path: &str, extra_headers: &str, content_type: &str, body: &str| -> String {
        let req = format!(
            "POST {path} HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Origin: http://{addr}\r\n\
             {extra_headers}\
             Content-Type: {content_type}\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    };

    // Cross-site Sec-Fetch-Site rejected
    let cross = send(
        "/api/control/reload-mods",
        "Sec-Fetch-Site: cross-site\r\n",
        "application/json",
        "{}",
    );
    assert!(cross.starts_with("HTTP/1.1 403 Forbidden"), "got: {cross}");

    // Wrong Content-Type rejected
    let wrong_ct = send(
        "/api/control/reload-mods",
        "Sec-Fetch-Site: same-origin\r\n",
        "text/plain",
        "{}",
    );
    assert!(
        wrong_ct.starts_with("HTTP/1.1 415 Unsupported Media Type"),
        "got: {wrong_ct}"
    );

    // All 5 valid Host Console endpoints
    for (path, body, expected_action) in [
        (
            "/api/control/broadcast",
            r#"{"message":"Hello"}"#,
            "broadcast",
        ),
        ("/api/control/kick", r#"{"entity":42}"#, "kick"),
        ("/api/control/clear-bots", r#"{}"#, "clear-bots"),
        (
            "/api/control/match",
            r#"{"time_scale":0.5,"phase":"active"}"#,
            "match",
        ),
        ("/api/control/reload-mods", r#"{}"#, "reload-mods"),
    ] {
        let ok = send(
            path,
            "Sec-Fetch-Site: same-origin\r\n",
            "application/json",
            body,
        );
        assert!(ok.starts_with("HTTP/1.1 200 OK"), "{path} failed: {ok}");
        let (_, json_body) = ok.split_once("\r\n\r\n").unwrap();
        let parsed: Value = serde_json::from_str(json_body).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["action"], expected_action);
    }
}
