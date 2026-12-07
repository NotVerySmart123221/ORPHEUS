//! Mutable StateScript `World` effect dispatch for [`super::RoomScriptWorld`].

use super::RoomScriptWorld;
use serde_json::Value as Json;

use crate::script_init::*;

impl RoomScriptWorld<'_> {
    pub(super) fn dispatch_edit_velocity(
        &mut self,
        site: Site,
        frame: u32,
        value: crate::script_wire::Value,
        cap: bool,
    ) -> bool {
        match self {
            Self::Player(h) => h.edit_velocity(site, frame, value, cap),
            _ => false,
        }
    }
    pub(super) fn dispatch_cap_horizontal_velocity(
        &mut self,
        site: Site,
        frame: u32,
        cap: f64,
    ) -> bool {
        match self {
            Self::Player(h) => h.cap_horizontal_velocity(site, frame, cap),
            Self::Enemy(h) => h.cap_horizontal_velocity(site, frame, cap),
            _ => false,
        }
    }
    pub(super) fn dispatch_apply_velocity_impulse(
        &mut self,
        site: Site,
        frame: u32,
        vertical: f64,
        delta: [f64; 3],
    ) -> bool {
        match self {
            Self::Player(h) => h.apply_velocity_impulse(site, frame, vertical, delta),
            _ => false,
        }
    }
    pub(super) fn dispatch_apply_velocity_ops(
        &mut self,
        site: Site,
        frame: u32,
        ops: &[VelocityOp],
    ) -> bool {
        match self {
            Self::Player(h) => h.apply_velocity_ops(site, frame, ops),
            Self::Enemy(h) => h.apply_velocity_ops(site, frame, ops),
            _ => false,
        }
    }
    pub(super) fn dispatch_queue_blink(&mut self, site: Site, frame: u32, distance: f64) -> bool {
        match self {
            Self::Player(h) => h.queue_blink(site, frame, distance),
            _ => false,
        }
    }
    pub(super) fn dispatch_queue_modify_health(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
    ) -> bool {
        match self {
            Self::Player(h) => h.queue_modify_health(site, target, delta, impulse),
            _ => false,
            Self::Enemy(_) => {
                if delta != 0.0 {
                    self.queue_health_change(site, target, delta)
                } else {
                    false
                }
            }
        }
    }
    pub(super) fn dispatch_spawn_pet(&mut self, site: Site, spawn: PetSpawn) -> Option<u32> {
        match self {
            Self::Player(h) => h.spawn_pet(site, spawn),
            _ => None,
        }
    }
    pub(super) fn dispatch_despawn_pet(&mut self, site: Site, entity: u32) -> bool {
        match self {
            Self::Player(h) => h.despawn_pet(site, entity),
            _ => false,
        }
    }
    pub(super) fn dispatch_request_possess_entity(&mut self, site: Site, target: u32) -> bool {
        match self {
            Self::Player(h) => h.request_possess_entity(site, target),
            _ => false,
        }
    }
    pub(super) fn dispatch_observe_local_game_message(&mut self, site: Site, message: u64) {
        if let Self::Player(h) = self {
            h.observe_local_game_message(site, message);
        }
    }
    pub(super) fn dispatch_duplicate_target_entity(&mut self, site: Site, target: u32) -> bool {
        match self {
            Self::Player(h) => h.duplicate_target_entity(site, target),
            _ => false,
        }
    }
    pub(super) fn dispatch_set_combat_mod(
        &mut self,
        site: Site,
        entry: Option<CombatModEntry>,
    ) -> bool {
        match self {
            Self::Player(h) => h.set_combat_mod(site, entry),
            _ => false,
            Self::Enemy(_) => false,
        }
    }
    pub(super) fn dispatch_set_deflect_state(
        &mut self,
        site: Site,
        state: Option<DeflectState>,
    ) -> bool {
        match self {
            Self::Player(h) => h.set_deflect_state(site, state),
            _ => false,
        }
    }
    pub(super) fn dispatch_set_target_aura(
        &mut self,
        site: Site,
        targets: &[u32],
        effect: u64,
        param: Option<f64>,
        elapsed_ms: u64,
    ) -> bool {
        match self {
            Self::Player(h) => h.set_target_aura(site, targets, effect, param, elapsed_ms),
            _ => false,
        }
    }
    pub(super) fn dispatch_record_recall_sample(&mut self, site: Site, window_secs: f64) -> bool {
        match self {
            Self::Player(h) => h.record_recall_sample(site, window_secs),
            _ => false,
        }
    }
    pub(super) fn dispatch_execute_recall(&mut self, site: Site, frame: u32) -> Option<[f64; 3]> {
        match self {
            Self::Player(h) => h.execute_recall(site, frame),
            _ => None,
        }
    }
    pub(super) fn dispatch_set_ball_roll_state(
        &mut self,
        site: Site,
        active: bool,
        max_speed: f64,
    ) -> bool {
        match self {
            Self::Player(h) => h.set_ball_roll_state(site, active, max_speed),
            _ => false,
        }
    }
    pub(super) fn dispatch_summoner_beam_damage(
        &mut self,
        site: Site,
        target: u32,
        amount: f64,
    ) -> bool {
        match self {
            Self::Enemy(h) => h.summoner_beam_damage(site, target, amount),
            _ => false,
        }
    }
    pub(super) fn dispatch_request_corpse_retirement(
        &mut self,
        site: Site,
        entity: u32,
        phase_exit: bool,
    ) -> bool {
        match self {
            Self::Player(h) => h.request_corpse_retirement(site, entity, phase_exit),
            Self::Enemy(h) => h.request_corpse_retirement(site, entity, phase_exit),
            _ => false,
        }
    }
    pub(super) fn dispatch_emit_contact_effect(
        &mut self,
        site: Site,
        source: u32,
        resource: u64,
        targets: &[u32],
    ) -> bool {
        match self {
            Self::Player(h) => h.emit_contact_effect(site, source, resource, targets),
            Self::Enemy(h) => h.emit_contact_effect(site, source, resource, targets),
            _ => false,
        }
    }
    pub(super) fn dispatch_tracked_targets(
        &mut self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        match self {
            Self::Player(h) => h.tracked_targets(site, origin, offset, radius, filter),
            Self::Enemy(h) => h.tracked_targets(site, origin, offset, radius, filter),
            _ => None,
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_swept_tracked_targets(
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
        match self {
            Self::Player(h) => h.swept_tracked_targets(
                site,
                origin,
                start_offset,
                end_offset,
                local_space,
                radius,
                visible,
                filter,
            ),
            _ => None,
            Self::Enemy(_) => Some(
                self.tracked_targets(site, origin, start_offset, radius, filter)?
                    .into_iter()
                    .map(TrackedTarget::from)
                    .collect(),
            ),
        }
    }
    pub(super) fn dispatch_set_witch_staff_effect(
        &mut self,
        site: Site,
        effect: Option<(u32, f64)>,
    ) -> bool {
        match self {
            Self::Player(h) => h.set_witch_staff_effect(site, effect),
            Self::Enemy(h) => h.set_witch_staff_effect(site, effect),
            _ => false,
        }
    }
    pub(super) fn dispatch_heal_from_witch_staff(
        &mut self,
        site: Site,
        source: u32,
        amount: f64,
    ) -> bool {
        match self {
            Self::Enemy(h) => h.heal_from_witch_staff(site, source, amount),
            _ => false,
        }
    }
    pub(super) fn dispatch_self_damage(&mut self, site: Site, amount: f64) -> bool {
        match self {
            Self::Enemy(h) => h.self_damage(site, amount),
            _ => false,
        }
    }
    pub(super) fn dispatch_queue_health_change(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
    ) -> bool {
        match self {
            Self::Player(h) => h.queue_health_change(site, target, delta),
            Self::Enemy(h) => h.queue_health_change(site, target, delta),
            _ => false,
        }
    }
    pub(super) fn dispatch_queue_health_changes(
        &mut self,
        site: Site,
        changes: &[(u32, f64)],
    ) -> bool {
        match self {
            Self::Player(h) => h.queue_health_changes(site, changes),
            Self::Enemy(h) => h.queue_health_changes(site, changes),
            _ => false,
        }
    }
    pub(super) fn dispatch_queue_contact_damage(
        &mut self,
        site: Site,
        source_frame: u32,
        damage: f64,
        changes: &[(u32, Option<[f64; 3]>)],
    ) -> bool {
        match self {
            Self::Player(h) => h.queue_contact_damage(site, source_frame, damage, changes),
            _ => false,
        }
    }
    pub(super) fn dispatch_queue_scripted_motion(
        &mut self,
        site: Site,
        frame: u32,
        motion: ScriptedMotion,
    ) -> Option<bool> {
        match self {
            Self::Player(h) => h.queue_scripted_motion(site, frame, motion),
            Self::Enemy(h) => h.queue_scripted_motion(site, frame, motion),
            _ => None,
        }
    }
    pub(super) fn dispatch_recharge_shields(&mut self, site: Site, amount: f64) -> bool {
        match self {
            Self::Player(h) => h.recharge_shields(site, amount),
            Self::Enemy(h) => h.recharge_shields(site, amount),
            _ => false,
        }
    }
    pub(super) fn dispatch_explosion_damage(
        &mut self,
        site: Site,
        target: u32,
        amount: f64,
    ) -> bool {
        match self {
            Self::Enemy(h) => h.explosion_damage(site, target, amount),
            _ => false,
        }
    }
    pub(super) fn dispatch_ai_behavior_request(
        &mut self,
        site: Site,
        record: AiBehaviorRequest,
        active: bool,
    ) -> Option<bool> {
        match self {
            Self::Enemy(h) => h.ai_behavior_request(site, record, active),
            _ => None,
        }
    }
    pub(super) fn dispatch_set_encounter_model_enabled(
        &mut self,
        site: Site,
        enabled: bool,
    ) -> bool {
        match self {
            Self::Enemy(h) => h.set_encounter_model_enabled(site, enabled),
            _ => false,
        }
    }
    pub(super) fn dispatch_set_cinematic_aim_lock(&mut self, site: Site, active: bool) -> bool {
        match self {
            Self::Player(h) => h.set_cinematic_aim_lock(site, active),
            Self::Enemy(h) => h.set_cinematic_aim_lock(site, active),
            _ => false,
        }
    }
    pub(super) fn dispatch_set_captured_aim_lock(
        &mut self,
        site: Site,
        degrees: Option<[f64; 2]>,
    ) -> bool {
        match self {
            Self::Player(h) => h.set_captured_aim_lock(site, degrees),
            Self::Enemy(h) => h.set_captured_aim_lock(site, degrees),
            _ => false,
        }
    }
    pub(super) fn dispatch_set_pitch_lock(&mut self, site: Site, degrees: Option<f64>) -> bool {
        match self {
            Self::Player(h) => h.set_pitch_lock(site, degrees),
            _ => false,
        }
    }
    pub(super) fn dispatch_set_surface_target_mode(
        &mut self,
        site: Site,
        mode: Option<crate::script_init::SurfaceTargetMode>,
    ) -> bool {
        match self {
            Self::Player(h) => h.set_surface_target_mode(site, mode),
            _ => false,
        }
    }
    pub(super) fn dispatch_queue_modify_health_with_meta(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: HitTags,
    ) -> bool {
        match self {
            Self::Player(h) => {
                h.queue_modify_health_with_meta(site, target, delta, impulse, loadout, tags)
            }
            _ => false,
            Self::Enemy(_) => self.queue_modify_health(site, target, delta, impulse),
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_queue_modify_health_with_instigator(
        &mut self,
        site: Site,
        instigator: Option<u32>,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: HitTags,
    ) -> bool {
        match self {
            Self::Player(h) => h.queue_modify_health_with_instigator(
                site, instigator, target, delta, impulse, loadout, tags,
            ),
            _ => false,
            Self::Enemy(_) => {
                self.queue_modify_health_with_meta(site, target, delta, impulse, loadout, tags)
            }
        }
    }
    pub(super) fn dispatch_set_same_team_contact_suppressed(
        &mut self,
        site: Site,
        suppressed: bool,
    ) -> bool {
        match self {
            Self::Enemy(h) => h.set_same_team_contact_suppressed(site, suppressed),
            _ => false,
        }
    }
    pub(super) fn dispatch_set_outgoing_damage_filter(
        &mut self,
        site: Site,
        adjustment: Option<f64>,
    ) -> bool {
        match self {
            Self::Enemy(h) => h.set_outgoing_damage_filter(site, adjustment),
            _ => false,
        }
    }
    pub(super) fn dispatch_voice_context(&mut self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.voice_context(site),
            Self::Enemy(h) => h.voice_context(site),
            _ => None,
        }
    }
    pub(super) fn dispatch_voice_manager(&mut self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.voice_manager(site),
            Self::Enemy(h) => h.voice_manager(site),
            _ => None,
        }
    }
    pub(super) fn dispatch_voice_clock(&mut self, site: Site, now_ms: u64) -> Option<f64> {
        match self {
            Self::Player(h) => h.voice_clock(site, now_ms),
            Self::Enemy(h) => h.voice_clock(site, now_ms),
            _ => None,
        }
    }
    pub(super) fn dispatch_voice_stimulus(
        &mut self,
        site: Site,
        guid: u64,
    ) -> Option<Option<crate::script_voice::Stimulus>> {
        match self {
            Self::Player(h) => h.voice_stimulus(site, guid),
            Self::Enemy(h) => h.voice_stimulus(site, guid),
            _ => None,
        }
    }
    pub(super) fn dispatch_voice_allow(
        &mut self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
    ) -> Option<bool> {
        match self {
            Self::Player(h) => h.voice_allow(site, stimulus),
            Self::Enemy(h) => h.voice_allow(site, stimulus),
            _ => None,
        }
    }
    pub(super) fn dispatch_voice_submit(
        &mut self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
        targets: &[u32],
        actor: Option<&crate::script_wire::Value>,
    ) -> Result<Option<u32>, &'static str> {
        match self {
            Self::Player(h) => h.voice_submit(site, stimulus, targets, actor),
            Self::Enemy(h) => h.voice_submit(site, stimulus, targets, actor),
            _ => Ok(None),
        }
    }
    pub(super) fn dispatch_voice_duration(
        &mut self,
        site: Site,
        handle: u32,
        guid: u64,
        mode: bool,
    ) -> Option<f64> {
        match self {
            Self::Player(h) => h.voice_duration(site, handle, guid, mode),
            Self::Enemy(h) => h.voice_duration(site, handle, guid, mode),
            _ => None,
        }
    }
    pub(super) fn dispatch_voice_part(&mut self, site: Site, number: u16) -> Option<f64> {
        match self {
            Self::Player(h) => h.voice_part(site, number),
            Self::Enemy(h) => h.voice_part(site, number),
            _ => None,
        }
    }
    pub(super) fn dispatch_play_boss_intro_voice(
        &mut self,
        site: Site,
        cue: crate::script_voice::IntroCue,
    ) -> Option<u64> {
        match self {
            Self::Enemy(h) => h.play_boss_intro_voice(site, cue),
            _ => None,
        }
    }
    pub(super) fn dispatch_play_victory_voice(
        &mut self,
        site: Site,
        actor: &crate::script_wire::Value,
    ) -> Option<u64> {
        match self {
            _ => None,
            Self::Player(_) | Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_play_gate_voice(
        &mut self,
        site: Site,
        stimulus: u64,
        attacker: Option<u32>,
    ) -> Option<u64> {
        match self {
            _ => None,
            Self::Player(_) | Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_route_game_message(
        &mut self,
        site: Site,
        message: u64,
        parameters: &crate::script_wire::Variables,
    ) -> bool {
        match self {
            Self::Player(h) => h.route_game_message(site, message, parameters),
            Self::Enemy(h) => h.route_game_message(site, message, parameters),
            _ => false,
        }
    }
    pub(super) fn dispatch_queue_mode_action(&mut self, site: Site) -> bool {
        match self {
            _ => false,
            Self::Player(_) | Self::Enemy(_) => false,
        }
    }
    pub(super) fn dispatch_record_player_stat(
        &mut self,
        site: Site,
        target: u32,
        stat: u64,
        amount: f64,
    ) -> bool {
        match self {
            Self::Player(h) => h.record_player_stat(site, target, stat, amount),
            _ => false,
        }
    }
    pub(super) fn dispatch_set_ai_control_setting(
        &mut self,
        site: Site,
        scalar: f32,
        flag: bool,
    ) -> bool {
        match self {
            Self::Enemy(h) => h.set_ai_control_setting(site, scalar, flag),
            _ => false,
        }
    }
    pub(super) fn dispatch_ai_control_override(
        &mut self,
        site: Site,
        record: AiControlOverride,
        active: bool,
    ) -> Option<bool> {
        match self {
            Self::Enemy(h) => h.ai_control_override(site, record, active),
            _ => None,
            Self::Player(_) => None,
        }
    }
    pub(super) fn dispatch_ai_facing(
        &mut self,
        site: Site,
        record: AiFacing,
        active: bool,
    ) -> Option<bool> {
        match self {
            Self::Enemy(h) => h.ai_facing(site, record, active),
            _ => None,
        }
    }
    pub(super) fn dispatch_set_facing_claim(
        &mut self,
        site: Site,
        record: AiFacing,
        active: bool,
    ) -> Option<bool> {
        match self {
            Self::Player(h) => h.set_facing_claim(site, record, active),
            Self::Enemy(h) => h.set_facing_claim(site, record, active),
            _ => None,
        }
    }
    pub(super) fn dispatch_ai_weapon_override(
        &mut self,
        site: Site,
        record: AiWeaponOverride,
        active: bool,
    ) -> Option<bool> {
        match self {
            Self::Enemy(h) => h.ai_weapon_override(site, record, active),
            _ => None,
            Self::Player(_) => None,
        }
    }
    pub(super) fn dispatch_create_entity(
        &mut self,
        site: Site,
        request: &EntityCreation,
    ) -> Result<Option<u32>, String> {
        match self {
            _ => Ok(None),
            Self::Player(_) | Self::Enemy(_) => {
                Err("entity creation service is unavailable".into())
            }
        }
    }
    pub(super) fn dispatch_play_script(
        &mut self,
        site: Site,
        target: u32,
        request: PlayScript,
    ) -> bool {
        match self {
            Self::Player(h) => h.play_script(site, target, request),
            Self::Enemy(h) => h.play_script(site, target, request),
        }
    }
    pub(super) fn dispatch_creation_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        match self {
            _ => None,
            Self::Player(_) | Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_ruleset(&mut self, id: u32) -> Option<crate::script_wire::Value> {
        match self {
            Self::Player(h) => h.ruleset(id),
            Self::Enemy(h) => h.ruleset(id),
            _ => None,
        }
    }
    pub(super) fn dispatch_entity_variable(
        &mut self,
        entity: u32,
        id: u32,
    ) -> Option<crate::script_wire::Value> {
        match self {
            Self::Player(h) => h.entity_variable(entity, id),
            Self::Enemy(h) => h.entity_variable(entity, id),
        }
    }
    pub(super) fn dispatch_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::Player(h) => h.position(entity),
            Self::Enemy(h) => h.position(entity),
        }
    }
    pub(super) fn dispatch_authored_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::Player(h) => h.authored_position(entity),
            Self::Enemy(h) => h.authored_position(entity),
            _ => None,
        }
    }
    pub(super) fn dispatch_body_bone_point(
        &mut self,
        entity: u32,
        bone: u64,
        local: [f64; 3],
    ) -> Option<[f64; 3]> {
        match self {
            Self::Player(h) => h.body_bone_point(entity, bone, local),
            Self::Enemy(h) => h.body_bone_point(entity, bone, local),
            _ => None,
        }
    }
    pub(super) fn dispatch_native(
        &mut self,
        site: Site,
        config: &Json,
    ) -> Option<crate::script_wire::Value> {
        match self {
            Self::Player(h) => h.native(site, config),
            Self::Enemy(h) => h.native(site, config),
        }
    }
    pub(super) fn dispatch_body_scale(
        &mut self,
        site: Site,
        target: u32,
        override_value: &crate::script_wire::Value,
    ) -> Option<f64> {
        match self {
            Self::Player(h) => h.body_scale(site, target, override_value),
            Self::Enemy(h) => h.body_scale(site, target, override_value),
            _ => None,
        }
    }
    pub(super) fn dispatch_add_health_pool(
        &mut self,
        site: Site,
        kind: crate::vitals::PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        match self {
            Self::Player(h) => h.add_health_pool(site, kind, maximum, current),
            Self::Enemy(h) => h.add_health_pool(site, kind, maximum, current),
            _ => None,
        }
    }
    pub(super) fn dispatch_add_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
        stacked: bool,
    ) -> Option<u32> {
        match self {
            Self::Player(h) => h.add_temporary_shield(site, identifier, amount, stacked),
            Self::Enemy(h) => h.add_temporary_shield(site, identifier, amount, stacked),
            _ => None,
        }
    }
    pub(super) fn dispatch_drain_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
    ) -> Option<f64> {
        match self {
            Self::Player(h) => h.drain_temporary_shield(site, identifier, amount),
            Self::Enemy(h) => h.drain_temporary_shield(site, identifier, amount),
            _ => None,
        }
    }
    pub(super) fn dispatch_remove_health_pool(&mut self, site: Site, pool: u32) -> Option<f64> {
        match self {
            Self::Player(h) => h.remove_health_pool(site, pool),
            Self::Enemy(h) => h.remove_health_pool(site, pool),
            _ => None,
        }
    }
    pub(super) fn dispatch_add_wave_health(
        &mut self,
        site: Site,
        amount: f64,
    ) -> Option<Option<u32>> {
        match self {
            Self::Enemy(h) => h.add_wave_health(site, amount),
            _ => None,
        }
    }
    pub(super) fn dispatch_assign_team(&mut self, site: Site, entity: u32, team: i8) -> bool {
        match self {
            Self::Player(h) => h.assign_team(site, entity, team),
            _ => false,
            Self::Enemy(_) => false,
        }
    }
    pub(super) fn dispatch_set_target_tag_effect(
        &mut self,
        site: Site,
        effect: TargetTagEffect,
        active: bool,
    ) -> bool {
        match self {
            Self::Player(h) => h.set_target_tag_effect(site, effect, active),
            Self::Enemy(h) => h.set_target_tag_effect(site, effect, active),
            _ => false,
        }
    }
    pub(super) fn dispatch_body_on_fire(
        &mut self,
        site: Site,
        entity: u32,
    ) -> Option<crate::script_expr::OnFire> {
        match self {
            Self::Player(h) => h.body_on_fire(site, entity),
            Self::Enemy(h) => h.body_on_fire(site, entity),
            _ => None,
        }
    }
    pub(super) fn dispatch_related_entity(
        &mut self,
        site: Site,
        relation: crate::script_expr::EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        match self {
            Self::Player(h) => h.related_entity(site, relation, entity),
            Self::Enemy(h) => h.related_entity(site, relation, entity),
        }
    }
    pub(super) fn dispatch_linked_entity(
        &mut self,
        site: Site,
        entity: u32,
        slot: u32,
    ) -> Option<u32> {
        match self {
            Self::Enemy(h) => h.linked_entity(site, entity, slot),
            _ => None,
        }
    }
    pub(super) fn dispatch_set_display_name(
        &mut self,
        site: Site,
        entity: u32,
        name: u64,
        active: bool,
    ) -> bool {
        match self {
            Self::Enemy(h) => h.set_display_name(site, entity, name, active),
            _ => false,
            Self::Player(_) => false,
        }
    }
    pub(super) fn dispatch_selects_ai_behavior(&mut self, site: Site) -> Option<bool> {
        match self {
            Self::Enemy(h) => h.selects_ai_behavior(site),
            _ => None,
            Self::Player(_) => None,
        }
    }
    pub(super) fn dispatch_queue_room_message(
        &mut self,
        site: Site,
        target: u32,
        message: RoomMessage,
    ) -> bool {
        match self {
            Self::Player(h) => h.queue_room_message(site, target, message),
            Self::Enemy(h) => h.queue_room_message(site, target, message),
            _ => false,
        }
    }
    pub(super) fn dispatch_queue_room_cue(
        &mut self,
        site: Site,
        targets: &[u32],
        cue: RoomCue,
    ) -> bool {
        match self {
            Self::Player(h) => h.queue_room_cue(site, targets, cue),
            Self::Enemy(h) => h.queue_room_cue(site, targets, cue),
            _ => false,
        }
    }
    pub(super) fn dispatch_queue_equipped_voice(
        &mut self,
        site: Site,
        slot: usize,
        choose: &mut dyn FnMut(usize) -> usize,
    ) -> bool {
        match self {
            Self::Player(h) => h.queue_equipped_voice(site, slot, choose),
            _ => false,
        }
    }
    pub(super) fn dispatch_animation_duration(
        &mut self,
        site: Site,
        blend_tree: u64,
        alias: u64,
        category: u64,
    ) -> Option<f64> {
        match self {
            Self::Player(h) => h.animation_duration(site, blend_tree, alias, category),
            _ => None,
            Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_queue_actor_voice(
        &mut self,
        site: Site,
        criterion: u64,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        match self {
            Self::Player(h) => h.queue_actor_voice(site, criterion, choose),
            _ => {
                
            }
        }
    }
    pub(super) fn dispatch_queue_actor_voice_with_audience(
        &mut self,
        site: Site,
        criterion: u64,
        speaker: u32,
        subject: Option<u32>,
        audience: Option<&[u32]>,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        match self {
            Self::Player(h) => h.queue_actor_voice_with_audience(
                site, criterion, speaker, subject, audience, choose,
            ),
            _ => {
                
            }
        }
    }
    pub(super) fn dispatch_send_message(
        &mut self,
        source: Site,
        target: u32,
        message: u64,
        parameters: &crate::script_wire::Variables,
    ) -> bool {
        match self {
            Self::Player(h) => h.send_message(source, target, message, parameters),
            Self::Enemy(h) => h.send_message(source, target, message, parameters),
            _ => false,
        }
    }
    pub(super) fn dispatch_shockwave_targets(
        &mut self,
        site: Site,
        reach: f64,
    ) -> Option<Vec<u32>> {
        match self {
            Self::Player(h) => h.shockwave_targets(site, reach),
            _ => None,
        }
    }
    pub(super) fn dispatch_select_landing(&mut self, site: Site) -> LandingSelection {
        match self {
            Self::Player(h) => h.select_landing(site),
            _ => LandingSelection::Unhandled,
        }
    }
    pub(super) fn dispatch_write_foreign_entity_variable(
        &mut self,
        site: Site,
        target: u32,
        variable: u32,
        value: crate::script_wire::Value,
    ) -> bool {
        match self {
            Self::Player(h) => h.write_foreign_entity_variable(site, target, variable, value),
            Self::Enemy(h) => h.write_foreign_entity_variable(site, target, variable, value),
            _ => false,
        }
    }
}
