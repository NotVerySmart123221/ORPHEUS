//! Project an initialized statescript body into the client baseline stream.
//!
//! The owner receives an H0 tree with all networked states off. An observer
//! receives the same tree and the initialized remote-synced states.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    sync::Arc,
};

use crate::bits::{BitError, BitWriter};
use crate::script_codecs::{Codec, CodecTable, PayloadError, PayloadMode, StatePayload};
use crate::script_expr::{Scope, Variable};
use crate::script_graph::{Graph, GraphStore};
pub use crate::script_init::FrameCallout;
use crate::script_init::{ChasePayload, FrameAction, ShotEvent, Snapshot, StackBinding, StateKind};
use crate::script_stream::StreamError;
use crate::script_wire::{self, Bindings, Value, ValueEncoding, Variables, WireError};

pub(super) const OWNER_HEALTH: u32 = 253;
pub const COUNTDOWN_VAR: u32 = 1303;
// Hero readiness, battle countdown, and overtime all write entity clock 1303.
pub const COUNTDOWN_STATES: [u16; 4] = [52, 53, 37, 60];

#[derive(Clone, Debug, PartialEq)]
pub struct CountdownFrame {
    pub value: Value,
    pub states: [Option<ChasePayload>; 4],
}

mod arming;
mod encode;
pub(crate) use arming::ArmingEffects;
pub(crate) use arming::{inactive_gate, initial_operand, runs_at_creation};
#[cfg(test)]
pub(crate) mod identity_test_reader;
mod projection;
#[cfg(test)]
mod tests;

pub(crate) use encode::{
    binding_delta, encounter_countdown_delta, encounter_message_delta, encounter_states_delta,
    mode_action_delta,
};
#[cfg(test)]
pub(crate) use projection::uncertain_polled_switch;
#[cfg(any(test, feature = "test-support"))]
pub const FIXTURE_CODECS: &str = r#"{"classes":{
    "12340001":{"name":"STUStatescriptState","codec":"none","stec":false,"status":"VERIFIED","layout":[]},
    "12340002":{"name":"STUStatescriptStateBooleanSwitch","codec":"switch","stec":false,"status":"VERIFIED",
        "layout":[{"op":"bits","f":"current","n":1}]},
    "B591EBFE":{"name":"STU_B591EBFE","codec":"two_bits","stec":false,"status":"VERIFIED",
        "layout":[{"op":"bits","f":"a","n":1},{"op":"if","c":"!a",
                   "then":[{"op":"bits","f":"b","n":1}],"else":[]}]},
    "12340003":{"name":"STU_37D754C8","codec":"subscript","stec":false,"status":"VERIFIED",
        "layout":[{"op":"if","c":"H","then":[{"op":"w_u16","f":"child"},{"op":"bits","f":"flag","n":1}],"else":[]}]},
    "12340004":{"name":"STUStatescriptStateGameMessageEntry","codec":"message","stec":false,"status":"VERIFIED",
        "layout":[{"op":"if","c":"H","then":[{"op":"bits","f":"has_sender","n":1},
                  {"op":"if","c":"has_sender","then":[{"op":"bits","f":"sender_kind","n":1},{"op":"var_b","f":"sender"}],"else":[]}],"else":[]},
                  {"op":"bits","f":"stacked","n":1}]},
    "12340005":{"name":"STUStatescriptStateWait","codec":"none","stec":false,"status":"VERIFIED","layout":[]},
    "594C2D80":{"name":"STUStatescriptStateStack","codec":"stack","stec":false,"status":"VERIFIED",
        "layout":[{"op":"if","c":"H","then":[{"op":"bits","f":"top","n":1},
                  {"op":"bits","f":"under","n":1}],"else":[]}]},
    "B480A974":{"name":"STUStatescriptStateLogicalButton","codec":"button","stec":true,"status":"VERIFIED",
        "layout":[{"op":"if","c":"H","then":[{"op":"bits","f":"counter","n":4}],"else":[]}]},
    "C38B92B4":{"name":"STUStatescriptStateAbility","codec":"ability","stec":false,"status":"VERIFIED",
        "layout":[{"op":"bits","f":"flags","n":8},{"op":"link","f":"link"},
                  {"op":"bits","f":"has_cur","n":1},{"op":"if","c":"has_cur",
                   "then":[{"op":"f32","f":"cur"},{"op":"bits","f":"has_rate","n":1},
                           {"op":"if","c":"has_rate","then":[{"op":"f32","f":"rate"}],"else":[]},
                           {"op":"var_b","f":"t"}],"else":[]}]},
    "2F4E2E3F":{"name":"STU_2F4E2E3F","codec":"none","stec":false,"status":"VERIFIED","layout":[]},
    "6AE5D1A1":{"name":"STUStatescriptStateChaseVar","codec":"chase","stec":false,"status":"VERIFIED",
        "layout":[{"op":"bits","f":"vector","n":1},{"op":"bits","f":"has_remaining","n":1},
                  {"op":"bits","f":"reached","n":1},{"op":"f32","f":"x"},
                  {"op":"if","c":"vector","then":[{"op":"f32","f":"y"},{"op":"f32","f":"z"}],"else":[]},
                  {"op":"if","c":"has_remaining","then":[{"op":"bits","f":"big","n":1},
                   {"op":"if","c":"big","then":[{"op":"bits","f":"remaining","n":32}],
                    "else":[{"op":"bits","f":"remaining","n":16}]}],"else":[]},
                  {"op":"bits","f":"has_last","n":1},{"op":"if","c":"has_last",
                   "then":[{"op":"var_b","f":"t"}],"else":[]}]},
    "EED6D952":{"name":"STUStatescriptStateWeaponVolley","codec":"volley","stec":true,"status":"VERIFIED",
        "layout":[{"op":"if","c":"H","then":[{"op":"signed_var","f":"t1"},
                  {"op":"bits","f":"has_offset","n":1},{"op":"if","c":"has_offset",
                   "then":[{"op":"signed_var","f":"offset"},{"op":"w_u16","f":"subindex"}],"else":[]}],
                   "else":[]},
                  {"op":"bits","f":"has_volleys","n":1},{"op":"if","c":"has_volleys",
                   "then":[{"op":"w_u16","f":"volleys"}],"else":[]},{"op":"bits","f":"counter","n":6}]},
    "D74D4F47":{"name":"STU_D74D4F47","codec":"frames","stec":false,"status":"VERIFIED",
        "layout":[{"op":"bits","f":"target","n":32}]},
    "96F1DBCF":{"name":"STU_96F1DBCF","codec":"flags13","stec":false,"status":"VERIFIED",
        "layout":[{"op":"bits","f":"low","n":6},{"op":"bits","f":"more","n":1},
                  {"op":"if","c":"more","then":[{"op":"bits","f":"high","n":7}],"else":[]}]},
    "77E13026":{"name":"STU_77E13026","codec":"hits","stec":false,"status":"VERIFIED",
        "layout":[{"op":"w_u16","f":"n"},{"op":"repeat","count":"n","f":"hits","body":[]},
                  {"op":"bits","n":1,"f":"flag"}]},
    "41E3C7A7":{"name":"STUStatescriptStateTrackTargets","codec":"targets","stec":false,"status":"VERIFIED",
        "layout":[{"op":"bits","n":1,"f":"has_list"},{"op":"if","c":"has_list",
                   "then":[{"op":"w_u16","f":"n"},{"op":"repeat","count":"n","f":"targets","body":[]}],
                   "else":[]}]},
    "9028E035":{"name":"STU_9028E035","codec":"link","stec":false,"status":"VERIFIED",
        "layout":[{"op":"link","f":"link"}]}
}}"#;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum View {
    Owner,
    Observer,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedSnapshot {
    pub(super) entity: u32,
    pub(super) view: View,
    pub(super) entity_exclusions: BTreeSet<u32>,
    pub(super) variables: ProjectedVariables,
    pub(super) instances: BTreeMap<u16, Arc<ProjectedInstance>>,
    pub(super) callout: u32,
    pub(super) callouts: Vec<FrameAction>,
    pub(super) emit_events: bool,
}

fn map_entity_value(value: &mut Value, resolve: &impl Fn(u32) -> Option<u32>) {
    match value {
        Value::Entity(id) => {
            if let Some(alias) = resolve(*id) {
                *id = alias;
            }
        }
        Value::Array(items) => {
            for item in items {
                map_entity_value(item, resolve);
            }
        }
        Value::Map(items) => {
            for (key, item) in items {
                map_entity_value(key, resolve);
                map_entity_value(item, resolve);
            }
        }
        Value::IdentifierMap(map) => {
            for item in map.values_mut() {
                map_entity_value(item, resolve);
            }
        }
        _ => {}
    }
}

impl FrozenVolley {
    /// Compare a captured launch against the peer's projected inputs without
    /// changing the authoritative memento used by other peers or later retries.
    pub(crate) fn map_entity_references(&mut self, resolve: impl Fn(u32) -> Option<u32>) {
        fn state(state: &mut ProjectedState, resolve: &impl Fn(u32) -> Option<u32>) {
            for value in state.payload.values_mut() {
                map_entity_value(value, resolve);
            }
        }
        state(&mut self.state, &resolve);
        for (_, extra) in &mut self.extra_states {
            state(extra, &resolve);
        }
        for (_, value) in &mut self.presentation {
            map_entity_value(value, &resolve);
        }
    }

    pub(crate) fn presentation_keys(&self) -> impl Iterator<Item = (u16, u32)> + '_ {
        self.presentation.iter().map(|(variable, _)| {
            let owner = match variable.scope {
                Scope::Entity => 0,
                Scope::Instance => self.event.instance,
            };
            (owner, variable.id)
        })
    }
}

impl ProjectedSnapshot {
    /// Rewrite only typed entity references for this peer. Authoritative VM
    /// identities and non-entity values are not changed.
    pub(crate) fn map_entity_references(&mut self, resolve: impl Fn(u32) -> Option<u32>) {
        for value in self.variables.values.values_mut() {
            map_entity_value(value, &resolve);
        }
        for instance in self.instances.values_mut() {
            let instance = Arc::make_mut(instance);
            for value in instance.variables.values.values_mut() {
                map_entity_value(value, &resolve);
            }
            for state in instance.states.values_mut() {
                for value in state.payload.values_mut() {
                    map_entity_value(value, &resolve);
                }
            }
        }
        for action in &mut self.callouts {
            for value in action.values.values_mut() {
                map_entity_value(value, &resolve);
            }
        }
    }

    /// Bind the projectile's own script to the same native entity its peer sees.
    pub(crate) fn rebind_entity(&mut self, entity: u32) {
        let from = self.entity;
        self.entity = entity;
        self.map_entity_references(|id| (id == from).then_some(entity));
    }
    pub(crate) fn scene(entity: u32, values: Variables) -> Self {
        Self {
            entity,
            view: View::Observer,
            entity_exclusions: BTreeSet::new(),
            variables: ProjectedVariables {
                values,
                ..Default::default()
            },
            instances: BTreeMap::new(),
            callout: 0,
            callouts: Vec::new(),
            emit_events: false,
        }
    }

    pub(crate) fn mount(
        &mut self,
        id: u16,
        graph: &Graph,
        parent: Option<(u16, u16)>,
        values: Variables,
        states: impl IntoIterator<Item = (u16, StatePayload)>,
    ) -> Result<(), SnapshotError> {
        let states = states
            .into_iter()
            .map(|(state, payload)| {
                let site = StateSite {
                    instance: id,
                    graph: graph.index,
                    state,
                };
                graph
                    .state(usize::from(state))
                    .filter(|node| graph.remote_positions().contains(&node.pos))
                    .ok_or(SnapshotError::MissingState(site))?;
                Ok((
                    state,
                    ProjectedState {
                        active: true,
                        payload,
                        link: None,
                        volley: None,
                    },
                ))
            })
            .collect::<Result<_, SnapshotError>>()?;
        self.instances.insert(
            id,
            Arc::new(ProjectedInstance {
                graph: graph.index,
                start_ms: 0,
                parent,
                variables: ProjectedVariables {
                    values,
                    ..Default::default()
                },
                states,
                events: Vec::new(),
                revision: 0,
                variables_revision: 0,
                time_dependent: true,
            }),
        );
        Ok(())
    }

    pub(crate) fn mark_state_inactive(&mut self, instance: u16, state: u16) {
        if let Some(inst) = self.instances.get_mut(&instance) {
            let inst = Arc::make_mut(inst);
            if let Some(state) = inst.states.get_mut(&state) {
                state.active = false;
                inst.revision = 0;
            }
        }
    }

    const PRACTICE_NAMEPLATE: u32 = 0x0d24;

    pub fn entity(&self) -> u32 {
        self.entity
    }

    pub fn view(&self) -> View {
        self.view
    }

    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    pub(crate) fn has_instance(&self, instance: u16) -> bool {
        self.instances.contains_key(&instance)
    }

    pub(crate) fn state_payload(&self, instance: u16, state: u16) -> Option<&StatePayload> {
        Some(&self.instances.get(&instance)?.states.get(&state)?.payload)
    }

    pub fn acknowledged_callout(&self) -> u32 {
        self.callout
    }

    pub fn with_callout(mut self, callout: FrameCallout) -> Self {
        self.callouts.push(FrameAction {
            callout,
            values: BTreeMap::new(),
        });
        self
    }

    /// Omit per-instance event queues when matching action-only owner deltas.
    pub fn without_events(mut self) -> Self {
        self.emit_events = false;
        self
    }

    pub(crate) fn has_graph(&self, graph: u32) -> bool {
        self.instances
            .values()
            .any(|instance| instance.graph == graph)
    }

    pub(crate) fn has_practice_nameplate(&self) -> bool {
        self.has_graph(Self::PRACTICE_NAMEPLATE)
    }

    /// Introduce a Practice Range nameplate after the viewer has acknowledged
    /// both the mode HUD and its body-script parent. The introducing delta
    /// changes only the deferred subtree.
    pub(crate) fn stage_practice_nameplates(&mut self, base: Option<&Self>, can_introduce: bool) {
        let mut unseen: BTreeSet<_> = self
            .instances
            .iter()
            .filter_map(|(&id, instance)| {
                (instance.graph == Self::PRACTICE_NAMEPLATE
                    && base.is_none_or(|base| !base.instances.contains_key(&id)))
                .then_some(id)
            })
            .collect();
        if unseen.is_empty() {
            return;
        }
        if let Some(base) = base.filter(|_| can_introduce) {
            let mut ready: BTreeSet<_> = unseen
                .iter()
                .copied()
                .filter(|id| {
                    let Some((parent, _)) = self.instances[id].parent else {
                        return false;
                    };
                    base.instances
                        .get(&parent)
                        .zip(self.instances.get(&parent))
                        .is_some_and(|(previous, current)| {
                            previous.graph == current.graph && previous.parent == current.parent
                        })
                })
                .collect();
            if !ready.is_empty() {
                self.extend_descendants(&mut ready);
                let mut introduction = base.clone();
                for id in ready {
                    if let Some(instance) = self.instances.remove(&id) {
                        introduction.instances.insert(id, instance);
                    }
                }
                introduction.callouts.clear();
                *self = introduction;
                return;
            }
        }
        self.extend_descendants(&mut unseen);
        self.instances.retain(|id, _| !unseen.contains(id));
        for instance in self.instances.values_mut() {
            if instance.states.values().any(|state| {
                state
                    .link
                    .is_some_and(|link| unseen.contains(&link.instance))
            }) {
                let inst = Arc::make_mut(instance);
                inst.revision = 0;
                for state in inst.states.values_mut() {
                    if state
                        .link
                        .is_some_and(|link| unseen.contains(&link.instance))
                    {
                        state.link = None;
                    }
                }
            }
        }
        self.callouts
            .retain(|action| !unseen.contains(&action.callout.instance));
    }

    fn extend_descendants(&self, selected: &mut BTreeSet<u16>) {
        loop {
            let mut changed = false;
            for (&id, instance) in &self.instances {
                if instance
                    .parent
                    .is_some_and(|(parent, _)| selected.contains(&parent))
                {
                    changed |= selected.insert(id);
                }
            }
            if !changed {
                break;
            }
        }
    }

    pub(crate) fn active_spray(&self, instance: u16, state: u16) -> Option<(u64, u64)> {
        let owner = self.instances.get(&instance)?;
        let state = owner.states.get(&state)?;
        match state.payload.get("unlock") {
            Some(Value::Asset(unlock)) if state.active => Some((owner.start_ms, *unlock)),
            _ => None,
        }
    }

    /// The activation counter and absolute start in milliseconds from this frame.
    pub fn volley_identity(&self, instance: u16, state: u16) -> Option<(u16, u64)> {
        self.instances
            .get(&instance)?
            .states
            .get(&state)?
            .volley
            .map(|volley| volley.identity)
    }

    #[cfg(test)]
    pub(crate) fn freeze_volley(
        &self,
        event: ShotEvent,
        presentation: Vec<(Variable, Value)>,
    ) -> Option<FrozenVolley> {
        self.freeze_volley_with_states(event, presentation, &[])
    }

    pub(crate) fn freeze_volley_with_states(
        &self,
        event: ShotEvent,
        presentation: Vec<(Variable, Value)>,
        presentation_states: &[u16],
    ) -> Option<FrozenVolley> {
        let instance = self.instances.get(&event.instance)?;
        let state = instance.states.get(&event.raw_state)?;
        let identity = state.volley?.identity;
        if self.entity != event.entity
            || self.view != View::Observer
            || instance.graph != event.graph
            || identity != (event.activation, event.activation_ms)
        {
            return None;
        }
        let Value::Integer(count) = state.payload.get("volleys")? else {
            return None;
        };
        let mut extra_states = Vec::new();
        for &raw in presentation_states {
            if raw == event.raw_state {
                continue;
            }
            if !extra_states.iter().any(|(existing, _)| *existing == raw) {
                extra_states.push((
                    raw,
                    ProjectedState {
                        active: true,
                        payload: StatePayload::new(),
                        link: None,
                        volley: None,
                    },
                ));
            }
        }
        Some(FrozenVolley {
            event,
            parent: instance.parent,
            state: state.clone(),
            count: u16::try_from(*count).ok()?,
            presentation: presentation
                .into_iter()
                .filter(|(variable, value)| {
                    !matches!(value, Value::Null | Value::Map(_) | Value::IdentifierMap(_))
                        && !(variable.scope == Scope::Entity
                            && self.entity_exclusions.contains(&variable.id))
                })
                .collect(),
            extra_states,
        })
    }

    pub(crate) fn retain_volley(&mut self, volley: &FrozenVolley) -> bool {
        if self.entity != volley.event.entity {
            return false;
        }
        if let Some(instance) = self
            .instances
            .get_mut(&volley.event.instance)
            .filter(|instance| {
                instance.graph == volley.event.graph && instance.parent == volley.parent
            })
        {
            let instance = Arc::make_mut(instance);
            instance.revision = 0;
            instance
                .states
                .insert(volley.event.raw_state, volley.state.clone());
            for (raw, extra) in &volley.extra_states {
                instance.states.insert(*raw, extra.clone());
            }
            for (variable, value) in &volley.presentation {
                let variables = match variable.scope {
                    Scope::Entity => &mut self.variables,
                    Scope::Instance => &mut instance.variables,
                };
                variables.seed_value(variable.id, value.clone());
            }
            true
        } else {
            false
        }
    }

    pub(crate) fn has_volley(&self, volley: &FrozenVolley) -> bool {
        let event = volley.event;
        self.entity == event.entity
            && self
                .instances
                .get(&event.instance)
                .filter(|instance| {
                    instance.graph == event.graph && instance.parent == volley.parent
                })
                .is_some_and(|instance| {
                    let state_matches = if self.view == View::Owner {
                        instance.states.get(&event.raw_state).is_some_and(|s| {
                            s.active == volley.state.active
                                && s.volley.map(|v| v.identity)
                                    == volley.state.volley.map(|v| v.identity)
                                && s.payload.get("volleys") == volley.state.payload.get("volleys")
                        })
                    } else {
                        instance.states.get(&event.raw_state) == Some(&volley.state)
                    };
                    state_matches
                        && volley
                            .extra_states
                            .iter()
                            .all(|(raw, extra)| instance.states.get(raw) == Some(extra))
                        && volley.presentation.iter().all(|(variable, value)| {
                            let variables = match variable.scope {
                                Scope::Entity => &self.variables,
                                Scope::Instance => &instance.variables,
                            };
                            variables.values.get(&variable.id) == Some(value)
                                && !variables.bindings.contains_key(&variable.id)
                        })
                })
    }

    #[cfg(feature = "inspector")]
    pub(crate) fn trace_owner_volley_delta(
        &self,
        chunk: u32,
        frame: u32,
        changes: &BTreeSet<crate::script_stream::ChangeKey>,
        detailed: bool,
        playtest: bool,
    ) {
        use crate::script_expr::Scope;
        use crate::script_stream::ChangeKey;

        for (&id, instance) in &self.instances {
            for (&raw, state) in &instance.states {
                let Some(volley) = state.volley else {
                    continue;
                };
                let sent_state = changes.contains(&ChangeKey::State(id, raw));
                let written_ammo = volley.ammo.and_then(|(variable, _)| {
                    let (owner, variables) = match variable.scope {
                        Scope::Entity => (0, &self.variables.values),
                        Scope::Instance => (id, &instance.variables.values),
                    };
                    if !changes.contains(&ChangeKey::Variable(owner, variable.id)) {
                        return None;
                    }
                    match variables.get(&variable.id) {
                        Some(Value::Integer(ammo)) => Some(*ammo),
                        _ => None,
                    }
                });
                if detailed && (sent_state || written_ammo.is_some()) {
                    let (counter, start_ms) = volley.identity;
                    let introduced = changes.contains(&ChangeKey::VolleyIntroduction(id, raw));
                    crate::owner_trace::record(format_args!(
                        "owner-volley delta body={:08x} chunk={chunk} frame={frame} instance={id} state={raw} sent_state={sent_state} active={} counter={counter} start_ms={start_ms} introduced={introduced} written_ammo={written_ammo:?}",
                        self.entity, state.active
                    ));
                }
                if let Some(ammo) = written_ammo.filter(|_| playtest) {
                    let (counter, start_ms) = volley.identity;
                    crate::owner_trace::playtest(format_args!(
                        "owner-ammo body={:08x} chunk={chunk} frame={frame} instance={id} state={raw} active={} counter={counter} start_ms={start_ms} sent_ammo={ammo}",
                        self.entity, state.active,
                    ));
                }
            }
        }
    }

    pub(crate) fn entity_variables(&self) -> &Variables {
        &self.variables.values
    }

    pub(crate) fn instance_variables(&self, instance: u16) -> Option<&Variables> {
        Some(&self.instances.get(&instance)?.variables.values)
    }

    /// The raw indices of the states this frame lists for the instance.
    #[cfg(test)]
    pub(crate) fn instance_states(&self, instance: u16) -> Option<BTreeSet<u16>> {
        Some(
            self.instances
                .get(&instance)?
                .states
                .keys()
                .copied()
                .collect(),
        )
    }
}

#[derive(Clone, Debug)]
pub struct FrozenVolley {
    pub(crate) event: ShotEvent,
    pub(crate) count: u16,
    parent: Option<(u16, u16)>,
    state: ProjectedState,
    presentation: Vec<(Variable, Value)>,
    extra_states: Vec<(u16, ProjectedState)>,
}

#[derive(Clone, Debug)]
pub(super) struct ProjectedInstance {
    pub(super) graph: u32,
    pub(super) start_ms: u64,
    pub(super) parent: Option<(u16, u16)>,
    pub(super) variables: ProjectedVariables,
    pub(super) states: BTreeMap<u16, ProjectedState>,
    pub(super) events: Vec<ProjectedEvent>,
    /// Revision metadata used for O(1) `Arc<ProjectedInstance>` reuse in `project_next`.
    pub(super) revision: u64,
    pub(super) variables_revision: u64,
    pub(super) time_dependent: bool,
}

impl PartialEq for ProjectedInstance {
    fn eq(&self, other: &Self) -> bool {
        self.graph == other.graph
            && self.start_ms == other.start_ms
            && self.parent == other.parent
            && self.variables == other.variables
            && self.states == other.states
            && self.events == other.events
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ProjectedState {
    pub(super) active: bool,
    pub(super) payload: StatePayload,
    pub(super) link: Option<ProjectedStateLink>,
    pub(super) volley: Option<VolleyActivation>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ProjectedStateLink {
    pub(super) instance: u16,
    pub(super) index: u16,
    pub(super) width: u8,
}

impl ProjectedState {
    pub(super) fn encode_payload(
        &self,
        codec: &Codec,
        mode: PayloadMode,
    ) -> Result<BitWriter, PayloadError> {
        let Some(link) = self.link else {
            return codec.payload(&self.payload, mode);
        };
        codec.payload_with_link(&self.payload, mode, |out, _| {
            out.bit(true);
            out.w_u16(link.instance);
            out.bits(u64::from(link.index), usize::from(link.width))?;
            Ok(())
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct VolleyActivation {
    pub(super) identity: (u16, u64), // activation counter and start time
    pub(super) ammo: Option<(Variable, i64)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ProjectedVariables {
    pub(super) values: Variables,
    pub(super) bindings: Bindings,
}

impl ProjectedVariables {
    pub(super) fn write(&self, out: &mut BitWriter, owner: u16) -> Result<(), WireError> {
        script_wire::bound_variable_list(
            out,
            &self.values,
            ValueEncoding::Compact,
            owner,
            &self.bindings,
        )
    }

    pub(super) fn seed_value(&mut self, variable: u32, value: Value) {
        self.values.insert(variable, value);
        self.bindings.remove(&variable);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ProjectedEvent {
    pub(super) due_ms: u64,
    pub(super) raw_state: u16,
    pub(super) finish: bool,
    pub(super) parameter: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StateSite {
    pub instance: u16,
    pub graph: u32,
    pub state: u16,
}

#[derive(Debug)]
pub enum SnapshotError {
    Incomplete {
        entity: u32,
        diagnostics: Vec<crate::script_init::Diagnostic>,
    },
    MissingBoundValue {
        owner: u16,
        variable: u32,
    },
    UnsupportedMap {
        owner: u16,
        variable: u32,
    },
    InvalidBinding {
        owner: u16,
        variable: u32,
        binding: StackBinding,
    },
    MissingGraph {
        instance: u16,
        graph: u32,
    },
    MissingState(StateSite),
    MissingStateIndex {
        instance: u16,
        graph: u32,
        node: u16,
    },
    UnsupportedState {
        site: StateSite,
        class: String,
        /// Boxed: the payload variants of `StateKind` include the full
        /// static-trace record; the error must stay below Clippy's
        /// large-`Err` threshold that every projection result carries.
        kind: Box<StateKind>,
    },
    UnsupportedTimer {
        site: StateSite,
        class: String,
    },
    Payload {
        site: StateSite,
        source: PayloadError,
    },
    DifferentStream,
    ReboundInstance(u16),
    FrameTime,
    Wire(WireError),
    Stream(StreamError),
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Incomplete {
                entity,
                diagnostics,
            } => {
                write!(
                    f,
                    "body {entity:08X} has {} initialization diagnostics: ",
                    diagnostics.len()
                )?;
                for (index, diagnostic) in diagnostics.iter().enumerate() {
                    if index != 0 {
                        f.write_str(", ")?;
                    }
                    let site = diagnostic.site;
                    match site.node {
                        Some(node) => {
                            write!(f, "{:04X}:{node}:{:?}", site.graph, diagnostic.issue)?
                        }
                        None => write!(f, "{:04X}:-:{:?}", site.graph, diagnostic.issue)?,
                    }
                }
                Ok(())
            }
            Self::MissingBoundValue { owner, variable } => {
                write!(
                    f,
                    "missing resolved value for bound variable {owner}:{variable}"
                )
            }
            Self::UnsupportedMap { owner, variable } => {
                write!(
                    f,
                    "variable {owner}:{variable} holds a map without a verified wire form"
                )
            }
            Self::InvalidBinding {
                owner,
                variable,
                binding,
            } => {
                write!(
                    f,
                    "invalid stack binding {binding:?} for variable {owner}:{variable}"
                )
            }
            Self::MissingGraph { instance, graph } => {
                write!(f, "instance {instance} has no graph {graph:04X}")
            }
            Self::MissingState(site) => write!(f, "missing statescript state {site:?}"),
            Self::MissingStateIndex {
                instance,
                graph,
                node,
            } => {
                write!(
                    f,
                    "instance {instance} graph {graph:04X} remote node {node} has no state index"
                )
            }
            Self::UnsupportedState { site, class, kind } => {
                write!(f, "unsupported active state {class} ({kind:?}) at {site:?}")
            }
            Self::UnsupportedTimer { site, class } => {
                write!(f, "unsupported owner timer for {class} at {site:?}")
            }
            Self::Payload { site, source } => write!(f, "statescript state {site:?}: {source}"),
            Self::DifferentStream => f.write_str(
                "statescript baseline belongs to a different body, view or variable scope",
            ),
            Self::ReboundInstance(id) => {
                write!(f, "statescript instance {id} changed its definition")
            }
            Self::FrameTime => f.write_str("statescript frame time is outside the supported range"),
            Self::Wire(error) => error.fmt(f),
            Self::Stream(error) => error.fmt(f),
        }
    }
}

impl Error for SnapshotError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Payload { source, .. } => Some(source),
            Self::Wire(error) => Some(error),
            Self::Stream(error) => Some(error),
            _ => None,
        }
    }
}

impl From<WireError> for SnapshotError {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

impl From<BitError> for SnapshotError {
    fn from(error: BitError) -> Self {
        Self::Wire(error.into())
    }
}

impl From<StreamError> for SnapshotError {
    fn from(error: StreamError) -> Self {
        Self::Stream(error)
    }
}

pub struct SceneProjection<'a> {
    pub snapshot: &'a Snapshot,
    pub encoder: SnapshotEncoder<'a>,
}

/// A room actor's immutable observer frame, shared by all its viewers.
pub struct StaticSceneBaseline {
    pub snapshot: ProjectedSnapshot,
    pub payload: crate::bits::BitWriter,
}

pub struct SnapshotEncoder<'a> {
    pub(super) graphs: &'a GraphStore,
    pub(super) codecs: &'a CodecTable,
}

impl<'a> SnapshotEncoder<'a> {
    pub fn new(graphs: &'a GraphStore, codecs: &'a CodecTable) -> Self {
        Self { graphs, codecs }
    }

    pub(super) fn graph(&self, instance: u16, graph: u32) -> Result<&Graph, SnapshotError> {
        self.graphs
            .graph(graph)
            .ok_or(SnapshotError::MissingGraph { instance, graph })
    }
}
