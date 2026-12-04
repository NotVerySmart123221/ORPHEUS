use super::*;

pub(super) fn attach_room_scripts(
    rooms: &mut [Json],
    parsed: &ParsedMap,
    def_cache: &DefCache,
) -> Result<()> {
    for room in rooms {
        let placeable = room
            .get("placeable")
            .and_then(Json::as_u64)
            .ok_or_else(|| asset_error("room placement missing placeable index"))?
            as u32;
        let offset = placeable
            .checked_sub(parsed.first_entity)
            .map(|o| o as usize)
            .filter(|&o| o < parsed.entities.len())
            .ok_or_else(|| asset_error(format!("room placement {placeable} has no map entity")))?;
        let entity = &parsed.entities[offset];
        let def_idx = (entity.definition & 0xFFFF_FFFF) as u32;
        let mut bindings: BTreeMap<u32, BTreeMap<u32, Json>> = def_cache
            .script_bindings
            .get(&def_idx)
            .cloned()
            .unwrap_or_default();
        for comp in &entity.components {
            let Some(root) = comp.root() else {
                continue;
            };
            if root.class != STU_STATESCRIPT_INSTANCE_DATA {
                continue;
            }
            if let Some(Value::Array(graphs)) = root.get("m_6D10093E") {
                for graph_val in graphs {
                    if let Some((g_idx, vars)) = extract_room_binding(comp, graph_val) {
                        bindings.entry(g_idx).or_default().extend(vars);
                    }
                }
            }
        }
        let script_rows: Vec<Json> = bindings
            .into_iter()
            .map(|(graph, vars)| {
                let mut map = Map::new();
                for (k, v) in vars {
                    map.insert(k.to_string(), v);
                }
                json!({ "graph": graph, "variables": Json::Object(map) })
            })
            .collect();
        let tags: BTreeSet<u64> = target_tags(&entity.components)
            .into_iter()
            .map(|t| TAG_TYPE_PREFIX | u64::from(t))
            .collect();
        let obj = room
            .as_object_mut()
            .ok_or_else(|| asset_error("room placement must be a JSON object"))?;
        obj.insert("script_bindings".into(), Json::Array(script_rows));
        obj.insert(
            "target_tags".into(),
            json!(tags.into_iter().collect::<Vec<_>>()),
        );
    }
    Ok(())
}

pub(super) fn collect_objective_placement_graphs(
    entry: &Map<String, Json>,
    parsed: &ParsedMap,
    def_cache: &DefCache,
    roots: &mut BTreeSet<u32>,
) {
    let mut placements = BTreeSet::new();
    for (field, val) in entry {
        if field == "objectives" || field.ends_with("_room_placeables") || field.ends_with("_rail")
        {
            if let Some(rows) = val.as_array() {
                for row in rows {
                    if let Some(p) = row.get("placeable").and_then(Json::as_u64) {
                        placements.insert(p as u32);
                    }
                }
            }
        }
    }
    for placeable in placements {
        let Some(offset) = placeable.checked_sub(parsed.first_entity) else {
            continue;
        };
        let Some(entity) = parsed.entities.get(offset as usize) else {
            continue;
        };
        let def_idx = (entity.definition & 0xFFFF_FFFF) as u32;
        if let Some(bindings) = def_cache.script_bindings.get(&def_idx) {
            roots.extend(bindings.keys().copied());
        }
        for &graph in graph_vars(&entity.components).keys() {
            roots.insert(graph);
        }
    }
}

pub(super) fn practice_room_placeables(parsed: &ParsedMap) -> (Vec<Json>, Vec<u32>, Option<Json>) {
    let mut out = Vec::new();
    let mut scene_placeables = Vec::new();
    let mut console = None;
    for (number, entity) in parsed.entities.iter().enumerate() {
        if entity.client_id != 0 {
            continue;
        }
        let graphs = graph_vars(&entity.components);
        let def = (entity.definition & 0xFFFF_FFFF) as u32;
        let flat = parsed.first_entity + number as u32;
        if def == 0x0516 {
            scene_placeables.push(flat);
        } else if def == 0x3963 && console.is_none() {
            console = Some(json!({
                "placeable": flat,
                "position": [
                    f64::from(entity.position[0]),
                    f64::from(entity.position[1]),
                    f64::from(entity.position[2]),
                ],
            }));
        }
        if matches!(def, 0x1307 | 0x130C | 0x1225) {
            out.push(json!({
                "placeable": flat,
                "kind": "restricted_sign",
                "rooms": [[0, 0]],
                "viewers": [0],
            }));
        } else if graphs.contains_key(&ROOM_VISIBILITY_GRAPH) {
            out.push(json!({
                "placeable": flat,
                "kind": "overlay",
                "rooms": [[0, 0]],
                "viewers": [0],
            }));
        } else if graphs.contains_key(&ROOM_BARRIER_GRAPH) {
            out.push(json!({
                "placeable": flat,
                "kind": "barrier",
                "rooms": [[0, 0]],
            }));
        } else if graphs.contains_key(&SPAWN_DOOR_GRAPH) {
            out.push(json!({
                "placeable": flat,
                "kind": "door",
                "rooms": [[0, 0]],
            }));
        }
    }
    (out, scene_placeables, console)
}

#[derive(Clone)]
pub(super) struct RoomCandidate {
    pub(super) placeable: u32,
    pub(super) tags: Vec<u32>,
    pub(super) graphs: HashMap<u32, HashMap<u32, Option<String>>>,
}

pub(super) fn build_map_entry(
    header: &MapHeader,
    parsed: &ParsedMap,
    def_cache: &DefCache,
    mode_ids: &BTreeMap<u32, Vec<u64>>,
    models: Option<&HashMap<u32, u32>>,
    model_bytes: Option<&HashMap<u32, Vec<u8>>>,
) -> Result<Map<String, Json>> {
    let index = header.map;
    let base = parsed.first_entity;
    let entities = &parsed.entities;
    let control = header.modes.contains(&CONTROL_MODE);
    let capture = header
        .modes
        .iter()
        .any(|m| matches!(*m, ASSAULT_MODE | HYBRID_MODE | CONTROL_MODE));
    let hybrid = header.modes.contains(&HYBRID_MODE);

    let mut placeables: Vec<u32> = Vec::new();
    let mut identifiers: Map<String, Json> = Map::new();
    let mut mirrored: Vec<u32> = Vec::new();
    let mut spawns: Vec<Map<String, Json>> = Vec::new();
    let mut objectives: Vec<Map<String, Json>> = Vec::new();
    let mut health_packs: Vec<Json> = Vec::new();
    let mut room_candidates: Vec<RoomCandidate> = Vec::new();
    let mut outline_candidates: HashSet<u32> = HashSet::new();
    let mut debris_targets: Vec<[f32; 3]> = Vec::new();
    let mut defense_tags: HashMap<u32, Vec<i64>> = HashMap::new();
    let mut attack_tags: HashMap<u32, Vec<i64>> = HashMap::new();
    let mut payload_gate: Option<u32> = None;
    let mut waypoint_vars: HashMap<u32, HashMap<u32, Option<String>>> = HashMap::new();
    let mut impact_stages: HashMap<u32, i64> = HashMap::new();

    for (number, entity) in entities.iter().enumerate() {
        let flat = base + number as u32;
        let def_idx = (entity.definition & 0xFFFF_FFFF) as u32;
        let found = def_cache.components.get(&def_idx);
        let graphs = graph_vars(&entity.components);
        let tags = target_tags(&entity.components);

        if hybrid && entity.definition == 0x0400_0000_0000_0176 && tags.contains(&0x0389) {
            debris_targets.push(entity.position);
        }
        if let Some(wv) = graphs.get(&PAYLOAD_WAYPOINT_GRAPH) {
            waypoint_vars.insert(flat, wv.clone());
        }
        if capture && graphs.contains_key(&POINT_OUTLINE_GRAPH) && entity.client_id == 0 {
            outline_candidates.insert(flat);
        }

        if let Some(values) = graphs.get(&OBJECTIVE_GRAPH) {
            let order = get_str(values, 0x2934)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let defense = get_str(values, 0x2935).and_then(ref_index);
            let attack = get_str(values, 0x2936).and_then(ref_index);
            let is_checkpoint = get_str(values, 0x2931).is_some();
            let mut obj = Map::new();
            obj.insert("objective".into(), json!(order));
            obj.insert(
                "name".into(),
                graphs
                    .get(&POINT_GRAPH)
                    .and_then(|pg| get_str(pg, 0x1DDB))
                    .map(|s| Json::String(s.to_owned()))
                    .unwrap_or(Json::Null),
            );
            obj.insert(
                "kind".into(),
                Json::String(if is_checkpoint { "checkpoint" } else { "point" }.into()),
            );
            obj.insert("placeable".into(), json!(flat));
            obj.insert("position".into(), json!(f32_vec3(entity.position)));
            obj.insert(
                "defense_tag".into(),
                defense
                    .filter(|&d| d != 0)
                    .map(|d| Json::String(guid_hex(guid_from_parts(0x6C, u64::from(d)))))
                    .unwrap_or(Json::Null),
            );
            obj.insert(
                "attack_tag".into(),
                attack
                    .filter(|&a| a != 0)
                    .map(|a| Json::String(guid_hex(guid_from_parts(0x6C, u64::from(a)))))
                    .unwrap_or(Json::Null),
            );
            if is_checkpoint {
                if let Some(secs) = get_f64(values, 0x2938) {
                    obj.insert("escort_seconds".into(), json!(secs));
                }
            } else if capture && graphs.contains_key(&POINT_GRAPH) {
                assault_point(entity, &parsed.capture_areas, &mut obj, &graphs);
            }
            if hybrid {
                if let Some(casual) = get_f64(values, 0x2A33) {
                    obj.insert("casual_seconds".into(), json!(casual));
                }
            }
            if let Some(d) = defense.filter(|&d| d != 0) {
                defense_tags.entry(d).or_default().push(order);
            }
            if let Some(a) = attack.filter(|&a| a != 0) {
                attack_tags.entry(a).or_default().push(order);
            }
            objectives.push(obj);
        } else if let Some(fields) = graphs.get(&POINT_GRAPH) {
            if let Some(stage) = tags.iter().find_map(|&t| control_point_stage(t)) {
                let mut goal = Map::new();
                goal.insert("stage".into(), json!(stage));
                goal.insert(
                    "name".into(),
                    get_str(fields, 0x6D9)
                        .map(|s| Json::String(s.to_owned()))
                        .unwrap_or(Json::Null),
                );
                goal.insert("kind".into(), Json::String("control point".into()));
                goal.insert("placeable".into(), json!(flat));
                goal.insert("position".into(), json!(f32_vec3(entity.position)));
                if control {
                    if let Some(area_id) = entity.capture_area {
                        if let Some(boxes) = parsed.capture_areas.get(&area_id) {
                            goal.insert("capture_boxes".into(), json!(boxes));
                        }
                    }
                }
                if let Some(name) = get_str(fields, 0x1DDB).and_then(ref_index) {
                    goal.insert(
                        "submap_name".into(),
                        Json::String(guid_hex(guid_from_parts(0x7C, u64::from(name)))),
                    );
                }
                objectives.push(goal);
            }
        } else if let Some(overrides) = graphs.get(&PAYLOAD_GRAPH) {
            let mut obj = Map::new();
            obj.insert("kind".into(), Json::String("payload".into()));
            obj.insert("placeable".into(), json!(flat));
            obj.insert("position".into(), json!(f32_vec3(entity.position)));
            obj.insert("rotation".into(), json!(f32_vec4(entity.rotation)));
            if let Some(imp) = graphs.get(&PAYLOAD_GATE_IMPACT_GRAPH) {
                let stage = get_str(imp, 0x02B9)
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                impact_stages.insert(flat, stage);
            }
            if hybrid {
                if is_truthy_flag(overrides.get(&0x0552).and_then(Option::as_deref)) {
                    obj.insert("auto_drive".into(), Json::Bool(true));
                }
                for (key, field) in [
                    (0x0836u32, "unlock_delay"),
                    (0x0846, "unlock_seconds"),
                    (0x1E63, "speed_multiplier"),
                ] {
                    if let Some(val) = get_f64_allow_zero(overrides, key) {
                        obj.insert(field.into(), json!(val));
                    }
                }
                if let Some(tag) = get_str(overrides, 0x312A).and_then(ref_index) {
                    payload_gate = Some(tag);
                }
            }
            objectives.push(obj);
        }

        let has_spawn = found.is_some_and(|set| set.contains(&SPAWN_COMP));
        let has_required = found.is_some_and(|set| set.contains(&REQUIRED_COMP));
        if !has_spawn && !has_required {
            if entity.client_id == 0 {
                mirrored.push(flat);
                let is_room_candidate = def_idx == 0x01BE
                    || graphs.contains_key(&ROOM_BARRIER_GRAPH)
                    || graphs.contains_key(&ROOM_VISIBILITY_GRAPH)
                    || graphs.contains_key(&SPAWN_DOOR_GRAPH)
                    || graphs.contains_key(&ROOM_HEALING_GRAPH)
                    || graphs.contains_key(&ROOM_RESTRICTED_GRAPH)
                    || graphs.contains_key(&GATE_DEBRIS_PROP_GRAPH);
                if is_room_candidate {
                    let mut cand_tags = tags;
                    if cand_tags.is_empty() {
                        if let Some(tag) = eichenwalde_room_sign(index, flat) {
                            cand_tags.push(tag);
                        }
                    }
                    room_candidates.push(RoomCandidate {
                        placeable: flat,
                        tags: cand_tags,
                        graphs,
                    });
                }
                if entity.identifier == 0 {
                    if let Some(size) = health_pack_kind(entity.definition) {
                        health_packs.push(json!({ "kind": size, "placeable": flat }));
                    }
                }
            }
            continue;
        }

        placeables.push(flat);
        if entity.identifier != 0 {
            identifiers.insert(flat.to_string(), Json::String(guid_hex(entity.identifier)));
        }
        if !has_spawn {
            continue;
        }
        let team = tags.iter().find_map(|&t| team_tag(t));
        let mut spawn = Map::new();
        spawn.insert("team".into(), team.map(|t| json!(t)).unwrap_or(Json::Null));
        spawn.insert("position".into(), json!(f32_vec3(entity.position)));
        spawn.insert("yaw".into(), json!(yaw(entity.rotation)));
        spawn.insert("placeable".into(), json!(flat));
        spawn.insert("entity_index".into(), json!(number));
        spawn.insert("rotation".into(), json!(f32_vec4(entity.rotation)));
        spawn.insert(
            "tags".into(),
            json!(
                tags.iter()
                    .map(|&t| guid_hex(guid_from_parts(0x6C, u64::from(t))))
                    .collect::<Vec<_>>()
            ),
        );
        spawn.insert("teams".into(), json!(spawn_teams(&entity.components)));
        if entity.identifier != 0 {
            spawn.insert(
                "identifier".into(),
                Json::String(guid_hex(entity.identifier)),
            );
        }
        if tags.contains(&FFA_TAG) {
            spawn.insert("ffa".into(), Json::Bool(true));
        }
        spawns.push(spawn);
    }

    for spawn in &mut spawns {
        let tag_ids: Vec<u32> = spawn
            .get("tags")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| {
                let s = v.as_str()?.strip_prefix("0x")?;
                u64::from_str_radix(s, 16)
                    .ok()
                    .map(|g| (g & 0xFFFF_FFFF) as u32)
            })
            .collect();
        if control {
            let mut stages: Vec<u32> = tag_ids.iter().filter_map(|&t| control_stage(t)).collect();
            stages.sort_unstable();
            stages.dedup();
            if let Some(&first_stage) = stages.first() {
                spawn.insert("stage".into(), json!(first_stage));
            }
        } else {
            let mut uses: Vec<(i64, &'static str)> = Vec::new();
            for &t in &tag_ids {
                if let Some(orders) = defense_tags.get(&t) {
                    for &k in orders {
                        uses.push((k, "defense"));
                    }
                }
                if let Some(orders) = attack_tags.get(&t) {
                    for &k in orders {
                        uses.push((k, "attack"));
                    }
                }
            }
            if !uses.is_empty() {
                uses.sort();
                let json_uses: Vec<Json> =
                    uses.into_iter().map(|(k, role)| json!([k, role])).collect();
                spawn.insert("objectives".into(), Json::Array(json_uses));
            }
        }
    }

    objectives.sort_by_key(|o| {
        (
            o.get("kind").and_then(Json::as_str) == Some("payload"),
            o.get("stage").and_then(Json::as_i64).unwrap_or(0),
            o.get("objective").and_then(Json::as_i64).unwrap_or(0),
        )
    });

    let mut by_mode = Map::new();
    for &mode in &header.modes {
        let Some(allowed_vec) = mode_ids.get(&mode) else {
            continue;
        };
        let allowed: HashSet<u64> = allowed_vec.iter().copied().collect();
        let filtered: Vec<u32> = placeables
            .iter()
            .copied()
            .filter(|p| {
                let key = p.to_string();
                match identifiers.get(&key).and_then(Json::as_str) {
                    None => true,
                    Some(hex) => u64::from_str_radix(hex.trim_start_matches("0x"), 16)
                        .ok()
                        .is_some_and(|id| allowed.contains(&id)),
                }
            })
            .collect();
        by_mode.insert(
            guid_hex(guid_from_parts(GAMEMODE_TYPE, u64::from(mode))),
            json!(filtered),
        );
    }

    let mut entry = Map::new();
    entry.insert("name".into(), Json::String(map_name(header)));
    entry.insert(
        "state".into(),
        header
            .state
            .as_ref()
            .map(|s| Json::String(s.clone()))
            .unwrap_or(Json::Null),
    );
    entry.insert(
        "modes".into(),
        json!(
            header
                .modes
                .iter()
                .map(|&m| guid_hex(guid_from_parts(GAMEMODE_TYPE, u64::from(m))))
                .collect::<Vec<_>>()
        ),
    );
    entry.insert("placeables".into(), json!(placeables));
    entry.insert("identifiers".into(), Json::Object(identifiers));
    entry.insert("placeables_by_mode".into(), Json::Object(by_mode));
    entry.insert("first_entity".into(), json!(base));
    entry.insert(
        "spawns".into(),
        Json::Array(spawns.into_iter().map(Json::Object).collect()),
    );
    entry.insert("objectives".into(), Json::Array(Vec::new())); // filled after mode loop
    entry.insert("mirrored".into(), json!(mirrored));
    entry.insert("health_packs".into(), Json::Array(health_packs));

    for (mode, prefix) in [
        (ASSAULT_MODE, "assault"),
        (ESCORT_MODE, "escort"),
        (HYBRID_MODE, "hybrid"),
        (CONTROL_MODE, "control"),
    ] {
        if !header.modes.contains(&mode) {
            continue;
        }
        let allowed: HashSet<u64> = mode_ids
            .get(&mode)
            .map(|v| v.iter().copied().collect())
            .unwrap_or_default();
        let eligible: HashSet<u32> = mirrored
            .iter()
            .copied()
            .filter(|&num| {
                let id = entities[(num - base) as usize].identifier;
                id == 0 || allowed.contains(&id)
            })
            .collect();

        let goal_indices: Vec<usize> = objectives
            .iter()
            .enumerate()
            .filter(|(_, obj)| {
                let kind = obj.get("kind").and_then(Json::as_str).unwrap_or("");
                let matches_kind = match mode {
                    ASSAULT_MODE => kind == "point",
                    ESCORT_MODE => kind == "checkpoint",
                    HYBRID_MODE => matches!(kind, "point" | "checkpoint" | "payload"),
                    CONTROL_MODE => kind == "control point",
                    _ => false,
                };
                if !matches_kind {
                    return false;
                }
                if matches!(mode, HYBRID_MODE | CONTROL_MODE) {
                    obj.get("placeable")
                        .and_then(Json::as_u64)
                        .is_some_and(|p| eligible.contains(&(p as u32)))
                } else {
                    true
                }
            })
            .map(|(i, _)| i)
            .collect();

        if mode == HYBRID_MODE {
            let gps: Vec<u64> = goal_indices
                .iter()
                .filter_map(|&i| objectives[i].get("placeable").and_then(Json::as_u64))
                .collect();
            entry.insert("hybrid_objective_placeables".into(), json!(gps));
        }

        let candidates: Vec<&RoomCandidate> = room_candidates
            .iter()
            .filter(|row| eligible.contains(&row.placeable))
            .collect();
        let mut restricted_rooms: RestrictedRooms = Vec::new();
        let mut gate_stages: Option<HashMap<u32, u32>> = None;
        if mode == CONTROL_MODE {
            let gps: Vec<u64> = goal_indices
                .iter()
                .filter_map(|&i| objectives[i].get("placeable").and_then(Json::as_u64))
                .collect();
            entry.insert("control_objective_placeables".into(), json!(gps));
            let (healing, restricted) =
                control_room_areas(base, entities, &candidates, &parsed.capture_areas);
            entry.insert("control_healing_rooms".into(), Json::Array(healing));
            restricted_rooms = restricted;
            gate_stages = Some(HashMap::new());
        }
        if mode == HYBRID_MODE {
            let mut gs = HashMap::from([(0x4BBu32, 1u32), (0x4BC, 2), (0x4BD, 3)]);
            if let Some(pg) = payload_gate {
                gs.insert(pg, 1);
            }
            gate_stages = Some(gs);
        }

        let route_goal_indices: Vec<usize> = if mode == HYBRID_MODE {
            goal_indices.clone()
        } else {
            (0..objectives.len()).collect()
        };
        let rail = if matches!(mode, ESCORT_MODE | HYBRID_MODE) {
            let cart_placeable = route_goal_indices.iter().find_map(|&i| {
                (objectives[i].get("kind").and_then(Json::as_str) == Some("payload"))
                    .then(|| {
                        objectives[i]
                            .get("placeable")
                            .and_then(Json::as_u64)
                            .map(|p| p as u32)
                    })
                    .flatten()
            });
            let impact_stage = cart_placeable.and_then(|c| impact_stages.get(&c).copied());
            escort_rail(
                base,
                entities,
                &objectives,
                &route_goal_indices,
                &waypoint_vars,
                impact_stage,
            )
        } else {
            None
        };

        let mut route_tags: HashSet<u32> = HashSet::new();
        if let Some(ref rail_points) = rail {
            for pt in rail_points {
                for key in ["open_gate", "close_gate"] {
                    if let Some(tag) = pt.get(key).and_then(Json::as_u64) {
                        route_tags.insert(tag as u32);
                    }
                }
            }
        }

        let (mut room_placements, hidden, room_models) = objective_rooms(
            base,
            entities,
            &candidates,
            &objectives,
            &goal_indices,
            models,
            model_bytes,
            mode != ESCORT_MODE,
            gate_stages.as_ref(),
            if mode == HYBRID_MODE {
                payload_gate
            } else {
                None
            },
            &route_tags,
            mode == CONTROL_MODE,
            &restricted_rooms,
        )?;

        if let Some(ref rail_points) = rail {
            if debris_targets.len() == 1 {
                let mut gate_rooms: HashMap<u32, Json> = HashMap::new();
                for p in &room_placements {
                    if p.get("gate_debris").and_then(Json::as_bool) == Some(true) {
                        if let Some(gt) = p.get("gate_tag").and_then(Json::as_u64) {
                            if let Some(rooms) = p.get("rooms") {
                                gate_rooms.insert(gt as u32, rooms.clone());
                            }
                        }
                    }
                }
                for point in rail_points {
                    let Some(end) = point.get("auto_drive_to").and_then(Json::as_u64) else {
                        continue;
                    };
                    let Some(open_gate) = point.get("open_gate").and_then(Json::as_u64) else {
                        continue;
                    };
                    let Some(rooms) = gate_rooms.get(&(open_gate as u32)) else {
                        continue;
                    };
                    let end_pos = rail_points[end as usize]
                        .get("position")
                        .and_then(Json::as_array)
                        .map(|a| {
                            [
                                a[0].as_f64().unwrap_or(0.0),
                                a[1].as_f64().unwrap_or(0.0),
                                a[2].as_f64().unwrap_or(0.0),
                            ]
                        })
                        .unwrap_or([0.0; 3]);
                    let target_pos = [
                        f64::from(debris_targets[0][0]),
                        f64::from(debris_targets[0][1]),
                        f64::from(debris_targets[0][2]),
                    ];
                    if dist_f64(end_pos, target_pos) > 2.0 {
                        continue;
                    }
                    for cand in &candidates {
                        if !cand.graphs.contains_key(&GATE_DEBRIS_PROP_GRAPH) {
                            continue;
                        }
                        let ent = &entities[(cand.placeable - base) as usize];
                        let mut map = Map::new();
                        map.insert("placeable".into(), json!(cand.placeable));
                        map.insert("rooms".into(), rooms.clone());
                        map.insert("kind".into(), Json::String("gate_debris".into()));
                        map.insert("debris_rail_node".into(), json!(end));
                        map.insert("position".into(), json!(f32_vec3(ent.position)));
                        map.insert("rotation".into(), json!(f32_vec4(ent.rotation)));
                        map.insert("scale".into(), json!(f32_vec3(ent.scale)));
                        room_placements.push(map);
                    }
                }
            }
        }

        let scene_placeables: Vec<u32> = mirrored
            .iter()
            .copied()
            .filter(|&idx| {
                if hidden.contains(&idx) {
                    return false;
                }
                let ent = &entities[(idx - base) as usize];
                ent.client_id == 0
                    && (ent.identifier == 0 || allowed.contains(&ent.identifier))
                    && def_cache
                        .components
                        .get(&((ent.definition & 0xFFFF_FFFF) as u32))
                        .is_some_and(|set| set.contains(&MODEL_COMP))
            })
            .collect();
        let scene_set: HashSet<u32> = scene_placeables.iter().copied().collect();
        entry.insert(
            format!("{prefix}_scene_placeables"),
            json!(scene_placeables),
        );
        if !room_placements.is_empty() {
            entry.insert(
                format!("{prefix}_room_placeables"),
                Json::Array(room_placements.into_iter().map(Json::Object).collect()),
            );
        }
        if !room_models.is_empty() {
            entry.insert(format!("{prefix}_room_models"), Json::Object(room_models));
        }

        let outline_indexes: Vec<u32> = outline_candidates
            .intersection(&scene_set)
            .copied()
            .collect();
        if mode == CONTROL_MODE {
            for &gi in &goal_indices {
                let origin = json_vec3(objectives[gi].get("position"));
                let mut nearby: Vec<(f64, u32)> = outline_indexes
                    .iter()
                    .map(|&i| {
                        let pos = entities[(i - base) as usize].position;
                        (
                            dist_f64(
                                origin,
                                [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
                            ),
                            i,
                        )
                    })
                    .collect();
                nearby.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                let outlines: Vec<u32> = nearby
                    .into_iter()
                    .filter(|&(d, _)| d <= 5.0)
                    .map(|(_, i)| i)
                    .collect();
                objectives[gi].insert("outlines".into(), json!(outlines));
            }
        } else if mode != ESCORT_MODE {
            for &gi in &goal_indices {
                if objectives[gi].get("kind").and_then(Json::as_str) != Some("point") {
                    continue;
                }
                let origin = json_vec3(objectives[gi].get("position"));
                let nearby: Vec<u32> = outline_indexes
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let pos = entities[(i - base) as usize].position;
                        dist_f64(
                            origin,
                            [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
                        ) <= 5.0
                    })
                    .collect();
                if nearby.len() == 1 {
                    objectives[gi].insert("outline".into(), json!(nearby[0]));
                }
            }
        }

        if matches!(mode, ASSAULT_MODE | CONTROL_MODE) {
            continue;
        }
        if let Some(rail_points) = rail {
            entry.insert(
                format!("{prefix}_rail"),
                Json::Array(rail_points.into_iter().map(Json::Object).collect()),
            );
            if let Some(model_map) = model_bytes {
                let cart_idx = route_goal_indices
                    .iter()
                    .copied()
                    .find(|&i| objectives[i].get("kind").and_then(Json::as_str) == Some("payload"))
                    .ok_or_else(|| asset_error("missing payload objective for escort rail"))?;
                let cart_placeable = objectives[cart_idx]
                    .get("placeable")
                    .and_then(Json::as_u64)
                    .unwrap_or(0) as u32;
                let placement = &entities[(cart_placeable - base) as usize];
                let def_idx = (placement.definition & 0xFFFF_FFFF) as u32;
                let model_idx = models.and_then(|m| m.get(&def_idx).copied());
                let shapes = escort_model_shapes(model_idx, model_map)?;
                if shapes.is_empty() {
                    return Err(asset_error(format!(
                        "escort cart model {model_idx:?} has no available mover shapes"
                    )));
                }
                objectives[cart_idx].insert("collision".into(), Json::Array(shapes));
                objectives[cart_idx].insert(
                    "scale".into(),
                    json!([
                        f64::from(placement.scale[0]),
                        f64::from(placement.scale[1]),
                        f64::from(placement.scale[2]),
                    ]),
                );
            }
        }
    }

    entry.insert(
        "objectives".into(),
        Json::Array(objectives.into_iter().map(Json::Object).collect()),
    );
    Ok(entry)
}
