//! StateScript state ticking, timers, watches, switches, registration, and teardown.

use std::{num::NonZeroU32, sync::Arc};

use serde_json::Value as Json;

use crate::{
    script_expr::{self, Scope, truthy},
    script_graph::{Node, asset_guid},
    script_runtime::frame_start,
    script_wire::{Value, Variables},
};

use super::super::{
    SWITCH_TO_FALSE, SWITCH_TO_TRUE,
    machine::{Event, ObservationInput, ObservedSample, Startup, StateKey, UnavailableSample},
    shapes::{
        array_field, configured, field, is_unlinked_plug, parent_owned_graph_duration, pool_number,
        same, source_key, stored,
    },
    types::{InitFault, Issue, StateKind},
    world::Site,
};
use super::Vm;

pub(in crate::script_init) enum ObservationResult {
    Value(Value),
    Unavailable,
    Invalid,
}

impl<'graph, 'world, 'machine> Vm<'graph, 'world, 'machine> {
    pub(in crate::script_init) fn tick_states(&mut self, id: u16) -> Result<bool, InitFault> {
        let now = self.machine.now_ms;
        let mut samples_queued = false;
        let due: Vec<_> = self
            .machine
            .ticking
            .get(&id)
            .into_iter()
            .flatten()
            .filter_map(|(&raw, &last)| (last != now).then_some(raw))
            .collect();
        for raw in due {
            self.spend("polled state tick")?;
            if let Some(last) = self
                .machine
                .ticking
                .get_mut(&id)
                .and_then(|states| states.get_mut(&raw))
            {
                let elapsed_ms = now.saturating_sub(*last);
                *last = now;
                let key = StateKey { instance: id, raw };
                match self
                    .state(key)
                    .filter(|state| state.active)
                    .map(|state| state.kind)
                {
                    Some(StateKind::BooleanSwitch(_)) => {
                        self.check_switch(key, 0)?;
                    }
                    Some(StateKind::DelayedSwitch { .. }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("delayed switch");
                        self.recheck_delayed_switch(key, node, 0)?;
                    }
                    Some(StateKind::HealthPool { pool: Some(pool) }) => {
                        let node = self.graph(id).state(usize::from(raw)).expect("health pool");
                        if let Some(current) =
                            self.world.health_pool_current(self.site(id, node), pool)
                        {
                            if current == 0.0 && !field(&node.fields, "m_7BE02F89").is_null() {
                                self.post(id, Event::Finish(raw))?;
                            } else {
                                self.publish_health_pool(key, node, current)?;
                            }
                        }
                    }
                    Some(StateKind::ShieldRecharge) => {
                        self.tick_shield_recharge(key, elapsed_ms)?
                    }
                    Some(StateKind::NamedShieldDecay) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("named shield decay");
                        self.update_named_shield_decay(key, node, elapsed_ms)?;
                    }
                    Some(StateKind::WitchStaffHealing) => {
                        self.tick_witch_staff_healing(key, elapsed_ms)?
                    }
                    Some(StateKind::SummonerBeamRay) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("Summoner beam ray");
                        self.refresh_summoner_beam_ray(key, node)?;
                    }
                    Some(StateKind::GroundRay) => {
                        let node = self.graph(id).state(usize::from(raw)).expect("ground ray");
                        self.refresh_ground_ray(key, node)?;
                    }
                    Some(StateKind::SummonerBeamDamage) => {
                        self.tick_summoner_beam_damage(key, elapsed_ms)?
                    }
                    Some(StateKind::WitchStaffEffect) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("Witch staff effect");
                        self.refresh_witch_staff_effect(key, node)?;
                    }
                    Some(StateKind::MovementMod) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("movement modifier");
                        self.refresh_movement_modifier(key, node)?;
                    }
                    Some(StateKind::LogicalButton { .. }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("logical button state");
                        self.refresh_logical_button_binding(key, node)?;
                    }
                    Some(StateKind::MovementSample { .. }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("movement sample");
                        self.update_movement_sample(key, node, 0)?;
                    }
                    Some(StateKind::Switch { .. }) => self.post(id, Event::Reevaluate(raw))?,
                    Some(StateKind::Shockwave { .. }) => self.tick_shockwave(key)?,
                    Some(StateKind::StaticTrace { .. }) => self.tick_static_trace(key)?,
                    Some(StateKind::MoveTo { .. }) => {
                        let node = self.graph(id).state(usize::from(raw)).expect("move to");
                        self.refresh_world_move_to(key, node)?;
                    }
                    Some(StateKind::ModifyHealth) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("modify health state");
                        self.world.modify_health(self.site(id, node), elapsed_ms);
                    }
                    Some(StateKind::GenericModifyHealth {
                        continuous: true, ..
                    }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("generic modify health state");
                        if super::effects::timed_health_spread(node) {
                            // over-time effects stop applying when their period
                            // elapses, then finish so `m_onFinishedPlug` runs.
                            let period_ms = (self.modify_health_period(id, node) * 1000.0) as u64;
                            let start = self.state(key).map_or(now, |state| state.start_ms);
                            let end = start.saturating_add(period_ms);
                            if now >= end || elapsed_ms >= 48 {
                                let from = now.saturating_sub(elapsed_ms).max(start);
                                let span = end.min(now).saturating_sub(from);
                                if span > 0 {
                                    self.apply_generic_modify_health(key, node, Some(span))?;
                                }
                                if now >= end {
                                    self.post(id, Event::Finish(raw))?;
                                }
                                continue;
                            }
                        }
                        // Retail continuous beams (Winston Tesla, Zarya, Symmetra, Moira)
                        // settle at 20 Hz (~48 ms) rather than flooding 62.5 Hz hit notices.
                        if elapsed_ms < 48 {
                            if let Some(last) = self
                                .machine
                                .ticking
                                .get_mut(&id)
                                .and_then(|states| states.get_mut(&raw))
                            {
                                *last = now.saturating_sub(elapsed_ms);
                            }
                            continue;
                        }
                        self.apply_generic_modify_health(key, node, Some(elapsed_ms))?;
                    }
                    Some(StateKind::GenericModifyHealth { on_enter: true, .. }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("generic modify health state");
                        let applied = self.apply_generic_modify_health_on_enter(key, node)?;
                        if field(&node.fields, "m_8B707686").as_u64() == Some(1)
                            || (applied && node.links("m_onFinishedPlug").next().is_some())
                        {
                            self.post(id, Event::Finish(raw))?;
                        }
                    }
                    Some(StateKind::GenericContactSweep) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("generic contact sweep state");
                        self.refresh_generic_contact_sweep(key, node)?;
                    }
                    Some(StateKind::TargetAura { .. }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("target aura state");
                        self.refresh_target_aura(key, node, elapsed_ms)?;
                    }
                    Some(StateKind::ConstantAccel) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("constant accel state");
                        self.tick_constant_accel(key, node, elapsed_ms)?;
                    }
                    Some(StateKind::WallClimb) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("wall climb state");
                        if node.class == "STU_798B41F4"
                            && configured(node, "m_BA4F8248")
                            && configured(node, "m_24680BA9")
                        {
                            self.tick_wall_ride_legacy(key, node, elapsed_ms)?;
                        } else {
                            self.tick_wall_climb(key, node)?;
                        }
                    }
                    Some(StateKind::Grapple) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("grapple state");
                        self.tick_grapple(key, node, elapsed_ms)?;
                    }
                    Some(StateKind::FilterArray) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("filter array state");
                        self.refresh_filter_array(key, node)?;
                    }
                    Some(StateKind::RecallHistory) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("recall history state");
                        self.tick_recall_history(key, node)?;
                    }
                    Some(StateKind::BallRoll { fireball }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("ball roll state");
                        let site = self.site(id, node);
                        let min_speed = self
                            .evaluate(id, node, field(&node.fields, "m_2A9D4545"), None)
                            .and_then(|v| {
                                let f = script_expr::to_float(&v);
                                (f.is_finite() && f > 0.0).then_some(f)
                            })
                            .unwrap_or(5.0);
                        let touching = self
                            .world
                            .movement_sample(site)
                            .is_some_and(|sample| (sample.flags & 0x20) != 0);
                        let speed = match self.world.entity_velocity(site.entity) {
                            script_expr::VelocityQuery::Present(v) => v[0].hypot(v[2]),
                            _ => 0.0,
                        };
                        let wall_hit = touching && speed >= min_speed;
                        if wall_hit && !fireball {
                            if let Some(state) = self.state_mut(key) {
                                state.kind = StateKind::BallRoll { fireball: true };
                            }
                            self.follow(id, node, "m_3AF0D54C", Some(key), 0)?;
                        } else if !touching && fireball {
                            if let Some(state) = self.state_mut(key) {
                                state.kind = StateKind::BallRoll { fireball: false };
                            }
                        }
                    }
                    Some(StateKind::HitTracker { .. }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("hit tracker state");
                        self.tick_hit_tracker(key, node)?;
                    }
                    Some(StateKind::RayCast) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("ray cast state");
                        self.refresh_ray_cast(key, node)?;
                    }
                    Some(StateKind::EntityAttach { target }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("entity attach state");
                        self.tick_entity_attach(key, node, target)?;
                    }
                    Some(StateKind::KinematicsControl { mode }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("kinematics control state");
                        self.tick_kinematics_control(key, node, mode)?;
                    }
                    Some(StateKind::EntityStatus { mode }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("entity status state");
                        self.begin_entity_status(key, node, mode)?;
                    }
                    Some(StateKind::PlacementCast { .. }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("placement cast state");
                        self.refresh_placement_cast(key, node)?;
                    }
                    Some(StateKind::ProximityTrigger { .. }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("proximity trigger state");
                        self.tick_proximity_trigger(key, node)?;
                    }
                    Some(StateKind::PlacementSelector { .. }) => {
                        self.tick_placement_selector(key)?
                    }
                    Some(StateKind::ForCode) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("for-code state");
                        self.publish_for_code(key, node)?;
                    }
                    Some(StateKind::TrackedTargets) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("tracked target state");
                        self.refresh_tracked_targets(key, node)?;
                    }
                    Some(StateKind::GenericTrackedTargets) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("generic tracked target state");
                        self.refresh_generic_tracked_targets(key, node)?;
                        if self.should_try_tracked_targets_transition(key, node) {
                            self.try_complete(key, node, 0)?;
                        }
                    }
                    Some(StateKind::ViewTargets { next_sample })
                        if self.machine.frame >= next_sample =>
                    {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("view tracker state");
                        if self.sample_view_targets(key, node)? {
                            self.try_complete(key, node, 0)?;
                        }
                    }
                    Some(StateKind::DeadeyeEffects) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("Deadeye effect state");
                        self.refresh_deadeye_effects(key, node)?;
                    }
                    Some(StateKind::ExplosionContact) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("contact state");
                        self.refresh_contact(key, node)?;
                    }
                    Some(StateKind::AiBehavior { record: Some(_) }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("AI behavior state");
                        self.update_ai_behavior(key, node)?;
                    }
                    Some(StateKind::Ability { .. }) => self.activate_ability(key, 0)?,
                    Some(StateKind::ChaseVar) => self.tick_chase(key)?,
                    Some(StateKind::Watch) => self.check_watch(key)?,
                    Some(StateKind::Observe { sampled_frame })
                        if sampled_frame < self.machine.frame =>
                    {
                        samples_queued |= self.sample_observed_value(key)?;
                    }
                    Some(StateKind::TrackEntities { sampled_frame })
                        if sampled_frame < self.machine.frame =>
                    {
                        self.sample_target_children(key)?;
                    }
                    Some(StateKind::PersistentMessageSend) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("persistent sender");
                        self.refresh_persistent_sender(key, node)?;
                    }
                    Some(StateKind::PersistentReceive { .. }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("persistent receiver");
                        self.refresh_persistent_receiver(key, node, false, 0)?;
                    }
                    Some(StateKind::LivingBodyArray) => self.refresh_living_body_array(key)?,
                    Some(StateKind::AiFacing(Some(record))) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("AI facing state");
                        self.update_ai_facing(key, node, Some(record))?;
                    }
                    Some(StateKind::Wait) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("elapsed wait");
                        self.check_elapsed_wait(key, node)?;
                    }
                    Some(StateKind::WaitFrames { target }) if target <= self.machine.frame => {
                        self.post(id, Event::Finish(raw))?;
                    }
                    Some(StateKind::Registered { .. }) => {
                        let node = self
                            .graph(id)
                            .state(usize::from(raw))
                            .expect("registered state");
                        if node.class == "STU_9935FBC8" {
                            let site = self.site(id, node);
                            if self.world.admits_generic_player_runtime(site)
                                && field(&node.fields, "m_A53161C8").is_null()
                                && !field(&node.fields, "m_AB37A892").is_null()
                            {
                                let deg = match self.evaluate_at_with_initial(
                                    site,
                                    field(&node.fields, "m_AB37A892"),
                                    None,
                                    Value::Float(0.0),
                                ) {
                                    Some(Value::Integer(v)) => v as f64,
                                    Some(Value::Float(v)) if v.is_finite() => v,
                                    _ => 0.0,
                                };
                                self.world.set_pitch_lock(site, Some(deg));
                            }
                        }
                    }
                    _ => (),
                }
            }
        }
        Ok(samples_queued)
    }

    pub(in crate::script_init) fn clear_tick(&mut self, key: StateKey) {
        if let Some(states) = self.machine.ticking.get_mut(&key.instance) {
            states.shift_remove(&key.raw);
            if states.is_empty() {
                self.machine.ticking.remove(&key.instance);
            }
        }
    }

    pub(in crate::script_init) fn arm_wait(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let death_generation = match self.origin {
            crate::script_runtime::DispatchOrigin::BodyDeath(generation) => Some(generation),
            _ => None,
        };
        if let Some(state) = self.state_mut(key) {
            state.death_generation = death_generation;
        }
        if configured(node, "m_BF1A93B0") {
            self.register_tick(key, self.machine.now_ms);
            return self.check_elapsed_wait(key, node);
        }
        let Some(milliseconds) = self.wait_milliseconds(key, node, false) else {
            return Ok(());
        };
        if milliseconds <= 0.0 {
            self.post(id, Event::Finish(key.raw))
        } else {
            self.post_after(id, milliseconds as u64, Event::Timer(key.raw, 1))
        }
    }

    pub(in crate::script_init) fn check_elapsed_wait(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let Some(milliseconds) = self.wait_milliseconds(key, node, true) else {
            return Ok(());
        };
        let wait = self.state(key).expect("active wait");
        let start = wait.start_ms;
        let death_generation = wait.death_generation;
        if self.machine.now_ms.saturating_sub(start) >= milliseconds as u64 {
            if let Some(generation) = death_generation {
                self.machine.queues.push_with_origin(
                    key.instance,
                    self.machine.now_ms,
                    Event::Finish(key.raw),
                    crate::script_runtime::DispatchOrigin::BodyDeath(generation),
                )?;
            } else {
                self.post(key.instance, Event::Finish(key.raw))?;
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn wait_milliseconds(
        &mut self,
        key: StateKey,
        node: &Node,
        dynamic: bool,
    ) -> Option<f32> {
        let value = self.evaluate(
            key.instance,
            node,
            field(&node.fields, "m_timeout"),
            (!dynamic).then_some(key),
        )?;
        let milliseconds = ((script_expr::to_float(&value) * 1000.0) as f32).round();
        if milliseconds.is_finite()
            && (!dynamic
                || (matches!(value, Value::Integer(_) | Value::Float(_))
                    && f64::from(milliseconds) < u64::MAX as f64))
        {
            return Some(milliseconds);
        }
        self.report(
            self.site(key.instance, node),
            Issue::UnsupportedField("Wait timeout"),
        );
        None
    }

    pub(in crate::script_init) fn arm_parent_owned_duration(
        &mut self,
        key: StateKey,
        node: &Node,
        duration: &Json,
    ) -> Result<(), InitFault> {
        let Some(Value::Float(seconds)) = self.evaluate(key.instance, node, duration, None) else {
            return Ok(());
        };
        let milliseconds = ((seconds * 1000.0) as f32).round().max(0.0);
        if f64::from(milliseconds) >= u64::MAX as f64 {
            self.report(
                self.site(key.instance, node),
                Issue::UnsupportedField("parent-owned graph duration"),
            );
            return Ok(());
        }
        self.post_after(key.instance, milliseconds as u64, Event::Timer(key.raw, 1))
    }

    pub(in crate::script_init) fn resolve_anim_key(
        &mut self,
        id: u16,
        node: &Node,
    ) -> Option<(u64, u64, u64)> {
        let alias_field = field(&node.fields, "m_11E0A658");
        let alias = if alias_field.is_null() {
            return None;
        } else {
            match self.evaluate(id, node, alias_field, None)? {
                Value::Asset(guid) => guid,
                Value::Integer(0) | Value::Null => 0,
                Value::Float(0.0) => 0,
                _ => return None,
            }
        };
        if alias == 0 {
            return Some((0, 0, 0));
        }
        let category = match field(&node.fields, "m_22326315") {
            field if field.is_null() => 0,
            field => match self.evaluate(id, node, field, None)? {
                Value::Asset(guid) => guid,
                _ => 0,
            },
        };
        let mut blend_tree = 0u64;
        if let Some(instance) = self.machine.snapshot.instances.get(&id) {
            let active_trees: Vec<(u16, &Node)> = instance
                .states
                .iter()
                .filter_map(|(&raw, state)| {
                    if !state.active || state.ending {
                        return None;
                    }
                    let candidate = self.graph(id).state(usize::from(raw))?;
                    (candidate.class == "STU_A875CA49").then_some((raw, candidate))
                })
                .collect();
            if let Some((_, tree_node)) = active_trees.last() {
                if let Some(Value::Asset(guid)) =
                    self.evaluate(id, tree_node, field(&tree_node.fields, "m_65D335ED"), None)
                {
                    blend_tree = guid;
                }
            }
        }
        Some((blend_tree, alias, category))
    }

    pub(in crate::script_init) fn arm_animation(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let looping = field(&node.fields, "m_37EE887D");
        if !looping.is_null() {
            if let Some(value) = self.evaluate(id, node, looping, None) {
                if truthy(&value) {
                    return Ok(());
                }
            } else {
                return Ok(());
            }
        }
        let duration_field = field(&node.fields, "m_86701C3E");
        let mut authored_seconds = if duration_field.is_null() {
            None
        } else {
            let Some(seconds) = self.evaluate(id, node, duration_field, None) else {
                return Ok(());
            };
            Some(script_expr::to_float(&seconds))
        };
        if authored_seconds.is_none_or(|s| s < f64::from(f32::from_bits(0x38FA_0000))) {
            if let Some((blend_tree, alias, category)) = self.resolve_anim_key(id, node) {
                let site = self.site(id, node);
                if let Some(resolved) = self
                    .world
                    .animation_duration(site, blend_tree, alias, category)
                {
                    let speed_field = field(&node.fields, "m_speedScalar");
                    let scalar = if speed_field.is_null() {
                        1.0
                    } else {
                        let Some(val) = self.evaluate(id, node, speed_field, None) else {
                            return Ok(());
                        };
                        script_expr::to_float(&val)
                    };
                    let seconds = if scalar > 0.0 {
                        resolved / scalar
                    } else {
                        resolved
                    };
                    authored_seconds = Some(f64::from(seconds as f32));
                }
            }
        }
        if authored_seconds.is_none()
            && !looping.is_null()
            && self
                .world
                .admits_generic_player_runtime(self.site(id, node))
            && (!is_unlinked_plug(&node.fields, "m_onEndPlug", "STUStatescriptOutputPlug")
                || !is_unlinked_plug(&node.fields, "m_onFinishedPlug", "STUStatescriptOutputPlug"))
        {
            // Non-looping transition clips with an explicit end/finished link
            // (e.g. Wrecking Ball 0x1203:Anim_41 -> looping Anim_40) need a
            // fallback finish duration when no anim_timing_174.json table is
            // present; otherwise the server keeps the one-shot active forever
            // and the client reverts to idle pose when the clip finishes.
            authored_seconds = Some(0.4);
        }
        let Some(seconds) = authored_seconds else {
            let client_removes_animation = field(&node.fields, "m_154DBA91")["$"]
                == "STUConfigVarBool"
                && (field(&node.fields, "m_154DBA91")["m_value"].as_u64() == Some(1)
                    || field(&node.fields, "m_154DBA91")["m_value"].as_bool() == Some(true))
                && is_unlinked_plug(&node.fields, "m_onEndPlug", "STUStatescriptOutputPlug");
            // Without m_playOverDuration the length is the animation asset's,
            // which the reference does not know either: it arms no timer and
            // no finish, so the state stays on until a transition or its
            // parent ends it. Accept the untimed idle shape and literal
            // client-removed animations when they have no timer links.
            if (!field(&node.fields, "m_154DBA91").is_null()
                && !client_removes_animation
                && !self
                    .world
                    .admits_generic_player_runtime(self.site(id, node)))
                || !is_unlinked_plug(&node.fields, "m_A3B86BB0", "STUStatescriptOutputPlug")
                || !is_unlinked_plug(&node.fields, "m_onFinishedPlug", "STUStatescriptOutputPlug")
            {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("animation asset duration"),
                );
            }
            return Ok(());
        };
        let delay = ((seconds * 1000.0) as f32).round();
        if !delay.is_finite() {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("animation duration"),
            );
            return Ok(());
        }
        let removes_self = field(&node.fields, "m_154DBA91");
        if !removes_self.is_null() && self.evaluate(id, node, removes_self, None).is_none() {
            return Ok(());
        }
        let delay_ms = delay.max(0.0) as u64;
        self.post_after(id, delay_ms, Event::Timer(key.raw, 1))?;
        if self
            .world
            .native_model_animation_lifecycle(self.site(id, node))
        {
            let hold = field(&node.fields, "m_2DEAE6A9");
            if !hold.is_null()
                && self
                    .evaluate(id, node, hold, None)
                    .is_some_and(|value| truthy(&value))
            {
                return Ok(());
            }
        }
        self.post_after(id, delay_ms, Event::Finish(key.raw))?;
        Ok(())
    }

    pub(in crate::script_init) fn arm_frame_wait(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let Some(value) = self.evaluate(id, node, field(&node.fields, "m_3016B9A1"), None) else {
            return Ok(());
        };
        let count = script_expr::to_int(&value, 0) as u32;
        let target = self.machine.frame.wrapping_add(count);
        self.state_mut(key).expect("active frame wait").kind = StateKind::WaitFrames { target };
        self.register_tick(key, self.machine.now_ms);
        if target <= self.machine.frame {
            self.post(id, Event::Finish(key.raw))
        } else {
            Ok(())
        }
    }

    pub(in crate::script_init) fn stamp_cinematic_time_scale(
        &mut self,
        key: StateKey,
        node: &Node,
    ) {
        let Some(delay) =
            self.evaluate(key.instance, node, field(&node.fields, "m_17D12F6B"), None)
        else {
            return;
        };
        let delay = script_expr::to_int(&delay, 0).max(0) as u32;
        let boundary_frame = self.machine.frame.wrapping_add(delay);
        self.state_mut(key)
            .expect("cinematic time scale state")
            .kind = StateKind::CinematicTimeScale { boundary_frame };
    }

    pub(in crate::script_init) fn arm_phase_transition(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let mut durations = [0; 3];
        for (duration, name) in durations
            .iter_mut()
            .zip(["m_AD8C28BA", "m_C69C2A73", "m_D7ED647E"])
        {
            let Some(value) = self
                .evaluate(key.instance, node, field(&node.fields, name), None)
                .and_then(pool_number)
                .filter(|value| *value >= 0.0 && *value < 2_147_483.0)
            else {
                self.report(
                    self.site(key.instance, node),
                    Issue::UnsupportedField("phase transition duration"),
                );
                return Ok(());
            };
            *duration = (value * 1000.0).round() as u64;
        }
        let [enter, hold, exit] = durations;
        self.post_after(key.instance, enter, Event::Timer(key.raw, 1))?;
        self.post_after(key.instance, enter + hold + exit, Event::Abort(key.raw))
    }

    pub(in crate::script_init) fn timer(
        &mut self,
        key: StateKey,
        parameter: u16,
    ) -> Result<(), InitFault> {
        let Some(state) = self.state(key).filter(|state| state.active) else {
            return Ok(());
        };
        let kind = state.kind;
        if matches!(kind, StateKind::StaticTrace { .. }) && parameter == 1 {
            return self.tick_static_trace(key);
        }
        if let StateKind::Interval {
            period_frames,
            next_frame: Some(next),
        } = kind
        {
            if parameter == 1 && next <= self.machine.frame {
                self.fire_interval(key, period_frames, next)?;
            }
            return Ok(());
        }
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("active timer state");
        if parameter == 1
            && (matches!(
                kind,
                StateKind::Wait | StateKind::RecallRewind | StateKind::FieldDrivenState
            ) || (matches!(
                kind,
                StateKind::Plain
                    | StateKind::EntityStatus { .. }
                    | StateKind::UxPresenter
                    | StateKind::AiTactic
                    | StateKind::SyncVars
                    | StateKind::HeroOverride
                    | StateKind::SpatialQuery
            ) && (parent_owned_graph_duration(node).is_some()
                || crate::script_init::shapes::timed_position_duration(node).is_some())))
        {
            self.post(key.instance, Event::Finish(key.raw))?;
        }
        if kind == StateKind::VoiceStimulus {
            return self.voice_timer(key, node, parameter);
        }
        if kind == StateKind::Defer && parameter == 1 {
            self.follow(key.instance, node, "m_FD0C0646", Some(key), 0)?;
            if self.state(key).is_some_and(|state| state.active) {
                self.follow(key.instance, node, "m_8E484B2E", Some(key), 0)?;
            }
            return Ok(());
        }
        if matches!(kind, StateKind::LogicalButton { .. })
            && parameter == 1
            && !self.button_held(key, node)
        {
            self.set_button_down(key, node, false, 0)?;
        }
        if kind == StateKind::PhaseTransition && parameter == 1 {
            self.follow(key.instance, node, "m_82A8A67E", Some(key), 0)?;
        }
        if kind == StateKind::Anim && parameter == 1 {
            self.follow(key.instance, node, "m_A3B86BB0", Some(key), 0)?;
        }
        if let StateKind::BossIntroVoice(cue) = kind {
            if parameter == 1 {
                let site = self.site(key.instance, node);
                if let Some(duration_ms) = self.world.play_boss_intro_voice(site, cue) {
                    self.post_after(key.instance, duration_ms, Event::Finish(key.raw))?;
                } else {
                    self.report(site, Issue::UnsupportedField("Boss intro voice service"));
                }
            }
        }
        if kind == StateKind::VictoryVoice && parameter == 1 {
            let site = self.site(key.instance, node);
            if let Some(actor) =
                self.evaluate(key.instance, node, field(&node.fields, "m_8C8C5285"), None)
            {
                if let Some(duration_ms) = self.world.play_victory_voice(site, &actor) {
                    self.post_after(key.instance, duration_ms, Event::Finish(key.raw))?;
                } else {
                    self.report(site, Issue::UnsupportedField("victory voice service"));
                }
            }
        }
        if let StateKind::GateVoice(stimulus) = kind {
            if parameter == 1 {
                let attacker = field(&node.fields, "m_8C8C5285");
                let attacker = if attacker.is_null() {
                    None
                } else {
                    match self.evaluate(key.instance, node, attacker, None) {
                        Some(Value::Entity(entity)) => Some(entity),
                        _ => None,
                    }
                };
                let site = self.site(key.instance, node);
                if let Some(duration_ms) = self.world.play_gate_voice(site, stimulus, attacker) {
                    self.post_after(key.instance, duration_ms, Event::Finish(key.raw))?;
                } else {
                    self.report(site, Issue::UnsupportedField("gate voice service"));
                }
            }
        }
        if let StateKind::DelayedSwitch { current, undecided } = kind {
            let branch = match parameter {
                SWITCH_TO_TRUE => Some(true),
                SWITCH_TO_FALSE => Some(false),
                _ => None,
            };
            if let Some(branch) = branch {
                self.state_mut(key)
                    .expect("active delayed switch")
                    .delayed_timers[usize::from(branch)] = false;
                if undecided || current != branch {
                    self.set_delayed_branch(key, node, branch, 0)?;
                }
            }
        }
        if matches!(kind, StateKind::Ability { .. }) && matches!(parameter, 1 | 2) {
            self.activate_ability(key, 0)?;
        }
        if matches!(kind, StateKind::WeaponVolley { .. }) {
            match parameter {
                1 => {
                    self.follow(key.instance, node, "m_onMinShotsPlug", Some(key), 0)?;
                }
                2 => self.post(key.instance, Event::Finish(key.raw))?,
                _ => (),
            }
        }
        self.try_complete(key, node, 0)
    }

    pub(in crate::script_init) fn spawn_child(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<Option<u16>, InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let Some(guid) = node.subscript_graph_asset() else {
            self.report(site, Issue::InvalidSubScript);
            return Ok(None);
        };
        let graph = u32::from(guid as u16);
        if self.graphs.graph(graph).is_none() {
            self.report(site, Issue::MissingGraph(graph));
            return Ok(None);
        }
        let mut vars = Variables::new();
        let mut entity_vars = Variables::new();
        let schema = node.field("m_36F7B64C.m_36F7B64C").unwrap_or(&Json::Null);
        if node.class == "STU_37D754C8" && !field(schema, "m_17BB822A").is_null() {
            if field(schema, "$").as_str() != Some("STU_29C4C486")
                || !field(schema, "m_CB2634D7").is_null()
                || field(schema, "m_75408640").as_u64() != Some(0)
                || !field(schema, "m_17BB822A").is_array()
            {
                self.report(site, Issue::UnsupportedField("subscript schema override"));
                return Ok(None);
            }
            for row in array_field(schema, "m_17BB822A") {
                self.spend("subscript schema override")?;
                let identifier = asset_guid(field(row, "m_0D09D2D9")).filter(|id| {
                    id >> 48 == 0x0d80
                        && (*id as u16) != 0
                        && field(row, "$").as_str() == Some("STU_6364CD4F")
                });
                let Some(identifier) = identifier else {
                    self.report(site, Issue::UnsupportedField("subscript schema override"));
                    return Ok(None);
                };
                let Some(value) = self.evaluate(id, node, field(row, "m_value"), None) else {
                    return Ok(None);
                };
                vars.insert(u32::from(identifier as u16), value);
            }
        }
        for item in array_field(&node.fields, "m_89402D74") {
            if !item.is_object() {
                continue;
            }
            let target = match script_expr::lvalue(field(item, "m_out_Var")) {
                Ok(Some(target)) => target,
                Ok(None) => continue,
                Err(error) => {
                    self.report(site, Issue::Expression(error));
                    return Ok(None);
                }
            };
            let config = field(item, "m_value");
            let value = self.assignment_value(id, node, config, Value::Null)?;
            let Some(value) = value else {
                return Ok(None);
            };
            match target.scope {
                Scope::Instance => vars.insert(target.id, value),
                Scope::Entity => entity_vars.insert(target.id, value),
            };
        }
        let scope = self.instance_scope(id);
        let child = self.machine.next_instance_id(scope.is_isolated())?;
        if self.create(
            child,
            graph,
            Some((id, key.raw)),
            vars,
            Startup::Ordinary,
            scope,
        )? {
            // The reference sets child binding bases directly before Entry.
            self.machine.snapshot.variables.extend(entity_vars);
            return Ok(Some(child));
        }
        Ok(None)
    }

    pub(in crate::script_init) fn try_complete(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        for (index, _) in array_field(&node.fields, "m_transitionPlug")
            .iter()
            .enumerate()
        {
            if self.follow(
                key.instance,
                node,
                &format!("m_transitionPlug[{index}]"),
                Some(key),
                depth,
            )? {
                self.post(key.instance, Event::Abort(key.raw))?;
                break;
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn changed(&mut self, key: StateKey) -> Result<(), InitFault> {
        if let Some(kind) = self
            .state(key)
            .filter(|state| state.active)
            .map(|state| state.kind)
        {
            if matches!(
                kind,
                StateKind::PersistentMessageSend | StateKind::PersistentReceive { .. }
            ) {
                self.state_mut(key)
                    .expect("active message State")
                    .pending_change = false;
                let node = self
                    .graph(key.instance)
                    .state(usize::from(key.raw))
                    .expect("message State");
                return if kind == StateKind::PersistentMessageSend {
                    self.refresh_persistent_sender(key, node)
                } else {
                    self.refresh_persistent_receiver(key, node, false, 0)
                };
            }
        }
        if let Some(state) = self.state_mut(key) {
            state.pending_change = false;
            if state.active && matches!(state.kind, StateKind::Switch { .. }) {
                self.post(key.instance, Event::Reevaluate(key.raw))?;
            } else if state.active
                && !state.pending_timer
                && matches!(
                    state.kind,
                    StateKind::BooleanSwitch(_)
                        | StateKind::DelayedSwitch { .. }
                        | StateKind::AiBehavior { record: Some(_) }
                )
            {
                state.pending_timer = true;
                self.post(key.instance, Event::Reevaluate(key.raw))?;
            } else if state.active && matches!(state.kind, StateKind::Stack { .. }) {
                self.update_stack(key)?;
            } else if state.active && state.kind == StateKind::AiControlSetting {
                let node = self
                    .graph(key.instance)
                    .state(usize::from(key.raw))
                    .expect("AI control setting state");
                self.update_ai_control_setting(key, node);
            } else if state.active && state.kind == StateKind::MovementMod {
                let node = self
                    .graph(key.instance)
                    .state(usize::from(key.raw))
                    .expect("movement modifier");
                self.refresh_movement_modifier(key, node)?;
            } else if state.active && matches!(state.kind, StateKind::LogicalButton { .. }) {
                let node = self
                    .graph(key.instance)
                    .state(usize::from(key.raw))
                    .expect("logical button state");
                self.refresh_logical_button_binding(key, node)?;
            } else if state.active && state.kind == StateKind::ExplosionContact {
                let node = self
                    .graph(key.instance)
                    .state(usize::from(key.raw))
                    .expect("contact state");
                self.refresh_contact(key, node)?;
            } else if state.active && state.kind == StateKind::PhaseScriptList {
                let node = self
                    .graph(key.instance)
                    .state(usize::from(key.raw))
                    .expect("phase script list");
                self.refresh_phase_scripts(key, node)?;
            } else if state.active && state.kind == StateKind::Watch {
                self.check_watch(key)?;
            } else if state.active && state.kind == StateKind::LivingBodyArray {
                self.refresh_living_body_array(key)?;
            } else if state.active && matches!(state.kind, StateKind::HealthPool { pool: Some(_) })
            {
                let node = self
                    .graph(key.instance)
                    .state(usize::from(key.raw))
                    .expect("active health pool");
                let site = self.site(key.instance, node);
                if !self.world.admits_generic_player_runtime(site) {
                    self.report(
                        site,
                        Issue::UnsupportedField("changing health pool capacity"),
                    );
                }
            }
        }
        if let Some(state) = self.state(key).filter(|state| state.active) {
            let graph = self.graph(key.instance);
            if let Some(node) = graph.state(usize::from(key.raw)) {
                if state.kind == StateKind::Anim
                    || !array_field(&node.fields, "m_transitionPlug").is_empty()
                {
                    self.try_complete(key, node, 0)?;
                }
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn schedule_interval(
        &mut self,
        key: StateKey,
        next_frame: Option<u32>,
    ) -> Result<(), InitFault> {
        if let Some(next) = next_frame {
            let delay = frame_start(next).saturating_sub(self.machine.now_ms);
            self.post_after(key.instance, delay, Event::Timer(key.raw, 1))?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn fire_interval(
        &mut self,
        key: StateKey,
        period_frames: NonZeroU32,
        scheduled_frame: u32,
    ) -> Result<(), InitFault> {
        let period = period_frames.get();
        let frame = self.machine.frame;
        // Drop missed pulses while keeping the original cadence.
        let next_frame = frame.checked_add(period - (frame - scheduled_frame) % period);
        self.state_mut(key).expect("active interval").kind = StateKind::Interval {
            period_frames,
            next_frame,
        };
        self.schedule_interval(key, next_frame)?;

        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("interval state");
        self.follow(key.instance, node, "on_interval", Some(key), 0)?;
        if self
            .state(key)
            .is_some_and(|state| state.active && !state.ending)
        {
            self.try_complete(key, node, 0)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn sample_observed_value(
        &mut self,
        key: StateKey,
    ) -> Result<bool, InitFault> {
        let id = key.instance;
        let frame = self.machine.frame;
        let Some(node) = self.graph(id).state(usize::from(key.raw)) else {
            return Ok(false);
        };
        let Some(state) = self
            .state_mut(key)
            .filter(|state| state.active && !state.ending)
        else {
            return Ok(false);
        };
        let activation = state.activation;
        state.kind = StateKind::Observe {
            sampled_frame: frame,
        };
        let site = self.site(id, node);
        let value = match self.observation_result(site, field(&node.fields, "value")) {
            ObservationResult::Value(value) => value,
            ObservationResult::Unavailable => {
                let has_hook = node
                    .field("on_unavailable")
                    .is_some_and(|plug| !plug.is_null());
                if has_hook
                    && self.state(key).is_some_and(|state| {
                        state.active && !state.ending && state.activation == activation
                    })
                {
                    self.post(
                        id,
                        Event::ObserveSample {
                            raw: key.raw,
                            activation,
                            frame,
                            available: false,
                        },
                    )?;
                    return Ok(true);
                }
                return Ok(false);
            }
            ObservationResult::Invalid => return Ok(false),
        };
        let Some(state) = self
            .state_mut(key)
            .filter(|state| state.active && !state.ending && state.activation == activation)
        else {
            return Ok(false);
        };
        let changed = state.watch_seen.as_ref() != Some(&value);
        let on_sample = node.field("on_sample").is_some_and(|plug| !plug.is_null());
        if !changed && !on_sample {
            return Ok(false);
        }
        let target = match script_expr::lvalue(field(&node.fields, "output")) {
            Ok(Some(target)) => target,
            Ok(None) => {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("observe output"),
                );
                return Ok(false);
            }
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return Ok(false);
            }
        };
        state.watch_seen = Some(value.clone());
        let output = source_key(id, target);
        self.write(output, value)?;
        if changed
            && configured(node, "on_change")
            && self.is_current_observation(key, activation, frame)
        {
            self.run_observation_callback(
                ObservedSample {
                    source: key,
                    activation,
                    frame,
                    input: Some((output, self.machine.value(output, None))),
                },
                node,
                "on_change",
            )?;
        }
        if !self
            .state(key)
            .is_some_and(|state| state.active && !state.ending && state.activation == activation)
        {
            return Ok(false);
        }
        if on_sample {
            self.post(
                id,
                Event::ObserveSample {
                    raw: key.raw,
                    activation,
                    frame,
                    available: true,
                },
            )?;
            return Ok(true);
        }
        self.try_complete(key, node, 0)?;
        Ok(false)
    }

    pub(in crate::script_init) fn deliver_observed_sample(
        &mut self,
        key: StateKey,
        activation: u16,
        frame: u32,
        available: bool,
    ) -> Result<(), InitFault> {
        if !self.is_current_observation(key, activation, frame) {
            return Ok(());
        }
        let activation_is_live = |vm: &Self| {
            vm.state(key).is_some_and(|state| {
                state.active && !state.ending && state.activation == activation
            })
        };
        let Some(node) = self.graph(key.instance).state(usize::from(key.raw)) else {
            return Ok(());
        };
        if available {
            let Some(sample) = self.state(key).and_then(|state| state.watch_seen.clone()) else {
                return Ok(());
            };
            let Ok(Some(output)) = script_expr::lvalue(field(&node.fields, "output")) else {
                return Ok(());
            };
            let output = source_key(key.instance, output);
            // Other ticks and earlier plugs may have reused the output before
            // this callback reached the queue. Publish the sample through the
            // ordinary write path so existing bindings keep their priority.
            let mut visible = same(&self.machine.value(output, None), &sample);
            if !visible && !same(&stored(&self.machine.snapshot, output), &sample) {
                self.write(output, sample.clone())?;
                if !activation_is_live(self) {
                    return Ok(());
                }
                visible = same(&self.machine.value(output, None), &sample);
            }
            if visible {
                self.run_observation_callback(
                    ObservedSample {
                        source: key,
                        activation,
                        frame,
                        input: Some((output, sample)),
                    },
                    node,
                    "on_sample",
                )?;
            } else {
                self.report(self.site(key.instance, node), Issue::ObservationUnavailable);
            }
        } else {
            self.run_observation_callback(
                ObservedSample {
                    source: key,
                    activation,
                    frame,
                    input: None,
                },
                node,
                "on_unavailable",
            )?;
        }
        if activation_is_live(self) {
            self.try_complete(key, node, 0)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn is_current_observation(
        &self,
        source: StateKey,
        activation: u16,
        frame: u32,
    ) -> bool {
        frame == self.machine.frame
            && self.state(source).is_some_and(|state| {
                state.active
                    && !state.ending
                    && state.activation == activation
                    && state.kind
                        == StateKind::Observe {
                            sampled_frame: frame,
                        }
            })
    }

    pub(in crate::script_init) fn run_observation_callback(
        &mut self,
        sample: ObservedSample,
        node: &Node,
        path: &str,
    ) -> Result<(), InitFault> {
        let source = sample.source;
        self.with_observation_input(
            Some(ObservationInput {
                sample: Arc::new(sample),
                on_unavailable: UnavailableSample::CancelStart,
            }),
            |vm| {
                vm.follow(source.instance, node, path, Some(source), 0)
                    .map(|_| ())
            },
        )
    }

    pub(in crate::script_init) fn with_observation_input(
        &mut self,
        input: Option<ObservationInput>,
        run: impl FnOnce(&mut Self) -> Result<(), InitFault>,
    ) -> Result<(), InitFault> {
        let previous = std::mem::replace(&mut self.observed_input, input);
        let result = run(self);
        self.observed_input = previous;
        result
    }

    pub(in crate::script_init) fn resume_observed(
        &mut self,
        input: ObservationInput,
        run: impl FnOnce(&mut Self) -> Result<(), InitFault>,
    ) -> Result<(), InitFault> {
        if self.observation_input_available(&input.sample) {
            self.with_observation_input(Some(input), run)
        } else if input.on_unavailable == UnavailableSample::ReadCurrent {
            self.with_observation_input(None, run)
        } else {
            Ok(())
        }
    }

    pub(in crate::script_init) fn observation_input_available(
        &mut self,
        sample: &ObservedSample,
    ) -> bool {
        if !self.is_current_observation(sample.source, sample.activation, sample.frame) {
            return false;
        }
        if sample.input.as_ref().is_some_and(|(output, value)| {
            self.machine
                .links
                .get(output)
                .is_some_and(|entries| !entries.is_empty())
                && !same(&self.machine.value(*output, None), value)
        }) {
            let source = sample.source;
            if let Some(node) = self.graph(source.instance).state(usize::from(source.raw)) {
                self.report(
                    self.site(source.instance, node),
                    Issue::ObservationUnavailable,
                );
            }
            return false;
        }
        true
    }

    pub(in crate::script_init) fn observation_value(
        &mut self,
        site: Site,
        value: &Json,
    ) -> Option<Value> {
        match self.observation_result(site, value) {
            ObservationResult::Value(value) => Some(value),
            ObservationResult::Unavailable | ObservationResult::Invalid => None,
        }
    }

    pub(in crate::script_init) fn observation_result(
        &mut self,
        site: Site,
        value: &Json,
    ) -> ObservationResult {
        match self.evaluate_with_context(site, value, None, Value::Null, false) {
            Ok(value) => ObservationResult::Value(value),
            Err(
                script_expr::EvalError::UnavailableEntityPosition(_)
                | script_expr::EvalError::UnavailableEntityDirection(_)
                | script_expr::EvalError::UnavailableBodyEyePosition(_)
                | script_expr::EvalError::UnavailableBodyBone { .. }
                | script_expr::EvalError::UnavailableEntityVariable { .. }
                | script_expr::EvalError::UnavailableSpatialCandidates
                | script_expr::EvalError::UnavailableSpatialVisibility
                | script_expr::EvalError::UnavailableSpatialRayCast
                | script_expr::EvalError::UnavailableRoomEntityFacts,
            ) => {
                // A later sample can succeed as the scene updates.
                self.report(site, Issue::ObservationUnavailable);
                ObservationResult::Unavailable
            }
            Err(error) => {
                self.report(site, Issue::Expression(error));
                ObservationResult::Invalid
            }
        }
    }
}
