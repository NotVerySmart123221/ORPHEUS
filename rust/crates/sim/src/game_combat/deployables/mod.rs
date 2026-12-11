//! Generic room-authoritative pets (`STUStatescriptStatePet`) and projectile
//! impact deployables (`ImpactSpawn` / `m_49CBA3BC`) driven directly by retail
//! 1.74 entity definitions and StateScript graphs.

pub(super) use super::{BotState, DuplicateStateComponent, PlayerBodyState, SoulAnchorComponent};

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

mod amplification;
mod proximity;
mod receivers;
mod remote_control;

use bevy_ecs::entity::Entity;
use serde_json::Value as Json;

use super::{RoomScriptRequest, RoomSimulation, RoomSpatialFrame, Stun, Vec3};
use crate::{
    game_body::yaw_rotation,
    game_projectiles::ImpactSpawn,
    match_scene::{HERO_BIT, team_filter_component},
    script_expr::{self, EmptyContext, valid_entity},
    script_graph::{GraphStore, asset_guid, graph_asset_index},
    script_init::{Component, MAX_INIT_WORK, PlayScript, ReportedShot, Root, Site},
    script_wire::{Value, Variables},
    vitals::{Death, Vitals},
    world::{Create, EntityUpdate, Movement, Operation},
};

const FIRST_PET_WIRE: u32 = 0xc008_0000;
const PET_WIRE_SPAN: u32 = 0x0008_0000;
const FIRST_DEPLOYABLE_WIRE: u32 = 0xc010_0000;
const DEPLOYABLE_WIRE_SPAN: u32 = 0x0008_0000;
const MAX_DEPLOYABLES_PER_OWNER: usize = 24;
const SCRIPTLESS_DEPLOYABLE_TICKS: u32 = 62 * 20; // 20s default lifetime when no script expires it
const SCRIPTED_DEPLOYABLE_MAX_TICKS: u32 = 62 * 600; // 10m safety cap so permanent deployables stay active until destroyed/replaced
const STUN_DURATION_VAR: u64 = 0x0d80_0000_0000_00d7;

static NEXT_PET_WIRE: AtomicU32 = AtomicU32::new(0);
static NEXT_DEPLOYABLE_WIRE: AtomicU32 = AtomicU32::new(0);

pub fn next_pet_wire_id() -> u32 {
    let seq = NEXT_PET_WIRE.fetch_add(1, Ordering::Relaxed) % PET_WIRE_SPAN;
    FIRST_PET_WIRE | seq
}

pub(super) fn next_deployable_wire_id() -> u32 {
    let seq = NEXT_DEPLOYABLE_WIRE.fetch_add(1, Ordering::Relaxed) % DEPLOYABLE_WIRE_SPAN;
    FIRST_DEPLOYABLE_WIRE | seq
}

/// Extract an authored stun duration in simulation ticks from a `PlayScript`
/// invocation targeting a stun control graph declaring `STUN_DURATION_VAR`.
pub fn extract_play_script_stun_ticks(graphs: &GraphStore, request: &PlayScript) -> Option<u32> {
    let entries = graphs
        .graph(request.graph)?
        .fields
        .get("m_publicSchema")?
        .get("m_entries")?
        .as_array()?;
    let schema_row = entries
        .iter()
        .find(|row| row.get("m_0D09D2D9").and_then(asset_guid) == Some(STUN_DURATION_VAR))?;
    let override_seconds = request
        .overrides
        .iter()
        .find(|(id, _)| *id == STUN_DURATION_VAR)
        .and_then(|(_, val)| match *val {
            Value::Float(v) => Some(v),
            Value::Integer(v) => Some(v as f64),
            _ => None,
        });
    let seconds = override_seconds.or_else(|| {
        let val = script_expr::evaluate(schema_row.get("m_value")?, &mut EmptyContext).ok()?;
        match val {
            Value::Float(v) => Some(v),
            Value::Integer(v) => Some(v as f64),
            _ => None,
        }
    })?;
    Stun::from_seconds(seconds).map(|stun| stun.ticks)
}

#[derive(Clone)]
pub struct BarrierProbeEntry {
    pub(super) wire: u32,
    pub(super) is_pet: bool,
    pub(super) team: u8,
    pub(super) solid_wall: bool,
    pub(super) attached_barrier: bool,
    pub(super) has_proximity: bool,
    pub(super) max_health: f64,
    pub(super) position: Vec3,
    pub(super) yaw: i32,
    pub(super) local_offset: Option<Vec3>,
    pub(super) receiver: Option<Arc<receivers::ReceiverShape>>,
}

#[derive(bevy_ecs::component::Component)]
pub(super) struct RoomPet {
    pub(super) owner: u32,
    pub(super) authored_owner: Option<u32>,
    pub(super) owner_component: bool,
    pub(super) ecs_entity: Entity,
    pub(super) team: u8,
    pub(super) definition: u64,
    pub(super) attach: Option<u32>,
    pub(super) local_offset: Option<Vec3>,
    pub(super) position: Vec3,
    pub(super) velocity: Vec3,
    pub(super) yaw: i32,
    pub(super) vitals: Option<Vitals>,
    pub(super) create_components: (bool, bool),
    pub(super) published_movement: bool,
    pub(super) hidden_by_script: bool,
    /// Solid world obstacle (e.g. Mei Ice Wall pillar) that blocks movement & shots for both teams.
    pub(super) solid_wall: bool,
    /// Optional parent pet wire ID for multi-pillar structures (e.g. Mei Ice Wall flanks).
    pub(super) parent_pet: Option<u32>,
    /// Autonomous combat turret / companion (Torbj枚rn Turret / Ashe B.O.B.) fire cooldown in ticks.
    pub(super) ai_fire_cooldown: u16,
    /// Opening charge ticks remaining for high-HP autonomous companions (B.O.B.).
    pub(super) charge_ticks: u16,
    pub(super) receiver: Option<Arc<receivers::ReceiverShape>>,
    pub(super) control_mover: Option<crate::mover::Mover>,
    pub(super) component: Option<Component>,
}

impl RoomPet {
    pub(in crate::game_combat) fn pet_owner(&self) -> Option<u32> {
        self.owner_component
            .then_some(self.authored_owner.unwrap_or(self.owner))
    }

    fn observe_script_hidden(&mut self, hidden: bool) {
        if self.hidden_by_script && !hidden && self.attach.is_none() {
            self.published_movement = true;
        }
        self.hidden_by_script = hidden;
    }
}

fn resolve_entity_vitals(
    graphs: Option<&GraphStore>,
    definition: u64,
    max_health: Option<f64>,
) -> (Option<Vitals>, bool) {
    if let Some(pools) = graphs
        .and_then(|g| {
            g.entity_body(definition)
                .or_else(|| g.bodies().get(&definition))
        })
        .and_then(|body| {
            crate::game_pools::authored_pools(graphs?, body)
                .ok()
                .flatten()
        })
        .filter(|pools| pools.total() > 0.0)
    {
        return (Some(pools.vitals()), true);
    }
    (
        max_health
            .filter(|hp| hp.is_finite() && *hp > 0.0)
            .map(|hp| Vitals::new(hp, 0.0, 0.0)),
        false,
    )
}

impl RoomSimulation {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_entity_vm_ecs(
        &mut self,
        ecs_entity: Entity,
        graphs: Arc<GraphStore>,
        mode: u64,
        entity: u32,
        owner: u32,
        team: u8,
        definition: u64,
        position: Vec3,
        tick: u32,
        spatial_frame: Option<Arc<RoomSpatialFrame>>,
        extra_graph: Option<u64>,
        allow_empty: bool,
    ) -> Option<Component> {
        let mut graph_ids = Vec::new();
        let body_opt = graphs
            .entity_body(definition)
            .or_else(|| graphs.bodies().get(&definition));
        let mut has_script_comp = false;
        let mut hero = 0u64;
        if let Some(body) = body_opt {
            has_script_comp = body.components.contains("STUStatescriptComponent");
            if let Some(h) = body.hero.as_deref().and_then(orpheus_core::parse_guid) {
                hero = h;
            }
            for binding in &body.graphs {
                if let Some(gid) = binding.graph {
                    if graphs.graph(gid).is_some() && !graph_ids.contains(&gid) {
                        graph_ids.push(gid);
                    }
                }
            }
        } else if let Some(proj) = graphs.persistent_projectile(definition) {
            has_script_comp = proj.components.contains("STUStatescriptComponent");
            for binding in &proj.graphs {
                if let Some(gid) = binding.graph {
                    if graphs.graph(gid).is_some() && !graph_ids.contains(&gid) {
                        graph_ids.push(gid);
                    }
                }
            }
        }
        if hero == 0 {
            hero = self
                .actors_index()
                .players_by_wire
                .get(&owner)
                .and_then(|&e| self.world.get::<PlayerBodyState>(e))
                .map(|p| p.hero)
                .or_else(|| {
                    self.actors_index()
                        .by_wire
                        .get(&owner)
                        .and_then(|&e| self.world.get::<BotState>(e))
                        .map(|b| b.bot.spawn.hero)
                })
                .unwrap_or(0);
        }
        if let Some(extra) = extra_graph.and_then(graph_asset_index) {
            if graphs.graph(extra).is_some() && !graph_ids.contains(&extra) {
                graph_ids.push(extra);
            }
        }
        if graph_ids.is_empty() && !has_script_comp && !allow_empty {
            return None;
        }
        let roots: Vec<Root> = graph_ids
            .into_iter()
            .enumerate()
            .map(|(idx, gid)| Root::new((idx + 1) as u16, gid))
            .collect();
        let mut env =
            crate::room_script_world::components::ScriptEnvResource::new(Arc::clone(&graphs), mode);
        env.spatial_frame = spatial_frame;
        env.frame = tick;
        env.free_for_all = self.config().free_for_all;
        self.world.insert_resource(env);
        // An on-demand start must not reset the room's authoritative components
        // for an entity that was already admitted (its script subject, pose
        // and synced vitals survive from the spawn).
        if self
            .world
            .get::<crate::room_script_world::components::ScriptSubjectComponent>(ecs_entity)
            .is_none()
        {
            self.world.entity_mut(ecs_entity).insert((
                crate::room_script_world::components::ScriptSubjectComponent {
                    entity,
                    controller: 0,
                    owner,
                    hero,
                    body_definition: definition,
                    team: Some(team),
                    body_filter: 0,
                    pool_types_known: true,
                    dead: false,
                    placement_graphs: Vec::new(),
                    admits_velocity_ops: false,
                    admits_generic_runtime: true,
                    admits_generic_beam: true,
                    admits_dynamic_rigid_bodies_query: false,
                    admits_local_command_query: false,
                    in_transfer_startup: false,
                    controller_on_fire: false,
                    voice_variant_counter: 0,
                    voice_cooldowns: std::collections::BTreeMap::new(),
                },
                crate::room_script_world::components::ScriptPoseComponent {
                    position,
                    ..Default::default()
                },
                crate::room_script_world::components::ScriptVitalsComponent {
                    vitals: Vitals::new(0.0, 0.0, 0.0),
                    death_source: None,
                },
                crate::room_script_world::components::ScriptRequestsOutboxComponent::default(),
            ));
        }
        if self
            .world
            .get::<crate::room_script_world::components::ScriptTagsAndModsComponent>(ecs_entity)
            .is_none()
        {
            self.world.entity_mut(ecs_entity).insert(
                crate::room_script_world::components::ScriptTagsAndModsComponent::default(),
            );
        }
        let mut host = crate::room_script_world::RoomScriptWorld::new(&mut self.world, ecs_entity);
        Component::start_with_public_schema(
            graphs,
            entity,
            Variables::new(),
            roots,
            tick,
            &mut host,
            MAX_INIT_WORK,
        )
        .ok()
    }

    /// A summoned pet whose body declares no authored script roots keeps no VM
    /// at spawn; a later play on the entity starts one on demand so the script
    /// still lands, mirroring the shared placement probe flow in 104319.
    pub(in crate::game_combat) fn start_pet_vm_on_demand(
        &mut self,
        wire: u32,
    ) -> Option<Component> {
        let &ecs_entity = self.actors_index().pet_entities.get(&wire)?;
        let (owner, team, definition, position) = {
            let pet = self.world.get::<RoomPet>(ecs_entity)?;
            (pet.owner, pet.team, pet.definition, pet.position)
        };
        let tick = self
            .world
            .get_resource::<crate::room_script_world::components::ScriptEnvResource>()
            .map_or(0, |env| env.frame);
        let (graphs, mode) = self.deployable_graphs()?;
        let spatial_frame = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, frame)| Arc::clone(frame));
        self.start_entity_vm_ecs(
            ecs_entity,
            graphs,
            mode,
            wire,
            owner,
            team,
            definition,
            position,
            tick,
            spatial_frame,
            None,
            true,
        )
    }
}

/// CASC-derived (`0x003` entity blueprint) support for Mirror components:
/// `(has_target_tag_filter_26, has_health_51)`.
///
/// Queries `GraphStore::entity_mirror_components` derived directly from retail
/// 1.74 `.003` STU definitions so every barrier, turret, wall, and companion
/// gets exact retail component admission without hardcoded GUID tables.
fn resolve_entity_mirror_components(
    graphs: Option<&GraphStore>,
    definition: u64,
    authored_body_vitals: bool,
) -> (bool, bool) {
    if authored_body_vitals {
        return (true, true);
    }
    graphs
        .and_then(|g| g.entity_mirror_components(definition))
        .unwrap_or((false, false))
}

#[allow(clippy::too_many_arguments)]
fn entity_create_update(
    wire: u32,
    team: u8,
    actor_flags: u64,
    definition: u64,
    attach: Option<u32>,
    position: Vec3,
    yaw: i32,
    local_offset: Option<Vec3>,
    vitals: Option<&Vitals>,
    supported: (bool, bool),
) -> Option<EntityUpdate> {
    entity_create_update_ext(
        wire,
        team,
        actor_flags,
        definition,
        attach,
        position,
        yaw,
        local_offset,
        vitals,
        supported,
        None,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn entity_create_update_ext(
    wire: u32,
    team: u8,
    actor_flags: u64,
    definition: u64,
    attach: Option<u32>,
    position: Vec3,
    yaw: i32,
    local_offset: Option<Vec3>,
    vitals: Option<&Vitals>,
    supported: (bool, bool),
    pet_owner: Option<u32>,
    with_movement: bool,
) -> Option<EntityUpdate> {
    if definition >> 48 != 0x0400 || !position.into_iter().all(f64::is_finite) {
        return None;
    }
    let mut components = Vec::new();
    let (has_filter_26, has_health_51) = supported;
    if has_filter_26 {
        components.push(team_filter_component(team, actor_flags).ok()?);
    }
    if has_health_51 {
        if let Some(vitals) = vitals {
            components.push(vitals.component());
        }
    }
    if let Some(owner) = pet_owner.filter(|&e| e == 0 || valid_entity(e)) {
        components.push(crate::world::Component {
            index: 72,
            fields: vec![Some(crate::world::ComponentValue::Entity(owner))],
        });
    }
    let mut create = Create::new(definition, components);
    let mut update_movement = None;
    if let Some(parent) = attach {
        create.movement_parent = Some(parent);
        let offset = local_offset
            .filter(|v| v.iter().all(|a| a.is_finite()))
            .unwrap_or([0.0; 3]);
        // Attached pets (e.g. Reinhardt/Brigitte barriers) use local transforms
        // relative to `movement_parent`: setting world `yaw` here double-rotates
        // the shield (180掳 backwards when facing South).
        create.position = offset.map(|v| v as f32);
        create.rotation = [0.0, 0.0, 0.0, 1.0];
        create.movement = Some(Movement {
            flags: 0,
            position: offset,
            yaw: 0,
            ..Movement::default()
        });
    } else {
        create.position = position.map(|v| v as f32);
        create.rotation = yaw_rotation(f64::from(yaw));
        if with_movement {
            update_movement = Some(Movement {
                flags: 0,
                position,
                yaw,
                ..Movement::default()
            });
        }
    }
    Some(EntityUpdate {
        entity: wire,
        operation: Some(Operation::Create(Box::new(create))),
        movement: update_movement,
        ..EntityUpdate::default()
    })
}

fn take_entity_health(wire: u32, vitals: &mut Vitals, wire_vitals: bool) -> Option<EntityUpdate> {
    if !wire_vitals {
        vitals.clear_changed();
        return None;
    }
    let health = vitals.take_cumulative_update()?;
    Some(EntityUpdate {
        entity: wire,
        operation: Some(Operation::Update(vec![health])),
        ..EntityUpdate::default()
    })
}

#[derive(bevy_ecs::component::Component)]
pub(super) struct RoomDeployable {
    pub(super) owner: u32,
    pub(super) ecs_entity: Entity,
    pub(super) team: u8,
    pub(super) definition: u64,
    pub(super) position: Vec3,
    pub(super) yaw: i32,
    pub(super) vitals: Option<Vitals>,
    create_components: (bool, bool),
    pub(super) has_pet_owner: bool,
    has_projectile_visual: bool,
    proximity: Option<proximity::Proximity>,
    spawned_tick: u32,
    max_ticks: u32,
    armed_effects: Option<crate::script_snapshot_wire::ArmingEffects>,
    observer_baseline: Option<crate::script_snapshot_wire::StaticSceneBaseline>,
    pub(super) receiver: Option<Arc<receivers::ReceiverShape>>,
    pub(super) native_projectile_token: Option<crate::game_projectiles::ProjectileToken>,
    pub(super) projectile_controller_stopped: bool,
    pub(super) projectile_velocity: Vec3,
    pub(super) pull: Option<super::projectile_controllers::FlightPull>,
    pub(super) component: Option<Component>,
}

impl RoomDeployable {
    fn is_expired(&self, tick: u32) -> bool {
        if self.vitals.as_ref().is_some_and(|v| v.death().is_some()) {
            return true;
        }
        if tick.saturating_sub(self.spawned_tick) >= self.max_ticks {
            return true;
        }
        if self.pull.is_some() {
            return false;
        }
        if let Some(component) = &self.component {
            match component.snapshot() {
                None => return true,
                Some(snapshot) => {
                    let any_active = snapshot
                        .instances
                        .values()
                        .any(|inst| inst.states.values().any(|state| state.active));
                    if !any_active && tick > self.spawned_tick.saturating_add(4) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

impl RoomSimulation {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_scripted_projectile_actor(
        &mut self,
        owner: u32,
        team: u8,
        definition: u64,
        position: Vec3,
        velocity: Vec3,
        yaw: i32,
        tick: u32,
        token: crate::game_projectiles::ProjectileToken,
        pull: Option<super::projectile_controllers::FlightPull>,
    ) -> Option<u32> {
        let wire = next_deployable_wire_id();
        let ecs_entity = self.world.spawn_empty().id();
        let component = if let Some((graphs, mode)) = self.deployable_graphs() {
            let spatial_frame = self
                .spatial()
                .spatial_frame
                .as_ref()
                .map(|(_, f)| Arc::clone(f));
            self.start_entity_vm_ecs(
                ecs_entity,
                graphs,
                mode,
                wire,
                owner,
                team,
                definition,
                position,
                tick,
                spatial_frame,
                None,
                false,
            )
        } else {
            None
        };
        let max_ticks = if component.is_some() {
            SCRIPTED_DEPLOYABLE_MAX_TICKS
        } else {
            SCRIPTLESS_DEPLOYABLE_TICKS
        };
        self.insert_deployable_entity(
            wire,
            RoomDeployable {
                owner,
                ecs_entity,
                team,
                definition,
                position,
                yaw,
                vitals: None,
                create_components: (false, false),
                has_pet_owner: false,
                has_projectile_visual: false,
                proximity: None,
                spawned_tick: tick,
                max_ticks,
                armed_effects: None,
                observer_baseline: None,
                receiver: None,
                native_projectile_token: Some(token),
                projectile_controller_stopped: false,
                projectile_velocity: velocity,
                pull,
                component,
            },
        );
        Some(wire)
    }
}

#[cfg(test)]
mod owner_wire;
mod spawning;
mod stepping;
#[cfg(test)]
mod tests;

fn queue_deployable_volley_hits(
    component: &Component,
    host: &mut crate::room_script_world::RoomScriptWorld<'_>,
    shots: &[ReportedShot],
    tick: u32,
) {
    let Some(frame) = host
        .world
        .get_resource::<crate::room_script_world::components::ScriptEnvResource>()
        .and_then(|env| env.spatial_frame.clone())
    else {
        return;
    };
    let Some((wire_entity, owner, team)) = host
        .world
        .get::<crate::room_script_world::components::ScriptSubjectComponent>(host.subject)
        .map(|s| (s.entity, s.owner, s.team))
    else {
        return;
    };
    let Some(position) = host
        .world
        .get::<crate::room_script_world::components::ScriptPoseComponent>(host.subject)
        .map(|p| p.position)
    else {
        return;
    };
    let origin = [position[0], position[1] + 0.85, position[2]];
    for report in shots {
        let shot = report.event;
        let Some(node) = component.shot_node(&shot) else {
            continue;
        };
        let amount = node
            .field("m_6396149F")
            .and_then(|v| v.get("m_modifyHealth"))
            .and_then(|v| v.get("m_amount"))
            .or_else(|| node.field("m_modifyHealth").and_then(|v| v.get("m_amount")))
            .and_then(|expr| component.evaluate_shot_config(&shot, expr, host).ok())
            .and_then(|v| match v {
                Value::Float(n) if n.is_finite() => Some(n),
                Value::Integer(n) => Some(n as f64),
                _ => None,
            })
            .unwrap_or(0.0);
        if amount == 0.0 {
            continue;
        }
        let max_range = node
            .field("m_range")
            .or_else(|| node.field("m_244723D6"))
            .and_then(|expr| component.evaluate_shot_config(&shot, expr, host).ok())
            .and_then(|v| match v {
                Value::Float(n) if n.is_finite() && n > 0.0 => Some(n),
                Value::Integer(n) if n > 0 => Some(n as f64),
                _ => None,
            })
            .unwrap_or(40.0);
        let filter = node.field("m_filter");
        let team_mode = filter
            .and_then(|f| f.get("m_66747E7D"))
            .and_then(Json::as_u64)
            .unwrap_or(0);
        let hostile_flag = filter
            .and_then(|f| f.get("m_89831602"))
            .and_then(Json::as_u64)
            .unwrap_or(0);
        let site = Site {
            entity: wire_entity,
            instance: shot.instance,
            graph: shot.graph,
            node: Some(shot.raw_state),
        };
        let mut best: Option<(f64, u32)> = None;
        for candidate in frame.candidates() {
            if candidate.entity == wire_entity || candidate.entity == owner {
                continue;
            }
            let team_ok = match (team_mode, hostile_flag) {
                (1, 0) => candidate.team == team,
                (2, _) | (_, 1) => candidate.team != team,
                _ if amount > 0.0 => candidate.team == team,
                _ => candidate.team != team,
            };
            if !team_ok {
                continue;
            }
            let target_pos = [
                candidate.position[0],
                candidate.position[1] + 1.0,
                candidate.position[2],
            ];
            let dx = target_pos[0] - origin[0];
            let dy = target_pos[1] - origin[1];
            let dz = target_pos[2] - origin[2];
            let dist = dx.hypot(dy).hypot(dz);
            if dist <= 1e-4 || dist > max_range {
                continue;
            }
            if best.is_some_and(|(prev, _)| dist >= prev) {
                continue;
            }
            let dir = [dx / dist, dy / dist, dz / dist];
            if let Some(Some(hit)) = frame.ray_cast(site, tick, origin, dir, dist) {
                if hit.distance + 0.35 < dist {
                    continue;
                }
            }
            best = Some((dist, candidate.entity));
        }
        if let Some((_, target)) = best {
            if let Some(mut outbox) =
                host.world
                    .get_mut::<crate::room_script_world::components::ScriptRequestsOutboxComponent>(
                        host.subject,
                    )
            {
                if amount < 0.0 {
                    let _ = outbox.script_requests.queue_contact_damage(
                        &frame,
                        tick,
                        -amount,
                        &[(target, None)],
                    );
                } else {
                    let _ = outbox.script_requests.queue_health(&frame, target, amount);
                }
            }
        }
    }
}
