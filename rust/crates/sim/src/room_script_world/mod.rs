//! Single production StateScript `World` host (`RoomScriptWorld`) backed directly
//! by `(&mut bevy_ecs::world::World, bevy_ecs::entity::Entity)`.
//!
//! Every scripted actor and scene entity in a room attaches orthogonal `bevy_ecs`
//! components (`ScriptSubjectComponent`, `ScriptPoseComponent`, `ScriptVitalsComponent`,
//! `ScriptTagsAndModsComponent`, `ScriptMotionOutboxComponent`, `ScriptOwnerInputComponent`,
//! `ScriptAiControlComponent`, `ScriptRequestsOutboxComponent`, `ScriptGateComponent`,
//! `ScriptEncounterComponent`, `ScriptNpcPairComponent`) and runs through this single
//! non-enum host.

mod ai_and_director;
pub(crate) mod components;
mod native_and_vars;
mod npc_pair;
mod npc_pair_queries;
mod owner_abilities;
mod owner_queries;
mod pose_and_motion;
mod spatial_targeting;
mod vitals_and_tags;
mod voice_and_messages;

use std::collections::BTreeMap;

use bevy_ecs::{entity::Entity, world::World as EcsWorld};
use serde_json::Value as Json;

use self::components::*;
use crate::{
    game_combat::RoomSpatialFrame,
    script_expr::{
        AngleQuery, EngineSetting, EntityRelation, EquippedCosmetic, HealthQuery, OnFire,
        RoomEntityFacts, SceneFilterPolicy, SpatialActorRayHit, SpatialCandidate, SpatialRayHit,
        VelocityQuery,
    },
    script_graph::{GraphStore, Node},
    script_init::*,
    script_voice::{IntroCue, Stimulus},
    script_wire::{Value, Variables},
    vitals::PoolKind,
};

/// Direct `bevy_ecs::World`-backed StateScript `World` host.
pub(crate) struct RoomScriptWorld<'w> {
    pub(crate) world: &'w mut EcsWorld,
    pub(crate) subject: Entity,
}

impl<'w> RoomScriptWorld<'w> {
    pub(crate) fn new(world: &'w mut EcsWorld, subject: Entity) -> Self {
        Self { world, subject }
    }

    pub(super) fn env(&self) -> &ScriptEnvResource {
        self.world.resource::<ScriptEnvResource>()
    }

    pub(super) fn graphs(&self) -> &GraphStore {
        &self.env().graphs
    }

    pub(super) fn mode(&self) -> u64 {
        self.env().mode
    }

    pub(super) fn spatial_frame(&self) -> Option<&RoomSpatialFrame> {
        self.env().spatial_frame.as_deref()
    }

    pub(super) fn subject_comp(&self) -> Option<&ScriptSubjectComponent> {
        self.world.get::<ScriptSubjectComponent>(self.subject)
    }

    pub(super) fn subject_comp_mut(&mut self) -> Option<&mut ScriptSubjectComponent> {
        self.world
            .get_mut::<ScriptSubjectComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }

    pub(super) fn pose(&self) -> Option<&ScriptPoseComponent> {
        self.world.get::<ScriptPoseComponent>(self.subject)
    }

    pub(super) fn pose_mut(&mut self) -> Option<&mut ScriptPoseComponent> {
        self.world
            .get_mut::<ScriptPoseComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }

    pub(super) fn vitals_comp(&self) -> Option<&ScriptVitalsComponent> {
        self.world.get::<ScriptVitalsComponent>(self.subject)
    }

    pub(super) fn vitals_comp_mut(&mut self) -> Option<&mut ScriptVitalsComponent> {
        self.world
            .get_mut::<ScriptVitalsComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }

    pub(super) fn tags_mods(&self) -> Option<&ScriptTagsAndModsComponent> {
        self.world.get::<ScriptTagsAndModsComponent>(self.subject)
    }

    pub(super) fn tags_mods_mut(&mut self) -> Option<&mut ScriptTagsAndModsComponent> {
        self.world
            .get_mut::<ScriptTagsAndModsComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }

    pub(super) fn motion_outbox_mut(&mut self) -> Option<&mut ScriptMotionOutboxComponent> {
        self.world
            .get_mut::<ScriptMotionOutboxComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }

    pub(super) fn owner_input(&self) -> Option<&ScriptOwnerInputComponent> {
        self.world.get::<ScriptOwnerInputComponent>(self.subject)
    }

    pub(super) fn owner_input_mut(&mut self) -> Option<&mut ScriptOwnerInputComponent> {
        self.world
            .get_mut::<ScriptOwnerInputComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }

    pub(super) fn ai_control(&self) -> Option<&ScriptAiControlComponent> {
        self.world.get::<ScriptAiControlComponent>(self.subject)
    }

    pub(super) fn ai_control_mut(&mut self) -> Option<&mut ScriptAiControlComponent> {
        self.world
            .get_mut::<ScriptAiControlComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }

    pub(super) fn requests_mut(&mut self) -> Option<&mut ScriptRequestsOutboxComponent> {
        self.world
            .get_mut::<ScriptRequestsOutboxComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }

    pub(super) fn gate(&self) -> Option<&ScriptGateComponent> {
        self.world.get::<ScriptGateComponent>(self.subject)
    }

    pub(super) fn gate_mut(&mut self) -> Option<&mut ScriptGateComponent> {
        self.world
            .get_mut::<ScriptGateComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }

    pub(super) fn encounter(&self) -> Option<&ScriptEncounterComponent> {
        self.world.get::<ScriptEncounterComponent>(self.subject)
    }

    pub(super) fn encounter_mut(&mut self) -> Option<&mut ScriptEncounterComponent> {
        self.world
            .get_mut::<ScriptEncounterComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }

    pub(super) fn npc_pair(&self) -> Option<&ScriptNpcPairComponent> {
        self.world.get::<ScriptNpcPairComponent>(self.subject)
    }

    pub(super) fn npc_pair_mut(&mut self) -> Option<&mut ScriptNpcPairComponent> {
        self.world
            .get_mut::<ScriptNpcPairComponent>(self.subject)
            .map(bevy_ecs::world::Mut::into_inner)
    }
}

impl World for RoomScriptWorld<'_> {
    fn edit_velocity(&mut self, site: Site, frame: u32, value: Value, cap: bool) -> bool {
        self.ecs_edit_velocity(site, frame, value, cap)
    }
    fn cap_horizontal_velocity(&mut self, site: Site, frame: u32, cap: f64) -> bool {
        self.ecs_cap_horizontal_velocity(site, frame, cap)
    }
    fn apply_velocity_impulse(
        &mut self,
        site: Site,
        frame: u32,
        vertical: f64,
        delta: [f64; 3],
    ) -> bool {
        self.ecs_apply_velocity_impulse(site, frame, vertical, delta)
    }
    fn admits_velocity_ops(&self, site: Site) -> bool {
        self.ecs_admits_velocity_ops(site)
    }
    fn apply_velocity_ops(&mut self, site: Site, frame: u32, ops: &[VelocityOp]) -> bool {
        self.ecs_apply_velocity_ops(site, frame, ops)
    }
    fn queue_blink(&mut self, site: Site, frame: u32, distance: f64) -> bool {
        self.ecs_queue_blink(site, frame, distance)
    }
    fn summoner_beam_contact(&self, site: Site) -> Option<BeamContact> {
        self.ecs_summoner_beam_contact(site)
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
        self.ecs_generic_beam_contact(site, origin, direction, length, radius, filter)
    }
    fn queue_modify_health(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
    ) -> bool {
        self.ecs_queue_modify_health(site, target, delta, impulse)
    }
    fn spawn_pet(&mut self, site: Site, spawn: PetSpawn) -> Option<u32> {
        self.ecs_spawn_pet(site, spawn)
    }
    fn creation_primary_possessor(&mut self, site: Site, entity: u32) -> Option<u32> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        if entity == 0 {
            return Some(0);
        }
        if sub.controller != 0 && (entity == sub.entity || entity == sub.controller) {
            return Some(sub.controller);
        }
        self.spatial_frame()?.primary_possessor(entity)
    }
    fn despawn_pet(&mut self, site: Site, entity: u32) -> bool {
        self.ecs_despawn_pet(site, entity)
    }
    fn request_possess_entity(&mut self, site: Site, target: u32) -> bool {
        self.ecs_request_possess_entity(site, target)
    }
    fn observe_local_game_message(&mut self, site: Site, message: u64) {
        self.ecs_observe_local_game_message(site, message)
    }
    fn duplicate_target_entity(&mut self, site: Site, target: u32) -> bool {
        self.ecs_duplicate_target_entity(site, target)
    }
    fn set_combat_mod(&mut self, site: Site, entry: Option<CombatModEntry>) -> bool {
        self.ecs_set_combat_mod(site, entry)
    }
    fn set_deflect_state(&mut self, site: Site, state: Option<DeflectState>) -> bool {
        self.ecs_set_deflect_state(site, state)
    }
    fn set_target_aura(
        &mut self,
        site: Site,
        targets: &[u32],
        effect: u64,
        param: Option<f64>,
        parameters: &Variables,
        elapsed_ms: u64,
    ) -> bool {
        self.ecs_set_target_aura(site, targets, effect, param, parameters, elapsed_ms)
    }
    fn record_recall_sample(&mut self, site: Site, window_secs: f64) -> bool {
        self.ecs_record_recall_sample(site, window_secs)
    }
    fn execute_recall(&mut self, site: Site, frame: u32) -> Option<[f64; 3]> {
        self.ecs_execute_recall(site, frame)
    }
    fn set_ball_roll_state(&mut self, site: Site, active: bool, max_speed: f64) -> bool {
        self.ecs_set_ball_roll_state(site, active, max_speed)
    }
    fn summoner_beam_damage(&mut self, site: Site, target: u32, amount: f64) -> bool {
        self.ecs_summoner_beam_damage(site, target, amount)
    }
    fn body_display_name(&self, site: Site, entity: u32) -> Option<String> {
        self.ecs_body_display_name(site, entity)
    }
    fn has_dynamic_map_rigid_bodies(&self, site: Site) -> Option<bool> {
        self.ecs_has_dynamic_map_rigid_bodies(site)
    }
    fn objective_route_active(&self, site: Site) -> Option<bool> {
        self.ecs_objective_route_active(site)
    }
    fn request_corpse_retirement(&mut self, site: Site, entity: u32, phase_exit: bool) -> bool {
        self.ecs_request_corpse_retirement(site, entity, phase_exit)
    }
    fn entity_velocity(&self, entity: u32) -> VelocityQuery {
        self.ecs_entity_velocity(entity)
    }
    fn body_angle(&self, entity: u32, axis: crate::script_expr::BodyAngle) -> AngleQuery {
        self.ecs_body_angle(entity, axis)
    }
    fn entity_exists(&self, entity: u32) -> Option<bool> {
        self.ecs_entity_exists(entity)
    }
    fn known_position(&self, entity: u32) -> Option<[f64; 3]> {
        self.ecs_known_position(entity)
    }
    fn emit_contact_effect(
        &mut self,
        site: Site,
        source: u32,
        resource: u64,
        targets: &[u32],
    ) -> bool {
        self.ecs_emit_contact_effect(site, source, resource, targets)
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
        self.ecs_cone_targets(site, origin, offset, radius, angle, visible, filter)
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
        self.ecs_cone_targets_with_cylinder(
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
        self.ecs_cone_targets_directed(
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
        self.ecs_entity_alive(site, entity)
    }
    fn tracked_targets(
        &mut self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        self.ecs_tracked_targets(site, origin, offset, radius, filter)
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
        self.ecs_swept_tracked_targets(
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
        self.ecs_view_targets(site, query)
    }
    fn witch_staff_targets(&self, site: Site, radius: f64) -> Option<Vec<u32>> {
        self.ecs_witch_staff_targets(site, radius)
    }
    fn set_witch_staff_effect(&mut self, site: Site, effect: Option<(u32, f64)>) -> bool {
        self.ecs_set_witch_staff_effect(site, effect)
    }
    fn heal_from_witch_staff(&mut self, site: Site, source: u32, amount: f64) -> bool {
        self.ecs_heal_from_witch_staff(site, source, amount)
    }
    fn self_damage(&mut self, site: Site, amount: f64) -> bool {
        self.ecs_self_damage(site, amount)
    }
    fn queue_health_change(&mut self, site: Site, target: u32, delta: f64) -> bool {
        self.ecs_queue_health_change(site, target, delta)
    }
    fn queue_health_changes(&mut self, site: Site, changes: &[(u32, f64)]) -> bool {
        self.ecs_queue_health_changes(site, changes)
    }
    fn contact_volume_targets(
        &self,
        site: Site,
        volume: ContactVolume,
    ) -> Option<Vec<ContactTarget>> {
        self.ecs_contact_volume_targets(site, volume)
    }
    fn queue_contact_damage(
        &mut self,
        site: Site,
        source_frame: u32,
        damage: f64,
        changes: &[(u32, Option<[f64; 3]>)],
    ) -> bool {
        self.ecs_queue_contact_damage(site, source_frame, damage, changes)
    }
    fn queue_scripted_motion(
        &mut self,
        site: Site,
        frame: u32,
        motion: ScriptedMotion,
    ) -> Option<bool> {
        self.ecs_queue_scripted_motion(site, frame, motion)
    }
    fn recharge_shields(&mut self, site: Site, amount: f64) -> bool {
        self.ecs_recharge_shields(site, amount)
    }
    fn explosion_damage(&mut self, site: Site, target: u32, amount: f64) -> bool {
        self.ecs_explosion_damage(site, target, amount)
    }
    fn entity_team(&self, site: Site, entity: u32) -> Option<i8> {
        self.ecs_entity_team(site, entity)
    }
    fn for_code_transport(&self, site: Site) -> Option<bool> {
        self.ecs_for_code_transport(site)
    }
    fn ai_behavior_request(
        &mut self,
        site: Site,
        record: AiBehaviorRequest,
        active: bool,
    ) -> Option<bool> {
        self.ecs_ai_behavior_request(site, record, active)
    }
    fn entity_hero(&self, site: Site, entity: u32) -> Option<u64> {
        self.ecs_entity_hero(site, entity)
    }
    fn entity_knockback_scale(&self, site: Site, entity: u32) -> f64 {
        self.ecs_entity_knockback_scale(site, entity)
    }
    fn entity_definition(&self, site: Site, entity: u32) -> Option<u64> {
        self.ecs_entity_definition(site, entity)
    }
    fn entity_health(
        &self,
        site: Site,
        entity: u32,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        self.ecs_entity_health(site, entity, kind, maximum)
    }
    fn total_health(&self, site: Site, entity: u32) -> HealthQuery {
        self.ecs_total_health(site, entity)
    }
    fn outline_context_available(&self, site: Site) -> Option<bool> {
        self.ecs_outline_context_available(site)
    }
    fn supports_static_model_protection(&self, site: Site) -> bool {
        self.ecs_supports_static_model_protection(site)
    }
    fn set_encounter_model_enabled(&mut self, site: Site, enabled: bool) -> bool {
        self.ecs_set_encounter_model_enabled(site, enabled)
    }
    fn set_cinematic_aim_lock(&mut self, site: Site, active: bool) -> bool {
        self.ecs_set_cinematic_aim_lock(site, active)
    }
    fn set_captured_aim_lock(&mut self, site: Site, degrees: Option<[f64; 2]>) -> bool {
        self.ecs_set_captured_aim_lock(site, degrees)
    }
    fn set_pitch_lock(&mut self, site: Site, degrees: Option<f64>) -> bool {
        self.ecs_set_pitch_lock(site, degrees)
    }
    fn set_surface_target_mode(&mut self, site: Site, mode: Option<SurfaceTargetMode>) -> bool {
        self.ecs_set_surface_target_mode(site, mode)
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
        self.ecs_queue_modify_health_with_meta(site, target, delta, impulse, loadout, tags)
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
        self.ecs_queue_modify_health_with_instigator(
            site, instigator, target, delta, impulse, loadout, tags,
        )
    }
    fn set_same_team_contact_suppressed(&mut self, site: Site, suppressed: bool) -> bool {
        self.ecs_set_same_team_contact_suppressed(site, suppressed)
    }
    fn set_outgoing_damage_filter(&mut self, site: Site, adjustment: Option<f64>) -> bool {
        self.ecs_set_outgoing_damage_filter(site, adjustment)
    }
    fn voice_context(&mut self, site: Site) -> Option<bool> {
        self.ecs_voice_context(site)
    }
    fn voice_manager(&mut self, site: Site) -> Option<bool> {
        self.ecs_voice_manager(site)
    }
    fn voice_clock(&mut self, site: Site, now_ms: u64) -> Option<f64> {
        self.ecs_voice_clock(site, now_ms)
    }
    fn voice_stimulus(&mut self, site: Site, guid: u64) -> Option<Option<Stimulus>> {
        self.ecs_voice_stimulus(site, guid)
    }
    fn voice_allow(&mut self, site: Site, stimulus: Stimulus) -> Option<bool> {
        self.ecs_voice_allow(site, stimulus)
    }
    fn voice_actor_required(&self, site: Site, stimulus: Stimulus) -> bool {
        self.ecs_voice_actor_required(site, stimulus)
    }
    fn voice_submit(
        &mut self,
        site: Site,
        stimulus: Stimulus,
        targets: &[u32],
        actor: Option<&Value>,
    ) -> Result<Option<u32>, &'static str> {
        self.ecs_voice_submit(site, stimulus, targets, actor)
    }
    fn voice_duration(&mut self, site: Site, handle: u32, guid: u64, mode: bool) -> Option<f64> {
        self.ecs_voice_duration(site, handle, guid, mode)
    }
    fn voice_part(&mut self, site: Site, number: u16) -> Option<f64> {
        self.ecs_voice_part(site, number)
    }
    fn boss_intro_cue(&self, node: &Node) -> Option<IntroCue> {
        self.ecs_boss_intro_cue(node)
    }
    fn play_boss_intro_voice(&mut self, site: Site, cue: IntroCue) -> Option<u64> {
        self.ecs_play_boss_intro_voice(site, cue)
    }
    fn is_victory_voice(&self, node: &Node) -> bool {
        self.ecs_is_victory_voice(node)
    }
    fn play_victory_voice(&mut self, site: Site, actor: &Value) -> Option<u64> {
        self.ecs_play_victory_voice(site, actor)
    }
    fn gate_voice_cue(&self, node: &Node) -> Option<u64> {
        self.ecs_gate_voice_cue(node)
    }
    fn play_gate_voice(&mut self, site: Site, stimulus: u64, attacker: Option<u32>) -> Option<u64> {
        self.ecs_play_gate_voice(site, stimulus, attacker)
    }
    fn route_game_message(&mut self, site: Site, message: u64, parameters: &Variables) -> bool {
        self.ecs_route_game_message(site, message, parameters)
    }
    fn queue_mode_action(&mut self, site: Site) -> bool {
        self.ecs_queue_mode_action(site)
    }
    fn spatial_binding_owner_available(&self, site: Site) -> Option<bool> {
        self.ecs_spatial_binding_owner_available(site)
    }
    fn voice_category_service_available(&self, site: Site) -> Option<bool> {
        self.ecs_voice_category_service_available(site)
    }
    fn player_stats_available(&self, site: Site) -> Option<bool> {
        self.ecs_player_stats_available(site)
    }
    fn player_stats_service_available(&self, site: Site) -> Option<bool> {
        self.ecs_player_stats_service_available(site)
    }
    fn player_stats_sink_ready(&self, site: Site) -> bool {
        self.ecs_player_stats_sink_ready(site)
    }
    fn record_player_stat(&mut self, site: Site, target: u32, stat: u64, amount: f64) -> bool {
        self.ecs_record_player_stat(site, target, stat, amount)
    }
    fn local_combat_context_available(&self, site: Site) -> Option<bool> {
        self.ecs_local_combat_context_available(site)
    }
    fn set_ai_control_setting(&mut self, site: Site, scalar: f32, flag: bool) -> bool {
        self.ecs_set_ai_control_setting(site, scalar, flag)
    }
    fn ai_control_override(
        &mut self,
        site: Site,
        record: AiControlOverride,
        active: bool,
    ) -> Option<bool> {
        self.ecs_ai_control_override(site, record, active)
    }
    fn ai_facing(&mut self, site: Site, record: AiFacing, active: bool) -> Option<bool> {
        self.ecs_ai_facing(site, record, active)
    }
    fn set_facing_claim(&mut self, site: Site, record: AiFacing, active: bool) -> Option<bool> {
        self.ecs_set_facing_claim(site, record, active)
    }
    fn ai_weapon_override(
        &mut self,
        site: Site,
        record: AiWeaponOverride,
        active: bool,
    ) -> Option<bool> {
        self.ecs_ai_weapon_override(site, record, active)
    }
    fn create_entity(
        &mut self,
        site: Site,
        request: &EntityCreation,
    ) -> Result<Option<u32>, String> {
        self.ecs_create_entity(site, request)
    }
    fn play_script(&mut self, site: Site, target: u32, request: PlayScript) -> bool {
        self.ecs_play_script(site, target, request)
    }
    fn creation_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.ecs_creation_position(entity)
    }
    fn ruleset(&mut self, id: u32) -> Option<Value> {
        self.ecs_ruleset(id)
    }
    fn entity_variable(&mut self, entity: u32, id: u32) -> Option<Value> {
        self.ecs_entity_variable(entity, id)
    }
    fn position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.ecs_position(entity)
    }
    fn forward(&self, entity: u32) -> Option<[f64; 3]> {
        self.ecs_forward(entity)
    }
    fn pitch(&self, entity: u32) -> Option<f64> {
        self.ecs_pitch(entity)
    }
    fn authored_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.ecs_authored_position(entity)
    }
    fn authored_forward(&self, entity: u32) -> Option<[f64; 3]> {
        self.ecs_authored_forward(entity)
    }
    fn body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        self.ecs_body_eye_position(entity)
    }
    fn body_hardpoint_position(&self, entity: u32, hardpoint: u64) -> Option<[f64; 3]> {
        self.ecs_body_hardpoint_position(entity, hardpoint)
    }
    fn body_hardpoint_frame(&self, entity: u32, hardpoint: u64) -> Option<[f64; 16]> {
        self.ecs_body_hardpoint_frame(entity, hardpoint)
    }
    fn body_hardpoint_fallback_position(&self, entity: u32, hardpoint: u64) -> Option<[f64; 3]> {
        self.ecs_body_hardpoint_fallback_position(entity, hardpoint)
    }
    fn body_bone_point(&mut self, entity: u32, bone: u64, local: [f64; 3]) -> Option<[f64; 3]> {
        self.ecs_body_bone_point(entity, bone, local)
    }
    fn room_actor_identity(&self, entity: u32) -> Option<u64> {
        self.ecs_room_actor_identity(entity)
    }
    fn spray_placement(
        &self,
        reach: f64,
        command_frame: Option<u32>,
    ) -> Option<Option<SprayPlacement>> {
        self.ecs_spray_placement(reach, command_frame)
    }
    fn equipped_cosmetic(
        &self,
        entity: u32,
        slot: usize,
        cosmetic: EquippedCosmetic,
    ) -> Option<u64> {
        self.ecs_equipped_cosmetic(entity, slot, cosmetic)
    }
    fn body_has_hardpoint(&self, site: Site, entity: u32, hardpoint: u64) -> Option<bool> {
        self.ecs_body_has_hardpoint(site, entity, hardpoint)
    }
    fn body_active(&self, site: Site) -> Option<bool> {
        self.ecs_body_active(site)
    }
    fn spatial_candidates(&self) -> Option<&[SpatialCandidate]> {
        self.spatial_frame().map(RoomSpatialFrame::candidates)
    }
    fn room_entities(&self) -> Option<&BTreeMap<u32, RoomEntityFacts>> {
        self.spatial_frame()
            .and_then(RoomSpatialFrame::entity_facts)
    }
    fn spatial_line_clear(&self, origin: [f64; 3], target: [f64; 3]) -> Option<bool> {
        self.spatial_frame()
            .and_then(|f| f.line_clear(origin, target))
    }
    fn ability_ground_ray(
        &self,
        site: Site,
        frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        length: f64,
    ) -> Option<Option<SpatialRayHit>> {
        self.ecs_ability_ground_ray(site, frame, origin, direction, length)
    }
    fn spatial_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
    ) -> Option<Option<SpatialRayHit>> {
        self.ecs_spatial_ray_cast(site, vm_frame, origin, direction, max_distance)
    }
    fn profiled_static_ray(
        &self,
        site: Site,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        category: u16,
    ) -> Option<Option<SpatialRayHit>> {
        self.ecs_profiled_static_ray(site, origin, direction, max_distance, category)
    }
    fn hook_pull_geometry(&self, site: Site) -> Option<HookPullGeometry> {
        self.ecs_hook_pull_geometry(site)
    }
    fn owner_collision_category(&self, site: Site) -> Option<u16> {
        self.ecs_owner_collision_category(site)
    }
    fn spatial_actor_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        targets: &[u32],
    ) -> Option<Option<SpatialActorRayHit>> {
        self.ecs_spatial_actor_ray_cast(site, vm_frame, origin, direction, max_distance, targets)
    }
    fn set_wall_contact_state(&mut self, site: Site, contact: bool) -> Option<bool> {
        self.ecs_set_wall_contact_state(site, contact)
    }
    fn movement_sample(&self, site: Site) -> Option<MovementSample> {
        self.ecs_movement_sample(site)
    }
    fn engine_setting(&self, _site: Site, key: u32) -> EngineSetting {
        crate::body_ruleset::engine_setting(self.graphs(), self.mode(), key)
    }
    fn local_command_present(&self, site: Site) -> Option<bool> {
        self.ecs_local_command_present(site)
    }
    fn native(&mut self, site: Site, config: &Json) -> Option<Value> {
        self.ecs_native(site, config)
    }
    fn native_uses_initial(&self, site: Site, config: &Json) -> bool {
        self.ecs_native_uses_initial(site, config)
    }
    fn body_scale(&mut self, site: Site, target: u32, override_value: &Value) -> Option<f64> {
        self.ecs_body_scale(site, target, override_value)
    }
    fn body_health(&self, site: Site, kind: Option<PoolKind>, maximum: bool) -> Option<f64> {
        self.ecs_body_health(site, kind, maximum)
    }
    fn add_health_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        self.ecs_add_health_pool(site, kind, maximum, current)
    }
    fn add_timed_health_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        self.ecs_add_timed_health_pool(site, kind, maximum, current)
    }
    fn add_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
        stacked: bool,
    ) -> Option<u32> {
        self.ecs_add_temporary_shield(site, identifier, amount, stacked)
    }
    fn add_temporary_armour(&mut self, site: Site, identifier: u64, amount: f64) -> Option<u32> {
        self.ecs_add_temporary_armour(site, identifier, amount)
    }
    fn temporary_armour_current(&self, site: Site, identifier: u64) -> Option<f64> {
        self.ecs_temporary_armour_current(site, identifier)
    }
    fn temporary_shield_current(&self, site: Site, identifier: u64) -> Option<f64> {
        self.ecs_temporary_shield_current(site, identifier)
    }
    fn drain_temporary_shield(&mut self, site: Site, identifier: u64, amount: f64) -> Option<f64> {
        self.ecs_drain_temporary_shield(site, identifier, amount)
    }
    fn health_pool_current(&self, site: Site, pool: u32) -> Option<f64> {
        self.ecs_health_pool_current(site, pool)
    }
    fn drain_health_pool(&mut self, site: Site, pool: u32, amount: f64) -> Option<f64> {
        self.ecs_drain_health_pool(site, pool, amount)
    }
    fn remove_health_pool(&mut self, site: Site, pool: u32) -> Option<f64> {
        self.ecs_remove_health_pool(site, pool)
    }
    fn add_wave_health(&mut self, site: Site, amount: f64) -> Option<Option<u32>> {
        self.ecs_add_wave_health(site, amount)
    }
    fn has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        self.ecs_has_target_tag(site, entity, tag)
    }
    fn combat_targets(&self, site: Site, config: &Json) -> Option<Vec<u32>> {
        self.ecs_combat_targets(site, config)
    }
    fn static_target(&self, tag: u64) -> Option<u32> {
        self.ecs_static_target(tag)
    }
    fn targets_with_tag(&self, site: Site, tag: u64, excluded: u64) -> Option<Vec<u32>> {
        self.ecs_targets_with_tag(site, tag, excluded)
    }
    fn tagged_placements(&self, site: Site, tag: u64) -> Option<&[u32]> {
        self.ecs_tagged_placements(site, tag)
    }
    fn participant_targets(&self, site: Site, filter: &Json) -> Option<Vec<u32>> {
        self.ecs_participant_targets(site, filter)
    }
    fn encounter_body_alive(&self, entity: u32) -> Option<bool> {
        self.ecs_encounter_body_alive(entity)
    }
    fn assign_team(&mut self, site: Site, entity: u32, team: i8) -> bool {
        self.ecs_assign_team(site, entity, team)
    }
    fn team_members(&self, team: u8) -> Option<u32> {
        self.ecs_team_members(team)
    }
    fn set_target_tag_effect(&mut self, site: Site, effect: TargetTagEffect, active: bool) -> bool {
        self.ecs_set_target_tag_effect(site, effect, active)
    }
    fn scene_filter_policy(&self, site: Site, filter: &Json) -> Option<SceneFilterPolicy> {
        self.ecs_scene_filter_policy(site, filter)
    }
    fn settled_scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
        target: &HealthTargetFacts,
    ) -> Option<SceneFilterPolicy> {
        self.ecs_settled_scene_filter_policy(site, filter, target)
    }
    fn entity_filter_flags(&self, site: Site, entity: u32) -> Option<u64> {
        self.ecs_entity_filter_flags(site, entity)
    }
    fn entities_hostile(&self, site: Site, source: u32, target: u32, option: bool) -> Option<bool> {
        self.ecs_entities_hostile(site, source, target, option)
    }
    fn entities_friendly(
        &self,
        site: Site,
        source: u32,
        target: u32,
        option: bool,
    ) -> Option<bool> {
        self.ecs_entities_friendly(site, source, target, option)
    }
    fn settled_entities_hostile(
        &self,
        site: Site,
        source: u32,
        target: &HealthTargetFacts,
        option: bool,
    ) -> Option<bool> {
        self.ecs_settled_entities_hostile(site, source, target, option)
    }
    fn body_on_fire(&mut self, site: Site, entity: u32) -> Option<OnFire> {
        self.ecs_body_on_fire(site, entity)
    }
    fn entity_component92(&self, site: Site, entity: u32) -> Option<bool> {
        self.ecs_entity_component92(site, entity)
    }
    fn related_entity(&mut self, site: Site, relation: EntityRelation, entity: u32) -> Option<u32> {
        self.ecs_related_entity(site, relation, entity)
    }
    fn linked_entity(&mut self, site: Site, entity: u32, slot: u32) -> Option<u32> {
        self.ecs_linked_entity(site, entity, slot)
    }
    fn set_display_name(&mut self, site: Site, entity: u32, name: u64, active: bool) -> bool {
        self.ecs_set_display_name(site, entity, name, active)
    }
    fn ai_walk_speed(&self, site: Site) -> Option<f64> {
        self.ecs_ai_walk_speed(site)
    }
    fn selects_ai_behavior(&mut self, site: Site) -> Option<bool> {
        self.ecs_selects_ai_behavior(site)
    }
    fn room_body_generation(&self, wire: u32) -> Option<u64> {
        self.ecs_room_body_generation(wire)
    }
    fn persistent_message_policy(
        &self,
        site: Site,
    ) -> Option<crate::script_init::PersistentMessagePolicy> {
        self.ecs_persistent_message_policy(site)
    }
    fn persistent_message_identity(&self, entity: u32) -> Option<u64> {
        self.ecs_persistent_message_identity(entity)
    }
    fn publish_persistent_message(
        &mut self,
        site: Site,
        sender: crate::script_init::PersistentMessageSender,
    ) -> bool {
        self.ecs_publish_persistent_message(site, sender)
    }
    fn clear_persistent_message(
        &mut self,
        site: Site,
        token: crate::script_init::PersistentMessageToken,
    ) -> bool {
        self.ecs_clear_persistent_message(site, token)
    }
    fn persistent_message_candidates(
        &self,
        site: Site,
        topic: u32,
        flags: u32,
    ) -> Option<Vec<crate::script_init::PersistentMessageSender>> {
        self.ecs_persistent_message_candidates(site, topic, flags)
    }
    fn queue_room_message(&mut self, site: Site, target: u32, message: RoomMessage) -> bool {
        self.ecs_queue_room_message(site, target, message)
    }
    fn queue_room_cue(&mut self, site: Site, targets: &[u32], cue: RoomCue) -> bool {
        self.ecs_queue_room_cue(site, targets, cue)
    }
    fn queue_equipped_voice(
        &mut self,
        site: Site,
        slot: usize,
        choose: &mut dyn FnMut(usize) -> usize,
    ) -> bool {
        self.ecs_queue_equipped_voice(site, slot, choose)
    }
    fn actor_voice_available(&self, site: Site) -> bool {
        self.ecs_actor_voice_available(site)
    }
    fn native_model_animation_lifecycle(&self, site: Site) -> bool {
        self.ecs_native_model_animation_lifecycle(site)
    }
    fn animation_duration(
        &mut self,
        site: Site,
        blend_tree: u64,
        alias: u64,
        category: u64,
    ) -> Option<f64> {
        self.ecs_animation_duration(site, blend_tree, alias, category)
    }
    fn queue_actor_voice(
        &mut self,
        site: Site,
        criterion: u64,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        self.ecs_queue_actor_voice(site, criterion, choose)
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
        self.ecs_queue_actor_voice_with_audience(
            site, criterion, speaker, subject, audience, choose,
        )
    }
    fn send_message(
        &mut self,
        source: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        self.ecs_send_message(source, target, message, parameters)
    }
    fn ground_wave_targets(&self, site: Site, wave: &GroundWave, reach: f64) -> Option<Vec<u32>> {
        self.ecs_ground_wave_targets(site, wave, reach)
    }
    fn shockwave_targets(&mut self, site: Site, reach: f64) -> Option<Vec<u32>> {
        self.ecs_shockwave_targets(site, reach)
    }
    fn select_landing(&mut self, site: Site) -> LandingSelection {
        self.ecs_select_landing(site)
    }
    fn admits_generic_player_runtime(&self, site: Site) -> bool {
        self.subject_comp()
            .is_some_and(|s| s.admits_generic_player_runtime(site))
    }
    fn write_foreign_entity_variable(
        &mut self,
        site: Site,
        target: u32,
        variable: u32,
        value: Value,
    ) -> bool {
        self.ecs_write_foreign_entity_variable(site, target, variable, value)
    }
    fn accepts_client_self_message(&self, site: Site, topic: u64) -> bool {
        self.ecs_accepts_client_self_message(site, topic)
    }
}
