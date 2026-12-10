//! Pure-Rust StateScript graph bundle (`data/game_graphs_174.json.gz`).
//!
//! Combines `tools/extract_game_graphs.py`, `scripts/runtime_install.py`,
//! `scripts/runtime_rulesets.py`, `scripts/runtime_graph_closure.py`,
//! `scripts/runtime_possessables.py`, `scripts/runtime_projectiles.py`,
//! `tools/prepare_junkenstein_runtime.py`, `scripts/build_runtime_state_metadata.py`,
//! `orpheus_runtime::target_tags`, and `orpheus_runtime::state_groups` into one
//! zero-XML pure-Rust derivation directly over STUv2 assets.
//!
//! DragonML-equivalent STUv2 traversal (`View` / `GraphView` / `Document`) is
//! adapted from `imunproductive/lucy` (`9e86d7b0`, MIT license) `graphs.rs`.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fs,
    io::Write,
    path::Path,
};

use flate2::{Compression, write::GzEncoder};
use orpheus_stu::{Asset, Kind, Object, Types, Value, types::Field};
use serde_json::{Map, Value as Json, json};

use crate::{
    Install, Output, Result, asset_error, enriched, guid_from_parts, guid_hex, guid_name,
    guid_type,
    heroes::GAME_HEROES,
    maps::{self, GAME_MAPS, JUNKENSTEIN_MAP, PRACTICE_RANGE_MAP},
    model,
    spawners::AI_SPAWNERS,
    status_scripts::STATUS_SCRIPTS,
};

pub const GAME_GRAPHS: &str = "data/game_graphs_174.json.gz";

const ENTITY: u16 = 0x003;
const GRAPH: u16 = 0x01B;
const IDENTIFIER: u16 = 0x01C;
const TARGET_TAG: u16 = 0x06C;
const HERO: u16 = 0x075;
const MODE: u16 = 0x0C5;
const RULESET_SCHEMA: u16 = 0x0C6;
const INDEX: u64 = 0xFFFF_FFFF_FFFF;

const STU_STATESCRIPT_COMPONENT: u32 = 0xFD02_4F42;

const ROOT_GRAPHS: [u64; 25] = [
    0x13C1, // Practice Range controller
    0x0C90, // PvP controller
    0x288A, // hero select host
    0x288B, // hero select screen
    0x288D, // hero select team list
    0x20E4, // weapon and ability HUD
    0x13C0, // Practice Range mode
    0x0F4A, // PvP mode
    0x0E8E, // Assault capture point
    0x0B78, // Assault capture outline and waypoint
    0x1225, // Escort payload
    0x0C78, // Payload gate impact animation
    0x0D32, // Escort spawn doors
    0x19FA, // Eichenwalde checkpoint gate debris
    0x0E41, // Eichenwalde gate rubble animation
    0x00F6, // Spawn-room no-entry sign
    0x0FA8, // Spawn-room barrier
    0x0D73, // Spawn-room visibility overlay
    0x0EC2, // Control mode
    0x027F, // PvP victory and defeat presentation
    0x224E, // One-shot objective capture effect
    0x0C8E, // PvP mode body
    0x0258, // Biotic Field
    0x151A, // Minefield deployed mine
    0x261E, // Minefield deployed mine companion graph
];

const PRACTICE_STATUS_ROOTS: [u64; 8] = [
    0x0D62, 0x01CE, 0x0216, 0x0217, 0x0046, 0x265F, 0x298B, 0x26F8,
];

const RULESET_MODES: [u64; 7] = [
    0x0230_0000_0000_0018, // Practice Range
    0x0230_0000_0000_0003, // Junkenstein
    0x0230_0000_0000_002A, // Junkenstein Endless
    0x0230_0000_0000_0014, // Assault
    0x0230_0000_0000_0015, // Escort
    0x0230_0000_0000_0016, // Hybrid
    0x0230_0000_0000_0017, // Control
];

const JUNKENSTEIN_ENEMIES: [(u64, u64, u64); 8] = [
    (0x175, 0x16BE, 0x16C0), // Zomnic
    (0x176, 0x16D6, 0x16D7), // Shock-Tire
    (0x177, 0x171C, 0x171D), // Zombardier
    (0x002, 0x0022, 0x1958), // Reaper
    (0x004, 0x00E4, 0x172E), // Mercy / The Witch
    (0x016, 0x26F0, 0x1DD3), // Symmetra
    (0x040, 0x028F, 0x1959), // Roadhog
    (0x065, 0x0380, 0x16FB), // Junkrat
];

const LAYOUT: [&str; 4] = ["m_pos", "m_displayName", "m_comment", "m_F008EA57"];
const NODE_KEYS: [(&str, &str); 6] = [
    ("m_uniqueID", "uid"),
    ("m_871A8203", "rid"),
    ("m_602E1F8F", "remote"),
    ("m_26B6454C", "state"),
    ("m_clientOnly", "client_only"),
    ("m_serverOnly", "server_only"),
];
const LISTS: [(&str, &str); 3] = [
    ("m_states", "states"),
    ("m_entries", "entries"),
    ("m_remoteSyncNodes", "remote"),
];

pub fn derive(install: &Install, out: &Path) -> Result<Vec<Output>> {
    derive_with_progress(
        install,
        out,
        crate::ProgressCtx {
            step_index: 1,
            total_steps: 1,
            step_name: "graphs",
            sink: &crate::NoopProgress,
        },
    )
}

pub fn derive_with_progress(
    install: &Install,
    out: &Path,
    progress: crate::ProgressCtx<'_>,
) -> Result<Vec<Output>> {
    progress.report(0, 8, "modes & spawners");
    let assets = Assets::new(install);
    let selected_maps = load_selected_maps(out)?;
    let heroes_doc = read_json(&out.join(GAME_HEROES))?;
    let heroes = heroes_doc
        .as_object()
        .ok_or_else(|| asset_error("game_heroes_174.json: expected an object"))?;

    // 1. Mode variables, mode scripts, and mode graph roots (all .0C5 assets)
    let (mode_variables, mode_scripts, mode_roots) = collect_modes(install)?;

    // 2. AI spawner graph roots and bodies for selected maps
    let (ai_roots, ai_bodies) = ai_spawner_roots(&out.join(AI_SPAWNERS), &selected_maps)?;

    // 3. Base 32 hero bodies + AI spawner entities + AI associations
    let mut queue: VecDeque<u64> = VecDeque::new();
    let mut bodies = Map::new();
    for (hero, entry) in heroes {
        let body =
            parse_hex_guid(entry.get("body").and_then(Json::as_str).ok_or_else(|| {
                asset_error(format!("game_heroes_174.json: {hero} has no body"))
            })?)?;
        let name = entry.get("name").cloned().unwrap_or(Json::Null);
        let asset = assets.entity(body & INDEX)?;
        let (record, used) = body_record(&assets, &asset, json!(hero), name, false)?;
        bodies.insert(guid_hex(body), Json::Object(record));
        queue.extend(used);
    }

    let mut entities = Map::new();
    for index in &ai_bodies {
        let asset = assets.entity(*index)?;
        let name = format!("entity {index:04X}");
        let (record, used) = body_record(&assets, &asset, Json::Null, name.into(), true)?;
        entities.insert(
            guid_hex(0x0400_0000_0000_0000 | index),
            Json::Object(record),
        );
        queue.extend(used);
    }
    let associations: BTreeSet<u64> = entities
        .values()
        .filter_map(|row| row.get("ai_association").and_then(Json::as_u64))
        .collect();
    for def_guid in associations {
        let key = guid_hex(def_guid);
        if entities.contains_key(&key) {
            continue;
        }
        let index = def_guid & INDEX;
        let asset = assets.entity(index)?;
        let name = format!("AI entity {index:04X}");
        let (record, used) = body_record(&assets, &asset, Json::Null, name.into(), false)?;
        entities.insert(key, Json::Object(record));
        queue.extend(used);
    }

    // 4. Base BFS graph closure
    progress.report(1, 8, "base graph closure");
    for root in ROOT_GRAPHS {
        queue.push_back(root);
    }
    for root in &ai_roots {
        queue.push_back(*root);
    }
    for root in &mode_roots {
        queue.push_back(*root);
    }

    let mut graphs: BTreeMap<u64, Json> = BTreeMap::new();
    let mut missing: BTreeSet<u64> = BTreeSet::new();
    while let Some(index) = queue.pop_front() {
        if graphs.contains_key(&index) || missing.contains(&index) {
            continue;
        }
        let Some(asset) = assets.graph(index) else {
            missing.insert(index);
            continue;
        };
        let asset = asset?;
        let view = GraphView::new(&asset);
        let record = view.record(index)?;
        for child in view.graph_refs() {
            queue.push_back(child);
        }
        graphs.insert(index, record);
    }

    let mut root_graphs: BTreeSet<u64> = ROOT_GRAPHS.into_iter().collect();
    root_graphs.extend(&ai_roots);
    root_graphs.extend(&mode_roots);

    // 5. Placed map objective/room graph roots closure
    progress.report(2, 8, "map & status graphs");
    let map_roots: BTreeSet<u64> = maps::map_graph_roots(install)?
        .into_iter()
        .map(u64::from)
        .collect();
    let mut unused_edges = BTreeMap::new();
    import_graph_dependencies(&assets, &map_roots, &mut graphs, &mut unused_edges)?;

    // 6. Status script roots closure -> `status_graph_dependencies`
    let mut status_roots = read_status_roots(&out.join(STATUS_SCRIPTS))?;
    status_roots.extend(PRACTICE_STATUS_ROOTS);
    let mut status_edges: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let status_added =
        import_graph_dependencies(&assets, &status_roots, &mut graphs, &mut status_edges)?;
    for idx in &status_added {
        missing.remove(idx);
    }

    // 7. Possessable alternate bodies closure -> `possessable_graph_dependencies`
    progress.report(3, 8, "possessables & projectiles");
    let mut possessable_edges: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    import_possessable_entities(
        &assets,
        &bodies,
        &mut entities,
        &mut graphs,
        &mut missing,
        &mut possessable_edges,
    )?;

    // 8. Persistent projectile definitions closure -> `persistent_projectiles` + `projectile_graph_dependencies`
    let mut persistent_projectiles = Map::new();
    let mut projectile_edges: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    import_persistent_entities(
        &assets,
        &mut graphs,
        &mut missing,
        &mut persistent_projectiles,
        &mut projectile_edges,
    )?;

    // 9. Junkenstein encounter overlay
    progress.report(4, 8, "encounter overlays");
    let junkenstein = prepare_junkenstein(&assets, &bodies, &mut graphs, &mut missing)?;

    // 9b. Transitive closure of all 0x0400... (.003) entities & .01B graphs referenced by graphs
    import_referenced_entities(&assets, &bodies, &mut entities, &mut graphs, &mut missing)?;

    // 10. Stock model hardpoints & reference bone transforms on the 32 bodies
    progress.report(5, 8, "32 model skeletons");
    attach_stock_models(install, &mut bodies)?;

    // 11. Wheel asset_categories and asset_textures
    progress.report(6, 8, "wheel & rulesets");
    let (asset_categories, asset_textures) = load_wheel_assets(install)?;

    // 12. Mode rulesets (all .0C5 modes + .075 / .0C6 hero defaults)
    let (mode_rulesets, hero_ruleset_defaults) = collect_rulesets(install, heroes)?;

    // 13. Target tags (`["0x0D60...", ...]`) & `component92_present` on bodies, entities, junkenstein.entities
    let mut bundle = Map::new();
    bundle.insert("version".into(), 1.into());
    let mut body_keys: Vec<String> = bodies.keys().cloned().collect();
    body_keys.sort();
    bundle.insert(
        "roots".into(),
        json!({"bodies": body_keys, "graphs": root_graphs}),
    );
    bundle.insert("bodies".into(), Json::Object(bodies));
    bundle.insert("entities".into(), Json::Object(entities));
    bundle.insert("missing".into(), json!(missing));
    bundle.insert("graphs".into(), Json::Array(graphs.into_values().collect()));
    bundle.insert("mode_variables".into(), Json::Object(mode_variables));
    bundle.insert("mode_scripts".into(), Json::Object(mode_scripts));
    bundle.insert("mode_rulesets".into(), Json::Array(mode_rulesets));
    bundle.insert(
        "hero_ruleset_defaults".into(),
        Json::Object(hero_ruleset_defaults),
    );
    bundle.insert("status_graph_dependencies".into(), json!(status_edges));
    bundle.insert(
        "possessable_graph_dependencies".into(),
        json!(possessable_edges),
    );
    bundle.insert(
        "persistent_projectiles".into(),
        Json::Object(persistent_projectiles),
    );
    bundle.insert(
        "projectile_graph_dependencies".into(),
        json!(projectile_edges),
    );
    bundle.insert("junkenstein".into(), junkenstein);
    bundle.insert("asset_categories".into(), asset_categories);
    bundle.insert("asset_textures".into(), asset_textures);

    let mut bundle_val = Json::Object(bundle);
    progress.report(7, 8, "target tags, mirror components & gzip");
    apply_target_tags_and_component92(&assets, &mut bundle_val)?;
    attach_entity_mirror_components(&assets, &mut bundle_val);
    crate::raycast_receivers::attach_raycast_receivers(install, &mut bundle_val)?;
    projectile_fields::attach_projectile_fields(&mut bundle_val);

    let text = serde_json::to_vec(&bundle_val).expect("JSON values serialize");
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(9));
    encoder.write_all(&text)?;
    let bytes = encoder.finish()?;
    progress.report(8, 8, GAME_GRAPHS);
    Ok(vec![Output {
        path: GAME_GRAPHS.into(),
        bytes,
    }])
}

// ---------------------------------------------------------------------------
// Asset index
// ---------------------------------------------------------------------------

fn collect_entity_guids_in_json(value: &Json, out: &mut BTreeSet<u64>) {
    match value {
        Json::Object(map) => {
            for (k, v) in map {
                if k.len() == 18 && k.starts_with("0x0400") {
                    if let Ok(guid) = u64::from_str_radix(&k[2..], 16) {
                        out.insert(guid);
                    }
                }
                collect_entity_guids_in_json(v, out);
            }
        }
        Json::Array(items) => {
            for v in items {
                collect_entity_guids_in_json(v, out);
            }
        }
        Json::String(s) if s.len() == 18 && s.starts_with("0x0400") => {
            if let Ok(guid) = u64::from_str_radix(&s[2..], 16) {
                out.insert(guid);
            }
        }
        _ => {}
    }
}

/// Inspect `.003` CASC entity definitions referenced anywhere in the graph bundle
/// and record `(has STUTargetTagComponent #26, has STUHealthComponent #51)`.
fn attach_entity_mirror_components(assets: &Assets<'_>, bundle: &mut Json) {
    let mut entity_guids = BTreeSet::new();
    collect_entity_guids_in_json(bundle, &mut entity_guids);
    let mut mirror_map = Map::new();
    for guid in entity_guids {
        let Ok(asset) = assets.entity(guid & INDEX) else {
            continue;
        };
        let doc = Document::new(&asset);
        let mut has_target_tag = false;
        let mut has_health = false;
        for (obj, _) in &doc.objects {
            match class_name(obj) {
                "STUTargetTagComponent" => has_target_tag = true,
                "STUHealthComponent" => has_health = true,
                _ => {}
            }
        }
        if has_target_tag || has_health {
            mirror_map.insert(guid_hex(guid), json!([has_target_tag, has_health]));
        }
    }
    if let Some(obj) = bundle.as_object_mut() {
        obj.insert("entity_mirror_components".into(), Json::Object(mirror_map));
    }
}

struct Assets<'a> {
    install: &'a Install,
    graphs: HashMap<u64, u64>,
    entities: HashMap<u64, u64>,
}

impl<'a> Assets<'a> {
    fn new(install: &'a Install) -> Self {
        let by_index = |kind| {
            install
                .guids(kind)
                .into_iter()
                .map(|guid| (guid & INDEX, guid))
                .collect()
        };
        Self {
            install,
            graphs: by_index(GRAPH),
            entities: by_index(ENTITY),
        }
    }

    fn graph(&self, index: u64) -> Option<Result<Asset>> {
        let guid = *self.graphs.get(&index)?;
        let bytes = self.install.raw(guid).ok()?;
        Some(
            orpheus_stu::read(&bytes)
                .map_err(|error| asset_error(format!("{}: {error}", guid_name(guid)))),
        )
    }

    fn entity(&self, index: u64) -> Result<Asset> {
        let guid = self
            .entities
            .get(&index)
            .ok_or_else(|| asset_error(format!("no entity definition {index:012X}.003")))?;
        self.install.stu(*guid)
    }
}

// ---------------------------------------------------------------------------
// DragonML-equivalent STUv2 view (adapted from imunproductive/lucy, MIT)
// ---------------------------------------------------------------------------

fn guid_text(guid: u64) -> String {
    if guid_type(guid) == 0x1000 {
        return format!("0x{:016X}", u64::MAX);
    }
    format!("0x{:016X}", guid & 0x0FFF_FFFF_FFFF_FFFF)
}

fn fields(object: &Object) -> impl Iterator<Item = (&'static Field, &Value)> {
    Types::get().fields(object.class).map(move |field| {
        let value = object
            .fields
            .iter()
            .find(|(hash, _)| *hash == field.hash)
            .map_or(&field.default, |(_, value)| value);
        (field, value)
    })
}

fn field<'a>(object: &'a Object, name: &str) -> Option<&'a Value> {
    object.get(name)
}

fn class_name(object: &Object) -> &'static str {
    object.class_name().unwrap_or("STUInstance")
}

fn address(object: &Object) -> usize {
    std::ptr::from_ref(object) as usize
}

fn is_plug(object: &Object) -> bool {
    let types = Types::get();
    types.field_named(object.class, "m_links").is_some()
        && types.field_named(object.class, "m_parentNode").is_some()
}

fn is_attribute(asset: &Asset, value: &Value) -> bool {
    match value {
        Value::Null | Value::Int(_) | Value::UInt(_) | Value::Float(_) | Value::String(_) => true,
        Value::Instance(_) => asset.resolve(value).is_none(),
        _ => false,
    }
}

fn scalar(field: &Field, value: &Value) -> Result<Json> {
    Ok(match value {
        Value::Int(number) => (*number).into(),
        Value::UInt(number) => (*number).into(),
        Value::Float(number) => float_val(field.ty.kind == Kind::F32, *number)?,
        Value::String(text) => scalar_text(text),
        _ => Json::Null,
    })
}

fn float_val(single: bool, number: f64) -> Result<Json> {
    if number.is_nan() {
        return Ok("NaN".into());
    }
    if !number.is_finite() {
        return Err(asset_error("nonfinite numeric value"));
    }
    let number = if single {
        format!("{}", number as f32)
            .parse::<f64>()
            .expect("a float reads back")
    } else {
        number
    };
    Ok(serde_json::Number::from_f64(number).map_or(Json::Null, Json::Number))
}

fn scalar_text(text: &str) -> Json {
    if text == "{null}" {
        return Json::Null;
    }
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if !unsigned.is_empty() && unsigned.bytes().all(|byte| byte.is_ascii_digit()) {
        if let Ok(number) = text.parse::<i64>() {
            return number.into();
        }
        if let Ok(number) = text.trim_start_matches('+').parse::<u64>() {
            return number.into();
        }
    }
    if is_float_text(unsigned) {
        if let Ok(number) = text.replace(',', ".").parse::<f64>() {
            if let Some(number) = serde_json::Number::from_f64(number) {
                return Json::Number(number);
            }
        }
    }
    Json::String(text.to_owned())
}

fn is_float_text(text: &str) -> bool {
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let mantissa_ok = match mantissa.find(['.', ',']) {
        Some(at) => {
            let (whole, fraction) = (&mantissa[..at], &mantissa[at + 1..]);
            digits(whole) && digits(fraction) && (!whole.is_empty() || !fraction.is_empty())
        }
        None => !mantissa.is_empty() && digits(mantissa),
    };
    let exponent_ok = exponent.is_none_or(|part| {
        let part = part.strip_prefix(['+', '-']).unwrap_or(part);
        !part.is_empty() && digits(part)
    });
    mantissa_ok && exponent_ok
}

fn vector(field: &Field, values: &[f32]) -> Result<Json> {
    let names: &[&str] = match field.type_name {
        "teVec2" => &["X", "Y"],
        "teVec3" => &["X", "Y", "Z"],
        "teVec3A" | "teVec4" | "teQuat" => &["X", "Y", "Z", "W"],
        "teColorRGB" => &["R", "G", "B"],
        "teColorRGBA" => &["R", "G", "B", "A"],
        other => return Err(asset_error(format!("unsupported vector type {other}"))),
    };
    let mut out = Map::new();
    out.insert("$".into(), field.type_name.into());
    for (name, value) in names.iter().zip(values) {
        out.insert((*name).into(), float_val(true, f64::from(*value))?);
    }
    Ok(Json::Object(out))
}

struct Document<'a> {
    objects: Vec<(&'a Object, Option<&'static str>)>,
    guids: Vec<u64>,
}

impl<'a> Document<'a> {
    fn new(asset: &'a Asset) -> Self {
        let mut document = Self {
            objects: Vec::new(),
            guids: Vec::new(),
        };
        let mut seen = HashSet::new();
        if let Some(root) = asset.root() {
            document.object(asset, root, None, &mut seen);
        }
        document
    }

    fn object(
        &mut self,
        asset: &'a Asset,
        object: &'a Object,
        name: Option<&'static str>,
        seen: &mut HashSet<usize>,
    ) {
        if !seen.insert(address(object)) {
            return;
        }
        self.objects.push((object, name));
        for (field, value) in fields(object) {
            self.value(asset, value, Some(field.name), seen);
        }
    }

    fn value(
        &mut self,
        asset: &'a Asset,
        value: &'a Value,
        name: Option<&'static str>,
        seen: &mut HashSet<usize>,
    ) {
        match value {
            Value::Guid(guid) => self.guids.push(*guid),
            Value::Instance(_) | Value::Object(_) => {
                if let Some(object) = asset.resolve(value) {
                    self.object(asset, object, name, seen);
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.value(asset, item, None, seen);
                }
            }
            Value::Map(entries) => {
                for (_, index) in entries {
                    if let Some(object) =
                        index.and_then(|index| asset.instances.get(index)?.as_ref())
                    {
                        self.object(asset, object, Some("dragon:value"), seen);
                    }
                }
            }
            _ => {}
        }
    }
}

struct View<'a> {
    asset: &'a Asset,
    nodes: HashMap<usize, usize>,
    items: HashMap<usize, usize>,
    owners: HashMap<usize, Vec<(usize, String)>>,
    names: HashMap<usize, Option<&'static str>>,
    links: bool,
}

impl<'a> View<'a> {
    fn plain(asset: &'a Asset) -> Self {
        Self {
            asset,
            nodes: HashMap::new(),
            items: HashMap::new(),
            owners: HashMap::new(),
            names: HashMap::new(),
            links: false,
        }
    }

    fn resolve(&self, value: &'a Value) -> Option<&'a Object> {
        self.asset.resolve(value)
    }

    fn object(&self, object: &'a Object, name: &str) -> Option<&'a Object> {
        self.resolve(field(object, name)?)
    }

    fn fields(&self, object: &'a Object, skip: &[&str]) -> Result<Map<String, Json>> {
        self.fields_where(object, |field| !skip.contains(&field.name))
    }

    fn fields_where(
        &self,
        object: &'a Object,
        keep: impl Fn(&Field) -> bool,
    ) -> Result<Map<String, Json>> {
        let mut out = Map::new();
        let mut encoding = Vec::new();
        for (field, value) in fields(object) {
            if keep(field) {
                out.insert(field.name.into(), self.value(field, value, &mut encoding)?);
            }
        }
        Ok(out)
    }

    fn value(&self, field: &Field, value: &'a Value, encoding: &mut Vec<usize>) -> Result<Json> {
        Ok(match value {
            Value::Null | Value::Int(_) | Value::UInt(_) | Value::Float(_) | Value::String(_) => {
                scalar(field, value)?
            }
            Value::Guid(guid) => guid_text(*guid).into(),
            Value::Array(items) => Json::Array(
                items
                    .iter()
                    .map(|item| self.value(field, item, encoding))
                    .collect::<Result<_>>()?,
            ),
            Value::Floats(values) => vector(field, values)?,
            Value::Map(_) => json!({"$": "map"}),
            Value::Bytes(bytes) if field.type_name == "teUUID" => {
                // DragonML GuidSerializer outputs standard UUID string in <Guid>...</Guid>
                // inside teUUID, matching StuXml's value() on GuidSerializer.
                if bytes.len() == 16 {
                    let a = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                    let b = u16::from_le_bytes([bytes[4], bytes[5]]);
                    let c = u16::from_le_bytes([bytes[6], bytes[7]]);
                    let uuid = format!(
                        "{a:08x}-{b:04x}-{c:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                        bytes[8],
                        bytes[9],
                        bytes[10],
                        bytes[11],
                        bytes[12],
                        bytes[13],
                        bytes[14],
                        bytes[15]
                    );
                    json!({"$": "teUUID", "Value": uuid})
                } else {
                    bytes
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>()
                        .into()
                }
            }
            Value::Bytes(_) => {
                return Err(asset_error(format!(
                    "unsupported {} value in {}",
                    field.type_name, field.name
                )));
            }
            Value::Instance(_) | Value::Object(_) => match self.resolve(value) {
                None => Json::Null,
                Some(object) => self.object_value(object, encoding)?,
            },
        })
    }

    fn object_value(&self, object: &'a Object, encoding: &mut Vec<usize>) -> Result<Json> {
        let key = address(object);
        if let Some(position) = self.nodes.get(&key) {
            return Ok(json!({ "node": position }));
        }
        if let Some(position) = self.items.get(&key) {
            return Ok(json!({ "item": position }));
        }
        if is_plug(object) {
            return self.plug(object, encoding);
        }
        if encoding.contains(&key) {
            return Err(asset_error(format!(
                "reference cycle through {}",
                class_name(object)
            )));
        }
        encoding.push(key);
        let mut out = Map::new();
        out.insert("$".into(), class_name(object).into());
        for (field, value) in fields(object) {
            out.insert(field.name.into(), self.value(field, value, encoding)?);
        }
        encoding.pop();
        Ok(Json::Object(out))
    }

    fn plug(&self, object: &'a Object, encoding: &mut Vec<usize>) -> Result<Json> {
        let mut out = Map::new();
        out.insert("$".into(), class_name(object).into());
        for (field, value) in fields(object) {
            if field.name != "m_links" && field.name != "m_parentNode" {
                out.insert(field.name.into(), self.value(field, value, encoding)?);
            }
        }
        let mut links = Vec::new();
        if self.links {
            if let Some(Value::Array(items)) = field(object, "m_links") {
                for link in items {
                    links.push(self.target(self.resolve(link)));
                }
            }
        }
        out.insert("links".into(), Json::Array(links));
        Ok(Json::Object(out))
    }

    fn target(&self, link: Option<&'a Object>) -> Json {
        let Some(plug) = link.and_then(|link| self.object(link, "m_inputPlug")) else {
            return json!([null, null]);
        };
        let key = address(plug);
        let name = self.names.get(&key).copied().flatten();
        let owners = self.owners.get(&key).map_or(&[][..], Vec::as_slice);
        let parent = self.object(plug, "m_parentNode");
        if let Some(position) = parent.and_then(|parent| self.nodes.get(&address(parent))) {
            return match owners.iter().find(|(owner, _)| owner == position) {
                Some((_, path)) => json!([position, path]),
                None => json!([position, name]),
            };
        }
        if parent.is_none() {
            if let Some((position, path)) = owners.first() {
                return json!([position, path]);
            }
        }
        json!([null, name])
    }

    fn plugs_in(
        &self,
        object: &'a Object,
        prefix: &str,
        ancestors: &mut Vec<usize>,
        out: &mut Vec<(String, &'a Object)>,
    ) {
        for (field, value) in fields(object) {
            if !is_attribute(self.asset, value) {
                self.plugs_below(value, &format!("{prefix}{}", field.name), ancestors, out);
            }
        }
    }

    fn plugs_below(
        &self,
        value: &'a Value,
        path: &str,
        ancestors: &mut Vec<usize>,
        out: &mut Vec<(String, &'a Object)>,
    ) {
        match value {
            Value::Array(items) => {
                for (number, item) in items.iter().enumerate() {
                    self.plugs_below(item, &format!("{path}[{number}]"), ancestors, out);
                }
            }
            Value::Instance(_) | Value::Object(_) => {
                let Some(object) = self.resolve(value) else {
                    return;
                };
                let key = address(object);
                if self.nodes.contains_key(&key)
                    || self.items.contains_key(&key)
                    || ancestors.contains(&key)
                {
                    return;
                }
                if is_plug(object) {
                    out.push((path.to_owned(), object));
                } else {
                    ancestors.push(key);
                    self.plugs_in(object, &format!("{path}."), ancestors, out);
                    ancestors.pop();
                }
            }
            _ => {}
        }
    }
}

struct GraphView<'a> {
    view: View<'a>,
    root: &'a Object,
    item_list: Vec<Option<&'a Object>>,
    node_list: Vec<Option<&'a Object>>,
    guids: Vec<u64>,
}

impl<'a> GraphView<'a> {
    fn new(asset: &'a Asset) -> Self {
        static EMPTY: Object = Object {
            class: 0,
            fields: Vec::new(),
            stored: 0,
        };
        let mut view = View::plain(asset);
        view.links = true;
        let root = asset.root().unwrap_or(&EMPTY);
        let list = |value: Option<&'a Value>| -> Vec<Option<&'a Object>> {
            match value {
                Some(Value::Array(items)) => items.iter().map(|item| asset.resolve(item)).collect(),
                _ => Vec::new(),
            }
        };
        let item_list = list(
            view.object(root, "m_graph")
                .and_then(|graph| field(graph, "m_items")),
        );
        let node_list = list(field(root, "m_nodes"));
        let known: HashSet<usize> = node_list
            .iter()
            .flatten()
            .map(|node| address(node))
            .collect();
        for (position, item) in item_list.iter().enumerate() {
            let Some(item) = item else { continue };
            let key = address(item);
            if known.contains(&key) {
                view.nodes.insert(key, position);
            } else {
                view.items.insert(key, position);
            }
        }
        for node in node_list.iter().flatten() {
            if let Some(&position) = view.nodes.get(&address(node)) {
                let mut plugs = Vec::new();
                let mut ancestors = Vec::new();
                view.plugs_in(node, "", &mut ancestors, &mut plugs);
                for (path, plug) in plugs {
                    view.owners
                        .entry(address(plug))
                        .or_default()
                        .push((position, path));
                }
            }
        }
        let document = Document::new(asset);
        view.names = document
            .objects
            .iter()
            .map(|(object, name)| (address(object), *name))
            .collect();
        Self {
            view,
            root,
            item_list,
            node_list,
            guids: document.guids,
        }
    }

    fn record(&self, index: u64) -> Result<Json> {
        let view = &self.view;
        let root = self.root;
        let mut header = Map::new();
        for (field, value) in fields(root) {
            if is_attribute(view.asset, value) {
                let value = scalar(field, value)?;
                if !value.is_null() {
                    header.insert(field.name.into(), value);
                }
            }
        }
        let skip = [
            "m_graph",
            "m_nodes",
            "m_syncVars",
            "m_states",
            "m_entries",
            "m_remoteSyncNodes",
        ];
        let root_fields = view.fields_where(root, |field| !skip.contains(&field.name))?;
        let root_fields: Map<String, Json> = root_fields
            .into_iter()
            .filter(|(name, _)| {
                let value = field(root, name).expect("a field of the root");
                !is_attribute(view.asset, value)
            })
            .collect();

        // Enriched containers matching `orpheus_runtime::state_groups` (`{"class": ..., "links": [...]}`)
        let mut containers = Map::new();
        let mut items: Vec<(&usize, &usize)> = view
            .items
            .iter()
            .filter(|(key, _)| {
                self.item_list
                    .iter()
                    .flatten()
                    .any(|item| address(item) == **key)
            })
            .collect();
        items.sort_by_key(|(_, position)| **position);
        for &(_, &position) in &items {
            let item = self.item_list[position].expect("an item");
            let links = self.container_links(item);
            containers.insert(
                position.to_string(),
                json!({
                    "class": class_name(item),
                    "links": links,
                }),
            );
        }

        let mut nodes: Vec<(&'a Object, usize)> = self
            .node_list
            .iter()
            .flatten()
            .filter_map(|node| Some((*node, *view.nodes.get(&address(node))?)))
            .collect();
        nodes.sort_by_key(|(_, position)| *position);
        let nodes = nodes
            .into_iter()
            .map(|(node, position)| self.node(node, position))
            .collect::<Result<Vec<_>>>()?;
        let unknown: Vec<usize> = self
            .node_list
            .iter()
            .enumerate()
            .filter(|(_, node)| node.is_none())
            .map(|(rid, _)| rid)
            .collect();

        let mut record = Map::new();
        record.insert("index".into(), index.into());
        record.insert("header".into(), Json::Object(header));
        record.insert("fields".into(), Json::Object(root_fields));
        record.insert("items".into(), self.item_list.len().into());
        record.insert("containers".into(), Json::Object(containers));
        record.insert("nodes".into(), Json::Array(nodes));
        record.insert("unknown_nodes".into(), json!(unknown));
        for (name, short) in LISTS {
            record.insert(short.into(), self.positions(name));
        }
        record.insert("sync_vars".into(), self.sync_vars()?);
        Ok(Json::Object(record))
    }

    fn container_links(&self, container: &'a Object) -> Vec<Json> {
        let mut plugs = Vec::new();
        let mut ancestors = Vec::new();
        self.view
            .plugs_in(container, "", &mut ancestors, &mut plugs);
        let mut edges: BTreeSet<(usize, String)> = BTreeSet::new();
        for (_, plug) in plugs {
            let Some(Value::Array(links)) = field(plug, "m_links") else {
                continue;
            };
            for link in links {
                let Some(link_obj) = self.view.resolve(link) else {
                    continue;
                };
                let Some(input_plug) = self.view.object(link_obj, "m_inputPlug") else {
                    continue;
                };
                let Some(parent) = self.view.object(input_plug, "m_parentNode") else {
                    continue;
                };
                let parent_addr = address(parent);
                let target = self
                    .view
                    .nodes
                    .get(&parent_addr)
                    .or_else(|| self.view.items.get(&parent_addr))
                    .copied();
                let Some(target) = target else {
                    continue;
                };
                let input_addr = address(input_plug);
                let field_name = fields(parent).find_map(|(f, v)| {
                    (f.name != "m_parentNode"
                        && self
                            .view
                            .resolve(v)
                            .is_some_and(|o| address(o) == input_addr))
                    .then(|| f.name.to_owned())
                });
                if let Some(field_name) = field_name {
                    edges.insert((target, field_name));
                }
            }
        }
        edges
            .into_iter()
            .map(|(target, name)| json!([target, name]))
            .collect()
    }

    fn node(&self, node: &'a Object, position: usize) -> Result<Json> {
        let mut record = Map::new();
        record.insert("pos".into(), position.into());
        record.insert("class".into(), class_name(node).into());
        for (name, short) in NODE_KEYS {
            let value = match Types::get().field_named(node.class, name) {
                Some(field_type) => match field(node, name) {
                    Some(value) if is_attribute(self.view.asset, value) => {
                        scalar(field_type, value)?
                    }
                    _ => Json::Null,
                },
                None => Json::Null,
            };
            record.insert(short.into(), value);
        }
        let skip: Vec<&str> = LAYOUT
            .iter()
            .copied()
            .chain(NODE_KEYS.iter().map(|(name, _)| *name))
            .collect();
        record.insert(
            "fields".into(),
            Json::Object(self.view.fields(node, &skip)?),
        );
        Ok(Json::Object(record))
    }

    fn positions(&self, name: &str) -> Json {
        let Some(Value::Array(items)) = field(self.root, name) else {
            return json!([]);
        };
        Json::Array(
            items
                .iter()
                .map(|item| {
                    self.view
                        .resolve(item)
                        .and_then(|object| self.view.nodes.get(&address(object)))
                        .map_or(Json::Null, |position| (*position).into())
                })
                .collect(),
        )
    }

    fn sync_vars(&self) -> Result<Json> {
        let Some(Value::Array(entries)) = field(self.root, "m_syncVars") else {
            return Ok(json!([]));
        };
        let mut out = Vec::new();
        for entry in entries {
            let entry = self
                .view
                .resolve(entry)
                .ok_or_else(|| asset_error("a null sync variable"))?;
            let var = match field(entry, "m_0D09D2D9") {
                Some(Value::Guid(guid)) => json!(guid & INDEX),
                _ => Json::Null,
            };
            let fields = self.view.fields(entry, &["m_0D09D2D9"])?;
            out.push(json!([var, fields["m_56341592"], fields["m_AC9480C7"]]));
        }
        Ok(Json::Array(out))
    }

    fn graph_refs(&self) -> BTreeSet<u64> {
        self.guids
            .iter()
            .filter(|guid| **guid != 0 && guid_type(**guid) == GRAPH)
            .map(|guid| guid & INDEX)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Entity body / AI / mode / ruleset / Junkenstein helpers
// ---------------------------------------------------------------------------

mod extract;
mod projectile_fields;
use extract::*;
