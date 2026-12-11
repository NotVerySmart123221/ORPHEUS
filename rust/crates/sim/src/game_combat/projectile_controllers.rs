//! Moving projectile actors addressed by a second activation of the firing ability.

use std::sync::Arc;

use bevy_ecs::entity::Entity;

use crate::{
    game_clock::TICK_PERIOD,
    game_projectiles::ProjectileToken,
    game_replication::BodyId,
    script_graph::{GraphStore, asset_guid, graph_asset_index},
    static_ray::Vec3,
};

use super::{AdmittedFlight, RoomSimulation};

/// Native projectile termination notification. The receiving graph supplies
/// health/status effects, targets and its own post-impact cleanup.
pub const PROJECTILE_TERMINATED: u64 = 0x0240_0000_0000_059d;

pub fn has_termination_script(graphs: &GraphStore, definition: u64) -> bool {
    graphs
        .persistent_projectile(definition)
        .is_some_and(|body| {
            body.graphs
                .iter()
                .filter_map(|binding| graphs.graph(binding.graph?))
                .any(|graph| {
                    graph.nodes.iter().any(|node| {
                        node.class == "STUStatescriptEntryGameMessage"
                            && node
                                .field("m_gameMessage.m_gameMessage")
                                .and_then(asset_guid)
                                == Some(PROJECTILE_TERMINATED)
                    })
                })
        })
}

pub struct FlightPull {
    pub activate: u64,
    pub radius: f64,
    pub speed: f64,
    pub delay: u32,
    pub move_timeout: u32,
    pub requested: bool,
    pub since: Option<u32>,
    pub targets: Vec<u32>,
}

impl FlightPull {
    pub fn from_definition(graphs: &GraphStore, definition: u64) -> Option<Self> {
        let binding = graphs.persistent_projectile(definition)?;
        binding
            .graphs
            .iter()
            .filter_map(|b| graphs.graph(b.graph?))
            .find_map(|graph| {
                let (entry, tracker) = graph.nodes.iter().find_map(|entry| {
                    if entry.class != "STUStatescriptEntryGameMessage" {
                        return None;
                    }
                    entry
                        .links("m_outPlug")
                        .filter(|(_, plug)| *plug == "m_F198FD3A")
                        .filter_map(|(pos, _)| graph.node(pos?))
                        .find(|n| n.class == "STUStatescriptStateTrackTargets")
                        .map(|n| (entry, n))
                })?;
                let (play, speed, timeout) = graph.nodes.iter().find_map(|n| {
                    if n.class != "STUStatescriptActionPlayScript" {
                        return None;
                    }
                    let recipient = graphs.graph(graph_asset_index(asset_guid(
                        n.field("m_script.m_graph")?,
                    )?)?)?;
                    let movement = recipient
                        .nodes
                        .iter()
                        .find(|m| m.class == "STUStatescriptStateMoveTo")?;
                    let lifetime = recipient.nodes.iter().find(|node| {
                        node.class == "STUStatescriptStateWait"
                            && node
                                .links("m_subgraphPlug")
                                .any(|(pos, _)| pos == Some(movement.pos))
                    })?;
                    Some((
                        n,
                        movement.field("m_speed.m_value")?.as_f64()?,
                        lifetime.field("m_timeout.m_value")?.as_f64()?,
                    ))
                })?;
                let wait = play
                    .links("m_outPlug")
                    .filter_map(|(pos, _)| graph.node(pos?))
                    .find(|n| n.class == "STUStatescriptStateWait")?;
                let seconds = wait.field("m_timeout.m_value")?.as_f64()?;
                let radius = tracker.field("m_radius.m_value")?.as_f64()?;
                if [seconds, timeout, radius, speed]
                    .iter()
                    .any(|value| !value.is_finite() || *value < 0.0)
                    || radius == 0.0
                    || speed == 0.0
                {
                    return None;
                }
                Some(Self {
                    activate: asset_guid(entry.field("m_gameMessage.m_gameMessage")?)?,
                    radius,
                    speed,
                    delay: (seconds / TICK_PERIOD.as_secs_f64()).ceil() as u32,
                    move_timeout: (timeout / TICK_PERIOD.as_secs_f64()).ceil() as u32,
                    requested: false,
                    since: None,
                    targets: Vec::new(),
                })
            })
    }
}

impl RoomSimulation {
    pub(super) fn advance_projectile_pulls(
        &mut self,
        queries: &crate::scene_assets::BotQueries<'_>,
        tick: u32,
    ) -> Result<(), super::CombatError> {
        let Some(frame) = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, frame)| Arc::clone(frame))
        else {
            return Ok(());
        };
        let wires: Vec<_> = self
            .iter_deployables()
            .filter_map(|(wire, dep)| {
                dep.pull
                    .as_ref()
                    .filter(|pull| pull.requested)
                    .map(|_| wire)
            })
            .collect();
        let mut moves = Vec::new();
        let mut retired = Vec::new();
        for wire in wires {
            let Some(mut dep) = self.deployable_mut(wire) else {
                continue;
            };
            let position = dep.position;
            let owner = dep.owner;
            let team = dep.team;
            let Some(pull) = dep.pull.as_mut() else {
                continue;
            };
            let since = *pull.since.get_or_insert(tick);
            if tick == since {
                for candidate in frame.candidates() {
                    if candidate.entity == owner
                        || (!queries.free_for_all() && candidate.team == Some(team))
                    {
                        continue;
                    }
                    let Some((feet, _)) = frame.actor_pose(candidate.entity) else {
                        continue;
                    };
                    let pose = frame.actor_target_pose(candidate.entity, feet);
                    let centre = [feet[0], feet[1] + pose.height * 0.5, feet[2]];
                    if pose.surface_distance(position, None) <= pull.radius
                        && frame.line_clear(position, centre) == Some(true)
                    {
                        pull.targets.push(candidate.entity);
                    }
                }
            }
            let age = tick.saturating_sub(since);
            if age < pull.delay {
                continue;
            }
            if age > pull.delay.saturating_add(pull.move_timeout) {
                retired.push(wire);
                continue;
            }
            let before = moves.len();
            let step = pull.speed * TICK_PERIOD.as_secs_f64();
            for &target in &pull.targets {
                let Some((feet, _)) = frame.actor_pose(target) else {
                    continue;
                };
                let pose = frame.actor_target_pose(target, feet);
                let delta = [
                    position[0] - feet[0],
                    position[1] - (feet[1] + pose.height * 0.5),
                    position[2] - feet[2],
                ];
                let distance = crate::static_ray::norm(delta);
                if distance > 0.05 {
                    moves.push((
                        target,
                        std::array::from_fn(|i| feet[i] + delta[i] * step.min(distance) / distance),
                    ));
                }
            }
            if moves.len() == before {
                retired.push(wire);
            }
        }
        for (target, point) in moves {
            if !self.actor_is_cc_immune(target, tick) {
                self.sweep_actor_to(queries, target, point, tick)?;
            }
        }
        for wire in retired {
            self.retire_projectile_controller(wire);
        }
        Ok(())
    }
    /// Bind an emitted projectile entity ID into the shooter's authored output variable.
    pub fn bind_player_projectile_output(
        &mut self,
        source: u32,
        instance: u16,
        variable: crate::script_expr::Variable,
        wire: u32,
    ) -> bool {
        let Some(&entity) = self.actors_index().players_by_wire.get(&source) else {
            return false;
        };
        let Some(mut state) = self.world.get_mut::<super::PlayerBodyState>(entity) else {
            return false;
        };
        state
            .runtime
            .as_mut()
            .is_some_and(|runtime| runtime.bind_projectile_output(instance, variable, wire))
    }

    pub(super) fn start_projectile_controller(
        &mut self,
        owner: BodyId,
        team: u8,
        tick: u32,
        launch: &mut AdmittedFlight,
    ) {
        let Some((shot, definition)) = launch.flight.source_volley.zip(launch.flight.definition())
        else {
            return;
        };
        let Some(state) = self.player_body(owner) else {
            return;
        };
        let yaw = state.mover.pose().yaw;
        let output = state
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.projectile_output(&shot));
        let has_termination = self
            .config()
            .script_graphs
            .as_ref()
            .is_some_and(|(graphs, _)| has_termination_script(graphs, definition));
        let pull = if has_termination {
            None
        } else {
            self.config()
                .script_graphs
                .as_ref()
                .and_then(|(graphs, _)| FlightPull::from_definition(graphs, definition))
        };
        if !has_termination && output.is_none() && pull.is_none() {
            return;
        }
        let Some(wire) = self.spawn_scripted_projectile_actor(
            owner.entity,
            team,
            definition,
            launch.flight.position(),
            launch.flight.velocity(),
            yaw,
            tick,
            launch.token,
            pull,
        ) else {
            return;
        };
        let bound = output.is_none_or(|variable| {
            self.bind_player_projectile_output(owner.entity, shot.instance, variable, wire)
        });
        if !bound {
            self.retire_projectile_controller(wire);
            return;
        }
        launch.flight.script_entity = Some(wire);
        if let Some(presentation) = launch.presentation.as_mut() {
            Arc::make_mut(presentation).script_actor = Some(wire);
        }
        if launch
            .impact_spawn
            .is_some_and(|spawn| spawn.definition == definition)
        {
            // Keep the persistent entity identity instead of creating a second landed copy.
            launch.impact_spawn = None;
        }
    }

    pub(super) fn position_projectile_controller(&mut self, flight: Entity, _tick: u32) {
        let Some((wire, point, velocity)) =
            self.world.get::<AdmittedFlight>(flight).and_then(|active| {
                Some((
                    active.flight.script_entity?,
                    active.flight.position(),
                    active.flight.velocity(),
                ))
            })
        else {
            return;
        };
        if let Some(mut dep) = self.deployable_mut(wire) {
            dep.position = point;
            dep.projectile_velocity = velocity;
        }
    }

    pub(super) fn finish_projectile_controller(
        &mut self,
        flight: Entity,
        point: Vec3,
        impact: bool,
        expired: bool,
        tick: u32,
    ) -> bool {
        let Some((wire, velocity)) = self
            .world
            .get::<AdmittedFlight>(flight)
            .and_then(|active| Some((active.flight.script_entity?, active.flight.velocity())))
        else {
            return false;
        };
        if !impact && !expired {
            self.retire_projectile_controller(wire);
            return false;
        }
        let mut queued = false;
        let mut termination_queued = false;
        let mut pull_retained = false;
        let has_termination = self.deployable(wire).is_some_and(|dep| {
            self.config()
                .script_graphs
                .as_ref()
                .is_some_and(|(graphs, _)| has_termination_script(graphs, dep.definition))
        });
        if let Some(mut dep) = self.deployable_mut(wire) {
            dep.position = point;
            dep.projectile_velocity = if impact { [0.0; 3] } else { velocity };
            dep.projectile_controller_stopped = true;
            if has_termination {
                let owner = dep.owner;
                if let Some(component) = dep.component.as_mut() {
                    termination_queued = component
                        .queue_frame_message_from(
                            tick.saturating_add(1),
                            owner,
                            PROJECTILE_TERMINATED,
                            Default::default(),
                        )
                        .is_ok_and(|receivers| receivers > 0);
                    queued = termination_queued;
                }
            }
            if let Some(pull) = dep.pull.as_mut() {
                pull.requested = true;
                pull_retained = true;
                let activate = pull.activate;
                let owner = dep.owner;
                if let Some(component) = dep.component.as_mut() {
                    let _ = component.queue_room_message_from(
                        owner,
                        crate::script_init::RoomMessage {
                            id: activate,
                            parameters: Default::default(),
                        },
                    );
                    queued = true;
                }
            }
        }
        if !queued && !pull_retained {
            self.retire_projectile_controller(wire);
        }
        termination_queued
    }

    pub fn retire_projectile_controller(&mut self, wire: u32) {
        if self.remove_deployable_entity(wire).is_some() {
            Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(wire);
            self.events_mut().retired_enemies.push(wire);
        }
    }

    pub fn scripted_projectile_positions(
        &self,
    ) -> impl Iterator<Item = (u32, u32, ProjectileToken, Vec3)> + '_ {
        self.iter_deployables().filter_map(|(wire, dep)| {
            Some((wire, dep.owner, dep.native_projectile_token?, dep.position))
        })
    }

    /// A stopped controller can receive a zero-velocity native position state.
    /// Moving native flights still own their launch motion.
    pub fn settled_scripted_projectile_positions(
        &self,
    ) -> impl Iterator<Item = (u32, u32, ProjectileToken, Vec3, Vec3)> + '_ {
        self.iter_deployables().filter_map(|(wire, dep)| {
            if !dep.projectile_controller_stopped {
                return None;
            }
            Some((
                wire,
                dep.owner,
                dep.native_projectile_token?,
                dep.position,
                dep.projectile_velocity,
            ))
        })
    }

    pub fn projectile_script_binding(&self, entity: u32) -> Option<(u32, ProjectileToken, Vec3)> {
        let dep = self.deployable(entity)?;
        Some((dep.owner, dep.native_projectile_token?, dep.position))
    }

    /// Scripted companions (pets) present their authored visual roots to every
    /// peer, independent of the persistent-projectile catalog: a summoned
    /// character's create record registers it as a tracked scene entity, and
    /// this projection feeds its StateScript stream to the delivery loop the
    /// same way tracked bots are presented. A pet whose script has not finished
    /// initializing still presents its deliverable branches: any top-level
    /// branch whose ancestor chain carries no blocking diagnostic.
    pub fn summoned_character_projections(
        &self,
    ) -> impl Iterator<
        Item = (
            crate::script_snapshot_wire::SceneProjection<'_>,
            Option<Vec<u16>>,
        ),
    > + '_ {
        let graphs = self
            .config()
            .script_graphs
            .as_ref()
            .map(|(g, _)| g.as_ref());
        let codecs = self.config().script_codecs.as_deref();
        self.iter_pets().filter_map(move |(_, pet)| {
            let (graphs, codecs) = graphs.zip(codecs)?;
            // The mover, model controls and weapon are independent scripts on
            // the same actor. Keep complete branches when a utility root
            // lacks a server observation.
            let snapshot = pet.component.as_ref()?.snapshot()?;
            let selected = if snapshot.initialization_complete() {
                None
            } else {
                let mut ids = Vec::new();
                for &id in snapshot.instances.keys() {
                    let mut ancestor = Some(id);
                    while let Some(current) = ancestor {
                        let branch = snapshot.instances.get(&current)?;
                        if branch.is_server_only()
                            || graphs.graph(branch.graph).is_none_or(|graph| {
                                snapshot.diagnostics.iter().any(|d| {
                                    d.site.instance == current
                                        && crate::script_snapshot_wire::SnapshotEncoder::
                                            scene_diagnostic_blocks(graph, d)
                                })
                            })
                        {
                            break;
                        }
                        ancestor = branch.parent.map(|parent| parent.0);
                    }
                    if ancestor.is_none() {
                        ids.push(id);
                    }
                }
                if ids.is_empty() {
                    return None;
                }
                Some(ids)
            };
            Some((
                crate::script_snapshot_wire::SceneProjection {
                    snapshot,
                    encoder: crate::script_snapshot_wire::SnapshotEncoder::new(graphs, codecs),
                },
                selected,
            ))
        })
    }

    pub fn projectile_actor_projections(
        &self,
    ) -> impl Iterator<
        Item = (
            crate::script_snapshot_wire::SceneProjection<'_>,
            Option<u16>,
        ),
    > {
        let graphs = self
            .config()
            .script_graphs
            .as_ref()
            .map(|(g, _)| g.as_ref());
        let codecs = self.config().script_codecs.as_deref();
        self.iter_deployables().filter_map(move |(_, deployable)| {
            let (graphs, codecs) = graphs.zip(codecs)?;
            let definition = graphs.persistent_projectile(deployable.definition)?;
            let scripted = definition.components.contains("STUStatescriptComponent");
            if !scripted
                && deployable.native_projectile_token.is_none()
                && deployable.pull.is_none()
            {
                return None;
            }
            let snapshot = deployable.component.as_ref()?.snapshot()?;
            let root = if deployable.native_projectile_token.is_none()
                && snapshot.initialization_complete()
            {
                None
            } else {
                let primary = definition.graphs.first().and_then(|binding| binding.graph);
                let (&id, _) = snapshot.instances.iter().find(|(id, inst)| {
                    primary.is_none_or(|primary| inst.graph == primary)
                        && inst.parent.is_none()
                        && !snapshot.diagnostics.iter().any(|d| {
                            d.site.instance == **id
                                && d.issue != crate::script_init::Issue::ObservationUnavailable
                        })
                })?;
                Some(id)
            };
            Some((
                crate::script_snapshot_wire::SceneProjection {
                    snapshot,
                    encoder: crate::script_snapshot_wire::SnapshotEncoder::new(graphs, codecs),
                },
                root,
            ))
        })
    }
}
