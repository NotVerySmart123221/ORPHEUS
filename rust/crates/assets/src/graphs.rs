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

    // 10. Stock model hardpoints & reference bone transforms on the 32 bodies
    progress.report(5, 8, "32 model skeletons");
    attach_stock_models(install, &mut bodies)?;

    // 11. Wheel asset_categories and asset_textures
    progress.report(6, 8, "wheel & rulesets");
    let (asset_categories, asset_textures) = load_wheel_assets(install)?;

    // 12. Mode rulesets (7 modes from .0C5 / .075 / .0C6)
    let mode_rulesets = collect_rulesets(install, heroes)?;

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
    progress.report(7, 8, "target tags & gzip");
    apply_target_tags_and_component92(&assets, &mut bundle_val)?;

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
                    let a = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
                    let b = u16::from_le_bytes(bytes[4..6].try_into().unwrap());
                    let c = u16::from_le_bytes(bytes[6..8].try_into().unwrap());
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

fn graph_ref(object: &Object, name: &str) -> Json {
    match field(object, name) {
        Some(Value::Guid(guid)) if *guid != 0 => json!(guid & INDEX),
        _ => Json::Null,
    }
}

fn entity_script_component(asset: &Asset) -> Result<(Json, BTreeSet<u64>)> {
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

fn collect_graph_guids_in_json(value: &Json, out: &mut BTreeSet<u64>) {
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

fn body_record(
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

fn ai_association(root: &Object) -> Result<Option<u64>> {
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

fn component<'a>(asset: &'a Asset, class: &str) -> Result<Option<&'a Object>> {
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

fn ai_weapon_rows(asset: &Asset) -> Result<Vec<(u64, &Object)>> {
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

fn ai_weapon_buttons(asset: &Asset) -> Result<Map<String, Json>> {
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

fn ai_weapon_controls(asset: &Asset) -> Result<Vec<Json>> {
    let view = View::plain(asset);
    let mut out = Vec::new();
    for (_, row) in ai_weapon_rows(asset)? {
        let mut encoding = Vec::new();
        out.push(view.object_value(row, &mut encoding)?);
    }
    Ok(out)
}

fn ai_weapon_identifiers(asset: &Asset) -> Result<Map<String, Json>> {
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

fn target_tags_u64(asset: &Asset) -> Result<Vec<u64>> {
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

fn target_tags_hex_sorted(asset: &Asset) -> Result<Vec<Json>> {
    let set: BTreeSet<u64> = target_tags_u64(asset)?.into_iter().collect();
    Ok(set.into_iter().map(|g| guid_text(g).into()).collect())
}

type ModeBundle = (Map<String, Json>, Map<String, Json>, BTreeSet<u64>);

fn collect_modes(install: &Install) -> Result<ModeBundle> {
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

fn mode_script_ref(obj: &Object, name: &str) -> Json {
    match field(obj, name) {
        Some(Value::Guid(g)) if *g != 0 && guid_type(*g) == GRAPH => guid_text(*g).into(),
        _ => Json::Null,
    }
}

fn mode_var_pairs(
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

fn load_selected_maps(out: &Path) -> Result<BTreeSet<u64>> {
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

fn ai_spawner_roots(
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

fn read_status_roots(path: &Path) -> Result<BTreeSet<u64>> {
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

fn import_graph_dependencies(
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

fn possessable_entities_in_graphs<'a>(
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

fn record_roots(record: &Map<String, Json>) -> BTreeSet<u64> {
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

fn import_possessable_entities(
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

fn persistent_entities_in_graphs<'a>(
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

fn import_persistent_entities(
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

fn prepare_junkenstein(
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

fn round_trip_f32_json(value: &Json) -> Result<Json> {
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

fn attach_stock_models(install: &Install, bodies: &mut Map<String, Json>) -> Result<()> {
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

fn load_wheel_assets(install: &Install) -> Result<(Json, Json)> {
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

fn collect_rulesets(install: &Install, heroes: &Map<String, Json>) -> Result<Vec<Json>> {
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

    let mut profiles = Vec::with_capacity(RULESET_MODES.len());
    for mode_guid in RULESET_MODES {
        let canonical = guid_hex(mode_guid);
        let mode_vals = defaults_of(guid_from_parts(MODE, mode_guid & INDEX), "STUGameMode")?;
        let mut rows: Vec<Json> = mode_vals
            .iter()
            .map(|(k, v)| json!({"id": k, "value": v}))
            .collect();
        for (hero_key, vals) in &hero_defaults {
            for (k, v) in vals {
                if !mode_vals.contains_key(k) {
                    rows.push(json!({"id": k, "body": hero_key, "value": v}));
                }
            }
        }
        profiles.push(json!({"mode": canonical, "rules": rows}));
    }
    Ok(profiles)
}

fn apply_target_tags_and_component92(assets: &Assets<'_>, bundle: &mut Json) -> Result<()> {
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

fn read_json(path: &Path) -> Result<Json> {
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(|e| asset_error(format!("{}: {e}", path.display())))
}

fn parse_hex_guid(text: &str) -> Result<u64> {
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .ok_or_else(|| asset_error(format!("expected hex GUID, got {text:?}")))?;
    u64::from_str_radix(hex, 16).map_err(|_| asset_error(format!("invalid hex GUID {text:?}")))
}
