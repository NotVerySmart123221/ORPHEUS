//! State graph metadata for retail 1.74 and its owner/remote wire tables.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, BufReader, Read},
    num::NonZeroU32,
    path::Path,
    sync::{Arc, OnceLock},
};

use flate2::bufread::MultiGzDecoder;
pub use orpheus_runtime::format::asset_guid;
use orpheus_runtime::format::{
    HeroRulesetDefaults, MAX_GRAPH_BYTES, ModeRulesets, RuleValue, TARGET_TAG_TYPE, parse_guid,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::{
    script_expr::{
        EngineSetting, Scope, StackPriority, Variable, authored_stack_priority,
        authored_stack_variable, client_only_fallback, dynamic, native_entity_operand,
        native_fields, native_shape, native_target_tag_operand,
    },
    script_init::{RoomCue, RoomCueSpeaker},
    script_wire::{Value as ScriptValue, Variables},
};

mod charge_compatibility;
mod raycast_receiver;
mod store;
mod view_targets;

pub use raycast_receiver::{RaycastReceiver, RaycastReceiverOverride};
pub use store::*;
use store::{RuntimeClientState, invalid, node_flag, optional_graph_index, truthy};

use charge_compatibility::validate_charge_compatibility;
pub use charge_compatibility::{ChargeCompatibility, ChargeStateBinding};

const GRAPH_TYPE: u64 = 0x0580;
pub(crate) const MAX_ROOM_MESSAGE_PARAMETERS: usize = 16;

#[derive(Debug, Deserialize)]
pub struct Header {
    #[serde(rename = "m_nodesBitCount")]
    pub nodes_bits: u8,
    #[serde(rename = "m_statesBitCount")]
    pub states_bits: u8,
    #[serde(rename = "m_remoteSyncNodesBitCount")]
    pub remote_bits: u8,
    #[serde(rename = "m_syncVarsBitCount")]
    pub sync_vars_bits: u8,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum StateBehavior {
    Plain,
    Observe,
    Interval,
    ButtonLock,
    HeldInput,
    MovementScale,
    StackClaim,
    FacingClaim,
    TrackEntities,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum ActionBehavior {
    Forward,
    Branch,
    LocalMessage,
    RoomMessage,
    RoomCue,
    HealthChange,
    RadialHealth,
    SweptDisplacement,
    Relocation,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HostEventKind {
    HealthApplied,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum EntryTopic {
    Message(u64),
    Host(HostEventKind),
}

#[derive(Clone, Copy, Debug)]
enum DirectedNumericRoute {
    Sender(u32),
    Receiver(u32),
}

#[derive(Debug, Deserialize)]
pub struct Node {
    pub pos: u16,
    pub class: String,
    pub uid: u32,
    pub rid: u16,
    pub remote: i32,
    pub state: Option<u16>,
    state_behavior: Option<StateBehavior>,
    action_behavior: Option<ActionBehavior>,
    #[serde(default)]
    room_message_entry: bool,
    host_event_entry: Option<HostEventKind>,
    #[serde(deserialize_with = "node_flag")]
    pub client_only: bool,
    #[serde(deserialize_with = "node_flag")]
    pub server_only: bool,
    #[serde(skip)]
    runtime_plain_state: bool,
    #[serde(skip)]
    runtime_client_state: bool,
    #[serde(skip)]
    directed_numeric_route: Option<DirectedNumericRoute>,
    #[serde(skip)]
    compiled_exprs: OnceLock<Vec<(String, crate::script_expr::CompiledExpr)>>,
    pub fields: Value,
}

impl Node {
    /// Lazily compile and look up the flat [`CompiledExpr`] for a top-level
    /// `STU_919FD47C` / `STUConfigVarExpression` field on this node.
    pub(crate) fn compiled_expr_for(
        &self,
        config: &Value,
    ) -> Option<&crate::script_expr::CompiledExpr> {
        let map = self.compiled_exprs.get_or_init(|| {
            let mut entries = Vec::new();
            if let Some(obj) = self.fields.as_object() {
                for (key, value) in obj {
                    if matches!(
                        value.get("$").and_then(Value::as_str),
                        Some("STU_919FD47C" | "STUConfigVarExpression")
                    ) {
                        if let Some(compiled) = crate::script_expr::CompiledExpr::try_compile(value)
                        {
                            entries.push((key.clone(), compiled));
                        }
                    }
                }
            }
            entries
        });
        let obj = self.fields.as_object()?;
        for (key, compiled) in map {
            if obj.get(key).is_some_and(|v| std::ptr::eq(v, config)) {
                return Some(compiled);
            }
        }
        None
    }

    /// Whether the node can run on the server.
    pub(crate) fn runs_on_server(&self) -> bool {
        !self.client_only && !self.runtime_client_state
    }

    pub fn is_networked(&self) -> bool {
        !self.client_only && !self.server_only
    }

    pub(crate) fn frame_action_variables(&self) -> Option<Vec<Variable>> {
        let rows = self.fields.get("m_BF5B22B7").unwrap_or(&Value::Null);
        if rows.is_null() {
            return Some(Vec::new());
        }
        rows.as_array()?
            .iter()
            .map(|row| {
                if row["$"] != "STUStatescriptRemoteSyncVar"
                    || !native_fields(row, &["m_0D09D2D9", "m_56341592"])
                {
                    return None;
                }
                let guid = asset_guid(&row["m_0D09D2D9"])?;
                let id = u32::from(guid as u16);
                if guid >> 48 != 0x0d80 || id == 0 {
                    return None;
                }
                let scope = match row["m_56341592"].as_u64()? {
                    0 => Scope::Instance,
                    1 => Scope::Entity,
                    _ => return None,
                };
                Some(Variable { id, scope })
            })
            .collect()
    }

    pub(crate) fn contact_effect_resource(&self) -> Option<u64> {
        let fields = &self.fields;
        let resource = &fields["m_contactSet"];
        if self.class != "STU_23A00A53"
            || !self.is_networked()
            || self.remote < 0
            || !native_shape(&fields["m_63CB0D07"], "STU_B5A0CAF0", None)
            || resource["$"] != "STUConfigVarContactSet"
            || !native_fields(resource, &["m_contactSet", "m_resourceKey"])
            || !resource["m_resourceKey"].is_null()
            || !(fields["m_6A3C1510"].is_null() || fields["m_6A3C1510"].as_u64() == Some(0))
            || !fields["m_ignoreEntities"].is_null()
        {
            return None;
        }
        let target = dynamic(&fields["m_53FCEDBF"]).ok()??;
        if target.scope != Scope::Instance || !self.frame_action_variables()?.contains(&target) {
            return None;
        }
        asset_guid(&resource["m_contactSet"])
            .filter(|&guid| guid >> 48 == 0x0120 && guid & 0x0000_ffff_ffff_ffff != 0)
    }

    pub fn tracks_ground_contact(&self) -> bool {
        let f = &self.fields;
        let segment = &f["m_F5732403"];
        let filter = &f["m_filter"];
        let target = &f["m_target"];
        let configured_fields = |config: &Value, supported: &[&str]| {
            config.as_object().is_some_and(|fields| {
                fields.iter().all(|(name, value)| {
                    name == "$"
                        || supported.contains(&name.as_str())
                        || value.is_null()
                        || value.as_u64() == Some(0)
                })
            })
        };
        self.class == "STUStatescriptStateTrackRay"
            && segment["$"] == "STU_9E9028E6"
            && native_shape(&f["m_3BC31C57"], "STU_8CBDD81C", Some("m_entity"))
            && native_shape(&f["m_3BC31C57"]["m_entity"], "STU_B5A0CAF0", None)
            && filter["$"] == "STUConfigVarFilter"
            && configured_fields(filter, &["m_C1903771"])
            && asset_guid(&filter["m_C1903771"]["m_C1903771"]) == Some(0x0690_0000_0000_002c)
            && f["m_57DAE1B5"].is_null()
            && f["m_ignoreEntities"].is_null()
            && target["$"] == "STU_404DE6D3"
            && configured_fields(target, &["m_5ED803CF", "m_7BA44A69"])
            && ["m_5ED803CF", "m_7BA44A69"]
                .into_iter()
                .all(|name| crate::script_expr::lvalue(&target[name]).is_ok_and(|v| v.is_some()))
    }

    pub fn is_state(&self) -> bool {
        self.state_behavior.is_some() || self.fields.get("m_2BBEEAB8").is_some_and(truthy)
    }

    pub(crate) fn is_ai_weapon_fire(&self) -> bool {
        self.class == "STU_D7F9E1C3"
            && self.field("m_234135C3").is_none_or(Value::is_null)
            && self.runs_on_server()
    }

    /// Whether authored metadata opts this node into the ordinary state lifecycle.
    pub fn declares_plain_state(&self) -> bool {
        matches!(self.state_behavior, Some(StateBehavior::Plain))
    }

    pub(crate) fn declares_runtime_plain_state(&self) -> bool {
        self.runtime_plain_state
    }

    pub(crate) fn declares_observe_state(&self) -> bool {
        matches!(self.state_behavior, Some(StateBehavior::Observe))
    }

    pub(crate) fn interval_frames(&self) -> Option<NonZeroU32> {
        if self.state_behavior != Some(StateBehavior::Interval) {
            return None;
        }
        let frames = self.field("interval_frames")?.as_u64()?;
        NonZeroU32::new(u32::try_from(frames).ok()?)
    }

    pub(crate) fn button_lock(&self) -> Option<(u8, Option<NonZeroU32>)> {
        if self.state_behavior != Some(StateBehavior::ButtonLock) {
            return None;
        }
        let button = u8::try_from(self.field("button")?.as_u64()?).ok()?;
        if button == 0 {
            return None;
        }
        Some((button, self.optional_duration_frames()?))
    }

    pub(crate) fn movement_scale(&self) -> Option<(f64, Option<NonZeroU32>)> {
        if self.state_behavior != Some(StateBehavior::MovementScale) {
            return None;
        }
        let factor = self.field("factor")?.as_f64()?;
        if !(0.0..=1.0).contains(&factor) {
            return None;
        }
        Some((factor, self.optional_duration_frames()?))
    }

    /// Whether authored metadata declares a self-facing claim.
    pub fn declares_facing_claim(&self) -> bool {
        self.state_behavior == Some(StateBehavior::FacingClaim)
    }

    pub(crate) fn facing_claim_priority(&self) -> Option<StackPriority> {
        if !self.declares_facing_claim() {
            return None;
        }
        authored_stack_priority(self.field("priority")?).ok()
    }

    pub(crate) fn declares_stack_claim(&self) -> bool {
        self.state_behavior == Some(StateBehavior::StackClaim)
    }

    pub(crate) fn stack_claim(&self) -> Option<(Variable, StackPriority, Option<NonZeroU32>)> {
        if !self.declares_stack_claim() {
            return None;
        }
        let variable = authored_stack_variable(self.field("variable")?).ok()?;
        let priority = authored_stack_priority(self.field("priority")?).ok()?;
        Some((variable, priority, self.optional_duration_frames()?))
    }

    pub(crate) fn stack_value(&self) -> Option<&Value> {
        if self.declares_stack_claim() {
            self.field("value")
        } else {
            self.field("m_value")
        }
    }

    fn optional_duration_frames(&self) -> Option<Option<NonZeroU32>> {
        match self.field("duration_frames") {
            Some(value) => NonZeroU32::new(u32::try_from(value.as_u64()?).ok()?).map(Some),
            None => Some(None),
        }
    }

    pub(crate) fn target_child_binding(&self) -> Option<(u32, u32)> {
        if self.state_behavior != Some(StateBehavior::TrackEntities) {
            return None;
        }
        let graph = u32::try_from(self.field("child_graph")?.as_u64()?).ok()?;
        let variable = u32::try_from(self.field("target_variable")?.as_u64()?).ok()?;
        (variable != 0).then_some((graph, variable))
    }

    pub(crate) fn tracks_room_actor_identity(&self) -> bool {
        self.state_behavior == Some(StateBehavior::TrackEntities)
            && self.field("identity").and_then(Value::as_str) == Some("room_actor")
    }

    pub fn is_action(&self) -> bool {
        self.action_behavior.is_some() || self.fields.get("m_ADEB6E05").is_some_and(truthy)
    }

    pub(crate) fn declares_forward_action(&self) -> bool {
        matches!(self.action_behavior, Some(ActionBehavior::Forward))
    }

    pub(crate) fn declares_branch_action(&self) -> bool {
        matches!(self.action_behavior, Some(ActionBehavior::Branch))
    }

    pub(crate) fn declares_room_message_action(&self) -> bool {
        self.action_behavior == Some(ActionBehavior::RoomMessage)
    }

    pub(crate) fn declares_room_cue_action(&self) -> bool {
        self.action_behavior == Some(ActionBehavior::RoomCue)
    }

    pub(crate) fn room_cue(&self) -> Option<RoomCue> {
        if !self.declares_room_cue_action() {
            return None;
        }
        let stimulus = asset_guid(self.field("stimulus")?)?;
        let line = asset_guid(self.field("line")?)?;
        let speaker = match self.field("speaker") {
            None => RoomCueSpeaker::Actor,
            Some(value) => match value.as_str()? {
                "actor" => RoomCueSpeaker::Actor,
                "mode" => RoomCueSpeaker::Mode,
                _ => return None,
            },
        };
        (stimulus != 0 && line != 0).then_some(RoomCue {
            stimulus,
            line,
            speaker,
        })
    }

    pub(crate) fn declares_room_message_entry(&self) -> bool {
        self.room_message_entry
    }

    pub(crate) fn directed_numeric_parameter(&self) -> Option<u32> {
        match self.directed_numeric_route {
            Some(DirectedNumericRoute::Sender(slot)) => Some(slot),
            _ => None,
        }
    }

    pub(crate) fn accepts_directed_numeric_message(&self, parameters: &Variables) -> bool {
        matches!(
            self.directed_numeric_route,
            Some(DirectedNumericRoute::Receiver(slot)) if directed_numeric_payload(slot, parameters)
        )
    }

    pub(crate) fn host_event_kind(&self) -> Option<HostEventKind> {
        self.host_event_entry
    }

    fn valid_host_event_parameters(&self, kind: HostEventKind) -> bool {
        let max_slot = match kind {
            HostEventKind::HealthApplied => 8,
        };
        let Some(parameters) = self.fields.get("m_params").filter(|value| !value.is_null()) else {
            return true;
        };
        let mut bound = BTreeSet::new();
        parameters.as_array().is_some_and(|parameters| {
            parameters.len() <= max_slot as usize
                && parameters.iter().all(|parameter| {
                    let slot = message_parameter_id(parameter);
                    (1..=max_slot).contains(&slot)
                        && bound.insert(slot)
                        && parameter.get("m_out_Var").is_some_and(|output| {
                            crate::script_expr::lvalue(output)
                                .ok()
                                .flatten()
                                .is_some_and(|variable| variable.id != 0)
                        })
                })
        })
    }

    pub(crate) fn declares_health_change_action(&self) -> bool {
        matches!(self.action_behavior, Some(ActionBehavior::HealthChange))
    }

    pub(crate) fn declares_swept_displacement_action(&self) -> bool {
        self.action_behavior == Some(ActionBehavior::SweptDisplacement)
    }

    pub(crate) fn declares_relocation_action(&self) -> bool {
        self.action_behavior == Some(ActionBehavior::Relocation)
    }

    pub(crate) fn declares_radial_health_action(&self) -> bool {
        matches!(self.action_behavior, Some(ActionBehavior::RadialHealth))
    }

    pub fn game_message_id(&self) -> Option<u64> {
        self.field("m_gameMessage.m_gameMessage")
            .and_then(asset_guid)
    }

    pub(crate) fn literal_game_message_id(&self) -> Option<u64> {
        let message = self.field("m_gameMessage")?;
        if !native_fields(message, &["m_gameMessage", "m_resourceKey"])
            || message
                .get("$")
                .is_some_and(|class| class.as_str() != Some("STUConfigVarGameMessage"))
            || message
                .get("m_resourceKey")
                .is_some_and(|key| !key.is_null())
        {
            return None;
        }
        self.game_message_id().filter(|&id| id != 0)
    }

    pub(crate) fn is_message_entry(&self) -> bool {
        self.class == "STUStatescriptEntryGameMessage"
    }

    fn valid_local_message(&self) -> bool {
        self.game_message_id().is_some_and(|message| message != 0)
            && self.fields.get("m_targets").is_none_or(Value::is_null)
            && self.fields.get("m_target").is_none_or(Value::is_null)
            && self.valid_message_parameters(usize::MAX)
    }

    fn valid_room_message(&self) -> bool {
        self.game_message_id().is_some_and(|message| message != 0)
            && self.fields.get("m_targets").is_none()
            && self
                .fields
                .get("m_target")
                .is_some_and(|target| !target.is_null())
            && self.valid_message_parameters(MAX_ROOM_MESSAGE_PARAMETERS)
    }

    pub(crate) fn valid_message_parameters(&self, max_parameters: usize) -> bool {
        let Some(parameters) = self.fields.get("m_params").filter(|value| !value.is_null()) else {
            return true;
        };
        let mut slots = BTreeSet::new();
        parameters.as_array().is_some_and(|parameters| {
            parameters.len() <= max_parameters
                && parameters.iter().all(|parameter| {
                    let slot = message_parameter_id(parameter);
                    slot != 0 && parameter.get("m_value").is_some() && slots.insert(slot)
                })
        })
    }

    pub fn field(&self, path: &str) -> Option<&Value> {
        field_at(&self.fields, path)
    }

    /// The one-shot hostile overlap with an owner-relative centre and static sight.
    pub(crate) fn contact_volume_bindings(
        &self,
    ) -> Option<(
        crate::script_expr::Variable,
        crate::script_expr::Variable,
        u64,
    )> {
        let fields = &self.fields;
        let filter = &fields["m_filter"];
        let sight = &fields["m_3D667CE3"];
        let cast = &sight["m_C1903771"];
        let profile = cast.get("m_C1903771").and_then(asset_guid)?;
        if self.class != "STUStatescriptStateTrackTargets"
            || fields["m_DD792FF0"].as_u64().unwrap_or(0) != 0
            || fields["m_95FFC3C5"].as_u64() != Some(1)
            || fields["m_radius"].is_null()
            || fields["m_05BE62DD"].is_null()
            || !native_shape(&fields["m_8DCA77B6"], "STU_B5A0CAF0", None)
            || !native_shape(&fields["m_D59188D5"], "STU_21A13145", Some("m_entity"))
            || filter["$"] != "STUConfigVarFilter"
            || filter["m_84065FD1"].as_u64() != Some(64)
            || filter["m_4EA686DB"].as_u64() != Some(20)
            || filter["m_89831602"].as_u64() != Some(1)
            || sight["$"] != "STUConfigVarFilter"
            || cast["$"] != "STU_20DB8AB5"
            || profile >> 48 != 0x0690
            || !filter.as_object()?.iter().all(|(key, value)| {
                matches!(
                    key.as_str(),
                    "$" | "m_84065FD1" | "m_4EA686DB" | "m_89831602"
                ) || value.is_null()
                    || value.as_u64() == Some(0)
            })
        {
            return None;
        }
        let target = crate::script_expr::lvalue(&fields["m_8A2905A0"]).ok()??;
        let paired = crate::script_expr::lvalue(&fields["m_24A4AB8A"]).ok()??;
        (target != paired).then_some((target, paired, profile))
    }

    pub(crate) fn subscript_graph_asset(&self) -> Option<u64> {
        self.field("m_36F7B64C.m_36F7B64C.m_C974E369.m_graph")
            .and_then(asset_guid)
    }

    /// The plug's targets in data order, including unresolved targets.
    pub fn links(&self, path: &str) -> impl Iterator<Item = (Option<u16>, &str)> {
        self.field(path)
            .into_iter()
            .flat_map(raw_plug_links)
            .filter_map(decode_link)
    }

    pub fn plugs(&self) -> BTreeMap<String, &Value> {
        let mut found = BTreeMap::new();
        collect_plugs(&self.fields, "", &mut found);
        found
    }
}

/// The native directed subset carries exactly one finite numeric value.
pub(crate) fn directed_numeric_payload(slot: u32, parameters: &Variables) -> bool {
    parameters.len() == 1
        && match parameters.get(&slot) {
            Some(ScriptValue::Integer(_)) => true,
            Some(ScriptValue::Float(value)) => value.is_finite(),
            _ => false,
        }
}

fn directed_variable(value: &Value, scope: Scope) -> bool {
    let scope_field = &value["m_60DB8F99"];
    let valid_scope = match scope {
        Scope::Instance => neutral_flag(scope_field),
        Scope::Entity => scope_field.as_bool() == Some(true) || scope_field.as_u64() == Some(1),
    };
    native_fields(value, &["m_identifier", "m_60DB8F99"])
        && valid_scope
        && dynamic(value).is_ok_and(|var| var.is_some_and(|var| var.scope == scope && var.id != 0))
}

fn neutral_flag(value: &Value) -> bool {
    value.is_null() || value.as_bool() == Some(false) || value.as_u64() == Some(0)
}

fn raw_plug_links(field: &Value) -> impl Iterator<Item = &Value> {
    field
        .get("$")
        .and_then(|_| field.get("links")?.as_array())
        .into_iter()
        .flatten()
}

fn valid_output_plug(plug: &Value) -> bool {
    plug.get("$").and_then(Value::as_str).is_some()
        && plug
            .get("links")
            .and_then(Value::as_array)
            .is_some_and(|links| links.iter().all(|link| decode_link(link).is_some()))
}

pub(crate) fn decode_link(link: &Value) -> Option<(Option<u16>, &str)> {
    let pair = link.as_array()?;
    let position = match pair.first()? {
        Value::Null => None,
        value => Some(u16::try_from(value.as_u64()?).ok()?),
    };
    Some((position, pair.get(1)?.as_str()?))
}

/// A decoded link to a position absent from both the node and container tables.
#[derive(Debug, Eq, PartialEq)]
pub struct DanglingLink {
    pub graph: u32,
    pub source: u16,
    pub plug: String,
    /// Zero-based position in the plug's original link list.
    pub link_index: usize,
    pub target: u16,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub struct SyncVar(pub Option<u32>, pub u8, pub u8);

impl SyncVar {
    pub fn has_presence_bit(self) -> bool {
        self.0.is_some() && self.1 == 0
    }
}

#[derive(Debug, Default)]
struct WireSlots {
    by_list_index: Vec<Option<usize>>,
    positions: Vec<u16>,
}

impl WireSlots {
    fn build(order: &[Option<u16>], graph: &Graph, require_state: bool) -> Self {
        let mut positions = Vec::new();
        let mut first_slot = vec![None; graph.by_pos.len()];
        let by_list_index = order
            .iter()
            .map(|&position| {
                let node = graph.node(position?)?;
                if !node.is_networked() || (require_state && !node.is_state()) {
                    return None;
                }
                let slot = *first_slot[usize::from(node.pos)].get_or_insert(positions.len());
                positions.push(node.pos);
                Some(slot)
            })
            .collect();
        Self {
            by_list_index,
            positions,
        }
    }
}

/// A subgraph box item (STUStatescriptSubGraph / STUGraphContainer)
/// extracted from `m_items`. States point at their box through the
/// `m_0B1AA8CA: {"item": position}` field, so an item reference with no
/// entry here is a broken bundle. The reference extractor records the
/// class tag only; the optional `links` carry the box's begin edges and
/// make a taken edge into the box route through it (a tag-only box keeps
/// the missing-node report, because the launch semantics were dropped at
/// extraction).
#[derive(Debug, Clone)]
pub struct Container {
    pub class: String,
    /// Raw plug links (same encoding as any plug's `links` array), or empty.
    pub links: Vec<Value>,
}

struct ContainerVisitor;

impl<'de> serde::de::Visitor<'de> for ContainerVisitor {
    type Value = Container;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a container class tag or a container with begin links")
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Container, E> {
        Ok(Container {
            class: v.to_owned(),
            links: Vec::new(),
        })
    }
    fn visit_map<M>(self, mut map: M) -> Result<Container, M::Error>
    where
        M: serde::de::MapAccess<'de>,
    {
        let mut class = None;
        let mut links = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "class" => class = Some(map.next_value::<String>()?),
                "links" => links = map.next_value::<Vec<Value>>()?,
                other => return Err(serde::de::Error::unknown_field(other, &["class", "links"])),
            }
        }
        Ok(Container {
            class: class.ok_or_else(|| serde::de::Error::missing_field("class"))?,
            links,
        })
    }
}

impl<'de> Deserialize<'de> for Container {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ContainerVisitor)
    }
}

#[derive(Debug, Deserialize)]
pub struct Graph {
    pub index: u32,
    pub header: Header,
    pub fields: Value,
    pub items: u16,
    pub containers: BTreeMap<u16, Container>,
    pub nodes: Vec<Node>,
    #[serde(rename = "unknown_nodes")]
    pub unknown_rids: Vec<u16>,
    pub states: Vec<Option<u16>>,
    pub entries: Vec<Option<u16>>,
    #[serde(rename = "remote")]
    pub remote_nodes: Vec<Option<u16>>,
    pub sync_vars: Vec<SyncVar>,
    #[serde(default)]
    owner_only_instance_vars: Vec<u32>,
    #[serde(skip)]
    by_pos: Vec<Option<usize>>,
    #[serde(skip)]
    by_rid: Vec<Option<usize>>,
    #[serde(skip)]
    entry_handlers: BTreeMap<EntryTopic, Vec<usize>>,
    #[serde(skip)]
    authored_logical_button_slots: Vec<u16>,
    #[serde(skip)]
    owner: WireSlots,
    #[serde(skip)]
    remote: WireSlots,
    #[serde(skip)]
    presence: Vec<usize>,
}

impl Graph {
    fn apply_runtime_state_metadata(
        &mut self,
        plain_classes: &BTreeSet<String>,
        mut client_states: BTreeMap<u16, RuntimeClientState>,
    ) -> io::Result<()> {
        if plain_classes.is_empty() && client_states.is_empty() {
            return Ok(());
        }
        for node in &mut self.nodes {
            let Some(slot) = node.state.filter(|&slot| {
                self.states.get(usize::from(slot)).copied().flatten() == Some(node.pos)
            }) else {
                continue;
            };
            let authored = node.class.starts_with("authored.")
                || node.state_behavior.is_some()
                || node.action_behavior.is_some()
                || node.declares_room_message_entry()
                || node.host_event_kind().is_some();
            if let Some(state) = client_states.remove(&slot) {
                if node.rid != state.rid
                    || node.class != state.class
                    || !node.is_state()
                    || node.server_only
                    || authored
                {
                    return Err(invalid(format!(
                        "runtime client state in graph {} at slot {slot} does not match an eligible state",
                        self.index
                    )));
                }
                node.runtime_client_state = true;
            }
            node.runtime_plain_state = !authored
                && node.runs_on_server()
                && node.is_state()
                && plain_classes.contains(&node.class);
        }
        if let Some((slot, _)) = client_states.first_key_value() {
            return Err(invalid(format!(
                "runtime client state in graph {} at slot {slot} has no matching state",
                self.index
            )));
        }
        Ok(())
    }

    fn compile(&mut self) -> io::Result<()> {
        if !self.owner_only_instance_vars.is_empty() {
            let mut owner_variables = BTreeSet::new();
            for &variable in &self.owner_only_instance_vars {
                if variable == 0 || !owner_variables.insert(variable) {
                    return Err(invalid(format!(
                        "invalid owner-only instance variable {variable} in graph {}",
                        self.index
                    )));
                }
            }
            let mut synchronized_owner_variables = BTreeSet::new();
            for entry in &self.sync_vars {
                if let Some(variable) = entry.0.filter(|id| owner_variables.contains(id)) {
                    if entry.1 != 0 || !synchronized_owner_variables.insert(variable) {
                        return Err(invalid(format!(
                            "owner-only instance variable {variable} has an ambiguous synchronization scope in graph {}",
                            self.index
                        )));
                    }
                }
            }
            self.owner_only_instance_vars.sort_unstable();
        }
        self.by_pos = vec![None; usize::from(self.items)];
        if let Some(max) = self.nodes.iter().map(|node| node.rid).max() {
            self.by_rid = vec![None; usize::from(max) + 1];
        }
        let mut authored_state_slots = BTreeMap::new();
        if self.nodes.iter().any(|node| {
            node.state_behavior.is_some()
                || node.action_behavior.is_some()
                || node.declares_room_message_entry()
                || node.host_event_kind().is_some()
        }) {
            for &position in self.states.iter().flatten() {
                *authored_state_slots.entry(position).or_insert(0_usize) += 1;
            }
        }
        let mut held_inputs = Vec::new();
        for (index, node) in self.nodes.iter_mut().enumerate() {
            if let Some(behavior) = node.state_behavior {
                let state = match behavior {
                    StateBehavior::Plain => "plain state",
                    StateBehavior::Observe => "observe state",
                    StateBehavior::Interval => "interval state",
                    StateBehavior::ButtonLock => "button lock state",
                    StateBehavior::HeldInput => "held input state",
                    StateBehavior::MovementScale => "movement scale state",
                    StateBehavior::StackClaim => "stack claim state",
                    StateBehavior::FacingClaim => "facing claim state",
                    StateBehavior::TrackEntities => "track entities state",
                };
                let occupies_state_slot = node
                    .state
                    .and_then(|slot| self.states.get(usize::from(slot)))
                    .is_some_and(|&position| position == Some(node.pos));
                if !node.server_only
                    || !node.runs_on_server()
                    || node.is_action()
                    || !occupies_state_slot
                    || authored_state_slots.get(&node.pos) != Some(&1)
                {
                    return Err(invalid(format!(
                        "{state} in graph {} at node {} must be server-only and occupy its state slot exactly once",
                        self.index, node.pos
                    )));
                }
                let stack_outputs: &[&str] = if behavior == StateBehavior::StackClaim {
                    &["m_topSubgraphPlug", "m_underSubgraphPlug"]
                } else {
                    &[]
                };
                for path in [
                    "m_onBeginPlug",
                    "m_onEndPlug",
                    "m_onAbortPlug",
                    "m_onFinishedPlug",
                ]
                .into_iter()
                .chain(node.declares_observe_state().then_some("on_change"))
                .chain(node.declares_observe_state().then_some("on_sample"))
                .chain(node.declares_observe_state().then_some("on_unavailable"))
                .chain(stack_outputs.iter().copied())
                {
                    if node
                        .field(path)
                        .is_some_and(|plug| !plug.is_null() && !valid_output_plug(plug))
                    {
                        return Err(invalid(format!(
                            "{state} in graph {} at node {} has an invalid {path} output plug",
                            self.index, node.pos
                        )));
                    }
                }
                node.class = match behavior {
                    // Class checks outside the main dispatch also use the ordinary state.
                    StateBehavior::Plain => "STUStatescriptState",
                    StateBehavior::Observe => {
                        let has_value = node.field("value").is_some_and(|value| !value.is_null());
                        let has_output = node
                            .field("output")
                            .is_some_and(|output| matches!(crate::script_expr::lvalue(output), Ok(Some(_))));
                        if !has_value || !has_output {
                            return Err(invalid(format!(
                                "observe state in graph {} at node {} requires a value expression and writable output",
                                self.index, node.pos
                            )));
                        }
                        "StateObserve"
                    }
                    StateBehavior::Interval => {
                        if node.interval_frames().is_none() {
                            return Err(invalid(format!(
                                "{state} in graph {} at node {} requires a nonzero u32 interval_frames",
                                self.index, node.pos
                            )));
                        }
                        if !node.field("on_interval").is_some_and(valid_output_plug) {
                            return Err(invalid(format!(
                                "{state} in graph {} at node {} requires a valid on_interval output plug",
                                self.index, node.pos
                            )));
                        }
                        "StateInterval"
                    }
                    StateBehavior::ButtonLock => {
                        if node.button_lock().is_none() {
                            return Err(invalid(format!(
                                "{state} in graph {} at node {} requires an integer button in 1..=255 and an optional nonzero u32 duration_frames",
                                self.index, node.pos
                            )));
                        }
                        "StateButtonLock"
                    }
                    StateBehavior::HeldInput => {
                        held_inputs.push(index);
                        "STUStatescriptStateLogicalButton"
                    }
                    StateBehavior::MovementScale => {
                        if node.movement_scale().is_none() {
                            return Err(invalid(format!(
                                "{state} in graph {} at node {} requires a finite factor in 0..=1 and an optional nonzero u32 duration_frames",
                                self.index, node.pos
                            )));
                        }
                        "StateMovementScale"
                    }
                    StateBehavior::StackClaim => {
                        if node.stack_claim().is_none() || node.stack_value().is_none() {
                            return Err(invalid(format!(
                                "{state} in graph {} at node {} requires a valid variable, priority and value, with an optional nonzero u32 duration_frames",
                                self.index, node.pos
                            )));
                        }
                        "StateStackClaim"
                    }
                    StateBehavior::FacingClaim => {
                        if node.field("direction").is_none_or(Value::is_null)
                            || node.facing_claim_priority().is_none()
                        {
                            return Err(invalid(format!(
                                "{state} in graph {} at node {} requires a direction expression and explicit i8 level and boolean above_equals priority",
                                self.index, node.pos
                            )));
                        }
                        "StateFacingClaim"
                    }
                    StateBehavior::TrackEntities => {
                        if node.field("targets").is_none_or(Value::is_null) {
                            return Err(invalid(format!(
                                "{state} in graph {} at node {} requires a targets expression",
                                self.index, node.pos
                            )));
                        }
                        if node.target_child_binding().is_none() {
                            return Err(invalid(format!(
                                "{state} in graph {} at node {} requires a u32 child_graph and nonzero u32 target_variable",
                                self.index, node.pos
                            )));
                        }
                        if node.field("identity").is_some() && !node.tracks_room_actor_identity() {
                            return Err(invalid(format!(
                                "{state} in graph {} at node {} requires identity to be room_actor when specified",
                                self.index, node.pos
                            )));
                        }
                        "StateTrackEntities"
                    }
                }
                .into();
            }
            if let Some(behavior) = node.action_behavior {
                let (action, outputs): (&str, &[&str]) = match behavior {
                    ActionBehavior::Forward => ("forward action", &["m_outPlug"]),
                    ActionBehavior::Branch => ("branch action", &["m_truePlug", "m_falsePlug"]),
                    ActionBehavior::LocalMessage => ("local message action", &["m_outPlug"]),
                    ActionBehavior::RoomMessage => ("room message action", &["m_outPlug"]),
                    ActionBehavior::RoomCue => ("room cue action", &["m_outPlug"]),
                    ActionBehavior::HealthChange => ("health change action", &["m_outPlug"]),
                    ActionBehavior::RadialHealth => ("radial health action", &["m_outPlug"]),
                    ActionBehavior::SweptDisplacement => {
                        ("swept displacement action", &["m_outPlug"])
                    }
                    ActionBehavior::Relocation => ("relocation action", &["m_outPlug"]),
                };
                let state_slot = authored_state_slots.contains_key(&node.pos);
                if !node.server_only
                    || !node.runs_on_server()
                    || node.is_state()
                    || node.state.is_some()
                    || state_slot
                {
                    return Err(invalid(format!(
                        "{action} in graph {} at node {} must be server-only with no state slot",
                        self.index, node.pos
                    )));
                }
                for &path in outputs {
                    if !node.field(path).is_some_and(valid_output_plug) {
                        return Err(invalid(format!(
                            "{action} in graph {} at node {} requires a valid {path} output plug",
                            self.index, node.pos
                        )));
                    }
                }
                // The declaration supplies dispatch. An authored name that
                // matches an entry or another special class cannot activate it.
                node.class = match behavior {
                    ActionBehavior::Forward => "ActionForward".into(),
                    ActionBehavior::Branch => {
                        if node.field("m_condition").is_none_or(Value::is_null) {
                            return Err(invalid(format!(
                                "{action} in graph {} at node {} requires m_condition",
                                self.index, node.pos
                            )));
                        }
                        "ActionBranch".into()
                    }
                    ActionBehavior::LocalMessage => {
                        if !node.valid_local_message() {
                            return Err(invalid(format!(
                                "{action} in graph {} at node {} requires a nonzero message, unique parameter slots and no external target",
                                self.index, node.pos
                            )));
                        }
                        "STUStatescriptActionSendGameMessage".into()
                    }
                    ActionBehavior::RoomMessage => {
                        if !node.valid_room_message() {
                            return Err(invalid(format!(
                                "{action} in graph {} at node {} requires a nonzero message, one explicit m_target and at most {MAX_ROOM_MESSAGE_PARAMETERS} unique parameter slots",
                                self.index, node.pos
                            )));
                        }
                        "ActionRoomMessage".into()
                    }
                    ActionBehavior::RoomCue => {
                        if node.field("audience").is_none_or(Value::is_null) {
                            return Err(invalid(format!(
                                "{action} in graph {} at node {} requires an audience expression",
                                self.index, node.pos
                            )));
                        }
                        if node.room_cue().is_none() {
                            return Err(invalid(format!(
                                "{action} in graph {} at node {} requires nonzero stimulus and line asset GUIDs and an optional actor or mode speaker",
                                self.index, node.pos
                            )));
                        }
                        "ActionRoomCue".into()
                    }
                    ActionBehavior::SweptDisplacement | ActionBehavior::Relocation => {
                        let (operand, class) = if behavior == ActionBehavior::Relocation {
                            ("destination", "ActionRelocation")
                        } else {
                            ("delta", "ActionSweptDisplacement")
                        };
                        if node.field(operand).is_none_or(Value::is_null) {
                            return Err(invalid(format!(
                                "{action} in graph {} at node {} requires {operand}",
                                self.index, node.pos
                            )));
                        }
                        class.into()
                    }
                    ActionBehavior::HealthChange => {
                        for operand in ["target", "delta"] {
                            if node.field(operand).is_none_or(Value::is_null) {
                                return Err(invalid(format!(
                                    "{action} in graph {} at node {} requires a {operand} expression",
                                    self.index, node.pos
                                )));
                            }
                        }
                        "ActionHealthChange".into()
                    }
                    ActionBehavior::RadialHealth => {
                        if node
                            .field("area")
                            .and_then(|area| area.get("$"))
                            .and_then(Value::as_str)
                            != Some("EntitiesInRadius")
                            || node.field("delta").is_none_or(Value::is_null)
                            || node.field("edge_scale").is_some_and(Value::is_null)
                        {
                            return Err(invalid(format!(
                                "{action} in graph {} at node {} requires an EntitiesInRadius area and a delta expression, with an optional edge_scale expression",
                                self.index, node.pos
                            )));
                        }
                        "ActionRadialHealth".into()
                    }
                };
            }
            if node.declares_room_message_entry()
                && (!node.server_only
                    || !node.runs_on_server()
                    || !node.is_message_entry()
                    || node.is_action()
                    || node.is_state()
                    || node.state.is_some()
                    || authored_state_slots.contains_key(&node.pos)
                    || node.game_message_id().is_none_or(|message| message == 0)
                    || !node.field("m_outPlug").is_some_and(valid_output_plug))
            {
                return Err(invalid(format!(
                    "room message entry in graph {} at node {} must be a server-only message entry with a nonzero message and a valid m_outPlug",
                    self.index, node.pos
                )));
            }
            if (node.host_event_kind().is_some() || node.class == "EntryHostEvent")
                && (node.class != "EntryHostEvent"
                    || !node.server_only
                    || !node.runs_on_server()
                    || node.is_action()
                    || node.is_state()
                    || node.state.is_some()
                    || authored_state_slots.contains_key(&node.pos)
                    || node.declares_room_message_entry()
                    || node.fields.get("m_gameMessage").is_some()
                    || !node.field("m_outPlug").is_some_and(valid_output_plug)
                    || !node
                        .host_event_kind()
                        .is_some_and(|kind| node.valid_host_event_parameters(kind)))
            {
                return Err(invalid(format!(
                    "host event entry in graph {} at node {} must be a standalone server-only EntryHostEvent with a valid host event kind, m_outPlug and parameter bindings",
                    self.index, node.pos
                )));
            }
            let position = self
                .by_pos
                .get_mut(usize::from(node.pos))
                .ok_or_else(|| invalid("graph node outside the item table"))?;
            if position.replace(index).is_some() {
                return Err(invalid(format!(
                    "graph {} defines node position {} more than once",
                    self.index, node.pos
                )));
            }
            self.by_rid[usize::from(node.rid)] = Some(index);
            let topic = node.host_event_kind().map(EntryTopic::Host).or_else(|| {
                node.game_message_id()
                    .filter(|_| {
                        node.runs_on_server()
                            && (node.is_message_entry()
                                || (node.is_state() && node.state.is_some()))
                    })
                    .map(EntryTopic::Message)
            });
            if let Some(topic) = topic {
                self.entry_handlers.entry(topic).or_default().push(index);
            }
        }
        if !held_inputs.is_empty() {
            held_inputs.sort_unstable_by_key(|&index| self.nodes[index].state);
            let mut registered: BTreeSet<_> = self.logical_button_slots().collect();
            for index in held_inputs {
                let raw = self.lower_held_input(index, &authored_state_slots)?;
                if registered.insert(raw) {
                    self.authored_logical_button_slots.push(raw);
                }
            }
        }
        self.owner = WireSlots::build(&self.states, self, false);
        self.remote = WireSlots::build(&self.remote_nodes, self, true);
        self.presence = self
            .sync_vars
            .iter()
            .enumerate()
            .filter_map(|(index, var)| var.has_presence_bit().then_some(index))
            .collect();
        Ok(())
    }

    fn lower_held_input(
        &mut self,
        index: usize,
        state_occurrences: &BTreeMap<u16, usize>,
    ) -> io::Result<u16> {
        let node = &self.nodes[index];
        let context = format!(
            "held input state in graph {} at node {}",
            self.index, node.pos
        );
        let raw = node
            .state
            .ok_or_else(|| invalid(format!("{context} has no state slot")))?;
        let button = node
            .field("button")
            .and_then(Value::as_u64)
            .and_then(|value| u8::try_from(value).ok())
            .filter(|&button| button != 0)
            .ok_or_else(|| invalid(format!("{context} requires an integer button in 1..=255")))?;
        let allow_dead = match node.field("allow_dead") {
            None => false,
            Some(value) => value
                .as_bool()
                .ok_or_else(|| invalid(format!("{context} requires boolean allow_dead")))?,
        };
        for field in [
            "m_logicalButton",
            "m_80AF45FB",
            "m_1C9EF058",
            "m_onGoingDownPlug",
            "m_onComingUpPlug",
            "m_5AE05408",
            "m_53C4B6A6",
            "m_246438AD",
        ] {
            if node.field(field).is_some() {
                return Err(invalid(format!(
                    "{context} conflicts with generated field {field}"
                )));
            }
        }
        let mut owned = BTreeSet::new();
        let held =
            self.held_input_stage(node, "held_states", true, &mut owned, state_occurrences)?;
        let idle =
            self.held_input_stage(node, "idle_states", false, &mut owned, state_occurrences)?;
        let empty = serde_json::json!({"$":"Plug","links":[]});
        let hook = |name| match node.field(name) {
            Some(plug) if valid_output_plug(plug) => Ok(plug.clone()),
            Some(_) => Err(invalid(format!(
                "{context} has an invalid {name} output plug"
            ))),
            None => Ok(empty.clone()),
        };
        let on_press = hook("on_press")?;
        let on_release = hook("on_release")?;
        let fields = self.nodes[index]
            .fields
            .as_object_mut()
            .ok_or_else(|| invalid(format!("{context} requires object fields")))?;
        fields.insert(
            "m_logicalButton".into(),
            serde_json::json!({
            "$":"STUConfigVarLogicalButton","m_logicalButton":button}),
        );
        fields.insert("m_80AF45FB".into(), held);
        fields.insert("m_1C9EF058".into(), idle);
        fields.insert("m_onGoingDownPlug".into(), on_press);
        fields.insert("m_onComingUpPlug".into(), on_release);
        fields.insert("m_5AE05408".into(), Value::Bool(allow_dead));
        Ok(raw)
    }

    fn held_input_stage(
        &self,
        node: &Node,
        name: &str,
        required: bool,
        owned: &mut BTreeSet<u16>,
        state_occurrences: &BTreeMap<u16, usize>,
    ) -> io::Result<Value> {
        let context = format!(
            "held input state in graph {} at node {}",
            self.index, node.pos
        );
        let slots = match node.field(name) {
            Some(Value::Array(slots)) if !required || !slots.is_empty() => slots.as_slice(),
            None if !required => &[],
            _ => {
                return Err(invalid(format!(
                    "{context} requires {}{name} state slots",
                    if required { "nonempty " } else { "array " }
                )));
            }
        };
        let mut links = Vec::with_capacity(slots.len());
        let mut states = Vec::with_capacity(slots.len());
        for slot in slots {
            let raw = slot
                .as_u64()
                .and_then(|value| u16::try_from(value).ok())
                .ok_or_else(|| invalid(format!("{context} has an invalid {name} state slot")))?;
            let target = self
                .state(usize::from(raw))
                .filter(|target| {
                    target.state == Some(raw)
                        && target.is_state()
                        && !target.is_action()
                        && target.runs_on_server()
                        && state_occurrences.get(&target.pos) == Some(&1)
                })
                .ok_or_else(|| {
                    invalid(format!(
                        "{context} {name} slot {raw} must identify one runnable state exactly once"
                    ))
                })?;
            if Some(raw) == node.state || !owned.insert(raw) {
                return Err(invalid(format!(
                    "{context} {name} slot {raw} is self-owned or already owned by another stage"
                )));
            }
            links.push(serde_json::json!([target.pos, "m_beginPlug"]));
            states.push(raw);
        }
        Ok(serde_json::json!({"$":"Plug","links":links,"m_FF3DAF1E":states}))
    }

    /// Preserve legacy dispatch order and append automatically registered authored inputs.
    pub(crate) fn logical_button_slots(&self) -> impl Iterator<Item = u16> + '_ {
        self.fields
            .get("m_680A2CB2")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|value| u16::try_from(value.as_u64()?).ok())
            .chain(self.authored_logical_button_slots.iter().copied())
    }

    pub(crate) fn entry_handlers(&self, topic: EntryTopic) -> impl Iterator<Item = &Node> {
        self.entry_handlers
            .get(&topic)
            .into_iter()
            .flatten()
            .map(|&index| &self.nodes[index])
    }

    pub fn node(&self, pos: u16) -> Option<&Node> {
        self.nodes.get((*self.by_pos.get(usize::from(pos))?)?)
    }

    pub fn by_rid(&self, rid: u16) -> Option<&Node> {
        self.nodes.get((*self.by_rid.get(usize::from(rid))?)?)
    }

    /// The subgraph box declared at this `m_items` position.
    pub fn container(&self, pos: u16) -> Option<&Container> {
        self.containers.get(&pos)
    }

    pub fn state(&self, index: usize) -> Option<&Node> {
        self.node((*self.states.get(index)?)?)
    }

    /// Whether this graph contains a supported server-side weapon input state.
    pub fn drives_ai_weapon_input(&self) -> bool {
        self.states
            .iter()
            .flatten()
            .filter_map(|&position| self.node(position))
            .any(Node::is_ai_weapon_fire)
    }

    pub fn remote_node(&self, index: usize) -> Option<&Node> {
        self.node((*self.remote_nodes.get(index)?)?)
    }

    pub fn node_ref(&self, value: &Value) -> Option<&Node> {
        self.node(u16::try_from(value.get("node")?.as_u64()?).ok()?)
    }

    pub fn owner_positions(&self) -> &[u16] {
        &self.owner.positions
    }

    /// Authored instance variables excluded from observer projection.
    pub fn owner_only_instance_vars(&self) -> &[u32] {
        &self.owner_only_instance_vars
    }

    /// Variables kept on the server by the authored graph.
    pub fn server_only_variables(&self) -> impl Iterator<Item = u32> + '_ {
        self.fields
            .get("m_9CEC6985")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(asset_guid)
            .map(|guid| u32::from(guid as u16))
    }

    pub fn remote_positions(&self) -> &[u16] {
        &self.remote.positions
    }

    pub fn owner_slot(&self, index: usize) -> Option<usize> {
        *self.owner.by_list_index.get(index)?
    }

    pub fn remote_slot(&self, index: usize) -> Option<usize> {
        *self.remote.by_list_index.get(index)?
    }

    pub fn presence_vars(&self) -> impl Iterator<Item = (usize, SyncVar)> + '_ {
        self.presence
            .iter()
            .map(|&index| (index, self.sync_vars[index]))
    }

    pub fn presence_bit(&self, var: u32) -> Option<usize> {
        self.presence_vars()
            .position(|(_, entry)| entry.0 == Some(var))
    }

    /// Unresolved plug links and broken state-group item references.
    /// Unresolved null links and links to declared containers are valid and
    /// do not appear in this report; a `{"item":N}` reference with no declared
    /// container at that item position is a broken bundle (the reference
    /// extractor emits the form only for entries it recorded as containers).
    fn dangling_links(&self) -> impl Iterator<Item = DanglingLink> + '_ {
        let plug_links = self.nodes.iter().flat_map(move |node| {
            node.plugs().into_iter().flat_map(move |(path, plug)| {
                raw_plug_links(plug)
                    .enumerate()
                    .filter_map(move |(link_index, link)| {
                        let (target, _) = decode_link(link)?;
                        let target = target?;
                        if self.node(target).is_some() || self.containers.contains_key(&target) {
                            return None;
                        }
                        Some(DanglingLink {
                            graph: self.index,
                            source: node.pos,
                            plug: path.clone(),
                            link_index,
                            target,
                        })
                    })
            })
        });
        let item_refs = self.nodes.iter().flat_map(move |node| {
            let mut found = Vec::new();
            collect_item_refs(&node.fields, "", &mut found);
            found.into_iter().filter_map(move |(path, target)| {
                if self.containers.contains_key(&target) {
                    return None;
                }
                Some(DanglingLink {
                    graph: self.index,
                    source: node.pos,
                    plug: path,
                    link_index: 0,
                    target,
                })
            })
        });
        plug_links.chain(item_refs)
    }

    pub fn graph_refs(&self) -> BTreeSet<u64> {
        let mut found = BTreeSet::new();
        collect_graphs(&self.fields, &mut found);
        for node in &self.nodes {
            collect_graphs(&node.fields, &mut found);
        }
        found
    }
}

#[cfg(test)]
mod tests;
