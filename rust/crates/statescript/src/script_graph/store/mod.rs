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
    #[serde(default)]
    pub raycast_receiver: Option<RaycastReceiver>,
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
    /// Sorted STU component class names from `.003` `m_componentMap`.
    #[serde(default)]
    pub components: BTreeSet<String>,
    /// Native character mover was extracted alongside this definition.
    #[serde(default)]
    pub character_mover: bool,
    /// Native model receiver geometry, independent of health and script roots.
    #[serde(default)]
    pub raycast_receiver: Option<RaycastReceiver>,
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
            let body_guid =
                parse_guid(&pair.body).ok_or_else(|| invalid("invalid Junkenstein body GUID"))?;
            let controller_guid = parse_guid(&pair.controller)
                .ok_or_else(|| invalid("invalid Junkenstein controller GUID"))?;
            pair.body = format!("0x{body_guid:016X}");
            pair.controller = format!("0x{controller_guid:016X}");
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
            let hero_guid =
                parse_guid(&hero).ok_or_else(|| invalid("invalid Junkenstein hero GUID"))?;
            if self
                .pairs
                .insert(format!("0x{hero_guid:016X}"), pair)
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

/// Effects continued by an authored projectile definition after its initial flight.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectileField {
    Reveal {
        duration: f64,
        radius: f64,
        effect: u64,
    },
    Travel {
        duration: f64,
        radius: f64,
        entity: u64,
        graph: u32,
        speed: f64,
        segments: u8,
        spacing: f64,
        core_scale: f64,
        forward_gate: f64,
        core_damage: f64,
        outer_damage: f64,
    },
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
    projectile_fields: BTreeMap<String, ProjectileField>,
    #[serde(default)]
    entities: BTreeMap<String, Body>,
    #[serde(default)]
    entity_mirror_components: BTreeMap<String, [bool; 2]>,
    #[serde(default)]
    mode_variables: BTreeMap<String, BTreeMap<u32, Value>>,
    #[serde(default)]
    mode_scripts: BTreeMap<String, ModeScripts>,
    #[serde(default)]
    mode_rulesets: ModeRulesets,
    #[serde(default)]
    hero_ruleset_defaults: HeroRulesetDefaults,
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

#[derive(Clone, Debug)]
pub struct GraphStore(pub(super) Arc<GraphStoreInner>);

impl std::ops::Deref for GraphStore {
    type Target = GraphStoreInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[derive(Debug)]
pub struct GraphStoreInner {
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
    pub(super) projectile_fields: BTreeMap<u64, ProjectileField>,
    pub(super) entities: BTreeMap<u64, Body>,
    pub(super) entity_mirror_components: BTreeMap<u64, (bool, bool)>,
    pub(super) mode_variables: BTreeMap<u64, BTreeMap<u32, ModeValue>>,
    pub(super) mode_scripts: BTreeMap<u64, ModeScripts>,
    pub(super) mode_rulesets: ModeRulesets,
    pub(super) hero_ruleset_defaults: HeroRulesetDefaults,
    pub(super) static_ray_profiles: BTreeMap<u64, u16>,
    pub(super) enemies: EnemyCatalog,
    pub(super) missing: Vec<u32>,
}

mod catalog;
pub use catalog::*;
