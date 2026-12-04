//! StateScript node dispatch, variable writes, target collection, and entity creation.

use serde_json::Value as Json;

use crate::{
    script_expr::{self, EntityRelation, EvalError, equal, truthy},
    script_graph::{Node, asset_guid},
    script_runtime::{FRAME_MS, POST_MATCH_COMPLETE},
    script_wire::Value,
};

use super::Vm;
use crate::script_init::{
    MAX_PLUG_DEPTH, MOVEMENT_BOOLEAN_OUTPUTS,
    machine::{ArrayInsertion, Event, StateKey},
    shapes::{
        array_field, array_insertion_index, case_path, configured, encounter_base_state_shape,
        equipped_voice_pulse_slot, excluded_target_tags, field, immediate_self_damage,
        is_bare_header_action, is_base_health_pool, is_cinematic_time_scale_envelope,
        is_client_subgraph_controller, is_elapsed_wait, is_empty_optional_plug, is_entry,
        is_horizontal_velocity_clamp, is_literal_frame_wait, is_message_recipient_set,
        is_named_shield_decay, is_networked_for_code_synced, is_owner_movement_sampler,
        is_parent_owned_timed_graph, is_projected_self_message, is_self_shield_recharge,
        is_self_stat_timer, is_self_target, is_stat_action, is_static_map_explosion,
        is_unlinked_plug, is_vertical_velocity_impulse, is_wave_health_pool,
        living_body_array_shape, named_temporary_shield, parent_owned_graph_duration,
        participant_filter, persistent_message, placement_collection_tag, pool_number, raw_indices,
        registered_state, source_key, static_target_operand, stored,
    },
    types::{
        InitFault, Issue, MoveOutcome, MoveToKey, SpawnSearch, SpawnSearchKey, State, StateKind,
    },
    world::{
        CreationKind, EntityCreation, Relocation, RoomMessage, ScriptedMotion, Site,
        SweptDisplacement, VelocityAxis, VelocityOp, World,
    },
};

#[derive(Default)]
struct RegistrationChecks {
    admitted: Option<bool>,
    shape_considered: bool,
}

impl RegistrationChecks {
    pub(in crate::script_init) fn permits(&mut self, allowed: bool) -> bool {
        self.admitted = Some(self.admitted.unwrap_or(false) || allowed);
        allowed
    }

    pub(in crate::script_init) fn shape(&mut self, compatible: bool) -> bool {
        self.shape_considered = true;
        compatible
    }

    pub(in crate::script_init) fn allows_runtime_fallback(&self) -> bool {
        self.admitted.is_none() && !self.shape_considered
    }

    pub(in crate::script_init) fn rejected(&self) -> bool {
        // A compatible placement can still fail independent field checks.
        self.admitted == Some(false)
    }
}

mod actions;
mod arrays_entities;
mod begin_activate;
mod begin_state;

impl<'graph, 'world, 'machine, W: World> Vm<'graph, 'world, 'machine, W> {
    pub(in crate::script_init) fn run_node(
        &mut self,
        id: u16,
        node: &Node,
        caller: Option<StateKey>,
        depth: usize,
    ) -> Result<bool, InitFault> {
        if node.host_event_kind().is_some() || !self.observed_server_path(id, node) {
            return Ok(false);
        }
        self.spend("node execution")?;
        if is_entry(node) || node.declares_forward_action() {
            return self.follow(id, node, "m_outPlug", None, depth);
        }
        if node.class == "STUStatescriptActionSetVar" {
            if !self.store(id, node, &node.fields, true)? {
                return Ok(false);
            }
            self.follow(id, node, "m_outPlug", None, depth)?;
            return Ok(true);
        }
        if node.class == "STU_BB4AC733" {
            return self.follow(id, node, "m_outPlug", None, depth);
        }
        self.run_node_slow(id, node, caller, depth)
    }

    #[inline(never)]
    pub(in crate::script_init) fn run_node_slow(
        &mut self,
        id: u16,
        node: &Node,
        caller: Option<StateKey>,
        depth: usize,
    ) -> Result<bool, InitFault> {
        let mut registration = RegistrationChecks::default();
        match node.class.as_str() {
            _ if node.declares_branch_action() => {
                let Some(value) =
                    self.evaluate(id, node, field(&node.fields, "m_condition"), caller)
                else {
                    return Ok(false);
                };
                let output = if truthy(&value) {
                    "m_truePlug"
                } else {
                    "m_falsePlug"
                };
                self.follow(id, node, output, caller, depth)
            }
            _ if node.declares_room_message_action() => {
                if !self.send_room_message(id, node, caller)? {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            _ if node.declares_room_cue_action() => {
                if !self.send_room_cue(id, node, caller)? {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            _ if node.declares_radial_health_action() => {
                if !self.request_radial_health(id, node, caller) {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            _ if node.declares_swept_displacement_action() => {
                let site = self.site(id, node);
                if !script_expr::valid_entity(site.entity) {
                    self.report(site, Issue::UnsupportedField("swept displacement source"));
                    return Ok(false);
                }
                let Some(delta) = self.evaluate(id, node, field(&node.fields, "delta"), caller)
                else {
                    return Ok(false);
                };
                let displacement = match delta {
                    Value::Vector(delta) => SweptDisplacement::new(delta),
                    _ => None,
                };
                let Some(displacement) = displacement else {
                    self.report(site, Issue::Expression(EvalError::MalformedConfig(
                        "expected a finite nonzero swept displacement of at most 32 world units",
                    )));
                    return Ok(false);
                };
                let Some(frame) = self.machine.frame.checked_add(1) else {
                    self.report(site, Issue::UnsupportedField("swept displacement frame"));
                    return Ok(false);
                };
                match self
                    .world
                    .queue_swept_displacement(site, frame, displacement)
                {
                    Some(true) => {
                        self.follow(id, node, "m_outPlug", caller, depth)?;
                        Ok(true)
                    }
                    Some(false) => Ok(false),
                    None => {
                        self.report(site, Issue::UnsupportedField("swept displacement service"));
                        Ok(false)
                    }
                }
            }
            _ if node.declares_relocation_action() => {
                let site = self.site(id, node);
                if !script_expr::valid_entity(site.entity) {
                    self.report(site, Issue::UnsupportedField("relocation source"));
                    return Ok(false);
                }
                let Some(destination) =
                    self.evaluate(id, node, field(&node.fields, "destination"), caller)
                else {
                    return Ok(false);
                };
                let relocation = match destination {
                    Value::Vector(destination) => Relocation::new(destination),
                    _ => None,
                };
                let Some(relocation) = relocation else {
                    self.report(
                        site,
                        Issue::Expression(EvalError::MalformedConfig(
                            "expected a finite float32-representable relocation destination",
                        )),
                    );
                    return Ok(false);
                };
                let Some(frame) = self.machine.frame.checked_add(1) else {
                    self.report(site, Issue::UnsupportedField("relocation frame"));
                    return Ok(false);
                };
                match self.world.queue_scripted_motion(
                    site,
                    frame,
                    ScriptedMotion::Relocate(relocation),
                ) {
                    Some(true) => {
                        self.follow(id, node, "m_outPlug", caller, depth)?;
                        Ok(true)
                    }
                    Some(false) => Ok(false),
                    None => {
                        self.report(site, Issue::UnsupportedField("relocation service"));
                        Ok(false)
                    }
                }
            }
            _ if node.declares_health_change_action() => {
                let site = self.site(id, node);
                let Some(target) = self.evaluate(id, node, field(&node.fields, "target"), caller)
                else {
                    return Ok(false);
                };
                let entity = match target {
                    Value::Entity(entity) if script_expr::valid_entity(entity) => entity,
                    _ => {
                        self.report(
                            site,
                            Issue::Expression(EvalError::MalformedConfig(
                                "expected a bound health change target",
                            )),
                        );
                        return Ok(false);
                    }
                };
                let Some(delta) = self.evaluate(id, node, field(&node.fields, "delta"), caller)
                else {
                    return Ok(false);
                };
                let delta = match delta {
                    Value::Integer(amount) if amount != 0 => amount as f64,
                    Value::Float(amount) if amount.is_finite() && amount != 0.0 => amount,
                    _ => {
                        self.report(
                            site,
                            Issue::Expression(EvalError::MalformedConfig(
                                "expected a finite nonzero health change delta",
                            )),
                        );
                        return Ok(false);
                    }
                };
                if !self.expired_health_event_body(entity)
                    && !self.world.queue_health_change(site, entity, delta)
                {
                    self.report(site, Issue::UnsupportedField("health change request"));
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STUStatescriptActionCreateEntity" => self.create_entity(id, node, depth),
            "STU_6E18DEA0"
                if registration.permits(self.graph(id).index == 0x0ca7)
                    && field(&node.fields, "m_A9220BE5").is_null() =>
            {
                let handle =
                    self.creation_scalar(id, node, field(&node.fields, "m_EDB2BD2A"), Value::Null)?;
                if !matches!(handle, Some(Value::Null | Value::Integer(0))) {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("gate animation handle"),
                    );
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_523EE38D"
                if registration.permits(matches!(
                    (self.graph(id).index, node.pos),
                    (0x0c89, 43) | (0x0c93, 11) | (0x0cbc, 36 | 38 | 57 | 58)
                )) =>
            {
                let Some(Value::Entity(entity)) =
                    self.creation_scalar(id, node, field(&node.fields, "m_entity"), Value::Null)?
                else {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("corpse retirement target"),
                    );
                    return Ok(false);
                };
                let phase_exit = self.graph(id).index == 0x0cbc && matches!(node.pos, 57 | 58);
                if !self
                    .world
                    .request_corpse_retirement(self.site(id, node), entity, phase_exit)
                {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("corpse retirement service"),
                    );
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_523EE38D"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node)) =>
            {
                if let Some(Value::Entity(entity)) =
                    self.creation_scalar(id, node, field(&node.fields, "m_entity"), Value::Null)?
                {
                    if script_expr::valid_entity(entity) {
                        let _ = self.world.request_corpse_retirement(
                            self.site(id, node),
                            entity,
                            false,
                        );
                    }
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_064A9E0D"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node)) =>
            {
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_AFBB59E9"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    || self.world.admits_velocity_ops(self.site(id, node)) =>
            {
                let site = self.site(id, node);
                // `m_C285CBB2` is the impulse recipient (target); `m_0F99C09F` is the instigator.
                let recipient_field = field(&node.fields, "m_C285CBB2");
                let target_field = if recipient_field.is_null() {
                    field(&node.fields, "m_0F99C09F")
                } else {
                    recipient_field
                };
                let target_val = if target_field.is_null() {
                    Some(Value::Entity(site.entity))
                } else {
                    self.evaluate(id, node, target_field, caller)
                };
                if let Some(Value::Vector(delta)) =
                    self.evaluate(id, node, field(&node.fields, "m_direction"), caller)
                {
                    if delta.iter().all(|a| (*a as f32).is_finite()) {
                        let targets = match target_val {
                            Some(Value::Array(items)) => items,
                            Some(v @ Value::Entity(_)) => vec![v],
                            _ => Vec::new(),
                        };
                        for item in targets {
                            if let Value::Entity(entity) = item {
                                if entity == site.entity {
                                    let _ = self.world.apply_velocity_ops(
                                        site,
                                        self.machine.frame,
                                        &[VelocityOp::AddVector(delta)],
                                    );
                                } else if script_expr::valid_entity(entity) {
                                    let _ = self.world.queue_modify_health(
                                        site,
                                        entity,
                                        0.0,
                                        Some(delta),
                                    );
                                }
                            }
                        }
                    }
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_A807207A"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node)) =>
            {
                let site = self.site(id, node);
                if let Some(distance) = self
                    .evaluate(id, node, field(&node.fields, "m_6A79BD98"), caller)
                    .and_then(pool_number)
                    .filter(|d| d.is_finite() && *d > 0.0 && *d <= 32.0)
                {
                    if let Some(frame) = self.machine.frame.checked_add(1) {
                        let _ = self.world.queue_blink(site, frame, distance);
                    }
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_CFCE55DC"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node)) =>
            {
                let site = self.site(id, node);
                let target_field = field(&node.fields, "m_target");
                let targets_self = target_field.is_null()
                    || matches!(
                        self.evaluate(id, node, target_field, caller),
                        Some(Value::Entity(entity)) if entity == site.entity
                    );
                if targets_self {
                    if let Some(Value::Vector(dest)) =
                        self.evaluate(id, node, field(&node.fields, "m_AF774F7D"), caller)
                    {
                        if let (Some(relocation), Some(frame)) =
                            (Relocation::new(dest), self.machine.frame.checked_add(1))
                        {
                            let _ = self.world.queue_scripted_motion(
                                site,
                                frame,
                                ScriptedMotion::Teleport(relocation),
                            );
                        }
                    }
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_B6E3C77D"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node)) =>
            {
                self.run_create_entity(id, node, caller)?;
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_0B0BABC6"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node)) =>
            {
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_08D6BA6E"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node)) =>
            {
                self.run_authored_raycast(id, node, caller)?;
                if node.remote >= 0 && node.is_networked() {
                    let _ = self.capture_frame_action(id, node);
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_147B34C6"
                if registration.permits((self.graph(id).index, node.pos) == (0x180a, 22)) =>
            {
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_88DE7AD3"
                if registration.permits((self.graph(id).index, node.pos) == (0x0c8c, 72)) =>
            {
                // In 104319 this base action forwards the authored phase handoff.
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_0F647E55" => {
                let Some(Value::Integer(team @ -1..=4)) =
                    self.evaluate(id, node, field(&node.fields, "m_67465E75"), None)
                else {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("entity team index"),
                    );
                    return Ok(false);
                };
                let Some(targets) = self.evaluate(id, node, field(&node.fields, "m_targets"), None)
                else {
                    return Ok(false);
                };
                let targets = match targets {
                    Value::Array(values) => values,
                    value => vec![value],
                };
                let site = self.site(id, node);
                for target in targets {
                    if let Value::Entity(entity) = target {
                        if script_expr::valid_entity(entity)
                            && !self.world.assign_team(site, entity, team as i8)
                        {
                            self.report(site, Issue::UnsupportedField("entity team assignment"));
                            return Ok(false);
                        }
                    }
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_4C3509FB" | "STU_CBE8BDAA" => self.insert_array(id, node, caller, depth),
            "STUStatescriptActionPlayScript" => self.play_script(id, node, depth),
            "STU_1C2CC6D5" => {
                let destination = field(&node.fields, "m_26E3B366");
                match script_expr::dynamic(destination) {
                    Ok(Some(target)) => {
                        if target.id != 0 {
                            self.write(source_key(id, target), Value::Array(Vec::new()))?;
                        }
                    }
                    Ok(None) if destination.is_null() => {}
                    Ok(None) => {
                        self.report(
                            self.site(id, node),
                            Issue::UnsupportedField("array clear target"),
                        );
                        return Ok(false);
                    }
                    Err(error) => {
                        self.report(self.site(id, node), Issue::Expression(error));
                        return Ok(false);
                    }
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_DA54F8F7" => {
                let output = match script_expr::dynamic(field(&node.fields, "m_26E3B366")) {
                    Ok(Some(output)) if output.id != 0 => output,
                    _ => {
                        self.report(
                            self.site(id, node),
                            Issue::UnsupportedField("array removal destination"),
                        );
                        return Ok(false);
                    }
                };
                let target = source_key(id, output);
                if let Value::Array(mut values) = self.machine.value(target, None) {
                    let value_field = field(&node.fields, "m_value");
                    if !value_field.is_null() {
                        if let Some(remove_val) = self.evaluate(id, node, value_field, None) {
                            let before_len = values.len();
                            match remove_val {
                                Value::Array(items) => {
                                    for _ in 0..values.len() {
                                        self.spend("value array removal")?;
                                    }
                                    values.retain(|existing| {
                                        !items.iter().any(|item| equal(existing, item))
                                    });
                                }
                                single => {
                                    for _ in 0..values.len() {
                                        self.spend("value array removal")?;
                                    }
                                    values.retain(|existing| !equal(existing, &single));
                                }
                            }
                            if values.len() != before_len {
                                self.write(target, Value::Array(values))?;
                            }
                        }
                    } else {
                        let index = self
                            .evaluate_at_with_initial(
                                self.site(id, node),
                                field(&node.fields, "m_index"),
                                None,
                                Value::Integer(-1),
                            )
                            .map(|value| script_expr::to_int(&value, -1))
                            .unwrap_or(-1);
                        if let Ok(index) = usize::try_from(index) {
                            if index < values.len() {
                                for _ in index..values.len() {
                                    self.spend("ordered array removal")?;
                                }
                                values.remove(index);
                                self.write(target, Value::Array(values))?;
                            }
                        }
                    }
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_BC5E4622" if node.is_action() && node.remote == -1 => {
                self.cycle_index(id, node, depth)
            }
            "STU_42578342"
                if node.is_action()
                    && (participant_filter(node).is_some()
                        || placement_collection_tag(node).is_some()) =>
            {
                if !self.collect_targets(id, node)? {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            // Effects without the dynamic operand already use the base action.
            // The alternate shape remains limited to the verified placements.
            "STUStatescriptActionEffect"
                if field(&node.fields, "m_37B02425").is_null()
                    || (registration.permits(matches!(
                        (self.graph(id).index, node.pos),
                        (0x01c7, 74) | (0x0257, 32) | (0x01c6, 37 | 38)
                    )) && script_expr::native_shape(
                        field(&node.fields, "m_3E3E203A"),
                        "STU_B5A0CAF0",
                        None,
                    ) && asset_guid(field(field(&node.fields, "m_effect"), "m_effect"))
                        == Some(match self.graph(id).index {
                            0x01c7 => 0x0300_0000_0000_1ba9,
                            0x01c6 if node.pos == 37 => 0x0300_0000_0000_03e0,
                            0x01c6 => 0x0300_0000_0000_05a8,
                            _ => 0x0300_0000_0000_330f,
                        })
                        && field(field(&node.fields, "m_effect"), "m_resourceKey").is_null()
                        && field(&node.fields, "m_dataFlow").is_null()) =>
            {
                let effect = field(&node.fields, "m_effect");
                let legacy_self_effect = field(&node.fields, "m_37B02425").is_null()
                    && script_expr::native_shape(
                        field(&node.fields, "m_3E3E203A"),
                        "STU_B5A0CAF0",
                        None,
                    )
                    && effect["$"] == "STUConfigVarEffect"
                    && script_expr::native_fields(effect, &["m_effect", "m_resourceKey"])
                    && field(effect, "m_resourceKey").is_null()
                    && asset_guid(field(effect, "m_effect"))
                        .is_some_and(|guid| guid >> 48 == 0x0300);
                if legacy_self_effect || (node.remote >= 0 && node.is_networked()) {
                    self.capture_frame_action(id, node);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STUStatescriptActionEffect"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node)) =>
            {
                if node.remote >= 0 && node.is_networked() {
                    self.capture_frame_action(id, node);
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_187D5125" => {
                let graph = self.graph(id);
                let abilities: Vec<_> = self.machine.snapshot.instances[&id]
                    .states
                    .iter()
                    .filter_map(|(&raw, state)| {
                        (state.active && matches!(state.kind, StateKind::Ability { .. }))
                            .then(|| graph.state(usize::from(raw)).map(|node| (raw, node)))
                            .flatten()
                    })
                    .collect();
                for (raw, ability) in abilities {
                    self.stop_ability(StateKey { instance: id, raw }, ability, depth + 1)?;
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_CAE23847" => Ok(false),
            "STU_3A276B3A" => {
                let condition = field(&node.fields, "m_condition");
                let allowed = if condition.is_null() {
                    true
                } else {
                    let Some(value) = self.evaluate(id, node, condition, caller) else {
                        return Ok(false);
                    };
                    truthy(&value)
                };
                if allowed && !self.send_game_message(id, node)? {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_D137ECA0" => {
                let condition = field(&node.fields, "m_D10618D1");
                let passed = if condition.is_null() {
                    true
                } else {
                    let Some(value) = self.evaluate(id, node, condition, caller) else {
                        return Ok(false);
                    };
                    truthy(&value)
                };
                if passed {
                    let target = field(&node.fields, "m_out_Var");
                    let value_expr = field(&node.fields, "m_value");
                    if !target.is_null() && !value_expr.is_null() {
                        if let Ok(Some(var)) = script_expr::lvalue(target) {
                            if let Some(value) = self.evaluate(id, node, value_expr, caller) {
                                self.write(source_key(id, var), value)?;
                            } else {
                                return Ok(false);
                            }
                        }
                    }
                    self.follow(id, node, "m_outPlug", caller, depth)
                } else {
                    self.follow(id, node, "m_08FBE734", caller, depth)
                }
            }
            "STU_008D30B1" | "STU_621AF478" | "STU_1F2DB0E9" => {
                for key in [
                    "m_targets",
                    "m_amount",
                    "m_1AC61055",
                    "m_20100AF4",
                    "m_DB744C76",
                    "m_16432044",
                    "m_6447237A",
                    "m_B384134B",
                    "m_AF872E86",
                    "m_E3798C00",
                ] {
                    let cfg = field(&node.fields, key);
                    if !cfg.is_null() && self.evaluate(id, node, cfg, caller).is_none() {
                        return Ok(false);
                    }
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STUStatescriptActionSendGameMessage" => {
                if !self.send_game_message(id, node)? {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_57692020" if node.is_action() => {
                let site = self.site(id, node);
                let message = node
                    .field("m_gameMessage.m_gameMessage")
                    .and_then(asset_guid);
                if !field(&node.fields, "m_8B34E9C3").is_null() {
                    self.report(site, Issue::UnsupportedField("routed game message targets"));
                    return Ok(false);
                }
                let Some(parameters) = self.game_message_parameters(id, node)? else {
                    return Ok(false);
                };
                let Some(message) = message else {
                    self.report(site, Issue::UnsupportedField("routed game message targets"));
                    return Ok(false);
                };
                let routed = self.world.route_game_message(site, message, &parameters);
                let local = self.machine.queue_entries_from(
                    self.graphs,
                    None,
                    Some(site.entity),
                    message,
                    parameters,
                    self.machine.now_ms,
                )? != 0;
                if !routed && !local {
                    self.report(site, Issue::UnsupportedField("routed game message targets"));
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_C43F9944"
                if registration.permits((self.graph(id).index, node.pos) == (0x180a, 28)) =>
            {
                let site = self.site(id, node);
                let message = POST_MATCH_COMPLETE;
                let delivered = if node.game_message_id() == Some(message)
                    && field(&node.fields, "m_params").is_null()
                {
                    let Some(parameters) = self.game_message_parameters(id, node)? else {
                        return Ok(false);
                    };
                    self.world.route_game_message(site, message, &parameters)
                } else {
                    false
                };
                if !delivered {
                    self.report(site, Issue::UnsupportedField("post-match completion"));
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_100EF8C2"
                if registration.permits((self.graph(id).index, node.pos) == (0x0cec, 11))
                    && node
                        .field("m_gameMessage.m_gameMessage")
                        .and_then(asset_guid)
                        == Some(0x0240_0000_0000_06f2)
                    && is_self_target(node, "m_targets")
                    && field(&node.fields, "m_condition").is_null()
                    && field(&node.fields, "m_params").is_null()
                    && field(&node.fields, "m_8B34E9C3").is_null() =>
            {
                // Client-only cue: the pinned server handler only forwards.
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_100EF8C2"
                if registration
                    .permits(self.graph(id).index == 0x1188 && matches!(node.pos, 58 | 59))
                    && node.is_action()
                    && node.is_networked()
                    && node
                        .field("m_gameMessage.m_gameMessage")
                        .and_then(asset_guid)
                        == Some(0x0240_0000_0000_0fce)
                    && script_expr::native_shape(
                        field(&node.fields, "m_targets"),
                        "STU_A3DEF368",
                        None,
                    ) =>
            {
                // The authored HUD announcement targets clients. Like the
                // reference client-message action, it has no server effect;
                // the client VM handles presentation from its own UI graph.
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_100EF8C2"
                if registration
                    .permits(self.graph(id).index == 0x0019 && matches!(node.pos, 48 | 50))
                    && is_self_target(node, "m_targets")
                    && node
                        .field("m_gameMessage.m_gameMessage")
                        .and_then(asset_guid)
                        == Some(0x0240_0000_0000_0173) =>
            {
                // Reload timing comes from the animation state. The message's
                // receiver is client-only.
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_100EF8C2"
                if registration.permits(self.graph(id).index == 0x0c8c)
                    && node.is_action()
                    && node.is_networked()
                    && node.remote >= 0
                    && matches!(
                        (
                            node.pos,
                            node.field("m_gameMessage.m_gameMessage")
                                .and_then(asset_guid)
                        ),
                        (265, Some(0x0240_0000_0000_06e0))
                            | (267 | 268, Some(0x0240_0000_0000_06e1))
                    ) =>
            {
                if !self.world.queue_mode_action(self.site(id, node)) {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("mode action delivery"),
                    );
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_100EF8C2"
                if registration.shape(
                    node.literal_game_message_id().is_some()
                        && is_self_target(node, "m_targets")
                        && field(&node.fields, "m_condition").is_null()
                        && field(&node.fields, "m_params").is_null()
                        && field(&node.fields, "m_8B34E9C3").is_null(),
                ) =>
            {
                if !self.capture_frame_action(id, node) {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("client message projection"),
                    );
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            // These placements resolve to the 104319 base action (POTG score credit).
            "STU_0FC6DAEA"
                if registration
                    .permits(self.graph(id).index == 0x0ca5 && matches!(node.pos, 66..=69))
                    || self
                        .world
                        .admits_generic_player_runtime(self.site(id, node)) =>
            {
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            // The reference dispatches this action through its base
            // continuation without reading the config. The authored shape
            // keeps the header with two null operands and unlinked plugs —
            // the same no-payload form the earlier positions carry — so the
            // continuation never needs a position allowlist.
            "STU_9F3FE778"
                if registration.shape(
                    node.state.is_none()
                        && node.remote < 0
                        && !node.server_only
                        && field(&node.fields, "m_5328E4F8").is_null()
                        && field(&node.fields, "m_value").is_null()
                        && field(&node.fields, "m_BF5B22B7").is_null()
                        && field(&node.fields, "m_8BF03679").is_null()
                        && field(&node.fields, "m_A2287776").as_u64() == Some(0)
                        && field(&node.fields, "m_AED90719").as_u64() == Some(0)
                        && is_unlinked_plug(&node.fields, "m_inPlug", "STUStatescriptInputPlug")
                        && is_unlinked_plug(&node.fields, "m_outPlug", "STUStatescriptOutputPlug"),
                ) =>
            {
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_C43F9944"
                if registration.permits((self.graph(id).index, node.pos) == (0x0c8c, 236))
                    && field(&node.fields, "m_condition").is_null()
                    && field(&node.fields, "m_params").is_null()
                    && node
                        .field("m_gameMessage.m_gameMessage")
                        .and_then(asset_guid)
                        == Some(0x0240_0000_0000_08f9) =>
            {
                self.follow(id, node, "m_outPlug", caller, depth)
            }
            "STU_C43F9944"
                if registration.permits(self.graph(id).index == 0x0ce0)
                    && node.is_action()
                    && field(&node.fields, "m_condition").is_null()
                    && field(&node.fields, "m_params").is_null()
                    && matches!(
                        (
                            node.pos,
                            node.field("m_gameMessage.m_gameMessage")
                                .and_then(asset_guid)
                        ),
                        (71, Some(0x0240_0000_0000_08e1)) | (72..=76, Some(0x0240_0000_0000_08e2))
                    ) =>
            {
                // The 104319 dedicated script VM follows the action's continuation.
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_CEBDAF17"
                if registration.shape(
                    is_stat_action(node)
                        || (node.runs_on_server()
                            && node.is_action()
                            && !node.is_state()
                            && self.world.player_stats_sink_ready(self.site(id, node))),
                ) =>
            {
                let site = self.site(id, node);
                let stats_available = if is_self_target(node, "m_targets") {
                    self.world.player_stats_available(site)
                } else {
                    self.world.player_stats_service_available(site)
                };
                if stats_available == Some(true) && self.world.player_stats_sink_ready(site) {
                    let targets: Vec<u32> = if is_self_target(node, "m_targets") {
                        vec![site.entity]
                    } else {
                        match self.evaluate(id, node, field(&node.fields, "m_targets"), None) {
                            Some(Value::Entity(entity)) if entity != 0 => vec![entity],
                            Some(Value::Array(items)) => items
                                .into_iter()
                                .filter_map(|item| match item {
                                    Value::Entity(entity) if entity != 0 => Some(entity),
                                    _ => None,
                                })
                                .collect(),
                            _ => Vec::new(),
                        }
                    };
                    let amount = self
                        .evaluate(id, node, field(&node.fields, "m_amount"), None)
                        .and_then(|value| match value {
                            Value::Integer(n) => Some(n as f64),
                            Value::Float(f) if f.is_finite() => Some(f),
                            _ => None,
                        });
                    if let Some(amount) = amount.filter(|&a| a > 0.0) {
                        let mut guids = Vec::new();
                        if let Some(guid) =
                            asset_guid(field(&node.fields, "m_stat")).filter(|g| g >> 48 == 0x0860)
                        {
                            guids.push(guid);
                        }
                        for entry in array_field(&node.fields, "m_stats") {
                            if let Some(guid) = asset_guid(entry).filter(|g| g >> 48 == 0x0860) {
                                guids.push(guid);
                            }
                        }
                        for target in targets {
                            for &guid in &guids {
                                let _ = self.world.record_player_stat(site, target, guid, amount);
                            }
                        }
                    }
                    return self.follow(id, node, "m_outPlug", caller, depth);
                }
                if stats_available != Some(false) {
                    self.report(site, Issue::UnsupportedAction(node.class.clone()));
                    return Ok(false);
                }
                // A missing stat service leaves the operands dormant.
                self.follow(id, node, "m_outPlug", caller, depth)
            }
            "STU_43B63AD0"
                if registration.shape(
                    node.state.is_none()
                        && !node.is_state()
                        && node.remote == -1
                        && (field(&node.fields, "m_ADEB6E05").as_bool() == Some(true)
                            || field(&node.fields, "m_ADEB6E05").as_u64() == Some(1)),
                ) =>
            {
                // This class uses the base Action continuation.
                self.follow(id, node, "m_outPlug", caller, depth)
            }
            "STU_FF3471E9" if registration.shape(is_horizontal_velocity_clamp(node)) => {
                let row = &array_field(&node.fields, "m_BC5E91CF")[0];
                let Some(low) = self
                    .evaluate(id, node, field(row, "m_8AD739CE"), None)
                    .and_then(pool_number)
                else {
                    return Ok(false);
                };
                let Some(high) = self
                    .evaluate(id, node, field(row, "m_8213EB22"), None)
                    .and_then(pool_number)
                else {
                    return Ok(false);
                };
                // Selector 1 clamps horizontal magnitude. A zero lower bound cannot
                // add velocity, so the host only needs to apply the upper cap.
                if low != 0.0
                    || !(high as f32).is_finite()
                    || high < 0.0
                    || !self.world.cap_horizontal_velocity(
                        self.site(id, node),
                        self.machine.frame,
                        high,
                    )
                {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", caller, depth)
            }
            "STU_FF3471E9" if registration.shape(is_vertical_velocity_impulse(node)) => {
                let rows = array_field(&node.fields, "m_BC5E91CF");
                let Some(reset) = self.evaluate(id, node, field(&rows[0], "m_9B7A63EA"), caller)
                else {
                    return Ok(false);
                };
                let Some(impulse) = self.evaluate(id, node, field(&rows[1], "m_9B7A63EA"), caller)
                else {
                    return Ok(false);
                };
                let site = self.site(id, node);
                let (Some(vertical), Value::Vector(delta)) = (pool_number(reset), impulse) else {
                    self.report(
                        site,
                        Issue::Expression(EvalError::MalformedConfig("velocity impulse operands")),
                    );
                    return Ok(false);
                };
                if !(vertical as f32).is_finite()
                    || !delta.iter().all(|&axis| (axis as f32).is_finite())
                    || !(vertical as f32 + delta[1] as f32).is_finite()
                {
                    self.report(
                        site,
                        Issue::Expression(EvalError::MalformedConfig("nonfinite velocity impulse")),
                    );
                    return Ok(false);
                }
                if !self
                    .world
                    .apply_velocity_impulse(site, self.machine.frame, vertical, delta)
                {
                    self.report(site, Issue::UnsupportedField("velocity impulse service"));
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", caller, depth)
            }
            "STU_FF3471E9"
                if registration.shape({
                    let rows = array_field(&node.fields, "m_BC5E91CF");
                    matches!(rows, [row] if matches!(
                        row.get("$").and_then(Json::as_str),
                        Some("STU_748FC65A" | "STU_95A10547")
                    ) && field(row, "m_priority").is_null()
                        && row.get(if row.get("$").and_then(Json::as_str) == Some("STU_748FC65A") {
                            "m_A9561CA0"
                        } else {
                            "m_CFEC5F76"
                        }).and_then(Json::as_u64) == Some(1))
                }) =>
            {
                let rows = array_field(&node.fields, "m_BC5E91CF");
                let [row] = rows else { return Ok(false) };
                let cap = row.get("$").and_then(Json::as_str) == Some("STU_748FC65A");
                let selector = if cap { "m_A9561CA0" } else { "m_CFEC5F76" };
                if row.get(selector).and_then(Json::as_u64) != Some(1) {
                    return Ok(false);
                }
                let Some(value) = self.evaluate(id, node, field(row, "m_9B7A63EA"), None) else {
                    return Ok(false);
                };
                let site = self.site(id, node);
                if !self
                    .world
                    .edit_velocity(site, self.machine.frame, value.clone(), cap)
                {
                    if !self.world.admits_generic_player_runtime(site) {
                        return Ok(false);
                    }
                    let op = match (value, cap) {
                        (Value::Vector(v), false) if v.iter().all(|a| (*a as f32).is_finite()) => {
                            Some(VelocityOp::SetVector(v))
                        }
                        (Value::Float(max), true) if (max as f32).is_finite() && max >= 0.0 => {
                            Some(VelocityOp::CapSpeed {
                                axis: VelocityAxis::Horizontal,
                                max,
                            })
                        }
                        (Value::Integer(max), true) if max >= 0 => Some(VelocityOp::CapSpeed {
                            axis: VelocityAxis::Horizontal,
                            max: max as f64,
                        }),
                        _ => None,
                    };
                    if let Some(op) = op {
                        let _ = self
                            .world
                            .apply_velocity_ops(site, self.machine.frame, &[op]);
                    }
                }
                self.follow(id, node, "m_outPlug", caller, depth)
            }
            "STU_FF3471E9" if self.world.admits_velocity_ops(self.site(id, node)) => {
                self.apply_generic_velocity_ops(id, node, caller);
                self.follow(id, node, "m_outPlug", caller, depth)
            }
            "STU_D087B558"
                if registration.shape(
                    is_self_target(node, "m_target")
                        && field(&node.fields, "m_instigator").is_null()
                        && node
                            .field("m_D7DDEEAD.m_value")
                            .and_then(Json::as_u64)
                            .is_some(),
                ) =>
            {
                // Continue through this authored action as the reference fallback does.
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_D087B558"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node)) =>
            {
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_6FEE499E"
                if registration.shape(matches!(
                    field(&node.fields, "m_93CDFD2F").as_u64(),
                    Some(0 | 1)
                )) =>
            {
                // Movement ability state-reset action (used on Blink, Jump Jet, Grapple, GA, Uppercut).
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STUStatescriptActionCriteria" => {
                self.play_actor_criterion(id, node);
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_7106C356" => {
                if !matches!(
                    node.field("m_text").and_then(|text| text["$"].as_str()),
                    Some("STU_E7579408" | "STU_919FD47C" | "STUConfigVarExpression")
                ) || !self.capture_frame_action(id, node)
                {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("callout action"),
                    );
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STUStatescriptActionEffect" => {
                // The captured 104319 reference runs this presentation-only
                // action as a continuation no-op; the server executes no
                // effect here. The handful of presentation graphs that also
                // replicate frame-action variables are unrelated locations,
                // and their projection rows already flow through the frame
                // action variable table.
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_D38D0035" | "STU_6E5C5F66" => {
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_631D36C3" | "STU_71FE9852" | "STU_94771561"
                if node.is_action() && node.remote == -1 =>
            {
                // These classes inherit the native Action handler. Its prediction
                // notification does not read their cosmetic payload.
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_545AB3B8" => {
                // The captured 104319 registry has no exact action binding:
                // its Action base forwards without evaluating loadout/target.
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            // The reference has no model for this action: its fallback only
            // follows m_outPlug and reports the path as taken. The native
            // effect, if any, is unverified, so only the payload-free shape
            // every build 104319 instance has is accepted.
            "STU_E9694EFD" if is_bare_header_action(node) => {
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_22926252"
                if field(&node.fields, "m_67B81D25").is_null()
                    && field(&node.fields, "m_EB35D2F1").is_null() =>
            {
                self.post(id, Event::ExitInstance)?;
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_3D419B63"
                if registration.shape(
                    is_self_target(node, "m_targets")
                        && node
                            .field("m_category")
                            .and_then(asset_guid)
                            .is_some_and(|category| category >> 48 == 0x01e0)
                        && self
                            .world
                            .voice_category_service_available(self.site(id, node))
                            == Some(false),
                ) =>
            {
                // This operand is a voice category. With no native voice service,
                // the host has no category operation to apply.
                self.follow(id, node, "m_outPlug", caller, depth)?;
                Ok(true)
            }
            "STU_12F5D52D" => {
                let mut complete = true;
                for item in array_field(&node.fields, "m_143D4C5B") {
                    if item.is_object() {
                        complete = self.store(id, node, item, false)? && complete;
                    }
                }
                if complete {
                    self.follow(id, node, "m_outPlug", None, depth)?;
                }
                Ok(complete)
            }
            "STU_821116A6" => {
                let Some(container) =
                    self.evaluate(id, node, field(&node.fields, "m_814F8EC3"), caller)
                else {
                    return Ok(false);
                };
                let Some(value) = self.evaluate(id, node, field(&node.fields, "m_value"), caller)
                else {
                    return Ok(false);
                };
                if !script_expr::contains(&container, &value) {
                    return self.follow(id, node, "m_falsePlug", caller, depth);
                }
                Ok(self.follow(id, node, "m_truePlug", caller, depth)?
                    || (node.links("m_truePlug").next().is_none()
                        && node.links("m_falsePlug").next().is_none()))
            }
            "STU_3387AB5D" | "STU_7DEB522D" => {
                let mut pending_press_consume: Option<(u8, u64)> = None;
                let condition = if node.class == "STU_7DEB522D" {
                    let fresh_press_only =
                        configured(node, "m_87F97379") && !configured(node, "m_00994FF0");
                    self.logical_button_id(id, node, None)
                        .is_some_and(|button| {
                            if !self.effective_button_held(button) {
                                return false;
                            }
                            if fresh_press_only {
                                let press = self
                                    .machine
                                    .button_press_ms
                                    .iter()
                                    .find(|(b, _, _)| *b == button)
                                    .map(|&(_, ts, seq)| (ts, seq));
                                let caller_start = caller
                                    .and_then(|key| self.state(key))
                                    .map(|state| state.start_ms)
                                    .unwrap_or(self.machine.now_ms);
                                match press {
                                    Some((ts, seq))
                                        if ts >= caller_start
                                            && self
                                                .machine
                                                .consumed_button_press
                                                .get(&(id, node.pos, button))
                                                != Some(&seq) =>
                                    {
                                        if node.links("m_truePlug").next().is_some() {
                                            pending_press_consume = Some((button, seq));
                                        }
                                        true
                                    }
                                    _ => false,
                                }
                            } else {
                                true
                            }
                        })
                } else {
                    let active = if (self.graph(id).index, node.pos) == (0x0c87, 21) {
                        self.world.objective_route_active(self.site(id, node))
                    } else {
                        None
                    };
                    if let Some(active) = active {
                        active
                    } else {
                        let Some(value) =
                            self.evaluate(id, node, field(&node.fields, "m_condition"), caller)
                        else {
                            return Ok(false);
                        };
                        truthy(&value)
                    }
                };
                if !condition {
                    return self.follow(id, node, "m_falsePlug", caller, depth);
                }
                let prev_consumed = pending_press_consume.and_then(|(button, seq)| {
                    self.machine
                        .consumed_button_press
                        .insert((id, node.pos, button), seq)
                });
                let followed = self.follow(id, node, "m_truePlug", caller, depth);
                let taken = match followed {
                    Ok(taken) => taken,
                    Err(err) => {
                        if let Some((button, _)) = pending_press_consume {
                            if let Some(old) = prev_consumed {
                                self.machine
                                    .consumed_button_press
                                    .insert((id, node.pos, button), old);
                            } else {
                                self.machine
                                    .consumed_button_press
                                    .remove(&(id, node.pos, button));
                            }
                        }
                        return Err(err);
                    }
                };
                if !taken {
                    if let Some((button, _)) = pending_press_consume {
                        if let Some(old) = prev_consumed {
                            self.machine
                                .consumed_button_press
                                .insert((id, node.pos, button), old);
                        } else {
                            self.machine
                                .consumed_button_press
                                .remove(&(id, node.pos, button));
                        }
                    }
                }
                Ok(taken
                    || (node.links("m_truePlug").next().is_none()
                        && node.links("m_falsePlug").next().is_none()))
            }
            "STU_4E2BCAAB" => {
                let value = self.evaluate(id, node, field(&node.fields, "m_AA6E611E"), caller);
                let seconds = value
                    .and_then(pool_number)
                    .filter(|seconds| *seconds >= 0.0 && *seconds < 2_147_483.0);
                let state = caller.or_else(|| {
                    self.machine.snapshot.instances[&id]
                        .parent
                        .map(|(instance, raw)| StateKey { instance, raw })
                });
                let ready = if let Some(seconds) = seconds {
                    let delay = ((seconds * 1000.0) as f32).round() as u64;
                    let ready = state.and_then(|key| self.state(key)).is_some_and(|state| {
                        self.machine.now_ms.saturating_sub(state.start_ms) >= delay
                    });
                    if !ready {
                        if let Some(key) = caller {
                            if let Some(state) = self.state(key) {
                                let due = state.start_ms.saturating_add(delay);
                                self.machine.queues.retain(key.instance,|_,event|!matches!(event,Event::Timer(raw,0) if *raw==key.raw));
                                self.post_after(
                                    key.instance,
                                    due.saturating_sub(self.machine.now_ms),
                                    Event::Timer(key.raw, 0),
                                )?;
                            }
                        }
                    }
                    ready
                } else {
                    false
                };
                if !ready {
                    return self.follow(id, node, "m_falsePlug", caller, depth);
                }
                Ok(self.follow(id, node, "m_truePlug", caller, depth)?
                    || (node.links("m_truePlug").next().is_none()
                        && node.links("m_falsePlug").next().is_none()))
            }
            "STUStatescriptActionSwitch" => {
                let Some(value) = self.evaluate(id, node, field(&node.fields, "m_262AE982"), None)
                else {
                    return Ok(false);
                };
                let cases = array_field(&node.fields, "m_FDD34C25");
                let mut path = "m_CD38D5DB".to_owned();
                if field(&node.fields, "m_F0F0720B").as_u64() == Some(1) {
                    // Indexed switch mode (e.g. Wrecking Ball Adaptive Shield `1566` 0..6 enemy chimes).
                    let index = script_expr::to_int(&value, -1);
                    if let Ok(idx) = usize::try_from(index) {
                        if cases.get(idx).is_some_and(Json::is_object) {
                            path = format!("m_FDD34C25[{idx}]");
                        }
                    }
                } else {
                    for (number, case) in cases.iter().enumerate() {
                        if !case.is_object() {
                            continue;
                        }
                        let Some(candidate) = self.evaluate(id, node, field(case, "m_value"), None)
                        else {
                            return Ok(false);
                        };
                        if equal(&value, &candidate) {
                            path = format!("m_FDD34C25[{number}]");
                            break;
                        }
                    }
                }
                self.follow(id, node, &path, None, depth)?;
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            _ => self.execute_generic_or_unsupported_action(
                id,
                node,
                caller,
                depth,
                registration.rejected(),
            ),
        }
    }
}
