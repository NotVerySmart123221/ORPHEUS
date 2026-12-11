use std::{collections::BTreeMap, io, sync::Arc};

use super::unsupported;
use crate::{
    commands::Command,
    game_combat::{PosedShot, script_eye_position},
    game_content::is_junkenstein_mode,
    game_instance::TeamMemberCounts,
    game_parameters::{ClientWheelAction, ClientWheelUse},
    game_projectiles::ProjectileLeases,
    game_replication::{BodyStep, OwnerBodyRuntime, OwnerRoomActivity},
    mover::Mover,
    mover_modifiers::{Modifier, ModifierKey},
    pve_encounter::messages::{DefenderMessage, DefenderSighting, SIGHTING},
    script_codecs::CodecTable,
    script_init::{
        Component, HostEvent, HostHealthContext, InitFault, MoveToKey, RoomMessage, ScriptedMotion,
        Snapshot,
    },
    script_runtime::FRAME_MS,
    script_snapshot_wire::SnapshotEncoder,
    script_wire::Value,
    vitals::{Damage, Death, Vitals},
    world::Component as EntityComponent,
};

pub struct PlayerBodyRuntime {
    pub(super) component: Component,
    pub(super) ecs: bevy_ecs::world::World,
    pub(super) subject: bevy_ecs::entity::Entity,
    pub(super) codecs: Arc<CodecTable>,
    pub(super) modifiers: Option<BTreeMap<ModifierKey, Modifier>>,
    pub(super) leases: ProjectileLeases,
    pub(super) frame: u32,
    pub(super) wheel_delivery_frame: u32,
    pub(super) charge_binding: Option<super::charge::ChargeBinding>,
    pub(super) continuous_corrections: bool,
    pub(super) ult_charge_scale: f64,
}

impl PlayerBodyRuntime {
    /// Detach the live StateScript `Component` when transferring an alternate
    /// possessable entity out of player control into an unpossessed room entity.
    pub fn into_component(self) -> Component {
        self.component
    }

    pub(super) fn env(&self) -> &crate::room_script_world::components::ScriptEnvResource {
        self.ecs
            .resource::<crate::room_script_world::components::ScriptEnvResource>()
    }

    pub(super) fn env_mut(
        &mut self,
    ) -> &mut crate::room_script_world::components::ScriptEnvResource {
        self.ecs
            .resource_mut::<crate::room_script_world::components::ScriptEnvResource>()
            .into_inner()
    }

    pub(super) fn subject_comp(
        &self,
    ) -> &crate::room_script_world::components::ScriptSubjectComponent {
        self.ecs
            .get::<crate::room_script_world::components::ScriptSubjectComponent>(self.subject)
            .expect("player body subject")
    }

    pub(super) fn subject_comp_mut(
        &mut self,
    ) -> &mut crate::room_script_world::components::ScriptSubjectComponent {
        self.ecs
            .get_mut::<crate::room_script_world::components::ScriptSubjectComponent>(self.subject)
            .expect("player body subject")
            .into_inner()
    }

    pub(super) fn pose(&self) -> &crate::room_script_world::components::ScriptPoseComponent {
        self.ecs
            .get::<crate::room_script_world::components::ScriptPoseComponent>(self.subject)
            .expect("player body pose")
    }

    pub(super) fn pose_mut(
        &mut self,
    ) -> &mut crate::room_script_world::components::ScriptPoseComponent {
        self.ecs
            .get_mut::<crate::room_script_world::components::ScriptPoseComponent>(self.subject)
            .expect("player body pose")
            .into_inner()
    }

    pub(super) fn vitals_comp(
        &self,
    ) -> &crate::room_script_world::components::ScriptVitalsComponent {
        self.ecs
            .get::<crate::room_script_world::components::ScriptVitalsComponent>(self.subject)
            .expect("player body vitals")
    }

    pub(super) fn vitals_comp_mut(
        &mut self,
    ) -> &mut crate::room_script_world::components::ScriptVitalsComponent {
        self.ecs
            .get_mut::<crate::room_script_world::components::ScriptVitalsComponent>(self.subject)
            .expect("player body vitals")
            .into_inner()
    }

    pub(super) fn tags_mods(
        &self,
    ) -> &crate::room_script_world::components::ScriptTagsAndModsComponent {
        self.ecs
            .get::<crate::room_script_world::components::ScriptTagsAndModsComponent>(self.subject)
            .expect("player body tags/mods")
    }

    pub(super) fn tags_mods_mut(
        &mut self,
    ) -> &mut crate::room_script_world::components::ScriptTagsAndModsComponent {
        self.ecs
            .get_mut::<crate::room_script_world::components::ScriptTagsAndModsComponent>(
                self.subject,
            )
            .expect("player body tags/mods")
            .into_inner()
    }

    pub(super) fn motion_outbox(
        &self,
    ) -> &crate::room_script_world::components::ScriptMotionOutboxComponent {
        self.ecs
            .get::<crate::room_script_world::components::ScriptMotionOutboxComponent>(self.subject)
            .expect("player body motion outbox")
    }

    pub(super) fn motion_outbox_mut(
        &mut self,
    ) -> &mut crate::room_script_world::components::ScriptMotionOutboxComponent {
        self.ecs
            .get_mut::<crate::room_script_world::components::ScriptMotionOutboxComponent>(
                self.subject,
            )
            .expect("player body motion outbox")
            .into_inner()
    }

    pub(super) fn owner_input(
        &self,
    ) -> &crate::room_script_world::components::ScriptOwnerInputComponent {
        self.ecs
            .get::<crate::room_script_world::components::ScriptOwnerInputComponent>(self.subject)
            .expect("player body owner input")
    }

    pub(super) fn owner_input_mut(
        &mut self,
    ) -> &mut crate::room_script_world::components::ScriptOwnerInputComponent {
        self.ecs
            .get_mut::<crate::room_script_world::components::ScriptOwnerInputComponent>(
                self.subject,
            )
            .expect("player body owner input")
            .into_inner()
    }

    pub(super) fn requests_outbox_mut(
        &mut self,
    ) -> &mut crate::room_script_world::components::ScriptRequestsOutboxComponent {
        self.ecs
            .get_mut::<crate::room_script_world::components::ScriptRequestsOutboxComponent>(
                self.subject,
            )
            .expect("player body requests outbox")
            .into_inner()
    }

    pub(super) fn own_filter_flags(&self) -> u64 {
        let mut flags = self.subject_comp().body_filter;
        if is_junkenstein_mode(self.env().mode) {
            flags |= 1;
            if self.vitals_comp().vitals.death().is_some() {
                flags |= 0x10;
            }
        }
        flags
    }

    pub(super) fn record_command_view(&mut self, frame: u32) {
        const HISTORY_FRAMES: usize = 64;
        let pose = self.pose_mut();
        if let Some(eye) = pose.eye_position {
            if pose.command_views.len() == HISTORY_FRAMES {
                pose.command_views.pop_front();
            }
            let direction =
                crate::game_hitscan::direction_for_angles(pose.movement.yaw, pose.movement.pitch);
            pose.command_views
                .push_back(crate::room_script_world::components::ScriptCommandView {
                    frame,
                    eye,
                    direction,
                });
        }
    }

    #[cfg(test)]
    pub(super) fn script_world(&mut self) -> crate::room_script_world::RoomScriptWorld<'_> {
        crate::room_script_world::RoomScriptWorld::new(&mut self.ecs, self.subject)
    }

    fn sync_body_health_logged(&mut self) {
        if self.component.snapshot().is_some() {
            if let Err(error) = self.component.sync_body_health(
                &mut crate::room_script_world::RoomScriptWorld::new(&mut self.ecs, self.subject),
            ) {
                eprintln!("Owner health synchronization failed: {error}");
            }
        }
    }
}

impl OwnerBodyRuntime for PlayerBodyRuntime {
    fn into_component(self: Box<Self>) -> Option<Component> {
        Some(self.component)
    }
    fn temporary_control(&mut self) -> Option<crate::game_replication::TemporaryControl> {
        if self.vitals().is_some_and(|v| v.death().is_some()) {
            return None;
        }
        let mut candidates = Vec::new();
        for (&instance, branch) in &self.component.snapshot()?.instances {
            for (&raw, state) in branch.states.iter().filter(|(_, state)| state.active) {
                let Some(node) = self
                    .env()
                    .graphs
                    .graph(branch.graph)
                    .and_then(|graph| graph.state(usize::from(raw)))
                else {
                    continue;
                };
                if node.class == "STU_CA861E44" {
                    candidates.push((
                        crate::script_init::MoveToKey {
                            instance,
                            raw,
                            activation: state.activation,
                            start_ms: state.start_ms,
                        },
                        node.field("m_C98661CF")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null),
                    ));
                }
            }
        }
        let mut requests = Vec::new();
        for (key, config) in candidates {
            let evaluated = {
                let mut world = crate::room_script_world::RoomScriptWorld {
                    world: &mut self.ecs,
                    subject: self.subject,
                };
                self.component
                    .evaluate_state_config(key.instance, key.raw, &config, &mut world)
            };
            if let Ok(crate::script_wire::Value::Entity(target)) = evaluated {
                let is_controllable_pet = self
                    .ecs
                    .get::<crate::room_script_world::components::ScriptTagsAndModsComponent>(
                        self.subject,
                    )
                    .is_some_and(|tags| {
                        !tags.spawned_possessables.contains_key(&target)
                            && tags.pet_positions.contains_key(&target)
                    });
                if is_controllable_pet {
                    requests.push(crate::game_replication::TemporaryControl { key, target });
                }
            }
        }
        (requests.len() == 1).then(|| requests.pop()).flatten()
    }
    fn projectile_output(
        &self,
        shot: &crate::script_init::ShotEvent,
    ) -> Option<crate::script_expr::Variable> {
        let node = self.component.shot_node(shot)?;
        crate::script_expr::lvalue(node.field("m_505472EF")?)
            .ok()
            .flatten()
    }
    fn bind_projectile_output(
        &mut self,
        instance: u16,
        var: crate::script_expr::Variable,
        entity: u32,
    ) -> bool {
        let value = crate::script_wire::Value::Entity(entity);
        let mut world = crate::room_script_world::RoomScriptWorld {
            world: &mut self.ecs,
            subject: self.subject,
        };
        match var.scope {
            crate::script_expr::Scope::Instance => self
                .component
                .set_instance_variable(instance, var.id, value, &mut world),
            crate::script_expr::Scope::Entity => self
                .component
                .set_entity_variable(var.id, value, &mut world),
        }
        .is_ok()
    }
    fn set_room_activity(&mut self, activity: OwnerRoomActivity) {
        self.env_mut().room_activity = Some(activity);
    }

    fn set_encounter_active(&mut self, active: bool) -> io::Result<()> {
        if self
            .charge_binding
            .is_some_and(|binding| binding.admits_regular_room())
            && self.env().room_activity == Some(OwnerRoomActivity::Regular)
        {
            // Regular rooms report no encounter and still admit configured/common charge.
            return self.sync_charge_admission(true);
        }
        // The room normally supplies this phase before synchronizing charge.
        // Keep direct calls usable by supplying it here when necessary.
        if self.charge_binding.is_some()
            && self
                .env()
                .room_activity
                .map(OwnerRoomActivity::encounter_active)
                != Some(active)
        {
            self.env_mut().room_activity = Some(OwnerRoomActivity::Encounter { active });
        }
        self.sync_charge_admission(active)
    }

    fn receive_applied_damage(
        &mut self,
        damage: crate::game_combat::AppliedDamage,
    ) -> io::Result<()> {
        self.credit_applied_damage(damage)
    }

    fn receive_applied_heal(&mut self, source: u32, target: u32, amount: f64) -> io::Result<()> {
        self.credit_applied_heal(source, target, amount)
    }

    fn target_tags(&self) -> crate::script_init::TargetTagSnapshot {
        self.tags_mods()
            .target_tag_effects
            .snapshot(self.tags_mods().base_target_tags.as_ref())
    }

    fn target_filter_flags(&self) -> Option<u64> {
        Some(self.own_filter_flags())
    }

    fn has_deadeye(&self) -> bool {
        self.owner_input().has_deadeye
    }

    fn set_deadeye_targets(&mut self, scene: crate::script_player::DeadeyeScene) {
        self.owner_input_mut().deadeye_scene = scene;
    }

    fn take_script_requests(&mut self) -> Vec<crate::game_combat::RoomScriptRequest> {
        self.requests_outbox_mut().script_requests.take()
    }

    fn receive_respawn(&mut self) -> Result<usize, InitFault> {
        // The body reset message carries the respawn flag in native parameter C6.
        // Subscribed graphs own the mode gates, delay, stimulus and audience.
        self.component.queue_entity_message(
            0x0240_0000_0000_0013,
            [(0xc6, Value::Bool(true))].into_iter().collect(),
        )
    }

    fn receive_room_message(
        &mut self,
        sender: u32,
        message: RoomMessage,
    ) -> Result<usize, InitFault> {
        self.component.queue_room_message_from(sender, message)
    }

    fn receive_authored_entity_message(
        &mut self,
        sender: u32,
        message: RoomMessage,
    ) -> Result<usize, InitFault> {
        self.component
            .queue_authored_entity_message_from(sender, message)
    }

    fn set_entity_variable(&mut self, variable: u32, value: Value) -> Result<(), InitFault> {
        self.component.set_entity_variable(
            variable,
            value,
            &mut crate::room_script_world::RoomScriptWorld::new(&mut self.ecs, self.subject),
        )
    }

    fn set_wheel_cosmetics(&mut self, cosmetics: crate::match_scene::WheelCosmetics) {
        self.owner_input_mut().wheel_cosmetics = cosmetics;
    }

    fn wheel_actions_available(&self) -> bool {
        self.env().graphs.has_asset_category_data() && self.component.snapshot().is_some()
    }

    fn queue_wheel_selection(
        &mut self,
        action: ClientWheelAction,
        command_frame: Option<u32>,
    ) -> Result<usize, InitFault> {
        if !self.env().graphs.has_asset_category_entry(action.asset()) {
            return Ok(0);
        }
        let view_frame = command_frame.filter(|_| action.confirmed());
        let earliest = self
            .wheel_delivery_frame
            .max(view_frame.unwrap_or(self.frame));
        let queued = self.component.queue_command_message(
            action.into_local_message(),
            view_frame,
            earliest,
        )?;
        if queued != 0 {
            self.wheel_delivery_frame = earliest;
            // A reliable selection can arrive on its own. Dispatch it at the
            // current VM time once its command frame has been simulated.
            if earliest <= self.frame {
                self.component
                    .run_now(&mut crate::room_script_world::RoomScriptWorld::new(
                        &mut self.ecs,
                        self.subject,
                    ))?;
            }
        }
        Ok(queued)
    }

    fn queue_wheel_use(
        &mut self,
        report: ClientWheelUse,
        sent_instance_start: Option<u64>,
    ) -> Result<usize, InitFault> {
        use crate::script_init::StateKind;
        if report.entity != self.subject_comp().entity {
            return Ok(0);
        }
        let Some(instance) = self
            .component
            .snapshot()
            .and_then(|snapshot| snapshot.instances.get(&report.instance))
        else {
            return Ok(0);
        };
        let states = || instance.states.values().filter(|state| state.active);
        let current = states().any(|state| matches!(state.kind, StateKind::SprayPlacement(Some((unlock, _))) if unlock == report.unlock))
            && states().any(|state| matches!(state.kind, StateKind::ClientPulse { .. }));
        if !current && sent_instance_start != Some(instance.started_at_ms()) {
            return Ok(0);
        }
        let queued = self
            .component
            .queue_local_instance_message(report.instance, report.into_local_message())?;
        if queued != 0 {
            self.component
                .run_now(&mut crate::room_script_world::RoomScriptWorld::new(
                    &mut self.ecs,
                    self.subject,
                ))?;
        }
        Ok(queued)
    }

    fn set_spatial_frame(&mut self, frame: Arc<crate::game_combat::RoomSpatialFrame>) {
        self.tags_mods_mut()
            .pet_positions
            .retain(|&pet_id, _| !frame.is_retired(pet_id));
        self.env_mut().spatial_frame = Some(frame);
    }

    fn set_team_member_counts(&mut self, counts: TeamMemberCounts) {
        self.env_mut().team_member_counts = Some(counts);
    }

    fn set_defenders(&mut self, defenders: Arc<[u32]>) {
        self.owner_input_mut().defenders = defenders;
    }

    fn take_sightings(&mut self) -> Vec<DefenderSighting> {
        std::mem::take(&mut self.owner_input_mut().sightings)
    }

    fn receive_sighting(&mut self, message: DefenderSighting) -> io::Result<()> {
        if !is_junkenstein_mode(self.env().mode)
            || message.target != self.subject_comp().entity
            || self.vitals_comp().vitals.death().is_some()
        {
            return Ok(());
        }
        self.component
            .queue_entity_message_from(message.source.entity, SIGHTING, message.parameters)
            .map_err(unsupported)?;
        self.owner_input_mut().sighting_source = Some(message.source);
        let result = self
            .component
            .run_now(&mut crate::room_script_world::RoomScriptWorld::new(
                &mut self.ecs,
                self.subject,
            ))
            .map_err(unsupported);
        self.owner_input_mut().sighting_source = None;
        result
    }

    fn receive_defender_message(&mut self, message: DefenderMessage) -> io::Result<usize> {
        if !is_junkenstein_mode(self.env().mode)
            || !message.accepts_body(self.subject_comp().entity)
        {
            return Ok(0);
        }
        let queued = self
            .component
            .queue_entity_message_from(message.source, message.message, message.parameters)
            .map_err(unsupported)?;
        self.component
            .run_now(&mut crate::room_script_world::RoomScriptWorld::new(
                &mut self.ecs,
                self.subject,
            ))
            .map_err(unsupported)?;
        Ok(queued)
    }

    fn cinematic_aim(&self) -> Option<[i32; 2]> {
        self.motion_outbox()
            .cinematic_aim
            .last()
            .map(|(_, aim)| *aim)
    }

    fn pitch_lock(&self) -> Option<i32> {
        if self.vitals_comp().vitals.death().is_some() {
            return None;
        }
        self.motion_outbox()
            .pitch_lock
            .last()
            .map(|(_, &pitch)| pitch)
    }

    fn surface_target_mode(&self) -> Option<crate::script_init::SurfaceTargetMode> {
        if self.vitals_comp().vitals.death().is_some() {
            return None;
        }
        self.motion_outbox()
            .surface_target_mode
            .last()
            .map(|(_, &mode)| mode)
    }

    fn authored_facing(&self) -> Option<[i32; 2]> {
        if self.vitals_comp().vitals.death().is_some() {
            return None;
        }
        let (_, record) = crate::facing::winner(self.motion_outbox().facing_claims.iter())?;
        crate::facing::angles(record.direction)
    }

    fn active_tether(&self) -> Option<crate::script_init::TetherConstraint> {
        self.component.active_tether()
    }

    fn ball_roll_speed(&self) -> Option<f64> {
        if self.vitals_comp().vitals.death().is_some() {
            return None;
        }
        self.tags_mods().ball_roll_speed
    }

    fn mover_override(&self) -> Option<crate::mover_settings::MoverSettings> {
        if self.vitals_comp().vitals.death().is_some() {
            return None;
        }
        self.component
            .active_mover_override()
            .map(crate::mover_settings::MoverSettings::from)
    }

    fn direction_modifiers(
        &self,
    ) -> Option<
        &BTreeMap<crate::mover_modifiers::ModifierKey, crate::mover_modifiers::DirectionModifier>,
    > {
        if self.vitals_comp().vitals.death().is_some() {
            return None;
        }
        self.component.direction_modifiers()
    }

    fn take_body_swap(&mut self) -> Option<u64> {
        self.tags_mods_mut().pending_body_swap.take()
    }

    fn deflect_state(&self) -> Option<crate::script_init::DeflectState> {
        if self.vitals_comp().vitals.death().is_some() {
            return None;
        }
        self.tags_mods().deflect.values().last().copied()
    }

    fn combat_modifiers(&self) -> (f64, f64, f64, f64, bool) {
        const OUT_DMG: u64 = 0x0d80_0000_0000_0317;
        const IN_DMG: u64 = 0x0d80_0000_0000_0318;
        const OUT_HEAL: u64 = 0x0d80_0000_0000_0319;
        const IN_HEAL: u64 = 0x0d80_0000_0000_031a;
        let (mut out_d, mut in_d, mut out_h, mut in_h, mut cc_immune) =
            (1.0_f64, 1.0_f64, 1.0_f64, 1.0_f64, false);
        for entry in self.tags_mods().combat_mods.values() {
            cc_immune |= entry.cc_immune;
            let apply = |slot: &mut f64| {
                if entry.multiplicative {
                    *slot *= entry.value.max(0.0);
                } else {
                    *slot = (*slot + entry.value).max(0.0);
                }
            };
            match entry.stat {
                OUT_DMG => apply(&mut out_d),
                IN_DMG => apply(&mut in_d),
                OUT_HEAL => apply(&mut out_h),
                IN_HEAL => apply(&mut in_h),
                _ => {}
            }
        }
        (
            out_d.clamp(0.0, 5.0),
            in_d.clamp(0.0, 5.0),
            out_h.clamp(0.0, 5.0),
            in_h.clamp(0.0, 5.0),
            cc_immune,
        )
    }

    fn set_ult_charge_scale(&mut self, scale: f64) {
        if scale.is_finite() && scale >= 0.0 {
            self.ult_charge_scale = scale.clamp(0.0, 10.0);
        }
    }

    fn set_cooldown_scale(&mut self, scale: f64) {
        self.component.set_cooldown_scale(scale);
    }

    fn ult_charge_percent(&self) -> f64 {
        PlayerBodyRuntime::ult_charge_percent(self)
    }

    fn add_ult_charge_points(&mut self, points: f64) -> io::Result<()> {
        PlayerBodyRuntime::add_ult_charge_points(self, points)
    }

    fn set_ult_charge_percent(&mut self, percent: f64) -> io::Result<()> {
        PlayerBodyRuntime::set_ult_charge_percent(self, percent)
    }

    fn refill_ultimate(&mut self) -> io::Result<bool> {
        let Some((points, cap)) = self.ult_charge_meter() else {
            return Ok(false);
        };
        if points < cap {
            self.set_ult_charge_percent(100.0)?;
        }
        Ok(true)
    }

    fn reset_all_cooldowns(&mut self) -> io::Result<usize> {
        self.component
            .reset_all_cooldowns(&mut crate::room_script_world::RoomScriptWorld::new(
                &mut self.ecs,
                self.subject,
            ))
            .map_err(unsupported)
    }

    fn is_emoting(&self) -> bool {
        self.component.snapshot().is_some_and(|snapshot| {
            snapshot.instances.values().any(|inst| {
                self.env()
                    .graphs
                    .graph(inst.graph)
                    .is_some_and(|g| g.nodes.iter().any(|n| n.class == "STU_28839E23"))
            })
        })
    }

    fn set_on_fire(&mut self, active: bool) {
        self.subject_comp_mut().controller_on_fire = active;
        // Enable Practice Range On-Fire HUD bar (`0x0D80000000006868` in `0x01CF:74` & `0x20E4:12`).
        if self.env().mode == crate::game_content::PRACTICE_RANGE_MODE
            && self
                .component
                .snapshot()
                .is_some_and(|s| s.variables.get(&34841) != Some(&Value::Bool(true)))
        {
            let _ = self.component.set_entity_variable(
                34841,
                Value::Bool(true),
                &mut crate::room_script_world::RoomScriptWorld::new(&mut self.ecs, self.subject),
            );
        }
    }

    fn vitals(&self) -> Option<&Vitals> {
        Some(&self.vitals_comp().vitals)
    }

    fn take_vitals(&mut self) -> Option<Vitals> {
        Some(std::mem::replace(
            &mut self.vitals_comp_mut().vitals,
            Vitals::empty(),
        ))
    }

    fn receive_host_event(
        &mut self,
        event: HostEvent,
        context: HostHealthContext,
    ) -> Result<usize, InitFault> {
        self.component.queue_host_event_with_context(event, context)
    }

    fn receive_authored_hit_feedback(
        &mut self,
        event: HostEvent,
        context: &HostHealthContext,
        variant: f32,
    ) -> Result<usize, InitFault> {
        let result = self
            .component
            .queue_authored_hit_feedback(event, context, variant);
        #[cfg(feature = "inspector")]
        if crate::owner_trace::playtest_enabled() && !matches!(result, Ok(0)) {
            let HostEvent::HealthApplied { target, .. } = event;
            crate::owner_trace::playtest(format_args!(
                "combat hit presentation body={:08X} target={target:08X} game_frame={:?} vm_frame={} critical={:?} queued={result:?}",
                self.subject_comp().entity,
                context.damage_frame,
                self.frame,
                context.critical_hit
            ));
        }
        result
    }

    fn receive_authored_elimination_feedback(
        &mut self,
        target: Arc<crate::script_init::HealthTargetFacts>,
    ) -> Result<usize, InitFault> {
        #[cfg(feature = "inspector")]
        let victim = target.target;
        let result = self
            .component
            .queue_authored_elimination_feedback(target, true);
        let result = match result {
            Ok(queued) if queued > 0 => {
                self.component
                    .run_now(&mut crate::room_script_world::RoomScriptWorld::new(
                        &mut self.ecs,
                        self.subject,
                    ))?;
                Ok(queued)
            }
            other => other,
        };
        #[cfg(feature = "inspector")]
        if crate::owner_trace::playtest_enabled() {
            crate::owner_trace::playtest(format_args!(
                "combat elimination presentation body={:08X} target={victim:08X} vm_frame={} queued={result:?}",
                self.subject_comp().entity,
                self.frame
            ));
        }
        result
    }

    fn heal(&mut self, amount: f64) -> f64 {
        let healed = self.vitals_comp_mut().vitals.heal(amount);
        if healed > 0.0 {
            Self::sync_body_health_logged(self);
        }
        healed
    }

    fn receive_damage(
        &mut self,
        amount: f64,
        source: Death,
        tags: &crate::script_init::HitTags,
    ) -> Damage {
        let result = self
            .vitals_comp_mut()
            .vitals
            .damage_with_tags(amount, source, tags);
        if result.killed {
            self.motion_outbox_mut().scripted_motion = None;
            self.motion_outbox_mut().velocity_changes.clear();
            self.component.set_owner_dead(true);
            if let Err(error) = self.sync_charge_admission(false) {
                eprintln!("Owner death charge cleanup failed: {error}");
            }
        } else if result.dealt > 0.0
            && self.env().spatial_frame.is_some()
            && crate::script_expr::valid_entity(source.killer)
        {
            use crate::game_combat_messages::{DAMAGE_TAKEN_MESSAGE, damage_taken_parameters};
            let hit_dir = self
                .env()
                .spatial_frame
                .as_deref()
                .and_then(|frame| frame.actor_eye_position(source.killer))
                .map(|origin| {
                    let dx = self.pose().position[0] - origin[0];
                    let dz = self.pose().position[2] - origin[2];
                    let len = (dx * dx + dz * dz).sqrt();
                    if len > 1e-4 {
                        [dx / len, 0.0, dz / len]
                    } else {
                        [0.0, 0.0, -1.0]
                    }
                })
                .unwrap_or([0.0, 0.0, -1.0]);
            let params = damage_taken_parameters(result.dealt, hit_dir, source.killer, tags);
            if self
                .component
                .queue_entity_message_from(source.killer, DAMAGE_TAKEN_MESSAGE, params)
                .is_ok_and(|queued| queued > 0)
            {
                let _ =
                    self.component
                        .run_now(&mut crate::room_script_world::RoomScriptWorld::new(
                            &mut self.ecs,
                            self.subject,
                        ));
            }
        }
        Self::sync_body_health_logged(self);
        result
    }

    fn publish_death(
        &mut self,
        killer: u32,
        impact: Option<&crate::game_hitscan::Impact>,
        source: Option<crate::game_combat::DeathSourceFacts>,
    ) -> Result<(), InitFault> {
        // A dead owner may stop sending commands. Execute the event at the
        // current VM clock so the observer projection can publish it immediately.
        if crate::game_hitscan::queue_script_death(&mut self.component, killer, impact, None)? == 0
        {
            return Ok(());
        }
        self.vitals_comp_mut().death_source = source;
        let result = self
            .component
            .run_now(&mut crate::room_script_world::RoomScriptWorld::new(
                &mut self.ecs,
                self.subject,
            ));
        self.vitals_comp_mut().death_source = None;
        result
    }

    fn status_script(
        &mut self,
        op: crate::game_combat::status_scripts::StatusScriptOp<'_>,
    ) -> Result<Option<u16>, String> {
        let saved = (
            self.subject_comp().clone(),
            self.pose().clone(),
            self.vitals_comp().clone(),
            self.tags_mods().clone(),
            self.motion_outbox().clone(),
            self.owner_input().clone(),
            self.ecs
                .get::<crate::room_script_world::components::ScriptRequestsOutboxComponent>(
                    self.subject,
                )
                .expect("player body requests outbox")
                .clone(),
        );
        let outcome = op.run(
            &mut self.component,
            &mut crate::room_script_world::RoomScriptWorld::new(&mut self.ecs, self.subject),
        );
        match outcome {
            Ok(value) => Ok(value),
            Err(error) => {
                self.ecs.entity_mut(self.subject).insert(saved);
                Err(error.to_string())
            }
        }
    }

    fn take_health_update(&mut self) -> Option<EntityComponent> {
        let update = self.vitals_comp_mut().vitals.take_cumulative_update()?;
        Self::sync_body_health_logged(self);
        Some(update)
    }

    fn snapshot(&self) -> Option<&Snapshot> {
        self.component.snapshot()
    }

    #[cfg(test)]
    fn begin_state(&mut self, instance: u16, raw: u16) -> Result<(), InitFault> {
        self.component.begin_state(
            instance,
            raw,
            &mut crate::room_script_world::RoomScriptWorld::new(&mut self.ecs, self.subject),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    fn random_checkpoint(&self) -> Option<crate::script_init::RandomCheckpoint> {
        self.component
            .snapshot()
            .map(|_| self.component.random_checkpoint())
    }

    fn encoder(&self) -> SnapshotEncoder<'_> {
        SnapshotEncoder::new(&self.env().graphs, &self.codecs)
    }

    fn advance(&mut self, command: Command, mover: &Mover, step: BodyStep) -> io::Result<()> {
        if command.frame <= self.frame
            || (step != BodyStep::UnposedTimer && command.frame != self.frame.saturating_add(1))
        {
            return Err(unsupported(
                "the owner VM frame is outside the command sequence",
            ));
        }
        #[cfg(feature = "inspector")]
        let trace_charge = (step == BodyStep::Posed
            && crate::owner_trace::playtest_enabled()
            && command.buttons != self.component.command_buttons())
        .then(|| self.ult_charge_percent());
        #[cfg(feature = "inspector")]
        if step != BodyStep::UnposedTimer
            && (crate::owner_trace::enabled() || crate::owner_trace::playtest_enabled())
        {
            let buttons = self.component.command_buttons();
            let throttle = [command.right, command.forward];
            if step == BodyStep::UnposedBoundary
                || command.buttons != buttons
                || command.action != 0
                || (command.buttons != 0 && throttle != self.pose().throttles)
            {
                crate::owner_trace::record(format_args!(
                    "owner-volley input body={:08x} previous={} frame={} step={step:?} buttons={buttons:#x}->{:#x} action={} right={} forward={}",
                    self.subject_comp().entity,
                    self.frame,
                    command.frame,
                    command.buttons,
                    command.action,
                    command.right,
                    command.forward
                ));
                crate::owner_trace::playtest(format_args!(
                    "ability-input body={:08x} previous={} frame={} step={step:?} buttons={buttons:#x}->{:#x} action={}",
                    self.subject_comp().entity,
                    self.frame,
                    command.frame,
                    command.buttons,
                    command.action
                ));
            }
        }
        let pose = mover.pose();
        #[cfg(feature = "inspector")]
        let before_effects = crate::owner_trace::playtest_enabled().then(|| {
            self.component
                .snapshot()
                .and_then(|snapshot| snapshot.frame_actions.back())
                .map_or(0, |action| action.callout.serial)
        });
        self.pose_mut().position = pose.position;
        self.pose_mut().eye_position = script_eye_position(self.subject_comp().hero, mover);
        // Command gaps and timer advances retain the last movement record.
        if step == BodyStep::Posed {
            self.pose_mut().movement = pose;
            self.pose_mut().collision_category = mover.collision_category();
            self.record_command_view(command.frame);
        }
        if step == BodyStep::Posed {
            self.pose_mut().throttles = [command.right, command.forward];
            self.report_move(command.frame, mover)
                .map_err(unsupported)?;
            self.component
                .advance_command(
                    command,
                    &mut crate::room_script_world::RoomScriptWorld::new(
                        &mut self.ecs,
                        self.subject,
                    ),
                )
                .map_err(unsupported)?;
        } else {
            let boundary = step == BodyStep::UnposedBoundary;
            if boundary {
                self.pose_mut().throttles = [0; 2];
            }
            self.component
                .advance_unposed(
                    command.frame,
                    boundary,
                    &mut crate::room_script_world::RoomScriptWorld::new(
                        &mut self.ecs,
                        self.subject,
                    ),
                )
                .map_err(unsupported)?;
        }
        self.component
            .poll_voice(&mut crate::room_script_world::RoomScriptWorld::new(
                &mut self.ecs,
                self.subject,
            ))
            .map_err(unsupported)?;
        if step != BodyStep::UnposedTimer {
            self.modifiers = self
                .component
                .movement_modifiers(&mut crate::room_script_world::RoomScriptWorld::new(
                    &mut self.ecs,
                    self.subject,
                ))
                .map_err(unsupported)?;
        }
        self.frame = command.frame;
        #[cfg(feature = "inspector")]
        if let Some(before) = trace_charge {
            crate::owner_trace::playtest(format_args!(
                "ability-charge body={:08x} frame={} before={before} after={}",
                self.subject_comp().entity,
                command.frame,
                self.ult_charge_percent()
            ));
        }
        #[cfg(feature = "inspector")]
        if let Some((before, snapshot)) = before_effects.zip(self.component.snapshot()) {
            for action in snapshot
                .frame_actions
                .iter()
                .rev()
                .take_while(|action| action.callout.serial > before)
            {
                let callout = action.callout;
                let Some(instance) = snapshot.instances.get(&callout.instance) else {
                    continue;
                };
                let effect = self
                    .env()
                    .graphs
                    .graph(instance.graph)
                    .and_then(|graph| graph.node(callout.position))
                    .filter(|node| node.class == "STUStatescriptActionEffect")
                    .and_then(|node| {
                        crate::script_graph::asset_guid(&node.fields["m_effect"]["m_effect"])
                    });
                if let Some(effect) = effect {
                    crate::owner_trace::playtest(format_args!(
                        "combat effect emitted body={:08X} vm_frame={} serial={} effect={effect:016X}",
                        snapshot.entity, self.frame, callout.serial
                    ));
                }
            }
        }
        Ok(())
    }

    fn frame_ms(&self) -> u32 {
        FRAME_MS as u32
    }

    fn take_velocity_changes(&mut self) -> Vec<(u32, crate::mover::VelocityChange, bool)> {
        if self.vitals_comp().vitals.death().is_some() {
            self.motion_outbox_mut().velocity_changes.clear();
        }
        std::mem::take(&mut self.motion_outbox_mut().velocity_changes)
    }

    fn continuous_corrections(&self) -> bool {
        self.continuous_corrections && self.modifiers.is_some()
    }

    fn requires_server_motion_window(&self) -> bool {
        self.component.requires_server_motion_window()
    }

    fn take_scripted_motion(&mut self) -> Option<(u32, ScriptedMotion)> {
        self.motion_outbox_mut()
            .scripted_motion
            .take()
            .filter(|_| self.vitals_comp().vitals.death().is_none())
    }

    fn owner_move(&self) -> Option<(MoveToKey, [f64; 3], f64)> {
        self.live_move()
    }

    fn movement_modifiers(&self) -> Option<&BTreeMap<ModifierKey, Modifier>> {
        self.modifiers.as_ref()
    }

    fn projectile_leases(&self) -> Option<&ProjectileLeases> {
        (!self.leases.blocks().is_empty()).then_some(&self.leases)
    }

    fn take_shots(&mut self, command: Option<Command>, mover: &Mover) -> Vec<PosedShot> {
        self.take_posed_shots(command, mover)
    }
}
