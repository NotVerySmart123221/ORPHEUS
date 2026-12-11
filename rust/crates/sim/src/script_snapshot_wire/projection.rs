//! Project initialized statescript snapshots and pack state payloads.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::script_codecs::{Codec, PayloadError, StatePayload};
use crate::script_graph::{Graph, Node};
use crate::script_init::{Issue, Snapshot, StackBinding, State, StateKind};
use crate::script_wire::{Binding, Value, Variables};

use super::{
    OWNER_HEALTH, ProjectedEvent, ProjectedInstance, ProjectedSnapshot, ProjectedState,
    ProjectedStateLink, ProjectedVariables, SnapshotEncoder, SnapshotError, StateSite, View,
    VolleyActivation,
};

impl<'a> SnapshotEncoder<'a> {
    /// A failed, isolated visual stack must not suppress unrelated model
    /// states. Its unavailable output is omitted along with the failed state.
    /// Shared outputs, child control flow and whole-instance faults still block.
    fn isolated_failed_scene_stack(
        graph: &Graph,
        diagnostic: &crate::script_init::Diagnostic,
    ) -> Option<(u16, u32)> {
        fn reads(value: &serde_json::Value, variable: crate::script_expr::Variable) -> bool {
            if crate::script_expr::dynamic(value).ok().flatten() == Some(variable) {
                return true;
            }
            match value {
                serde_json::Value::Array(items) => items.iter().any(|v| reads(v, variable)),
                serde_json::Value::Object(items) => items.values().any(|v| reads(v, variable)),
                _ => false,
            }
        }
        if !matches!(diagnostic.issue, Issue::Expression(_)) {
            return None;
        }
        let node = graph.node(diagnostic.site.node?)?;
        if node.class != "STUStatescriptStateStack" {
            return None;
        }
        let variable = crate::script_expr::dynamic(node.field("m_out_Var")?).ok()??;
        if variable.scope != crate::script_expr::Scope::Instance {
            return None;
        }
        if node
            .fields
            .as_object()?
            .keys()
            .any(|field| node.links(field).next().is_some())
            || graph
                .nodes
                .iter()
                .any(|other| other.pos != node.pos && reads(&other.fields, variable))
        {
            return None;
        }
        Some((node.pos, variable.id))
    }

    /// Whether a diagnostic on a partially initialized scene entity blocks the
    /// delivery of the branch it belongs to. Cosmetic graphs keep isolated
    /// visual-stack failures local; other diagnostics block their branch.
    pub(crate) fn scene_diagnostic_blocks(
        graph: &Graph,
        diagnostic: &crate::script_init::Diagnostic,
    ) -> bool {
        if diagnostic.server_only || diagnostic.issue == Issue::ObservationUnavailable {
            return false;
        }
        let visual = graph.nodes.iter().any(|n| {
            matches!(
                n.class.as_str(),
                "STUStatescriptStateCosmeticEntity" | "STU_691BFA55"
            )
        }) && !graph
            .nodes
            .iter()
            .any(|n| n.class == "STUStatescriptStateWeaponVolley");
        !visual
            || diagnostic
                .site
                .node
                .and_then(|pos| graph.node(pos))
                .is_none_or(|node| {
                    graph.remote_positions().contains(&node.pos)
                        && Self::isolated_failed_scene_stack(graph, diagnostic).is_none()
                })
    }

    pub fn project(
        &self,
        snapshot: &Snapshot,
        view: View,
    ) -> Result<ProjectedSnapshot, SnapshotError> {
        self.project_with_exclusions(snapshot, view, None, None, None)
    }

    /// A later projection keeps the initial graph tree's entity exclusions and
    /// reuses unchanged `Arc<ProjectedInstance>` entries in O(1) by instance revision.
    pub fn project_next(
        &self,
        snapshot: &Snapshot,
        baseline: &ProjectedSnapshot,
    ) -> Result<ProjectedSnapshot, SnapshotError> {
        if snapshot.entity != baseline.entity {
            return Err(SnapshotError::DifferentStream);
        }
        self.project_with_exclusions(
            snapshot,
            baseline.view,
            Some(&baseline.entity_exclusions),
            None,
            Some(&baseline.instances),
        )
    }

    pub(crate) fn scene_instances(
        &self,
        snapshot: &Snapshot,
        instances: &[u16],
        baseline: Option<&ProjectedSnapshot>,
    ) -> Result<ProjectedSnapshot, SnapshotError> {
        self.project_with_exclusions(
            snapshot,
            View::Observer,
            baseline.map(|base| &base.entity_exclusions),
            Some(instances),
            None,
        )
    }

    fn project_with_exclusions(
        &self,
        snapshot: &Snapshot,
        view: View,
        frozen: Option<&BTreeSet<u32>>,
        selected: Option<&[u16]>,
        reuse: Option<&BTreeMap<u16, Arc<ProjectedInstance>>>,
    ) -> Result<ProjectedSnapshot, SnapshotError> {
        // A spawned object's private placement or controller state can lack an
        // observation independently of the effects its script actually started.
        // A selected-branch projection delivers the branches without blocking
        // diagnostics; a local visual-stack failure never hides the rest.
        let relevant = |diagnostic: &&crate::script_init::Diagnostic| {
            !diagnostic.server_only
                && diagnostic.issue != Issue::ObservationUnavailable
                && selected.is_none_or(|ids| {
                    ids.contains(&diagnostic.site.instance)
                        && self
                            .graphs
                            .graph(diagnostic.site.graph)
                            .is_none_or(|graph| Self::scene_diagnostic_blocks(graph, diagnostic))
                })
        };
        if snapshot
            .diagnostics
            .iter()
            .any(|diagnostic| relevant(&diagnostic))
        {
            return Err(SnapshotError::Incomplete {
                entity: snapshot.entity,
                diagnostics: snapshot
                    .diagnostics
                    .iter()
                    .filter(relevant)
                    .cloned()
                    .collect(),
            });
        }
        let mut entity_exclusions = frozen
            .cloned()
            .unwrap_or_else(|| BTreeSet::from([OWNER_HEALTH]));
        let mut owner_syncs_health = false;
        let mut server_only_health = false;
        let mut instances = BTreeMap::new();
        for (&id, instance) in &snapshot.instances {
            if instance.is_server_only() || selected.is_some_and(|ids| !ids.contains(&id)) {
                continue;
            }
            if frozen.is_some() {
                if let Some(prev) = reuse.and_then(|map| map.get(&id)) {
                    let timers_empty = snapshot.pending_timers.get(&id).is_none_or(Vec::is_empty);
                    if !prev.time_dependent
                        && prev.revision != 0
                        && prev.revision == instance.revision
                        && prev.variables_revision == snapshot.variables_revision
                        && prev.graph == instance.graph
                        && prev.parent == instance.parent
                        && prev.start_ms == instance.started_at_ms()
                        && prev.events.is_empty()
                        && timers_empty
                    {
                        instances.insert(id, Arc::clone(prev));
                        continue;
                    }
                }
            }
            let graph = self.graph(id, instance.graph)?;
            let exclusions: BTreeSet<u32> = graph.server_only_variables().collect();
            let variables =
                self.project_variables(snapshot, id, &instance.variables, &exclusions, view)?;
            if frozen.is_none() {
                if exclusions.contains(&OWNER_HEALTH) {
                    server_only_health = true;
                }
                if view == View::Owner
                    && graph
                        .sync_vars
                        .iter()
                        .any(|var| var.0 == Some(OWNER_HEALTH) && var.1 == 1)
                {
                    owner_syncs_health = true;
                }
                entity_exclusions.extend(exclusions);
            }
            let mut states = BTreeMap::new();
            for (&raw, state) in &instance.states {
                let site = StateSite {
                    instance: id,
                    graph: graph.index,
                    state: raw,
                };
                let node = graph
                    .state(usize::from(raw))
                    .ok_or(SnapshotError::MissingState(site))?;
                if !node.is_networked()
                    || (view == View::Observer
                        && (presenter(node) || !graph.remote_positions().contains(&node.pos)))
                {
                    continue;
                }
                let codec = self.codecs.codec(&node.class);
                if !state.active && !(state.activation != 0 && codec.is_some_and(Codec::stec)) {
                    continue;
                }
                if view == View::Owner && uncertain_polled_switch(node, state) {
                    continue;
                }
                let payload = match codec.filter(|codec| codec.projected()) {
                    Some(codec) => match state_payload(state, codec, snapshot.now_ms) {
                        Some(payload) => payload,
                        // The reference coverage rule (`coverage.py` doc):
                        // a networked state whose payload the encoder
                        // cannot write is replicated only while it is off.
                        // An unmodeled class under the compatibility policy
                        // always carries the plain base payload, which a
                        // mapped layout cannot represent, so its ACTIVE
                        // entry is omitted and the client keeps its own
                        // prediction. The strict policy keeps the report.
                        None if !snapshot.strict => continue,
                        None => {
                            return Err(SnapshotError::UnsupportedState {
                                site,
                                class: node.class.clone(),
                                kind: Box::new(state.kind),
                            });
                        }
                    },
                    None if snapshot.strict => {
                        return Err(SnapshotError::UnsupportedState {
                            site,
                            class: node.class.clone(),
                            kind: Box::new(state.kind),
                        });
                    }
                    None => continue,
                };
                states.insert(
                    raw,
                    ProjectedState {
                        active: state.active,
                        payload,
                        link: match state.kind {
                            StateKind::Registered { next: Some(link) }
                                if !server_only_instance(snapshot, link.0) =>
                            {
                                Some(self.project_state_link(snapshot, view, link).ok_or_else(
                                    || SnapshotError::Payload {
                                        site,
                                        source: PayloadError::Field("link".into()),
                                    },
                                )?)
                            }
                            _ => None,
                        },
                        volley: match state.kind {
                            StateKind::WeaponVolley {
                                ammo_var, ammo0, ..
                            } => Some(VolleyActivation {
                                identity: (state.activation, state.start_ms),
                                ammo: ammo_var.map(|variable| (variable, ammo0)),
                            }),
                            _ => None,
                        },
                    },
                );
            }
            let events = if view == View::Owner {
                self.project_timers(snapshot, id, graph)?
            } else {
                Vec::new()
            };
            let time_dependent = !events.is_empty()
                || instance.states.values().any(|state| {
                    state.active
                        && matches!(
                            state.kind,
                            StateKind::Wait
                                | StateKind::DelayedSwitch { .. }
                                | StateKind::ChaseVar
                                | StateKind::Ability { .. }
                                | StateKind::ClientPulse { .. }
                                | StateKind::Registered { next: Some(_) }
                        )
                });
            instances.insert(
                id,
                Arc::new(ProjectedInstance {
                    graph: instance.graph,
                    start_ms: instance.started_at_ms(),
                    parent: instance.parent,
                    variables,
                    states,
                    events,
                    revision: instance.revision,
                    variables_revision: snapshot.variables_revision,
                    time_dependent,
                }),
            );
        }
        if frozen.is_none() && owner_syncs_health && !server_only_health {
            entity_exclusions.remove(&OWNER_HEALTH);
        }
        let variables = if let Some(ids) = selected {
            let mut related = BTreeSet::new();
            for &id in ids {
                let graph = self.graph(id, snapshot.instances[&id].graph)?;
                related.extend(
                    graph
                        .sync_vars
                        .iter()
                        .filter(|var| var.1 == 1)
                        .filter_map(|var| var.0),
                );
            }
            let excluded = snapshot
                .variables
                .keys()
                .filter(|&variable| !related.contains(variable))
                .copied()
                .chain(entity_exclusions.iter().copied())
                .collect();
            self.project_variables(snapshot, 0, &snapshot.variables, &excluded, view)?
        } else {
            self.project_variables(snapshot, 0, &snapshot.variables, &entity_exclusions, view)?
        };
        let mut callouts = Vec::new();
        for action in &snapshot.frame_actions {
            let id = action.callout.instance;
            let Some(instance) = instances.get(&id) else {
                continue;
            };
            let graph = self.graph(id, instance.graph)?;
            let private = (view == View::Observer).then(|| graph.owner_only_instance_vars());
            let mut action = action.clone();
            action.values.retain(|&(owner, variable), _| {
                if owner == 0 {
                    !entity_exclusions.contains(&variable)
                } else {
                    owner == id && private.is_none_or(|vars| vars.binary_search(&variable).is_err())
                }
            });
            callouts.push(action);
        }
        Ok(ProjectedSnapshot {
            entity: snapshot.entity,
            view,
            variables,
            entity_exclusions,
            instances,
            callout: 0,
            callouts,
            emit_events: true,
        })
    }

    fn project_state_link(
        &self,
        snapshot: &Snapshot,
        view: View,
        (instance, raw): (u16, u16),
    ) -> Option<ProjectedStateLink> {
        let target = snapshot.instances.get(&instance)?;
        let graph = self.graphs.graph(target.graph)?;
        let node = graph.state(usize::from(raw))?;
        if !node.is_networked() || node.server_only {
            return None;
        }
        let (index, width) = match view {
            View::Owner => (raw, graph.header.states_bits),
            View::Observer => {
                let remote = u16::try_from(node.remote).ok()?;
                let mapped = graph.remote_node(usize::from(remote))?;
                if mapped.pos != node.pos {
                    return None;
                }
                (remote, graph.header.remote_bits)
            }
        };
        (width <= 32 && u64::from(index) < 1_u64 << width).then_some(ProjectedStateLink {
            instance,
            index,
            width,
        })
    }

    fn project_variables(
        &self,
        snapshot: &Snapshot,
        owner: u16,
        values: &Variables,
        excluded: &BTreeSet<u32>,
        view: View,
    ) -> Result<ProjectedVariables, SnapshotError> {
        let owner_only = if view == View::Observer && owner != 0 {
            snapshot
                .instances
                .get(&owner)
                .map(|instance| self.graph(owner, instance.graph))
                .transpose()?
                .map(Graph::owner_only_instance_vars)
        } else {
            None
        };
        let mut projected = ProjectedVariables::default();
        for (&variable, base) in values {
            if excluded.contains(&variable)
                || owner_only.is_some_and(|private| private.binary_search(&variable).is_ok())
            {
                continue;
            }
            let key = (owner, variable);
            let bindings = snapshot.bindings.get(&key);
            let value = match snapshot.resolved_bindings.get(&key) {
                Some(resolved) => resolved,
                None if bindings.is_some() => {
                    return Err(SnapshotError::MissingBoundValue { owner, variable });
                }
                None => base,
            };
            // Keep authored lookup tables and other unbound maps local to
            // the VM. A bound map has no supported snapshot representation.
            if matches!(value, Value::Map(_) | Value::IdentifierMap(_)) {
                if bindings.is_some() {
                    return Err(SnapshotError::UnsupportedMap { owner, variable });
                }
                continue;
            }
            if let Some(bindings) = bindings.filter(|_| view == View::Owner) {
                let links = self.project_bindings(snapshot, owner, variable, bindings)?;
                if !links.is_empty() {
                    projected.bindings.insert(variable, links);
                }
            }
            if !matches!(value, Value::Null) || projected.bindings.contains_key(&variable) {
                projected.values.insert(variable, value.clone());
            }
        }
        Ok(projected)
    }

    fn project_bindings(
        &self,
        snapshot: &Snapshot,
        owner: u16,
        variable: u32,
        bindings: &[StackBinding],
    ) -> Result<Vec<Binding>, SnapshotError> {
        let mut links = Vec::with_capacity(bindings.len());
        for &binding in bindings {
            let invalid = || SnapshotError::InvalidBinding {
                owner,
                variable,
                binding,
            };
            let source = snapshot
                .instances
                .get(&binding.instance)
                .ok_or_else(invalid)?;
            if source.is_server_only() {
                continue;
            }
            if !source.states.get(&binding.raw_state).is_some_and(|state| {
                state.active
                    && matches!(
                        (state.kind, binding.slot),
                        (StateKind::Stack { .. }, 0) | (StateKind::Ability { .. }, 1)
                    )
            }) {
                return Err(invalid());
            }
            let graph = self.graph(binding.instance, source.graph)?;
            let node = graph
                .state(usize::from(binding.raw_state))
                .ok_or_else(invalid)?;
            if node.is_networked() {
                links.push(Binding {
                    instance: binding.instance,
                    state: binding.raw_state,
                    state_bits: graph.header.states_bits,
                    slot: binding.slot,
                    priority: binding.priority.level,
                    above: binding.priority.above_equals,
                });
            }
        }
        Ok(links)
    }

    pub(crate) fn is_mission_notification_graph(graph: &Graph) -> bool {
        graph
            .nodes
            .iter()
            .any(|n| n.class == "STUStatescriptStateUXPresenter")
            && [6751, 8439]
                .into_iter()
                .all(|v| graph.sync_vars.iter().any(|s| s.0 == Some(v) && s.1 == 1))
    }

    pub(crate) fn is_post_match_screen_manager(graph: &Graph) -> bool {
        graph.nodes.iter().any(|n| n.class == "STU_1470EF32")
            && graph.nodes.iter().any(|n| n.class == "STU_CBE8BDAA")
    }

    fn seeds_post_match_winner(graph: &Graph) -> bool {
        graph.nodes.iter().any(|n| {
            n.client_only
                && n.class == "STUStatescriptStateGameMessageEntry"
                && n.game_message_id() == Some(crate::pve_encounter::messages::POST_MATCH_PHASE)
        })
    }

    /// Project the already-mounted mission notification graph without pulling
    /// server spawners or unrelated entity variables into its observer stream.
    /// Its authored entity sync slots supply difficulty, gate and timer inputs
    /// consumed by the client-only presenters.
    pub(crate) fn mission_notifications(
        &self,
        snapshot: &Snapshot,
    ) -> Result<Option<ProjectedSnapshot>, SnapshotError> {
        let Some((&id, _)) = snapshot.instances.iter().find(|(_, instance)| {
            !instance.is_server_only()
                && instance.parent.is_some()
                && self
                    .graphs
                    .graph(instance.graph)
                    .is_some_and(Self::is_mission_notification_graph)
        }) else {
            return Ok(None);
        };
        self.project_with_exclusions(
            snapshot,
            View::Observer,
            None,
            Some(std::slice::from_ref(&id)),
            None,
        )
        .map(Some)
    }

    pub(crate) fn post_match_screens(
        &self,
        snapshot: &Snapshot,
    ) -> Result<Option<ProjectedSnapshot>, SnapshotError> {
        let Some((&manager, screen_manager)) = snapshot.instances.iter().find(|(_, instance)| {
            !instance.is_server_only()
                && instance.parent.is_some()
                && self
                    .graphs
                    .graph(instance.graph)
                    .is_some_and(Self::is_post_match_screen_manager)
        }) else {
            return Ok(None);
        };
        let mut instances = BTreeMap::new();
        let mut entity_inputs = BTreeSet::new();
        // The native observer excludes server-only list rows. A graph played
        // by a row is an independent observer root with its resolved start values.
        for (&id, instance) in &snapshot.instances {
            if instance.is_server_only() {
                continue;
            }
            let mut parent = instance.parent;
            if id != manager {
                let Some((owner, raw)) = parent else { continue };
                if owner == manager {
                    continue; // same-graph list row
                }
                if snapshot.instances[&owner].parent == Some((manager, 17)) && raw == 16 {
                    parent = None;
                } else if !instances.contains_key(&owner) {
                    continue;
                }
            }
            let graph = self.graph(id, instance.graph)?;
            entity_inputs.extend(
                graph
                    .sync_vars
                    .iter()
                    .filter(|var| var.1 == 1)
                    .filter_map(|var| var.0),
            );
            let mut states = BTreeMap::new();
            for (&raw, state) in &instance.states {
                if !state.active
                    || (id == manager
                        && raw != 21
                        && raw != 19
                        && state.kind
                            != StateKind::PersistentSend(
                                crate::pve_encounter::messages::POST_MATCH_SIGNAL,
                            ))
                {
                    continue;
                }
                let Some(node) = graph.state(usize::from(raw)).filter(|node| {
                    node.is_networked()
                        && graph.remote_positions().contains(&node.pos)
                        && !presenter(node)
                }) else {
                    continue;
                };
                let Some(codec) = self
                    .codecs
                    .codec(&node.class)
                    .filter(|codec| codec.projected())
                else {
                    continue;
                };
                let Some(mut payload) = state_payload(state, codec, snapshot.now_ms) else {
                    continue;
                };
                if matches!(state.kind, StateKind::ClientPulse { fresh_at: None, .. }) {
                    // The screen graph's first pulse opens its client-only UI.
                    // Deliver it even when it was authored on the instance's first tick.
                    payload.insert("fresh".into(), Value::Bool(true));
                }
                states.insert(
                    raw,
                    ProjectedState {
                        active: true,
                        payload,
                        link: None,
                        volley: None,
                    },
                );
            }
            let mut variables = ProjectedVariables::default();
            let excluded: BTreeSet<_> = graph.server_only_variables().collect();
            for (&key, value) in &instance.variables {
                // Preserve the manager's resolved 0695 inputs alongside its
                // sequence clock. Its observer listener does not run the
                // server-side parameter assignment on the client.
                if (id == manager && !matches!(key, 59 | 7525 | 10186 | 11251 | 13151))
                    || excluded.contains(&key)
                {
                    continue;
                }
                let value = snapshot.resolved_bindings.get(&(id, key)).unwrap_or(value);
                if !matches!(value, Value::Null) {
                    variables.values.insert(key, value.clone());
                }
            }
            if Self::seeds_post_match_winner(graph) {
                if let Some(winner) = screen_manager.variables.get(&7525) {
                    // The banner starts its client-only 0695 listener after the
                    // phase handoff. Seed the same resolved parameter at creation.
                    variables.values.insert(7525, winner.clone());
                }
            }
            instances.insert(
                id,
                Arc::new(ProjectedInstance {
                    graph: instance.graph,
                    start_ms: instance.started_at_ms(),
                    parent,
                    variables,
                    states,
                    events: Vec::new(),
                    revision: 0,
                    variables_revision: 0,
                    time_dependent: true,
                }),
            );
        }
        let excluded = snapshot
            .variables
            .keys()
            .filter(|key| !entity_inputs.contains(key))
            .copied()
            .collect();
        let variables =
            self.project_variables(snapshot, 0, &snapshot.variables, &excluded, View::Observer)?;
        Ok(Some(ProjectedSnapshot {
            entity: snapshot.entity,
            view: View::Observer,
            entity_exclusions: BTreeSet::new(),
            variables,
            instances,
            callout: 0,
            callouts: Vec::new(),
            emit_events: true,
        }))
    }

    fn project_timers(
        &self,
        snapshot: &Snapshot,
        id: u16,
        graph: &Graph,
    ) -> Result<Vec<ProjectedEvent>, SnapshotError> {
        let Some(timers) = snapshot.pending_timers.get(&id) else {
            return Ok(Vec::new());
        };
        let mut events = Vec::with_capacity(timers.len());
        for timer in timers {
            let site = StateSite {
                instance: id,
                graph: graph.index,
                state: timer.raw_state,
            };
            let node = graph
                .state(usize::from(timer.raw_state))
                .ok_or(SnapshotError::MissingState(site))?;
            if !node.is_networked() {
                continue;
            }
            if !self.codecs.sendable(&node.class, true) {
                return Err(SnapshotError::UnsupportedTimer {
                    site,
                    class: node.class.clone(),
                });
            }
            events.push(ProjectedEvent {
                due_ms: timer.due_ms,
                raw_state: timer.raw_state,
                finish: timer.finish,
                parameter: timer.parameter,
            });
        }
        Ok(events)
    }
}

fn server_only_instance(snapshot: &Snapshot, id: u16) -> bool {
    snapshot
        .instances
        .get(&id)
        .is_some_and(|instance| instance.is_server_only())
}

fn presenter(node: &Node) -> bool {
    node.class == "STUStatescriptStateUXPresenter" || node.fields.get("m_45216F79").is_some()
}

/// A polled switch whose condition read a native the owner client may answer
/// differently. The client re-checks such a switch every update with its own
/// answer, so the reference leaves it out of owner frames and keeps sending
/// its live subgraph (driver.py `_add_state`).
pub(crate) fn uncertain_polled_switch(node: &Node, state: &State) -> bool {
    state.reads_untrusted_native()
        && matches!(
            node.class.as_str(),
            "STUStatescriptStateBooleanSwitch" | "STU_DEBD057B"
        )
}

fn state_payload(state: &State, codec: &Codec, now_ms: u64) -> Option<StatePayload> {
    Some(match (state.kind, codec.codec.as_deref()) {
        (
            StateKind::Plain
            | StateKind::ForCode
            | StateKind::ModifyHealth
            | StateKind::GenericModifyHealth { .. }
            | StateKind::Pet { .. }
            | StateKind::DeflectProjectiles { .. }
            | StateKind::GenericContactSweep
            | StateKind::TargetAura { .. }
            | StateKind::TargetSubScript { .. }
            | StateKind::ConstantAccel
            | StateKind::WallClimb
            | StateKind::Grapple
            | StateKind::RecallHistory
            | StateKind::BallRoll { .. }
            | StateKind::SpatialQuery
            | StateKind::PhysicsExplosion
            | StateKind::HitTracker { .. }
            | StateKind::RayCast
            | StateKind::EntityAttach { .. }
            | StateKind::ModifierControl { .. }
            | StateKind::KinematicsControl { .. }
            | StateKind::PlacementCast { .. }
            | StateKind::TeleportEffect
            | StateKind::ProximityTrigger { .. }
            | StateKind::EntityStatus { .. }
            | StateKind::UxPresenter
            | StateKind::SyncVars
            | StateKind::HeroOverride
            | StateKind::AiTactic
            | StateKind::FieldDrivenState
            | StateKind::FilterArray
            | StateKind::Shockwave { .. }
            | StateKind::PlacementSelector { .. }
            | StateKind::MoveTo { .. }
            | StateKind::ShieldRecharge
            | StateKind::NamedShieldDecay
            | StateKind::ExplosionContact
            | StateKind::DeadeyeEffects
            | StateKind::GroundRay
            | StateKind::WitchStaffEffect
            | StateKind::WitchStaffHealing
            | StateKind::SummonerBeamRay
            | StateKind::SummonerBeamDamage
            | StateKind::HealthPool { .. }
            | StateKind::HealthCapacity
            | StateKind::AiWeaponOverride { .. }
            | StateKind::AiControlOverride { .. }
            | StateKind::AiControlSetting
            | StateKind::AiFacing(_)
            | StateKind::AiBehavior { .. }
            | StateKind::DisplayName { .. }
            | StateKind::TargetTag { .. }
            | StateKind::Wait
            | StateKind::WaitFrames { .. }
            | StateKind::AiCandidate { .. }
            | StateKind::AiWeaponFire(_)
            | StateKind::MovementMod
            | StateKind::VoiceStimulus
            | StateKind::BossIntroVoice(_)
            | StateKind::GateVoice(_)
            | StateKind::VictoryVoice
            | StateKind::SameTeamContact { .. }
            | StateKind::CosmeticEntity
            | StateKind::Watch
            | StateKind::Switch { .. }
            | StateKind::ActiveQuery
            | StateKind::Defer
            | StateKind::GamePadVibration,
            Some("none"),
        ) if codec.empty() => StatePayload::new(),
        (StateKind::Shockwave { .. }, Some("shockwave")) => {
            StatePayload::from([("has_list".into(), Value::Bool(false))])
        }
        (StateKind::BooleanSwitch(current), Some("switch")) => {
            StatePayload::from([("current".into(), Value::Bool(current))])
        }
        (StateKind::StaticTrace { .. }, Some("start")) => StatePayload::from([(
            "start".into(),
            Value::Integer(i64::try_from(state.start_ms).ok()?),
        )]),
        (StateKind::DelayedSwitch { current, undecided }, Some("two_bits")) => {
            StatePayload::from([
                ("current".into(), Value::Bool(current)),
                ("undecided".into(), Value::Bool(undecided)),
            ])
        }
        (StateKind::MovementSample { flags: mask, .. }, Some("flags13")) => {
            StatePayload::from([("value".into(), Value::Integer(i64::from(mask)))])
        }
        (
            StateKind::SubScript { child } | StateKind::TargetSubScript { child },
            Some("subscript"),
        ) => StatePayload::from([(
            "child".into(),
            Value::Integer(i64::from(child.unwrap_or_default())),
        )]),
        (
            StateKind::Plain
            | StateKind::ButtonBlock(_)
            | StateKind::CombatModFilter { .. }
            | StateKind::OutgoingDamageFilter { .. }
            | StateKind::ModifierControl { .. }
            | StateKind::RollMovementParameter,
            Some("link"),
        )
        | (StateKind::Registered { .. }, Some("link" | "linked_target")) => StatePayload::new(),
        (StateKind::MessageIdle | StateKind::BossPauseReceiver { .. }, Some("message")) => {
            StatePayload::new()
        }
        (StateKind::PersistentReceive { sender }, Some("message")) => {
            StatePayload::from([("sender_entity".into(), Value::Entity(sender))])
        }
        (StateKind::WaitFrames { target }, Some("frames")) => {
            StatePayload::from([("target".into(), Value::Integer(i64::from(target)))])
        }
        (StateKind::CinematicTimeScale { boundary_frame }, Some("value_slot")) => {
            StatePayload::from([
                ("which".into(), Value::Bool(state.active)),
                ("value".into(), Value::Integer(i64::from(boundary_frame))),
            ])
        }
        (StateKind::LogicalButton { .. }, Some("button")) => StatePayload::from([(
            "counter".into(),
            Value::Integer(i64::from(state.activation & 15)),
        )]),
        (StateKind::Stack { top, under }, Some("stack")) => StatePayload::from([
            ("top".into(), Value::Bool(top)),
            ("under".into(), Value::Bool(under)),
        ]),
        (StateKind::Ability { flags }, Some("ability")) => {
            let mut payload =
                StatePayload::from([("flags".into(), Value::Integer(i64::from(flags)))]);
            if let Some(cooldown) = &state.ability_cooldown {
                payload.extend([
                    ("cur".into(), Value::Float(cooldown.current)),
                    ("rate".into(), Value::Float(cooldown.rate)),
                    (
                        "last".into(),
                        Value::Integer(i64::try_from(cooldown.last_ms).ok()?),
                    ),
                ]);
            }
            payload
        }
        (StateKind::Anim, Some("anim")) => StatePayload::from([(
            "counter".into(),
            Value::Integer(i64::from(state.activation & 7)),
        )]),
        (StateKind::Effect, Some("counter2")) => StatePayload::from([(
            "counter".into(),
            Value::Integer(i64::from(state.activation & 3)),
        )]),
        (
            StateKind::SendMessage | StateKind::ProjectedSelfSend | StateKind::PersistentSend(_),
            Some("send"),
        ) => StatePayload::new(),
        (StateKind::ClientPulse { count, fresh_at }, Some("pulser")) => StatePayload::from([
            ("count".into(), Value::Integer(i64::from(count))),
            (
                "fresh".into(),
                Value::Bool(fresh_at.is_some_and(|at| now_ms.saturating_sub(at) <= 500)),
            ),
        ]),
        (
            StateKind::Plain | StateKind::PhaseScriptList | StateKind::HitTracker { .. },
            Some("hits"),
        )
        | (StateKind::PhaseTransition, Some("bit"))
        | (
            StateKind::Plain | StateKind::TeleportEffect,
            Some("blink" | "time16+s64" | "two_vectors+s64"),
        )
        | (StateKind::RecallRewind, Some("time16+s64"))
        | (
            StateKind::Plain
            | StateKind::PlacementSelector { .. }
            | StateKind::PlacementCast { .. },
            Some("none+u8"),
        )
        | (
            StateKind::SyncVars | StateKind::FieldDrivenState | StateKind::Plain,
            Some("none+u16" | "63B7ADFD" | "239B1E64"),
        ) => StatePayload::new(),
        (StateKind::Plain | StateKind::Grapple, Some("start")) => StatePayload::from([(
            "start".into(),
            Value::Integer(i64::try_from(state.start_ms).ok()?),
        )]),
        (StateKind::EmptyTargets, Some("targets")) => StatePayload::new(),
        (
            StateKind::TrackedTargets
            | StateKind::GenericTrackedTargets
            | StateKind::ViewTargets { .. },
            Some("targets"),
        ) => StatePayload::from([(
            "targets".into(),
            Value::Array(
                state
                    .tracked_targets
                    .iter()
                    .map(|entity| Value::Array(vec![Value::Entity(*entity), Value::Integer(0)]))
                    .collect(),
            ),
        )]),
        (StateKind::SprayPlacement(placement), Some("861D9015")) => {
            let Some((unlock, hit)) = placement else {
                return Some(StatePayload::new());
            };
            let mut payload = StatePayload::from([
                ("unlock".into(), Value::Asset(unlock)),
                (
                    "direction".into(),
                    Value::Vector(hit.direction.map(f64::from)),
                ),
                ("point".into(), Value::Vector(hit.point.map(f64::from))),
                ("normal".into(), Value::Vector(hit.normal.map(f64::from))),
                (
                    "activation".into(),
                    Value::Integer(i64::from(state.activation)),
                ),
            ]);
            if let Some(attachment) = hit.attachment {
                payload.insert("entity".into(), Value::Entity(attachment.entity));
                if let Some(key) = attachment.key {
                    payload.insert("extra".into(), Value::Integer(i64::from(key.get())));
                }
            }
            payload
        }
        (StateKind::ChaseVar, Some("chase")) => {
            let chase = state.chase.as_ref()?;
            if !matches!(chase.current, Value::Float(_) | Value::Vector(_)) {
                return None;
            }
            let mut payload = StatePayload::from([
                ("cur".into(), chase.current.clone()),
                ("reached".into(), Value::Bool(chase.reached)),
                (
                    "last".into(),
                    Value::Integer(i64::try_from(chase.last_ms).ok()?),
                ),
            ]);
            if let Some(remaining) = chase.remaining_ms {
                payload.insert("remaining".into(), Value::Integer(remaining));
            }
            payload
        }
        (
            StateKind::WeaponVolley {
                volleys, offset_ms, ..
            },
            Some("volley"),
        ) => StatePayload::from([
            (
                "start".into(),
                Value::Integer(i64::try_from(state.start_ms).ok()?),
            ),
            (
                "offset".into(),
                Value::Integer(i64::try_from(offset_ms).ok()?),
            ),
            ("volleys".into(), Value::Integer(i64::from(volleys))),
            (
                "counter".into(),
                Value::Integer(i64::from(state.activation)),
            ),
        ]),
        _ => return None,
    })
}
