//! Match-authoritative direct damage and training bot lifetimes.
//!
//! The projectile and body scripts supply shot events. The match supplies
//! the command and pose at consumption, and owns identity-gated delivery.
//! Hit selection, damage, and respawn order follow ow174/game/combat.py.

use std::{
    collections::{BTreeMap, HashMap},
    io,
    sync::Arc,
    time::Duration,
};

use bevy_ecs::{component::Component, entity::Entity, world::World};
use indexmap::IndexMap;

use crate::{
    actor_voice::ActorVoiceCatalog,
    collision_index::IndexError,
    collision_scene::CollisionScene,
    commands::Command,
    game_bots::{BOT_ENTITY, BOT_RECORD_DELAY, BOT_RESPAWN_TIME, Bot},
    game_combat_messages::CombatNotice,
    game_hitscan::{
        HitDefinition, HitscanShot, HurtPose, Impact, TargetHistory, TargetPose, ViewFrame,
    },
    game_projectiles::ProjectileToken,
    game_replication::BodyId,
    match_scene::bot_create,
    mover::Mover,
    projectile_flight::{ProjectileBallistics, ProjectileFlight},
    pve_encounter::messages::DefenderMessage,
    pve_encounter::navigation::{
        GateApproach, JUNKRAT, REAPER, ROADHOG, ReaperExit, SUMMONER, WITCH, ZOMBARDIER,
    },
    scene_assets::BotQueries,
    script_expr::{RoomEntityFacts, SpatialCandidate},
    script_graph::RoomSpatialNeeds,
    script_init::{HealthTargetFacts, ShotEvent},
    static_ray::{Vec3, capsule_entry_hit, norm, segment_separation},
    vitals::{Death, NamedPoolLoss},
    world::{EntityUpdate, Operation},
};

#[cfg(any(test, feature = "inspector"))]
use crate::game_debug::{Actor, ActorKind};
#[cfg(test)]
use crate::scene_assets::MOVER_CATEGORY;

#[derive(Debug, thiserror::Error)]
pub enum CombatError {
    #[error("bot wire ID {0:08X} is already in use")]
    BotIdInUse(u32),
    #[error("bot wire IDs exhausted")]
    BotIdsExhausted,
    #[error("bot {wire:08X} references missing ECS body {entity:?}")]
    MissingBot { wire: u32, entity: Entity },
    #[error("bot index {wire:08X} references body with wire ID {actual:08X}")]
    BotIdentity { wire: u32, actual: u32 },
    #[error("deployed mine: {0}")]
    MineFault(String),
    #[error("player {wire:08X} references missing ECS body {entity:?}")]
    MissingPlayerBody { wire: u32, entity: Entity },
    #[error("player index {wire:08X} references body with wire ID {actual:08X}")]
    PlayerBodyIdentity { wire: u32, actual: u32 },
    #[error("projectile batch {connection} references missing ECS flight {entity:?}")]
    MissingFlight { connection: u32, entity: Entity },
    #[error(
        "projectile batch {connection} generation {generation} belongs to {expected:08X}, not {actual:08X}"
    )]
    FlightOwnerIdentity {
        connection: u32,
        generation: u64,
        expected: u32,
        actual: u32,
    },
    #[error("bot index slot {0} is unavailable")]
    MissingBotSlot(usize),
    #[error("cannot encode respawn for bot {wire:08X}: {source}")]
    RespawnCreate {
        wire: u32,
        #[source]
        source: io::Error,
    },
    #[error("combat collision query failed: {0}")]
    Collision(#[from] IndexError),
    #[error("objective contact layer: {0}")]
    ObjectiveContacts(#[source] io::Error),
    #[error("gate {wire:08X} references missing ECS component {entity:?}")]
    MissingGate { wire: u32, entity: Entity },
    #[error("gate index {wire:08X} references gate with wire ID {actual:08X}")]
    GateIdentity { wire: u32, actual: u32 },
    #[error("gate {0:08X} is already registered")]
    GateAlreadyRegistered(u32),
    #[error("encounter references missing ECS component {entity:?}")]
    MissingEncounter { entity: Entity },
    #[error("encounter is already registered")]
    EncounterAlreadyRegistered,
    #[error("encounter requires a registered Junkenstein gate")]
    MissingEncounterGate,
    #[error("invalid Junkenstein gate definition: {0}")]
    InvalidGate(&'static str),
    #[error("invalid Junkenstein encounter state: {0}")]
    InvalidEncounter(&'static str),
}

pub(crate) fn eye_height(_hero: u64, crouched: bool) -> f64 {
    crate::mover_settings::MoverSettings::default().eye_height(crouched)
}

pub(crate) fn script_eye_position(_hero: u64, mover: &Mover) -> Option<[f64; 3]> {
    let mut position = mover.pose().position;
    position[1] += mover.eye_height() + f64::from(mover.spring_offset());
    position.into_iter().all(f64::is_finite).then_some(position)
}

#[derive(Clone, Copy)]
pub(crate) struct PosedHitscan {
    pub source: u32,
    pub origin: [f64; 3],
    pub direction: [f64; 3],
    pub command: Command,
    pub shot_frame: u32,
    pub reach: f64,
    pub hit: HitDefinition,
}

pub(crate) enum PosedShot {
    Hitscan(Box<PosedHitscan>),
    AllyHitscan(Box<PosedHitscan>, crate::game_hitscan::HitTargetPolicy),
    Projectile(Box<PosedProjectile>),
    BioticField(PosedBioticField),
}

pub(crate) const BIOTIC_CANISTER: u64 = 0x0400_0000_0000_072d;
pub(crate) const BIOTIC_FIELD_ENTITY: u64 = 0x0400_0000_0000_03dc;
const FIELD_DELAY: u32 = 12;
const FIELD_TICKS: u32 = 313; // ceil(5 seconds / 16 ms).
const FIELD_FADE_TICKS: u32 = 282; // ceil(4.5 seconds / 16 ms).
const HEAL_PER_TICK: f64 = 35.0 * 0.016;

pub(crate) struct PosedBioticField {
    pub shot: ShotEvent,
    pub feet: Vec3,
}

pub(crate) struct BioticField {
    centre: Vec3,
    clock: Option<(u32, u32)>,
}

#[derive(Clone, Copy)]
pub(crate) struct HealingPulse {
    centre: Vec3,
    pub amount: f64,
}

impl HealingPulse {
    pub(crate) fn reaches(self, target: TargetPose) -> bool {
        let [a, b] = target.segment();
        norm(segment_separation(self.centre, a, b)) - target.radius <= 5.0
    }

    fn total_at(pulses: &[Self], target: TargetPose) -> f64 {
        pulses
            .iter()
            .filter(|pulse| pulse.reaches(target))
            .map(|pulse| pulse.amount)
            .sum()
    }
}

impl BioticField {
    pub(crate) const BOUND: u32 = FIELD_DELAY + FIELD_TICKS;

    pub(crate) fn new([x, y, z]: Vec3) -> Self {
        Self {
            centre: [x, y + 1.0, z],
            clock: None,
        }
    }

    pub(crate) fn presentation(&self, tick: u32) -> Option<bool> {
        let (start, _) = self.clock?;
        let age = tick.checked_sub(start)?;
        (age < FIELD_TICKS).then_some(age >= FIELD_FADE_TICKS)
    }

    pub(crate) fn advance(&mut self, tick: u32) -> (Option<HealingPulse>, bool) {
        let (start, last) = self.clock.get_or_insert_with(|| {
            let start = tick.saturating_add(FIELD_DELAY);
            (start, start)
        });
        let end = start.saturating_add(FIELD_TICKS);
        let through = tick.min(end - 1);
        let steps = through.saturating_sub(*last);
        *last = through.max(*last);
        let pulse = (steps != 0).then_some(HealingPulse {
            centre: self.centre,
            amount: HEAL_PER_TICK * f64::from(steps),
        });
        (pulse, tick >= end)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stun {
    pub ticks: u32,
}

impl Stun {
    pub(crate) fn from_seconds(seconds: f64) -> Option<Self> {
        let ticks = (seconds as f32 / crate::game_clock::TICK_PERIOD.as_secs_f32()).ceil();
        (seconds.is_finite()
            && seconds > 0.0
            && ticks > 0.0
            && f64::from(ticks) < f64::from(u32::MAX))
        .then_some(Self {
            ticks: ticks as u32,
        })
    }
}

pub(crate) struct PosedProjectile {
    pub stun: Option<Stun>,
    pub gravity: Option<f32>,
    pub shot: ShotEvent,
    pub ballistics: ProjectileBallistics,
    pub origin: [f64; 3],
    pub direction: [f64; 3],
    pub predicted: bool,
    pub target_policy: crate::game_hitscan::HitTargetPolicy,
    pub piercing: bool,
    pub impact_spawn: Option<crate::game_projectiles::ImpactSpawn>,
    /// A contract-carrying projectile-to-actor handoff (see [`impact_mine`]):
    /// the thrown model never becomes an entity; the room deploys the actor.
    pub mine: Option<impact_mine::ActorSpawn>,
    pub post_bounce_fuse: Option<f64>,
    pub sticky_delay: Option<f64>,
    pub direct_effect: Option<u64>,
    pub blast_effect: Option<u64>,
    pub presentation: Option<Arc<ObservedShot>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct HealthPackState {
    pub(super) ready_at_tick: u32,
    pub(super) hacked_by: Option<(u8, u32)>,
    pub(super) last_picker: u32,
    pub(super) generation: u8,
    pub(super) was_cooling_down: bool,
    pub(super) cooldown_ticks: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HealthPackVisual {
    pub(crate) mega: bool,
    pub(crate) ready: bool,
    pub(crate) picker: u32,
    pub(crate) generation: u8,
    pub(crate) cooldown_secs: f64,
    pub(crate) remaining_ms: u32,
}

/// Room-authoritative per-actor combat status effects driven by retail `m_277A4ECA`
/// effect GUIDs (anti-heal / heal-boost, sleep, freeze buildup, lingering HoT).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ActorStatus {
    pub(super) anti_heal_until: Option<u32>,
    pub(super) heal_boost_until: Option<u32>,
    pub(super) sleep_until: Option<u32>,
    pub(super) stunned_until: Option<u32>,
    pub(super) hacked_until: Option<u32>,
    pub(super) invulnerable_until: Option<u32>,
    pub(super) cc_immune_until: Option<u32>,
    pub(super) chill_stacks: u8,
    pub(super) chill_last_tick: u32,
    pub(super) hot_ticks: u16,
    pub(super) hot_per_tick: f64,
    pub(super) hot_source: u32,
    pub(super) dot_ticks: u16,
    pub(super) dot_per_tick: f64,
    pub(super) dot_source: u32,
    /// Root effect (e.g. Junkrat Steel Trap): clamps horizontal velocity without blocking weapon fire.
    pub(super) rooted_until: Option<u32>,
    /// Two-stage pull tether `(puller_wire, target_pos, expires_tick)` (e.g. Roadhog Chain Hook).
    pub(super) hook_pull: Option<(u32, Vec3, u32)>,
    /// Continuous beam charge level `0.0..=2.0` (level 1 -> 2 -> 3 ramp, e.g. Symmetra LMB).
    pub(super) beam_charge: f32,
    pub(super) beam_last_hit_tick: u32,
}

/// Fallen ally soul anchor spawned on player or bot death (10s window) for Mercy Resurrect.
#[derive(Clone, Copy, Debug)]
pub(super) struct SoulAnchor {
    pub(super) body: BodyId,
    pub(super) bot: Option<u32>,
    pub(super) team: u8,
    pub(super) position: Vec3,
    pub(super) expires_tick: u32,
}

/// Active Echo Duplicate transform: reverts cleanly to `original_body` at 0 HP or `expires_tick`.
#[derive(Clone, Copy, Debug)]
pub(super) struct DuplicateState {
    pub(super) original_body: u64,
    pub(super) expires_tick: u32,
}

/// Gliding Self-Destruct bomb (D.Va Q): glides forward and detonates for 1000 LOS damage.
#[derive(Clone, Copy, Debug)]
pub(super) struct SelfDestructBomb {
    pub(super) owner: u32,
    pub(super) team: u8,
    pub(super) position: Vec3,
    pub(super) velocity: Vec3,
    pub(super) detonate_tick: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct ShotContext {
    pub team: u8,
    pub quanta: u32,
    pub tick: u32,
    pub now: Duration,
}

pub(crate) struct BotHit {
    pub damage: AppliedDamage,
    pub notices: [Option<CombatNotice>; 2],
}

#[derive(Clone)]
pub(crate) struct AppliedDamage {
    pub source: u32,
    /// Actual pool loss, including armour reduction and remaining health limits.
    pub amount: f64,
    pub named_pool_losses: Vec<NamedPoolLoss>,
    pub tags: crate::game_hitscan::DamageTags,
    pub target_facts: HealthTargetFacts,
}

#[derive(Clone)]
pub(crate) struct BotReplacement {
    pub retired: u32,
    pub created: EntityUpdate,
    pub waits_for_presentation: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SeatedBotInfo {
    pub slot: u8,
    pub controller: u32,
    pub body: u32,
    pub hero: u64,
    pub team: u8,
    pub name: String,
}

mod deployables;
pub(crate) use deployables::{extract_play_script_stun_ticks, next_pet_wire_id};
mod encounter;
mod enemy;
mod environment;
mod ground_wave;
mod health;
mod health_events;
pub(crate) mod impact_mine;
pub(crate) mod mine_room;
#[cfg(feature = "lua-mods")]
mod mod_bridge;
mod movement;
mod workshop_bridge;
pub(crate) use movement::MovementContactFrame;
mod observed_projectiles;
mod player;
pub(crate) mod scene_script_world;
pub(crate) use scene_script_world::SceneScriptWorld;
mod script_requests;
pub(crate) use script_requests::ActorVoiceQuery;
pub(crate) mod status_scripts;
mod stock_bot;
mod view_targeting;
pub(crate) use encounter::{
    ENCOUNTER_INSTANCE, EncounterRegistration, EncounterWorld, GateState, GateWorld,
};
use encounter::{EncounterComponent, GateHandle};
#[cfg(test)]
pub(crate) use encounter::{EncounterPhase, GateDamageStage, GateHealth};
use enemy::{BotState, EnemyState};
use health::HealthEffect;
use health_events::{HealthDamageEvidence, HealthEventContext, SampledBody};
pub(crate) use observed_projectiles::{ObservedProjectileEvent, ObservedShot};
pub(crate) use player::{
    PlayerBodyEvent, PlayerBodyHandle, PlayerBodyState, PlayerDeath, PlayerSpawnVoice,
};
use script_requests::{ActorHealthSnapshot, PlayerRoomCue, RoomScriptTarget};
pub(crate) use script_requests::{RoomScriptRequest, RoomScriptRequests};

#[derive(Component)]
pub(crate) struct AdmittedFlight {
    pub stun: Option<Stun>,
    pub hit_effect: Option<crate::script_init::Site>,
    pub token: ProjectileToken,
    pub launch_frame: u32,
    pub flight: ProjectileFlight,
    pub impact_spawn: Option<crate::game_projectiles::ImpactSpawn>,
    /// The impact handoff's authored contract, parsed at volley build.
    pub mine: Option<impact_mine::ActorSpawn>,
    pub presentation: Option<Arc<ObservedShot>>,
}

#[derive(Clone)]
pub(crate) struct DeathSourceFacts {
    pub(crate) target: HealthTargetFacts,
    pub(crate) velocity: Vec3,
}

pub(crate) enum FlightOutcome {
    Ended {
        token: ProjectileToken,
        travelled: f64,
        impact: bool,
    },
    Failed(ProjectileToken),
    /// World-contact deployment and the actor that replaces this flight.
    Handoff(ProjectileToken, u32),
}

struct FlightBatch {
    owner: BodyId,
    order: Vec<Entity>,
}

/// One room frame's living candidates, optional body facts and static collision view.
#[derive(Clone)]
pub(crate) struct RoomSpatialFrame {
    candidates: Vec<SpatialCandidate>,
    actor_capsules: Option<BTreeMap<u32, TargetPose>>,
    entity_facts: Option<BTreeMap<u32, RoomEntityFacts>>,
    script_targets: HashMap<u32, RoomScriptTarget>,
    dead_positions: HashMap<u32, Vec3>,
    dead_voice: HashMap<u32, script_requests::DeathVoiceBody>,
    player_wires: HashMap<u32, u32>,
    ground: Arc<CollisionScene>,
    breakables: Option<Arc<crate::collision_scene::BreakableState>>,
    actor_voice: Option<Arc<ActorVoiceCatalog>>,
    map_guid: Option<u64>,
    retired: Arc<std::collections::BTreeSet<u32>>,
    #[cfg(any(test, feature = "inspector"))]
    captured_tick: u32,
    #[cfg(any(test, feature = "inspector"))]
    debug_rays: Arc<crate::game_debug::DebugRayHistory>,
}

// The stock impact-sphere and ground-wave target filters select living damageable bodies.
pub(crate) const DAMAGEABLE_BODY_MASK: u64 = 1 << 6;

mod combat_settlement;
mod ecs_actors;
mod room_setup;
mod spatial;
mod spatial_queries;
mod tick_pipeline;

struct RoomSpatialQueries {
    free_for_all: bool,
    ground: Arc<CollisionScene>,
    breakables: Option<Arc<crate::collision_scene::BreakableState>>,
    needs: RoomSpatialNeeds,
    actor_movers: Option<Arc<crate::mover_settings::MoverCatalog>>,
    actor_voice: Option<Arc<ActorVoiceCatalog>>,
}

#[derive(Clone, Copy, Debug)]
struct EliminationStreak {
    last_frame: u32,
    expires_at: u32,
    count: u32,
}

/// Room-authoritative bot bodies, player bodies, and in-flight projectiles.
pub(crate) struct RoomSimulation {
    world: World,
    // Wire lookup also preserves the authored spawner order across respawns.
    by_wire: IndexMap<u32, Entity>,
    players_by_wire: IndexMap<u32, Entity>,
    players_by_owner: IndexMap<u32, PlayerBodyHandle>,
    team_member_counts: Option<crate::game_instance::TeamMemberCounts>,
    free_for_all: bool,
    map_guid: Option<u64>,
    #[cfg(test)]
    pub(crate) disable_practice_spawn_heal: bool,
    combat_voice: Arc<crate::combat_voice::CombatVoiceCatalog>,
    body_contact_sets: BTreeMap<u64, u16>,
    received_damage_feedback: bool,
    hurt_voice_history: HashMap<u32, (u32, usize)>,
    spatial_queries: Option<RoomSpatialQueries>,
    spatial_frame: Option<(u32, Arc<RoomSpatialFrame>)>,
    movement_contacts: Option<movement::MovementContacts>,
    environment: crate::map_environment::MapEnvironment,
    ability_rules: Arc<crate::hero_ability_rules::HeroAbilityRules>,
    game_params: Arc<crate::game_params::GameParamsCatalog>,
    skin_resolver: Arc<crate::skin_resolver::SkinResolver>,
    health_events: health_events::RoomHealthEvents,
    // Generation maps live for the room's lifetime so reconnects cannot reset history.
    player_generations: HashMap<u32, u64>,
    latest_wire_generations: HashMap<u32, u64>,
    next_bot: u32,
    combat_active: bool,
    player_targets_active: bool,
    protected_hero: Option<u64>,
    created: Vec<EntityUpdate>,
    player_events: Vec<PlayerBodyEvent>,
    player_deaths: Vec<player::PlayerDeath>,
    observer_player_health: Vec<(u32, EntityUpdate)>,
    scene_messages: Vec<crate::script_enemy::SceneMessage>,
    external_targets: Option<Vec<crate::script_enemy::EnemyTarget>>,
    external_enemy_damage: Vec<crate::script_enemy::EnemyDamage>,
    scripted_health: Vec<EntityUpdate>,
    retired_enemies: Vec<u32>,
    retired_entity_ids: Arc<std::collections::BTreeSet<u32>>,
    defender_messages: Vec<DefenderMessage>,
    mode_voice_requests: Vec<crate::pve_encounter::voice::VoiceRequest>,
    player_cues: Vec<PlayerRoomCue>,
    mode_voice_set: Option<u64>,
    mode_boss_pause: bool,
    spawn_anchors: Option<Arc<crate::scene_assets::SpawnAnchors>>,
    script_graphs: Option<(Arc<crate::script_graph::GraphStore>, u64)>,
    script_codecs: Option<Arc<crate::script_codecs::CodecTable>>,
    stock_bots: Option<stock_bot::StockBotCatalog>,
    gate_handle: Option<GateHandle>,
    encounter_entity: Option<Entity>,
    // Handle lists preserve launch order within the worker's ordered peer turns.
    projectiles: HashMap<u32, FlightBatch>,
    server_projectile_wires: HashMap<Entity, u32>,
    enemy_projectiles: Vec<Entity>,
    projectile_reports: observed_projectiles::RoomProjectileReports,
    mines: mine_room::MineRoom,
    witch_staff_links: IndexMap<u32, (u32, u16)>,
    entity_registry: crate::sim_ecs::EntityRegistry,
    pet_entities: IndexMap<u32, Entity>,
    deployable_entities: IndexMap<u32, Entity>,
    actor_statuses: HashMap<u32, ActorStatus>,
    status_scripts: IndexMap<(u32, u32), status_scripts::ActiveStatusScript>,
    aura_status_scripts:
        IndexMap<status_scripts::AuraStatusKey, status_scripts::ActiveAuraStatusScript>,
    soul_anchors: Vec<SoulAnchor>,
    active_duplicates: HashMap<u32, DuplicateState>,
    pending_duplicate_reverts: HashMap<u32, u64>,
    self_destruct_bombs: Vec<SelfDestructBomb>,
    health_pack_states: Vec<HealthPackState>,
    jump_pad_cooldowns: HashMap<u32, u32>,
    scheduled_voices: Vec<(u32, u32, u64, u64)>,
    bot_reply_cooldowns: HashMap<u32, u32>,
    banter_scheduled: bool,
    scoreboard: crate::game_progression::MatchScoreboard,
    /// Tracks `(victim_wire -> (attacker_body_wire, tick))` for environmental cliff kills.
    recent_attackers: HashMap<u32, (u32, u32)>,
    stats_catalog: Option<(Arc<crate::game_stats::StatsCatalog>, u64)>,
    replay: crate::game_replay::HighlightRecorder,
    voice_chat: crate::game_replay::VoiceChatRouter,
    interactive_props: crate::room_primitives::InteractivePropRuntime,
    interactive_prop_floor_y: f64,
    pvp_objective: Option<crate::pvp_mode::PvpObjectiveRuntime>,
    payload_contacts: Option<crate::pvp_mode::collision::PayloadContacts>,
    pvp_hud_room_managed: bool,
    pvp_completion_emitted: bool,
    pending_match_winner: Option<u8>,
    last_pvp_payload_pos: Option<[f64; 3]>,
    last_pvp_hud_key: Option<(u8, i32, u8, u8)>,
    last_mode_clock_second: Option<u32>,
    completed_career_records: Vec<(u32, crate::game_progression::CareerMatchRecord)>,
    player_names: HashMap<u32, String>,
    workshop_state: workshop_bridge::RoomWorkshopState,
    #[cfg(feature = "lua-mods")]
    mod_host: Option<Arc<std::sync::Mutex<crate::mod_script::ModHost>>>,
    #[cfg(feature = "lua-mods")]
    mod_state: mod_bridge::RoomModState,
    #[cfg(any(test, feature = "inspector"))]
    debug_rays: Arc<crate::game_debug::DebugRayHistory>,
    practice_target_bot: Option<PracticeTargetBotState>,
}

struct PracticeTargetBotState {
    entity: u32,
    position: [f64; 3],
    yaw: f64,
    heroes: Vec<(u64, u64, String, crate::game_pools::HealthPools)>,
    index: usize,
    cooldown_until_tick: u32,
}

fn bot_health_update(state: &mut BotState, killed: bool) -> EntityUpdate {
    let mut components = vec![state.vitals.cumulative_component()];
    state.vitals.clear_changed();
    if killed {
        if let Ok(filter) = crate::match_scene::bot_filter_component(state.bot.spawn.team, true) {
            components.push(filter);
        }
    }
    EntityUpdate {
        entity: state.bot.entity,
        operation: Some(Operation::Update(components)),
        ..EntityUpdate::default()
    }
}

fn check_bot_identity(wire: u32, state: &BotState) -> Result<(), CombatError> {
    if state.bot.entity != wire {
        return Err(CombatError::BotIdentity {
            wire,
            actual: state.bot.entity,
        });
    }
    Ok(())
}

struct WeaponTarget {
    wire: u32,
    team: u8,
    pose: crate::game_hitscan::HurtPose,
}

impl WeaponTarget {
    fn hostile_to(
        &self,
        source: u32,
        team: u8,
        free_for_all: bool,
    ) -> Option<(u32, crate::game_hitscan::HurtPose)> {
        eligible_target(self.wire, true, self.team, source, team, free_for_all)
            .then(|| (self.wire, self.pose.clone()))
    }
}

fn eligible_target(
    entity: u32,
    alive: bool,
    target_team: u8,
    source: u32,
    source_team: u8,
    free_for_all: bool,
) -> bool {
    alive && entity != source && (free_for_all || target_team != source_team)
}

#[cfg(test)]
fn eligible_bot(bot: &Bot, source: u32, team: u8, free_for_all: bool) -> bool {
    eligible_target(
        bot.entity,
        !bot.dead,
        bot.spawn.team,
        source,
        team,
        free_for_all,
    )
}

#[cfg(test)]
mod tests;
