//! Room-level `bevy_ecs::Resource` definitions stored inside `RoomSimulation.world`.
//!
//! Keeps `RoomSimulation` as a pure single-field `{ world: World }` ECS container
//! with zero side-store collections.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use bevy_ecs::{entity::Entity, resource::Resource};
use indexmap::IndexMap;

use crate::{
    combat_voice::CombatVoiceCatalog,
    game_bots::BOT_ENTITY,
    game_combat::{
        GateHandle, PlayerBodyEvent, PlayerBodyHandle, PlayerRoomCue, PracticeTargetBotState,
        RoomSpatialFrame, RoomSpatialQueries, health_events::RoomHealthEvents,
        movement::MovementContacts, observed_projectiles::RoomProjectileReports,
        player::PlayerDeath, stock_bot::StockBotCatalog, workshop_bridge::RoomWorkshopState,
    },
    game_instance::TeamMemberCounts,
    game_params::GameParamsCatalog,
    game_progression::{CareerMatchRecord, MatchScoreboard},
    game_replay::{HighlightRecorder, VoiceChatRouter},
    game_stats::StatsCatalog,
    map_environment::MapEnvironment,
    pve_encounter::{messages::DefenderMessage, voice::VoiceRequest},
    pvp_mode::{PvpObjectiveRuntime, collision::PayloadContacts},
    room_primitives::InteractivePropRuntime,
    scene_assets::SpawnAnchors,
    script_codecs::CodecTable,
    script_enemy::{EnemyDamage, EnemyTarget, SceneMessage},
    script_graph::GraphStore,
    sim_ecs::EntityRegistry,
    skin_resolver::SkinResolver,
    status_catalog::StatusScriptsCatalog,
    world::EntityUpdate,
};

/// Generation-safe wire-to-ECS-Entity index resource for all live room actors and objectives.
#[derive(Resource)]
pub(crate) struct RoomActorsIndexResource {
    pub(crate) by_wire: IndexMap<u32, Entity>,
    pub(crate) players_by_wire: IndexMap<u32, Entity>,
    pub(crate) players_by_owner: IndexMap<u32, PlayerBodyHandle>,
    pub(crate) entity_registry: EntityRegistry,
    pub(crate) pet_entities: IndexMap<u32, Entity>,
    pub(crate) deployable_entities: IndexMap<u32, Entity>,
    pub(crate) gate_handle: Option<GateHandle>,
    pub(crate) encounter_entity: Option<Entity>,
    pub(crate) player_generations: HashMap<u32, u64>,
    pub(crate) latest_wire_generations: HashMap<u32, u64>,
    pub(crate) next_bot: u32,
    pub(crate) next_ecs_order: u64,
    pub(crate) retired_entity_ids: Arc<BTreeSet<u32>>,
    pub(crate) player_names: HashMap<u32, String>,
}

impl Default for RoomActorsIndexResource {
    fn default() -> Self {
        Self {
            by_wire: IndexMap::new(),
            players_by_wire: IndexMap::new(),
            players_by_owner: IndexMap::new(),
            entity_registry: EntityRegistry::new(),
            pet_entities: IndexMap::new(),
            deployable_entities: IndexMap::new(),
            gate_handle: None,
            encounter_entity: None,
            player_generations: HashMap::new(),
            latest_wire_generations: HashMap::new(),
            next_bot: BOT_ENTITY,
            next_ecs_order: 1,
            retired_entity_ids: Arc::default(),
            player_names: HashMap::new(),
        }
    }
}

impl RoomActorsIndexResource {
    pub(crate) fn alloc_order(&mut self) -> u64 {
        let id = self.next_ecs_order;
        self.next_ecs_order = self.next_ecs_order.wrapping_add(1).max(1);
        id
    }

    pub(crate) fn actor_entity_for_wire(&self, wire: u32) -> Option<Entity> {
        self.players_by_wire
            .get(&wire)
            .or_else(|| self.by_wire.get(&wire))
            .or_else(|| self.pet_entities.get(&wire))
            .or_else(|| self.deployable_entities.get(&wire))
            .copied()
    }
}

/// Static catalogs, rulesets, and room configuration flags.
#[derive(Resource)]
pub(crate) struct RoomConfigResource {
    pub(crate) team_member_counts: Option<TeamMemberCounts>,
    pub(crate) free_for_all: bool,
    pub(crate) map_guid: Option<u64>,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) disable_practice_spawn_heal: bool,
    pub(crate) combat_voice: Arc<CombatVoiceCatalog>,
    pub(crate) body_contact_sets: BTreeMap<u64, u16>,
    pub(crate) received_damage_feedback: bool,
    pub(crate) environment: MapEnvironment,
    pub(crate) status_scripts: Arc<StatusScriptsCatalog>,
    pub(crate) game_params: Arc<GameParamsCatalog>,
    pub(crate) skin_resolver: Arc<SkinResolver>,
    pub(crate) combat_active: bool,
    pub(crate) player_targets_active: bool,
    pub(crate) protected_hero: Option<u64>,
    pub(crate) mode_voice_set: Option<u64>,
    pub(crate) mode_boss_pause: bool,
    pub(crate) spawn_anchors: Option<Arc<SpawnAnchors>>,
    pub(crate) script_graphs: Option<(Arc<GraphStore>, u64)>,
    pub(crate) script_codecs: Option<Arc<CodecTable>>,
    pub(crate) stock_bots: Option<StockBotCatalog>,
    pub(crate) stats_catalog: Option<(Arc<StatsCatalog>, u64)>,
    pub(crate) banter_scheduled: bool,
}

impl Default for RoomConfigResource {
    fn default() -> Self {
        Self {
            team_member_counts: None,
            free_for_all: false,
            map_guid: None,
            #[cfg(any(test, feature = "test-support"))]
            disable_practice_spawn_heal: false,
            combat_voice: Arc::new(CombatVoiceCatalog::default()),
            body_contact_sets: BTreeMap::new(),
            received_damage_feedback: false,
            environment: MapEnvironment::default(),
            status_scripts: StatusScriptsCatalog::empty_shared(),
            game_params: Arc::default(),
            skin_resolver: Arc::new(SkinResolver::default()),
            combat_active: false,
            player_targets_active: false,
            protected_hero: None,
            mode_voice_set: None,
            mode_boss_pause: false,
            spawn_anchors: None,
            script_graphs: None,
            script_codecs: None,
            stock_bots: None,
            stats_catalog: None,
            banter_scheduled: false,
        }
    }
}

/// Spatial collision queries, per-tick spatial snapshot, and movement contact state.
#[derive(Resource, Default)]
pub(super) struct RoomSpatialStateResource {
    pub(super) spatial_queries: Option<RoomSpatialQueries>,
    pub(super) spatial_frame: Option<(u32, Arc<RoomSpatialFrame>)>,
    pub(super) movement_contacts: Option<MovementContacts>,
    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub(super) debug_rays: Arc<crate::game_debug::DebugRayHistory>,
}

/// Per-tick event and replication outboxes drained by the room worker.
#[derive(Resource, Default)]
pub(crate) struct RoomEventsOutboxResource {
    pub(crate) created: Vec<EntityUpdate>,
    pub(crate) player_events: Vec<PlayerBodyEvent>,
    pub(crate) player_deaths: Vec<PlayerDeath>,
    pub(crate) observer_player_health: Vec<(u32, EntityUpdate)>,
    pub(crate) scene_messages: Vec<SceneMessage>,
    pub(crate) external_targets: Option<Vec<EnemyTarget>>,
    pub(crate) external_enemy_damage: Vec<EnemyDamage>,
    pub(crate) scripted_health: Vec<EntityUpdate>,
    pub(crate) retired_enemies: Vec<u32>,
    pub(crate) defender_messages: Vec<DefenderMessage>,
    pub(crate) mode_voice_requests: Vec<VoiceRequest>,
    pub(crate) player_cues: Vec<PlayerRoomCue>,
    pub(crate) scheduled_voices: Vec<(u32, u32, u64, u64)>,
    pub(crate) completed_career_records: Vec<(u32, CareerMatchRecord)>,
}

/// Room-level simulation services (health events, projectile reports, PvP objective,
/// scoreboard, replay, voice chat, interactive props, Workshop, Lua mods).
#[derive(Resource, Default)]
pub(super) struct RoomServicesResource {
    pub(super) health_events: RoomHealthEvents,
    pub(super) projectile_reports: RoomProjectileReports,
    pub(super) projectile_fields: Vec<super::projectile_fields::ActiveField>,
    pub(super) next_continuation_projectile: u64,
    pub(super) scoreboard: MatchScoreboard,
    pub(super) replay: HighlightRecorder,
    pub(super) voice_chat: VoiceChatRouter,
    pub(super) interactive_props: InteractivePropRuntime,
    pub(super) interactive_prop_floor_y: f64,
    pub(super) pvp_objective: Option<PvpObjectiveRuntime>,
    pub(super) payload_contacts: Option<PayloadContacts>,
    pub(super) pvp_hud_room_managed: bool,
    pub(super) pvp_completion_emitted: bool,
    pub(super) pending_match_winner: Option<u8>,
    pub(super) last_pvp_payload_pos: Option<[f64; 3]>,
    pub(super) last_pvp_hud_key: Option<(u8, i32, u8, u8)>,
    pub(super) last_mode_clock_second: Option<u32>,
    pub(super) workshop_state: RoomWorkshopState,
    #[cfg(feature = "lua-mods")]
    pub(super) mod_host: Option<Arc<std::sync::Mutex<crate::mod_script::ModHost>>>,
    #[cfg(feature = "lua-mods")]
    pub(super) mod_state: crate::game_combat::mod_bridge::RoomModState,
    pub(super) practice_target_bot: Option<PracticeTargetBotState>,
    pub(super) solo_ai: Vec<super::solo_ai::HeroPilot>,
    #[cfg(test)]
    pub(super) combat_impulse_trace: Vec<(u32, u32, crate::static_ray::Vec3)>,
}
