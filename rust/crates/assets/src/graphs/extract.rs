use super::*;

pub(super) fn graph_ref(object: &Object, name: &str) -> Json {
    match field(object, name) {
        Some(Value::Guid(guid)) if *guid != 0 => json!(guid & INDEX),
        _ => Json::Null,
    }
}

pub(super) fn entity_script_component(asset: &Asset) -> Result<(Json, BTreeSet<u64>)> {
    let types = Types::get();
    let root = asset
        .root()
        .ok_or_else(|| asset_error("entity definition has no root"))?;
    let mut candidates = Vec::new();
    match field(root, "m_componentMap") {
        Some(Value::Map(entries)) => {
            for &(_, idx) in entries {
                if let Some(obj) = idx.and_then(|i| asset.instances.get(i)?.as_ref()) {
                    if types.is_a(obj.class, STU_STATESCRIPT_COMPONENT) {
                        candidates.push(obj);
                    }
                }
            }
        }
        _ => {
            for (_, v) in fields(root) {
                if let Some(obj) = asset.resolve(v) {
                    if types.is_a(obj.class, STU_STATESCRIPT_COMPONENT) {
                        candidates.push(obj);
                    }
                }
            }
        }
    }
    if candidates.len() > 1 {
        return Err(asset_error(
            "entity has ambiguous statescript component ownership",
        ));
    }
    let Some(component) = candidates.first().copied() else {
        return Ok((Json::Null, BTreeSet::new()));
    };
    let mut encoding = Vec::new();
    let record = View::plain(asset).object_value(component, &mut encoding)?;
    let mut refs = BTreeSet::new();
    collect_graph_guids_in_json(&record, &mut refs);
    Ok((record, refs))
}

pub(super) fn collect_graph_guids_in_json(value: &Json, out: &mut BTreeSet<u64>) {
    match value {
        Json::Object(map) => {
            for v in map.values() {
                collect_graph_guids_in_json(v, out);
            }
        }
        Json::Array(items) => {
            for v in items {
                collect_graph_guids_in_json(v, out);
            }
        }
        Json::String(s) if s.len() == 18 && s.starts_with("0x0580") => {
            if let Ok(guid) = u64::from_str_radix(&s[2..], 16) {
                out.insert(guid & INDEX);
            }
        }
        _ => {}
    }
}

pub(super) fn entity_component_names(asset: &Asset) -> Vec<String> {
    let Some(root) = asset.root() else {
        return Vec::new();
    };
    let Some(Value::Map(entries)) = field(root, "m_componentMap") else {
        return Vec::new();
    };
    let mut names: BTreeSet<String> = entries
        .iter()
        .filter_map(|(_, idx)| asset.instances.get((*idx)?)?.as_ref())
        .map(|obj| class_name(obj).to_owned())
        .collect();
    // Preserve deterministic sorted order.
    let _ = &mut names;
    names.into_iter().collect()
}

pub(super) fn body_record(
    assets: &Assets<'_>,
    asset: &Asset,
    hero: Json,
    name: Json,
    include_ai_weapons: bool,
) -> Result<(Map<String, Json>, Vec<u64>)> {
    let view = View::plain(asset);
    let (script_component, component_refs) = entity_script_component(asset)?;
    let mut graphs = Vec::new();
    let mut weapons = Vec::new();
    let mut manager = Json::Null;
    let doc = Document::new(asset);
    for (object, written_as) in &doc.objects {
        match class_name(object) {
            "STUStatescriptComponent" => {
                let Some(Value::Array(entries)) = field(object, "m_B634821A") else {
                    continue;
                };
                for entry in entries {
                    let Some(entry) = view.resolve(entry) else {
                        continue;
                    };
                    let mut record = Map::new();
                    record.insert("graph".into(), graph_ref(entry, "m_graph"));
                    record.extend(view.fields(entry, &["m_graph"])?);
                    graphs.push(Json::Object(record));
                }
            }
            "STUWeaponComponent" if *written_as == Some("dragon:value") => {
                manager = graph_ref(object, "m_managerScript");
                if let Some(Value::Array(list)) = field(object, "m_weapons") {
                    for weapon in list {
                        if let Some(weapon) = view.resolve(weapon) {
                            weapons.push(graph_ref(weapon, "m_script"));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut used: BTreeSet<u64> = graphs
        .iter()
        .filter_map(|entry| entry["graph"].as_u64())
        .collect();
    used.extend(manager.as_u64());
    used.extend(weapons.iter().filter_map(Json::as_u64));
    used.extend(component_refs);

    let mut record = Map::new();
    record.insert("hero".into(), hero);
    record.insert("name".into(), name);
    record.insert("graphs".into(), Json::Array(graphs));
    record.insert("manager".into(), manager);
    record.insert("weapons".into(), Json::Array(weapons));
    record.insert("script_component".into(), script_component);
    record.insert("components".into(), json!(entity_component_names(asset)));

    if include_ai_weapons {
        record.insert("target_tags".into(), json!(target_tags_u64(asset)?));
        let pet_absent = !doc
            .objects
            .iter()
            .any(|(obj, _)| class_name(obj) == "STUPetComponent");
        record.insert("pet_component_absent".into(), json!(pet_absent));
        if let Some(root) = asset.root() {
            if let Some(assoc) = ai_association(root)? {
                record.insert("ai_association".into(), json!(assoc));
                let assoc_asset = assets.entity(assoc & INDEX)?;
                let buttons = ai_weapon_buttons(&assoc_asset)?;
                if !buttons.is_empty() {
                    record.insert("ai_weapon_buttons".into(), Json::Object(buttons));
                }
            }
        }
    }

    Ok((record, used.into_iter().collect()))
}

pub(super) fn ai_association(root: &Object) -> Result<Option<u64>> {
    match field(root, "m_8B9A461F") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Guid(0)) => Ok(None),
        Some(Value::Guid(guid)) if guid_type(*guid) == ENTITY && (guid & INDEX) != 0 => {
            Ok(Some(0x0400_0000_0000_0000 | (guid & INDEX)))
        }
        Some(_) => Err(asset_error(
            "m_8B9A461F must reference a .003 entity definition",
        )),
    }
}

pub(super) fn component<'a>(asset: &'a Asset, class: &str) -> Result<Option<&'a Object>> {
    let root = asset
        .root()
        .filter(|root| class_name(root) == "STUEntityDefinition")
        .ok_or_else(|| asset_error("expected a STUEntityDefinition root"))?;
    let entries = match field(root, "m_componentMap") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Map(entries)) => entries,
        Some(_) => return Err(asset_error("invalid entity component map")),
    };
    let mut found = entries
        .iter()
        .filter_map(|(_, index)| asset.instances.get((*index)?)?.as_ref())
        .filter(|object| class_name(object) == class);
    let first = found.next();
    if found.next().is_some() {
        return Err(asset_error(format!("duplicate {class} components")));
    }
    Ok(first)
}

pub(super) fn ai_weapon_rows(asset: &Asset) -> Result<Vec<(u64, &Object)>> {
    let Some(comp) = component(asset, "STU_993B1B10")? else {
        return Ok(Vec::new());
    };
    let rows = match field(comp, "m_CD486A71") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(rows)) => rows,
        Some(_) => return Err(asset_error("invalid AI weapon control m_CD486A71 array")),
    };
    let mut out = Vec::new();
    for item in rows {
        let row = asset
            .resolve(item)
            .filter(|r| class_name(r) == "STUAIWeaponFireControlInfo")
            .ok_or_else(|| asset_error("invalid AI weapon control row"))?;
        let slot = match field(row, "m_A60150E2") {
            Some(Value::UInt(s)) => *s,
            Some(Value::Int(s)) if *s >= 0 => *s as u64,
            _ => return Err(asset_error("invalid AI weapon slot m_A60150E2")),
        };
        out.push((slot, row));
    }
    Ok(out)
}

pub(super) fn ai_weapon_buttons(asset: &Asset) -> Result<Map<String, Json>> {
    let mut buttons = Map::new();
    for (slot, row) in ai_weapon_rows(asset)? {
        let button = match field(row, "m_4F5E7D4C") {
            Some(Value::UInt(b)) => *b,
            Some(Value::Int(b)) if *b >= 0 => *b as u64,
            _ => {
                return Err(asset_error(format!(
                    "invalid AI weapon button for slot {slot}"
                )));
            }
        };
        buttons.insert(slot.to_string(), button.into());
    }
    Ok(buttons)
}

pub(super) fn ai_weapon_controls(asset: &Asset) -> Result<Vec<Json>> {
    let view = View::plain(asset);
    let mut out = Vec::new();
    for (_, row) in ai_weapon_rows(asset)? {
        let mut encoding = Vec::new();
        out.push(view.object_value(row, &mut encoding)?);
    }
    Ok(out)
}

pub(super) fn ai_weapon_identifiers(asset: &Asset) -> Result<Map<String, Json>> {
    let mut by_slot: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    for (slot, row) in ai_weapon_rows(asset)? {
        match field(row, "m_F2810377") {
            None | Some(Value::Null) | Some(Value::Guid(0)) => continue,
            Some(Value::Guid(guid)) if guid_type(*guid) == IDENTIFIER && (guid & INDEX) != 0 => {
                by_slot
                    .entry(slot)
                    .or_default()
                    .insert(guid & 0x0FFF_FFFF_FFFF_FFFF);
            }
            Some(_) => return Err(asset_error("invalid AI weapon control identifier")),
        }
    }
    Ok(by_slot
        .into_iter()
        .map(|(slot, vals)| {
            (
                slot.to_string(),
                json!(vals.into_iter().collect::<Vec<_>>()),
            )
        })
        .collect())
}

pub(super) fn target_tags_u64(asset: &Asset) -> Result<Vec<u64>> {
    let Some(comp) = component(asset, "STUTargetTagComponent")? else {
        return Ok(Vec::new());
    };
    let items = match field(comp, "m_targetTags") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(asset_error("invalid target tag array")),
    };
    let mut out = Vec::new();
    for item in items {
        let Value::Guid(guid) = item else {
            return Err(asset_error("expected a target tag resource reference"));
        };
        if *guid == 0 {
            continue;
        }
        if guid_type(*guid) != TARGET_TAG {
            return Err(asset_error(format!(
                "invalid .06C target tag GUID {}",
                guid_name(*guid)
            )));
        }
        out.push(guid & 0x0FFF_FFFF_FFFF_FFFF);
    }
    Ok(out)
}

pub(super) fn target_tags_hex_sorted(asset: &Asset) -> Result<Vec<Json>> {
    let set: BTreeSet<u64> = target_tags_u64(asset)?.into_iter().collect();
    Ok(set.into_iter().map(|g| guid_text(g).into()).collect())
}

pub(super) type ModeBundle = (Map<String, Json>, Map<String, Json>, BTreeSet<u64>);

pub(super) fn collect_modes(install: &Install) -> Result<ModeBundle> {
    let types = Types::get();
    let mut variables = Map::new();
    let mut scripts = Map::new();
    let mut roots = BTreeSet::new();

    for guid in install.guids(MODE) {
        let asset = install.stu(guid)?;
        let ctx = |msg: &str| asset_error(format!("{}: {msg}", guid_name(guid)));
        let root = asset
            .root()
            .filter(|r| class_name(r) == "STUGameMode")
            .ok_or_else(|| ctx("expected STUGameMode root"))?;
        let mode_key = guid_text(guid);

        // Mode variables (`m_3CE93B76`)
        let vars = mode_var_pairs(&asset, root, &ctx)?;
        variables.insert(mode_key.clone(), Json::Object(vars));

        // Mode graph roots (every .01B GUID in the document)
        for g in Document::new(&asset).guids {
            if g != 0 && guid_type(g) == GRAPH {
                let idx = g & INDEX;
                if idx > 0 && idx <= 0xFFFF {
                    roots.insert(idx);
                }
            }
        }

        // Mode scripts (`m_teams`, `m_CF63B633`, `m_F88BA3B9`, `m_gameModeType`, `m_0FC17230`)
        let mut teams = Map::new();
        if let Some(Value::Array(items)) = field(root, "m_teams") {
            for item in items {
                let Some(team) = asset.resolve(item) else {
                    continue;
                };
                let number = match field(team, "m_team") {
                    Some(Value::Int(n)) if (0..=5).contains(n) => *n,
                    Some(Value::UInt(n)) if *n <= 5 => *n as i64,
                    _ => return Err(ctx("invalid mode team index")),
                };
                teams.insert(
                    number.to_string(),
                    json!({
                        "controller": mode_script_ref(team, "m_controllerScript"),
                        "body": mode_script_ref(team, "m_bodyScript"),
                    }),
                );
            }
        }
        let flag = match field(root, "m_0FC17230") {
            Some(Value::Int(v)) => *v != 0,
            Some(Value::UInt(v)) => *v != 0,
            _ => false,
        };
        let pve_enum_val = types
            .field_named(root.class, "m_gameModeType")
            .and_then(|f| types.enum_value(f.type_name, "PVE"));
        let pve = match (field(root, "m_gameModeType"), pve_enum_val) {
            (Some(Value::Int(v)), Some(expected)) => *v == expected,
            (Some(Value::UInt(v)), Some(expected)) => i64::try_from(*v).ok() == Some(expected),
            _ => false,
        };
        scripts.insert(
            mode_key,
            json!({
                "graph": mode_script_ref(root, "m_CF63B633"),
                "shared_graph": mode_script_ref(root, "m_F88BA3B9"),
                "pve": pve,
                "scripted_loading": flag,
                "teams": teams,
            }),
        );
    }

    Ok((variables, scripts, roots))
}

pub(super) fn mode_script_ref(obj: &Object, name: &str) -> Json {
    match field(obj, name) {
        Some(Value::Guid(g)) if *g != 0 && guid_type(*g) == GRAPH => guid_text(*g).into(),
        _ => Json::Null,
    }
}

pub(super) fn mode_var_pairs(
    asset: &Asset,
    root: &Object,
    ctx: &dyn Fn(&str) -> crate::Error,
) -> Result<Map<String, Json>> {
    let mut vars = Map::new();
    let Some(Value::Array(items)) = field(root, "m_3CE93B76") else {
        return Ok(vars);
    };
    for item in items {
        let pair = asset
            .resolve(item)
            .filter(|p| class_name(p) == "STUGameModeVarValuePair")
            .ok_or_else(|| ctx("invalid STUGameModeVarValuePair"))?;
        let key = match field(pair, "m_3E783677") {
            Some(Value::Guid(g)) if guid_type(*g) == IDENTIFIER => g & INDEX,
            _ => return Err(ctx("m_3E783677 must reference a .01C identifier")),
        };
        if key == 0 || key > 0xFFFF {
            return Err(ctx("mode variable identifier out of range"));
        }
        let val_obj = field(pair, "m_value")
            .and_then(|v| asset.resolve(v))
            .ok_or_else(|| ctx("missing mode variable value"))?;
        let value = match class_name(val_obj) {
            "STU_22BF1D21" => match field(val_obj, "m_value") {
                Some(Value::Guid(g)) if guid_type(*g) == IDENTIFIER => guid_text(*g).into(),
                _ => return Err(ctx("invalid STU_22BF1D21 m_value")),
            },
            "STU_43CA1D94" => match field(val_obj, "m_value") {
                Some(Value::Int(0)) | Some(Value::UInt(0)) => Json::Bool(false),
                Some(Value::Int(1)) | Some(Value::UInt(1)) => Json::Bool(true),
                _ => return Err(ctx("invalid STU_43CA1D94 m_value")),
            },
            "STU_3ED2A372" => match field(val_obj, "m_value") {
                Some(Value::Int(v)) => (*v).into(),
                Some(Value::UInt(v)) => (*v).into(),
                _ => return Err(ctx("invalid STU_3ED2A372 m_value")),
            },
            other => return Err(asset_error(format!("unsupported mode var value {other}"))),
        };
        vars.insert(key.to_string(), value);
    }
    Ok(vars)
}

pub(super) fn load_selected_maps(out: &Path) -> Result<BTreeSet<u64>> {
    let mut selected = BTreeSet::from([PRACTICE_RANGE_MAP, JUNKENSTEIN_MAP]);
    let gm_path = out.join(GAME_MAPS);
    if gm_path.is_file() {
        let gm = read_json(&gm_path)?;
        if let Some(obj) = gm.as_object() {
            for (k, row) in obj {
                let has_pvp = [
                    "escort_rail",
                    "hybrid_rail",
                    "assault_room_placeables",
                    "control_healing_rooms",
                ]
                .iter()
                .any(|field| {
                    row.get(*field).is_some_and(|v| match v {
                        Json::Array(a) => !a.is_empty(),
                        Json::Object(o) => !o.is_empty(),
                        Json::Bool(b) => *b,
                        _ => false,
                    })
                });
                if has_pvp {
                    if let Ok(guid) = parse_hex_guid(k) {
                        selected.insert(guid);
                    }
                }
            }
        }
    }
    Ok(selected)
}

pub(super) fn ai_spawner_roots(
    path: &Path,
    selected_maps: &BTreeSet<u64>,
) -> Result<(BTreeSet<u64>, BTreeSet<u64>)> {
    let table = read_json(path)?;
    let maps = table
        .get("maps")
        .and_then(Json::as_object)
        .ok_or_else(|| asset_error("ai_spawners_174.json: expected maps"))?;
    let heroes = table
        .get("heroes")
        .and_then(Json::as_object)
        .ok_or_else(|| asset_error("ai_spawners_174.json: expected heroes"))?;
    let mut roots = BTreeSet::new();
    let mut bodies = BTreeSet::new();
    for (map_id, record) in maps {
        let guid = parse_hex_guid(map_id)?;
        if !selected_maps.contains(&guid) {
            continue;
        }
        for spawner in record
            .get("spawners")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(hero_key) = spawner.get("hero").and_then(Json::as_str) {
                if let Some(body_str) = heroes
                    .get(hero_key)
                    .and_then(|h| h.get("body"))
                    .and_then(Json::as_str)
                {
                    let body_guid = parse_hex_guid(body_str)?;
                    bodies.insert(body_guid & INDEX);
                }
            }
            for r in spawner
                .get("graphs")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(s) = r.as_str() {
                    let g = parse_hex_guid(s)?;
                    let idx = g & INDEX;
                    if idx > 0 && idx <= 0xFFFF {
                        roots.insert(idx);
                    }
                }
            }
        }
    }
    Ok((roots, bodies))
}

pub(super) fn read_status_roots(path: &Path) -> Result<BTreeSet<u64>> {
    let doc = read_json(path)?;
    let mut roots = BTreeSet::new();
    if let Some(entries) = doc.get("on_apply").and_then(Json::as_object) {
        for val in entries.values() {
            if let Some(idx) = val.as_u64() {
                if idx != 0 {
                    roots.insert(idx);
                }
            }
        }
    }
    Ok(roots)
}

pub(super) fn import_graph_dependencies(
    assets: &Assets<'_>,
    roots: &BTreeSet<u64>,
    graphs: &mut BTreeMap<u64, Json>,
    edges: &mut BTreeMap<String, Vec<u64>>,
) -> Result<BTreeSet<u64>> {
    let mut pending: BTreeSet<u64> = roots.clone();
    let mut added = BTreeSet::new();
    while let Some(index) = pending.pop_first() {
        let key = index.to_string();
        if edges.contains_key(&key) {
            continue;
        }
        let asset = assets
            .graph(index)
            .ok_or_else(|| asset_error(format!("missing referenced graph {index:012X}.01B")))??;
        let view = GraphView::new(&asset);
        let children: Vec<u64> = view.graph_refs().into_iter().collect();
        for &child in &children {
            pending.insert(child);
        }
        edges.insert(key, children);
        if let std::collections::btree_map::Entry::Vacant(e) = graphs.entry(index) {
            e.insert(view.record(index)?);
            added.insert(index);
        }
    }
    Ok(added)
}

pub(super) fn possessable_entities_in_graphs<'a>(
    graph_iter: impl Iterator<Item = &'a Json>,
    bodies: &Map<String, Json>,
) -> BTreeSet<String> {
    let mut result = BTreeSet::new();
    for graph in graph_iter {
        let Some(nodes) = graph.get("nodes").and_then(Json::as_array) else {
            continue;
        };
        if !nodes
            .iter()
            .any(|n| n.get("class").and_then(Json::as_str) == Some("STU_CA861E44"))
        {
            continue;
        }
        for node in nodes {
            if node.get("class").and_then(Json::as_str) != Some("STU_B6E3C77D") {
                continue;
            }
            if let Some(guid) = node
                .get("fields")
                .and_then(|f| f.get("m_entityDefinition"))
                .and_then(|e| e.get("m_entityDef"))
                .and_then(Json::as_str)
            {
                if guid.starts_with("0x0400") && !bodies.contains_key(guid) {
                    result.insert(guid.to_owned());
                }
            }
        }
    }
    result
}

pub(super) fn record_roots(record: &Map<String, Json>) -> BTreeSet<u64> {
    let mut roots = BTreeSet::new();
    for key in ["graphs", "server_graphs"] {
        for binding in record
            .get(key)
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(idx) = binding.get("graph").and_then(Json::as_u64) {
                roots.insert(idx);
            }
        }
    }
    if let Some(idx) = record.get("manager").and_then(Json::as_u64) {
        roots.insert(idx);
    }
    for weapon in record
        .get("weapons")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(idx) = weapon.as_u64() {
            roots.insert(idx);
        }
    }
    roots
}

pub(super) fn import_possessable_entities(
    assets: &Assets<'_>,
    bodies: &Map<String, Json>,
    entities: &mut Map<String, Json>,
    graphs: &mut BTreeMap<u64, Json>,
    missing: &mut BTreeSet<u64>,
    edges: &mut BTreeMap<String, Vec<u64>>,
) -> Result<()> {
    let mut pending_entities = possessable_entities_in_graphs(graphs.values(), bodies);
    let mut processed = BTreeSet::new();
    while let Some(guid) = pending_entities.pop_first() {
        processed.insert(guid.clone());
        let index = parse_hex_guid(&guid)? & INDEX;
        let asset = assets.entity(index)?;
        let (record, refs) = body_record(
            assets,
            &asset,
            Json::Null,
            format!("entity {index:04X}").into(),
            false,
        )?;
        let mut pending_graphs = record_roots(&record);
        pending_graphs.extend(refs);
        if let Some(existing) = entities.get_mut(&guid).and_then(Json::as_object_mut) {
            for (k, v) in record {
                existing.entry(k).or_insert(v);
            }
        } else {
            entities.insert(guid, Json::Object(record));
        }

        let mut added_graphs = Vec::new();
        while let Some(g_idx) = pending_graphs.pop_first() {
            let key = g_idx.to_string();
            if missing.contains(&g_idx) || edges.contains_key(&key) {
                continue;
            }
            let Some(g_asset) = assets.graph(g_idx) else {
                missing.insert(g_idx);
                continue;
            };
            let g_asset = g_asset?;
            let view = GraphView::new(&g_asset);
            let children: Vec<u64> = view.graph_refs().into_iter().collect();
            for &child in &children {
                pending_graphs.insert(child);
            }
            edges.insert(key, children);
            if let std::collections::btree_map::Entry::Vacant(e) = graphs.entry(g_idx) {
                let rec = view.record(g_idx)?;
                added_graphs.push(rec.clone());
                e.insert(rec);
                missing.remove(&g_idx);
            }
        }
        for next in possessable_entities_in_graphs(added_graphs.iter(), bodies) {
            if !processed.contains(&next) {
                pending_entities.insert(next);
            }
        }
    }
    Ok(())
}

pub(super) fn persistent_entities_in_graphs<'a>(
    graph_iter: impl Iterator<Item = &'a Json>,
) -> BTreeSet<String> {
    let mut result = BTreeSet::new();
    for graph in graph_iter {
        for node in graph
            .get("nodes")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            if node.get("class").and_then(Json::as_str) != Some("STUStatescriptStateWeaponVolley") {
                continue;
            }
            let Some(fields) = node.get("fields").and_then(Json::as_object) else {
                continue;
            };
            let persist = fields
                .get("m_55E8761C")
                .and_then(|v| v.get("m_147777B3"))
                .and_then(Json::as_object);
            let Some(persist) = persist else {
                continue;
            };
            if persist.get("$").and_then(Json::as_str) == Some("STUConfigVarBool") {
                let val = persist.get("m_value");
                if val.is_none_or(|v| v == &json!(0) || v == &json!(false) || v.is_null()) {
                    continue;
                }
            }
            let source = fields
                .get("m_projectileEntity")
                .and_then(|v| v.get("m_entityDef"))
                .and_then(Json::as_object);
            if let Some(src) = source {
                if src.get("$").and_then(Json::as_str) == Some("STU_8556841E") {
                    if let Some(guid) = src.get("m_entityDef").and_then(Json::as_str) {
                        if !guid.is_empty() {
                            result.insert(guid.to_owned());
                        }
                    }
                }
            }
        }
    }
    result
}

pub(super) fn import_persistent_entities(
    assets: &Assets<'_>,
    graphs: &mut BTreeMap<u64, Json>,
    missing: &mut BTreeSet<u64>,
    records: &mut Map<String, Json>,
    edges: &mut BTreeMap<String, Vec<u64>>,
) -> Result<()> {
    let mut pending_entities = persistent_entities_in_graphs(graphs.values());
    while let Some(guid) = pending_entities.pop_first() {
        if records.contains_key(&guid) {
            continue;
        }
        let index = parse_hex_guid(&guid)? & INDEX;
        let asset = assets.entity(index)?;
        let (record, refs) = body_record(
            assets,
            &asset,
            Json::Null,
            format!("entity {index:04X}").into(),
            false,
        )?;
        let root = asset
            .root()
            .ok_or_else(|| asset_error(format!("persistent projectile {guid} has no root")))?;
        let Value::Map(comp_entries) = field(root, "m_componentMap")
            .ok_or_else(|| asset_error(format!("missing m_componentMap in {guid}")))?
        else {
            return Err(asset_error(format!("invalid m_componentMap in {guid}")));
        };
        let mut components: Vec<String> = comp_entries
            .iter()
            .filter_map(|(_, idx)| asset.instances.get((*idx)?)?.as_ref())
            .map(|o| class_name(o).to_owned())
            .collect();
        components.sort();

        let mut pending_graphs: BTreeSet<u64> = refs.iter().copied().collect();
        for binding in record
            .get("graphs")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(idx) = binding.get("graph").and_then(Json::as_u64) {
                pending_graphs.insert(idx);
            }
        }
        let mut sorted_refs = refs;
        sorted_refs.sort_unstable();
        records.insert(
            guid,
            json!({
                "graphs": record["graphs"],
                "graph_refs": sorted_refs,
                "components": components,
            }),
        );

        let added = import_graph_dependencies(assets, &pending_graphs, graphs, edges)?;
        for idx in &added {
            missing.remove(idx);
        }
        let new_graphs: Vec<&Json> = added.iter().filter_map(|idx| graphs.get(idx)).collect();
        for next in persistent_entities_in_graphs(new_graphs.into_iter()) {
            if !records.contains_key(&next) {
                pending_entities.insert(next);
            }
        }
    }
    Ok(())
}

/// Fixed-point transitive closure over all `0x0400...` (`.003`) entity definitions
/// referenced anywhere in the loaded graphs, importing their `.003` records and
/// all `.01B` StateScript graphs they mount or reference.
pub(super) fn import_referenced_entities(
    assets: &Assets<'_>,
    bodies: &Map<String, Json>,
    entities: &mut Map<String, Json>,
    graphs: &mut BTreeMap<u64, Json>,
    missing: &mut BTreeSet<u64>,
) -> Result<()> {
    let mut pending_entities = BTreeSet::new();
    for graph in graphs.values() {
        collect_entity_guids_in_json(graph, &mut pending_entities);
    }
    let mut attempted = BTreeSet::new();
    while let Some(guid) = pending_entities.pop_first() {
        if !attempted.insert(guid) {
            continue;
        }
        let key = guid_hex(guid);
        if bodies.contains_key(&key) || entities.contains_key(&key) {
            continue;
        }
        let index = guid & INDEX;
        let Ok(asset) = assets.entity(index) else {
            continue;
        };
        let Ok((record, refs)) = body_record(
            assets,
            &asset,
            Json::Null,
            format!("entity {index:04X}").into(),
            false,
        ) else {
            continue;
        };
        let mut pending_graphs = record_roots(&record);
        pending_graphs.extend(refs);
        entities.insert(key, Json::Object(record));

        let mut added_graphs = Vec::new();
        while let Some(g_idx) = pending_graphs.pop_first() {
            if graphs.contains_key(&g_idx) || missing.contains(&g_idx) {
                continue;
            }
            let Some(g_asset) = assets.graph(g_idx) else {
                missing.insert(g_idx);
                continue;
            };
            let g_asset = g_asset?;
            let view = GraphView::new(&g_asset);
            for child in view.graph_refs() {
                if !graphs.contains_key(&child) {
                    pending_graphs.insert(child);
                }
            }
            let rec = view.record(g_idx)?;
            added_graphs.push(rec.clone());
            graphs.insert(g_idx, rec);
            missing.remove(&g_idx);
        }
        for rec in &added_graphs {
            collect_entity_guids_in_json(rec, &mut pending_entities);
        }
    }
    Ok(())
}

pub(super) fn prepare_junkenstein(
    assets: &Assets<'_>,
    bodies: &Map<String, Json>,
    graphs: &mut BTreeMap<u64, Json>,
    missing: &mut BTreeSet<u64>,
) -> Result<Json> {
    let original: BTreeSet<u64> = graphs.keys().copied().collect();
    let mut entities = Map::new();
    let mut pairs = Map::new();
    let mut pending: BTreeSet<u64> = BTreeSet::from([0x0079, 0x0CA7, 0x156C]);

    let mode_asset = assets.entity(0x16B2)?;
    let (mode_rec, mode_roots) = body_record(
        assets,
        &mode_asset,
        Json::Null,
        "Junkenstein mode entity".into(),
        false,
    )?;
    if mode_rec["script_component"].is_null() || !mode_roots.is_empty() {
        return Err(asset_error(
            "16B2.003 must supply the empty mode script component",
        ));
    }
    entities.insert("0x04000000000016B2".into(), Json::Object(mode_rec));

    for (index, label, expected_root) in [
        (0x26B0u64, "Summoner Photon Barrier", 0x0033u64),
        (0x3C53u64, "Vengeful Ghost", 0x2B72u64),
    ] {
        let asset = assets.entity(index)?;
        let (mut rec, roots) = body_record(assets, &asset, Json::Null, label.into(), false)?;
        if rec["script_component"].is_null() || roots != vec![expected_root] {
            return Err(asset_error(format!("{index:04X}.003 unexpected roots")));
        }
        rec.insert("target_tags".into(), json!(target_tags_u64(&asset)?));
        entities.insert(guid_hex(0x0400_0000_0000_0000 | index), Json::Object(rec));
        pending.extend(roots);
    }

    for (hero, body, controller) in JUNKENSTEIN_ENEMIES {
        let hero_key = guid_hex(0x02E0_0000_0000_0000 | hero);
        let body_key = guid_hex(0x0400_0000_0000_0000 | body);
        let controller_key = guid_hex(0x0400_0000_0000_0000 | controller);
        pairs.insert(
            hero_key.clone(),
            json!({"body": body_key, "controller": controller_key}),
        );
        for (index, key, is_body) in [(body, body_key, true), (controller, controller_key, false)] {
            let asset = assets.entity(index)?;
            let (mut rec, roots) = body_record(
                assets,
                &asset,
                if is_body { json!(hero_key) } else { Json::Null },
                format!("Junkenstein {index:04X}").into(),
                true,
            )?;
            if !is_body {
                rec.insert(
                    "ai_weapon_controls".into(),
                    Json::Array(ai_weapon_controls(&asset)?),
                );
                rec.insert(
                    "ai_weapon_identifiers".into(),
                    Json::Object(ai_weapon_identifiers(&asset)?),
                );
            }
            entities.insert(key, Json::Object(rec));
            pending.extend(roots);
        }
    }

    while let Some(index) = pending.pop_first() {
        if graphs.contains_key(&index) {
            continue;
        }
        let Some(asset) = assets.graph(index) else {
            if missing.contains(&index) {
                continue;
            }
            return Err(asset_error(format!(
                "new Junkenstein encounter dependency is missing: {index:012X}.01B"
            )));
        };
        let asset = asset?;
        let view = GraphView::new(&asset);
        let record = view.record(index)?;
        for child in view.graph_refs() {
            pending.insert(child);
        }
        graphs.insert(index, record);
        missing.remove(&index);
    }

    let mut player_tags = Map::new();
    for body_key in bodies.keys() {
        let index = parse_hex_guid(body_key)? & INDEX;
        let asset = assets.entity(index)?;
        player_tags.insert(body_key.clone(), json!(target_tags_u64(&asset)?));
    }

    let added_graphs: Vec<u64> = graphs
        .keys()
        .copied()
        .filter(|idx| !original.contains(idx))
        .collect();

    Ok(json!({
        "pairs": pairs,
        "entities": entities,
        "added_graphs": added_graphs,
        "player_target_tags": player_tags,
    }))
}

pub(super) fn round_trip_f32_json(value: &Json) -> Result<Json> {
    match value {
        Json::Number(n) => {
            if let Some(u) = n.as_u64() {
                Ok(Json::from(u))
            } else if let Some(i) = n.as_i64() {
                Ok(Json::from(i))
            } else if let Some(f) = n.as_f64() {
                float_val(true, f)
            } else {
                Ok(value.clone())
            }
        }
        Json::Array(items) => items.iter().map(round_trip_f32_json).collect(),
        Json::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                out.insert(k.clone(), round_trip_f32_json(v)?);
            }
            Ok(Json::Object(out))
        }
        _ => Ok(value.clone()),
    }
}

pub(super) fn attach_stock_models(install: &Install, bodies: &mut Map<String, Json>) -> Result<()> {
    let outputs = model::derive_stock_models(install)?;
    if outputs.len() < 2 {
        return Err(asset_error("derive_stock_models did not produce 2 outputs"));
    }
    let anchors: Json = serde_json::from_slice(&outputs[0].bytes)
        .map_err(|e| asset_error(format!("stock anchors JSON: {e}")))?;
    let skeletons: Json = serde_json::from_slice(&outputs[1].bytes)
        .map_err(|e| asset_error(format!("stock skeletons JSON: {e}")))?;

    if let Some(anchor_bodies) = anchors.get("bodies").and_then(Json::as_object) {
        for (body_key, rows) in anchor_bodies {
            let Some(body_obj) = bodies.get_mut(body_key).and_then(Json::as_object_mut) else {
                continue;
            };
            let mut models = Vec::new();
            for row in rows.as_array().into_iter().flatten() {
                let skin = row["skin"].as_str().unwrap_or("0x0000000000000000");
                let mut hardpoints: Vec<String> = row["hardpoints"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                hardpoints.sort();
                models.push(json!({
                    "skin": skin,
                    "hardpoints": hardpoints,
                    "reference_positions": round_trip_f32_json(&row["reference_positions"])?,
                }));
            }
            body_obj.insert("model_hardpoints".into(), Json::Array(models));
        }
    }

    if let Some(skel_bodies) = skeletons.get("bodies").and_then(Json::as_object) {
        for (body_key, rig) in skel_bodies {
            let Some(models) = bodies
                .get_mut(body_key)
                .and_then(|b| b.get_mut("model_hardpoints"))
                .and_then(Json::as_array_mut)
            else {
                continue;
            };
            let skin = rig["skin"].as_str().unwrap_or("0x0000000000000000");
            let Some(target) = models
                .iter_mut()
                .find(|m| m.get("skin").and_then(Json::as_str) == Some(skin))
                .and_then(Json::as_object_mut)
            else {
                continue;
            };
            let mut bones: BTreeMap<u64, Json> = BTreeMap::new();
            for bone in rig["bones"].as_array().into_iter().flatten() {
                if let Some(id) = bone.get("id").and_then(Json::as_u64) {
                    bones.insert(id, round_trip_f32_json(&bone["model_reference_matrix"])?);
                }
            }
            let rows: Vec<Json> = bones.into_iter().map(|(id, m)| json!([id, m])).collect();
            target.insert("reference_bones".into(), Json::Array(rows));
        }
    }

    Ok(())
}

pub(super) fn load_wheel_assets(install: &Install) -> Result<(Json, Json)> {
    let outputs = enriched::derive_wheel_assets(install)?;
    if outputs.len() < 2 {
        return Err(asset_error("derive_wheel_assets did not produce 2 outputs"));
    }
    let cats: Json = serde_json::from_slice(&outputs[0].bytes)
        .map_err(|e| asset_error(format!("asset_categories JSON: {e}")))?;
    let tex: Json = serde_json::from_slice(&outputs[1].bytes)
        .map_err(|e| asset_error(format!("asset_textures JSON: {e}")))?;
    Ok((cats["assets"].clone(), tex["assets"].clone()))
}

pub(super) fn collect_rulesets(
    install: &Install,
    heroes: &Map<String, Json>,
) -> Result<(Vec<Json>, Map<String, Json>)> {
    let mut schema_cache: HashMap<u64, BTreeMap<u64, Json>> = HashMap::new();
    let mut load_schema = |schema_guid: u64| -> Result<BTreeMap<u64, Json>> {
        if let Some(cached) = schema_cache.get(&schema_guid) {
            return Ok(cached.clone());
        }
        let asset = install.stu(schema_guid)?;
        let root = asset
            .root()
            .filter(|r| class_name(r) == "STUGameRulesetSchema")
            .ok_or_else(|| {
                asset_error(format!(
                    "{}: expected STUGameRulesetSchema",
                    guid_name(schema_guid)
                ))
            })?;
        let mut entries = BTreeMap::new();
        if let Some(Value::Array(items)) = field(root, "m_entries") {
            for item in items {
                let entry = asset
                    .resolve(item)
                    .filter(|e| class_name(e) == "STUGameRulesetSchemaEntry")
                    .ok_or_else(|| asset_error("invalid STUGameRulesetSchemaEntry"))?;
                let key = match field(entry, "m_3E783677") {
                    Some(Value::Guid(g)) if guid_type(*g) == IDENTIFIER => g & INDEX,
                    _ => return Err(asset_error("invalid ruleset schema entry key")),
                };
                let val_obj = field(entry, "m_value")
                    .and_then(|v| asset.resolve(v))
                    .ok_or_else(|| asset_error("missing ruleset schema entry value"))?;
                let value = match class_name(val_obj) {
                    "STU_776E5ADD" => match field(val_obj, "m_default") {
                        Some(Value::Guid(g)) if guid_type(*g) == IDENTIFIER => {
                            guid_hex(0x0D80_0000_0000_0000 | (g & INDEX)).into()
                        }
                        _ => return Err(asset_error("invalid STU_776E5ADD m_default")),
                    },
                    "STU_8A8AA0A4" => match field(val_obj, "m_default") {
                        Some(Value::Int(0)) | Some(Value::UInt(0)) => Json::Bool(false),
                        Some(Value::Int(1)) | Some(Value::UInt(1)) => Json::Bool(true),
                        _ => return Err(asset_error("invalid STU_8A8AA0A4 m_default")),
                    },
                    "STU_118786E9" => match field(val_obj, "m_default") {
                        Some(Value::Int(v)) => (*v).into(),
                        Some(Value::UInt(v)) => (*v).into(),
                        _ => return Err(asset_error("invalid STU_118786E9 m_default")),
                    },
                    "STU_A499C365" => match field(val_obj, "m_default") {
                        Some(Value::Float(v)) => float_val(true, *v)?,
                        _ => return Err(asset_error("invalid STU_A499C365 m_default")),
                    },
                    other => {
                        return Err(asset_error(format!(
                            "unsupported 0C6 default class {other}"
                        )));
                    }
                };
                entries.insert(key, value);
            }
        }
        schema_cache.insert(schema_guid, entries.clone());
        Ok(entries)
    };

    let mut defaults_of = |asset_guid: u64, root_class: &str| -> Result<BTreeMap<u64, Json>> {
        let asset = install.stu(asset_guid)?;
        let root = asset
            .root()
            .filter(|r| class_name(r) == root_class)
            .ok_or_else(|| {
                asset_error(format!("{}: expected {root_class}", guid_name(asset_guid)))
            })?;
        let mut out = BTreeMap::new();
        if let Some(Value::Array(refs)) = field(root, "m_gameRulesetSchemas") {
            for r in refs {
                if let Value::Guid(g) = r {
                    if *g != 0 && guid_type(*g) == RULESET_SCHEMA {
                        let schema_guid = guid_from_parts(RULESET_SCHEMA, g & INDEX);
                        for (k, v) in load_schema(schema_guid)? {
                            out.entry(k).or_insert(v);
                        }
                    }
                }
            }
        }
        Ok(out)
    };

    let mut hero_defaults: BTreeMap<String, BTreeMap<u64, Json>> = BTreeMap::new();
    let mut sorted_heroes: Vec<&String> = heroes.keys().collect();
    sorted_heroes.sort();
    for hero_key in sorted_heroes {
        let hero_guid = parse_hex_guid(hero_key)?;
        let canonical = guid_hex(hero_guid);
        let vals = defaults_of(guid_from_parts(HERO, hero_guid & INDEX), "STUHero")?;
        hero_defaults.insert(canonical, vals);
    }

    let mut hero_defaults_json = Map::new();
    for (hero_key, vals) in &hero_defaults {
        let mut map = Map::new();
        for (k, v) in vals {
            map.insert(k.to_string(), v.clone());
        }
        hero_defaults_json.insert(hero_key.clone(), Json::Object(map));
    }

    let primary_modes: BTreeSet<u64> = RULESET_MODES.into_iter().collect();
    let mut all_modes: BTreeSet<u64> = primary_modes.clone();
    for guid in install.guids(MODE) {
        all_modes.insert(guid & 0x0FFF_FFFF_FFFF_FFFF);
    }

    let mut profiles = Vec::with_capacity(all_modes.len());
    for mode_guid in all_modes {
        let canonical = guid_hex(mode_guid);
        let Ok(mode_vals) = defaults_of(guid_from_parts(MODE, mode_guid & INDEX), "STUGameMode")
        else {
            if primary_modes.contains(&mode_guid) {
                return Err(asset_error(format!(
                    "failed to load primary mode ruleset {canonical}"
                )));
            }
            continue;
        };
        let mut rows: Vec<Json> = mode_vals
            .iter()
            .map(|(k, v)| json!({"id": k, "value": v}))
            .collect();
        if primary_modes.contains(&mode_guid) {
            for (hero_key, vals) in &hero_defaults {
                for (k, v) in vals {
                    if !mode_vals.contains_key(k) {
                        rows.push(json!({"id": k, "body": hero_key, "value": v}));
                    }
                }
            }
        }
        if !rows.is_empty() || primary_modes.contains(&mode_guid) {
            profiles.push(json!({"mode": canonical, "rules": rows}));
        }
    }
    Ok((profiles, hero_defaults_json))
}

pub(super) fn apply_target_tags_and_component92(
    assets: &Assets<'_>,
    bundle: &mut Json,
) -> Result<()> {
    for ptr in ["/bodies", "/entities", "/junkenstein/entities"] {
        let Some(records) = bundle.pointer_mut(ptr).and_then(Json::as_object_mut) else {
            continue;
        };
        for (key, record) in records {
            let index = parse_hex_guid(key)? & INDEX;
            let asset = assets.entity(index)?;
            let tags = target_tags_hex_sorted(&asset)?;
            let comp92 = component(&asset, "STU_76AF64F0")?.is_some();
            if let Some(obj) = record.as_object_mut() {
                obj.insert("target_tags".into(), Json::Array(tags));
                obj.insert("component92_present".into(), Json::Bool(comp92));
            }
        }
    }
    Ok(())
}

pub(super) fn read_json(path: &Path) -> Result<Json> {
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(|e| asset_error(format!("{}: {e}", path.display())))
}

pub(super) fn parse_hex_guid(text: &str) -> Result<u64> {
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .ok_or_else(|| asset_error(format!("expected hex GUID, got {text:?}")))?;
    u64::from_str_radix(hex, 16).map_err(|_| asset_error(format!("invalid hex GUID {text:?}")))
}
