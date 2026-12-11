use std::num::NonZeroU32;

use super::*;

impl<'graph, 'world, 'machine> Vm<'graph, 'world, 'machine> {
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn activate_state(
        &mut self,
        id: u16,
        key: StateKey,
        node: &Node,
        kind: StateKind,
        depth: usize,
        wave_bonus: bool,
        button_lock: Option<(u8, Option<NonZeroU32>)>,
        movement_scale: Option<(f64, Option<NonZeroU32>)>,
        timed_graph_duration: Option<&Json>,
        position_duration: Option<&Json>,
    ) -> Result<(), InitFault> {
        let previous = self.state(key);
        let activation = previous.map_or(1, |state| state.activation.wrapping_add(1));
        let buffered_press = previous.and_then(|state| state.buffered_press);
        let untrusted_native = previous.is_some_and(|state| state.untrusted_native);
        for raw in raw_indices(array_field(&node.fields, "m_exclusiveStateIndices")) {
            self.end(StateKey { instance: id, raw }, false, depth + 1)?;
            self.drop_begin(id, raw);
        }
        self.machine.snapshot_dirty = true;
        if let Some(inst) = self.machine.snapshot.instances.get_mut(&id) {
            inst.bump_revision();
        }
        self.machine.snapshot.instances[&id].states.insert(
            key.raw,
            State {
                active: true,
                activation,
                start_ms: self.machine.now_ms,
                buffered_press,
                untrusted_native,
                ..State::dormant(kind)
            },
        );
        if let Some(duration) = timed_graph_duration.or(position_duration) {
            self.arm_parent_owned_duration(key, node, duration)?;
        }
        match kind {
            StateKind::Registered { .. } => self.register_state(key, node)?,
            StateKind::GamePadVibration => self.post(id, Event::Finish(key.raw))?,
            StateKind::ForCode => self.begin_for_code(key, node)?,
            StateKind::ExplosionContact => self.refresh_contact(key, node)?,
            StateKind::ModifyHealth => self.begin_npc_health_change(key, node)?,
            StateKind::GenericModifyHealth {
                continuous,
                on_enter,
            } => {
                if continuous {
                    self.register_tick(key, self.machine.now_ms);
                } else if on_enter {
                    let applied = self.apply_generic_modify_health_on_enter(key, node)?;
                    if field(&node.fields, "m_8B707686").as_u64() == Some(1)
                        || (applied && node.links("m_onFinishedPlug").next().is_some())
                    {
                        self.post(id, Event::Finish(key.raw))?;
                    } else {
                        self.register_tick(key, self.machine.now_ms);
                    }
                } else {
                    self.apply_generic_modify_health(key, node, None)?;
                    // Discrete one-shot ModifyHealth states (e.g. Piledriver `160A:15` victim loop)
                    // finish once their hit is committed so `m_onFinishedPlug` advances the loop.
                    if field(&node.fields, "m_8B707686").as_u64() == Some(1)
                        || node.links("m_onFinishedPlug").next().is_some()
                    {
                        self.post(id, Event::Finish(key.raw))?;
                    }
                }
            }
            StateKind::Pet { .. } => self.begin_pet(key, node)?,
            StateKind::CombatModFilter { .. } => self.begin_combat_mod(key, node)?,
            StateKind::DeflectProjectiles { .. } => self.begin_deflect(key, node)?,
            StateKind::GenericContactSweep => {
                self.refresh_generic_contact_sweep(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::TargetAura { .. } => {
                self.refresh_target_aura(key, node, 0)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::TargetSubScript { .. } => self.begin_target_subscript(key, node)?,
            StateKind::ConstantAccel => {
                self.tick_constant_accel(key, node, 16)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::WallClimb => {
                if node.class == "STU_798B41F4"
                    && configured(node, "m_BA4F8248")
                    && configured(node, "m_24680BA9")
                {
                    self.tick_wall_ride_legacy(key, node, 16)?;
                } else {
                    self.tick_wall_climb(key, node)?;
                }
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::Grapple => self.begin_grapple(key, node)?,
            StateKind::FilterArray => {
                self.refresh_filter_array(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::RecallHistory => {
                self.tick_recall_history(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::RecallRewind => self.begin_recall_rewind(key, node)?,
            // The authored movement profile owns roll acceleration and friction.
            StateKind::BallRoll { .. } => {
                let site = self.site(id, node);
                let _ = self.world.set_ball_roll_state(site, true, 10.0);
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::SpatialQuery => self.begin_spatial_query(key, node)?,
            StateKind::PhysicsExplosion => self.begin_physics_explosion(key, node)?,
            StateKind::HitTracker { .. } => {
                self.tick_hit_tracker(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::RayCast => {
                self.refresh_ray_cast(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::EntityAttach { .. } => self.begin_entity_attach(key, node)?,
            StateKind::ModifierControl { .. } => self.begin_modifier_control(key, node)?,
            StateKind::KinematicsControl { mode } => {
                self.begin_kinematics_control(key, node, mode)?
            }
            StateKind::PlacementCast { .. } => {
                self.refresh_placement_cast(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::TeleportEffect => self.begin_teleport_effect(key, node)?,
            StateKind::ProximityTrigger { .. } => {
                self.tick_proximity_trigger(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::EntityStatus { mode } => self.begin_entity_status(key, node, mode)?,
            StateKind::UxPresenter => self.begin_ux_presenter(key, node)?,
            StateKind::SyncVars => self.begin_sync_vars(key, node)?,
            StateKind::HeroOverride => self.begin_hero_override(key, node)?,
            StateKind::AiTactic => self.begin_ai_tactic(key, node)?,
            StateKind::FieldDrivenState => self.begin_field_driven_state(key, node, depth)?,
            StateKind::Shockwave { .. } => self.begin_shockwave(key, node)?,
            StateKind::PlacementSelector { .. } => self.begin_placement_selector(key, node)?,
            StateKind::SprayPlacement(_) => self.place_spray(key, node, depth)?,
            StateKind::MoveTo { .. } => self.begin_move_to(key, node)?,
            StateKind::StaticTrace { .. } => self.begin_static_trace(key, node)?,
            StateKind::ShieldRecharge => self.begin_shield_recharge(key, node)?,
            StateKind::NamedShieldDecay => {
                if self.update_named_shield_decay(key, node, 0)? {
                    self.register_tick(key, self.machine.now_ms);
                }
            }
            StateKind::TrackedTargets => self.refresh_tracked_targets(key, node)?,
            StateKind::GenericTrackedTargets => {
                self.refresh_generic_tracked_targets(key, node)?;
                if self.should_try_tracked_targets_transition(key, node) {
                    self.try_complete(key, node, depth)?;
                }
            }
            StateKind::ViewTargets { .. } => {
                self.register_tick(key, self.machine.now_ms);
                if !self.sample_view_targets(key, node)? {
                    return Ok(());
                }
            }
            StateKind::DeadeyeEffects => self.refresh_deadeye_effects(key, node)?,
            StateKind::GroundRay => self.refresh_ground_ray(key, node)?,
            StateKind::WitchStaffEffect | StateKind::WitchStaffHealing => {
                self.register_tick(key, self.machine.now_ms)
            }
            StateKind::SummonerBeamRay => self.refresh_summoner_beam_ray(key, node)?,
            StateKind::SummonerBeamDamage => self.register_tick(key, self.machine.now_ms),
            StateKind::Plain if node.class == "STU_066B4605" => {
                // The absent AI relation finishes through the current clock's event queue.
                self.post(id, Event::Finish(key.raw))?;
            }
            StateKind::Plain if node.class == "STUStatescriptStateModifyHealth" => {
                if self.contact_damage_tracker(key, node).is_some() {
                    self.begin_contact_damage(key, node)?;
                } else if field(&node.fields, "m_7B2B3F5C").as_u64() == Some(0) {
                    if let Some(Value::Entity(target)) =
                        self.evaluate(id, node, field(&node.fields, "m_FA3ECC43"), None)
                    {
                        if script_expr::valid_entity(target) {
                            let effect = field(&node.fields, "m_modifyHealth");
                            if let Some(amount) = self
                                .evaluate(id, node, field(effect, "m_amount"), None)
                                .and_then(pool_number)
                                .filter(|amount| amount.is_finite() && *amount > 0.0)
                            {
                                let damage = field(effect, "m_93CDFD2F").as_u64() == Some(1);
                                let delta = if damage { -amount } else { amount };
                                let _ = self.world.queue_health_change(
                                    self.site(id, node),
                                    target,
                                    delta,
                                );
                            }
                        }
                    }
                }
            }
            StateKind::Plain if node.class == "STUStatescriptStateRayCast" => {
                self.run_authored_raycast(id, node, Some(key))?;
            }
            StateKind::Plain if node.class == "STU_160F2578" => {
                if !self.begin_static_target(key, node)? {
                    return Ok(());
                }
            }
            StateKind::HealthPool { .. } => self.begin_health_pool(key, node, wave_bonus)?,
            StateKind::HealthCapacity => self.check_health_capacity(key, node)?,
            StateKind::SameTeamContact { .. } => {
                let site = self.site(id, node);
                if self.world.set_same_team_contact_suppressed(site, true) {
                    self.state_mut(key).expect("active team contact state").kind =
                        StateKind::SameTeamContact { registered: true };
                } else {
                    self.report(site, Issue::UnsupportedField("same-team contact mover"));
                }
            }
            StateKind::OutgoingDamageFilter { .. } => {
                let Some(value) = self.evaluate(id, node, field(&node.fields, "m_50530EAB"), None)
                else {
                    return Ok(());
                };
                let adjustment = match value {
                    Value::Float(number) => number,
                    Value::Integer(number) => number as f64,
                    _ => f64::NAN,
                };
                let site = self.site(id, node);
                if adjustment.is_finite()
                    && self
                        .world
                        .set_outgoing_damage_filter(site, Some(adjustment))
                {
                    self.state_mut(key).expect("active damage filter").kind =
                        StateKind::OutgoingDamageFilter { registered: true };
                } else if self.world.admits_generic_player_runtime(site) {
                    self.begin_combat_mod(key, node)?;
                } else {
                    self.report(site, Issue::UnsupportedField("outgoing damage filter"));
                }
            }
            StateKind::AiControlSetting => self.update_ai_control_setting(key, node),
            StateKind::AiControlOverride { .. } => self.begin_ai_control_override(key, node)?,
            StateKind::AiFacing(_) => self.update_ai_facing(key, node, None)?,
            StateKind::AiBehavior { .. } => self.update_ai_behavior(key, node)?,
            StateKind::AiWeaponOverride { .. } => self.begin_ai_weapon_override(key, node)?,
            StateKind::TargetTag { .. } => self.begin_target_tag(key, node)?,
            StateKind::DisplayName { .. } => self.begin_display_name(key, node)?,
            StateKind::BooleanSwitch(_) => {
                let Some(value) =
                    self.evaluate(id, node, field(&node.fields, "m_condition"), Some(key))
                else {
                    return Ok(());
                };
                let current = truthy(&value);
                self.state_mut(key).expect("active switch").kind =
                    StateKind::BooleanSwitch(current);
                self.enter_branch(key, node, current, depth)?;
            }
            StateKind::DelayedSwitch { .. } => self.begin_delayed_switch(key, node, depth)?,
            StateKind::Switch { .. } => {
                let Some(case) = self.switch_case(key, node) else {
                    return Ok(());
                };
                self.state_mut(key).expect("active switch").kind = StateKind::Switch { case };
                self.follow(id, node, &case_path(case), Some(key), depth)?;
            }
            StateKind::SubScript { .. } => {
                let child = self.spawn_child(key, node)?;
                self.state_mut(key).expect("active subscript").kind =
                    StateKind::SubScript { child };
            }
            StateKind::PersistentMessageSend => self.begin_persistent_sender(key, node)?,
            StateKind::PersistentReceive { .. } => {
                self.refresh_persistent_receiver(key, node, true, depth)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::MessageIdle | StateKind::BossPauseReceiver { .. } => {
                self.follow(id, node, "m_33DA5163", Some(key), depth)?;
            }
            StateKind::Wait => self.arm_wait(key, node)?,
            StateKind::VoiceStimulus => {
                if !self.begin_voice(key, node)? {
                    return Ok(());
                }
            }
            StateKind::BossIntroVoice(cue) => {
                self.post_after(id, u64::from(cue.delay_ms), Event::Timer(key.raw, 1))?;
            }
            StateKind::GateVoice(_) | StateKind::VictoryVoice => {
                self.post_after(id, 0, Event::Timer(key.raw, 1))?
            }
            StateKind::WaitFrames { .. } => self.arm_frame_wait(key, node)?,
            StateKind::CinematicTimeScale { .. } => self.stamp_cinematic_time_scale(key, node),
            StateKind::AiCandidate { .. } => {
                let site = self.site(id, node);
                if let Some(selected) = self.world.selects_ai_behavior(site) {
                    self.state_mut(key).expect("active AI candidate").kind =
                        StateKind::AiCandidate { selected };
                    if selected {
                        self.follow(id, node, "m_6F92F4BD", Some(key), depth)?;
                    }
                } else {
                    self.report(site, Issue::UnsupportedField("AI behavior selection"));
                }
            }
            StateKind::AiWeaponFire(_) if !self.machine.owner_dead => {
                let target = self.evaluate(id, node, field(&node.fields, "m_14EDDDA7"), None);
                let enabled = self.evaluate(id, node, field(&node.fields, "m_20BCEE62"), None);
                let slot = self.evaluate(id, node, field(&node.fields, "m_A60150E2"), None);
                if let (
                    Some(Value::Entity(target)),
                    Some(Value::Bool(true)),
                    Some(Value::Integer(slot)),
                ) = (target, enabled, slot)
                {
                    if target == self.machine.snapshot.entity && slot >= 0 {
                        self.state_mut(key).expect("active AI weapon fire").kind =
                            StateKind::AiWeaponFire(Some(slot));
                    }
                }
            }
            StateKind::LogicalButton { .. } => self.enter_button(key, node, depth)?,
            StateKind::ButtonBlock(_) => {
                let button = button_lock
                    .map(|(button, _)| button)
                    .or_else(|| self.logical_button_id(id, node, None));
                if let Some(button) = button {
                    if let Some((_, duration)) = button_lock {
                        // Resynchronizing logical buttons can synchronously end this lock.
                        if let Some(frames) = duration {
                            self.post_after(
                                id,
                                u64::from(frames.get()) * FRAME_MS,
                                Event::Finish(key.raw),
                            )?;
                        }
                        self.machine.ability_presses.retain(|_, presses| {
                            presses.retain(|press| press.button != button);
                            !presses.is_empty()
                        });
                    }
                    self.state_mut(key).expect("active button block").kind =
                        StateKind::ButtonBlock(Some(button));
                    self.machine.button_blocks[usize::from(button)] += 1;
                    self.resync_logical_buttons(Some(button), depth + 1)?;
                }
            }
            StateKind::Stack { .. } => self.begin_stack(key, node, depth)?,
            StateKind::Ability { .. } => {
                self.restart_cooldown(key, node, depth)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::Defer => {
                if let Some(priority) = self
                    .evaluate(id, node, field(&node.fields, "m_priority"), None)
                    .map(|value| script_expr::to_float(&value))
                    .filter(|value| value.is_finite())
                {
                    let pending = self.machine.deferred.entry(id).or_default();
                    pending.push((priority, key.raw));
                    // Stable ties retain registration order; delivery reverses it.
                    pending.sort_by(|a, b| {
                        a.0.partial_cmp(&b.0).expect("validated finite priorities")
                    });
                } else {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("deferred priority"),
                    );
                }
            }
            StateKind::MovementMod => {
                if let Some((_, Some(frames))) = movement_scale {
                    self.post_after(
                        id,
                        u64::from(frames.get()) * FRAME_MS,
                        Event::Finish(key.raw),
                    )?;
                }
                self.refresh_movement_modifier(key, node)?;
                let has_forced_velocity = array_field(&node.fields, "m_BC5E91CF")
                    .iter()
                    .any(|config| config.get("$").and_then(Json::as_str) == Some("STU_09F9B1FE"));
                if movement_scale.is_none()
                    && (has_forced_velocity
                        || self
                            .evaluate(id, node, field(&node.fields, "m_485109CB"), Some(key))
                            .is_some_and(|value| script_expr::truthy(&value)))
                {
                    self.register_tick(key, self.machine.now_ms);
                }
            }
            StateKind::MovementSample { .. } => {
                self.update_movement_sample(key, node, depth)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::PhaseScriptList => self.refresh_phase_scripts(key, node)?,
            StateKind::PhaseScript => self.begin_phase_script(key, node)?,
            StateKind::PhaseTransition => self.arm_phase_transition(key, node)?,
            StateKind::Anim => self.arm_animation(key, node)?,
            StateKind::SendMessage
                if node.field("m_targets").is_none()
                    && node.game_message_id().is_some_and(|message| message != 0)
                    && is_message_recipient_set(field(&node.fields, "m_target")) =>
            {
                let site = self.site(id, node);
                if self.world.admits_generic_player_runtime(site) {
                    let targets_expr = field(field(&node.fields, "m_target"), "m_targets");
                    if let Some(target_val) = self.evaluate(id, node, targets_expr, Some(key)) {
                        let recipients = match target_val {
                            Value::Array(items) => items,
                            Value::Null => Vec::new(),
                            other => vec![other],
                        };
                        if let Some(message) = node.game_message_id() {
                            if let Some(parameters) = self.game_message_parameters(id, node)? {
                                for item in recipients {
                                    if let Value::Entity(entity) = item {
                                        if script_expr::valid_entity(entity) {
                                            if entity == self.machine.snapshot.entity {
                                                self.machine.queue_entries_from(
                                                    self.graphs,
                                                    None,
                                                    Some(site.entity),
                                                    message,
                                                    parameters.clone(),
                                                    self.machine.now_ms,
                                                )?;
                                            } else {
                                                let _ = self.world.queue_room_message(
                                                    site,
                                                    entity,
                                                    RoomMessage {
                                                        id: message,
                                                        parameters: parameters.clone(),
                                                    },
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    // A state-managed recipient set is a registration, not an
                    // expression for the ordinary one-shot message path.
                    self.report(site, Issue::UnsupportedMessageRegistration);
                }
            }
            StateKind::SendMessage => {
                self.send_game_message(id, node)?;
            }
            StateKind::PersistentSend(message)
                if field(&node.fields, "m_67FD6A60").as_u64() == Some(1)
                    && field(&node.fields, "m_target")
                        .get("$")
                        .and_then(Json::as_str)
                        == Some("STU_1D719351") =>
            {
                if let Some(parameters) = self.game_message_parameters(id, node)? {
                    self.machine.queue_entries_from(
                        self.graphs,
                        None,
                        Some(self.machine.snapshot.entity),
                        message,
                        parameters,
                        self.machine.now_ms,
                    )?;
                }
            }
            StateKind::CosmeticEntity => self.begin_cosmetic(key, node, depth)?,
            StateKind::ChaseVar => self.begin_chase(key, node, depth)?,
            StateKind::Observe { .. } | StateKind::TrackEntities { .. } => {
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::Interval { next_frame, .. } => self.schedule_interval(key, next_frame)?,
            StateKind::Watch => {
                let seen = self.evaluate(id, node, field(&node.fields, "m_B7A3CF78"), Some(key));
                self.state_mut(key).expect("active Watch").watch_seen = seen;
                if node.class == "STU_2F4E2E3F"
                    && field(&node.fields, "m_B7A3CF78").is_null()
                    && !field(&node.fields, "m_48A8CDEC").is_null()
                    && self
                        .world
                        .admits_generic_player_runtime(self.site(id, node))
                {
                    self.follow(id, node, "m_A70DB860", Some(key), depth)?;
                }
            }
            StateKind::SpawnSearch => self.begin_spawn_search(key, node)?,
            StateKind::RecentInput => (),
            StateKind::LivingBodyArray => {
                if !living_body_array_shape(node) {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("encounter body array filter"),
                    );
                    return Ok(());
                }
                self.refresh_living_body_array(key)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::WeaponVolley { .. } => self.begin_volley(key, node, depth)?,
            StateKind::ClientPulse { .. } => {
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                {
                    self.follow(id, node, "m_B6A27F9A", Some(key), depth)?;
                }
            }
            StateKind::Plain
            | StateKind::ProjectedSelfSend
            | StateKind::PersistentSend(_)
            | StateKind::Effect
            | StateKind::EmptyTargets
            | StateKind::ActiveQuery
            | StateKind::RollMovementParameter
            | StateKind::AiWeaponFire(_) => (),
        }
        if self
            .world
            .admits_generic_player_runtime(self.site(id, node))
        {
            if node.class == "STU_54FEB21C"
                && timed_graph_duration.is_none()
                && (node.links("m_onFinishedPlug").next().is_some()
                    || node.links("m_onEndPlug").next().is_some()
                    || field(&node.fields, "m_0B1AA8CA").is_null())
            {
                self.post(id, Event::Finish(key.raw))?;
            } else if node.class == "STU_CA861E44" {
                let site = self.site(id, node);
                if let Some(Value::Entity(target)) =
                    self.evaluate(id, node, field(&node.fields, "m_C98661CF"), Some(key))
                {
                    if script_expr::valid_entity(target) {
                        let _ = self.world.request_possess_entity(site, target);
                    }
                }
            }
        }
        self.follow(id, node, "m_onBeginPlug", Some(key), depth)?;
        self.follow(id, node, "m_subgraphPlug", Some(key), depth)?;
        if matches!(kind, StateKind::GenericTrackedTargets)
            && !self.should_try_tracked_targets_transition(key, node)
        {
            return Ok(());
        }
        self.try_complete(key, node, depth)
    }

    pub(in crate::script_init) fn should_try_tracked_targets_transition(
        &self,
        key: StateKey,
        node: &Node,
    ) -> bool {
        let transitions = array_field(&node.fields, "m_transitionPlug");
        if transitions.is_empty() {
            return false;
        }
        if field(&node.fields, "m_1C2A9945").as_u64() == Some(1) {
            return true;
        }
        let mut saw_link = false;
        let mut all_begin_plugs = true;
        for item in transitions {
            for link in array_field(item, "links") {
                saw_link = true;
                if link.get(1).and_then(serde_json::Value::as_str) != Some("m_beginPlug") {
                    all_begin_plugs = false;
                    break;
                }
            }
            if !all_begin_plugs {
                break;
            }
        }
        if saw_link && all_begin_plugs {
            self.state(key)
                .is_some_and(|state| !state.tracked_targets.is_empty())
        } else {
            true
        }
    }
}
