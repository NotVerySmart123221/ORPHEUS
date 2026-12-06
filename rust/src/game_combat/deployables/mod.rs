//! Generic room-authoritative pets (`STUStatescriptStatePet`) and projectile
//! impact deployables (`ImpactSpawn` / `m_49CBA3BC`) driven directly by retail
//! 1.74 entity definitions and StateScript graphs.

pub(super) use super::{BotState, DuplicateState, PlayerBodyState, SelfDestructBomb, SoulAnchor};

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

mod proximity;

use bevy_ecs::entity::Entity;
use serde_json::Value as Json;

use super::{RoomScriptRequest, RoomScriptRequests, RoomSimulation, RoomSpatialFrame, Stun, Vec3};
use crate::{
    game_body::yaw_rotation,
    game_projectiles::ImpactSpawn,
    match_scene::{HERO_BIT, team_filter_component},
    script_expr::{self, EmptyContext, EntityRelation, valid_entity},
    script_graph::{GraphStore, asset_guid, graph_asset_index},
    script_init::{Component, MAX_INIT_WORK, PlayScript, ReportedShot, RoomMessage, Root, Site},
    script_wire::{Value, Variables},
    vitals::{Death, Vitals},
    world::{Create, EntityUpdate, GAME_MODE_ENTITY, Movement, Operation},
};

const FIRST_PET_WIRE: u32 = 0xc008_0000;
const PET_WIRE_SPAN: u32 = 0x0008_0000;
const FIRST_DEPLOYABLE_WIRE: u32 = 0xc010_0000;
const DEPLOYABLE_WIRE_SPAN: u32 = 0x0008_0000;
const MAX_DEPLOYABLES_PER_OWNER: usize = 24;
const SCRIPTLESS_DEPLOYABLE_TICKS: u32 = 62 * 20; // 20s default lifetime when no script expires it
const SCRIPTED_DEPLOYABLE_MAX_TICKS: u32 = 62 * 600; // 10m safety cap so permanent deployables stay active until destroyed/replaced
const SHARED_STUN_GRAPH: u32 = 0x224e;
const STUN_DURATION_VAR: u64 = 0x0d80_0000_0000_00d7;

static NEXT_PET_WIRE: AtomicU32 = AtomicU32::new(0);
static NEXT_DEPLOYABLE_WIRE: AtomicU32 = AtomicU32::new(0);

pub(crate) fn next_pet_wire_id() -> u32 {
    let seq = NEXT_PET_WIRE.fetch_add(1, Ordering::Relaxed) % PET_WIRE_SPAN;
    FIRST_PET_WIRE | seq
}

fn next_deployable_wire_id() -> u32 {
    let seq = NEXT_DEPLOYABLE_WIRE.fetch_add(1, Ordering::Relaxed) % DEPLOYABLE_WIRE_SPAN;
    FIRST_DEPLOYABLE_WIRE | seq
}

/// Extract an authored stun duration in simulation ticks from a `PlayScript`
/// invocation targeting the retail shared stun control graph (`0x224E`).
pub(crate) fn extract_play_script_stun_ticks(
    graphs: &GraphStore,
    request: &PlayScript,
) -> Option<u32> {
    if request.graph != SHARED_STUN_GRAPH {
        return None;
    }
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
        let entries = graphs
            .graph(SHARED_STUN_GRAPH)?
            .fields
            .get("m_publicSchema")?
            .get("m_entries")?
            .as_array()?;
        let row = entries
            .iter()
            .find(|row| row.get("m_0D09D2D9").and_then(asset_guid) == Some(STUN_DURATION_VAR))?;
        let val = script_expr::evaluate(row.get("m_value")?, &mut EmptyContext).ok()?;
        match val {
            Value::Float(v) => Some(v),
            Value::Integer(v) => Some(v as f64),
            _ => None,
        }
    })?;
    Stun::from_seconds(seconds).map(|stun| stun.ticks)
}

#[derive(Clone, Copy)]
pub(in crate::game_combat) struct BarrierProbeEntry {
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
}

#[derive(bevy_ecs::component::Component)]
pub(super) struct RoomPet {
    pub(super) owner: u32,
    pub(super) ecs_entity: Entity,
    pub(super) team: u8,
    pub(super) definition: u64,
    pub(super) attach: Option<u32>,
    pub(super) local_offset: Option<Vec3>,
    pub(super) position: Vec3,
    pub(super) yaw: i32,
    pub(super) vitals: Option<Vitals>,
    pub(super) create_components: (bool, bool),
    pub(super) published_movement: bool,
    /// Solid world obstacle (e.g. Mei Ice Wall pillar) that blocks movement & shots for both teams.
    pub(super) solid_wall: bool,
    /// Optional parent pet wire ID for multi-pillar structures (e.g. Mei Ice Wall flanks).
    pub(super) parent_pet: Option<u32>,
    /// Autonomous combat turret / companion (Torbjörn Turret / Ashe B.O.B.) fire cooldown in ticks.
    pub(super) ai_fire_cooldown: u16,
    /// Opening charge ticks remaining for high-HP autonomous companions (B.O.B.).
    pub(super) charge_ticks: u16,
    pub(super) component: Option<Component>,
    pub(super) world: Option<DeployableWorld>,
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

#[allow(clippy::too_many_arguments)]
fn start_entity_vm(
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
) -> (Option<Component>, Option<DeployableWorld>) {
    let mut graph_ids = Vec::new();
    if let Some(body) = graphs
        .entity_body(definition)
        .or_else(|| graphs.bodies().get(&definition))
    {
        for binding in &body.graphs {
            if let Some(gid) = binding.graph {
                if graphs.graph(gid).is_some() && !graph_ids.contains(&gid) {
                    graph_ids.push(gid);
                }
            }
        }
    }
    if let Some(extra) = extra_graph.and_then(graph_asset_index) {
        if graphs.graph(extra).is_some() && !graph_ids.contains(&extra) {
            graph_ids.push(extra);
        }
    }
    if graph_ids.is_empty() {
        return (None, None);
    }
    let roots: Vec<Root> = graph_ids
        .into_iter()
        .enumerate()
        .map(|(idx, gid)| Root::new((idx + 1) as u16, gid))
        .collect();
    let mut world = DeployableWorld {
        graphs: Arc::clone(&graphs),
        mode,
        entity,
        owner,
        team,
        definition,
        position,
        tick,
        spatial_frame,
        script_requests: RoomScriptRequests::default(),
    };
    let started = Component::start_with_public_schema(
        graphs,
        entity,
        Variables::new(),
        roots,
        tick,
        &mut super::SceneScriptWorld::deployable(&mut world),
        MAX_INIT_WORK,
    );
    match started {
        Ok(started) => (Some(started), Some(world)),
        Err(_) => (None, None),
    }
}

/// CASC-verified (`0x0400` entity blueprint) support for Mirror components:
/// `(has_target_tag_filter_26, has_health_51)`.
///
/// Only entities verified to carry these components in retail 1.74 CASC may
/// receive them on `Create` so we never trigger a Mirror deserialization crash
/// while ensuring all barriers, turrets, and companions receive friendly blue
/// team coloring (component 26) and health bars (component 51).
fn casc_verified_entity_components(definition: u64, authored_body_vitals: bool) -> (bool, bool) {
    if authored_body_vitals {
        return (true, true);
    }
    match definition {
        // Barriers & destructible turrets/companions verified with STUTargetTagComponent + STUHealthComponent:
        0x0400_0000_0000_011a // Reinhardt Barrier Field
        | 0x0400_0000_0000_2284 // Brigitte Barrier Shield
        | 0x0400_0000_0000_2d25 // Sigma Experimental Barrier
        | 0x0400_0000_0000_26b0 // Symmetra Photon Barrier
        | 0x0400_0000_0000_1941 // Barrier / Shield Pet
        | 0x0400_0000_0000_03da // Torbjörn Turret
        | 0x0400_0000_0000_13f4 // Torbjörn Turret
        | 0x0400_0000_0000_0223 // Symmetra Pet / Teleporter
        | 0x0400_0000_0000_2533 // Ashe Dynamite
        => (true, true),
        // Entities verified with STUTargetTagComponent (26) only (no component 51):
        0x0400_0000_0000_090b // Mei Ice Wall
        | 0x0400_0000_0000_1846 // Orisa Barrier
        | 0x0400_0000_0000_2902 // Torbjörn Thrown Turret
        | 0x0400_0000_0000_2b61 // Ashe B.O.B.
        | 0x0400_0000_0000_3d10 // Companion Pet
        => (true, false),
        _ => (false, false),
    }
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
    if let Some(owner) = pet_owner.filter(|&e| valid_entity(e)) {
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
        // the shield (180° backwards when facing South).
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

pub(crate) struct DeployableWorld {
    graphs: Arc<GraphStore>,
    mode: u64,
    entity: u32,
    owner: u32,
    team: u8,
    definition: u64,
    position: Vec3,
    tick: u32,
    spatial_frame: Option<Arc<RoomSpatialFrame>>,
    script_requests: RoomScriptRequests,
}

impl DeployableWorld {
    pub(in crate::game_combat) fn graphs_ref(&self) -> &GraphStore {
        &self.graphs
    }

    pub(in crate::game_combat) fn mode_guid(&self) -> u64 {
        self.mode
    }

    pub(in crate::game_combat) fn spatial_frame_ref(&self) -> Option<&RoomSpatialFrame> {
        self.spatial_frame.as_deref()
    }

    pub(in crate::game_combat) fn admits_generic_player_runtime(&self, site: Site) -> bool {
        site.entity == self.entity
    }

    pub(in crate::game_combat) fn accepts_client_self_message(
        &self,
        site: Site,
        topic: u64,
    ) -> bool {
        site.entity == self.entity && !self.graphs.has_server_message_receiver(topic)
    }

    pub(in crate::game_combat) fn entity_variable(&self, entity: u32, id: u32) -> Option<Value> {
        if entity == GAME_MODE_ENTITY {
            return self
                .graphs
                .mode_variables(self.mode)
                .map(|variables| variables.get(&id).copied().map_or(Value::Null, Value::from));
        }
        None
    }

    pub(in crate::game_combat) fn known_position(&self, entity: u32) -> Option<[f64; 3]> {
        (entity == self.entity).then_some(self.position)
    }

    pub(in crate::game_combat) fn position(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity {
            return Some(self.position);
        }
        self.spatial_frame
            .as_deref()?
            .actor_pose(entity)
            .map(|(pos, _)| pos)
    }

    pub(in crate::game_combat) fn body_bone_point(
        &self,
        entity: u32,
        bone: u64,
        local: Vec3,
    ) -> Option<Vec3> {
        if let Some(frame) = self.spatial_frame.as_ref() {
            if frame.is_retired(entity) {
                return None;
            }
            if frame.actor_alive(entity) {
                return frame.actor_bone_point(&self.graphs, entity, bone, local);
            }
        }
        if entity != self.entity {
            return None;
        }
        let point = if bone == 0 {
            local
        } else {
            self.graphs
                .bone_reference_point(self.definition, 0, bone, local)?
        };
        // Before its first room frame only the spawn position is observable.
        crate::script_expr::body_space_point(self.position, None, point)
    }

    pub(in crate::game_combat) fn entity_exists(&self, entity: u32) -> Option<bool> {
        if entity == self.entity {
            return Some(true);
        }
        if entity == GAME_MODE_ENTITY {
            return Some(self.graphs.mode_variables(self.mode).is_some());
        }
        if valid_entity(entity)
            && self
                .spatial_frame
                .as_deref()
                .is_some_and(|frame| frame.candidates().iter().any(|c| c.entity == entity))
        {
            return Some(true);
        }
        None
    }

    pub(in crate::game_combat) fn entity_alive(&self, site: Site, entity: u32) -> bool {
        if site.entity != self.entity {
            return false;
        }
        entity == self.entity
            || self
                .spatial_frame
                .as_deref()
                .is_some_and(|frame| frame.candidates().iter().any(|c| c.entity == entity))
    }

    pub(in crate::game_combat) fn entity_team(&self, site: Site, entity: u32) -> Option<i8> {
        if site.entity != self.entity {
            return None;
        }
        if entity == self.entity {
            return i8::try_from(self.team).ok();
        }
        self.spatial_frame
            .as_deref()?
            .candidates()
            .iter()
            .find(|c| c.entity == entity)
            .and_then(|c| c.team)
            .and_then(|team| i8::try_from(team).ok())
    }

    pub(in crate::game_combat) fn entity_definition(&self, site: Site, entity: u32) -> Option<u64> {
        (site.entity == self.entity && entity == self.entity).then_some(self.definition)
    }

    pub(in crate::game_combat) fn related_entity(
        &self,
        site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        if site.entity != self.entity || entity != self.entity {
            return None;
        }
        match relation {
            EntityRelation::CreatorBody | EntityRelation::OwningController => Some(self.owner),
            _ => None,
        }
    }

    pub(in crate::game_combat) fn scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        if site.entity != self.entity || self.spatial_frame.is_none() {
            return None;
        }
        crate::entity_script_host::EntityScriptHost::decode_scene_filter_policy(filter, true)
    }

    pub(in crate::game_combat) fn tracked_targets(
        &self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        if site.entity != self.entity || !radius.is_finite() || radius < 0.0 {
            return None;
        }
        let frame = self.spatial_frame.as_deref()?;
        let base = if origin == 0 {
            [0.0; 3]
        } else if origin == self.entity {
            self.position
        } else {
            frame
                .actor_pose(origin)
                .map(|(p, _)| p)
                .unwrap_or(self.position)
        };
        let center = [
            base[0] + offset[0],
            base[1] + offset[1],
            base[2] + offset[2],
        ];
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let relation = match (team_mode, hostile_flag) {
            (1, 0) => 1u64,
            (2, _) | (_, 1) => 2u64,
            _ => 0u64,
        };
        let mut hits = Vec::new();
        for candidate in frame.candidates() {
            let team_ok = match relation {
                1 => candidate.team == Some(self.team),
                2 => candidate.team != Some(self.team),
                _ => true,
            };
            if !team_ok {
                continue;
            }
            let cap_r = 0.45;
            let cap_a = [
                candidate.position[0],
                candidate.position[1] + cap_r,
                candidate.position[2],
            ];
            let cap_b = [
                candidate.position[0],
                candidate.position[1] + 1.45,
                candidate.position[2],
            ];
            if crate::static_ray::segment_distance(center, cap_a, cap_b) <= radius + cap_r {
                hits.push(candidate.entity);
            }
        }
        Some(hits)
    }

    pub(in crate::game_combat) fn queue_health_change(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
    ) -> bool {
        self.queue_modify_health(site, target, delta, None)
    }

    pub(in crate::game_combat) fn queue_health_changes(
        &mut self,
        site: Site,
        changes: &[(u32, f64)],
    ) -> bool {
        if site.entity != self.entity {
            return false;
        }
        let mut any = false;
        for &(target, delta) in changes {
            any |= self.queue_modify_health(site, target, delta, None);
        }
        any
    }

    pub(in crate::game_combat) fn queue_modify_health(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
    ) -> bool {
        self.queue_modify_health_with_meta(
            site,
            target,
            delta,
            impulse,
            None,
            crate::script_init::HitTags::EMPTY,
        )
    }

    pub(in crate::game_combat) fn queue_modify_health_with_meta(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: crate::script_init::HitTags,
    ) -> bool {
        if site.entity != self.entity || !delta.is_finite() {
            return false;
        }
        let Some(frame) = self.spatial_frame.as_deref() else {
            return false;
        };
        if delta < 0.0 || (delta == 0.0 && impulse.is_some()) {
            self.script_requests.queue_contact_damage_with_meta(
                frame,
                self.tick,
                (-delta).max(0.0),
                loadout,
                tags,
                &[(target, impulse)],
            )
        } else if delta > 0.0 {
            self.script_requests.queue_health(frame, target, delta)
        } else {
            false
        }
    }

    pub(in crate::game_combat) fn queue_room_message(
        &mut self,
        site: Site,
        target: u32,
        message: RoomMessage,
    ) -> bool {
        site.entity == self.entity
            && self
                .spatial_frame
                .as_deref()
                .is_some_and(|frame| self.script_requests.queue_message(frame, target, message))
    }

    pub(in crate::game_combat) fn play_script(
        &mut self,
        site: Site,
        target: u32,
        request: PlayScript,
    ) -> bool {
        if site.entity != self.entity {
            return false;
        }
        if target != self.entity && valid_entity(target) {
            if let Some(ticks) = extract_play_script_stun_ticks(&self.graphs, &request) {
                if let Some(frame) = self.spatial_frame.as_deref() {
                    let _ = self.script_requests.queue_stun(frame, target, ticks);
                }
            }
        }
        self.graphs.is_client_only_graph(request.graph)
            || self.graphs.graph(request.graph).is_some()
    }

    pub(in crate::game_combat) fn forward(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity {
            if let Some(frame) = self.spatial_frame.as_deref() {
                if let Some(target) = frame.candidates().iter().find(|c| {
                    c.entity != self.entity && c.entity != self.owner && c.team != Some(self.team)
                }) {
                    let dx = target.position[0] - self.position[0];
                    let dy = (target.position[1] + 1.0) - (self.position[1] + 0.8);
                    let dz = target.position[2] - self.position[2];
                    let len = dx.hypot(dy).hypot(dz);
                    if len > 1e-4 {
                        return Some([dx / len, dy / len, dz / len]);
                    }
                }
            }
            return Some([0.0, 0.0, 1.0]);
        }
        let (_, [yaw, _]) = self.spatial_frame.as_deref()?.actor_pose(entity)?;
        Some(crate::entity_script_host::EntityScriptHost::packed_yaw_forward(yaw))
    }

    pub(in crate::game_combat) fn body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity {
            return Some([self.position[0], self.position[1] + 0.8, self.position[2]]);
        }
        self.spatial_frame.as_deref()?.actor_eye_position(entity)
    }

    pub(in crate::game_combat) fn body_health(
        &self,
        site: Site,
        pool: Option<crate::vitals::PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        self.spatial_frame
            .as_deref()?
            .actor_health(site.entity, pool, maximum)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::game_combat) fn cone_targets(
        &self,
        site: Site,
        origin_entity: u32,
        offset: [f64; 3],
        range: f64,
        half_angle_deg: f64,
        visible: bool,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        if site.entity != self.entity || !range.is_finite() || range <= 0.0 {
            return None;
        }
        let frame = self.spatial_frame.as_deref()?;
        let base = if origin_entity == 0 {
            [0.0; 3]
        } else if origin_entity == self.entity {
            self.position
        } else {
            frame
                .actor_pose(origin_entity)
                .map(|(p, _)| p)
                .unwrap_or(self.position)
        };
        let origin = [
            base[0] + offset[0],
            base[1] + offset[1],
            base[2] + offset[2],
        ];
        let direction = self.forward(self.entity).unwrap_or([0.0, 0.0, 1.0]);
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let min_dot = half_angle_deg.clamp(0.0, 180.0).to_radians().cos();
        let mut hits = Vec::new();
        for c in frame.candidates() {
            if c.entity == self.entity {
                continue;
            }
            let team_ok = match (team_mode, hostile_flag) {
                (1, 0) => c.team == Some(self.team),
                (2, _) | (_, 1) => c.team != Some(self.team),
                _ => true,
            };
            if !team_ok {
                continue;
            }
            let dx = c.position[0] - origin[0];
            let dy = (c.position[1] + 1.0) - origin[1];
            let dz = c.position[2] - origin[2];
            let dist = dx.hypot(dy).hypot(dz);
            if dist <= range && dist > 1e-5 {
                let dir = [dx / dist, dy / dist, dz / dist];
                let dot = dir[0] * direction[0] + dir[1] * direction[1] + dir[2] * direction[2];
                if dot >= min_dot {
                    if visible {
                        if let Some(Some(hit)) = frame.ray_cast(site, self.tick, origin, dir, dist)
                        {
                            if hit.distance + 0.35 < dist {
                                continue;
                            }
                        }
                    }
                    hits.push((dist, c.entity));
                }
            }
        }
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        Some(hits.into_iter().map(|(_, e)| e).collect())
    }

    pub(in crate::game_combat) fn generic_beam_contact(
        &self,
        site: Site,
        origin: Option<[f64; 3]>,
        direction: Option<[f64; 3]>,
        length: Option<f64>,
        radius: f64,
        filter: &Json,
    ) -> Option<crate::script_init::GenericBeamContact> {
        if site.entity != self.entity {
            return None;
        }
        let Some(frame) = self.spatial_frame.as_deref() else {
            return Some(crate::script_init::GenericBeamContact::default());
        };
        let origin = origin.unwrap_or([self.position[0], self.position[1] + 0.8, self.position[2]]);
        let direction = direction
            .or_else(|| self.forward(self.entity))
            .unwrap_or([0.0, 0.0, 1.0]);
        let reach = length.filter(|l| l.is_finite() && *l > 0.0).unwrap_or(15.0);
        let radius = if radius.is_finite() && radius > 0.0 {
            radius
        } else {
            0.0
        };
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let candidates: Vec<u32> = frame
            .candidates()
            .iter()
            .filter(|c| c.entity != self.entity && c.entity != self.owner)
            .filter(|c| match (team_mode, hostile_flag) {
                (1, 0) => c.team == Some(self.team),
                (2, _) | (_, 1) => c.team != Some(self.team),
                _ => c.team != Some(self.team),
            })
            .map(|c| c.entity)
            .collect();
        let actor_hit = frame
            .actor_beam_cast(
                site,
                self.tick,
                origin,
                direction,
                reach,
                radius,
                &candidates,
            )
            .flatten();
        if let Some(hit) = actor_hit {
            let point = [
                origin[0] + direction[0] * hit.distance,
                origin[1] + direction[1] * hit.distance,
                origin[2] + direction[2] * hit.distance,
            ];
            Some(crate::script_init::GenericBeamContact {
                entity: Some(hit.entity),
                hit: true,
                point: Some(point),
                normal: Some(hit.normal),
                distance: Some(hit.distance),
            })
        } else {
            Some(crate::script_init::GenericBeamContact::default())
        }
    }

    pub(in crate::game_combat) fn native(&self, site: Site, config: &Json) -> Option<Value> {
        if site.entity != self.entity {
            return None;
        }
        match config.get("$")?.as_str()? {
            "STU_1FF67CA6" => Some(Value::Entity(self.entity)),
            "STU_37F20D24" => Some(Value::Asset(self.mode)),
            "STU_A3DEF368" if self.graphs.mode_variables(self.mode).is_some() => {
                Some(Value::Entity(GAME_MODE_ENTITY))
            }
            "STU_4A101787" | "STU_A77AC2AC" | "STU_D3EB8D87" => Some(Value::Bool(false)),
            _ => None,
        }
    }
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
    has_pet_owner: bool,
    has_projectile_visual: bool,
    proximity: Option<proximity::Proximity>,
    spawned_tick: u32,
    max_ticks: u32,
    armed_effects: Option<crate::script_snapshot_wire::ArmingEffects>,
    observer_baseline: Option<crate::script_snapshot_wire::StaticSceneBaseline>,
    pub(super) component: Option<Component>,
    pub(super) world: Option<DeployableWorld>,
}

impl RoomDeployable {
    fn is_expired(&self, tick: u32) -> bool {
        if self.vitals.as_ref().is_some_and(|v| v.death().is_some()) {
            return true;
        }
        if tick.saturating_sub(self.spawned_tick) >= self.max_ticks {
            return true;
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

mod spawning;
mod stepping;
#[cfg(test)]
mod tests;

fn queue_deployable_volley_hits(
    component: &Component,
    world: &mut DeployableWorld,
    shots: &[ReportedShot],
    tick: u32,
) {
    let Some(frame) = world.spatial_frame.clone() else {
        return;
    };
    let origin = [
        world.position[0],
        world.position[1] + 0.85,
        world.position[2],
    ];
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
            .and_then(|expr| {
                component
                    .evaluate_shot_config(
                        &shot,
                        expr,
                        &mut super::SceneScriptWorld::deployable(world),
                    )
                    .ok()
            })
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
            .and_then(|expr| {
                component
                    .evaluate_shot_config(
                        &shot,
                        expr,
                        &mut super::SceneScriptWorld::deployable(world),
                    )
                    .ok()
            })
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
            entity: world.entity,
            instance: shot.instance,
            graph: shot.graph,
            node: Some(shot.raw_state),
        };
        let mut best: Option<(f64, u32)> = None;
        for candidate in frame.candidates() {
            if candidate.entity == world.entity || candidate.entity == world.owner {
                continue;
            }
            let team_ok = match (team_mode, hostile_flag) {
                (1, 0) => candidate.team == Some(world.team),
                (2, _) | (_, 1) => candidate.team != Some(world.team),
                _ if amount > 0.0 => candidate.team == Some(world.team),
                _ => candidate.team != Some(world.team),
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
            if amount < 0.0 {
                let _ = world.script_requests.queue_contact_damage(
                    &frame,
                    tick,
                    -amount,
                    &[(target, None)],
                );
            } else {
                let _ = world.script_requests.queue_health(&frame, target, amount);
            }
        }
    }
}
