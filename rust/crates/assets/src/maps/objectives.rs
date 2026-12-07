use super::*;

pub(super) fn assault_point(
    entity: &EntityPlaceable,
    areas: &HashMap<[u8; 16], Vec<[f64; 10]>>,
    objective: &mut Map<String, Json>,
    graphs: &HashMap<u32, HashMap<u32, Option<String>>>,
) {
    let Some(area_id) = entity.capture_area else {
        return;
    };
    let Some(boxes) = areas.get(&area_id) else {
        return;
    };
    let Some(obj_vars) = graphs.get(&OBJECTIVE_GRAPH) else {
        return;
    };
    let Some(seconds) = get_f64(obj_vars, 0x2938) else {
        return;
    };
    let Some(point_vars) = graphs.get(&POINT_GRAPH) else {
        return;
    };
    let Some(duration) = get_f64(point_vars, 0x306B) else {
        return;
    };
    let decay = get_f64(point_vars, 0x306C).unwrap_or(duration);
    objective.insert("capture_boxes".into(), json!(boxes));
    objective.insert("round_seconds".into(), json!(seconds));
    objective.insert("capture_seconds".into(), json!(duration));
    objective.insert("decay_seconds".into(), json!(decay));
}

pub(super) fn escort_rail(
    base: u32,
    entities: &[EntityPlaceable],
    objectives: &[Map<String, Json>],
    route_indices: &[usize],
    waypoint_vars: &HashMap<u32, HashMap<u32, Option<String>>>,
    impact_stage: Option<i64>,
) -> Option<Vec<Map<String, Json>>> {
    let carts: Vec<&Map<String, Json>> = route_indices
        .iter()
        .map(|&i| &objectives[i])
        .filter(|o| o.get("kind").and_then(Json::as_str) == Some("payload"))
        .collect();
    let mut goals: Vec<&Map<String, Json>> = route_indices
        .iter()
        .map(|&i| &objectives[i])
        .filter(|o| o.get("kind").and_then(Json::as_str) == Some("checkpoint"))
        .collect();
    goals.sort_by_key(|o| o.get("objective").and_then(Json::as_i64).unwrap_or(0));
    if carts.len() != 1 || goals.is_empty() {
        return None;
    }
    let cart_placeable = carts[0].get("placeable")?.as_u64()? as u32;
    let start_id = entities[(cart_placeable - base) as usize].rail_start?;
    let start = entities.iter().position(|e| e.uuid == start_id)?;

    let mut checkpoint_order: Vec<(usize, &Map<String, Json>)> = Vec::with_capacity(goals.len());
    let mut checkpoints: HashMap<usize, &Map<String, Json>> = HashMap::new();
    for goal in goals {
        let idx = (goal.get("placeable")?.as_u64()? as u32).checked_sub(base)? as usize;
        checkpoint_order.push((idx, goal));
        checkpoints.insert(idx, goal);
    }
    let mut prev = start;
    for &(cp, _) in &checkpoint_order {
        if cp <= prev {
            return None;
        }
        prev = cp;
    }
    let end = checkpoint_order.last()?.0;

    let waypoints: Vec<usize> = (start..=end)
        .filter(|&i| is_rail_waypoint_def(entities[i].definition))
        .collect();
    let mut next_waypoints: HashMap<usize, usize> = HashMap::new();
    for pair in waypoints.windows(2) {
        next_waypoints.insert(pair[0], pair[1]);
    }

    let mut rail = Vec::with_capacity(end - start + 1);
    for idx in start..=end {
        let node = &entities[idx];
        let mut entry = Map::new();
        entry.insert("position".into(), json!(f32_vec3(node.position)));
        if idx != end {
            let curve = node.rail_curve?;
            let mut dest = [0.0f64; 3];
            for axis in 0..3 {
                dest[axis] = f64::from(node.position[axis])
                    + f64::from(curve[0][axis])
                    + f64::from(curve[1][axis])
                    + f64::from(curve[2][axis]);
            }
            let next_pos = entities[idx + 1].position;
            let next_f64 = [
                f64::from(next_pos[0]),
                f64::from(next_pos[1]),
                f64::from(next_pos[2]),
            ];
            if dist_f64(dest, next_f64) >= 0.01 {
                return None;
            }
            entry.insert(
                "curve".into(),
                json!([f32_vec3(curve[0]), f32_vec3(curve[1]), f32_vec3(curve[2]),]),
            );
        }
        if let Some(goal) = checkpoints.get(&idx) {
            entry.insert("checkpoint".into(), json!(base + idx as u32));
            if impact_stage.is_some()
                && goal.get("objective").and_then(Json::as_i64) == impact_stage
            {
                entry.insert("gate_impact".into(), Json::Bool(true));
            }
        }
        if let Some(values) = waypoint_vars.get(&(base + idx as u32)) {
            if let Some(wait) = get_f64_allow_zero(values, 0x03BB).filter(|&w| w > 0.0) {
                entry.insert("wait_seconds".into(), json!(wait));
            }
            if let Some(&next_wp) = next_waypoints.get(&idx) {
                if is_truthy_flag(values.get(&0x0DF4).and_then(Option::as_deref)) {
                    entry.insert("auto_drive_to".into(), json!(next_wp - start));
                }
            }
            for (key, field) in [(0x3120u32, "open_gate"), (0x3121, "close_gate")] {
                if let Some(tag) = get_str(values, key).and_then(ref_index).filter(|&t| t != 0) {
                    entry.insert(field.into(), json!(tag));
                }
            }
        }
        rail.push(entry);
    }
    Some(rail)
}

pub(super) type ObjectiveRoomsOut = (Vec<Map<String, Json>>, HashSet<u32>, Map<String, Json>);
pub(super) type HealingEntry = (u32, u32, [f32; 3], Vec<[f64; 10]>);
pub(super) type RestrictedEntry = ([u8; 16], u32, [f32; 3], Vec<[f64; 10]>);
pub(super) type RestrictedRoom = ((u32, u32), Vec<[f64; 10]>);
pub(super) type RestrictedRooms = Vec<RestrictedRoom>;

#[allow(clippy::too_many_arguments)]
pub(super) fn objective_rooms(
    base: u32,
    entities: &[EntityPlaceable],
    candidates: &[&RoomCandidate],
    objectives: &[Map<String, Json>],
    goal_indices: &[usize],
    models: Option<&HashMap<u32, u32>>,
    model_bytes: Option<&HashMap<u32, Vec<u8>>>,
    hide_unassigned_overlays: bool,
    gate_stages: Option<&HashMap<u32, u32>>,
    payload_gate: Option<u32>,
    route_tags: &HashSet<u32>,
    control: bool,
    restricted_rooms: &[RestrictedRoom],
) -> Result<ObjectiveRoomsOut> {
    let mut rooms: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
    if control {
        for (tag, stage) in [(0x41Bu32, 0u32), (0x41C, 1), (0x41D, 2)] {
            rooms.insert(tag, vec![(stage, 0), (stage, 1)]);
        }
    }
    for &gi in goal_indices {
        let obj = &objectives[gi];
        let kind = obj.get("kind").and_then(Json::as_str).unwrap_or("");
        if matches!(kind, "point" | "checkpoint") {
            let order = obj.get("objective").and_then(Json::as_u64).unwrap_or(0) as u32;
            for (team, field) in [(0u32, "defense_tag"), (1u32, "attack_tag")] {
                if let Some(tag_str) = obj.get(field).and_then(Json::as_str) {
                    if let Ok(full) = u64::from_str_radix(tag_str.trim_start_matches("0x"), 16) {
                        rooms
                            .entry((full & 0xFFFF_FFFF) as u32)
                            .or_default()
                            .push((order, team));
                    }
                }
            }
        }
    }

    let barriers: Vec<(&EntityPlaceable, HashSet<u32>)> = if !control {
        candidates
            .iter()
            .filter(|c| c.graphs.contains_key(&ROOM_BARRIER_GRAPH))
            .map(|c| {
                (
                    &entities[(c.placeable - base) as usize],
                    c.tags.iter().copied().collect(),
                )
            })
            .collect()
    } else {
        Vec::new()
    };

    let has_tagged_room_signs = candidates.iter().any(|c| {
        !c.tags.is_empty()
            && (entities[(c.placeable - base) as usize].definition & 0xFFFF_FFFF) == 0x01BE
    });

    let mut placements: Vec<Map<String, Json>> = Vec::new();
    let mut hidden: HashSet<u32> = HashSet::new();
    let mut collision_models: HashMap<u32, Vec<Json>> = HashMap::new();

    for cand in candidates {
        let index = cand.placeable;
        let tags = &cand.tags;
        let graphs = &cand.graphs;
        let mut gate_tag: Option<u32> = None;
        let mut pairs: Vec<(u32, u32)> = tags
            .iter()
            .filter_map(|t| rooms.get(t))
            .flatten()
            .copied()
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        let entity = &entities[(index - base) as usize];
        let def_idx = (entity.definition & 0xFFFF_FFFF) as u32;
        let viewer = room_barrier_team(def_idx);
        let mut viewers: Vec<u32> = Vec::new();
        let kind: &str;

        if let Some(flags) = graphs.get(&ROOM_VISIBILITY_GRAPH) {
            if !pairs.is_empty() || hide_unassigned_overlays {
                hidden.insert(index);
                let enabled: HashSet<u32> = flags
                    .iter()
                    .filter(|(_, v)| is_truthy_flag(v.as_deref()))
                    .map(|(&k, _)| k)
                    .collect();
                if control && pairs.is_empty() {
                    pairs = control_overlay_rooms(entity, restricted_rooms);
                }
                let has_role_flag = [0x877u32, 0x878, 0x2A12, 0x2A13]
                    .iter()
                    .any(|f| enabled.contains(f));
                if !pairs.is_empty() && (control || has_role_flag) {
                    for (team, team_flags) in
                        [(0u32, [0x877u32, 0x2A13]), (1u32, [0x878u32, 0x2A12])]
                    {
                        if !team_flags.iter().any(|f| enabled.contains(f)) {
                            viewers.push(team);
                        }
                    }
                    if control {
                        if let Some(blocked_team) = control_room_collision_team(def_idx) {
                            viewers = vec![blocked_team];
                            pairs.retain(|&(_, team)| team != blocked_team);
                        }
                    }
                    if viewers.is_empty() {
                        continue;
                    }
                    kind = "overlay";
                } else {
                    continue;
                }
            } else {
                continue;
            }
        } else if def_idx == 0x01BE && !barriers.is_empty() {
            if pairs.is_empty() {
                let tag_set: HashSet<u32> = tags.iter().copied().collect();
                let mut inferred = BTreeSet::new();
                if !tag_set.is_empty() {
                    for (wall, wall_tags) in &barriers {
                        if wall_tags.intersection(&tag_set).next().is_none() {
                            continue;
                        }
                        if dist_f32(entity.position, wall.position) > 2.0 {
                            continue;
                        }
                        let wall_team = room_barrier_team((wall.definition & 0xFFFF_FFFF) as u32);
                        for &wtag in wall_tags {
                            if let Some(wrooms) = rooms.get(&wtag) {
                                for &(stage, team) in wrooms {
                                    if wall_team == Some(1 - team) {
                                        inferred.insert((stage, team));
                                    }
                                }
                            }
                        }
                    }
                } else if has_tagged_room_signs {
                    if let Some((wall, wall_tags)) = barriers
                        .iter()
                        .filter(|(wall, _)| dist_f32(entity.position, wall.position) <= 8.0)
                        .min_by(|(a, _), (b, _)| {
                            dist_f32(entity.position, a.position)
                                .total_cmp(&dist_f32(entity.position, b.position))
                        })
                    {
                        let wall_team = room_barrier_team((wall.definition & 0xFFFF_FFFF) as u32);
                        for &wtag in wall_tags {
                            if let Some(wrooms) = rooms.get(&wtag) {
                                for &(stage, team) in wrooms {
                                    if wall_team == Some(1 - team) {
                                        inferred.insert((stage, team));
                                    }
                                }
                            }
                        }
                    }
                }
                pairs = inferred.into_iter().collect();
            }
            let owners: HashSet<u32> = pairs.iter().map(|&(_, team)| team).collect();
            let Some(&owner) = owners.iter().next().filter(|_| owners.len() == 1) else {
                continue;
            };
            hidden.insert(index);
            viewers = vec![1 - owner];
            kind = "restricted_sign";
        } else if let Some(v) =
            viewer.filter(|_| graphs.contains_key(&ROOM_BARRIER_GRAPH) && !pairs.is_empty())
        {
            hidden.insert(index);
            pairs.retain(|&(_, team)| team != v);
            kind = "barrier";
        } else if graphs.contains_key(&SPAWN_DOOR_GRAPH) {
            if !control {
                pairs.retain(|&(_, team)| team == 1);
            }
            if pairs.is_empty() {
                let mut found_stages = BTreeSet::new();
                for &tag in tags {
                    let stage = match gate_stages {
                        Some(map) => map.get(&tag).copied(),
                        None => match tag {
                            0x4BB => Some(1),
                            0x4BC => Some(2),
                            _ => None,
                        },
                    };
                    if let Some(s) = stage {
                        found_stages.insert((s, 1u32));
                    }
                }
                pairs = found_stages.into_iter().collect();
                gate_tag = tags.iter().copied().find(|t| route_tags.contains(t));
                if gate_tag.is_some() && pairs.is_empty() {
                    pairs.push((0, 1));
                }
                kind = "checkpoint_gate";
            } else {
                kind = "door";
            }
        } else {
            continue;
        }

        if pairs.is_empty() {
            continue;
        }
        let mut placement = Map::new();
        placement.insert("placeable".into(), json!(index));
        placement.insert(
            "rooms".into(),
            json!(pairs.iter().map(|&(s, t)| [s, t]).collect::<Vec<_>>()),
        );
        placement.insert("kind".into(), Json::String(kind.into()));
        if matches!(kind, "overlay" | "restricted_sign") {
            placement.insert("viewers".into(), json!(viewers));
        }
        if matches!(kind, "door" | "checkpoint_gate") {
            if let Some(gt) = gate_tag {
                placement.insert("gate_tag".into(), json!(gt));
            }
            if graphs.contains_key(&GATE_DEBRIS_GRAPH) || def_idx == 0x20E4 {
                placement.insert("gate_debris".into(), Json::Bool(true));
            }
            if let Some(pg) = payload_gate {
                if tags.contains(&pg) && kind == "checkpoint_gate" {
                    placement.insert("payload_unlock".into(), Json::Bool(true));
                }
            }
            placement.insert("position".into(), json!(f32_vec3(entity.position)));
            placement.insert("scale".into(), json!(f32_vec3(entity.scale)));
            placement.insert("rotation".into(), json!(f32_vec4(entity.rotation)));
            if let Some(overrides) = graphs.get(&SPAWN_DOOR_GRAPH) {
                for (key, field) in [
                    (0x07F0u32, "open_seconds"),
                    (0x07F3, "close_seconds"),
                    (0x09CB, "open_delay"),
                    (0x09CC, "close_delay"),
                ] {
                    if let Some(val) = get_f64_allow_zero(overrides, key) {
                        placement.insert(field.into(), json!(val));
                    }
                }
            }
        }
        let solid = matches!(kind, "door" | "checkpoint_gate" | "barrier")
            || (control && control_room_collision_team(def_idx).is_some());
        if solid {
            if let (Some(model_map), Some(model_idx)) =
                (model_bytes, models.and_then(|m| m.get(&def_idx).copied()))
            {
                if let std::collections::hash_map::Entry::Vacant(slot) =
                    collision_models.entry(model_idx)
                {
                    let shapes = escort_model_shapes(Some(model_idx), model_map)?;
                    slot.insert(shapes);
                }
                if !collision_models[&model_idx].is_empty() {
                    placement.insert("model".into(), json!(model_idx));
                    placement.insert("position".into(), json!(f32_vec3(entity.position)));
                    placement.insert("scale".into(), json!(f32_vec3(entity.scale)));
                    placement.insert("rotation".into(), json!(f32_vec4(entity.rotation)));
                }
            }
        }
        placements.push(placement);
    }

    if control {
        fit_control_room_panels(base, entities, &mut placements);
    }
    let mut models_out = Map::new();
    for (model_idx, shapes) in collision_models {
        if !shapes.is_empty() {
            models_out.insert(model_idx.to_string(), Json::Array(shapes));
        }
    }
    Ok((placements, hidden, models_out))
}

pub(super) fn fit_control_room_panels(
    base: u32,
    entities: &[EntityPlaceable],
    placements: &mut [Map<String, Json>],
) {
    let rims: Vec<(Json, Json, &EntityPlaceable, (f64, f64))> = placements
        .iter()
        .filter(|p| p.get("kind").and_then(Json::as_str) == Some("overlay"))
        .filter_map(|p| {
            let idx = p.get("placeable")?.as_u64()? as u32;
            let ent = &entities[(idx - base) as usize];
            let dims = control_room_rim((ent.definition & 0xFFFF_FFFF) as u32)?;
            Some((
                p.get("rooms")?.clone(),
                p.get("viewers")?.clone(),
                ent,
                dims,
            ))
        })
        .collect();

    for panel in placements.iter_mut() {
        if panel.get("kind").and_then(Json::as_str) != Some("overlay") {
            continue;
        }
        let Some(idx) = panel.get("placeable").and_then(Json::as_u64) else {
            continue;
        };
        let entity = &entities[(idx as u32 - base) as usize];
        if control_room_collision_team((entity.definition & 0xFFFF_FFFF) as u32).is_none() {
            continue;
        }
        let normal = rotate32(entity.rotation, [0.0, 0.0, 1.0]);
        let Some(panel_rooms) = panel.get("rooms") else {
            continue;
        };
        let matches: Vec<&(Json, Json, &EntityPlaceable, (f64, f64))> = rims
            .iter()
            .filter(|(r_rooms, _, rim, _)| {
                r_rooms == panel_rooms
                    && dist_f32(entity.position, rim.position) <= 0.8
                    && dot32(normal, rotate32(rim.rotation, [0.0, 0.0, 1.0])) >= 0.99
            })
            .collect();
        if matches.len() != 1 {
            continue;
        }
        let (_, rim_viewers, rim, (width, height)) = matches[0];
        let owner = panel_rooms
            .as_array()
            .and_then(|a| a.first())
            .and_then(|r| r.as_array())
            .and_then(|pair| pair.get(1))
            .and_then(Json::as_u64);
        if owner.is_none_or(|o| rim_viewers != &json!([o])) {
            continue;
        }
        let rim_normal = rotate32(rim.rotation, [0.0, 0.0, 1.0]);
        let depth = dot32(rim_normal, sub32(entity.position, rim.position));
        let pos = add32(rim.position, scale32(rim_normal, depth.min(-0.02)));
        panel.insert("placement_definition".into(), json!(entity.definition));
        panel.insert("position".into(), json!(f32_vec3(pos)));
        panel.insert("rotation".into(), json!(f32_vec4(rim.rotation)));
        panel.insert(
            "scale".into(),
            json!([
                f32_short_f64(width * f64::from(rim.scale[0]) / ROOM_PANEL_SIZE),
                f32_short_f64(height * f64::from(rim.scale[1]) / ROOM_PANEL_SIZE),
                f32_short(entity.scale[2]),
            ]),
        );
    }
}

pub(super) fn control_room_areas(
    base: u32,
    entities: &[EntityPlaceable],
    candidates: &[&RoomCandidate],
    areas: &HashMap<[u8; 16], Vec<[f64; 10]>>,
) -> (Vec<Json>, RestrictedRooms) {
    let mut healing_order: Vec<[u8; 16]> = Vec::new();
    let mut healing: HashMap<[u8; 16], HealingEntry> = HashMap::new();
    let mut restricted: Vec<RestrictedEntry> = Vec::new();

    for cand in candidates {
        let Some(stage) = cand.tags.iter().find_map(|&t| control_point_stage(t)) else {
            continue;
        };
        let entity = &entities[(cand.placeable - base) as usize];
        let Some(area_id) = entity.capture_area else {
            continue;
        };
        let Some(boxes) = areas.get(&area_id) else {
            continue;
        };
        if let Some(vars) = cand.graphs.get(&ROOM_HEALING_GRAPH) {
            let team = match get_str(vars, 0x6F1) {
                Some("TeamBlue") => Some(0u32),
                Some("TeamRed") => Some(1u32),
                _ => None,
            };
            if let Some(team) = team {
                if !healing.contains_key(&area_id) {
                    healing_order.push(area_id);
                }
                healing.insert(area_id, (stage, team, entity.position, boxes.clone()));
            }
        }
        if cand.graphs.contains_key(&ROOM_RESTRICTED_GRAPH) {
            restricted.push((area_id, stage, entity.position, boxes.clone()));
        }
    }

    let mut room_bounds = Vec::new();
    for (area_id, stage, position, boxes) in restricted {
        let owner = healing.get(&area_id).copied_team_stage().or_else(|| {
            healing_order
                .iter()
                .filter_map(|id| healing.get(id))
                .filter(|(s, _, _, _)| *s == stage)
                .min_by(|a, b| dist_f32(position, a.2).total_cmp(&dist_f32(position, b.2)))
                .map(|&(s, t, _, _)| (s, t))
        });
        if let Some((_, owner_team)) = owner {
            room_bounds.push(((stage, owner_team), boxes));
        }
    }

    let healing_json: Vec<Json> = healing_order
        .into_iter()
        .filter_map(|id| healing.get(&id))
        .map(|(stage, team, _, boxes)| {
            json!({
                "stage": stage,
                "team": team,
                "boxes": boxes,
            })
        })
        .collect();
    (healing_json, room_bounds)
}

pub(super) trait HealingExt {
    fn copied_team_stage(&self) -> Option<(u32, u32)>;
}

impl HealingExt for Option<&(u32, u32, [f32; 3], Vec<[f64; 10]>)> {
    fn copied_team_stage(&self) -> Option<(u32, u32)> {
        self.map(|&(s, t, _, _)| (s, t))
    }
}

pub(super) fn control_overlay_rooms(
    entity: &EntityPlaceable,
    restricted_rooms: &[RestrictedRoom],
) -> Vec<(u32, u32)> {
    let box_distance = |b: &[f64; 10]| -> f64 {
        let q = [b[0] as f32, b[1] as f32, b[2] as f32, b[3] as f32];
        let center = [b[4] as f32, b[5] as f32, b[6] as f32];
        let local = unrotate32(q, sub32(entity.position, center));
        let dx = (f64::from(local[0]).abs() - b[7]).max(0.0);
        let dy = (f64::from(local[1]).abs() - b[8]).max(0.0);
        let dz = (f64::from(local[2]).abs() - b[9]).max(0.0);
        (dx * dx + dy * dy + dz * dz).sqrt()
    };
    let mut rooms: Vec<(u32, u32)> = restricted_rooms
        .iter()
        .filter(|(_, boxes)| boxes.iter().any(|b| box_distance(b) <= 0.75))
        .map(|&(room, _)| room)
        .collect();
    rooms.sort_unstable();
    rooms.dedup();
    rooms
}

pub(super) fn escort_model_shapes(
    model_idx: Option<u32>,
    model_bytes: &HashMap<u32, Vec<u8>>,
) -> Result<Vec<Json>> {
    let Some(idx) = model_idx else {
        return Ok(Vec::new());
    };
    let Some(bytes) = model_bytes.get(&idx) else {
        return Ok(Vec::new());
    };
    let shapes = prop_shapes::model_shapes(bytes, MOVER)?;
    Ok(shapes.into_iter().map(|s| s.to_json()).collect())
}

pub(super) fn map_name(header: &MapHeader) -> String {
    match header.map {
        0x661 => return "Tutorial".into(),
        0x751 => return "Numbani".into(),
        0x6FE => return "King's Row (Uprising)".into(),
        0x79F => return "Rialto (Retribution)".into(),
        0xAFE => return "Havana (Storm Rising)".into(),
        0x6C9 => return "Junkenstein's Revenge".into(),
        _ => {}
    }
    let name = header
        .display_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| header.path.rsplit('\\').next().unwrap_or(""));
    if let Some(variant) = extract_path_variant(&header.path) {
        if !name.contains(variant) {
            return format!("{name} ({variant})");
        }
    }
    name.to_owned()
}

/// Match Python's `re.search(r"\((\w[^)]*)\)", path)`.
pub(super) fn extract_path_variant(path: &str) -> Option<&str> {
    let mut rest = path;
    while let Some(open) = rest.find('(') {
        let after = &rest[open + 1..];
        let close = after.find(')')?;
        let inside = &after[..close];
        if inside
            .chars()
            .next()
            .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
        {
            return Some(inside);
        }
        rest = &after[close + 1..];
    }
    None
}

pub(super) fn team_tag(tag: u32) -> Option<u32> {
    match tag {
        0x310 | 0x30D | 0x3CE => Some(0),
        0x341 | 0x3CC | 0x3CD => Some(1),
        _ => None,
    }
}

pub(super) fn control_stage(tag: u32) -> Option<u32> {
    match tag {
        0x310 | 0x341 => Some(0),
        0x30D | 0x3CC => Some(1),
        0x3CE | 0x3CD => Some(2),
        _ => None,
    }
}

pub(super) fn control_point_stage(tag: u32) -> Option<u32> {
    match tag {
        0x41B => Some(0),
        0x41C => Some(1),
        0x41D => Some(2),
        _ => None,
    }
}

pub(super) fn room_barrier_team(def: u32) -> Option<u32> {
    match def {
        0x1C90 => Some(0),
        0x1C91 => Some(1),
        _ => None,
    }
}

pub(super) fn control_room_collision_team(def: u32) -> Option<u32> {
    match def {
        0x1831 => Some(0),
        0x1832 => Some(1),
        _ => None,
    }
}

pub(super) fn control_room_rim(def: u32) -> Option<(f64, f64)> {
    match def {
        0x1D13 => Some((2.7946, 2.8287)),
        0x1D14 => Some((3.7668, 3.3940)),
        _ => None,
    }
}

pub(super) fn health_pack_kind(def: u64) -> Option<&'static str> {
    match def {
        0x0400_0000_0000_0FC2 => Some("large"),
        0x0400_0000_0000_0FC3 => Some("small"),
        _ => None,
    }
}

pub(super) fn ref_index(text: &str) -> Option<u32> {
    u32::from_str_radix(text.split('.').next()?, 16).ok()
}

pub(super) fn get_str(map: &HashMap<u32, Option<String>>, key: u32) -> Option<&str> {
    map.get(&key)?.as_deref().filter(|s| !s.is_empty())
}

pub(super) fn get_f64(map: &HashMap<u32, Option<String>>, key: u32) -> Option<f64> {
    get_str(map, key)?.parse::<f64>().ok()
}

pub(super) fn get_f64_allow_zero(map: &HashMap<u32, Option<String>>, key: u32) -> Option<f64> {
    map.get(&key)?.as_deref()?.parse::<f64>().ok()
}

pub(super) fn is_truthy_flag(val: Option<&str>) -> bool {
    matches!(
        val.map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true")
    )
}

/// Shortest decimal representation that still round-trips to the exact same `f32`,
/// matching `extract_game_maps.f32`.
pub(crate) fn f32_short(value: f32) -> f64 {
    f32_short_f64(f64::from(value))
}

pub(super) fn f32_short_f64(value: f64) -> f64 {
    if !value.is_finite() || (value as f32) == 0.0 {
        return value;
    }
    let target = (value as f32).to_bits();
    for digits in 1usize..10 {
        let formatted = format!("{value:.*e}", digits - 1);
        if let Ok(short) = formatted.parse::<f64>() {
            if (short as f32).to_bits() == target {
                return short;
            }
        }
    }
    value
}

pub(super) fn f32_vec3(v: [f32; 3]) -> [f64; 3] {
    [f32_short(v[0]), f32_short(v[1]), f32_short(v[2])]
}

pub(super) fn f32_vec4(v: [f32; 4]) -> [f64; 4] {
    [
        f32_short(v[0]),
        f32_short(v[1]),
        f32_short(v[2]),
        f32_short(v[3]),
    ]
}

pub(super) fn yaw(q: [f32; 4]) -> f64 {
    let [x, y, z, w] = [
        f64::from(q[0]),
        f64::from(q[1]),
        f64::from(q[2]),
        f64::from(q[3]),
    ];
    let deg = (2.0 * (w * y + x * z))
        .atan2(1.0 - 2.0 * (x * x + y * y))
        .to_degrees();
    (deg * 1000.0).round_ties_even() / 1000.0
}

pub(super) fn dist_f32(a: [f32; 3], b: [f32; 3]) -> f64 {
    dist_f64(
        [f64::from(a[0]), f64::from(a[1]), f64::from(a[2])],
        [f64::from(b[0]), f64::from(b[1]), f64::from(b[2])],
    )
}

pub(super) fn dist_f64(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

pub(super) fn json_vec3(val: Option<&Json>) -> [f64; 3] {
    val.and_then(Json::as_array)
        .filter(|a| a.len() >= 3)
        .map(|a| {
            [
                a[0].as_f64().unwrap_or(0.0),
                a[1].as_f64().unwrap_or(0.0),
                a[2].as_f64().unwrap_or(0.0),
            ]
        })
        .unwrap_or([0.0; 3])
}

pub(super) fn u16_le(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().expect("2 bytes"))
}

pub(super) fn u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

pub(super) fn u64_le(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

pub(super) fn f32_le(bytes: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}
