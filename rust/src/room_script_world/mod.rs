//! Single production StateScript `World` host (`RoomScriptWorld`) unifying
//! `BodyWorld`, `EnemyWorld`, `GateWorld`, `EncounterWorld`, `StockBotWorld`,
//! and `DeployableWorld` onto one `impl World`.

mod effects;
mod queries;

use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::{
    game_combat::{DeployableWorld, EncounterWorld, GateWorld, RoomSpatialFrame, StockBotWorld},
    script_enemy::EnemyWorld,
    script_graph::GraphStore,
    script_init::*,
    script_player::BodyWorld,
};

/// Unified StateScript `World` host for every room actor and scene entity.
pub(crate) enum RoomScriptWorld<'a> {
    Player(&'a mut BodyWorld),
    Enemy(EnemyWorld<'a>),
    Gate(GateWorld<'a>),
    Encounter(EncounterWorld<'a>),
    StockBot(&'a mut StockBotWorld),
    Deployable(&'a mut DeployableWorld),
}

impl<'a> RoomScriptWorld<'a> {
    pub(crate) fn player(host: &'a mut BodyWorld) -> Self {
        Self::Player(host)
    }

    pub(crate) fn enemy(host: EnemyWorld<'a>) -> Self {
        Self::Enemy(host)
    }

    pub(crate) fn gate(host: GateWorld<'a>) -> Self {
        Self::Gate(host)
    }

    pub(crate) fn encounter(host: EncounterWorld<'a>) -> Self {
        Self::Encounter(host)
    }

    pub(crate) fn stock_bot(host: &'a mut StockBotWorld) -> Self {
        Self::StockBot(host)
    }

    pub(crate) fn deployable(host: &'a mut DeployableWorld) -> Self {
        Self::Deployable(host)
    }

    #[cfg(test)]
    pub(crate) fn as_enemy(&self) -> &EnemyWorld<'a> {
        match self {
            Self::Enemy(h) => h,
            _ => unreachable!("expected Enemy RoomScriptWorld"),
        }
    }

    #[cfg(test)]
    pub(crate) fn as_enemy_mut(&mut self) -> &mut EnemyWorld<'a> {
        match self {
            Self::Enemy(h) => h,
            _ => unreachable!("expected Enemy RoomScriptWorld"),
        }
    }

    fn graphs_and_mode(&self) -> (&GraphStore, u64) {
        match self {
            Self::Player(h) => (h.graphs_ref(), h.mode_guid()),
            Self::Enemy(h) => (h.graphs, h.binding.mode),
            Self::Gate(h) => (h.graphs, h.mode),
            Self::Encounter(h) => (h.graphs, h.mode),
            Self::StockBot(h) => (h.graphs_ref(), h.mode_guid()),
            Self::Deployable(h) => (h.graphs_ref(), h.mode_guid()),
        }
    }

    pub(super) fn spatial_frame(&self) -> Option<&RoomSpatialFrame> {
        match self {
            Self::Player(_) | Self::Enemy(_) | Self::Gate(_) | Self::Encounter(_) => None,
            Self::StockBot(h) => h.spatial_frame_ref(),
            Self::Deployable(h) => h.spatial_frame_ref(),
        }
    }
}

impl World for RoomScriptWorld<'_> {
    fn edit_velocity(
        &mut self,
        site: Site,
        frame: u32,
        value: crate::script_wire::Value,
        cap: bool,
    ) -> bool {
        self.dispatch_edit_velocity(site, frame, value, cap)
    }
    fn cap_horizontal_velocity(&mut self, site: Site, frame: u32, cap: f64) -> bool {
        self.dispatch_cap_horizontal_velocity(site, frame, cap)
    }
    fn apply_velocity_impulse(
        &mut self,
        site: Site,
        frame: u32,
        vertical: f64,
        delta: [f64; 3],
    ) -> bool {
        self.dispatch_apply_velocity_impulse(site, frame, vertical, delta)
    }
    fn admits_velocity_ops(&self, site: Site) -> bool {
        self.dispatch_admits_velocity_ops(site)
    }
    fn apply_velocity_ops(&mut self, site: Site, frame: u32, ops: &[VelocityOp]) -> bool {
        self.dispatch_apply_velocity_ops(site, frame, ops)
    }
    fn queue_blink(&mut self, site: Site, frame: u32, distance: f64) -> bool {
        self.dispatch_queue_blink(site, frame, distance)
    }
    fn summoner_beam_contact(&self, site: Site) -> Option<BeamContact> {
        self.dispatch_summoner_beam_contact(site)
    }
    fn generic_beam_contact(
        &self,
        site: Site,
        origin: Option<[f64; 3]>,
        direction: Option<[f64; 3]>,
        length: Option<f64>,
        radius: f64,
        filter: &Json,
    ) -> Option<GenericBeamContact> {
        self.dispatch_generic_beam_contact(site, origin, direction, length, radius, filter)
    }
    fn queue_modify_health(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
    ) -> bool {
        self.dispatch_queue_modify_health(site, target, delta, impulse)
    }
    fn spawn_pet(&mut self, site: Site, spawn: PetSpawn) -> Option<u32> {
        self.dispatch_spawn_pet(site, spawn)
    }
    fn despawn_pet(&mut self, site: Site, entity: u32) -> bool {
        self.dispatch_despawn_pet(site, entity)
    }
    fn request_possess_entity(&mut self, site: Site, target: u32) -> bool {
        self.dispatch_request_possess_entity(site, target)
    }
    fn observe_local_game_message(&mut self, site: Site, message: u64) {
        self.dispatch_observe_local_game_message(site, message)
    }
    fn duplicate_target_entity(&mut self, site: Site, target: u32) -> bool {
        self.dispatch_duplicate_target_entity(site, target)
    }
    fn set_combat_mod(&mut self, site: Site, entry: Option<CombatModEntry>) -> bool {
        self.dispatch_set_combat_mod(site, entry)
    }
    fn set_deflect_state(&mut self, site: Site, state: Option<DeflectState>) -> bool {
        self.dispatch_set_deflect_state(site, state)
    }
    fn set_target_aura(
        &mut self,
        site: Site,
        targets: &[u32],
        effect: u64,
        param: Option<f64>,
        elapsed_ms: u64,
    ) -> bool {
        self.dispatch_set_target_aura(site, targets, effect, param, elapsed_ms)
    }
    fn record_recall_sample(&mut self, site: Site, window_secs: f64) -> bool {
        self.dispatch_record_recall_sample(site, window_secs)
    }
    fn execute_recall(&mut self, site: Site, frame: u32) -> Option<[f64; 3]> {
        self.dispatch_execute_recall(site, frame)
    }
    fn set_ball_roll_state(&mut self, site: Site, active: bool, max_speed: f64) -> bool {
        self.dispatch_set_ball_roll_state(site, active, max_speed)
    }
    fn summoner_beam_damage(&mut self, site: Site, target: u32, amount: f64) -> bool {
        self.dispatch_summoner_beam_damage(site, target, amount)
    }
    fn body_display_name(&self, site: Site, entity: u32) -> Option<String> {
        self.dispatch_body_display_name(site, entity)
    }
    fn has_dynamic_map_rigid_bodies(&self, site: Site) -> Option<bool> {
        self.dispatch_has_dynamic_map_rigid_bodies(site)
    }
    fn objective_route_active(&self, site: Site) -> Option<bool> {
        self.dispatch_objective_route_active(site)
    }
    fn request_corpse_retirement(&mut self, site: Site, entity: u32, phase_exit: bool) -> bool {
        self.dispatch_request_corpse_retirement(site, entity, phase_exit)
    }
    fn entity_velocity(&self, entity: u32) -> crate::script_expr::VelocityQuery {
        self.dispatch_entity_velocity(entity)
    }
    fn body_angle(
        &self,
        entity: u32,
        axis: crate::script_expr::BodyAngle,
    ) -> crate::script_expr::AngleQuery {
        self.dispatch_body_angle(entity, axis)
    }
    fn entity_exists(&self, entity: u32) -> Option<bool> {
        self.dispatch_entity_exists(entity)
    }
    fn known_position(&self, entity: u32) -> Option<[f64; 3]> {
        self.dispatch_known_position(entity)
    }
    fn emit_contact_effect(
        &mut self,
        site: Site,
        source: u32,
        resource: u64,
        targets: &[u32],
    ) -> bool {
        self.dispatch_emit_contact_effect(site, source, resource, targets)
    }
    #[allow(clippy::too_many_arguments)]
    fn cone_targets(
        &self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        angle: f64,
        visible: bool,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        self.dispatch_cone_targets(site, origin, offset, radius, angle, visible, filter)
    }
    #[allow(clippy::too_many_arguments)]
    fn cone_targets_with_cylinder(
        &self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        angle: f64,
        cylinder_radius: f64,
        visible: bool,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        self.dispatch_cone_targets_with_cylinder(
            site,
            origin,
            offset,
            radius,
            angle,
            cylinder_radius,
            visible,
            filter,
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn cone_targets_directed(
        &self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        angle: f64,
        cylinder_radius: f64,
        yaw_deg: Option<f64>,
        pitch_deg: Option<f64>,
        visible: bool,
        filter: &Json,
    ) -> Option<Vec<TrackedTarget>> {
        self.dispatch_cone_targets_directed(
            site,
            origin,
            offset,
            radius,
            angle,
            cylinder_radius,
            yaw_deg,
            pitch_deg,
            visible,
            filter,
        )
    }
    fn entity_alive(&self, site: Site, entity: u32) -> bool {
        self.dispatch_entity_alive(site, entity)
    }
    fn tracked_targets(
        &mut self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        self.dispatch_tracked_targets(site, origin, offset, radius, filter)
    }
    #[allow(clippy::too_many_arguments)]
    fn swept_tracked_targets(
        &mut self,
        site: Site,
        origin: u32,
        start_offset: [f64; 3],
        end_offset: Option<[f64; 3]>,
        local_space: bool,
        radius: f64,
        visible: bool,
        filter: &Json,
    ) -> Option<Vec<TrackedTarget>> {
        self.dispatch_swept_tracked_targets(
            site,
            origin,
            start_offset,
            end_offset,
            local_space,
            radius,
            visible,
            filter,
        )
    }
    fn view_targets(&self, site: Site, query: &ViewTargetQuery<'_>) -> Option<Vec<u32>> {
        self.dispatch_view_targets(site, query)
    }
    fn witch_staff_targets(&self, site: Site, radius: f64) -> Option<Vec<u32>> {
        self.dispatch_witch_staff_targets(site, radius)
    }
    fn set_witch_staff_effect(&mut self, site: Site, effect: Option<(u32, f64)>) -> bool {
        self.dispatch_set_witch_staff_effect(site, effect)
    }
    fn heal_from_witch_staff(&mut self, site: Site, source: u32, amount: f64) -> bool {
        self.dispatch_heal_from_witch_staff(site, source, amount)
    }
    fn self_damage(&mut self, site: Site, amount: f64) -> bool {
        self.dispatch_self_damage(site, amount)
    }
    fn queue_health_change(&mut self, site: Site, target: u32, delta: f64) -> bool {
        self.dispatch_queue_health_change(site, target, delta)
    }
    fn queue_health_changes(&mut self, site: Site, changes: &[(u32, f64)]) -> bool {
        self.dispatch_queue_health_changes(site, changes)
    }
    fn contact_volume_targets(
        &self,
        site: Site,
        volume: ContactVolume,
    ) -> Option<Vec<ContactTarget>> {
        self.dispatch_contact_volume_targets(site, volume)
    }
    fn queue_contact_damage(
        &mut self,
        site: Site,
        source_frame: u32,
        damage: f64,
        changes: &[(u32, Option<[f64; 3]>)],
    ) -> bool {
        self.dispatch_queue_contact_damage(site, source_frame, damage, changes)
    }
    fn queue_scripted_motion(
        &mut self,
        site: Site,
        frame: u32,
        motion: ScriptedMotion,
    ) -> Option<bool> {
        self.dispatch_queue_scripted_motion(site, frame, motion)
    }
    fn recharge_shields(&mut self, site: Site, amount: f64) -> bool {
        self.dispatch_recharge_shields(site, amount)
    }
    fn explosion_damage(&mut self, site: Site, target: u32, amount: f64) -> bool {
        self.dispatch_explosion_damage(site, target, amount)
    }
    fn entity_team(&self, site: Site, entity: u32) -> Option<i8> {
        self.dispatch_entity_team(site, entity)
    }
    fn for_code_transport(&self, site: Site) -> Option<bool> {
        self.dispatch_for_code_transport(site)
    }
    fn ai_behavior_request(
        &mut self,
        site: Site,
        record: AiBehaviorRequest,
        active: bool,
    ) -> Option<bool> {
        self.dispatch_ai_behavior_request(site, record, active)
    }
    fn entity_hero(&self, site: Site, entity: u32) -> Option<u64> {
        self.dispatch_entity_hero(site, entity)
    }
    fn entity_knockback_scale(&self, site: Site, entity: u32) -> f64 {
        self.dispatch_entity_knockback_scale(site, entity)
    }
    fn entity_definition(&self, site: Site, entity: u32) -> Option<u64> {
        self.dispatch_entity_definition(site, entity)
    }
    fn entity_health(
        &self,
        site: Site,
        entity: u32,
        kind: Option<crate::vitals::PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        self.dispatch_entity_health(site, entity, kind, maximum)
    }
    fn total_health(&self, site: Site, entity: u32) -> crate::script_expr::HealthQuery {
        self.dispatch_total_health(site, entity)
    }
    fn outline_context_available(&self, site: Site) -> Option<bool> {
        self.dispatch_outline_context_available(site)
    }
    fn supports_static_model_protection(&self, site: Site) -> bool {
        self.dispatch_supports_static_model_protection(site)
    }
    fn set_encounter_model_enabled(&mut self, site: Site, enabled: bool) -> bool {
        self.dispatch_set_encounter_model_enabled(site, enabled)
    }
    fn set_cinematic_aim_lock(&mut self, site: Site, active: bool) -> bool {
        self.dispatch_set_cinematic_aim_lock(site, active)
    }
    fn set_captured_aim_lock(&mut self, site: Site, degrees: Option<[f64; 2]>) -> bool {
        self.dispatch_set_captured_aim_lock(site, degrees)
    }
    fn set_pitch_lock(&mut self, site: Site, degrees: Option<f64>) -> bool {
        self.dispatch_set_pitch_lock(site, degrees)
    }
    fn set_surface_target_mode(
        &mut self,
        site: Site,
        mode: Option<crate::script_init::SurfaceTargetMode>,
    ) -> bool {
        self.dispatch_set_surface_target_mode(site, mode)
    }
    fn queue_modify_health_with_meta(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: HitTags,
    ) -> bool {
        self.dispatch_queue_modify_health_with_meta(site, target, delta, impulse, loadout, tags)
    }
    #[allow(clippy::too_many_arguments)]
    fn queue_modify_health_with_instigator(
        &mut self,
        site: Site,
        instigator: Option<u32>,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: HitTags,
    ) -> bool {
        self.dispatch_queue_modify_health_with_instigator(
            site, instigator, target, delta, impulse, loadout, tags,
        )
    }
    fn set_same_team_contact_suppressed(&mut self, site: Site, suppressed: bool) -> bool {
        self.dispatch_set_same_team_contact_suppressed(site, suppressed)
    }
    fn set_outgoing_damage_filter(&mut self, site: Site, adjustment: Option<f64>) -> bool {
        self.dispatch_set_outgoing_damage_filter(site, adjustment)
    }
    fn voice_context(&mut self, site: Site) -> Option<bool> {
        self.dispatch_voice_context(site)
    }
    fn voice_manager(&mut self, site: Site) -> Option<bool> {
        self.dispatch_voice_manager(site)
    }
    fn voice_clock(&mut self, site: Site, now_ms: u64) -> Option<f64> {
        self.dispatch_voice_clock(site, now_ms)
    }
    fn voice_stimulus(
        &mut self,
        site: Site,
        guid: u64,
    ) -> Option<Option<crate::script_voice::Stimulus>> {
        self.dispatch_voice_stimulus(site, guid)
    }
    fn voice_allow(&mut self, site: Site, stimulus: crate::script_voice::Stimulus) -> Option<bool> {
        self.dispatch_voice_allow(site, stimulus)
    }
    fn voice_actor_required(&self, site: Site, stimulus: crate::script_voice::Stimulus) -> bool {
        self.dispatch_voice_actor_required(site, stimulus)
    }
    fn voice_submit(
        &mut self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
        targets: &[u32],
        actor: Option<&crate::script_wire::Value>,
    ) -> Result<Option<u32>, &'static str> {
        self.dispatch_voice_submit(site, stimulus, targets, actor)
    }
    fn voice_duration(&mut self, site: Site, handle: u32, guid: u64, mode: bool) -> Option<f64> {
        self.dispatch_voice_duration(site, handle, guid, mode)
    }
    fn voice_part(&mut self, site: Site, number: u16) -> Option<f64> {
        self.dispatch_voice_part(site, number)
    }
    fn boss_intro_cue(
        &self,
        node: &crate::script_graph::Node,
    ) -> Option<crate::script_voice::IntroCue> {
        self.dispatch_boss_intro_cue(node)
    }
    fn play_boss_intro_voice(
        &mut self,
        site: Site,
        cue: crate::script_voice::IntroCue,
    ) -> Option<u64> {
        self.dispatch_play_boss_intro_voice(site, cue)
    }
    fn is_victory_voice(&self, node: &crate::script_graph::Node) -> bool {
        self.dispatch_is_victory_voice(node)
    }
    fn play_victory_voice(&mut self, site: Site, actor: &crate::script_wire::Value) -> Option<u64> {
        self.dispatch_play_victory_voice(site, actor)
    }
    fn gate_voice_cue(&self, node: &crate::script_graph::Node) -> Option<u64> {
        self.dispatch_gate_voice_cue(node)
    }
    fn play_gate_voice(&mut self, site: Site, stimulus: u64, attacker: Option<u32>) -> Option<u64> {
        self.dispatch_play_gate_voice(site, stimulus, attacker)
    }
    fn route_game_message(
        &mut self,
        site: Site,
        message: u64,
        parameters: &crate::script_wire::Variables,
    ) -> bool {
        self.dispatch_route_game_message(site, message, parameters)
    }
    fn queue_mode_action(&mut self, site: Site) -> bool {
        self.dispatch_queue_mode_action(site)
    }
    fn spatial_binding_owner_available(&self, site: Site) -> Option<bool> {
        self.dispatch_spatial_binding_owner_available(site)
    }
    fn voice_category_service_available(&self, site: Site) -> Option<bool> {
        self.dispatch_voice_category_service_available(site)
    }
    fn player_stats_available(&self, site: Site) -> Option<bool> {
        self.dispatch_player_stats_available(site)
    }
    fn player_stats_service_available(&self, site: Site) -> Option<bool> {
        self.dispatch_player_stats_service_available(site)
    }
    fn player_stats_sink_ready(&self, site: Site) -> bool {
        self.dispatch_player_stats_sink_ready(site)
    }
    fn record_player_stat(&mut self, site: Site, target: u32, stat: u64, amount: f64) -> bool {
        self.dispatch_record_player_stat(site, target, stat, amount)
    }
    fn local_combat_context_available(&self, site: Site) -> Option<bool> {
        self.dispatch_local_combat_context_available(site)
    }
    fn set_ai_control_setting(&mut self, site: Site, scalar: f32, flag: bool) -> bool {
        self.dispatch_set_ai_control_setting(site, scalar, flag)
    }
    fn ai_control_override(
        &mut self,
        site: Site,
        record: AiControlOverride,
        active: bool,
    ) -> Option<bool> {
        self.dispatch_ai_control_override(site, record, active)
    }
    fn ai_facing(&mut self, site: Site, record: AiFacing, active: bool) -> Option<bool> {
        self.dispatch_ai_facing(site, record, active)
    }
    fn set_facing_claim(&mut self, site: Site, record: AiFacing, active: bool) -> Option<bool> {
        self.dispatch_set_facing_claim(site, record, active)
    }
    fn ai_weapon_override(
        &mut self,
        site: Site,
        record: AiWeaponOverride,
        active: bool,
    ) -> Option<bool> {
        self.dispatch_ai_weapon_override(site, record, active)
    }
    fn create_entity(
        &mut self,
        site: Site,
        request: &EntityCreation,
    ) -> Result<Option<u32>, String> {
        self.dispatch_create_entity(site, request)
    }
    fn play_script(&mut self, site: Site, target: u32, request: PlayScript) -> bool {
        self.dispatch_play_script(site, target, request)
    }
    fn creation_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.dispatch_creation_position(entity)
    }
    fn ruleset(&mut self, id: u32) -> Option<crate::script_wire::Value> {
        self.dispatch_ruleset(id)
    }
    fn entity_variable(&mut self, entity: u32, id: u32) -> Option<crate::script_wire::Value> {
        self.dispatch_entity_variable(entity, id)
    }
    fn position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.dispatch_position(entity)
    }
    fn forward(&self, entity: u32) -> Option<[f64; 3]> {
        self.dispatch_forward(entity)
    }
    fn pitch(&self, entity: u32) -> Option<f64> {
        self.dispatch_pitch(entity)
    }
    fn authored_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.dispatch_authored_position(entity)
    }
    fn authored_forward(&self, entity: u32) -> Option<[f64; 3]> {
        self.dispatch_authored_forward(entity)
    }
    fn body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        self.dispatch_body_eye_position(entity)
    }
    fn body_hardpoint_position(&self, entity: u32, hardpoint: u64) -> Option<[f64; 3]> {
        self.dispatch_body_hardpoint_position(entity, hardpoint)
    }
    fn body_bone_point(&mut self, entity: u32, bone: u64, local: [f64; 3]) -> Option<[f64; 3]> {
        self.dispatch_body_bone_point(entity, bone, local)
    }
    fn room_actor_identity(&self, entity: u32) -> Option<u64> {
        self.dispatch_room_actor_identity(entity)
    }
    fn spray_placement(
        &self,
        reach: f64,
        command_frame: Option<u32>,
    ) -> Option<Option<SprayPlacement>> {
        self.dispatch_spray_placement(reach, command_frame)
    }
    fn equipped_cosmetic(
        &self,
        entity: u32,
        slot: usize,
        cosmetic: crate::script_expr::EquippedCosmetic,
    ) -> Option<u64> {
        self.dispatch_equipped_cosmetic(entity, slot, cosmetic)
    }
    fn body_has_hardpoint(&self, site: Site, entity: u32, hardpoint: u64) -> Option<bool> {
        self.dispatch_body_has_hardpoint(site, entity, hardpoint)
    }
    fn body_active(&self, site: Site) -> Option<bool> {
        self.dispatch_body_active(site)
    }
    fn spatial_candidates(&self) -> Option<&[crate::script_expr::SpatialCandidate]> {
        self.dispatch_spatial_candidates()
    }
    fn room_entities(&self) -> Option<&BTreeMap<u32, crate::script_expr::RoomEntityFacts>> {
        self.dispatch_room_entities()
    }
    fn spatial_line_clear(&self, origin: [f64; 3], target: [f64; 3]) -> Option<bool> {
        self.dispatch_spatial_line_clear(origin, target)
    }
    fn ability_ground_ray(
        &self,
        site: Site,
        frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        length: f64,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        self.dispatch_ability_ground_ray(site, frame, origin, direction, length)
    }
    fn spatial_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        self.dispatch_spatial_ray_cast(site, vm_frame, origin, direction, max_distance)
    }
    fn profiled_static_ray(
        &self,
        site: Site,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        category: u16,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        self.dispatch_profiled_static_ray(site, origin, direction, max_distance, category)
    }
    fn hook_pull_geometry(&self, site: Site) -> Option<HookPullGeometry> {
        self.dispatch_hook_pull_geometry(site)
    }
    fn owner_collision_category(&self, site: Site) -> Option<u16> {
        self.dispatch_owner_collision_category(site)
    }
    fn spatial_actor_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        targets: &[u32],
    ) -> Option<Option<crate::script_expr::SpatialActorRayHit>> {
        self.dispatch_spatial_actor_ray_cast(
            site,
            vm_frame,
            origin,
            direction,
            max_distance,
            targets,
        )
    }
    fn movement_sample(&self, site: Site) -> Option<MovementSample> {
        self.dispatch_movement_sample(site)
    }
    fn engine_setting(&self, _site: Site, key: u32) -> crate::script_expr::EngineSetting {
        let (graphs, mode) = self.graphs_and_mode();
        crate::body_ruleset::engine_setting(graphs, mode, key)
    }
    fn local_command_present(&self, site: Site) -> Option<bool> {
        self.dispatch_local_command_present(site)
    }
    fn native(&mut self, site: Site, config: &Json) -> Option<crate::script_wire::Value> {
        self.dispatch_native(site, config)
    }
    fn native_uses_initial(&self, site: Site, config: &Json) -> bool {
        self.dispatch_native_uses_initial(site, config)
    }
    fn body_scale(
        &mut self,
        site: Site,
        target: u32,
        override_value: &crate::script_wire::Value,
    ) -> Option<f64> {
        self.dispatch_body_scale(site, target, override_value)
    }
    fn body_health(
        &self,
        site: Site,
        kind: Option<crate::vitals::PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        self.dispatch_body_health(site, kind, maximum)
    }
    fn add_health_pool(
        &mut self,
        site: Site,
        kind: crate::vitals::PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        self.dispatch_add_health_pool(site, kind, maximum, current)
    }
    fn add_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
        stacked: bool,
    ) -> Option<u32> {
        self.dispatch_add_temporary_shield(site, identifier, amount, stacked)
    }
    fn temporary_shield_current(&self, site: Site, identifier: u64) -> Option<f64> {
        self.dispatch_temporary_shield_current(site, identifier)
    }
    fn drain_temporary_shield(&mut self, site: Site, identifier: u64, amount: f64) -> Option<f64> {
        self.dispatch_drain_temporary_shield(site, identifier, amount)
    }
    fn health_pool_current(&self, site: Site, pool: u32) -> Option<f64> {
        self.dispatch_health_pool_current(site, pool)
    }
    fn remove_health_pool(&mut self, site: Site, pool: u32) -> Option<f64> {
        self.dispatch_remove_health_pool(site, pool)
    }
    fn add_wave_health(&mut self, site: Site, amount: f64) -> Option<Option<u32>> {
        self.dispatch_add_wave_health(site, amount)
    }
    fn has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        self.dispatch_has_target_tag(site, entity, tag)
    }
    fn combat_targets(&self, site: Site, config: &Json) -> Option<Vec<u32>> {
        self.dispatch_combat_targets(site, config)
    }
    fn static_target(&self, tag: u64) -> Option<u32> {
        self.dispatch_static_target(tag)
    }
    fn targets_with_tag(&self, site: Site, tag: u64, excluded: u64) -> Option<Vec<u32>> {
        self.dispatch_targets_with_tag(site, tag, excluded)
    }
    fn tagged_placements(&self, site: Site, tag: u64) -> Option<&[u32]> {
        self.dispatch_tagged_placements(site, tag)
    }
    fn participant_targets(&self, site: Site, filter: &Json) -> Option<Vec<u32>> {
        self.dispatch_participant_targets(site, filter)
    }
    fn encounter_body_alive(&self, entity: u32) -> Option<bool> {
        self.dispatch_encounter_body_alive(entity)
    }
    fn assign_team(&mut self, site: Site, entity: u32, team: i8) -> bool {
        self.dispatch_assign_team(site, entity, team)
    }
    fn team_members(&self, team: u8) -> Option<u32> {
        self.dispatch_team_members(team)
    }
    fn set_target_tag_effect(&mut self, site: Site, effect: TargetTagEffect, active: bool) -> bool {
        self.dispatch_set_target_tag_effect(site, effect, active)
    }
    fn scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        self.dispatch_scene_filter_policy(site, filter)
    }
    fn settled_scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
        target: &HealthTargetFacts,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        self.dispatch_settled_scene_filter_policy(site, filter, target)
    }
    fn entity_filter_flags(&self, site: Site, entity: u32) -> Option<u64> {
        self.dispatch_entity_filter_flags(site, entity)
    }
    fn entities_hostile(&self, site: Site, source: u32, target: u32, option: bool) -> Option<bool> {
        self.dispatch_entities_hostile(site, source, target, option)
    }
    fn settled_entities_hostile(
        &self,
        site: Site,
        source: u32,
        target: &HealthTargetFacts,
        option: bool,
    ) -> Option<bool> {
        self.dispatch_settled_entities_hostile(site, source, target, option)
    }
    fn body_on_fire(&mut self, site: Site, entity: u32) -> Option<crate::script_expr::OnFire> {
        self.dispatch_body_on_fire(site, entity)
    }
    fn entity_component92(&self, site: Site, entity: u32) -> Option<bool> {
        self.dispatch_entity_component92(site, entity)
    }
    fn related_entity(
        &mut self,
        site: Site,
        relation: crate::script_expr::EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        self.dispatch_related_entity(site, relation, entity)
    }
    fn linked_entity(&mut self, site: Site, entity: u32, slot: u32) -> Option<u32> {
        self.dispatch_linked_entity(site, entity, slot)
    }
    fn set_display_name(&mut self, site: Site, entity: u32, name: u64, active: bool) -> bool {
        self.dispatch_set_display_name(site, entity, name, active)
    }
    fn ai_walk_speed(&self, site: Site) -> Option<f64> {
        self.dispatch_ai_walk_speed(site)
    }
    fn selects_ai_behavior(&mut self, site: Site) -> Option<bool> {
        self.dispatch_selects_ai_behavior(site)
    }
    fn room_body_generation(&self, wire: u32) -> Option<u64> {
        self.dispatch_room_body_generation(wire)
    }
    fn queue_room_message(&mut self, site: Site, target: u32, message: RoomMessage) -> bool {
        self.dispatch_queue_room_message(site, target, message)
    }
    fn queue_room_cue(&mut self, site: Site, targets: &[u32], cue: RoomCue) -> bool {
        self.dispatch_queue_room_cue(site, targets, cue)
    }
    fn queue_equipped_voice(
        &mut self,
        site: Site,
        slot: usize,
        choose: &mut dyn FnMut(usize) -> usize,
    ) -> bool {
        self.dispatch_queue_equipped_voice(site, slot, choose)
    }
    fn actor_voice_available(&self, site: Site) -> bool {
        self.dispatch_actor_voice_available(site)
    }
    fn animation_duration(
        &mut self,
        site: Site,
        blend_tree: u64,
        alias: u64,
        category: u64,
    ) -> Option<f64> {
        self.dispatch_animation_duration(site, blend_tree, alias, category)
    }
    fn queue_actor_voice(
        &mut self,
        site: Site,
        criterion: u64,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        self.dispatch_queue_actor_voice(site, criterion, choose)
    }
    fn queue_actor_voice_with_audience(
        &mut self,
        site: Site,
        criterion: u64,
        speaker: u32,
        subject: Option<u32>,
        audience: Option<&[u32]>,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        self.dispatch_queue_actor_voice_with_audience(
            site, criterion, speaker, subject, audience, choose,
        )
    }
    fn send_message(
        &mut self,
        source: Site,
        target: u32,
        message: u64,
        parameters: &crate::script_wire::Variables,
    ) -> bool {
        self.dispatch_send_message(source, target, message, parameters)
    }
    fn ground_wave_targets(&self, site: Site, wave: &GroundWave, reach: f64) -> Option<Vec<u32>> {
        self.dispatch_ground_wave_targets(site, wave, reach)
    }
    fn shockwave_targets(&mut self, site: Site, reach: f64) -> Option<Vec<u32>> {
        self.dispatch_shockwave_targets(site, reach)
    }
    fn select_landing(&mut self, site: Site) -> LandingSelection {
        self.dispatch_select_landing(site)
    }
    fn admits_generic_player_runtime(&self, site: Site) -> bool {
        self.dispatch_admits_generic_player_runtime(site)
    }
    fn write_foreign_entity_variable(
        &mut self,
        site: Site,
        target: u32,
        variable: u32,
        value: crate::script_wire::Value,
    ) -> bool {
        self.dispatch_write_foreign_entity_variable(site, target, variable, value)
    }
    fn accepts_client_self_message(&self, site: Site, topic: u64) -> bool {
        self.dispatch_accepts_client_self_message(site, topic)
    }
}
