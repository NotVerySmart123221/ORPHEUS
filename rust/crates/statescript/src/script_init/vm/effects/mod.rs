//! StateScript continuous state effects, health pools, AI overrides, stacks, and weapon volleys.

use std::{collections::BTreeMap, sync::Arc};

use orpheus_runtime::format::parse_guid;
use serde_json::Value as Json;

use crate::{
    script_expr::{self, Scope, Variable, truthy},
    script_graph::{Node, asset_guid},
    script_modifiers::{DirectionModifier, Modifier, ModifierKey, Operation, SPEED_SLOT, narrow},
    script_runtime::{FRAME_MS, GAME_MODE_ENTITY, MAX_MOVEMENT_AXIS, PoolKind},
    script_wire::{Value, Variables},
};

use super::Vm;
use crate::script_init::{
    ABILITY_PUSHED, ABILITY_RUNNING, HUD_HEALTH, HUD_MAX_HEALTH, LINK_PRIORITY, MAX_PENDING_SHOTS,
    MAX_PLUG_DEPTH, OWNER_HEALTH, SCRIPT_SOURCE, SUBGRAPH_STATES,
    machine::{Event, LinkValue, StateKey, VarKey, VariableLink, Volley},
    shapes::{
        array_field, chase_lerp, chase_step, chase_value, configured, field, immediate_self_damage,
        named_temporary_shield, pool_kind, pool_number, raw_indices, same, shot_delay, source_key,
        stored,
    },
    types::{ChasePayload, InitFault, Issue, ReportedShot, ShotEvent, StateKind},
    world::{
        AiBehaviorRequest, AiControlOverride, AiFacing, AiWeaponOverride, PetSpawn, Site,
        TargetTagEffect, VelocityAxis, VelocityOp,
    },
};

mod kinematics_status;
mod motion_waves;
mod placement_cast;
mod tracking_ai;
mod weapons_stacks;

/// A ModifyHealth that finishes (`m_8B707686`) without the continuous flag
/// but with a period (`m_95F1FB0B`) applies its amount over that period.
pub(in crate::script_init) fn timed_health_spread(node: &Node) -> bool {
    node.class == "STUStatescriptStateModifyHealth"
        && field(&node.fields, "m_7B2B3F5C").as_u64() != Some(1)
        && field(&node.fields, "m_8B707686").as_u64() == Some(1)
        && !field(&node.fields, "m_95F1FB0B").is_null()
}

impl<'graph, 'world, 'machine> Vm<'graph, 'world, 'machine> {
    /// The authored spread period of a continuous ModifyHealth, in seconds.
    pub(in crate::script_init) fn modify_health_period(&mut self, id: u16, node: &Node) -> f64 {
        self.evaluate(id, node, field(&node.fields, "m_95F1FB0B"), None)
            .and_then(pool_number)
            .filter(|period| period.is_finite() && *period > 0.0)
            .unwrap_or(1.0)
    }

    pub(in crate::script_init) fn place_spray(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let unlock = self.evaluate(key.instance, node, field(&node.fields, "m_E441DC25"), None);
        let reach = self
            .evaluate(key.instance, node, field(&node.fields, "m_7F47658A"), None)
            .as_ref()
            .map_or(0.0, script_expr::to_float);
        let placement = match unlock {
            Some(Value::Asset(asset))
                if asset >> 48 == 0x0250
                    && asset & 0x0000_ffff_ffff_ffff != 0
                    && reach.is_finite()
                    && reach > 0.0 =>
            {
                match self.world.spray_placement(reach, self.command_frame) {
                    Some(hit) => hit.map(|hit| (asset, hit)),
                    None => {
                        self.report(self.site(key.instance, node), Issue::ObservationUnavailable);
                        None
                    }
                }
            }
            _ => None,
        };
        if let Some(state) = self.state_mut(key) {
            state.kind = StateKind::SprayPlacement(placement);
        }
        let plug = if placement.is_some() {
            "m_A39D2005"
        } else {
            "m_9254FB21"
        };
        self.follow(key.instance, node, plug, Some(key), depth)?;
        if placement.is_none() {
            self.post(key.instance, Event::Abort(key.raw))?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn begin_target_tag(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let add = field(&node.fields, "m_targetTags");
        let suppress = field(&node.fields, "m_44D1BE94");
        let (literal, present) = match (add.is_null(), suppress.is_null()) {
            (false, true) => (add, true),
            (true, false) => (suppress, false),
            _ => {
                self.report(site, Issue::UnsupportedField("target tag operands"));
                return Ok(());
            }
        };
        let Some(tag) = script_expr::target_tag_config(literal).filter(|&tag| tag != 0) else {
            self.report(site, Issue::UnsupportedField("target tag literal"));
            return Ok(());
        };
        let Some(Value::Entity(entity)) =
            self.evaluate(key.instance, node, field(&node.fields, "m_31714AFC"), None)
        else {
            self.report(site, Issue::UnsupportedField("target tag entity"));
            return Ok(());
        };
        let effect = TargetTagEffect {
            entity,
            tag,
            present,
        };
        if !self.world.set_target_tag_effect(site, effect, true) {
            self.report(site, Issue::UnsupportedField("target tag effect"));
            return Ok(());
        }
        let target_generation = self.world.room_body_generation(entity);
        self.state_mut(key).expect("active target tag").kind = StateKind::TargetTag {
            effect: Some(effect),
            target_generation,
        };
        Ok(())
    }

    pub(in crate::script_init) fn ai_behavior_value(
        &mut self,
        key: StateKey,
        node: &Node,
        name: &str,
        default: f64,
    ) -> Result<Option<Value>, InitFault> {
        let mut config = field(&node.fields, name);
        for _ in 0..MAX_PLUG_DEPTH {
            self.spend("AI behavior scalar")?;
            if config.is_null() {
                return Ok(Some(Value::Float(default)));
            }
            if script_expr::native_shape(config, "STU_06610EBC", Some("m_configVars")) {
                config = config
                    .get("m_configVars")
                    .and_then(Json::as_array)
                    .and_then(|items| items.first())
                    .unwrap_or(&Json::Null);
            } else {
                return Ok(self
                    .evaluate(key.instance, node, config, Some(key))
                    .map(|value| {
                        if value == Value::Null {
                            Value::Float(default)
                        } else {
                            value
                        }
                    }));
            }
        }
        self.report(
            self.site(key.instance, node),
            Issue::UnsupportedField("AI behavior config depth"),
        );
        Ok(None)
    }

    pub(in crate::script_init) fn update_ai_behavior(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let previous = match self.state(key).map(|state| state.kind) {
            Some(StateKind::AiBehavior { record }) => record,
            _ => return Ok(()),
        };
        let (priority, prefer_later) = if let Some(previous) = previous {
            (previous.priority, previous.prefer_later)
        } else {
            let cfg = field(&node.fields, "m_priority");
            if cfg.is_null() {
                (0.0, false)
            } else {
                if !script_expr::native_fields(cfg, &["m_priority", "m_resourceKey"])
                    || field(cfg, "$").as_str() != Some("STU_8A491388")
                    || !field(cfg, "m_resourceKey").is_null()
                    || !field(cfg, "m_priority")
                        .as_str()
                        .and_then(parse_guid)
                        .is_some_and(|guid| guid >> 48 == 0x0c40)
                {
                    self.report(
                        site,
                        Issue::UnsupportedField("AI behavior priority resource"),
                    );
                    return Ok(());
                }
                match script_expr::stack_priority(cfg) {
                    Ok(priority) => (f64::from(priority.level), priority.above_equals),
                    Err(error) => {
                        self.report(site, Issue::Expression(error));
                        return Ok(());
                    }
                }
            }
        };
        let Some(flag) = self.ai_behavior_value(key, node, "m_88881C38", 0.0)? else {
            return Ok(());
        };
        let mut shared = [0.0; 2];
        for (number, name) in shared.iter_mut().zip(["m_36998F8A", "m_44064F45"]) {
            let Some(value) = self.ai_behavior_value(key, node, name, 0.0)? else {
                return Ok(());
            };
            *number = script_expr::to_float(&value);
        }
        let (class, fields): (&'static str, &[(&str, f64)]) = match node.class.as_str() {
            "STU_B61E6681" => ("STU_B61E6681", &[("m_203D6B00", 0.0), ("m_weight", 0.0)]),
            "STU_CFA338CB" => (
                "STU_CFA338CB",
                &[
                    ("m_DC8A3A89", 0.0),
                    ("m_503D6044", 0.0),
                    ("m_157D72D1", 0.0),
                ],
            ),
            "STU_600E3C59" => (
                "STU_600E3C59",
                &[
                    ("m_D655C99A", 2.0),
                    ("m_width", 2.0),
                    ("m_weight", 0.0),
                    ("", 0.0),
                    ("m_B802CBBA", 1.0),
                ],
            ),
            _ => unreachable!("AI behavior class"),
        };
        let mut inputs = [0.0; 5];
        for (index, (name, default)) in fields.iter().enumerate() {
            if name.is_empty() {
                continue;
            }
            let Some(value) = self.ai_behavior_value(key, node, name, *default)? else {
                return Ok(());
            };
            inputs[index] = script_expr::to_float(&value);
        }
        if class == "STU_CFA338CB" {
            inputs[2] =
                f64::from((inputs[2] * f64::from((std::f64::consts::PI / 180.0) as f32)) as f32);
        }
        if class == "STU_600E3C59" {
            inputs[3] = f64::from(match field(&node.fields, "m_DD792FF0").as_u64() {
                Some(0) => 1.0f32 / 60.0,
                Some(1) => 0.05,
                Some(2) => 0.1,
                Some(4) => 0.5,
                _ => 0.2,
            });
        }
        if shared
            .iter()
            .chain(inputs.iter())
            .any(|value| !value.is_finite())
        {
            self.report(site, Issue::UnsupportedField("AI behavior finite inputs"));
            return Ok(());
        }
        let record = AiBehaviorRequest {
            class,
            priority,
            prefer_later,
            flag: truthy(&flag),
            shared,
            inputs,
        };
        match self.world.ai_behavior_request(site, record, true) {
            Some(true) => {
                self.state_mut(key).expect("active AI behavior").kind = StateKind::AiBehavior {
                    record: Some(record),
                }
            }
            Some(false) => (),
            None => self.report(site, Issue::UnsupportedField("AI behavior component")),
        }
        Ok(())
    }

    pub(in crate::script_init) fn refresh_contact(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let Some(value) = self.evaluate(
            key.instance,
            node,
            field(&node.fields, "m_53FCEDBF"),
            Some(key),
        ) else {
            return Ok(());
        };
        let targets = match value {
            Value::Array(items) => items,
            Value::Null => Vec::new(),
            value => vec![value],
        };
        let mut entities = Vec::with_capacity(targets.len());
        let generic_player = self.world.admits_generic_player_runtime(site);
        for value in targets {
            self.spend("contact effect target")?;
            let Value::Entity(entity) = value else {
                if generic_player {
                    continue;
                }
                self.report(site, Issue::UnsupportedField("contact effect target"));
                return Ok(());
            };
            if !script_expr::valid_entity(entity) {
                if generic_player {
                    continue;
                }
                self.report(site, Issue::UnsupportedField("contact effect target"));
                return Ok(());
            }
            entities.push(entity);
        }
        // The state admission already checked the immutable resource and sync binding.
        let resource = node.field("m_contactSet.m_contactSet").and_then(asset_guid);
        if !resource.is_some_and(|resource| {
            self.world
                .emit_contact_effect(site, site.entity, resource, &entities)
        }) {
            self.report(site, Issue::UnsupportedField("contact effect service"));
        }
        Ok(())
    }

    pub(in crate::script_init) fn begin_npc_health_change(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        if self.world.modify_health(site, 0) {
            self.register_tick(key, self.machine.now_ms);
            return Ok(());
        }
        if let Some(damage) = immediate_self_damage(node, key.raw) {
            if !damage.skip_dead_owner || !self.machine.owner_dead {
                return self.apply_npc_self_damage(site, damage.amount);
            }
            return Ok(());
        }
        let Some(target) = self.creation_scalar(
            key.instance,
            node,
            field(&node.fields, "m_FA3ECC43"),
            Value::Null,
        )?
        else {
            return Ok(());
        };
        if target == Value::Array(Vec::new()) {
            return Ok(());
        }
        let config = field(&node.fields, "m_modifyHealth");
        if self.world.admits_generic_player_runtime(site) {
            let entities: Vec<u32> = match &target {
                Value::Entity(entity) if script_expr::valid_entity(*entity) => vec![*entity],
                Value::Array(items) => items
                    .iter()
                    .filter_map(|v| match *v {
                        Value::Entity(entity) if script_expr::valid_entity(entity) => Some(entity),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            if entities.is_empty() {
                return Ok(());
            }
            let amount = self
                .creation_scalar(key.instance, node, field(config, "m_amount"), Value::Null)?
                .and_then(pool_number)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(0.0);
            if amount > 0.0 {
                let is_heal = field(config, "m_93CDFD2F").as_u64() == Some(0);
                let delta = if is_heal { amount } else { -amount };
                for entity in entities {
                    let _ = self.world.queue_health_change(site, entity, delta);
                }
            }
            self.post(key.instance, Event::Finish(key.raw))?;
            return Ok(());
        }
        if self.world.admits_generic_player_runtime(site) {
            if let Value::Entity(target) = target {
                if script_expr::valid_entity(target)
                    && target != site.entity
                    && field(config, "m_93CDFD2F").as_u64() == Some(1)
                {
                    if let Some(amount) = self
                        .creation_scalar(
                            key.instance,
                            node,
                            field(config, "m_amount"),
                            Value::Null,
                        )?
                        .and_then(pool_number)
                        .filter(|amount| (0.0..=f64::from(f32::MAX)).contains(amount))
                    {
                        let _ = self.world.queue_modify_health(
                            site,
                            target,
                            -f64::from(amount as f32),
                            None,
                        );
                    }
                }
            }
            self.post(key.instance, Event::Finish(key.raw))?;
            return Ok(());
        }
        let Value::Entity(target) = target else {
            self.report(site, Issue::UnsupportedField("NPC damage target"));
            return Ok(());
        };
        if node.pos != 38
            || target == site.entity
            || !script_expr::valid_entity(target)
            || field(config, "m_93CDFD2F").as_u64() != Some(1)
            || !field(&node.fields, "m_95F1FB0B").is_null()
        {
            self.report(site, Issue::UnsupportedField("NPC health service"));
            return Ok(());
        }
        for name in ["m_instigator", "m_724CBA57"] {
            if self.creation_scalar(key.instance, node, field(config, name), Value::Null)?
                != Some(Value::Entity(site.entity))
            {
                self.report(site, Issue::UnsupportedField("NPC damage source"));
                return Ok(());
            }
        }
        let Some(amount) = self
            .creation_scalar(key.instance, node, field(config, "m_amount"), Value::Null)?
            .and_then(pool_number)
            .filter(|amount| (0.0..=f64::from(f32::MAX)).contains(amount))
        else {
            self.report(site, Issue::UnsupportedField("NPC damage amount"));
            return Ok(());
        };
        let amount = f64::from(amount as f32);
        if self.world.explosion_damage(site, target, amount) {
            self.post(key.instance, Event::Finish(key.raw))?;
        } else {
            self.report(
                site,
                Issue::UnsupportedField("NPC explosion damage service"),
            );
        }
        Ok(())
    }

    pub(in crate::script_init) fn apply_npc_self_damage(
        &mut self,
        site: Site,
        amount: f64,
    ) -> Result<(), InitFault> {
        if !self.world.self_damage(site, amount) {
            self.report(site, Issue::UnsupportedField("NPC self damage service"));
        }
        self.publish_health_totals(site)
    }

    pub(in crate::script_init) fn update_named_shield_decay(
        &mut self,
        key: StateKey,
        node: &Node,
        elapsed_ms: u64,
    ) -> Result<bool, InitFault> {
        let site = self.site(key.instance, node);
        if self.machine.owner_dead {
            self.post(key.instance, Event::Finish(key.raw))?;
            return Ok(false);
        }
        let identifier = script_expr::named_shield_identifier(field(&node.fields, "m_7BE02F89"))
            .expect("validated named shield identifier");
        let effect = field(&node.fields, "m_modifyHealth");
        let Some(rate) = self
            .creation_scalar(key.instance, node, field(effect, "m_amount"), Value::Null)?
            .and_then(pool_number)
            .filter(|rate| *rate > 0.0 && *rate <= f64::from(f32::MAX))
        else {
            self.report(site, Issue::UnsupportedField("named shield decay rate"));
            return Ok(false);
        };
        let amount = rate * (elapsed_ms as f64 / 1_000.0);
        let Some(remaining) = self.world.drain_temporary_shield(site, identifier, amount) else {
            self.report(site, Issue::UnsupportedField("named shield decay service"));
            return Ok(false);
        };
        if elapsed_ms != 0 {
            self.publish_health_totals(site)?;
        }
        if remaining <= 0.0 {
            self.post(key.instance, Event::Finish(key.raw))?;
            return Ok(false);
        }
        Ok(true)
    }

    pub(in crate::script_init) fn begin_shield_recharge(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        if !script_expr::valid_entity(site.entity) || !self.world.recharge_shields(site, 0.0) {
            self.report(site, Issue::UnsupportedField("shield recharge service"));
            return Ok(());
        }
        self.register_tick(key, self.machine.now_ms);
        Ok(())
    }

    pub(in crate::script_init) fn tick_shield_recharge(
        &mut self,
        key: StateKey,
        elapsed_ms: u64,
    ) -> Result<(), InitFault> {
        if self.machine.owner_dead || elapsed_ms == 0 {
            return Ok(());
        }
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("shield recharge");
        let site = self.site(key.instance, node);
        let config = field(&node.fields, "m_modifyHealth");
        let rate = self
            .creation_scalar(key.instance, node, field(config, "m_amount"), Value::Null)?
            .and_then(pool_number)
            .filter(|rate| (0.0..=f64::from(f32::MAX)).contains(rate));
        let Some(rate) = rate else {
            self.report(site, Issue::UnsupportedField("shield recharge rate"));
            return Ok(());
        };
        if !self
            .world
            .recharge_shields(site, rate * elapsed_ms as f64 / 1000.0)
        {
            self.report(site, Issue::UnsupportedField("shield recharge service"));
        }
        self.publish_health_totals(site)
    }

    pub(in crate::script_init) fn refresh_ground_ray(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let fields = &node.fields;
        let segment = &fields["m_F5732403"];
        let origin = self.evaluate_at(site, &fields["m_3BC31C57"], None);
        let direction = self.evaluate_at(site, &segment["m_direction"], None);
        let length = self
            .evaluate_at(site, &segment["m_6A79BD98"], None)
            .and_then(pool_number);
        let (Some(Value::Vector(origin)), Some(Value::Vector(direction)), Some(length)) =
            (origin, direction, length)
        else {
            self.report(site, Issue::UnsupportedField("ground ray geometry"));
            return Ok(());
        };
        if !length.is_finite() || length <= 0.0 || direction != [0.0, -1.0, 0.0] {
            self.report(site, Issue::UnsupportedField("ground ray segment"));
            return Ok(());
        }
        let Some(hit) =
            self.world
                .ability_ground_ray(site, self.machine.frame, origin, direction, length)
        else {
            self.report(site, Issue::UnsupportedField("ground ray collision scene"));
            return Ok(());
        };
        let output = |field: &str| {
            let variable = script_expr::lvalue(&fields["m_target"][field])
                .ok()
                .flatten()
                .expect("ground ray output");
            source_key(key.instance, variable)
        };
        if let Some(contact) = hit.as_ref() {
            self.write(output("m_5ED803CF"), Value::Vector(contact.point))?;
        }
        self.write(output("m_7BA44A69"), Value::Bool(hit.is_some()))?;
        self.register_tick(key, self.machine.now_ms);
        Ok(())
    }

    pub(in crate::script_init) fn refresh_summoner_beam_ray(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let segment = field(&node.fields, "m_F5732403");
        let offset = self
            .evaluate(key.instance, node, field(&node.fields, "m_3BC31C57"), None)
            .and_then(|v| match v {
                Value::Vector(pos) if pos.iter().all(|a| a.is_finite()) => Some(pos),
                _ => None,
            });
        let reference = if field(&node.fields, "m_56B8547E").is_null() {
            None
        } else {
            match self.evaluate(key.instance, node, field(&node.fields, "m_56B8547E"), None) {
                Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => Some(entity),
                _ => None,
            }
        };
        let origin = match (reference, offset) {
            (Some(entity), Some(offset)) => self.world.body_bone_point(entity, 0, offset),
            (Some(entity), None) => self
                .world
                .body_eye_position(entity)
                .or_else(|| self.world.position(entity)),
            (None, offset) => offset,
        };
        let (direction, length) = if segment.get("$").and_then(Json::as_str) == Some("STU_E5D454BA")
        {
            let end_pos =
                match self.evaluate(key.instance, node, field(segment, "m_BD631144"), None) {
                    Some(Value::Vector(pos)) if pos.iter().all(|a| a.is_finite()) => Some(pos),
                    _ => {
                        match self.evaluate(key.instance, node, field(segment, "m_entity"), None) {
                            Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => {
                                self.world.position(entity)
                            }
                            _ => None,
                        }
                    }
                };
            match (origin.or_else(|| self.world.position(site.entity)), end_pos) {
                (Some(start), Some(end)) => {
                    let delta = [end[0] - start[0], end[1] - start[1], end[2] - start[2]];
                    let dist = delta[0].hypot(delta[1]).hypot(delta[2]);
                    if dist.is_finite() && dist > 1e-6 {
                        (Some(delta.map(|a| a / dist)), Some(dist))
                    } else {
                        (None, None)
                    }
                }
                _ => (None, None),
            }
        } else {
            let direction = self
                .evaluate(key.instance, node, field(segment, "m_direction"), None)
                .and_then(|v| match v {
                    Value::Vector(dir) if dir.iter().all(|a| a.is_finite()) => Some(dir),
                    _ => None,
                });
            let length = self
                .evaluate(key.instance, node, field(segment, "m_6A79BD98"), None)
                .and_then(pool_number)
                .filter(|len| len.is_finite() && *len > 0.0);
            (direction, length)
        };
        let radius = self
            .evaluate(key.instance, node, field(&node.fields, "m_57DAE1B5"), None)
            .and_then(pool_number)
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(0.0);
        let filter = {
            let primary = field(&node.fields, "m_filter");
            if !primary.is_null() {
                primary
            } else {
                field(&node.fields, "m_3D667CE3")
            }
        };
        let generic = self
            .world
            .generic_beam_contact(site, origin, direction, length, radius, filter);
        let (entity, hit, point, normal, distance) = if let Some(contact) = generic {
            (
                contact.entity,
                contact.hit,
                contact.point,
                contact.normal,
                contact.distance,
            )
        } else if let Some(contact) = self.world.summoner_beam_contact(site) {
            (contact.entity, contact.hit, None, None, None)
        } else {
            self.report(site, Issue::UnsupportedField("Summoner beam ray service"));
            return Ok(());
        };
        let outputs = field(&node.fields, "m_target");
        for (name, value) in [
            ("m_692DFF72", entity.map_or(Value::Null, Value::Entity)),
            ("m_750377AA", Value::Bool(hit)),
            ("m_7BA44A69", Value::Bool(hit)),
            ("m_0CBF2A15", Value::Bool(hit)),
        ] {
            if let Some(output) = script_expr::lvalue(field(outputs, name))
                .map_err(|_| InitFault::InvalidRoot(key.instance))?
            {
                self.write(source_key(key.instance, output), value)?;
            }
        }
        for (name, vector) in [
            ("m_5ED803CF", point),
            ("m_F2F8606D", point),
            ("m_A7C2505B", normal),
        ] {
            if let Some(vector) = vector {
                if let Some(output) = script_expr::lvalue(field(outputs, name))
                    .map_err(|_| InitFault::InvalidRoot(key.instance))?
                {
                    self.write(source_key(key.instance, output), Value::Vector(vector))?;
                }
            }
        }
        if let Some(distance) = distance {
            if let Some(output) = script_expr::lvalue(field(outputs, "m_98DC2D67"))
                .map_err(|_| InitFault::InvalidRoot(key.instance))?
            {
                self.write(source_key(key.instance, output), Value::Float(distance))?;
            }
        }
        self.register_tick(key, self.machine.now_ms);
        Ok(())
    }

    pub(in crate::script_init) fn apply_generic_modify_health(
        &mut self,
        key: StateKey,
        node: &Node,
        elapsed_ms: Option<u64>,
    ) -> Result<(), InitFault> {
        let targets = self.evaluate_modify_health_targets(key, node);
        if targets.is_empty() {
            return Ok(());
        }
        self.apply_generic_modify_health_to_targets(key, node, elapsed_ms, &targets)
    }

    /// Retail `m_DD792FF0 == 1` (`STUStatescriptStateModifyHealth` on-target-enter mode,
    /// e.g. Wrecking Ball Fireball `0x1203:63`): fire once for each entity entering the
    /// tracked target set, and allow a fresh hit only after that entity leaves and re-enters.
    pub(in crate::script_init) fn apply_generic_modify_health_on_enter(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<bool, InitFault> {
        let current = self.evaluate_modify_health_targets(key, node);
        let previous = self
            .state(key)
            .map(|state| state.tracked_targets.as_slice())
            .unwrap_or(&[]);
        let newly_entered: Vec<u32> = current
            .iter()
            .copied()
            .filter(|entity| !previous.contains(entity))
            .collect();
        if let Some(state) = self.state_mut(key) {
            state.tracked_targets = current;
        }
        if newly_entered.is_empty() {
            return Ok(false);
        }
        self.apply_generic_modify_health_to_targets(key, node, None, &newly_entered)?;
        Ok(true)
    }

    pub(in crate::script_init) fn evaluate_modify_health_targets(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Vec<u32> {
        let id = key.instance;
        let site = self.site(id, node);
        let target_field = field(&node.fields, "m_FA3ECC43");
        let target_value = if target_field.is_null() {
            Value::Entity(site.entity)
        } else {
            match self.evaluate(id, node, target_field, None) {
                Some(value) => value,
                None => return Vec::new(),
            }
        };
        let items = match target_value {
            Value::Array(items) => items,
            Value::Null => Vec::new(),
            other => vec![other],
        };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            if let Value::Entity(target) = item {
                if script_expr::valid_entity(target) && !out.contains(&target) {
                    out.push(target);
                }
            }
        }
        out
    }

    pub(in crate::script_init) fn apply_generic_modify_health_to_targets(
        &mut self,
        key: StateKey,
        node: &Node,
        elapsed_ms: Option<u64>,
        targets: &[u32],
    ) -> Result<(), InitFault> {
        if self.machine.owner_dead || elapsed_ms == Some(0) || targets.is_empty() {
            return Ok(());
        }
        let id = key.instance;
        let site = self.site(id, node);
        let effect = field(&node.fields, "m_modifyHealth");
        let target_lvalue = script_expr::lvalue(field(&node.fields, "m_FA3ECC43"))
            .ok()
            .flatten()
            .map(|var| source_key(id, var));
        let direct_knockback = if elapsed_ms.is_none() {
            match self.evaluate(id, node, field(effect, "m_1376B4DF"), None) {
                Some(Value::Vector(v))
                    if v.iter().all(|c| c.is_finite()) && {
                        let mag = v[0].hypot(v[1]).hypot(v[2]);
                        mag > 1e-4 && mag <= 45.0
                    } =>
                {
                    Some(v)
                }
                _ => None,
            }
        } else {
            None
        };
        let knockback = if elapsed_ms.is_none() && direct_knockback.is_none() {
            crate::script_init::Knockback::from_authored(effect, &mut |cfg| {
                self.evaluate(id, node, cfg, None).ok_or_else(|| {
                    script_expr::EvalError::UnsupportedConfig("modify health knockback".into())
                })
            })
        } else {
            None
        };
        let damage = field(effect, "m_93CDFD2F").as_u64() == Some(1);
        let kb_origin = if knockback.is_some() {
            let origin_field = field(effect, "m_C0139FA6");
            if origin_field.is_null() {
                self.world.position(site.entity)
            } else {
                match self.evaluate(id, node, origin_field, None) {
                    Some(Value::Vector(pos)) if pos.iter().all(|a| a.is_finite()) => Some(pos),
                    Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => {
                        self.world.position(entity)
                    }
                    _ => self.world.position(site.entity),
                }
            }
        } else {
            None
        };
        let loadout = {
            let l = field(effect, "m_loadout");
            asset_guid(field(l, "m_loadout")).or_else(|| match self.evaluate(id, node, l, None) {
                Some(Value::Asset(g)) if g != 0 => Some(g),
                _ => None,
            })
        };
        let instigator = match self.evaluate(id, node, field(effect, "m_instigator"), None) {
            Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => Some(entity),
            _ => None,
        };
        for &target in targets {
            if let Some(tk) = target_lvalue {
                self.machine
                    .links
                    .entry(tk)
                    .or_default()
                    .push(VariableLink {
                        state: key,
                        priority: crate::script_expr::StackPriority {
                            level: i8::MAX,
                            above_equals: true,
                        },
                        output: LinkValue::Fixed(Value::Entity(target)),
                        stack: false,
                    });
            }
            let mut amount = self
                .evaluate(id, node, field(effect, "m_amount"), None)
                .and_then(pool_number)
                .filter(|amount| amount.is_finite() && *amount > 0.0)
                .unwrap_or(0.0);
            if let Some(ms) = elapsed_ms {
                let period = self.modify_health_period(id, node);
                amount = f64::from((amount / period * (ms as f64 / 1000.0)) as f32);
                if !amount.is_finite() || amount <= 0.0 {
                    amount = 0.0;
                }
            }
            let delta = if amount > 0.0 {
                if damage { -amount } else { amount }
            } else {
                0.0
            };
            let mut hit_tags = crate::script_init::HitTags::EMPTY;
            for row in array_field(effect, "m_148F3152") {
                let tag_cfg = field(row, "m_EE3055BD");
                if let Some(guid) =
                    asset_guid(field(tag_cfg, "m_identifier")).or_else(|| {
                        match self.evaluate(id, node, tag_cfg, None) {
                            Some(Value::Asset(g)) if g != 0 => Some(g),
                            _ => None,
                        }
                    })
                {
                    let _ = hit_tags.push(guid);
                }
            }
            if let Some(tk) = target_lvalue {
                if let Some(list) = self.machine.links.get_mut(&tk) {
                    list.pop();
                    if list.is_empty() {
                        self.machine.links.remove(&tk);
                    }
                }
            }
            let impulse = direct_knockback.or_else(|| {
                let kb = knockback.as_ref()?;
                let origin = kb_origin?;
                let target_pos = self.world.position(target)?;
                let [dx, dy, dz] = std::array::from_fn(|axis| target_pos[axis] - origin[axis]);
                let distance = dx.hypot(dy).hypot(dz);
                if dx == 0.0 && dz == 0.0 {
                    let forward = self.world.forward(site.entity).unwrap_or([0.0; 3]);
                    kb.radial_delta([forward[0], forward[2]], distance, true, 1.0)
                } else {
                    kb.radial_delta([dx, dz], distance, true, 1.0)
                }
            });
            if delta != 0.0 || impulse.is_some() {
                let _ = self.world.queue_modify_health_with_instigator(
                    site, instigator, target, delta, impulse, loadout, hit_tags,
                );
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn refresh_generic_tracked_targets(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        if self.machine.owner_dead {
            return self.publish_tracked_targets(key, node, Vec::new());
        }
        let origin_field = field(&node.fields, "m_8DCA77B6");
        let offset_field = field(&node.fields, "m_05BE62DD");
        // Without a reference entity, the supplied center is already in world
        // coordinates. An expression may itself add a displacement to a body.
        let origin = if origin_field.is_null() {
            if offset_field.is_null() {
                site.entity
            } else {
                0
            }
        } else {
            match self.evaluate(id, node, origin_field, None) {
                Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => entity,
                _ => return self.publish_tracked_targets(key, node, Vec::new()),
            }
        };
        let offset = if offset_field.is_null() {
            [0.0; 3]
        } else {
            match self.evaluate(id, node, offset_field, None) {
                Some(Value::Vector(v)) if v.iter().all(|a| a.is_finite()) => v,
                Some(Value::Entity(body)) if origin == 0 && script_expr::valid_entity(body) => {
                    let Some(pos) = self.world.position(body) else {
                        return self.publish_tracked_targets(key, node, Vec::new());
                    };
                    pos
                }
                _ => return self.publish_tracked_targets(key, node, Vec::new()),
            }
        };
        let radius = self
            .evaluate(id, node, field(&node.fields, "m_radius"), None)
            .and_then(pool_number)
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(0.0);
        if radius <= 0.0 {
            return self.publish_tracked_targets(key, node, Vec::new());
        }
        let local_space = origin != 0 && field(&node.fields, "m_0297060F").as_u64() == Some(1);
        let end_field = field(&node.fields, "m_B3A77CD0");
        let end_offset = if end_field.is_null() {
            None
        } else {
            match self.evaluate(id, node, end_field, None) {
                Some(Value::Vector(v)) if v.iter().all(|a| a.is_finite()) => Some(v),
                _ => None,
            }
        };
        let cylinder_radius = self
            .evaluate(id, node, field(&node.fields, "m_16BDE607"), None)
            .and_then(pool_number)
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(0.0);
        let filter = {
            let primary = field(&node.fields, "m_filter");
            if !primary.is_null() {
                primary
            } else {
                field(&node.fields, "m_3D667CE3")
            }
        };
        let visible = field(&node.fields, "m_32AFE9AA").as_u64() == Some(1);
        let angle_field = field(&node.fields, "m_A30B383E");
        let candidates = if !angle_field.is_null() || cylinder_radius > 0.0 {
            let angle = if angle_field.is_null() {
                0.0
            } else {
                self.evaluate(id, node, angle_field, None)
                    .and_then(pool_number)
                    .filter(|a| (0.0..=360.0).contains(a))
                    .unwrap_or(360.0)
            };
            let yaw_deg = self
                .evaluate(id, node, field(&node.fields, "m_D45E22FA"), None)
                .and_then(pool_number)
                .filter(|v| v.is_finite());
            let pitch_deg = self
                .evaluate(id, node, field(&node.fields, "m_E46A19A3"), None)
                .and_then(pool_number)
                .filter(|v| v.is_finite());
            let Some(candidates) = self.world.cone_targets_directed(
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
            ) else {
                return self.publish_tracked_targets(key, node, Vec::new());
            };
            candidates
        } else {
            let Some(candidates) = self.world.swept_tracked_targets(
                site,
                origin,
                offset,
                end_offset,
                local_space,
                radius,
                visible,
                filter,
            ) else {
                return self.publish_tracked_targets(key, node, Vec::new());
            };
            candidates
        };
        // The host supplies ranked spatial candidates. Apply the authored
        // count only after masks, relationship, tags and the target predicate.
        let limit_config = field(&node.fields, "m_C39691D9");
        let limit = if limit_config.is_null() {
            usize::MAX
        } else {
            let Some(limit) = self
                .evaluate(id, node, limit_config, None)
                .and_then(|value| match value {
                    Value::Integer(n) => usize::try_from(n).ok(),
                    _ => None,
                })
            else {
                self.report(site, Issue::UnsupportedField("tracked target limit"));
                return self.publish_tracked_targets(key, node, Vec::new());
            };
            limit
        };
        let mut targets = Vec::with_capacity(candidates.len().min(limit));
        let condition = field(filter, "m_condition");
        let masks = script_expr::entity_masks(filter);
        let team_mode = filter["m_27CF71D5"].as_u64().unwrap_or(0);
        let source_team = (team_mode == 1)
            .then(|| self.world.entity_team(site, site.entity))
            .flatten()
            .filter(|team| *team >= 0);
        for sample in candidates
            .into_iter()
            .take(if limit == 0 { 0 } else { usize::MAX })
        {
            let candidate = sample.entity;
            self.spend("generic tracked target condition")?;
            if !script_expr::valid_entity(candidate) {
                continue;
            }
            // Reuse the native OR/AND/exclusion composition after spatial admission;
            // a relationship-any clause can admit a class-any miss.
            let relationships = ["m_27CF71D5", "m_66747E7D", "m_89831602"]
                .map(|field| filter[field].as_u64().unwrap_or(0));
            let flags = self.world.entity_filter_flags(site, candidate);
            let hostile = (candidate == site.entity).then_some(false).or_else(|| {
                self.world
                    .entities_hostile(site, site.entity, candidate, false)
            });
            let native = relationships.iter().any(|&mask| mask != 0)
                && flags.is_some()
                && masks.is_some()
                && hostile.is_some();
            if native {
                if relationships.iter().any(|&mask| mask & !7 != 0)
                    || !script_expr::matches_native_filter_masks(
                        flags.unwrap(),
                        masks.unwrap(),
                        relationships,
                        hostile.unwrap(),
                        candidate == site.entity,
                    )
                {
                    continue;
                }
            } else {
                if flags.is_some_and(|flags| {
                    !masks.is_some_and(|masks| script_expr::matches_entity_masks(masks, flags))
                }) {
                    continue;
                }
                let eligible = match team_mode {
                    1 => source_team
                        .is_some_and(|team| self.world.entity_team(site, candidate) == Some(team)),
                    2 => {
                        self.world
                            .entities_hostile(site, site.entity, candidate, false)
                            == Some(true)
                    }
                    _ => true,
                };
                if !eligible {
                    continue;
                }
            }
            match script_expr::excluded_tags_admit(field(filter, "m_8B2A4DF3"), |tag| {
                self.world.has_target_tag(site, candidate, tag)
            }) {
                Ok(Some(true)) => (),
                Ok(Some(false)) => continue,
                Ok(None) => {
                    self.report(site, Issue::ObservationUnavailable);
                    continue;
                }
                Err(error) => {
                    self.report(site, Issue::Expression(error));
                    continue;
                }
            }
            let accepted = if condition.is_null() {
                true
            } else {
                let previous = self
                    .parameters
                    .replace(Arc::new(Variables::from([(8, Value::Entity(candidate))])));
                let value = self.evaluate(id, node, condition, None);
                self.parameters = previous;
                value.is_some_and(|v| truthy(&v))
            };
            if accepted {
                targets.push(sample);
                if targets.len() == limit {
                    break;
                }
            }
        }
        self.publish_tracked_samples(key, node, targets)
    }

    pub(in crate::script_init) fn tick_summoner_beam_damage(
        &mut self,
        key: StateKey,
        elapsed_ms: u64,
    ) -> Result<(), InitFault> {
        if self.machine.owner_dead || elapsed_ms == 0 {
            return Ok(());
        }
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("Summoner beam damage");
        let site = self.site(key.instance, node);
        let target = self.creation_scalar(
            key.instance,
            node,
            field(&node.fields, "m_FA3ECC43"),
            Value::Null,
        )?;
        let Some(Value::Entity(target)) = target.filter(
            |value| matches!(value, Value::Entity(entity) if script_expr::valid_entity(*entity)),
        ) else {
            return Ok(());
        };
        let rate = self
            .creation_scalar(
                key.instance,
                node,
                &node.fields["m_modifyHealth"]["m_amount"],
                Value::Null,
            )?
            .and_then(pool_number)
            .filter(|amount| amount.is_finite() && *amount >= 0.0);
        if !rate.is_some_and(|rate| {
            self.world.summoner_beam_damage(
                site,
                target,
                f64::from((rate * elapsed_ms as f64 / 1000.0) as f32),
            )
        }) {
            self.report(
                site,
                Issue::UnsupportedField("Summoner beam damage service"),
            );
        }
        Ok(())
    }

    pub(in crate::script_init) fn refresh_witch_staff_effect(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let params = array_field(&node.fields, "m_params");
        if asset_guid(&node.fields["m_A76A8CF6"]["m_A76A8CF6"]) != Some(0x04a0_0000_0000_0019)
            || params.len() != 1
            || asset_guid(field(&params[0], "m_B5051BCE")) != Some(0x0a40_0000_0000_002a)
        {
            self.report(
                site,
                Issue::UnsupportedField("Witch staff effect resource or parameters"),
            );
            return Ok(());
        }
        let target = self.creation_scalar(
            key.instance,
            node,
            field(&node.fields, "m_targets"),
            Value::Null,
        )?;
        let effect =
            if let Some(Value::Entity(target)) = target.filter(|_| !self.machine.owner_dead) {
                let amount = self
                    .creation_scalar(
                        key.instance,
                        node,
                        field(&params[0], "m_value"),
                        Value::Null,
                    )?
                    .and_then(pool_number)
                    .filter(|amount| amount.is_finite() && *amount >= 0.0);
                amount.map(|amount| (target, amount))
            } else {
                None
            };
        if !self.world.set_witch_staff_effect(site, effect) {
            self.report(site, Issue::UnsupportedField("Witch staff effect service"));
        }
        Ok(())
    }

    pub(in crate::script_init) fn tick_witch_staff_healing(
        &mut self,
        key: StateKey,
        elapsed_ms: u64,
    ) -> Result<(), InitFault> {
        if self.machine.owner_dead || elapsed_ms == 0 {
            return Ok(());
        }
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("Witch staff healing");
        let site = self.site(key.instance, node);
        let Value::Entity(source) = self
            .machine
            .value(VarKey::Instance(key.instance, SCRIPT_SOURCE), None)
        else {
            self.report(site, Issue::UnsupportedField("Witch staff healing source"));
            return Ok(());
        };
        let amount = self
            .creation_scalar(
                key.instance,
                node,
                &node.fields["m_modifyHealth"]["m_amount"],
                Value::Null,
            )?
            .and_then(pool_number)
            .filter(|amount| amount.is_finite() && *amount >= 0.0);
        if !amount.is_some_and(|amount| {
            self.world.heal_from_witch_staff(
                site,
                source,
                f64::from((amount * elapsed_ms as f64 / 1000.0) as f32),
            )
        }) {
            self.report(site, Issue::UnsupportedField("Witch staff healing service"));
        }
        self.publish_health_totals(site)
    }
}
