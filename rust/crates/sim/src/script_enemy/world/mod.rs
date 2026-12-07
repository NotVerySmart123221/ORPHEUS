use std::collections::BTreeMap;

use super::{weapons::body_has_target_tag, *};
use crate::{
    game_hitscan::direction_for_angles, script_expr::RoomEntityFacts, script_init::MovementSample,
};

const MAX_LOCAL_HEALTH_CHANGES: usize = 64;

impl EnemyWorld<'_> {
    fn record_local_health_change(
        &mut self,
        source: u32,
        delta: f64,
        killed: bool,
        named_pool_losses: Option<Vec<NamedPoolLoss>>,
    ) {
        let changes = &mut self.control_records.local_health_changes;
        if delta != 0.0
            && self.graphs.uses_host_health_events()
            && changes.len() < MAX_LOCAL_HEALTH_CHANGES
        {
            changes.push(LocalHealthChange {
                source,
                delta,
                killed,
                named_pool_losses,
            });
        }
    }

    fn live_staff_source(&self, source: u32) -> bool {
        self.control_records
            .witch_staff_sources
            .contains_key(&source)
            && self.binding.roster.as_ref().is_some_and(|roster| {
                roster.iter().any(|target| {
                    target.entity == source && target.alive && target.team == self.binding.team
                })
            })
    }
}

#[allow(clippy::too_many_arguments, clippy::needless_pass_by_ref_mut)]
impl EnemyWorld<'_> {
    pub(crate) fn local_command_present(&self, site: Site) -> Option<bool> {
        (site.entity == self.binding.body && is_junkenstein_mode(self.binding.mode))
            .then_some(false)
    }

    pub(crate) fn has_dynamic_map_rigid_bodies(&self, site: Site) -> Option<bool> {
        (site.entity == self.binding.body && crate::script_expr::valid_entity(site.entity))
            .then_some(false)
    }

    pub(crate) fn cap_horizontal_velocity(&mut self, site: Site, frame: u32, cap: f64) -> bool {
        if site.entity != self.binding.body
            || !is_junkenstein_mode(self.binding.mode)
            || self.vitals.death().is_some()
            || self.control_records.velocity_changes.len() >= MAX_INIT_WORK
        {
            return false;
        }
        let change = crate::mover::VelocityChange::HorizontalCap(cap);
        if !change.valid() {
            return false;
        }
        self.control_records
            .velocity_changes
            .push((frame.saturating_add(1), change));
        true
    }

    pub(crate) fn admits_velocity_ops(&self, site: Site) -> bool {
        site.entity == self.binding.body
            && is_junkenstein_mode(self.binding.mode)
            && self.vitals.death().is_none()
    }

    pub(crate) fn apply_velocity_ops(
        &mut self,
        site: Site,
        frame: u32,
        ops: &[crate::script_init::VelocityOp],
    ) -> bool {
        self.world_apply_velocity_ops(site, frame, ops)
    }

    pub(crate) fn queue_scripted_motion(
        &mut self,
        site: Site,
        frame: u32,
        motion: script_init::ScriptedMotion,
    ) -> Option<bool> {
        if site.entity != self.binding.body || !crate::script_expr::valid_entity(site.entity) {
            return None;
        }
        if self.vitals.death().is_some() || self.control_records.scripted_motion.is_some() {
            return Some(false);
        }
        self.control_records.scripted_motion = Some((frame, motion));
        Some(true)
    }

    pub(crate) fn summoner_beam_contact(&self, site: Site) -> Option<BeamContact> {
        if site.entity != self.binding.body {
            return None;
        }
        let wide = self
            .graphs
            .graph(site.graph)
            .and_then(|g| site.node.and_then(|pos| g.node(pos)))
            .and_then(|n| n.field("m_57DAE1B5"))
            .is_some_and(|v| !v.is_null());
        Some(self.control_records.summoner_rays[usize::from(wide)])
    }

    pub(crate) fn summoner_beam_damage(&mut self, site: Site, target: u32, amount: f64) -> bool {
        if site.entity != self.binding.body {
            return false;
        }
        let [thin, wide] = self.control_records.summoner_rays;
        if thin.entity.or(wide.entity) == Some(target) && !self.control_records.room_boss_pause {
            self.control_records.scripted_damage.push(EnemyDamage {
                impact: None,
                source: site.entity,
                target,
                amount,
            });
        }
        true
    }
    pub(crate) fn ruleset(&mut self, id: u32) -> Option<Value> {
        crate::body_ruleset::get(
            self.graphs,
            self.binding.mode,
            self.binding.hero,
            crate::body_ruleset::ActorKind::Npc,
            id,
        )
    }

    pub(crate) fn objective_route_active(&self, site: Site) -> Option<bool> {
        if site.entity == self.binding.controller {
            self.control_records.objective_route_active
        } else {
            None
        }
    }

    pub(crate) fn request_corpse_retirement(
        &mut self,
        site: Site,
        entity: u32,
        phase_exit: bool,
    ) -> bool {
        if site.entity != self.binding.body
            || ![self.binding.body, self.binding.controller].contains(&entity)
            || (!phase_exit && self.vitals.death().is_none())
        {
            return false;
        }
        *self.retirement_requested = true;
        true
    }
    pub(crate) fn body_angle(
        &self,
        entity: u32,
        axis: crate::script_expr::BodyAngle,
    ) -> crate::script_expr::AngleQuery {
        use crate::script_expr::{AngleQuery, BodyAngle};
        if entity == 0 {
            return AngleQuery::Unbound;
        }
        if entity != self.binding.body {
            return AngleQuery::Unavailable;
        }
        AngleQuery::from_packed(match axis {
            BodyAngle::Yaw => self.binding.pose.yaw,
            BodyAngle::Pitch => self.binding.pose.pitch,
        })
    }

    pub(crate) fn entity_velocity(&self, entity: u32) -> crate::script_expr::VelocityQuery {
        use crate::script_expr::VelocityQuery;
        if !is_junkenstein_mode(self.binding.mode) {
            return VelocityQuery::Unavailable;
        }
        if entity == 0 {
            return VelocityQuery::Unbound;
        }
        if entity == self.binding.body {
            return VelocityQuery::Present(self.binding.pose.velocity);
        }
        self.binding
            .roster
            .as_ref()
            .and_then(|roster| roster.iter().find(|target| target.entity == entity))
            .and_then(|target| target.velocity)
            .map_or(VelocityQuery::Unavailable, VelocityQuery::Present)
    }

    pub(crate) fn entity_exists(&self, entity: u32) -> Option<bool> {
        if self.binding.retired_entities.contains(&entity) {
            return Some(false);
        }
        (entity == self.binding.controller
            || entity == GAME_MODE_ENTITY
            || self.known_position(entity).is_some())
        .then_some(true)
    }

    pub(crate) fn known_position(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.binding.body {
            Some(self.binding.pose.position)
        } else if let Some(gate) = self.binding.gate.filter(|gate| gate.entity == entity) {
            Some(gate.position)
        } else if let Some(target) = self
            .binding
            .roster
            .as_ref()
            .and_then(|roster| roster.iter().find(|target| target.entity == entity))
        {
            Some(target.pose.feet)
        } else {
            self.binding.spawn_anchors.as_ref()?.position(entity)
        }
    }
    pub(crate) fn emit_contact_effect(
        &mut self,
        site: Site,
        source: u32,
        _resource: u64,
        targets: &[u32],
    ) -> bool {
        site.entity == self.binding.body
            && source == self.binding.body
            && targets
                .iter()
                .all(|target| self.known_position(*target).is_some())
    }
    pub(crate) fn entity_team(&self, _site: Site, entity: u32) -> Option<i8> {
        if self.binding.retired_entities.contains(&entity) {
            Some(-1)
        } else if entity == self.binding.body {
            i8::try_from(self.binding.team).ok()
        } else {
            self.binding
                .roster
                .as_ref()?
                .iter()
                .find(|target| target.entity == entity)
                .and_then(|target| i8::try_from(target.team).ok())
        }
    }
    pub(crate) fn team_members(&self, team: u8) -> Option<u32> {
        is_junkenstein_mode(self.binding.mode).then(|| {
            if team == 0 {
                self.control_records.defenders.len() as u32
            } else {
                0
            }
        })
    }
    pub(crate) fn self_damage(&mut self, site: Site, amount: f64) -> bool {
        if site.entity != self.binding.body {
            return false;
        }
        let result = self.vitals.damage(
            amount,
            crate::vitals::Death {
                time: self.binding.now_secs,
                frame: self.binding.frame,
                killer: self.binding.body,
            },
        );
        self.record_local_health_change(
            self.binding.body,
            -result.dealt,
            result.killed,
            Some(result.named_pool_losses),
        );
        true
    }
    pub(crate) fn recharge_shields(&mut self, site: Site, amount: f64) -> bool {
        if !self.supports_static_model_protection(site) || !amount.is_finite() || amount < 0.0 {
            return false;
        }
        self.vitals.recharge_shields(amount);
        true
    }
    pub(crate) fn explosion_damage(&mut self, site: Site, target: u32, amount: f64) -> bool {
        if site.entity != self.binding.body
            || !self.binding.roster.as_ref().is_some_and(|roster| {
                roster
                    .iter()
                    .any(|candidate| candidate.entity == target && candidate.alive)
            })
        {
            return false;
        }
        self.control_records.scripted_damage.push(EnemyDamage {
            impact: None,
            source: site.entity,
            target,
            amount,
        });
        true
    }
    pub(crate) fn tracked_targets(
        &mut self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        self.world_tracked_targets(site, origin, offset, radius, filter)
    }

    pub(crate) fn witch_staff_targets(&self, site: Site, radius: f64) -> Option<Vec<u32>> {
        if site.entity != self.binding.body {
            return None;
        }
        Some(
            self.control_records
                .witch_ally
                .filter(|_| {
                    self.control_records
                        .witch_target_distance
                        .is_some_and(|distance| distance <= radius)
                })
                .into_iter()
                .collect(),
        )
    }
    pub(crate) fn set_witch_staff_effect(
        &mut self,
        site: Site,
        effect: Option<(u32, f64)>,
    ) -> bool {
        if site.entity != self.binding.body {
            return false;
        }
        self.control_records.witch_staff_effect = effect;
        true
    }

    pub(crate) fn heal_from_witch_staff(&mut self, site: Site, source: u32, amount: f64) -> bool {
        if site.entity != self.binding.body
            || site.entity == source
            || !is_junkenstein_mode(self.binding.mode)
        {
            return false;
        }
        if !self.control_records.room_boss_pause && self.live_staff_source(source) {
            let healed = self.vitals.heal(amount);
            self.record_local_health_change(source, healed, false, None);
        }
        true
    }
    pub(crate) fn combat_targets(&self, site: Site, config: &Json) -> Option<Vec<u32>> {
        self.world_combat_targets(site, config)
    }

    pub(crate) fn static_target(&self, tag: u64) -> Option<u32> {
        if tag == crate::scene_assets::JunkensteinGate::TAG {
            return self.binding.gate.map(|gate| gate.entity);
        }
        let &[entity] = self.binding.spawn_anchors.as_ref()?.targets(tag)? else {
            return None;
        };
        Some(entity)
    }
    pub(crate) fn for_code_transport(&self, _site: Site) -> Option<bool> {
        Some(false)
    }

    pub(crate) fn route_game_message(
        &mut self,
        site: Site,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        self.world_route_game_message(site, message, parameters)
    }

    pub(crate) fn send_message(
        &mut self,
        site: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        self.world_send_message(site, target, message, parameters)
    }

    pub(crate) fn play_script(&mut self, caller: Site, target: u32, request: PlayScript) -> bool {
        if (caller.entity, target) != (self.binding.controller, self.binding.body)
            || !is_junkenstein_mode(self.binding.mode)
            || self.messages.len() >= MAX_INIT_WORK
        {
            return false;
        }
        self.messages.push_back(PairDelivery {
            target,
            input: PairInput::PlayScript { caller, request },
        });
        true
    }
    pub(crate) fn ai_behavior_request(
        &mut self,
        site: Site,
        record: script_init::AiBehaviorRequest,
        active: bool,
    ) -> Option<bool> {
        self.world_ai_behavior_request(site, record, active)
    }

    pub(crate) fn entity_hero(&self, site: Site, target: u32) -> Option<u64> {
        (target == self.binding.body
            && [self.binding.body, self.binding.controller].contains(&site.entity))
        .then_some(self.binding.hero)
    }
    pub(crate) fn entity_definition(&self, site: Site, target: u32) -> Option<u64> {
        if ![self.binding.body, self.binding.controller].contains(&site.entity) {
            return None;
        }
        if target == self.binding.body {
            Some(self.binding.pair.body)
        } else if target == self.binding.controller {
            Some(self.binding.pair.controller)
        } else {
            None
        }
    }
    pub(crate) fn entity_health(
        &self,
        site: Site,
        target: u32,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        self.world_entity_health(site, target, kind, maximum)
    }

    pub(crate) fn body_display_name(&self, _site: Site, entity: u32) -> Option<String> {
        Some(
            self.control_records
                .witch_staff_sources
                .get(&entity)?
                .name
                .clone(),
        )
    }
    pub(crate) fn outline_context_available(&self, _site: Site) -> Option<bool> {
        Some(false)
    }
    pub(crate) fn supports_static_model_protection(&self, site: Site) -> bool {
        site.entity == self.binding.body
            && is_junkenstein_mode(self.binding.mode)
            && self
                .graphs
                .enemy_body(self.binding.pair.body)
                .is_some_and(|body| body.manager.is_some())
    }

    pub(crate) fn set_encounter_model_enabled(&mut self, site: Site, enabled: bool) -> bool {
        const MASK: u64 = (1 << 45) | (1 << 15);
        if !self.supports_static_model_protection(site) {
            return false;
        }
        if enabled {
            self.control_records.model_flags &= !MASK;
        } else {
            self.control_records.model_flags |= MASK;
        }
        true
    }
    pub(crate) fn set_captured_aim_lock(&mut self, site: Site, degrees: Option<[f64; 2]>) -> bool {
        if site.entity != self.binding.body || !is_junkenstein_mode(self.binding.mode) {
            return false;
        }
        // These room-owned scene bodies have an unparented authoritative mover.
        // Foreign links and player owner-full cache replication are not supplied here.
        if let Some(degrees) = degrees {
            let Some(aim) = crate::linked_aim::unparented_lock(degrees) else {
                return false;
            };
            self.control_records.cinematic_aim.insert(site, aim);
        } else {
            self.control_records.cinematic_aim.shift_remove(&site);
        }
        true
    }

    pub(crate) fn set_cinematic_aim_lock(&mut self, site: Site, active: bool) -> bool {
        if !self.supports_static_model_protection(site) {
            return false;
        }
        if active {
            let pose = self.binding.pose;
            self.control_records
                .cinematic_aim
                .insert(site, [pose.yaw, pose.pitch]);
        } else {
            self.control_records.cinematic_aim.shift_remove(&site);
        }
        true
    }
    pub(crate) fn set_same_team_contact_suppressed(
        &mut self,
        site: Site,
        suppressed: bool,
    ) -> bool {
        if !self.supports_static_model_protection(site) {
            return false;
        }
        if suppressed {
            self.control_records
                .same_team_contact_suppressions
                .insert(site);
        } else {
            self.control_records
                .same_team_contact_suppressions
                .remove(&site);
        }
        true
    }
    pub(crate) fn set_outgoing_damage_filter(
        &mut self,
        site: Site,
        adjustment: Option<f64>,
    ) -> bool {
        self.world_set_outgoing_damage_filter(site, adjustment)
    }

    pub(crate) fn voice_context(&mut self, site: Site) -> Option<bool> {
        self.supports_static_model_protection(site).then_some(true)
    }
    pub(crate) fn voice_manager(&mut self, site: Site) -> Option<bool> {
        self.voice_context(site)
    }
    pub(crate) fn voice_clock(&mut self, site: Site, now_ms: u64) -> Option<f64> {
        self.voice_context(site).map(|_| now_ms as f64 / 1000.0)
    }
    pub(crate) fn voice_stimulus(
        &mut self,
        site: Site,
        guid: u64,
    ) -> Option<Option<crate::script_voice::Stimulus>> {
        self.voice_context(site)?;
        let kind =
            crate::pve_encounter::voice::boss_speech(self.binding.hero, self.binding.skin, guid)?;
        Some(Some(crate::script_voice::Stimulus {
            guid,
            playable: true,
            mode: kind.mode(),
        }))
    }
    pub(crate) fn voice_allow(
        &mut self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
    ) -> Option<bool> {
        self.voice_context(site)?;
        let kind = crate::pve_encounter::voice::boss_speech(
            self.binding.hero,
            self.binding.skin,
            stimulus.guid,
        )?;
        crate::pve_encounter::voice::speech_allowed(
            kind,
            self.binding.mode_voice_set,
            crate::pve_encounter::voice::body_voice_set(self.binding.hero, self.binding.skin),
        )
    }
    pub(crate) fn voice_actor_required(
        &self,
        _site: Site,
        stimulus: crate::script_voice::Stimulus,
    ) -> bool {
        matches!(
            crate::pve_encounter::voice::boss_speech(
                self.binding.hero,
                self.binding.skin,
                stimulus.guid
            ),
            Some(crate::pve_encounter::voice::BossSpeech::Defeat(_))
        )
    }
    pub(crate) fn voice_submit(
        &mut self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
        targets: &[u32],
        actor: Option<&Value>,
    ) -> Result<Option<u32>, &'static str> {
        self.world_voice_submit(site, stimulus, targets, actor)
    }

    pub(crate) fn voice_duration(
        &mut self,
        site: Site,
        handle: u32,
        guid: u64,
        mode: bool,
    ) -> Option<f64> {
        self.voice_context(site)?;
        crate::pve_encounter::voice::boss_duration(handle, guid, mode)
    }
    pub(crate) fn voice_part(&mut self, site: Site, _number: u16) -> Option<f64> {
        self.voice_context(site).map(|_| 0.0)
    }

    pub(crate) fn boss_intro_cue(&self, node: &crate::script_graph::Node) -> Option<IntroCue> {
        crate::pve_encounter::voice::intro_cue(node)
    }

    pub(crate) fn play_boss_intro_voice(&mut self, site: Site, cue: IntroCue) -> Option<u64> {
        self.world_play_boss_intro_voice(site, cue)
    }

    pub(crate) fn set_ai_control_setting(&mut self, site: Site, scalar: f32, flag: bool) -> bool {
        if site.entity != self.binding.body || !is_junkenstein_mode(self.binding.mode) {
            return false;
        }
        self.control_records.ai_control_setting = Some((scalar, flag));
        true
    }

    pub(crate) fn player_stats_service_available(&self, site: Site) -> Option<bool> {
        // The bound NPC body has no StateScript player stats service.
        (site.entity == self.binding.body && crate::script_expr::valid_entity(site.entity))
            .then_some(false)
    }

    pub(crate) fn local_combat_context_available(&self, _site: Site) -> Option<bool> {
        Some(false)
    }
    pub(crate) fn ai_control_override(
        &mut self,
        site: Site,
        record: script_init::AiControlOverride,
        active: bool,
    ) -> Option<bool> {
        self.world_ai_control_override(site, record, active)
    }

    pub(crate) fn set_facing_claim(
        &mut self,
        site: Site,
        record: script_init::AiFacing,
        active: bool,
    ) -> Option<bool> {
        self.world_set_facing_claim(site, record, active)
    }

    pub(crate) fn ai_facing(
        &mut self,
        site: Site,
        record: script_init::AiFacing,
        active: bool,
    ) -> Option<bool> {
        self.world_ai_facing(site, record, active)
    }

    pub(crate) fn ai_weapon_override(
        &mut self,
        site: Site,
        record: AiWeaponOverride,
        active: bool,
    ) -> Option<bool> {
        self.world_ai_weapon_override(site, record, active)
    }

    pub(crate) fn entity_variable(&mut self, entity: u32, id: u32) -> Option<Value> {
        self.world_entity_variable(entity, id)
    }

    pub(crate) fn queue_health_change(&mut self, site: Site, target: u32, delta: f64) -> bool {
        if site.entity != self.binding.body {
            return false;
        }
        self.binding.spatial_frame.as_deref().is_some_and(|frame| {
            self.control_records
                .script_requests
                .queue_health(frame, target, delta)
        })
    }

    pub(crate) fn queue_health_changes(&mut self, site: Site, changes: &[(u32, f64)]) -> bool {
        if site.entity != self.binding.body {
            return false;
        }
        self.binding.spatial_frame.as_deref().is_some_and(|frame| {
            self.control_records
                .script_requests
                .queue_health_changes(frame, changes)
        })
    }

    pub(crate) fn room_body_generation(&self, wire: u32) -> Option<u64> {
        self.binding.spatial_frame.as_deref()?.body_generation(wire)
    }

    pub(crate) fn queue_room_message(
        &mut self,
        site: Site,
        target: u32,
        message: RoomMessage,
    ) -> bool {
        if site.entity != self.binding.body {
            return false;
        }
        self.binding.spatial_frame.as_deref().is_some_and(|frame| {
            self.control_records
                .script_requests
                .queue_message(frame, target, message)
        })
    }

    pub(crate) fn write_foreign_entity_variable(
        &mut self,
        site: Site,
        target: u32,
        variable: u32,
        value: Value,
    ) -> bool {
        if site.entity != self.binding.body || target == self.binding.body {
            return false;
        }
        self.binding.spatial_frame.as_deref().is_some_and(|frame| {
            self.control_records
                .script_requests
                .queue_entity_variable_write(frame, target, variable, value)
        })
    }

    pub(crate) fn queue_room_cue(
        &mut self,
        site: Site,
        targets: &[u32],
        cue: crate::script_init::RoomCue,
    ) -> bool {
        site.entity == self.binding.body
            && self.binding.spatial_frame.as_deref().is_some_and(|frame| {
                self.control_records
                    .script_requests
                    .queue_cue(frame, site.entity, targets, cue)
            })
    }

    pub(crate) fn spatial_candidates(&self) -> Option<&[crate::script_expr::SpatialCandidate]> {
        Some(self.binding.spatial_frame.as_deref()?.candidates())
    }

    pub(crate) fn room_entities(&self) -> Option<&BTreeMap<u32, RoomEntityFacts>> {
        self.binding.spatial_frame.as_deref()?.entity_facts()
    }

    pub(crate) fn room_actor_identity(&self, entity: u32) -> Option<u64> {
        self.binding
            .spatial_frame
            .as_deref()?
            .actor_identity(entity)
    }

    pub(crate) fn spatial_line_clear(&self, origin: [f64; 3], target: [f64; 3]) -> Option<bool> {
        self.binding
            .spatial_frame
            .as_deref()?
            .line_clear(origin, target)
    }

    pub(crate) fn spatial_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        self.binding.spatial_frame.as_deref()?.ray_cast(
            site,
            vm_frame,
            origin,
            direction,
            max_distance,
        )
    }

    pub(crate) fn spatial_actor_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        targets: &[u32],
    ) -> Option<Option<crate::script_expr::SpatialActorRayHit>> {
        self.binding.spatial_frame.as_deref()?.actor_ray_cast(
            site,
            vm_frame,
            origin,
            direction,
            max_distance,
            targets,
        )
    }

    pub(crate) fn position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.known_position(entity)
    }
    pub(crate) fn forward(&self, entity: u32) -> Option<[f64; 3]> {
        self.binding.spawn_anchors.as_ref()?.forward(entity)
    }
    pub(crate) fn authored_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.world_authored_position(entity)
    }

    pub(crate) fn authored_forward(&self, entity: u32) -> Option<[f64; 3]> {
        self.world_authored_forward(entity)
    }

    pub(crate) fn body_bone_point(
        &mut self,
        entity: u32,
        bone: u64,
        local: [f64; 3],
    ) -> Option<[f64; 3]> {
        self.world_body_bone_point(entity, bone, local)
    }

    pub(crate) fn body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        self.binding
            .spatial_frame
            .as_deref()
            .and_then(|frame| frame.actor_eye_position(entity))
            .or_else(|| {
                (entity == self.binding.body).then(|| {
                    let [x, y, z] = self.binding.pose.position;
                    [x, y + 1.5, z]
                })
            })
    }

    pub(crate) fn targets_with_tag(&self, site: Site, tag: u64, excluded: u64) -> Option<Vec<u32>> {
        self.world_targets_with_tag(site, tag, excluded)
    }

    pub(crate) fn tagged_placements(&self, site: Site, tag: u64) -> Option<&[u32]> {
        if site.entity != self.binding.controller {
            return None;
        }
        self.binding.spawn_anchors.as_ref()?.targets(tag)
    }
    pub(crate) fn movement_sample(&self, site: Site) -> Option<MovementSample> {
        if site.entity != self.binding.body {
            return None;
        }
        let pose = &self.binding.pose;
        Some(MovementSample {
            flags: sample_movement_flags(pose)?,
            air_ticks: pose.air_ticks,
            pose_frame: pose.frame,
        })
    }
    pub(crate) fn total_health(&self, site: Site, entity: u32) -> crate::script_expr::HealthQuery {
        self.world_total_health(site, entity)
    }

    pub(crate) fn body_health(
        &self,
        site: Site,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        (site.entity == self.binding.body).then(|| match kind {
            None if maximum => self.vitals.maximum(),
            None => self.vitals.total(),
            Some(_) => self.vitals.amount(kind, maximum),
        })
    }
    pub(crate) fn add_health_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        (site.entity == self.binding.body)
            .then(|| self.vitals.add_pool(kind, maximum, current))
            .flatten()
    }
    pub(crate) fn add_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
        stacked: bool,
    ) -> Option<u32> {
        if site.entity != self.binding.body {
            return None;
        }
        self.vitals
            .add_temporary_shield(identifier, amount, stacked)
    }

    pub(crate) fn temporary_shield_current(&self, site: Site, identifier: u64) -> Option<f64> {
        (site.entity == self.binding.body).then(|| self.vitals.temporary_shield_current(identifier))
    }

    pub(crate) fn drain_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
    ) -> Option<f64> {
        (site.entity == self.binding.body)
            .then(|| self.vitals.drain_temporary_shield(identifier, amount))
    }

    pub(crate) fn health_pool_current(&self, site: Site, pool: u32) -> Option<f64> {
        (site.entity == self.binding.body)
            .then(|| self.vitals.pool_current(pool))
            .flatten()
    }
    pub(crate) fn remove_health_pool(&mut self, site: Site, pool: u32) -> Option<f64> {
        (site.entity == self.binding.body)
            .then(|| self.vitals.remove_pool(pool))
            .flatten()
    }
    pub(crate) fn add_wave_health(&mut self, site: Site, amount: f64) -> Option<Option<u32>> {
        if site.entity != self.binding.body {
            return None;
        }
        if self.vitals.death().is_some() {
            return Some(None);
        }
        self.vitals.add_wave_health(amount).map(Some)
    }
    pub(crate) fn body_scale(
        &mut self,
        site: Site,
        target: u32,
        overridden: &Value,
    ) -> Option<f64> {
        self.world_body_scale(site, target, overridden)
    }

    pub(crate) fn has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        self.world_has_target_tag(site, entity, tag)
    }

    pub(crate) fn set_target_tag_effect(
        &mut self,
        site: Site,
        effect: TargetTagEffect,
        active: bool,
    ) -> bool {
        site.entity == self.binding.body
            && effect.entity == self.binding.body
            && self.target_tag_effects.apply(effect, active)
    }
    pub(crate) fn body_on_fire(&mut self, site: Site, entity: u32) -> Option<OnFire> {
        // The scene controller is linked, but has no GMP player stats.
        ((site.entity == self.binding.body || site.entity == self.binding.controller)
            && entity == self.binding.body)
            .then_some(OnFire::NoStats)
    }

    pub(crate) fn entity_component92(&self, site: Site, entity: u32) -> Option<bool> {
        self.world_entity_component92(site, entity)
    }

    pub(crate) fn related_entity(
        &mut self,
        site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        self.world_related_entity(site, relation, entity)
    }

    pub(crate) fn linked_entity(&mut self, _site: Site, entity: u32, slot: u32) -> Option<u32> {
        if entity != self.binding.controller {
            return None;
        }
        match slot {
            0 => Some(
                self.control_records.summoner_targets[0]
                    .or_else(|| {
                        self.control_records
                            .weapon_target
                            .map(|target| target.entity)
                    })
                    .unwrap_or(0),
            ),
            1 => Some(
                self.control_records.summoner_targets[1]
                    .or(self.control_records.witch_ally)
                    .unwrap_or(0),
            ),
            _ => None,
        }
    }

    pub(crate) fn scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        self.world_scene_filter_policy(site, filter)
    }

    pub(crate) fn entity_filter_flags(&self, _site: Site, entity: u32) -> Option<u64> {
        self.world_entity_filter_flags(_site, entity)
    }

    pub(crate) fn native_uses_initial(&self, site: Site, config: &Json) -> bool {
        if site.entity == self.binding.body
            && crate::pve_encounter::navigation::is_contact_detonator(self.binding.hero)
            && is_junkenstein_mode(self.binding.mode)
            && native_shape(config, "STU_0340A42A", Some("m_entity"))
            && native_shape(&config["m_entity"], "STU_B5A0CAF0", None)
        {
            // The autonomous tire has no owning scene participant.
            return true;
        }
        site.entity == self.binding.controller
            && is_junkenstein_mode(self.binding.mode)
            && crate::script_expr::native_fields(config, &["m_resourceKey", "m_00903303"])
            && config
                .get("m_00903303")
                .is_some_and(|owner| native_shape(owner, "STU_B5A0CAF0", None))
    }

    pub(crate) fn selects_ai_behavior(&mut self, site: Site) -> Option<bool> {
        // The encounter host drives its own behavior requests. These dormant
        // candidates have no selecting service in the reference scene.
        (site.entity == self.binding.controller && is_junkenstein_mode(self.binding.mode))
            .then_some(false)
    }

    pub(crate) fn set_display_name(
        &mut self,
        site: Site,
        entity: u32,
        name: u64,
        active: bool,
    ) -> bool {
        if entity != self.binding.controller || self.entity_component92(site, entity) != Some(true)
        {
            return false;
        }
        if active {
            self.control_records.display_names.insert(site, name);
        } else {
            self.control_records.display_names.shift_remove(&site);
        }
        true
    }

    pub(crate) fn native(&mut self, site: Site, config: &Json) -> Option<Value> {
        self.world_native(site, config)
    }
}

impl EnemyWorld<'_> {
    fn queue_defender_sighting(
        &mut self,
        site: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if is_junkenstein_mode(self.binding.mode)
            && site.entity == self.binding.body
            && message == SIGHTING
            && self.control_records.defenders.contains(&target)
        {
            if self.control_records.sightings.len() >= MAX_INIT_WORK {
                return false;
            }
            let tags = SIGHTING_TAGS.map(|tag| self.has_target_tag(site, site.entity, tag));
            self.control_records.sightings.push(DefenderSighting {
                target,
                source: SightingSource {
                    entity: site.entity,
                    position: self.binding.pose.position,
                    tags,
                    filter_flags: self.entity_filter_flags(site, site.entity),
                },
                parameters: parameters.clone(),
            });
            return true;
        }
        false
    }
}

mod helpers;
