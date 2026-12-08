//! Vitals, health-change outboxes, target tags, combat modifiers, deflect,
//! auras, and pet/possession hooks for [`super::ecs_host::RoomScriptWorld`].

use std::sync::Arc;

use serde_json::Value as Json;

use super::RoomScriptWorld;
use crate::{
    entity_script_host::EntityScriptHost,
    game_combat::RoomSpatialFrame,
    script_expr::{HealthQuery, SceneFilterPolicy},
    script_init::*,
    vitals::{Death, PoolKind},
};

impl RoomScriptWorld<'_> {
    pub(super) fn ecs_queue_health_change(&mut self, site: Site, target: u32, delta: f64) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_queue_health_change(site, target, delta);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || !delta.is_finite() || delta == 0.0 {
            return false;
        }
        let owner = sub.owner;
        let entity = sub.entity;
        let dead = sub.dead;
        if owner != 0 {
            return self.ecs_queue_modify_health(site, target, delta, None);
        }
        let frame = self.env().spatial_frame.clone();
        if let Some(frame) = frame.as_deref() {
            if let Some(outbox) = self.requests_mut() {
                if outbox.script_requests.queue_health(frame, target, delta) {
                    return true;
                }
            }
        }
        if target == entity && delta > 0.0 && !dead {
            if let Some(vitals) = self.vitals_comp_mut() {
                if vitals.vitals.death().is_none() {
                    vitals.vitals.heal(delta);
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn ecs_queue_health_changes(&mut self, site: Site, changes: &[(u32, f64)]) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_queue_health_changes(site, changes);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity {
            return false;
        }
        if sub.owner != 0 {
            let mut any = false;
            for &(target, delta) in changes {
                any |= self.ecs_queue_modify_health(site, target, delta, None);
            }
            return any;
        }
        let frame = self.env().spatial_frame.clone();
        let Some(frame) = frame.as_deref() else {
            return false;
        };
        self.requests_mut()
            .is_some_and(|o| o.script_requests.queue_health_changes(frame, changes))
    }

    pub(super) fn ecs_queue_modify_health(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
    ) -> bool {
        self.ecs_queue_modify_health_with_meta(site, target, delta, impulse, None, HitTags::EMPTY)
    }

    pub(super) fn ecs_queue_modify_health_with_meta(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: HitTags,
    ) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || !delta.is_finite() {
            return false;
        }
        let frame = self.env().spatial_frame.clone();
        let tick = self.env().frame;
        let Some(frame) = frame.as_deref() else {
            return false;
        };
        let Some(outbox) = self.requests_mut() else {
            return false;
        };
        if delta < 0.0 || (delta == 0.0 && impulse.is_some()) {
            outbox.script_requests.queue_contact_damage_with_meta(
                frame,
                tick,
                (-delta).max(0.0),
                loadout,
                tags,
                &[(target, impulse)],
            )
        } else if delta > 0.0 {
            outbox.script_requests.queue_health(frame, target, delta)
        } else {
            false
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn ecs_queue_modify_health_with_instigator(
        &mut self,
        site: Site,
        instigator: Option<u32>,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: HitTags,
    ) -> bool {
        if self.owner_input().is_some() {
            return self.owner_queue_modify_health_with_instigator(
                site, instigator, target, delta, impulse, loadout, tags,
            );
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || !delta.is_finite() {
            return false;
        }
        if delta < 0.0 || impulse.is_some() {
            let damage = (-delta).max(0.0);
            let frame = self.env().spatial_frame.clone();
            let Some(frame) = frame.as_deref() else {
                return false;
            };
            return self.requests_mut().is_some_and(|o| {
                o.script_requests.queue_contact_damage_with_instigator(
                    frame,
                    0,
                    instigator,
                    damage,
                    loadout,
                    tags,
                    &[(target, impulse)],
                )
            });
        }
        if delta > 0.0 {
            return self.ecs_queue_health_change(site, target, delta);
        }
        false
    }

    pub(super) fn ecs_queue_contact_damage(
        &mut self,
        site: Site,
        source_frame: u32,
        damage: f64,
        changes: &[(u32, Option<[f64; 3]>)],
    ) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity {
            return false;
        }
        let frame = self.env().spatial_frame.clone();
        let Some(frame) = frame.as_deref() else {
            return false;
        };
        self.requests_mut().is_some_and(|o| {
            o.script_requests
                .queue_contact_damage(frame, source_frame, damage, changes)
        })
    }

    pub(super) fn ecs_self_damage(&mut self, site: Site, amount: f64) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_self_damage(site, amount);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || !amount.is_finite() || amount <= 0.0 {
            return false;
        }
        let entity = sub.entity;
        let frame = self.env().frame;
        let now_secs = self.env().now_secs;
        let Some(vitals) = self.vitals_comp_mut() else {
            return false;
        };
        if vitals.vitals.death().is_some() {
            return false;
        }
        vitals.vitals.damage(
            amount,
            Death {
                killer: entity,
                frame,
                time: now_secs,
            },
        );
        true
    }

    pub(super) fn ecs_recharge_shields(&mut self, site: Site, amount: f64) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_recharge_shields(site, amount);
        }
        if self.owner_input().is_some() {
            return self.owner_recharge_shields(site, amount);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || !amount.is_finite() || amount <= 0.0 {
            return false;
        }
        let Some(vitals) = self.vitals_comp_mut() else {
            return false;
        };
        vitals.vitals.recharge_shields(amount);
        true
    }

    pub(super) fn ecs_explosion_damage(&mut self, site: Site, target: u32, amount: f64) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_explosion_damage(site, target, amount);
        }
        false
    }

    pub(super) fn ecs_emit_contact_effect(
        &self,
        site: Site,
        source: u32,
        _resource: u64,
        targets: &[u32],
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_emit_contact_effect(site, source, targets);
        }
        if self.is_owner_site(site) {
            return self.subject_comp().is_some_and(|s| source == s.entity)
                && targets
                    .iter()
                    .all(|&target| self.ecs_authored_position(target).is_some());
        }
        false
    }

    pub(super) fn ecs_entity_health(
        &self,
        site: Site,
        entity: u32,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        if self.npc_pair().is_some() {
            return self.npc_entity_health(site, entity, kind, maximum);
        }
        if self.owner_input().is_some() {
            return self.owner_entity_health(site, entity, kind, maximum);
        }
        if let Some(sub) = self.subject_comp() {
            if entity == sub.entity {
                let vitals = &self.vitals_comp()?.vitals;
                return Some(match (kind, maximum) {
                    (None, false) => vitals.total(),
                    (None, true) => vitals.maximum(),
                    (Some(kind), false) => vitals.amount(Some(kind), false),
                    (Some(kind), true) => vitals.amount(Some(kind), true),
                });
            }
        }
        self.spatial_frame()?.actor_health(entity, kind, maximum)
    }

    pub(super) fn ecs_total_health(&self, site: Site, entity: u32) -> HealthQuery {
        if self.npc_pair().is_some() {
            return self.npc_total_health(site, entity);
        }
        if self.owner_input().is_some() {
            return self.owner_total_health(site, entity);
        }
        match self.ecs_entity_health(site, entity, None, false) {
            Some(total) => HealthQuery::Present(total),
            None => HealthQuery::Unbound,
        }
    }

    pub(super) fn ecs_body_health(
        &self,
        site: Site,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        if self.owner_input().is_some() {
            return self.owner_body_health(site, kind, maximum);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        if kind.is_some() && !sub.pool_types_known {
            return None;
        }
        self.ecs_entity_health(site, sub.entity, kind, maximum)
    }

    pub(super) fn ecs_add_health_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        if self.owner_input().is_some() {
            return self.owner_add_health_pool(site, kind, maximum, current);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        self.vitals_comp_mut()?
            .vitals
            .add_pool(kind, maximum, current)
    }

    pub(super) fn ecs_add_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
        stacked: bool,
    ) -> Option<u32> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        self.vitals_comp_mut()?
            .vitals
            .add_temporary_shield(identifier, amount, stacked)
    }

    pub(super) fn ecs_temporary_shield_current(&self, site: Site, identifier: u64) -> Option<f64> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        Some(
            self.vitals_comp()?
                .vitals
                .temporary_shield_current(identifier),
        )
    }

    pub(super) fn ecs_drain_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
    ) -> Option<f64> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        Some(
            self.vitals_comp_mut()?
                .vitals
                .drain_temporary_shield(identifier, amount),
        )
    }

    pub(super) fn ecs_add_timed_health_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity || !sub.pool_types_known {
            return None;
        }
        self.vitals_comp_mut()?
            .vitals
            .add_timed_pool(kind, maximum, current)
    }

    pub(super) fn ecs_add_temporary_armour(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
    ) -> Option<u32> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        self.vitals_comp_mut()?
            .vitals
            .add_temporary_armour(identifier, amount)
    }

    pub(super) fn ecs_temporary_armour_current(&self, site: Site, identifier: u64) -> Option<f64> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        Some(
            self.vitals_comp()?
                .vitals
                .named_pool_current(PoolKind::Armour, identifier),
        )
    }

    pub(super) fn ecs_drain_health_pool(
        &mut self,
        site: Site,
        pool: u32,
        amount: f64,
    ) -> Option<f64> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        self.vitals_comp_mut()?.vitals.drain_pool(pool, amount)
    }

    pub(super) fn ecs_health_pool_current(&self, site: Site, pool: u32) -> Option<f64> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        self.vitals_comp()?.vitals.pool_current(pool)
    }

    pub(super) fn ecs_remove_health_pool(&mut self, site: Site, pool: u32) -> Option<f64> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        self.vitals_comp_mut()?.vitals.remove_pool(pool)
    }

    pub(super) fn ecs_add_wave_health(&mut self, site: Site, amount: f64) -> Option<Option<u32>> {
        if self.npc_pair().is_some() {
            return self.npc_add_wave_health(site, amount);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        Some(self.vitals_comp_mut()?.vitals.add_wave_health(amount))
    }

    pub(super) fn ecs_has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_has_target_tag(site, entity, tag);
        }
        if self.encounter().is_some() {
            if site.entity != crate::world::GAME_MODE_ENTITY {
                return None;
            }
            return crate::game_combat::encounter_body_has_target_tag_in_world(
                self.world, entity, tag,
            );
        }
        let sub = self.subject_comp()?;
        if entity != sub.entity {
            if self.owner_input().is_some() {
                if !self.is_owner_site(site) {
                    return None;
                }
                if let Some(source) = self
                    .vitals_comp()
                    .and_then(|v| v.death_source.as_ref())
                    .filter(|source| source.target.target == entity)
                {
                    return source.target.tags.presence(tag);
                }
                if let Some(owner) = self.owner_input() {
                    if let Some(present) = owner
                        .sighting_source
                        .filter(|source| source.entity == entity)
                        .and_then(|source| {
                            let index = crate::pve_encounter::messages::SIGHTING_TAGS
                                .iter()
                                .position(|&known| known == tag)?;
                            source.tags[index]
                        })
                        .or_else(|| {
                            owner
                                .deadeye_scene
                                .view_subjects
                                .get(&entity)
                                .and_then(|subject| subject.tags.presence(tag))
                        })
                    {
                        return Some(present);
                    }
                }
                if let Some(entities) = self.spatial_frame().and_then(|f| f.entity_facts()) {
                    if let Some(facts) = entities.get(&entity) {
                        return facts.tags.presence(tag);
                    }
                }
                if self.tags_mods().is_some_and(|t| {
                    t.spawned_possessables.contains_key(&entity)
                        || t.pet_positions.contains_key(&entity)
                }) || entity >= 0xc008_0000
                {
                    return Some(false);
                }
            }
            return None;
        }
        if let Some(tags) = self.tags_mods() {
            if let Some(effect) = tags.target_tag_effects.presence(tag) {
                return Some(effect);
            }
            if let Some(base) = &tags.base_target_tags {
                return Some(base.contains(&tag));
            }
        }
        if self.owner_input().is_some() {
            return None;
        }
        let body = self.graphs().entity_body(sub.body_definition)?;
        Some(body.target_tags.as_ref()?.contains(&tag))
    }

    pub(super) fn ecs_set_target_tag_effect(
        &mut self,
        site: Site,
        effect: TargetTagEffect,
        active: bool,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_set_target_tag_effect(site, effect, active);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || effect.entity != sub.entity {
            return false;
        }
        self.tags_mods_mut()
            .is_some_and(|t| t.target_tag_effects.apply(effect, active))
    }

    pub(super) fn ecs_set_combat_mod(&mut self, site: Site, entry: Option<CombatModEntry>) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity {
            return false;
        }
        let Some(tags) = self.tags_mods_mut() else {
            return false;
        };
        match entry {
            Some(entry) => {
                tags.combat_mods.insert(site, entry);
            }
            None => {
                tags.combat_mods.remove(&site);
            }
        }
        true
    }

    pub(super) fn ecs_set_deflect_state(
        &mut self,
        site: Site,
        state: Option<DeflectState>,
    ) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity {
            return false;
        }
        let Some(tags) = self.tags_mods_mut() else {
            return false;
        };
        match state {
            Some(state) => {
                tags.deflect.insert(site, state);
            }
            None => {
                tags.deflect.remove(&site);
            }
        }
        true
    }

    pub(super) fn ecs_set_target_aura(
        &mut self,
        site: Site,
        targets: &[u32],
        effect: u64,
        param: Option<f64>,
        parameters: &crate::script_wire::Variables,
        elapsed_ms: u64,
    ) -> bool {
        if self.owner_input().is_some() {
            return self
                .owner_set_target_aura(site, targets, effect, param, parameters, elapsed_ms);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity {
            return false;
        }
        let Some(tags) = self.tags_mods_mut() else {
            return false;
        };
        if targets.is_empty() {
            tags.active_auras.remove(&site);
        } else {
            tags.active_auras
                .insert(site, (targets.to_vec(), effect, param));
        }
        true
    }

    pub(super) fn ecs_spawn_pet(&mut self, site: Site, spawn: PetSpawn) -> Option<u32> {
        if self.owner_input().is_some() {
            return self.owner_spawn_pet(site, spawn);
        }
        None
    }

    pub(super) fn ecs_despawn_pet(&mut self, site: Site, entity: u32) -> bool {
        if self.owner_input().is_some() {
            return self.owner_despawn_pet(site, entity);
        }
        false
    }

    pub(super) fn ecs_request_possess_entity(&mut self, site: Site, target: u32) -> bool {
        if self.owner_input().is_some() {
            return self.owner_request_possess_entity(site, target);
        }
        false
    }

    pub(super) fn ecs_observe_local_game_message(&mut self, site: Site, message: u64) {
        if self.owner_input().is_some() {
            self.owner_observe_local_game_message(site, message);
        }
    }

    pub(super) fn ecs_duplicate_target_entity(&mut self, site: Site, target: u32) -> bool {
        if self.owner_input().is_some() {
            return self.owner_duplicate_target_entity(site, target);
        }
        false
    }

    pub(super) fn ecs_scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<SceneFilterPolicy> {
        if self.npc_pair().is_some() {
            return self.npc_scene_filter_policy(site, filter);
        }
        if self.is_owner_site(site) {
            if let Some(policy) =
                EntityScriptHost::decode_scene_filter_policy(filter, self.spatial_frame().is_some())
            {
                return Some(policy);
            }
            let source = self.vitals_comp()?.death_source.as_ref()?;
            return self.ecs_settled_scene_filter_policy(site, filter, &source.target);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity || self.spatial_frame().is_none() {
            return None;
        }
        EntityScriptHost::decode_scene_filter_policy(filter, true)
    }

    pub(super) fn ecs_settled_scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
        _target: &HealthTargetFacts,
    ) -> Option<SceneFilterPolicy> {
        if self.owner_input().is_some() {
            use crate::script_expr::{FilterPredicate, FilterRelation};
            return (self.is_owner_site(site)
                && filter["m_66747E7D"] == 2
                && filter
                    .get("m_89831602")
                    .is_none_or(|v| v.is_null() || v == 0)
                && filter.get("m_condition").is_none_or(Json::is_null))
            .then_some(SceneFilterPolicy {
                relation: FilterRelation::Hostile,
                predicate: FilterPredicate::None,
            });
        }
        self.ecs_scene_filter_policy(site, filter)
    }

    pub(super) fn ecs_entity_filter_flags(&self, site: Site, entity: u32) -> Option<u64> {
        if self.npc_pair().is_some() {
            return self.npc_entity_filter_flags(entity);
        }
        let sub = self.subject_comp()?;
        if self.owner_input().is_some() {
            if !self.is_owner_site(site) {
                return None;
            }
            if entity == sub.entity {
                return Some(
                    self.owner_own_filter_flags() | crate::game_combat::DAMAGEABLE_BODY_MASK,
                );
            }
            return self
                .owner_input()
                .and_then(|o| o.sighting_source)
                .filter(|source| source.entity == entity)
                .and_then(|source| source.filter_flags)
                .or_else(|| {
                    self.vitals_comp()
                        .and_then(|v| v.death_source.as_ref())
                        .filter(|source| source.target.target == entity)
                        .and_then(|source| source.target.filter_flags)
                })
                .or_else(|| self.spatial_frame()?.actor_filter_flags(entity));
        }
        if entity == sub.entity {
            return Some(sub.filter_flags());
        }
        let frame: &RoomSpatialFrame = self.spatial_frame()?;
        let team = frame
            .candidates()
            .iter()
            .find(|c| c.entity == entity)
            .and_then(|c| c.team)?;
        Some(EntityScriptHost::encode_body_filter_flags(team, false))
    }

    pub(super) fn ecs_entities_hostile(
        &self,
        site: Site,
        source: u32,
        target: u32,
        option: bool,
    ) -> Option<bool> {
        if self.owner_input().is_some() {
            if !self.is_owner_site(site) {
                return None;
            }
            if !crate::script_expr::valid_entity(source)
                || !crate::script_expr::valid_entity(target)
                || source == target
            {
                return Some(false);
            }
            let left = self.ecs_entity_filter_flags(site, source);
            let right = self.ecs_entity_filter_flags(site, target);
            if let (Some(left), Some(right)) = (left, right) {
                if let Some(hostile) = crate::pve_encounter::host::ordinary_hostility(left, right) {
                    return Some(hostile);
                }
            }
            let sub = self.subject_comp()?;
            let team_of = |ent: u32| -> Option<u8> {
                if ent == sub.entity {
                    return crate::match_scene::team_from_spawn_filter(sub.body_filter);
                }
                self.spatial_frame()?
                    .candidates()
                    .iter()
                    .find(|c| c.entity == ent)
                    .and_then(|c| c.team)
            };
            if let (Some(a), Some(b)) = (team_of(source), team_of(target)) {
                return Some(a != b);
            }
            return self.spatial_frame().is_some().then_some(false);
        }
        if self.env().free_for_all {
            return Some(source != target);
        }
        let source_team = self.resolve_entity_team(source)?;
        let target_team = self.resolve_entity_team(target)?;
        Some(if option {
            source_team != target_team
        } else {
            source_team != target_team && source != target
        })
    }

    pub(super) fn ecs_entities_friendly(
        &self,
        site: Site,
        source: u32,
        target: u32,
        option: bool,
    ) -> Option<bool> {
        if self.owner_input().is_none()
            || !self.is_owner_site(site)
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
            || option
        {
            return None;
        }
        let own = self.subject_comp()?.entity;
        let known_actor = |entity: u32| {
            entity == own
                || self.spatial_frame().is_some_and(|frame| {
                    frame.actor_alive(entity)
                        && frame
                            .candidates()
                            .iter()
                            .any(|actor| actor.entity == entity)
                })
        };
        if !known_actor(source) || !known_actor(target) {
            return None;
        }
        self.ecs_entities_hostile(site, source, target, false)
            .map(|hostile| !hostile)
    }

    pub(super) fn ecs_settled_entities_hostile(
        &self,
        site: Site,
        source: u32,
        target: &HealthTargetFacts,
        option: bool,
    ) -> Option<bool> {
        if self.owner_input().is_some() {
            let sub = self.subject_comp()?;
            if !self.is_owner_site(site) || source != sub.entity || option {
                return None;
            }
            let left = self.owner_own_filter_flags();
            let right = target.filter_flags?;
            return crate::pve_encounter::host::ordinary_hostility(left, right);
        }
        let _ = (site, source, target, option);
        None
    }

    pub(super) fn resolve_entity_team(&self, entity: u32) -> Option<u8> {
        if let Some(sub) = self.subject_comp() {
            if entity == sub.entity {
                return sub.team;
            }
        }
        self.spatial_frame()?
            .candidates()
            .iter()
            .find(|c| c.entity == entity)
            .and_then(|c| c.team)
    }

    pub(super) fn ecs_set_same_team_contact_suppressed(
        &mut self,
        site: Site,
        suppressed: bool,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_set_same_team_contact_suppressed(site, suppressed);
        }
        false
    }

    pub(super) fn ecs_set_outgoing_damage_filter(
        &mut self,
        site: Site,
        adjustment: Option<f64>,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_set_outgoing_damage_filter(site, adjustment);
        }
        false
    }

    pub(super) fn ecs_entity_knockback_scale(&self, _site: Site, entity: u32) -> f64 {
        if let Some(sub) = self.subject_comp() {
            if entity == sub.entity && crate::game_heroes::hero_slug(sub.hero) == Some("reinhardt")
            {
                return 0.7;
            }
        }
        1.0
    }

    #[allow(dead_code)]
    pub(super) fn clone_spatial_frame(&self) -> Option<Arc<RoomSpatialFrame>> {
        self.env().spatial_frame.clone()
    }
}
