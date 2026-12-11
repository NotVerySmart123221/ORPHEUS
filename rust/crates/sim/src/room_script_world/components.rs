//! Orthogonal `bevy_ecs` components and resources backing [`super::RoomScriptWorld`].
//!
//! Every scripted entity in a room (`Player`, `StockBot`, `EncounterEnemy`, `RoomPet`,
//! `RoomDeployable`, `Gate`, `Encounter`) attaches only the orthogonal components it
//! actually possesses. There is zero actor-kind or actor-flavor dispatch enum.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::Arc,
};

use bevy_ecs::{component::Component, resource::Resource};
use indexmap::IndexMap;

use crate::{
    anim_timing::AnimationTiming,
    deadeye::DeadeyeScene,
    game_combat::{DeathSourceFacts, RoomScriptRequests, RoomSpatialFrame},
    game_heroes::HeroCatalog,
    game_instance::TeamMemberCounts,
    game_replication::OwnerRoomActivity,
    match_scene::WheelCosmetics,
    mover::VelocityChange,
    mover_settings::{MoverCatalog, MoverSettings},
    npc_catalog::NpcCatalog,
    pve_encounter::{
        messages::{DefenderSighting, SightingSource},
        voice::VoiceRequest,
    },
    scene_assets::{JunkensteinGate, SpawnAnchors},
    script_codecs::CodecTable,
    script_enemy::SceneMessage,
    script_graph::{GraphStore, ModelHardpoints},
    script_init::{
        AiControlOverride, AiFacing, AiWeaponOverride, BeamContact, CombatModEntry, DeflectState,
        MovementSample, PlayScript, ScriptedMotion, Site, SurfaceTargetMode, TargetTagEffects,
    },
    script_wire::Variables,
    static_ray::Vec3,
    vitals::Vitals,
    world::Movement,
};

/// Recent owner command view snapshot used for frame-aligned spray/ray queries.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScriptCommandView {
    pub(crate) frame: u32,
    pub(crate) eye: Vec3,
    pub(crate) direction: Vec3,
}

/// Shared per-world StateScript environment stored as a `bevy_ecs::Resource`.
#[derive(Resource, Clone)]
pub(crate) struct ScriptEnvResource {
    pub(crate) graphs: Arc<GraphStore>,
    pub(crate) mode: u64,
    pub(crate) spatial_frame: Option<Arc<RoomSpatialFrame>>,
    pub(crate) anim_timing: Option<Arc<AnimationTiming>>,
    pub(crate) team_member_counts: Option<TeamMemberCounts>,
    pub(crate) mode_voice_set: Option<u64>,
    pub(crate) mode_variables: Arc<Variables>,
    pub(crate) retired_entities: Arc<BTreeSet<u32>>,
    pub(crate) unpossess_messages: Arc<BTreeSet<u64>>,
    pub(crate) frame: u32,
    pub(crate) now_secs: f64,
    pub(crate) room_activity: Option<OwnerRoomActivity>,
    pub(crate) free_for_all: bool,
}

impl ScriptEnvResource {
    pub(crate) fn new(graphs: Arc<GraphStore>, mode: u64) -> Self {
        Self {
            graphs,
            mode,
            spatial_frame: None,
            anim_timing: None,
            team_member_counts: None,
            mode_voice_set: None,
            mode_variables: Arc::default(),
            retired_entities: Arc::default(),
            unpossess_messages: Arc::default(),
            frame: 0,
            now_secs: 0.0,
            room_activity: None,
            free_for_all: false,
        }
    }
}

/// Structural identity and capability flags for any scripted ECS entity.
///
/// Contains pure structural facts and capability booleans — zero actor-kind enums.
#[derive(Component, Clone)]
pub(crate) struct ScriptSubjectComponent {
    pub(crate) entity: u32,
    pub(crate) controller: u32,
    pub(crate) owner: u32,
    pub(crate) hero: u64,
    pub(crate) body_definition: u64,
    pub(crate) team: Option<u8>,
    /// Explicit body filter bitmask when authored (0 => derive from `team` and `dead`).
    pub(crate) body_filter: u64,
    pub(crate) pool_types_known: bool,
    pub(crate) dead: bool,
    /// Placement graphs excluded from generic body runtime on this subject.
    pub(crate) placement_graphs: Vec<u32>,
    /// Pure capability flags replacing legacy host-type switches.
    pub(crate) admits_velocity_ops: bool,
    pub(crate) admits_generic_runtime: bool,
    pub(crate) admits_generic_beam: bool,
    pub(crate) admits_dynamic_rigid_bodies_query: bool,
    pub(crate) admits_local_command_query: bool,
    pub(crate) in_transfer_startup: bool,
    pub(crate) controller_on_fire: bool,
    pub(crate) voice_variant_counter: usize,
    pub(crate) voice_cooldowns: BTreeMap<(u64, u64), u32>,
}

impl ScriptSubjectComponent {
    pub(crate) fn filter_flags(&self) -> u64 {
        if self.body_filter != 0 {
            self.body_filter
        } else if let Some(team) = self.team {
            crate::entity_script_host::EntityScriptHost::encode_body_filter_flags(team, self.dead)
        } else {
            0
        }
    }

    pub(crate) fn matches_site_entity(&self, entity: u32) -> bool {
        entity == self.entity || (self.controller != 0 && entity == self.controller)
    }

    pub(crate) fn admits_generic_player_runtime(&self, site: Site) -> bool {
        self.admits_generic_runtime
            && site.entity == self.entity
            && !self.placement_graphs.contains(&site.graph)
    }
}

/// Spatial pose, kinematics, mover settings, and view history for a scripted entity.
#[derive(Component, Clone)]
pub(crate) struct ScriptPoseComponent {
    pub(crate) position: [f64; 3],
    pub(crate) eye_position: Option<[f64; 3]>,
    pub(crate) velocity: [f64; 3],
    pub(crate) forward: [f64; 3],
    pub(crate) movement: Movement,
    pub(crate) movement_sample: Option<MovementSample>,
    pub(crate) throttles: [i8; 2],
    pub(crate) walk_speed: f64,
    pub(crate) collision_category: u16,
    pub(crate) mover_settings: MoverSettings,
    pub(crate) model_hardpoints: Option<Arc<ModelHardpoints>>,
    pub(crate) recall_history: VecDeque<(u32, [f64; 3], f64)>,
    pub(crate) command_views: VecDeque<ScriptCommandView>,
    pub(crate) wall_contacts: BTreeSet<Site>,
}

impl Default for ScriptPoseComponent {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            eye_position: None,
            velocity: [0.0; 3],
            forward: [0.0, 0.0, 1.0],
            movement: Movement::default(),
            movement_sample: None,
            throttles: [0; 2],
            walk_speed: 5.5,
            collision_category: 0,
            mover_settings: MoverSettings::default(),
            model_hardpoints: None,
            recall_history: VecDeque::new(),
            command_views: VecDeque::new(),
            wall_contacts: BTreeSet::new(),
        }
    }
}

/// Authoritative vitals and death source facts.
#[derive(Component, Clone)]
pub(crate) struct ScriptVitalsComponent {
    pub(crate) vitals: Vitals,
    pub(crate) death_source: Option<DeathSourceFacts>,
}

#[derive(Component, Clone, Copy)]
pub(crate) struct AuthoredPetOwner(pub(crate) u32);

/// Target tags, combat modifiers, deflect state, display names, auras, and pet/swap state.
#[derive(Component, Clone, Default)]
pub(crate) struct ScriptTagsAndModsComponent {
    pub(crate) base_target_tags: Option<BTreeSet<u64>>,
    pub(crate) target_tag_effects: TargetTagEffects,
    pub(crate) combat_mods: BTreeMap<Site, CombatModEntry>,
    pub(crate) deflect: BTreeMap<Site, DeflectState>,
    pub(crate) display_names: HashMap<Site, u64>,
    pub(crate) active_auras: BTreeMap<Site, (Vec<u32>, u64, Option<f64>)>,
    pub(crate) ball_roll_speed: Option<f64>,
    pub(crate) pet_positions: BTreeMap<u32, ([f64; 3], f64)>,
    pub(crate) spawned_possessables: BTreeMap<u32, u64>,
    pub(crate) pending_body_swap: Option<u64>,
}

/// Script-emitted velocity changes, scripted motion, aim locks, and facing claims.
#[derive(Component, Clone, Default)]
pub(crate) struct ScriptMotionOutboxComponent {
    /// `(frame, change, cap_horizontal)`
    pub(crate) velocity_changes: Vec<(u32, VelocityChange, bool)>,
    pub(crate) scripted_motion: Option<(u32, ScriptedMotion)>,
    pub(crate) cinematic_aim: IndexMap<Site, [i32; 2]>,
    pub(crate) pitch_lock: IndexMap<Site, i32>,
    pub(crate) surface_target_mode: IndexMap<Site, SurfaceTargetMode>,
    pub(crate) facing_claims: IndexMap<Site, AiFacing>,
}

/// Owner-driven cosmetics, PvE defender sighting state, and Deadeye target scene.
#[derive(Component, Clone, Default)]
pub(crate) struct ScriptOwnerInputComponent {
    pub(crate) wheel_cosmetics: WheelCosmetics,
    pub(crate) defenders: Arc<[u32]>,
    pub(crate) sightings: Vec<DefenderSighting>,
    pub(crate) sighting_source: Option<SightingSource>,
    pub(crate) deadeye_scene: DeadeyeScene,
    pub(crate) has_deadeye: bool,
}

/// AI overrides, beam contacts, and pending self play-script queue.
#[derive(Component, Clone, Default)]
pub(crate) struct ScriptAiControlComponent {
    pub(crate) ai_control_overrides: BTreeMap<(u16, u16), AiControlOverride>,
    pub(crate) ai_weapon_overrides: BTreeMap<(u16, u16), AiWeaponOverride>,
    pub(crate) ai_facing: BTreeMap<(u16, u16), AiFacing>,
    pub(crate) summoner_rays: [BeamContact; 2],
    pub(crate) objective_route_active: Option<bool>,
    pub(crate) retirement_requested: bool,
    pub(crate) body_display_names: BTreeMap<u32, String>,
    pub(crate) pending_self_play_scripts: Vec<(Site, PlayScript)>,
}

/// Outbox of cross-actor room script requests (`RoomScriptRequests`).
#[derive(Component, Clone, Default)]
pub(crate) struct ScriptRequestsOutboxComponent {
    pub(crate) script_requests: RoomScriptRequests,
}

/// Services needed by an objective director (`Encounter`) to spawn authored enemies directly
/// into the room's `bevy_ecs::World`.
#[derive(Clone)]
pub(crate) struct DirectorEnemySpawner {
    pub(crate) graphs: Arc<GraphStore>,
    pub(crate) codecs: Arc<CodecTable>,
    pub(crate) catalog: Option<Arc<NpcCatalog>>,
    pub(crate) heroes: Arc<HeroCatalog>,
    pub(crate) movers: Arc<MoverCatalog>,
    pub(crate) mode: u64,
    pub(crate) mode_variables: Arc<Variables>,
    pub(crate) tick: u32,
}

/// Destructible objective state attached to a map gate/objective entity.
#[derive(Component, Clone, Default)]
pub(crate) struct ScriptGateComponent {
    pub(crate) entity: u32,
    pub(crate) team: Option<i8>,
    pub(crate) messages: Vec<SceneMessage>,
    pub(crate) voice_requests: Vec<VoiceRequest>,
    pub(crate) voice_variation: u64,
}

/// Encounter director state attached to the room's mode entity (`GAME_MODE_ENTITY`).
#[derive(Component, Clone)]
pub(crate) struct ScriptEncounterComponent {
    pub(crate) gate: JunkensteinGate,
    pub(crate) anchors: Arc<SpawnAnchors>,
    pub(crate) gate_variables: Variables,
    pub(crate) director_team: u8,
    pub(crate) difficulty: u64,
    pub(crate) result_action: Option<Site>,
    pub(crate) screens_complete: bool,
    pub(crate) spawner: Option<DirectorEnemySpawner>,
}

/// Dual-entity NPC (body + controller) script state attached to encounter NPCs.
#[derive(Component, Clone)]
pub(crate) struct ScriptNpcPairComponent {
    pub(crate) controller_definition: u64,
    pub(crate) skin: Option<u64>,
    pub(crate) gate: Option<crate::script_enemy::EnemyGate>,
    pub(crate) roster: Option<Arc<Vec<crate::script_enemy::EnemyTarget>>>,
    pub(crate) spawn_anchors: Option<Arc<SpawnAnchors>>,
    pub(crate) game_params: Option<Arc<crate::game_params::GameParamsCatalog>>,
    pub(crate) body_variables: Variables,
    pub(crate) controller_variables: Variables,
    pub(crate) control_records: crate::script_enemy::AiControlRecords,
    pub(crate) behavior_records: IndexMap<(u32, u16, u16), crate::script_init::AiBehaviorRequest>,
    pub(crate) messages: VecDeque<crate::script_enemy::PairDelivery>,
    pub(crate) retirement_requested: bool,
}
