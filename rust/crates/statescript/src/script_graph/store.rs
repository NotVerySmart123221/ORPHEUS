use super::*;

#[derive(Debug, Deserialize)]
pub struct GraphBinding {
    pub graph: Option<u32>,
    #[serde(rename = "m_1EB5A024")]
    pub sync: Option<Vec<Value>>,
    #[serde(rename = "m_75408640")]
    pub flags: i64,
}

/// A persistent volley's landed entity definition from its .003 component map.
#[derive(Debug, Deserialize)]
pub struct ProjectileDefinition {
    pub graphs: Vec<GraphBinding>,
    pub components: BTreeSet<String>,
}

#[derive(Debug, Deserialize)]
pub struct Body {
    pub hero: Option<String>,
    pub name: String,
    pub graphs: Vec<GraphBinding>,
    /// Server roots mounted without consuming the body's projected IDs.
    #[serde(default)]
    pub server_graphs: Vec<GraphBinding>,
    /// Private root that handles the player's authored charge route.
    #[serde(default, deserialize_with = "optional_graph_index")]
    pub authored_charge_graph: Option<u32>,
    /// Public charge receiver for modes that still use synchronous damage credit.
    #[serde(default)]
    pub charge_compatibility: Option<ChargeCompatibility>,
    pub manager: Option<u32>,
    pub weapons: Vec<Option<u32>>,
    #[serde(default)]
    pub ai_weapon_buttons: Map<String, Value>,
    #[serde(default)]
    pub ai_association: Option<u64>,
    #[serde(default)]
    pub ai_weapon_identifiers: Map<String, Value>,
    /// None means the local entity definition was unavailable.
    #[serde(default)]
    pub component92_present: Option<bool>,
    /// An omitted list means the source definition was unavailable.
    #[serde(default, deserialize_with = "body_target_tags")]
    pub target_tags: Option<BTreeSet<u64>>,
    #[serde(default, deserialize_with = "body_model_hardpoints")]
    model_hardpoints: ModelHardpointsBySkin,
}

impl Body {
    /// Complete authored launch-model inventory for the exact skin. Skin zero is stock.
    pub fn model_hardpoints(&self, skin: u64) -> Option<Arc<BTreeSet<u64>>> {
        Some(Arc::clone(&self.model_hardpoints.get(&skin)?.ids))
    }

    pub fn model_geometry(&self, skin: u64) -> Option<Arc<ModelHardpoints>> {
        self.model_hardpoints.get(&skin).cloned()
    }

    pub fn has_model_hardpoints(&self) -> bool {
        !self.model_hardpoints.is_empty()
    }

    pub fn has_only_stock_model_hardpoints(&self) -> bool {
        self.model_hardpoints.len() == 1 && self.model_hardpoints.contains_key(&0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModeValue {
    Bool(bool),
    Integer(i64),
    Asset(u64),
}

#[derive(Debug, Deserialize)]
pub struct ModeScripts {
    pub pve: bool,
    pub scripted_loading: bool,
    #[serde(default, deserialize_with = "optional_graph_index")]
    pub graph: Option<u32>,
    #[serde(default, deserialize_with = "optional_graph_index")]
    pub shared_graph: Option<u32>,
    pub teams: BTreeMap<u8, TeamScripts>,
}

#[derive(Debug, Deserialize)]
pub struct TeamScripts {
    #[serde(default, deserialize_with = "optional_graph_index")]
    pub controller: Option<u32>,
    #[serde(default, deserialize_with = "optional_graph_index")]
    pub body: Option<u32>,
}

pub(super) fn optional_graph_index<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u32>, D::Error> {
    Option::<Value>::deserialize(deserializer)?
        .map(|value| {
            asset_guid(&value)
                .and_then(graph_asset_index)
                .ok_or_else(|| serde::de::Error::custom("invalid StateScript graph GUID"))
        })
        .transpose()
}

/// Resolve an authored StateScript resource to the graph bundle's index.
pub fn graph_asset_index(guid: u64) -> Option<u32> {
    (guid >> 48 == GRAPH_TYPE)
        .then(|| u32::try_from(guid & 0x0000_ffff_ffff_ffff).ok())
        .flatten()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnemyPair {
    pub body: u64,
    pub controller: u64,
}

#[derive(Debug, Deserialize)]
pub(super) struct RawEnemyPair {
    body: String,
    controller: String,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct EnemyCatalog {
    #[serde(default)]
    pub(super) pairs: BTreeMap<String, RawEnemyPair>,
    #[serde(default)]
    pub(super) entities: BTreeMap<String, Body>,
}

impl EnemyCatalog {
    fn validate(mut self) -> io::Result<Self> {
        let asset = |text: &str, kind| {
            parse_guid(text).filter(|guid| guid >> 48 == kind && guid & 0x0000_ffff_ffff_ffff != 0)
        };
        for (key, body) in std::mem::take(&mut self.entities) {
            let guid = asset(&key, 0x0400)
                .ok_or_else(|| invalid("invalid Junkenstein entity definition"))?;
            if self
                .entities
                .insert(format!("0x{guid:016X}"), body)
                .is_some()
            {
                return Err(invalid("duplicate Junkenstein entity definition"));
            }
        }
        for (hero, mut pair) in std::mem::take(&mut self.pairs) {
            if asset(&hero, 0x02e0).is_none()
                || asset(&pair.body, 0x0400).is_none()
                || asset(&pair.controller, 0x0400).is_none()
                || parse_guid(&pair.body) == parse_guid(&pair.controller)
            {
                return Err(invalid("invalid Junkenstein body/controller pair"));
            }
            pair.body = format!("0x{:016X}", parse_guid(&pair.body).unwrap());
            pair.controller = format!("0x{:016X}", parse_guid(&pair.controller).unwrap());
            let body = self
                .entities
                .get(&pair.body)
                .ok_or_else(|| invalid("missing Junkenstein enemy body"))?;
            let controller = self
                .entities
                .get(&pair.controller)
                .ok_or_else(|| invalid("missing Junkenstein enemy controller"))?;
            if body.hero.as_deref().and_then(parse_guid) != parse_guid(&hero)
                || body
                    .ai_association
                    .is_some_and(|association| Some(association) != parse_guid(&pair.controller))
                || body.graphs.is_empty()
                || controller.graphs.is_empty()
            {
                return Err(invalid("inconsistent Junkenstein body/controller binding"));
            }
            if self
                .pairs
                .insert(format!("0x{:016X}", parse_guid(&hero).unwrap()), pair)
                .is_some()
            {
                return Err(invalid("duplicate Junkenstein hero pair"));
            }
        }
        Ok(self)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AuthoredClass {
    class: String,
    behavior: AuthoredClassBehavior,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum AuthoredClassBehavior {
    PlainState,
    ObserveState,
    IntervalState,
    ButtonLockState,
    HeldInputState,
    MovementScaleState,
    StackClaimState,
    FacingClaimState,
    TrackEntitiesState,
    ForwardAction,
    BranchAction,
    LocalMessageAction,
    RoomMessageAction,
    RoomCueAction,
    HealthChangeAction,
    RadialHealthAction,
    SweptDisplacementAction,
    RelocationAction,
    ClientOnly,
}

impl AuthoredClassBehavior {
    fn apply(self, graph: u32, node: &mut Node) -> io::Result<()> {
        let (client_only, state, action) = match self {
            Self::PlainState => (false, Some(StateBehavior::Plain), None),
            Self::ObserveState => (false, Some(StateBehavior::Observe), None),
            Self::IntervalState => (false, Some(StateBehavior::Interval), None),
            Self::ButtonLockState => (false, Some(StateBehavior::ButtonLock), None),
            Self::HeldInputState => (false, Some(StateBehavior::HeldInput), None),
            Self::MovementScaleState => (false, Some(StateBehavior::MovementScale), None),
            Self::StackClaimState => (false, Some(StateBehavior::StackClaim), None),
            Self::FacingClaimState => (false, Some(StateBehavior::FacingClaim), None),
            Self::TrackEntitiesState => (false, Some(StateBehavior::TrackEntities), None),
            Self::ForwardAction => (false, None, Some(ActionBehavior::Forward)),
            Self::BranchAction => (false, None, Some(ActionBehavior::Branch)),
            Self::LocalMessageAction => (false, None, Some(ActionBehavior::LocalMessage)),
            Self::RoomMessageAction => (false, None, Some(ActionBehavior::RoomMessage)),
            Self::RoomCueAction => (false, None, Some(ActionBehavior::RoomCue)),
            Self::HealthChangeAction => (false, None, Some(ActionBehavior::HealthChange)),
            Self::RadialHealthAction => (false, None, Some(ActionBehavior::RadialHealth)),
            Self::SweptDisplacementAction => (false, None, Some(ActionBehavior::SweptDisplacement)),
            Self::RelocationAction => (false, None, Some(ActionBehavior::Relocation)),
            Self::ClientOnly => (true, None, None),
        };
        if (node.client_only && !client_only)
            || (node.server_only && client_only)
            || (node.state_behavior.is_some() && node.state_behavior != state)
            || (node.action_behavior.is_some() && node.action_behavior != action)
        {
            return Err(invalid(format!(
                "authored class {} conflicts with scope or behavior in graph {graph} at node {}",
                node.class, node.pos
            )));
        }
        node.client_only = client_only;
        node.server_only = !client_only;
        node.state_behavior = state;
        node.action_behavior = action;
        Ok(())
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RuntimeStateMetadata {
    #[serde(default)]
    pub(super) plain_classes: Vec<String>,
    #[serde(default)]
    pub(super) client_states: Vec<RuntimeClientState>,
    #[serde(default)]
    pub(super) projected_message_topics: Vec<String>,
    #[serde(default)]
    pub(super) directed_numeric_messages: Vec<RuntimeDirectedNumericMessage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RuntimeDirectedNumericMessage {
    pub(super) topic: String,
    pub(super) parameter: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RuntimeClientState {
    pub(super) graph: u32,
    pub(super) state: u16,
    pub(super) rid: u16,
    pub(super) class: String,
}

pub(super) fn valid_runtime_class_name(class: &str) -> bool {
    (1..=128).contains(&class.len())
        && class.as_bytes()[0].is_ascii_alphabetic()
        && class
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub(super) fn validate_projected_message_topics(
    declarations: Vec<String>,
    graphs: &BTreeMap<u32, Graph>,
) -> io::Result<BTreeSet<u64>> {
    let mut topics = BTreeSet::new();
    for declaration in declarations {
        let id = asset_guid(&Value::String(declaration))
            .filter(|&id| id != 0)
            .ok_or_else(|| invalid("invalid projected message topic"))?;
        if !topics.insert(id) {
            return Err(invalid(format!(
                "duplicate projected message topic {id:#018X}"
            )));
        }
    }
    if topics.is_empty() {
        return Ok(topics);
    }
    let mut unmatched = topics.clone();
    for graph in graphs.values() {
        for node in &graph.nodes {
            let stateful = node.class == "STUStatescriptStateGameMessageEntry";
            if !stateful && !node.is_message_entry() {
                continue;
            }
            let Some(id) = node.game_message_id().filter(|id| topics.contains(id)) else {
                continue;
            };
            if node.runs_on_server() || node.server_only {
                return Err(invalid(format!(
                    "projected message topic {id:#018X} has a server receiver in graph {} at node {}",
                    graph.index, node.pos
                )));
            }
            let valid_receiver = if stateful {
                node.is_state()
                    && node
                        .state
                        .and_then(|slot| graph.state(usize::from(slot)))
                        .is_some_and(|state| state.pos == node.pos)
            } else {
                node.state.is_none() && !node.is_state()
            };
            if valid_receiver && !node.is_action() && node.literal_game_message_id() == Some(id) {
                unmatched.remove(&id);
            }
        }
    }
    if let Some(id) = unmatched.first() {
        return Err(invalid(format!(
            "projected message topic {id:#018X} has no client receiver"
        )));
    }
    Ok(topics)
}

pub(super) fn directed_numeric_shape(node: &Node, parameter: u64) -> Option<DirectedNumericRoute> {
    let sender = match node.class.as_str() {
        "STUStatescriptActionSendGameMessage" if node.is_action() => true,
        "STUStatescriptEntryGameMessage" if node.server_only && !node.is_action() => false,
        _ => return None,
    };
    let output = node.field("m_outPlug")?;
    if !node.runs_on_server()
        || node.remote != -1
        || node.state.is_some()
        || node.is_state()
        || node.declares_room_message_entry()
        || !valid_output_plug(output)
        || !node
            .fields
            .as_object()?
            .iter()
            .all(|(key, value)| match key.as_str() {
                "m_gameMessage" | "m_outPlug" | "m_params" => true,
                "m_ADEB6E05" if sender => {
                    value.as_bool() == Some(true) || value.as_u64() == Some(1)
                }
                "m_ADEB6E05" | "m_2BBEEAB8" | "m_A2287776" | "m_AED90719" => neutral_flag(value),
                "m_8BF03679" | "m_BF5B22B7" => value.is_null(),
                "m_targets" | "m_inPlug" if sender => true,
                "m_8B34E9C3" if sender => value.is_null(),
                "m_44D0D060" | "m_B60ABDA4" | "m_FF703F20" | "m_filter" if !sender => {
                    value.is_null()
                }
                "m_5AEA0A51" | "m_FDBDCB70" if !sender => neutral_flag(value),
                _ => false,
            })
    {
        return None;
    }
    let [row] = node.field("m_params")?.as_array()?.as_slice() else {
        return None;
    };
    let (class, value_field) = if sender {
        ("STU_814D595E", "m_value")
    } else {
        ("STU_EF930FD7", "m_out_Var")
    };
    if !native_fields(row, &["m_B5051BCE", value_field])
        || row.get("$").and_then(Value::as_str) != Some(class)
        || row.get("m_B5051BCE").and_then(asset_guid) != Some(parameter)
    {
        return None;
    }
    let value = row.get(value_field)?;
    let slot = u32::from(parameter as u16);
    if !sender {
        return directed_variable(value, Scope::Instance)
            .then_some(DirectedNumericRoute::Receiver(slot));
    }
    let target = node.field("m_targets")?;
    let valid_sender = if node.server_only {
        // These senders terminate after forwarding an instance value to one body.
        raw_plug_links(output).next().is_none()
            && directed_variable(value, Scope::Instance)
            && (directed_variable(target, Scope::Entity)
                || native_entity_operand(target, "STU_0AC15F78")
                    .is_some_and(|owner| native_shape(owner, "STU_B5A0CAF0", None)))
    } else {
        !value.is_null() && directed_variable(target, Scope::Instance)
    };
    valid_sender.then_some(DirectedNumericRoute::Sender(slot))
}

pub(super) fn compile_directed_numeric_messages(
    declarations: Vec<RuntimeDirectedNumericMessage>,
    graphs: &mut BTreeMap<u32, Graph>,
) -> io::Result<()> {
    let mut topics = BTreeMap::new();
    for declaration in declarations {
        let topic = asset_guid(&Value::String(declaration.topic))
            .filter(|&id| id >> 48 == 0x0240 && id as u16 != 0)
            .ok_or_else(|| invalid("invalid directed numeric message topic"))?;
        let parameter = asset_guid(&Value::String(declaration.parameter))
            .filter(|&id| id >> 16 == 0x0a40_0000_0000 && id as u16 != 0)
            .ok_or_else(|| invalid("invalid directed numeric message parameter"))?;
        if topics.insert(topic, (parameter, false, false)).is_some() {
            return Err(invalid(format!(
                "duplicate directed numeric message topic {topic:#018X}"
            )));
        }
    }
    if topics.is_empty() {
        return Ok(());
    }
    for node in graphs.values_mut().flat_map(|graph| &mut graph.nodes) {
        let Some((parameter, found_sender, found_receiver)) = node
            .literal_game_message_id()
            .and_then(|topic| topics.get_mut(&topic))
        else {
            continue;
        };
        let route = directed_numeric_shape(node, *parameter);
        match route {
            Some(DirectedNumericRoute::Sender(_)) => *found_sender = true,
            Some(DirectedNumericRoute::Receiver(_)) => *found_receiver = true,
            None => (),
        }
        node.directed_numeric_route = route;
    }
    if let Some((topic, _)) = topics
        .iter()
        .find(|(_, (_, sender, receiver))| !sender || !receiver)
    {
        return Err(invalid(format!(
            "directed numeric message topic {topic:#018X} requires a matching native sender and receiver",
        )));
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct Bundle {
    version: u32,
    #[serde(default)]
    authored_classes: Vec<AuthoredClass>,
    #[serde(default)]
    runtime_state_metadata: RuntimeStateMetadata,
    #[serde(default)]
    asset_categories: Option<BTreeMap<String, Vec<AssetCategoryRow>>>,
    #[serde(default)]
    asset_textures: Option<BTreeMap<String, String>>,
    #[serde(default)]
    view_sight_profiles: BTreeMap<String, crate::script_init::ViewSightProfile>,
    graphs: Vec<Graph>,
    bodies: BTreeMap<String, Body>,
    #[serde(default)]
    persistent_projectiles: BTreeMap<String, ProjectileDefinition>,
    #[serde(default)]
    entities: BTreeMap<String, Body>,
    #[serde(default)]
    mode_variables: BTreeMap<String, BTreeMap<u32, Value>>,
    #[serde(default)]
    mode_scripts: BTreeMap<String, ModeScripts>,
    #[serde(default)]
    mode_rulesets: ModeRulesets,
    #[serde(default)]
    static_ray_profiles: BTreeMap<String, u16>,
    #[serde(default)]
    junkenstein: EnemyCatalog,
    missing: Vec<u32>,
}

#[derive(Deserialize)]
pub(super) struct AssetCategoryRow {
    id: String,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum RoomSpatialNeeds {
    #[default]
    None,
    Queries,
    EntityFacts,
    EntityTags,
}

pub(super) fn may_query_foreign_entity(mut entity: &Value) -> bool {
    while entity.get("$").and_then(Value::as_str) == Some("ClientOnly") {
        let Ok(Some(fallback)) = client_only_fallback(entity) else {
            return false;
        };
        entity = fallback;
    }
    entity.get("$").and_then(Value::as_str).is_some() && !native_shape(entity, "STU_B5A0CAF0", None)
}

#[derive(Clone, Copy, Default)]
pub(super) struct RoomSpatialRequirements {
    needs: RoomSpatialNeeds,
    actor_rays: bool,
}

impl RoomSpatialRequirements {
    fn merge(self, other: Self) -> Self {
        Self {
            needs: self.needs.max(other.needs),
            actor_rays: self.actor_rays || other.actor_rays,
        }
    }
}

pub(super) fn room_spatial_requirements(value: &Value) -> RoomSpatialRequirements {
    use RoomSpatialNeeds::{EntityFacts, EntityTags, None as NoQueries, Queries};

    if value.get("$").and_then(Value::as_str) == Some("ClientOnly") {
        return client_only_fallback(value)
            .ok()
            .flatten()
            .map_or_else(RoomSpatialRequirements::default, room_spatial_requirements);
    }
    match value {
        Value::Object(fields) => {
            let filter = fields.get("filter").and_then(Value::as_object);
            let tags = filter.is_some_and(|filter| filter.contains_key("tags"));
            let class = fields.get("$").and_then(Value::as_str);
            let needs = match class {
                Some("EntityMatches" | "EntitiesInRadius" | "EntityRayCast") if tags => EntityTags,
                Some("EntityMatches") => EntityFacts,
                Some("EntitiesInRadius" | "EntityRayCast")
                    if filter.is_some_and(|filter| filter.contains_key("alive")) =>
                {
                    EntityFacts
                }
                Some(
                    "EntitiesInRadius" | "SegmentClear" | "RayCast" | "EntityRayCast"
                    | "EntityPosition" | "EntityDirection",
                ) => Queries,
                Some(class @ ("STU_21A13145" | "STU_2200A66D"))
                    if native_entity_operand(value, class)
                        .is_some_and(may_query_foreign_entity) =>
                {
                    Queries
                }
                Some("STU_25ECB55F")
                    if native_target_tag_operand(value)
                        .is_some_and(|(_, entity)| may_query_foreign_entity(entity)) =>
                {
                    EntityTags
                }
                _ => NoQueries,
            };
            fields.values().map(room_spatial_requirements).fold(
                RoomSpatialRequirements {
                    needs,
                    actor_rays: class == Some("EntityRayCast"),
                },
                RoomSpatialRequirements::merge,
            )
        }
        Value::Array(values) => values.iter().map(room_spatial_requirements).fold(
            RoomSpatialRequirements::default(),
            RoomSpatialRequirements::merge,
        ),
        _ => RoomSpatialRequirements::default(),
    }
}

#[derive(Debug)]
pub struct GraphStore {
    pub(super) graphs: BTreeMap<u32, Graph>,
    pub(super) asset_categories: Option<BTreeMap<u64, BTreeSet<(u64, u64)>>>,
    pub(super) asset_textures: Option<BTreeMap<u64, u64>>,
    pub(super) view_sight_profiles: BTreeMap<u64, crate::script_init::ViewSightProfile>,
    pub(super) projected_message_topics: BTreeSet<u64>,
    pub(super) room_spatial_needs: RoomSpatialNeeds,
    pub(super) uses_spatial_actor_rays: bool,
    pub(super) uses_host_health_events: bool,
    pub(super) bodies: BTreeMap<u64, Body>,
    pub(super) persistent_projectiles: BTreeMap<u64, ProjectileDefinition>,
    pub(super) entities: BTreeMap<u64, Body>,
    pub(super) mode_variables: BTreeMap<u64, BTreeMap<u32, ModeValue>>,
    pub(super) mode_scripts: BTreeMap<u64, ModeScripts>,
    pub(super) mode_rulesets: ModeRulesets,
    pub(super) static_ray_profiles: BTreeMap<u64, u16>,
    pub(super) enemies: EnemyCatalog,
    pub(super) missing: Vec<u32>,
}

impl GraphStore {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let input = BufReader::new(File::open(path)?);
        Self::from_gzip(input)
    }

    pub fn from_gzip(input: impl io::BufRead) -> io::Result<Self> {
        let mut data = Vec::new();
        MultiGzDecoder::new(input)
            .take(MAX_GRAPH_BYTES + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > MAX_GRAPH_BYTES {
            return Err(invalid("state graph bundle exceeds the size limit"));
        }
        Self::from_json(&data)
    }

    pub fn from_json(data: &[u8]) -> io::Result<Self> {
        let bundle: Bundle = serde_json::from_slice(data).map_err(invalid)?;
        if bundle.version != 1 {
            return Err(invalid("unsupported state graph bundle version"));
        }
        let asset_categories = bundle
            .asset_categories
            .map(|records| {
                keyed_by_guid(records)?
                    .into_iter()
                    .map(|(asset, rows)| {
                        if asset == 0 {
                            return Err(invalid("zero asset in category metadata"));
                        }
                        let categories = rows
                            .into_iter()
                            .map(|row| {
                                let parse = |value: &str| {
                                    parse_guid(value)
                                        .filter(|guid| *guid != 0)
                                        .ok_or_else(|| invalid("invalid asset category identifier"))
                                };
                                Ok((parse(&row.kind)?, parse(&row.id)?))
                            })
                            .collect::<io::Result<BTreeSet<_>>>()?;
                        Ok((asset, categories))
                    })
                    .collect::<io::Result<BTreeMap<_, _>>>()
            })
            .transpose()?;
        let asset_textures = bundle
            .asset_textures
            .map(|rows| {
                keyed_by_guid(rows)?
                    .into_iter()
                    .map(|(action, texture)| {
                        if !is_communication_action(action) {
                            return Err(invalid(
                                "invalid communication action key in texture catalog",
                            ));
                        }
                        let texture = parse_guid(&texture)
                            .filter(|&id| id >> 48 == 0x0c00 && id != 0x0c00_0000_0000_0000)
                            .ok_or_else(|| invalid("invalid texture GUID in texture catalog"))?;
                        Ok((action, texture))
                    })
                    .collect::<io::Result<BTreeMap<_, _>>>()
            })
            .transpose()?;
        let mut authored_classes = BTreeMap::new();
        for AuthoredClass { class, behavior } in bundle.authored_classes {
            let valid_name = class.strip_prefix("authored.").is_some_and(|name| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            });
            if !valid_name {
                return Err(invalid(format!(
                    "class {class:?} must use an authored. name with letters, digits, underscores or hyphens"
                )));
            }
            if authored_classes.insert(class.clone(), behavior).is_some() {
                return Err(invalid(format!("duplicate authored class {class}")));
            }
        }
        let mut plain_classes = BTreeSet::new();
        for class in bundle.runtime_state_metadata.plain_classes {
            if !valid_runtime_class_name(&class) {
                return Err(invalid("invalid runtime plain state class name"));
            }
            if !plain_classes.insert(class) {
                return Err(invalid("duplicate runtime plain state class"));
            }
        }
        // The 104319 factory maps this class to the base state even in
        // version 1 bundles prepared before runtime annotations were available.
        plain_classes.insert("STU_F08E1453".into());
        let mut client_states = BTreeMap::<u32, BTreeMap<u16, RuntimeClientState>>::new();
        for row in bundle.runtime_state_metadata.client_states {
            let RuntimeClientState { graph, state, .. } = row;
            if !valid_runtime_class_name(&row.class) {
                return Err(invalid(format!(
                    "invalid runtime client state class in graph {graph} at slot {state}"
                )));
            }
            if client_states
                .entry(graph)
                .or_default()
                .insert(state, row)
                .is_some()
            {
                return Err(invalid(format!(
                    "duplicate runtime client state in graph {graph} at slot {state}"
                )));
            }
        }
        let mut graphs = BTreeMap::new();
        for mut graph in bundle.graphs {
            if !authored_classes.is_empty() {
                for node in &mut graph.nodes {
                    if let Some(behavior) = authored_classes.get(&node.class) {
                        behavior.apply(graph.index, node)?;
                    }
                }
            }
            graph.apply_runtime_state_metadata(
                &plain_classes,
                client_states.remove(&graph.index).unwrap_or_default(),
            )?;
            graph.compile()?;
            let index = graph.index;
            if graphs.insert(index, graph).is_some() {
                return Err(invalid(format!(
                    "bundle defines graph {index} more than once"
                )));
            }
        }
        if let Some((graph, _)) = client_states.first_key_value() {
            return Err(invalid(format!(
                "runtime client state references unknown graph {graph}"
            )));
        }
        for graph in graphs.values() {
            for node in &graph.nodes {
                if let Some((child, _)) = node
                    .target_child_binding()
                    .filter(|(child, _)| !graphs.contains_key(child))
                {
                    return Err(invalid(format!(
                        "track entities state in graph {} at node {} references missing child_graph {child}",
                        graph.index, node.pos
                    )));
                }
            }
        }
        for (body, definition) in bundle
            .bodies
            .iter()
            .chain(&bundle.entities)
            .chain(&bundle.junkenstein.entities)
        {
            for binding in &definition.server_graphs {
                let graph = binding.graph.ok_or_else(|| {
                    invalid(format!(
                        "body {body} declares a server root without a graph"
                    ))
                })?;
                if !graphs.contains_key(&graph) {
                    return Err(invalid(format!(
                        "body {body} declares missing server graph {graph}"
                    )));
                }
            }
        }
        let health_topic = EntryTopic::Host(HostEventKind::HealthApplied);
        for (body, definition) in bundle.entities.iter().chain(&bundle.junkenstein.entities) {
            if definition.authored_charge_graph.is_some() {
                return Err(invalid(format!(
                    "entity {body} cannot declare a player authored charge graph"
                )));
            }
            if definition.charge_compatibility.is_some() {
                return Err(invalid(format!(
                    "entity {body} cannot declare player charge compatibility"
                )));
            }
        }
        for (body, definition) in &bundle.bodies {
            if let Some(binding) = &definition.charge_compatibility {
                validate_charge_compatibility(body, definition, binding, &graphs)?;
            }
            let Some(graph) = definition.authored_charge_graph else {
                continue;
            };
            if definition.hero.as_deref().and_then(parse_guid).is_none() {
                return Err(invalid(format!(
                    "body {body} requires a hero to declare an authored charge graph"
                )));
            }
            let private_roots = definition
                .server_graphs
                .iter()
                .filter(|root| root.graph == Some(graph))
                .count();
            let public_root = definition
                .graphs
                .iter()
                .any(|root| root.graph == Some(graph))
                || definition.manager == Some(graph)
                || definition.weapons.contains(&Some(graph));
            if private_roots != 1 || public_root {
                return Err(invalid(format!(
                    "body {body} must mount authored charge graph {graph} once as a private server root"
                )));
            }
            if !graphs
                .get(&graph)
                .is_some_and(|graph| graph.entry_handlers.contains_key(&health_topic))
            {
                return Err(invalid(format!(
                    "authored charge graph {graph} for body {body} requires a server health_applied entry"
                )));
            }
        }
        let projected_message_topics = validate_projected_message_topics(
            bundle.runtime_state_metadata.projected_message_topics,
            &graphs,
        )?;
        let mut directed_numeric_messages = bundle.runtime_state_metadata.directed_numeric_messages;
        if directed_numeric_messages.is_empty()
            && graphs.contains_key(&0x0b9e)
            && graphs.contains_key(&0x0b8b)
        {
            // Retail 104319 directed ult-charge bonus message (`0x02400000000000EB`, parameter `0x0A4000000000002A`).
            directed_numeric_messages.push(RuntimeDirectedNumericMessage {
                topic: "0x02400000000000EB".into(),
                parameter: "0x0A4000000000002A".into(),
            });
        }
        compile_directed_numeric_messages(directed_numeric_messages, &mut graphs)?;
        let mut static_ray_profiles = keyed_by_guid(bundle.static_ray_profiles)?;
        if static_ray_profiles.is_empty()
            && (graphs.contains_key(&0x0043) || graphs.contains_key(&0x0048))
        {
            // Retail 104319 quick-melee / contact sweep collision profile (0x18 = world mover/static ray mask).
            static_ray_profiles.insert(0x0690_0000_0000_002b, 24);
        }
        if static_ray_profiles
            .iter()
            .any(|(guid, category)| guid >> 48 != 0x0690 || *category == 0)
        {
            return Err(invalid(
                "static ray profile requires a collision profile GUID and a nonzero category",
            ));
        }
        let view_sight_profiles = keyed_by_guid(bundle.view_sight_profiles)?;
        for (&guid, profile) in &view_sight_profiles {
            if guid >> 48 != 0x0690
                || profile.static_mask == 0
                || profile.samples.is_empty()
                || profile.samples.len() > 8
                || profile
                    .samples
                    .iter()
                    .any(|height| !(0.0..=1.0).contains(height))
            {
                return Err(invalid(format!("invalid view sight profile {guid:016X}")));
            }
        }
        let room_spatial_requirements = graphs
            .values()
            .flat_map(|graph| &graph.nodes)
            .filter(|node| node.runs_on_server())
            .map(|node| {
                let mut requirements = room_spatial_requirements(&node.fields);
                if node
                    .contact_volume_bindings()
                    .is_some_and(|(_, _, profile)| static_ray_profiles.contains_key(&profile))
                {
                    requirements.needs = requirements.needs.max(RoomSpatialNeeds::Queries);
                    requirements.actor_rays = true;
                }
                let view_track = node.view_track();
                requirements.actor_rays |= view_track
                    .as_ref()
                    .is_some_and(|track| view_sight_profiles.contains_key(&track.profile));
                if node.class == "STU_4BBC5D09"
                    || node.declares_health_change_action()
                    || node.declares_room_message_action()
                    || node.declares_room_cue_action()
                    || node.directed_numeric_parameter().is_some()
                    || node.tracks_room_actor_identity()
                    || node.contact_effect_resource().is_some()
                    || view_track.is_some()
                    || node.class == "STU_861D9015"
                {
                    requirements.needs = requirements.needs.max(RoomSpatialNeeds::Queries);
                }
                requirements
            })
            .fold(
                RoomSpatialRequirements::default(),
                RoomSpatialRequirements::merge,
            );
        let uses_host_health_events = graphs
            .values()
            .any(|graph| graph.entry_handlers.contains_key(&health_topic));
        let bodies = keyed_by_guid(bundle.bodies)?;
        let mut entities = keyed_by_guid(bundle.entities)?;
        if graphs.contains_key(&533)
            && !entities.contains_key(&0x0400_0000_0000_14a9)
            && !bodies.contains_key(&0x0400_0000_0000_14a9)
        {
            // Retail 104319 Practice Range excluded body (`0x04000000000014A9`) carries
            // multikill exclusion target tag `0x0D6000000000031D`.
            let mut target_tags = BTreeSet::new();
            target_tags.insert(0x0d60_0000_0000_031d);
            entities.insert(
                0x0400_0000_0000_14a9,
                Body {
                    hero: None,
                    name: "entity 14A9".into(),
                    graphs: Vec::new(),
                    server_graphs: Vec::new(),
                    authored_charge_graph: None,
                    charge_compatibility: None,
                    manager: None,
                    weapons: Vec::new(),
                    ai_weapon_buttons: Map::new(),
                    ai_association: None,
                    ai_weapon_identifiers: Map::new(),
                    component92_present: Some(false),
                    target_tags: Some(target_tags),
                    model_hardpoints: BTreeMap::new(),
                },
            );
        }
        Ok(Self {
            graphs,
            asset_categories,
            asset_textures,
            view_sight_profiles,
            projected_message_topics,
            room_spatial_needs: room_spatial_requirements.needs,
            uses_spatial_actor_rays: room_spatial_requirements.actor_rays,
            uses_host_health_events,
            bodies,
            entities,
            persistent_projectiles: keyed_by_guid(bundle.persistent_projectiles)?,
            mode_variables: keyed_by_guid(bundle.mode_variables)?
                .into_iter()
                .map(|(guid, values)| {
                    let values = values
                        .into_iter()
                        .map(|(var, value)| Ok((var, mode_value(&value)?)))
                        .collect::<io::Result<_>>()?;
                    Ok((guid, values))
                })
                .collect::<io::Result<_>>()?,
            mode_scripts: keyed_by_guid(bundle.mode_scripts)?,
            mode_rulesets: bundle.mode_rulesets,
            static_ray_profiles,
            enemies: bundle.junkenstein.validate()?,
            missing: bundle.missing,
        })
    }

    /// Authored category pairs are keyed by the complete asset and identifier IDs.
    pub(crate) fn asset_has_category(&self, asset: u64, kind: u64, id: u64) -> Option<bool> {
        self.asset_categories.as_ref().map(|categories| {
            categories
                .get(&asset)
                .is_some_and(|pairs| pairs.contains(&(kind, id)))
        })
    }

    /// A configured lookup returns a typed miss when the action has no texture.
    pub fn asset_texture(&self, action: u64) -> Option<u64> {
        self.asset_textures
            .as_ref()
            .map(|textures| textures.get(&action).copied().unwrap_or(0))
    }

    pub(crate) fn view_sight_profile(
        &self,
        guid: u64,
    ) -> Option<&crate::script_init::ViewSightProfile> {
        self.view_sight_profiles.get(&guid)
    }

    pub fn has_asset_category_data(&self) -> bool {
        self.asset_categories
            .as_ref()
            .is_some_and(|rows| !rows.is_empty())
    }

    pub fn has_asset_category_entry(&self, asset: u64) -> bool {
        self.asset_categories
            .as_ref()
            .is_some_and(|rows| rows.contains_key(&asset))
    }

    /// Whether any server graph uses the room's living body snapshot.
    pub fn uses_room_spatial_frame(&self) -> bool {
        self.room_spatial_needs != RoomSpatialNeeds::None
    }

    pub fn static_ray_category(&self, profile: u64) -> Option<u16> {
        self.static_ray_profiles.get(&profile).copied()
    }

    /// The most detailed room data requested by any server graph.
    pub fn room_spatial_needs(&self) -> RoomSpatialNeeds {
        self.room_spatial_needs
    }

    /// Whether a server operand needs frozen actor collision shapes.
    pub fn uses_spatial_actor_rays(&self) -> bool {
        self.uses_spatial_actor_rays
    }

    /// Whether this bundle explicitly subscribes to a host health event.
    pub fn uses_host_health_events(&self) -> bool {
        self.uses_host_health_events
    }

    pub fn graph(&self, index: u32) -> Option<&Graph> {
        self.graphs.get(&index)
    }

    pub(crate) fn is_projected_message_topic(&self, id: u64) -> bool {
        self.projected_message_topics.contains(&id)
    }

    /// Whether any loaded graph declares a server-executed receiver for `topic`.
    pub fn has_server_message_receiver(&self, topic: u64) -> bool {
        self.graphs.values().any(|graph| {
            graph.nodes.iter().any(|node| {
                node.runs_on_server()
                    && matches!(
                        node.class.as_str(),
                        "STUStatescriptEntryGameMessage" | "STUStatescriptStateGameMessageEntry"
                    )
                    && node.game_message_id() == Some(topic)
            })
        })
    }

    /// Whether the graph exists and every node in it executes only on the client.
    pub fn is_client_only_graph(&self, index: u32) -> bool {
        self.graphs.get(&index).is_some_and(|graph| {
            !graph.nodes.is_empty() && graph.nodes.iter().all(|n| !n.runs_on_server())
        })
    }

    /// Inspect local graph structure on demand. Unresolved null links and links
    /// to declared containers are valid and do not appear in this report;
    /// state-group `{"item":N}` references must name a declared container.
    pub fn dangling_links(&self) -> impl Iterator<Item = DanglingLink> + '_ {
        self.graphs.values().flat_map(Graph::dangling_links)
    }

    pub fn graph_indexes(&self) -> impl Iterator<Item = u32> + '_ {
        self.graphs.keys().copied()
    }

    pub fn bodies(&self) -> &BTreeMap<u64, Body> {
        &self.bodies
    }

    pub fn bone_reference_point(
        &self,
        body: u64,
        skin: u64,
        bone: u64,
        local: [f64; 3],
    ) -> Option<[f64; 3]> {
        self.bodies
            .get(&body)
            .or_else(|| self.entities.get(&body))?
            .model_hardpoints
            .get(&skin)?
            .bone_reference_point(bone, local)
    }

    pub fn entity_body(&self, guid: u64) -> Option<&Body> {
        self.entities.get(&guid)
    }

    pub fn persistent_projectile(&self, guid: u64) -> Option<&ProjectileDefinition> {
        self.persistent_projectiles.get(&guid)
    }

    /// Extract the authored `0x0120...` contact-set index from a body or entity's graph schema entries (`0x0D800000000002A3`).
    pub fn body_contact_set(&self, body_guid: u64) -> Option<u16> {
        let body = self
            .bodies
            .get(&body_guid)
            .or_else(|| self.entities.get(&body_guid))?;
        for binding in body.graphs.iter().chain(body.server_graphs.iter()) {
            let Some(entries) = &binding.sync else {
                continue;
            };
            for entry in entries {
                if entry.get("m_0D09D2D9").and_then(Value::as_str) != Some("0x0D800000000002A3") {
                    continue;
                }
                let Some(val) = entry.get("m_value") else {
                    continue;
                };
                if val.get("$").and_then(Value::as_str) != Some("STUConfigVarContactSet") {
                    continue;
                }
                if let Some(guid) = val
                    .get("m_contactSet")
                    .and_then(Value::as_str)
                    .and_then(parse_guid)
                {
                    let index = (guid & 0xffff) as u16;
                    if index != 0 {
                        return Some(index);
                    }
                }
            }
        }
        None
    }

    pub fn body_contact_sets(&self) -> BTreeMap<u64, u16> {
        self.bodies
            .keys()
            .chain(self.entities.keys())
            .copied()
            .filter_map(|guid| self.body_contact_set(guid).map(|cs| (guid, cs)))
            .collect()
    }

    pub fn enemy_pair(&self, hero: u64) -> Option<EnemyPair> {
        self.enemies
            .pairs
            .get(&format!("0x{hero:016X}"))
            .map(|pair| EnemyPair {
                body: parse_guid(&pair.body).expect("validated enemy body"),
                controller: parse_guid(&pair.controller).expect("validated enemy controller"),
            })
    }

    pub fn enemy_body(&self, definition: u64) -> Option<&Body> {
        self.enemies.entities.get(&format!("0x{definition:016X}"))
    }

    pub fn mode_variables(&self, mode: u64) -> Option<&BTreeMap<u32, ModeValue>> {
        self.mode_variables.get(&mode)
    }

    /// Authored per-body overrides take precedence over mode defaults.
    pub fn mode_ruleset_value(
        &self,
        mode: u64,
        body: u64,
        id: u32,
    ) -> Option<crate::script_wire::Value> {
        self.mode_rulesets.value(mode, body, id).map(rule_value)
    }

    /// Returns `None` when this mode has no authored engine setting table.
    pub fn mode_engine_setting(&self, mode: u64, key: u32) -> Option<EngineSetting> {
        Some(
            self.mode_rulesets
                .engine_settings(mode)?
                .get(&key)
                .copied()
                .map_or(EngineSetting::Missing, |value| {
                    EngineSetting::Present(rule_value(value))
                }),
        )
    }

    pub fn mode_scripts(&self, mode: u64) -> Option<&ModeScripts> {
        self.mode_scripts.get(&mode)
    }

    pub fn missing(&self) -> &[u32] {
        &self.missing
    }
}

pub(super) fn rule_value(value: RuleValue) -> crate::script_wire::Value {
    use crate::script_wire::Value;
    match value {
        RuleValue::Null => Value::Null,
        RuleValue::Bool(value) => Value::Bool(value),
        RuleValue::Integer(value) => Value::Integer(value),
        RuleValue::Float(value) => Value::Float(value),
        RuleValue::Asset(value) => Value::Asset(value),
    }
}

pub(crate) fn message_parameter_id(config: &Value) -> u32 {
    config
        .get("m_B5051BCE")
        .and_then(asset_guid)
        .map_or(0, |guid| u32::from(guid as u16))
}

pub fn target_tag_guid(value: &Value) -> Option<u64> {
    asset_guid(value).filter(|guid| (guid >> 48) & 0xfff == TARGET_TAG_TYPE)
}

pub(super) fn body_target_tags<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> Result<Option<BTreeSet<u64>>, D::Error> {
    Option::<Vec<Value>>::deserialize(decoder)?
        .map(|tags| {
            tags.iter()
                .map(|tag| {
                    target_tag_guid(tag)
                        .or_else(|| {
                            tag.as_u64()
                                .filter(|guid| (guid >> 48) & 0xfff == TARGET_TAG_TYPE)
                        })
                        .ok_or_else(|| {
                            serde::de::Error::custom("body target tag must be a packed .06C GUID")
                        })
                })
                .collect()
        })
        .transpose()
}

type ModelHardpointsBySkin = BTreeMap<u64, Arc<ModelHardpoints>>;

#[derive(Debug, Default)]
pub struct ModelHardpoints {
    ids: Arc<BTreeSet<u64>>,
    reference_positions: Option<BTreeMap<u64, [f64; 3]>>,
    reference_bones: BTreeMap<u32, [f64; 16]>,
}

impl ModelHardpoints {
    pub fn contains(&self, id: &u64) -> bool {
        self.ids.contains(id)
    }

    /// Model-space position after applying the bone hierarchy in its reference pose.
    pub fn reference_position(&self, id: u64) -> Option<[f64; 3]> {
        self.reference_positions.as_ref()?.get(&id).copied()
    }

    pub fn has_reference_positions(&self) -> bool {
        self.reference_positions.is_some()
    }

    /// Transform a bone-local point into reference-pose model space, in metres.
    /// The model skeleton stores the 32-bit index of each .088 bone, as read
    /// by TankLib's teResourceGUID.Index. Locale, region and platform bits
    /// belong to the resource GUID and do not participate in the skeleton index.
    pub fn bone_reference_point(&self, bone: u64, local: [f64; 3]) -> Option<[f64; 3]> {
        if bone >> 48 != 0x0880 || !local.iter().all(|v| v.is_finite()) {
            return None;
        }
        let m = self.reference_bones.get(&(bone as u32))?;
        let [x, y, z] = local;
        let point: [f64; 3] =
            std::array::from_fn(|i| x * m[i] + y * m[4 + i] + z * m[8 + i] + m[12 + i]);
        point.iter().all(|v| v.is_finite()).then_some(point)
    }
}

pub(super) fn body_model_hardpoints<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> Result<ModelHardpointsBySkin, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ModelEntry {
        skin: Value,
        hardpoints: Vec<Value>,
        #[serde(default)]
        reference_positions: Option<BTreeMap<String, [f64; 3]>>,
        #[serde(default)]
        reference_bones: Vec<(u32, [f64; 16])>,
    }

    let mut by_skin = BTreeMap::new();
    for entry in Vec::<ModelEntry>::deserialize(decoder)? {
        let skin = asset_guid(&entry.skin)
            .ok_or_else(|| serde::de::Error::custom("model skin must be a canonical GUID"))?;
        let hardpoints = entry
            .hardpoints
            .iter()
            .map(|value| {
                asset_guid(value)
                    .filter(|guid| guid >> 48 == 0x0dc0 && (guid & 0x0000_ffff_ffff_ffff) != 0)
                    .ok_or_else(|| {
                        serde::de::Error::custom("model hardpoint must be a nonzero .0DC GUID")
                    })
            })
            .collect::<Result<BTreeSet<_>, D::Error>>()?;
        let reference_positions = entry
            .reference_positions
            .map(|entries| -> Result<_, D::Error> {
                let mut positions = BTreeMap::new();
                for (key, position) in entries {
                    let id = asset_guid(&Value::String(key))
                        .filter(|id| hardpoints.contains(id))
                        .ok_or_else(|| {
                            serde::de::Error::custom(
                                "reference position names an unknown hardpoint",
                            )
                        })?;
                    if !position.iter().all(|axis| axis.is_finite())
                        || positions.insert(id, position).is_some()
                    {
                        return Err(serde::de::Error::custom(
                            "invalid or repeated hardpoint position",
                        ));
                    }
                }
                Ok(positions)
            })
            .transpose()?;
        let mut reference_bones = BTreeMap::new();
        for (id, matrix) in entry.reference_bones {
            if !matrix.iter().all(|v| v.is_finite())
                || [matrix[3], matrix[7], matrix[11], matrix[15]] != [0.0, 0.0, 0.0, 1.0]
                || reference_bones.insert(id, matrix).is_some()
            {
                return Err(serde::de::Error::custom(
                    "invalid or repeated reference bone transform",
                ));
            }
        }
        let geometry = ModelHardpoints {
            ids: Arc::new(hardpoints),
            reference_positions,
            reference_bones,
        };
        if by_skin.insert(skin, Arc::new(geometry)).is_some() {
            return Err(serde::de::Error::custom("duplicate model skin"));
        }
    }
    Ok(by_skin)
}

pub fn field_at<'a>(fields: &'a Value, path: &str) -> Option<&'a Value> {
    let mut value = fields;
    for part in path.split('.') {
        let (name, mut indexes) = part.split_at(part.find('[').unwrap_or(part.len()));
        if name.is_empty() || !name.chars().all(|ch| ch == '_' || ch.is_alphanumeric()) {
            return None;
        }
        value = value.get(name)?;
        while !indexes.is_empty() {
            let (index, tail) = indexes.strip_prefix('[')?.split_once(']')?;
            if index.is_empty() || !index.bytes().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            value = value.get(index.parse::<usize>().ok()?)?;
            indexes = tail;
        }
    }
    Some(value)
}

/// Collects every exact `{"item":N}` object (a state-group box reference) in
/// a node's fields, keyed by its field path.
pub(super) fn collect_item_refs(value: &Value, path: &str, out: &mut Vec<(String, u16)>) {
    match value {
        Value::Object(fields)
            if fields.len() == 1
                && fields
                    .get("item")
                    .and_then(Value::as_u64)
                    .and_then(|value| u16::try_from(value).ok())
                    .is_some() =>
        {
            out.push((
                path.to_owned(),
                u16::try_from(fields["item"].as_u64().unwrap_or_default()).unwrap_or_default(),
            ));
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                let name = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect_item_refs(item, &name, out);
            }
        }
        Value::Array(values) => {
            for (index, item) in values.iter().enumerate() {
                collect_item_refs(item, &format!("{path}[{index}]"), out);
            }
        }
        _ => {}
    }
}

pub(super) fn collect_plugs<'a>(
    value: &'a Value,
    path: &str,
    out: &mut BTreeMap<String, &'a Value>,
) {
    match value {
        Value::Object(fields) if fields.contains_key("$") && fields.contains_key("links") => {
            out.insert(path.to_owned(), value);
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                if key != "$" {
                    let name = if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    collect_plugs(item, &name, out);
                }
            }
        }
        Value::Array(values) => {
            for (index, item) in values.iter().enumerate() {
                collect_plugs(item, &format!("{path}[{index}]"), out);
            }
        }
        _ => {}
    }
}

pub(super) fn collect_graphs(value: &Value, out: &mut BTreeSet<u64>) {
    match value {
        Value::Object(fields) => {
            for field in fields.values() {
                collect_graphs(field, out);
            }
        }
        Value::Array(values) => {
            for item in values {
                collect_graphs(item, out);
            }
        }
        _ => {
            if let Some(guid) = asset_guid(value).filter(|guid| guid >> 48 == GRAPH_TYPE) {
                out.insert(guid & 0x0000_ffff_ffff_ffff);
            }
        }
    }
}

pub(crate) fn is_communication_action(guid: u64) -> bool {
    guid & !u64::from(u32::MAX) == 0x0a90_0000_0000_0000 && guid as u32 != 0
}

pub(super) fn keyed_by_guid<T>(records: BTreeMap<String, T>) -> io::Result<BTreeMap<u64, T>> {
    records
        .into_iter()
        .map(|(key, value)| {
            let hex = key.strip_prefix("0x").unwrap_or(&key);
            let guid = u64::from_str_radix(hex, 16).map_err(invalid)?;
            Ok((guid, value))
        })
        .collect()
}

pub(super) fn mode_value(value: &Value) -> io::Result<ModeValue> {
    if let Some(value) = value.as_bool() {
        return Ok(ModeValue::Bool(value));
    }
    if let Some(value) = value.as_i64() {
        return Ok(ModeValue::Integer(value));
    }
    asset_guid(value)
        .map(ModeValue::Asset)
        .ok_or_else(|| invalid("unsupported mode variable"))
}

pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

pub(super) fn node_flag<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<bool, D::Error> {
    Value::deserialize(decoder).map(|value| truthy(&value))
}

pub(super) fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}
