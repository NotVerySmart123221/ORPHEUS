//! StateScript watch/switch re-evaluation, state registration links, and teardown.

use serde_json::Value as Json;

use crate::{
    script_expr::{self, equal, truthy},
    script_graph::Node,
    script_wire::Value,
};

use super::super::{
    ABILITY_HELD, MAX_PLUG_DEPTH, SUBGRAPH_STATES, SWITCH_TO_FALSE, SWITCH_TO_TRUE,
    machine::{Event, RegisteredClass, StateKey, VarKey},
    shapes::{
        array_field, branch_path, captured_aim_lock_shape, case_path, configured, field,
        raw_indices, registered_state, source_key,
    },
    types::{InitFault, Issue, StateKind},
};
use super::Vm;

impl<'graph, 'world, 'machine> Vm<'graph, 'world, 'machine> {
    pub(in crate::script_init) fn check_watch(&mut self, key: StateKey) -> Result<(), InitFault> {
        let Some(seen) = self
            .state(key)
            .filter(|state| state.active)
            .and_then(|state| state.watch_seen.clone())
        else {
            return Ok(());
        };
        let id = key.instance;
        let node = self
            .graph(id)
            .state(usize::from(key.raw))
            .expect("Watch state");
        if self
            .evaluate(id, node, field(&node.fields, "m_B7A3CF78"), Some(key))
            .is_some_and(|value| !equal(&value, &seen))
        {
            self.post(id, Event::WatchChanged(key.raw))?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn deliver_watch(&mut self, key: StateKey) -> Result<(), InitFault> {
        let Some(seen) = self
            .state(key)
            .filter(|state| state.active)
            .and_then(|state| state.watch_seen.clone())
        else {
            return Ok(());
        };
        let id = key.instance;
        let node = self
            .graph(id)
            .state(usize::from(key.raw))
            .expect("Watch state");
        match script_expr::lvalue(field(&node.fields, "m_48A8CDEC")) {
            Ok(Some(target)) => self.write(source_key(id, target), seen)?,
            Ok(None) => (),
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return Ok(());
            }
        }
        self.follow(id, node, "m_A70DB860", Some(key), 0)?;
        let seen = self.evaluate(id, node, field(&node.fields, "m_B7A3CF78"), Some(key));
        if let Some(state) = self.state_mut(key) {
            state.watch_seen = seen
        }
        self.try_complete(key, node, 0)
    }

    pub(in crate::script_init) fn reevaluate(
        &mut self,
        key: StateKey,
        depth: usize,
    ) -> Result<(), InitFault> {
        let Some(state) = self.state_mut(key).filter(|state| state.active) else {
            return Ok(());
        };
        state.pending_timer = false;
        let kind = state.kind;
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("switch state");
        let evaluated = if matches!(kind, StateKind::DelayedSwitch { .. }) {
            self.recheck_delayed_switch(key, node, depth)?;
            true
        } else if matches!(kind, StateKind::AiBehavior { record: Some(_) }) {
            self.update_ai_behavior(key, node)?;
            true
        } else if let StateKind::Switch { case } = kind {
            let Some(next) = self.switch_case(key, node) else {
                return Ok(());
            };
            if next != case {
                self.exit_subgraph(key.instance, node, &case_path(case), depth + 1)?;
                self.state_mut(key).expect("active switch").kind = StateKind::Switch { case: next };
                self.follow(key.instance, node, &case_path(next), Some(key), depth)?;
            }
            true
        } else {
            self.check_switch(key, depth)?
        };
        if evaluated {
            self.try_complete(key, node, depth)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn check_switch(
        &mut self,
        key: StateKey,
        depth: usize,
    ) -> Result<bool, InitFault> {
        let Some(StateKind::BooleanSwitch(current)) = self
            .state(key)
            .filter(|state| state.active)
            .map(|state| state.kind)
        else {
            return Ok(false);
        };
        let id = key.instance;
        let node = self
            .graph(id)
            .state(usize::from(key.raw))
            .expect("active state node");
        if let Some(value) = self.evaluate(id, node, field(&node.fields, "m_condition"), Some(key))
        {
            let next = truthy(&value);
            if next != current {
                self.exit_subgraph(id, node, branch_path(current), depth + 1)?;
                self.state_mut(key).expect("active switch").kind = StateKind::BooleanSwitch(next);
                self.enter_branch(key, node, next, depth)?;
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub(in crate::script_init) fn begin_delayed_switch(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let Some(undecided) = self.evaluate(id, node, field(&node.fields, "m_308B8A80"), None)
        else {
            return Ok(());
        };
        let undecided = truthy(&undecided);
        let current = if undecided {
            false
        } else {
            let initial = field(&node.fields, "m_418D9D9D");
            let config = if initial.is_null() {
                field(&node.fields, "m_BD83C8E6")
            } else {
                initial
            };
            let Some(initial) = self.evaluate(id, node, config, Some(key)) else {
                return Ok(());
            };
            truthy(&initial)
        };
        self.state_mut(key).expect("active delayed switch").kind =
            StateKind::DelayedSwitch { current, undecided };
        self.register_tick(key, self.machine.now_ms);
        if !undecided {
            self.enter_branch(key, node, current, depth)?;
        }
        self.recheck_delayed_switch(key, node, depth)
    }

    pub(in crate::script_init) fn recheck_delayed_switch(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let Some(StateKind::DelayedSwitch { current, undecided }) = self
            .state(key)
            .filter(|state| state.active)
            .map(|state| state.kind)
        else {
            return Ok(());
        };
        let id = key.instance;
        let condition = field(&node.fields, "m_BD83C8E6");
        let false_override = field(&node.fields, "m_E8FC060D");
        let requested = if current {
            let Some(holds_false) =
                self.delayed_false_condition(key, node, condition, false_override)
            else {
                return Ok(());
            };
            holds_false.then_some(false)
        } else {
            let Some(holds_true) = self.evaluate(id, node, condition, Some(key)) else {
                return Ok(());
            };
            if truthy(&holds_true) {
                Some(true)
            } else if undecided {
                let Some(holds_false) =
                    self.delayed_false_condition(key, node, condition, false_override)
                else {
                    return Ok(());
                };
                holds_false.then_some(false)
            } else {
                None
            }
        };
        let Some(branch) = requested else {
            if !undecided {
                self.cancel_delayed_timer(key, !current);
            }
            return Ok(());
        };
        let delay_field = if branch { "m_7130456B" } else { "m_ED60694A" };
        let Some(delay) = self.evaluate(id, node, field(&node.fields, delay_field), None) else {
            return Ok(());
        };
        let seconds = script_expr::to_float(&delay);
        let milliseconds = ((seconds as f32) * 1000.0).trunc();
        if !milliseconds.is_finite() {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("delayed switch timeout"),
            );
            return Ok(());
        }
        if seconds > 0.0 {
            self.arm_delayed_timer(key, branch, milliseconds as u64)?;
        }
        if undecided {
            self.cancel_delayed_timer(key, !branch);
        }
        if seconds <= 0.0 {
            self.set_delayed_branch(key, node, branch, depth)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn delayed_false_condition(
        &mut self,
        key: StateKey,
        node: &Node,
        condition: &Json,
        override_config: &Json,
    ) -> Option<bool> {
        let invert = override_config.is_null();
        let config = if invert { condition } else { override_config };
        self.evaluate(key.instance, node, config, Some(key))
            .map(|value| truthy(&value) != invert)
    }

    pub(in crate::script_init) fn arm_delayed_timer(
        &mut self,
        key: StateKey,
        branch: bool,
        delay_ms: u64,
    ) -> Result<(), InitFault> {
        let index = usize::from(branch);
        if !self
            .state(key)
            .expect("active delayed switch")
            .delayed_timers[index]
        {
            let parameter = if branch {
                SWITCH_TO_TRUE
            } else {
                SWITCH_TO_FALSE
            };
            self.post_after(key.instance, delay_ms, Event::Timer(key.raw, parameter))?;
            self.state_mut(key)
                .expect("active delayed switch")
                .delayed_timers[index] = true;
        }
        Ok(())
    }

    pub(in crate::script_init) fn cancel_delayed_timer(&mut self, key: StateKey, branch: bool) {
        let pending = &mut self
            .state_mut(key)
            .expect("active delayed switch")
            .delayed_timers[usize::from(branch)];
        if std::mem::take(pending) {
            let parameter = if branch {
                SWITCH_TO_TRUE
            } else {
                SWITCH_TO_FALSE
            };
            self.machine.queues.retain(key.instance, |_, event| {
                !matches!(event, Event::Timer(raw, param) if *raw == key.raw && *param == parameter)
            });
        }
    }

    pub(in crate::script_init) fn set_delayed_branch(
        &mut self,
        key: StateKey,
        node: &Node,
        next: bool,
        depth: usize,
    ) -> Result<(), InitFault> {
        if let StateKind::DelayedSwitch {
            current,
            undecided: false,
        } = self.state(key).expect("active delayed switch").kind
        {
            self.exit_subgraph(key.instance, node, branch_path(current), depth + 1)?;
        }
        self.state_mut(key).expect("active delayed switch").kind = StateKind::DelayedSwitch {
            current: next,
            undecided: false,
        };
        self.enter_branch(key, node, next, depth)
    }

    pub(in crate::script_init) fn switch_case(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Option<Option<usize>> {
        let value = self.evaluate(
            key.instance,
            node,
            field(&node.fields, "m_262AE982"),
            Some(key),
        )?;
        let cases = array_field(&node.fields, "m_05706D1C");
        // Retail `m_F0F0720B == 1` marks a 0-based indexed switch (e.g. Brigitte
        // LMB alternating swings `1248:81`, Sigma LMB `187F:62`) where every case
        // row has `m_value: null` and the integer value selects `cases[index]`.
        if field(&node.fields, "m_F0F0720B").as_u64() == Some(1) {
            let idx = script_expr::to_int(&value, -1);
            if idx >= 0 {
                let idx = idx as usize;
                if cases.get(idx).is_some_and(Json::is_object) {
                    return Some(Some(idx));
                }
            }
            return Some(None);
        }
        for (index, case) in cases.iter().enumerate() {
            if case.is_object() {
                let candidate = self.evaluate(key.instance, node, field(case, "m_value"), None)?;
                if equal(&value, &candidate) {
                    return Some(Some(index));
                }
            }
        }
        Some(None)
    }

    pub(in crate::script_init) fn enter_branch(
        &mut self,
        key: StateKey,
        node: &Node,
        branch: bool,
        depth: usize,
    ) -> Result<(), InitFault> {
        let output = if branch {
            "m_onTruePlug"
        } else {
            "m_onFalsePlug"
        };
        self.follow(key.instance, node, output, Some(key), depth)?;
        if self.state(key).is_some_and(|state| state.active) {
            self.follow(key.instance, node, branch_path(branch), Some(key), depth)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn register_state(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let entry = registered_state(self.graph(key.instance), node).unwrap_or(
            super::super::machine::RegisteredState {
                class: if node.class == "STU_9935FBC8" {
                    RegisteredClass::CinematicAim
                } else {
                    RegisteredClass::EntityControl
                },
                server_only: node.server_only,
                suppresses_model: false,
            },
        );
        if entry.suppresses_model && !self.world.set_encounter_model_enabled(site, false) {
            self.report(site, Issue::UnsupportedField("encounter model control"));
            return Ok(());
        }
        if entry.class == RegisteredClass::CinematicAim {
            let is_cone_clamp = ["m_C33684DE", "m_8FA7FF85", "m_D6119DFB", "m_83221709"]
                .iter()
                .any(|name| {
                    let cfg = field(&node.fields, name);
                    !cfg.is_null() && field(cfg, "m_value").as_i64() != Some(0)
                });
            let locks_aim = field(&node.fields, "m_93CDFD2F").as_u64() == Some(1);
            let pitch_only_lock = !locks_aim
                && !is_cone_clamp
                && field(&node.fields, "m_A53161C8").is_null()
                && !field(&node.fields, "m_AB37A892").is_null();
            let accepted = if captured_aim_lock_shape(node) {
                let mut degrees = [0.0; 2];
                for (out, name) in degrees.iter_mut().zip(["m_A53161C8", "m_AB37A892"]) {
                    let Some(value) = self.evaluate_at_with_initial(
                        site,
                        field(&node.fields, name),
                        None,
                        Value::Float(0.0),
                    ) else {
                        return Ok(());
                    };
                    *out = match value {
                        Value::Integer(value) => value as f64,
                        Value::Float(value) if value.is_finite() => value,
                        _ => {
                            self.report(site, Issue::UnsupportedField("captured aim lock pose"));
                            return Ok(());
                        }
                    };
                }
                self.world.set_captured_aim_lock(site, Some(degrees))
            } else if pitch_only_lock && self.world.admits_generic_player_runtime(site) {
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
                self.register_tick(key, self.machine.now_ms);
                true
            } else if (!locks_aim || is_cone_clamp)
                && self.world.admits_generic_player_runtime(site)
            {
                // Cone-limited (`0x0D06:81`) or non-locking (`m_93CDFD2F == 0`, e.g. D.Va `0x026A:17`)
                // aim states link in `CinematicAim` without hard-locking server `mover.cinematic_aim`.
                true
            } else {
                self.world.set_cinematic_aim_lock(site, true)
            };
            if !accepted {
                self.report(site, Issue::UnsupportedField("cinematic aim lock pose"));
                return Ok(());
            }
        }
        self.machine.registered.insert(key, entry);
        self.update_state_links(entry.class)
    }

    pub(in crate::script_init) fn unregister_state(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let Some(entry) = self.machine.registered.shift_remove(&key) else {
            return Ok(());
        };
        if entry.class == RegisteredClass::CinematicAim {
            let site = self.site(key.instance, node);
            let is_cone_clamp = ["m_C33684DE", "m_8FA7FF85", "m_D6119DFB", "m_83221709"]
                .iter()
                .any(|name| {
                    let cfg = field(&node.fields, name);
                    !cfg.is_null() && field(cfg, "m_value").as_i64() != Some(0)
                });
            let locks_aim = field(&node.fields, "m_93CDFD2F").as_u64() == Some(1);
            let pitch_only_lock = !locks_aim
                && !is_cone_clamp
                && field(&node.fields, "m_A53161C8").is_null()
                && !field(&node.fields, "m_AB37A892").is_null();
            if captured_aim_lock_shape(node) {
                self.world.set_captured_aim_lock(site, None);
            } else if pitch_only_lock && self.world.admits_generic_player_runtime(site) {
                self.world.set_pitch_lock(site, None);
            } else if !((!locks_aim || is_cone_clamp)
                && self.world.admits_generic_player_runtime(site))
            {
                self.world.set_cinematic_aim_lock(site, false);
            }
        }
        if entry.suppresses_model
            && !self
                .machine
                .registered
                .values()
                .any(|state| state.suppresses_model)
        {
            let site = self.site(key.instance, node);
            if !self.world.set_encounter_model_enabled(site, true) {
                self.report(site, Issue::UnsupportedField("encounter model control"));
            }
        }
        self.state_mut(key).expect("registered state").kind = StateKind::Registered { next: None };
        self.update_state_links(entry.class)
    }

    pub(in crate::script_init) fn update_state_links(
        &mut self,
        class: RegisteredClass,
    ) -> Result<(), InitFault> {
        let mut next = None;
        for (&key, entry) in self.machine.registered.iter().rev() {
            if entry.class != class {
                continue;
            }
            self.machine.work_left =
                self.machine
                    .work_left
                    .checked_sub(1)
                    .ok_or(InitFault::WorkBudget {
                        limit: self.machine.max_work,
                        operation: "linked state registry",
                    })?;
            self.machine.snapshot_dirty = true;
            let inst = &mut self.machine.snapshot.instances[&key.instance];
            inst.bump_revision();
            inst.states[&key.raw].kind = StateKind::Registered { next };
            if !entry.server_only {
                next = Some((key.instance, key.raw));
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn end(
        &mut self,
        key: StateKey,
        finished: bool,
        depth: usize,
    ) -> Result<(), InitFault> {
        if depth >= MAX_PLUG_DEPTH {
            return Err(InitFault::PlugDepth);
        }
        let Some(state) = self
            .state_mut(key)
            .filter(|state| state.active && !state.ending)
        else {
            return Ok(());
        };
        state.ending = true;
        let kind = state.kind;
        let id = key.instance;
        let node = self
            .graph(id)
            .state(usize::from(key.raw))
            .expect("active state node");
        self.machine
            .queues
            .retain(id, |_, event| event.state() != Some(key.raw));
        self.clear_tick(key);
        self.machine
            .voice_poll
            .retain(|registered| *registered != key);
        // A final shot can be due in the same tick that its authored
        // subgraph (including the client presentation inputs) is torn down.
        if matches!(kind, StateKind::WeaponVolley { .. }) {
            self.report_volley(key)?;
        }
        self.exit_subgraph(id, node, "m_subgraphPlug", depth + 1)?;
        match kind {
            StateKind::VoiceStimulus => {
                self.world.voice_context(self.site(id, node));
            }
            StateKind::ForCode => {
                self.unregister_for_code(key);
                self.publish_for_code(key, node)?;
            }
            StateKind::Registered { .. } => self.unregister_state(key, node)?,
            StateKind::CinematicTimeScale { .. } => self.stamp_cinematic_time_scale(key, node),
            StateKind::SameTeamContact { registered: true } => {
                self.world
                    .set_same_team_contact_suppressed(self.site(id, node), false);
            }
            StateKind::OutgoingDamageFilter { registered: true } => {
                self.world
                    .set_outgoing_damage_filter(self.site(id, node), None);
            }
            StateKind::AiBehavior {
                record: Some(record),
            } => {
                self.world
                    .ai_behavior_request(self.site(id, node), record, false);
            }
            StateKind::AiControlSetting => {
                self.world
                    .set_ai_control_setting(self.site(id, node), 5.0, false);
            }
            StateKind::AiControlOverride {
                record: Some(record),
            } => {
                self.world
                    .ai_control_override(self.site(id, node), record, false);
            }
            StateKind::AiFacing(Some(record)) => {
                self.publish_facing_record(node, self.site(id, node), record, false);
            }
            StateKind::AiWeaponOverride {
                record: Some(record),
            } => {
                self.world
                    .ai_weapon_override(self.site(id, node), record, false);
            }
            StateKind::DisplayName {
                binding: Some((entity, name)),
            } => {
                self.world
                    .set_display_name(self.site(id, node), entity, name, false);
            }
            StateKind::Defer => {
                if let Some(pending) = self.machine.deferred.get_mut(&id) {
                    pending.retain(|(_, raw)| *raw != key.raw);
                }
                self.exit_subgraph(id, node, "m_8E484B2E", depth + 1)?;
            }
            StateKind::MovementMod => {
                self.machine
                    .movement_modifiers
                    .retain(|entry, _| entry.instance != key.instance || entry.state != key.raw);
                self.machine
                    .direction_modifiers
                    .retain(|entry, _| entry.instance != key.instance || entry.state != key.raw);
                self.machine.mover_overrides.remove(&key);
            }
            StateKind::MovementSample { .. } => {
                self.update_movement_sample(key, node, depth)?;
            }
            StateKind::Shockwave { .. } => {
                if let Some(state) = self.state_mut(key) {
                    state.ground_wave = None;
                    state.kind = StateKind::Shockwave { managed: false };
                }
            }
            StateKind::PlacementSelector { .. } => {
                if let Some(state) = self.state_mut(key) {
                    state.kind = StateKind::PlacementSelector {
                        confirmed: false,
                        sampled: false,
                    };
                }
            }
            StateKind::MoveTo { .. } => {
                if let Some(state) = self.state_mut(key) {
                    state.kind = StateKind::MoveTo { movement: None };
                }
            }
            StateKind::TargetTag {
                effect: Some(effect),
                ..
            } => {
                self.world
                    .set_target_tag_effect(self.site(id, node), effect, false);
            }
            StateKind::HealthPool { pool: Some(pool) } => {
                if let Some(current) = self.world.remove_health_pool(self.site(id, node), pool) {
                    self.publish_health_pool(key, node, current)?;
                }
            }
            StateKind::Pet {
                entity: Some(pet_id),
            } => {
                self.end_pet(key, node, pet_id)?;
            }
            StateKind::CombatModFilter { registered: true } => {
                self.world.set_combat_mod(self.site(id, node), None);
            }
            StateKind::DeflectProjectiles { .. } => {
                self.world.set_deflect_state(self.site(id, node), None);
            }
            StateKind::TargetAura { effect } => {
                self.world.set_target_aura(
                    self.site(id, node),
                    &[],
                    effect,
                    None,
                    &Default::default(),
                    0,
                );
            }
            StateKind::WallClimb => {
                if !(node.class == "STU_798B41F4"
                    && configured(node, "m_BA4F8248")
                    && configured(node, "m_24680BA9"))
                {
                    self.clear_wall_climb(key, node)?;
                }
            }
            StateKind::Grapple => {
                if let Some(state) = self.state_mut(key) {
                    state.grapple = None;
                }
            }
            StateKind::TargetSubScript { child: Some(child) } => {
                self.destroy(child)?;
            }
            StateKind::BallRoll { .. } => {
                self.world
                    .set_ball_roll_state(self.site(id, node), false, 0.0);
                self.machine
                    .movement_modifiers
                    .retain(|entry, _| entry.instance != key.instance || entry.state != key.raw);
            }
            StateKind::KinematicsControl { .. } => {
                self.world
                    .set_surface_target_mode(self.site(id, node), None);
                self.machine
                    .movement_modifiers
                    .retain(|entry, _| entry.instance != key.instance || entry.state != key.raw);
            }
            StateKind::ModifierControl { blocks_input: true } => {
                self.machine.control_blocked = false;
            }
            StateKind::EntityStatus { mode: 1 } => {
                self.world.set_combat_mod(self.site(id, node), None);
            }
            StateKind::BooleanSwitch(branch) => {
                self.exit_subgraph(id, node, branch_path(branch), depth + 1)?
            }
            StateKind::DelayedSwitch {
                current,
                undecided: false,
            } => self.exit_subgraph(id, node, branch_path(current), depth + 1)?,
            StateKind::Switch { case } => {
                self.exit_subgraph(id, node, &case_path(case), depth + 1)?
            }
            StateKind::PhaseScriptList | StateKind::PhaseScript => {
                for child in self.scoped_children(key) {
                    self.destroy(child)?;
                }
            }
            StateKind::WitchStaffEffect => {
                self.world.set_witch_staff_effect(self.site(id, node), None);
            }
            StateKind::DeadeyeEffects | StateKind::TrackEntities { .. } => {
                self.retain_target_children(key, &[])?;
            }
            StateKind::SubScript { child: Some(child) } => self.destroy(child)?,
            StateKind::PersistentMessageSend => self.clear_persistent_sender(key, node),
            StateKind::MessageIdle
            | StateKind::PersistentReceive { .. }
            | StateKind::BossPauseReceiver { .. } => {
                self.exit_subgraph(id, node, "m_33DA5163", depth + 1)?;
                self.exit_subgraph(id, node, "m_452862E6", depth + 1)?;
            }
            StateKind::AiCandidate { selected: true } => {
                self.exit_subgraph(id, node, "m_6F92F4BD", depth + 1)?;
            }
            StateKind::ButtonBlock(Some(_)) => self.release_button_block(key, depth + 1)?,
            StateKind::LogicalButton { .. } => {
                self.exit_subgraph(id, node, "m_80AF45FB", depth + 1)?;
                self.exit_subgraph(id, node, "m_1C9EF058", depth + 1)?;
            }
            StateKind::Stack { .. } => {
                self.exit_subgraph(id, node, "m_topSubgraphPlug", depth + 1)?;
                self.exit_subgraph(id, node, "m_underSubgraphPlug", depth + 1)?;
                self.unlink_single_output(key, depth + 1)?;
            }
            StateKind::CosmeticEntity => self.unlink_single_output(key, depth + 1)?,
            StateKind::ChaseVar => self.finish_chase(key, depth + 1)?,
            StateKind::WeaponVolley { .. } => self.finish_volley(key, depth + 1)?,
            StateKind::Ability { flags } => {
                self.set_ability_flags(key, flags & !ABILITY_HELD);
                self.stop_ability(key, node, depth + 1)?;
                self.finish_cooldown(key)?;
            }
            _ => (),
        }
        let state = self.state_mut(key).expect("ending state");
        if matches!(
            kind,
            StateKind::TrackedTargets
                | StateKind::GenericTrackedTargets
                | StateKind::TrackEntities { .. }
                | StateKind::ViewTargets { .. }
        ) {
            state.tracked_targets.clear();
        }
        state.active = false;
        state.ending = false;
        state.teleport_end_ms = None;
        state.pending_change = false;
        state.pending_timer = false;
        state.delayed_timers = [false; 2];
        if matches!(kind, StateKind::SubScript { .. }) {
            state.kind = StateKind::SubScript { child: None };
        }
        if matches!(kind, StateKind::HealthPool { .. }) {
            state.kind = StateKind::HealthPool { pool: None };
        }
        if matches!(kind, StateKind::Pet { .. }) {
            state.kind = StateKind::Pet { entity: None };
        }
        if matches!(kind, StateKind::CombatModFilter { .. }) {
            state.kind = StateKind::CombatModFilter { registered: false };
        }
        if matches!(kind, StateKind::TargetSubScript { .. }) {
            state.kind = StateKind::TargetSubScript { child: None };
        }
        if kind == StateKind::Grapple {
            state.grapple = None;
        }
        if matches!(kind, StateKind::BallRoll { .. }) {
            state.kind = StateKind::BallRoll { fireball: false };
        }
        if matches!(kind, StateKind::DisplayName { .. }) {
            state.kind = StateKind::DisplayName { binding: None };
        }
        if matches!(kind, StateKind::TargetTag { .. }) {
            state.kind = StateKind::TargetTag {
                effect: None,
                target_generation: None,
            };
        }
        if matches!(kind, StateKind::AiWeaponOverride { .. }) {
            state.kind = StateKind::AiWeaponOverride { record: None };
        }
        if matches!(kind, StateKind::AiControlOverride { .. }) {
            state.kind = StateKind::AiControlOverride { record: None };
        }
        if matches!(kind, StateKind::AiFacing(_)) {
            state.kind = StateKind::AiFacing(None);
        }
        if matches!(kind, StateKind::SameTeamContact { .. }) {
            state.kind = StateKind::SameTeamContact { registered: false };
        }
        if matches!(kind, StateKind::OutgoingDamageFilter { .. }) {
            state.kind = StateKind::OutgoingDamageFilter { registered: false };
        }
        if matches!(kind, StateKind::AiBehavior { .. }) {
            state.kind = StateKind::AiBehavior { record: None };
        }
        if matches!(kind, StateKind::LogicalButton { .. }) {
            state.kind = StateKind::LogicalButton { down: false };
        }
        if matches!(kind, StateKind::Stack { .. }) {
            state.kind = StateKind::Stack {
                top: false,
                under: false,
            };
        }
        self.machine
            .priority_watches
            .retain(|(_, watcher)| *watcher != key);
        if let Some(watched_vars) = self.machine.state_watches.remove(&key) {
            for var_key in watched_vars {
                if let Some(watchers) = self.machine.watchers.get_mut(&var_key) {
                    watchers.retain(|watcher| *watcher != key);
                    if watchers.is_empty() {
                        self.machine.watchers.remove(&var_key);
                    }
                }
            }
        }
        if let Some(foreign_keys) = self.machine.state_foreign_watches.remove(&key) {
            for fk in foreign_keys {
                if let Some(watchers) = self.machine.foreign_watchers.get_mut(&fk) {
                    watchers.retain(|watcher| *watcher != key);
                    if watchers.is_empty() {
                        self.machine.foreign_watchers.remove(&fk);
                    }
                }
            }
        }
        let ending = if finished {
            "m_onFinishedPlug"
        } else {
            "m_onAbortPlug"
        };
        if kind != StateKind::VoiceStimulus {
            self.follow(id, node, ending, Some(key), depth)?;
        }
        self.follow(id, node, "m_onEndPlug", Some(key), depth)?;
        Ok(())
    }

    pub(in crate::script_init) fn exit_subgraph(
        &mut self,
        id: u16,
        node: &Node,
        path: &str,
        depth: usize,
    ) -> Result<(), InitFault> {
        let Some(plug) = node.field(path) else {
            return Ok(());
        };
        let slots = array_field(plug, SUBGRAPH_STATES);
        if slots.is_empty() {
            return Ok(());
        }
        for raw in raw_indices(slots) {
            self.end(StateKey { instance: id, raw }, false, depth)?;
        }
        // A later child's end callback can queue a start for an earlier child.
        let now = self.machine.now_ms;
        self.machine.queues.retain(id, |due, event| {
            due != now
                || event
                    .begin_state()
                    .is_none_or(|state| raw_indices(slots).all(|raw| raw != state))
        });
        Ok(())
    }

    pub(in crate::script_init) fn drop_begin(&mut self, id: u16, raw: u16) {
        let now = self.machine.now_ms;
        self.machine.queues.retain(id, |due, event| {
            due != now || event.begin_state() != Some(raw)
        });
    }

    pub(in crate::script_init) fn exit_instance(&mut self, id: u16) -> Result<(), InitFault> {
        let parent = self.machine.snapshot.instances[&id].parent;
        self.destroy(id)?;
        let Some((instance, raw)) = parent else {
            return Ok(());
        };
        let key = StateKey { instance, raw };
        let Some(state) = self.state_mut(key).filter(|state| {
            state.active && !state.ending && state.kind == StateKind::SubScript { child: Some(id) }
        }) else {
            return Ok(());
        };
        state.kind = StateKind::SubScript { child: None };
        let node = self
            .graph(instance)
            .state(usize::from(raw))
            .expect("active subscript");
        if !configured(node, "m_24AB04BB") {
            self.post(instance, Event::Finish(raw))?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn owned_children(&self, id: u16) -> Vec<u16> {
        let instances = &self.machine.snapshot.instances;
        instances[&id]
            .states
            .values()
            .flat_map(|state| state.target_children.values().copied())
            .filter(|child| instances.contains_key(child))
            .chain(instances.iter().rev().filter_map(|(&child, instance)| {
                instance
                    .parent
                    .is_some_and(|(parent, _)| parent == id)
                    .then_some(child)
            }))
            .collect()
    }

    pub(in crate::script_init) fn quiesce_actor_scopes(
        &mut self,
        roots: &[u16],
    ) -> Result<(), InitFault> {
        let mut pending = roots.to_vec();
        let mut visited = std::collections::BTreeSet::new();
        while let Some(id) = pending.pop() {
            if !self.machine.snapshot.instances.contains_key(&id) || !visited.insert(id) {
                continue;
            }
            self.spend("retiring actor scope")?;
            pending.extend(self.owned_children(id));
            for state in self.machine.snapshot.instances[&id].states.values_mut() {
                state.ending = true;
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn destroy(&mut self, id: u16) -> Result<(), InitFault> {
        let mut pending = vec![(id, false)];
        while let Some((id, children_done)) = pending.pop() {
            if !self.machine.snapshot.instances.contains_key(&id) {
                continue;
            }
            if !children_done {
                self.spend("instance teardown")?;
                let children = self.owned_children(id);
                for state in self.machine.snapshot.instances[&id].states.values_mut() {
                    state.ending = true;
                    state.target_children.clear();
                }
                pending.push((id, true));
                pending.extend(children.into_iter().map(|child| (child, false)));
                continue;
            }
            let outputs: Vec<_> = self.machine.snapshot.instances[&id]
                .states
                .iter()
                .filter_map(|(&raw, state)| {
                    (state.linked_variable.is_some()
                        || state.ability_stack.is_some()
                        || (state.active
                            && matches!(
                                state.kind,
                                StateKind::ForCode | StateKind::AiControlSetting
                            ))
                        || matches!(
                            state.kind,
                            StateKind::Registered { .. }
                                | StateKind::SameTeamContact { registered: true }
                                | StateKind::OutgoingDamageFilter { registered: true }
                                | StateKind::WeaponVolley { .. }
                                | StateKind::ButtonBlock(Some(_))
                                | StateKind::HealthPool { pool: Some(_) }
                                | StateKind::Pet { entity: Some(_) }
                                | StateKind::CombatModFilter { registered: true }
                                | StateKind::DeflectProjectiles { .. }
                                | StateKind::TargetAura { .. }
                                | StateKind::BallRoll { .. }
                                | StateKind::ModifierControl { blocks_input: true }
                                | StateKind::EntityStatus { mode: 1 }
                                | StateKind::DisplayName { binding: Some(_) }
                                | StateKind::TargetTag {
                                    effect: Some(_),
                                    ..
                                }
                                | StateKind::AiWeaponOverride { record: Some(_) }
                                | StateKind::AiControlOverride { record: Some(_) }
                                | StateKind::AiFacing(Some(_))
                                | StateKind::AiBehavior { record: Some(_) }
                                | StateKind::VoiceStimulus
                        ))
                    .then_some((raw, state.kind))
                })
                .collect();
            for (raw, kind) in outputs {
                let key = StateKey { instance: id, raw };
                if kind == StateKind::ForCode {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("for-code state");
                    self.unregister_for_code(key);
                    self.publish_for_code(key, node)?;
                } else if matches!(kind, StateKind::Registered { .. }) {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("linked state");
                    self.unregister_state(key, node)?;
                } else if kind == StateKind::VoiceStimulus {
                    let node = self.graph(id).state(usize::from(raw)).expect("voice state");
                    if self.state(key).is_some_and(|state| state.active) {
                        self.world.voice_context(self.site(id, node));
                    }
                    self.world.voice_context(self.site(id, node));
                } else if let StateKind::SameTeamContact { registered: true } = kind {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("team contact state");
                    self.world
                        .set_same_team_contact_suppressed(self.site(id, node), false);
                } else if let StateKind::OutgoingDamageFilter { registered: true } = kind {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("outgoing damage filter state");
                    self.world
                        .set_outgoing_damage_filter(self.site(id, node), None);
                } else if let StateKind::AiBehavior {
                    record: Some(record),
                } = kind
                {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("AI behavior state");
                    self.world
                        .ai_behavior_request(self.site(id, node), record, false);
                } else if kind == StateKind::AiControlSetting {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("AI control setting state");
                    self.world
                        .set_ai_control_setting(self.site(id, node), 5.0, false);
                } else if let StateKind::AiControlOverride {
                    record: Some(record),
                } = kind
                {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("AI control state");
                    self.world
                        .ai_control_override(self.site(id, node), record, false);
                } else if let StateKind::AiFacing(Some(record)) = kind {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("AI facing state");
                    self.publish_facing_record(node, self.site(id, node), record, false);
                } else if let StateKind::AiWeaponOverride {
                    record: Some(record),
                } = kind
                {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("AI weapon state");
                    self.world
                        .ai_weapon_override(self.site(id, node), record, false);
                } else if let StateKind::DisplayName {
                    binding: Some((entity, name)),
                } = kind
                {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("display name");
                    self.world
                        .set_display_name(self.site(id, node), entity, name, false);
                } else if let StateKind::TargetTag {
                    effect: Some(effect),
                    ..
                } = kind
                {
                    let node = self.graph(id).state(usize::from(raw)).expect("target tag");
                    self.world
                        .set_target_tag_effect(self.site(id, node), effect, false);
                } else if matches!(kind, StateKind::ButtonBlock(Some(_))) {
                    self.release_button_block(key, 0)?;
                } else if let StateKind::HealthPool { pool: Some(pool) } = kind {
                    let node = self.graph(id).state(usize::from(raw)).expect("health pool");
                    let site = self.site(id, node);
                    self.world.remove_health_pool(site, pool);
                    self.publish_health_totals(site)?;
                } else if let StateKind::Pet {
                    entity: Some(pet_id),
                } = kind
                {
                    let node = self.graph(id).state(usize::from(raw)).expect("pet state");
                    self.world.despawn_pet(self.site(id, node), pet_id);
                } else if let StateKind::CombatModFilter { registered: true } = kind {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("combat mod state");
                    self.world.set_combat_mod(self.site(id, node), None);
                } else if matches!(kind, StateKind::DeflectProjectiles { .. }) {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("deflect state");
                    self.world.set_deflect_state(self.site(id, node), None);
                } else if let StateKind::TargetAura { effect } = kind {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("target aura state");
                    self.world.set_target_aura(
                        self.site(id, node),
                        &[],
                        effect,
                        None,
                        &Default::default(),
                        0,
                    );
                } else if matches!(kind, StateKind::BallRoll { .. }) {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("ball roll state");
                    self.world
                        .set_ball_roll_state(self.site(id, node), false, 0.0);
                } else if matches!(kind, StateKind::ModifierControl { blocks_input: true }) {
                    self.machine.control_blocked = false;
                } else if matches!(kind, StateKind::EntityStatus { mode: 1 }) {
                    let node = self
                        .graph(id)
                        .state(usize::from(raw))
                        .expect("entity status state");
                    self.world.set_combat_mod(self.site(id, node), None);
                } else if matches!(kind, StateKind::WeaponVolley { .. }) {
                    self.finish_volley(key, 0)?;
                } else if kind == StateKind::ChaseVar {
                    self.finish_chase(key, 0)?;
                } else if matches!(kind, StateKind::Ability { .. }) {
                    self.unlink_ability_stack(key, 0)?;
                    self.finish_cooldown(key)?;
                } else {
                    self.unlink_single_output(key, 0)?;
                }
            }
            self.detach_actor_target_guard(id);
            self.machine.snapshot_dirty = true;
            self.machine.snapshot.instances.shift_remove(&id);
            self.machine
                .movement_modifiers
                .retain(|key, _| key.instance != id);
            self.machine
                .direction_modifiers
                .retain(|key, _| key.instance != id);
            self.machine
                .mover_overrides
                .retain(|key, _| key.instance != id);
            self.machine
                .disabled_start_entries
                .retain(|(instance, _)| *instance != id);
            self.machine.queues.remove(id);
            self.machine.ticking.remove(&id);
            self.machine.deferred.remove(&id);
            self.machine.voice_poll.retain(|key| key.instance != id);
            self.machine
                .ability_presses
                .retain(|key, _| key.instance != id);
            self.machine
                .state_watches
                .retain(|watcher, _| watcher.instance != id);
            self.machine
                .state_foreign_watches
                .retain(|watcher, _| watcher.instance != id);
            self.machine.priority_watches.retain(|(variable, watcher)| {
                watcher.instance != id
                    && !matches!(*variable, VarKey::Instance(instance, _) if instance == id)
            });
            self.machine.watchers.retain(|key, watchers| {
                if matches!(key, VarKey::Instance(instance, _) if *instance == id) {
                    return false;
                }
                watchers.retain(|watcher| watcher.instance != id);
                !watchers.is_empty()
            });
            self.machine.foreign_watchers.retain(|_, watchers| {
                watchers.retain(|watcher| watcher.instance != id);
                !watchers.is_empty()
            });
        }
        Ok(())
    }
}
