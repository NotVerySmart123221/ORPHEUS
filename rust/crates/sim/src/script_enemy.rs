//! Staged body/controller startup for authored scene enemies.

use crate::{
    commands::{Command, FIRE, SECONDARY},
    game_combat::RoomScriptRequests,
    game_content::is_junkenstein_mode,
    game_hitscan::{HitDefinition, HitscanShot, TargetPose, aim_direction},
    npc_catalog::NpcDefinition,
    projectile_flight::{ProjectileBallistics, ProjectileFlight, authored_gravity},
    pve_encounter::messages::{DefenderMessage, DefenderSighting},
    pve_encounter::navigation::{BossTarget, GrenadeArc},
    pve_encounter::voice::VoiceRequest,
    script_graph::{EnemyPair, GraphStore},
    script_init::{
        self, AiWeaponOverride, BeamContact, Component, InitFault, MAX_INIT_WORK, PlayScript,
        RoomMessage, Site, TargetTagEffects,
    },
    script_wire::{Value, Variables},
    vitals::{NamedPoolLoss, Vitals},
    world::{GAME_MODE_ENTITY, Movement},
};
use indexmap::IndexMap;
use serde_json::Value as Json;
use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    sync::Arc,
};

#[derive(Clone, Default)]
pub struct AiControlRecords {
    pub(crate) overrides: IndexMap<(u32, u16, u16), script_init::AiControlOverride>,
    pub(crate) facing: IndexMap<Site, script_init::AiFacing>,
    pub(crate) cinematic_aim: IndexMap<Site, [i32; 2]>,
    pub(crate) room_boss_pause: bool,
    pub(crate) control_blocked: bool,
    pub(crate) weapons: IndexMap<Site, AiWeaponOverride>,
    pub(crate) display_names: IndexMap<Site, u64>,
    pub(crate) model_flags: u64,
    pub(crate) same_team_contact_suppressions: HashSet<Site>,
    pub(crate) outgoing_damage_filters: IndexMap<Site, OutgoingDamageFilter>,
    pub(crate) velocity_changes: Vec<(u32, crate::mover::VelocityChange)>,
    pub(crate) scripted_motion: Option<(u32, script_init::ScriptedMotion)>,
    pub(crate) defenders: Arc<[u32]>,
    pub(crate) sightings: Vec<DefenderSighting>,
    pub(crate) defender_messages: Vec<DefenderMessage>,
    pub(crate) boss_intro_starts: Vec<Variables>,
    pub(crate) voice_requests: Vec<VoiceRequest>,
    pub(crate) voice_variation: u64,
    pub(crate) scripted_damage: Vec<EnemyDamage>,
    pub(crate) local_health_changes: Vec<LocalHealthChange>,
    pub(crate) script_requests: RoomScriptRequests,
    pub(crate) objective_route_active: Option<bool>,
    pub(crate) weapon_target: Option<BossTarget>,
    pub(crate) summoner_targets: [Option<u32>; 2],
    pub(crate) summoner_rays: [BeamContact; 2],
    pub(crate) witch_ally: Option<u32>,
    pub(crate) witch_switch: Option<(u16, u16)>,
    pub(crate) witch_target_distance: Option<f64>,
    pub(crate) witch_staff_effect: Option<(u32, f64)>,
    pub(crate) witch_staff_sources: IndexMap<u32, WitchStaffSource>,
    pub(crate) ai_control_setting: Option<(f32, bool)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalHealthChange {
    pub(crate) source: u32,
    pub(crate) delta: f64,
    pub(crate) killed: bool,
    pub(crate) named_pool_losses: Option<Vec<NamedPoolLoss>>,
}

#[derive(Clone)]
pub struct WitchStaffSource {
    pub controller: u32,
    pub name: String,
    pub health: [f64; 2],
    pub capacity: [f64; 2],
}

#[derive(Clone)]
pub(crate) struct OutgoingDamageFilter {
    pub(crate) adjustment: f64,
    pub(crate) excluded_tags: Vec<u64>,
}

#[derive(Default)]
pub struct EnemyWeaponShots {
    pub hitscan: Vec<EnemyHitscanVolley>,
    pub projectiles: Vec<EnemyProjectile>,
}

#[derive(bevy_ecs::component::Component)]
pub struct EnemyProjectile {
    pub source: u32,
    pub team: u8,
    pub flight: ProjectileFlight,
    pub damage_tags: Arc<[u64]>,
    pub split: Option<ProjectilePattern>,
}

#[derive(Clone)]
pub struct ProjectilePattern {
    forward: [f64; 3],
    ballistics: ProjectileBallistics,
    gravity: Option<f32>,
    directions: Vec<[f64; 3]>,
    damage_tags: Arc<[u64]>,
}

impl ProjectilePattern {
    /// Reorient the frozen authored spread if the carrier was redirected.
    pub(crate) fn launch_continuation(
        self,
        origin: [f64; 3],
        forward: [f64; 3],
        frame: u32,
    ) -> impl Iterator<Item = ProjectileFlight> {
        let basis = |f: [f64; 3]| {
            let cross = |[a, b, c]: [f64; 3], [x, y, z]: [f64; 3]| {
                [b * z - c * y, c * x - a * z, a * y - b * x]
            };
            let length = crate::static_ray::norm(f);
            if !length.is_finite() || length <= 0.0 {
                return None;
            }
            let f = f.map(|v| v / length);
            let r = cross(f, [0.0, 1.0, 0.0]);
            let length = crate::static_ray::norm(r);
            let r = if length == 0.0 {
                [1.0, 0.0, 0.0]
            } else {
                r.map(|v| v / length)
            };
            Some([r, cross(r, f), f])
        };
        let old = basis(self.forward);
        let new = basis(forward);
        self.directions.into_iter().filter_map(move |direction| {
            let old = old?;
            let new = new?;
            let local: [f64; 3] = std::array::from_fn(|i| {
                old[i].into_iter().zip(direction).map(|(a, b)| a * b).sum()
            });
            let direction: [f64; 3] =
                std::array::from_fn(|i| (0..3).map(|j| new[j][i] * local[j]).sum());
            let mut flight =
                ProjectileFlight::new(self.ballistics.clone(), origin, direction, Some(frame))?;
            if let Some(gravity) = self.gravity {
                flight = flight.with_gravity(gravity);
            }
            Some(flight)
        })
    }

    pub fn definition_and_lifetime(&self) -> Option<(u64, f64)> {
        Some((self.ballistics.definition?, self.ballistics.lifetime))
    }

    pub fn launch(
        self,
        source: u32,
        team: u8,
        origin: [f64; 3],
        frame: u32,
    ) -> impl Iterator<Item = EnemyProjectile> {
        self.directions.into_iter().filter_map(move |direction| {
            let mut flight =
                ProjectileFlight::new(self.ballistics.clone(), origin, direction, Some(frame))?;
            if let Some(gravity) = self.gravity {
                flight = flight.with_gravity(gravity);
            }
            Some(EnemyProjectile {
                source,
                team,
                flight,
                damage_tags: self.damage_tags.clone(),
                split: None,
            })
        })
    }
}

pub struct EnemyHitscanVolley {
    pub pellets: Vec<HitscanShot>,
    pub damage_tags: Vec<u64>,
}

#[derive(Clone)]
pub(crate) struct PairDelivery {
    pub(crate) target: u32,
    pub(crate) input: PairInput,
}

#[derive(Clone)]
pub(crate) enum PairInput {
    Message {
        sender: u32,
        message: u64,
        parameters: Variables,
        required_graph: Option<u32>,
    },
    PlayScript {
        caller: Site,
        request: PlayScript,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct EnemyGate {
    pub entity: u32,
    pub position: [f64; 3],
}

#[derive(Clone)]
pub struct SceneMessage {
    pub target: u32,
    pub message: u64,
    pub parameters: Variables,
}

#[derive(Clone)]
pub struct EnemyTarget {
    pub hero: Option<u64>,
    pub filter_flags: Option<u64>,
    pub tags: script_init::TargetTagSnapshot,
    pub health: Option<f64>,
    pub velocity: Option<[f64; 3]>,
    pub script_state: crate::script_entity_state::EntityScriptState,
    pub entity: u32,
    pub team: u8,
    pub pose: TargetPose,
    pub alive: bool,
}

#[derive(Clone)]
pub struct EnemyDamage {
    pub source: u32,
    pub target: u32,
    pub amount: f64,
    pub impact: Option<crate::game_hitscan::Impact>,
}

#[derive(Clone)]
pub struct EnemyScripts {
    pub(crate) graphs: Arc<GraphStore>,
    pub body: Component,
    pub controller: Component,
    control_records: AiControlRecords,
    behavior_records: indexmap::IndexMap<(u32, u16, u16), script_init::AiBehaviorRequest>,
    target_tag_effects: TargetTagEffects,
    messages: VecDeque<PairDelivery>,
    scene_messages: Vec<SceneMessage>,
    pub(crate) retirement_requested: bool,
    movement_modifiers: crate::mover_modifiers::ModifierTimeline,
    is_boss: bool,
    has_ally_heal_beam: bool,
    has_dual_beam_pursuit: bool,
    has_grenade_volley: bool,
    has_weapon_volley: bool,
    weapon_graphs: Vec<u32>,
}

pub struct EnemySpawn<'a> {
    pub graphs: Arc<GraphStore>,
    pub codecs: Arc<crate::script_codecs::CodecTable>,
    pub definition: &'a NpcDefinition,
    pub request: &'a script_init::EntityCreation,
    pub mode: u64,
    pub mode_variables: Arc<Variables>,
    pub tick: u32,
    pub walk: crate::game_bots::BotWalk,
    pub gate: Option<EnemyGate>,
}

pub struct EnemyBinding {
    pub mode_voice_set: Option<u64>,
    pub body: u32,
    pub controller: u32,
    pub hero: u64,
    pub pair: EnemyPair,
    pub mode: u64,
    pub mode_variables: Arc<Variables>,
    pub team: u8,
    pub skin: Option<u64>,
    pub pose: Movement,
    pub gate: Option<EnemyGate>,
    pub roster: Option<Arc<Vec<EnemyTarget>>>,
    pub spatial_frame: Option<Arc<crate::game_combat::RoomSpatialFrame>>,
    /// Explicit room retirement facts; absence from a target roster alone is unknown.
    pub retired_entities: Arc<BTreeSet<u32>>,
    /// Authoritative room clock, independent of optional movement wire fields.
    pub frame: u32,
    pub now_secs: f64,
    pub spawn_anchors: Option<Arc<crate::scene_assets::SpawnAnchors>>,
    pub game_params: Option<Arc<crate::game_params::GameParamsCatalog>>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_npc_ecs_world(
    graphs: Arc<GraphStore>,
    binding: &EnemyBinding,
    vitals: Vitals,
    target_tag_effects: TargetTagEffects,
    control_records: AiControlRecords,
    behavior_records: IndexMap<(u32, u16, u16), script_init::AiBehaviorRequest>,
    messages: VecDeque<PairDelivery>,
    retirement_requested: bool,
    body_variables: Variables,
    controller_variables: Variables,
) -> (bevy_ecs::world::World, bevy_ecs::entity::Entity) {
    use crate::room_script_world::components::*;
    let mut ecs = bevy_ecs::world::World::new();
    let mut env = ScriptEnvResource::new(graphs, binding.mode);
    env.spatial_frame = binding.spatial_frame.clone();
    env.mode_voice_set = binding.mode_voice_set;
    env.mode_variables = Arc::clone(&binding.mode_variables);
    env.retired_entities = Arc::clone(&binding.retired_entities);
    env.frame = binding.frame;
    env.now_secs = binding.now_secs;
    ecs.insert_resource(env);
    let subject = ecs
        .spawn((
            ScriptSubjectComponent {
                entity: binding.body,
                controller: binding.controller,
                owner: 0,
                hero: binding.hero,
                body_definition: binding.pair.body,
                team: Some(binding.team),
                body_filter: 0,
                pool_types_known: true,
                dead: vitals.death().is_some(),
                placement_graphs: Vec::new(),
                admits_velocity_ops: true,
                admits_generic_runtime: false,
                admits_generic_beam: false,
                admits_dynamic_rigid_bodies_query: true,
                admits_local_command_query: true,
                in_transfer_startup: false,
                controller_on_fire: false,
                voice_variant_counter: 0,
                voice_cooldowns: Default::default(),
            },
            ScriptPoseComponent {
                position: binding.pose.position,
                velocity: binding.pose.velocity,
                movement: binding.pose,
                ..Default::default()
            },
            ScriptVitalsComponent {
                vitals,
                death_source: None,
            },
            ScriptTagsAndModsComponent {
                target_tag_effects,
                ..Default::default()
            },
            ScriptNpcPairComponent {
                controller_definition: binding.pair.controller,
                skin: binding.skin,
                gate: binding.gate,
                roster: binding.roster.clone(),
                spawn_anchors: binding.spawn_anchors.clone(),
                game_params: binding.game_params.clone(),
                body_variables,
                controller_variables,
                control_records,
                behavior_records,
                messages,
                retirement_requested,
            },
        ))
        .id();
    (ecs, subject)
}

impl EnemyScripts {
    pub fn receive_authored_entity_message(
        &mut self,
        sender: u32,
        message: crate::script_init::RoomMessage,
    ) -> Result<usize, InitFault> {
        self.body
            .queue_authored_entity_message_from(sender, message)
    }
}

mod policy;
mod weapons;
pub(crate) use weapons::{projectile_expiry_pattern, projectile_pattern};

#[cfg(test)]
pub(crate) use weapons::{fixture, projectile_pattern_with_critical};

#[cfg(test)]
mod tests;
