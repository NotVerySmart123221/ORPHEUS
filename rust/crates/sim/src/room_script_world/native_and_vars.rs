//! Native STU expression evaluation, entity variables, metadata queries,
//! participant filtering, and static anchor lookups for [`super::ecs_host::EcsScriptWorld`].

use serde_json::Value as Json;

use super::ecs_host::EcsScriptWorld;
use crate::{
    entity_script_host::EntityScriptHost,
    game_combat::{BotState, PlayerBodyState, RoomActorsIndexResource},
    script_expr::{EntityRelation, EquippedCosmetic, OnFire, native_shape},
    script_init::*,
    script_wire::Value,
    world::{GAME_MODE_ENTITY, player_entity},
};

const HUD_HEALTH: u32 = 1732;

impl EcsScriptWorld<'_> {
    pub(super) fn ecs_entity_variable(&self, entity: u32, id: u32) -> Option<Value> {
        if self.gate().is_some() {
            return EntityScriptHost::resolve_mode_entity_variable(
                entity,
                GAME_MODE_ENTITY,
                &self.env().mode_variables,
                id,
            );
        }
        if let Some(enc) = self.encounter() {
            return EntityScriptHost::resolve_mode_entity_variable(
                entity,
                enc.gate.entity,
                &enc.gate_variables,
                id,
            );
        }
        if entity == GAME_MODE_ENTITY {
            return self
                .graphs()
                .mode_variables(self.mode())
                .map(|variables| variables.get(&id).copied().map_or(Value::Null, Value::from));
        }
        let sub = self.subject_comp()?;
        if entity != sub.entity {
            if let Some(frame) = self.spatial_frame() {
                if let Some(value) = frame.actor_variable(entity, id) {
                    return Some(value);
                }
                if frame.actor_pose(entity).is_some() {
                    return Some(Value::Null);
                }
            }
            return None;
        }
        let vitals = &self.vitals_comp()?.vitals;
        match id {
            OWNER_HEALTH | HUD_HEALTH => Some(Value::Float(vitals.total())),
            HUD_MAX_HEALTH => Some(Value::Float(vitals.maximum())),
            _ => None,
        }
    }

    pub(super) fn ecs_native(&self, site: Site, config: &Json) -> Option<Value> {
        if self.gate().is_some() {
            return EntityScriptHost::resolve_mode_entity_native(config, GAME_MODE_ENTITY);
        }
        if let Some(enc) = self.encounter() {
            if native_shape(config, "STU_A3DEF368", None) {
                return Some(Value::Entity(GAME_MODE_ENTITY));
            }
            if site.entity == GAME_MODE_ENTITY && native_shape(config, "STU_DAAE1875", None) {
                return Some(Value::Entity(0));
            }
            if site.entity == GAME_MODE_ENTITY
                && config["$"] == "STU_B3E67A36"
                && crate::script_expr::native_fields(
                    config,
                    &["m_filter", "m_9C7BD8B8", "m_B486603E", "m_8B2A4DF3"],
                )
                && ["m_filter", "m_9C7BD8B8", "m_8B2A4DF3"]
                    .iter()
                    .all(|key| config[key].is_null())
            {
                let tag = crate::script_expr::target_tag_config(&config["m_B486603E"])?;
                let entity = enc.anchors.targets(tag)?.first().copied().or_else(|| {
                    let index = self.world.resource::<RoomActorsIndexResource>();
                    index.by_wire.keys().copied().find(|&body| {
                        crate::game_combat::encounter_body_has_target_tag_in_world(
                            self.world, body, tag,
                        ) == Some(true)
                    })
                });
                return Some(Value::Entity(entity.unwrap_or(0)));
            }
            return (site.entity == GAME_MODE_ENTITY
                && native_shape(config, "STU_7BD2CA19", Some("m_resourceKey"))
                && config
                    .get("m_resourceKey")
                    .is_some_and(serde_json::Value::is_null))
            .then_some(Value::Asset(enc.difficulty));
        }
        if let Some(sub) = self.subject_comp() {
            if site.entity == sub.entity {
                if sub.owner != 0 {
                    return match config.get("$").and_then(Json::as_str)? {
                        "STU_1FF67CA6" => Some(Value::Entity(sub.entity)),
                        "STU_37F20D24" => Some(Value::Asset(self.mode())),
                        "STU_A3DEF368" if self.graphs().mode_variables(self.mode()).is_some() => {
                            Some(Value::Entity(GAME_MODE_ENTITY))
                        }
                        "STU_4A101787" | "STU_A77AC2AC" | "STU_D3EB8D87" => {
                            Some(Value::Bool(false))
                        }
                        _ => None,
                    };
                }
                if native_shape(config, "STU_A3DEF368", None) {
                    return Some(Value::Entity(GAME_MODE_ENTITY));
                }
                if crate::script_expr::is_zeroed_owner_selector(config) {
                    return Some(Value::Entity(sub.entity));
                }
            }
        }
        None
    }

    pub(super) fn ecs_native_uses_initial(&self, _site: Site, _config: &Json) -> bool {
        false
    }

    pub(super) fn ecs_ruleset(&self, _id: u32) -> Option<Value> {
        None
    }

    pub(super) fn ecs_static_target(&self, tag: u64) -> Option<u32> {
        let enc = self.encounter()?;
        match enc.anchors.targets(tag)? {
            &[entity] => Some(entity),
            _ => None,
        }
    }

    pub(super) fn ecs_team_members(&self, team: u8) -> Option<u32> {
        if let Some(enc) = self.encounter() {
            return (team < 5).then_some(u32::from(team == enc.director_team));
        }
        self.env()
            .team_member_counts
            .and_then(|counts| counts.count(team))
    }

    pub(super) fn ecs_participant_targets(&self, site: Site, filter: &Json) -> Option<Vec<u32>> {
        if let Some(enc) = self.encounter() {
            let filter = filter.as_object()?;
            let player_query = filter.get("m_84065FD1").and_then(Json::as_u64) == Some(0x40000)
                && filter.get("m_1E14CCA8").and_then(Json::as_u64) == Some(0x800000);
            let enemy_query = filter.get("m_84065FD1").and_then(Json::as_u64) == Some(1)
                && filter.get("m_1E14CCA8").and_then(Json::as_u64) == Some(0x1000000);
            let masks = [
                ("m_84065FD1", if player_query { 0x40000 } else { 1 }),
                (
                    "m_1E14CCA8",
                    if player_query { 0x800000 } else { 0x1000000 },
                ),
                ("m_4EA686DB", 0x10),
            ];
            if site.entity != GAME_MODE_ENTITY
                || !(player_query || enemy_query)
                || enc.director_team != 0
                || filter.get("m_B486603E").is_some_and(|v| !v.is_null())
                || !masks
                    .iter()
                    .all(|(k, v)| filter.get(*k).and_then(Json::as_u64) == Some(*v))
                || filter.iter().any(|(k, v)| {
                    k != "$"
                        && !masks.iter().any(|(m, _)| k == m)
                        && !v.is_null()
                        && v.as_u64() != Some(0)
                })
            {
                return None;
            }
            let index = self.world.resource::<RoomActorsIndexResource>();
            return Some(if player_query {
                let mut players: Vec<u32> = index
                    .players_by_wire
                    .iter()
                    .filter_map(|(&wire, &entity)| {
                        let state = self.world.get::<PlayerBodyState>(entity)?;
                        (state.team == 0 && state.alive()).then_some(wire)
                    })
                    .collect();
                if players.is_empty() {
                    vec![player_entity(0)]
                } else {
                    players.sort_unstable();
                    players
                }
            } else {
                index
                    .by_wire
                    .values()
                    .filter_map(|&entity| self.world.get::<BotState>(entity))
                    .filter(|state| state.bot.spawn.team == 1 && !state.bot.dead)
                    .map(|state| state.bot.entity)
                    .collect()
            });
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        let Some(frame) = self.spatial_frame() else {
            return Some(Vec::new());
        };
        let mut matches = Vec::new();
        for candidate in frame.candidates() {
            let flags = self
                .ecs_entity_filter_flags(site, candidate.entity)
                .unwrap_or(crate::match_scene::HERO_BIT);
            if !EntityScriptHost::matches_participant_filter(
                sub.entity,
                sub.team,
                candidate.entity,
                candidate.team,
                filter,
                Some(flags),
            ) {
                continue;
            }
            matches.push(candidate.entity);
        }
        Some(matches)
    }

    pub(super) fn ecs_related_entity(
        &self,
        site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        if self.encounter().is_some() {
            if (site.entity, relation) != (GAME_MODE_ENTITY, EntityRelation::CurrentPossessor) {
                return None;
            }
            return crate::game_combat::encounter_possessor_in_world(self.world, entity);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity || entity != sub.entity {
            return None;
        }
        if sub.owner != 0 {
            return match relation {
                EntityRelation::CreatorBody | EntityRelation::OwningController => Some(sub.owner),
                _ => None,
            };
        }
        match relation {
            EntityRelation::OwningController if sub.controller != 0 => Some(sub.controller),
            _ => None,
        }
    }

    pub(super) fn ecs_linked_entity(&self, _site: Site, _entity: u32, _slot: u32) -> Option<u32> {
        None
    }

    pub(super) fn ecs_entity_team(&self, site: Site, entity: u32) -> Option<i8> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        if entity == sub.entity {
            return sub.team.and_then(|t| i8::try_from(t).ok());
        }
        self.spatial_frame()?
            .candidates()
            .iter()
            .find(|c| c.entity == entity)
            .and_then(|c| c.team)
            .and_then(|t| i8::try_from(t).ok())
    }

    pub(super) fn ecs_entity_hero(&self, _site: Site, entity: u32) -> Option<u64> {
        if let Some(sub) = self.subject_comp() {
            if entity == sub.entity && sub.hero != 0 {
                return Some(sub.hero);
            }
        }
        self.spatial_frame()?.actor_hero(entity)
    }

    pub(super) fn ecs_entity_definition(&self, site: Site, entity: u32) -> Option<u64> {
        let sub = self.subject_comp()?;
        (site.entity == sub.entity && entity == sub.entity && sub.body_definition != 0)
            .then_some(sub.body_definition)
    }

    pub(super) fn ecs_equipped_cosmetic(
        &self,
        entity: u32,
        slot: usize,
        cosmetic: EquippedCosmetic,
    ) -> Option<u64> {
        let sub = self.subject_comp()?;
        if !sub.matches_site_entity(entity) {
            return None;
        }
        let owner = self.owner_input()?;
        let slots = match cosmetic {
            EquippedCosmetic::Spray => &owner.wheel_cosmetics.sprays,
            EquippedCosmetic::EmoteAlias => &owner.wheel_cosmetics.emote_aliases,
            EquippedCosmetic::EmoteBlendTree => &owner.wheel_cosmetics.emote_blend_trees,
        };
        slots.get(slot).copied()
    }

    pub(super) fn ecs_animation_duration(
        &self,
        site: Site,
        blend_tree: u64,
        alias: u64,
        category: u64,
    ) -> Option<f64> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        self.env()
            .anim_timing
            .as_deref()?
            .duration(sub.body_definition, blend_tree, alias, category)
    }

    pub(super) fn ecs_local_command_present(&self, site: Site) -> Option<bool> {
        let sub = self.subject_comp()?;
        (sub.admits_local_command_query && site.entity == sub.entity).then_some(false)
    }

    pub(super) fn ecs_has_dynamic_map_rigid_bodies(&self, site: Site) -> Option<bool> {
        let sub = self.subject_comp()?;
        (sub.admits_dynamic_rigid_bodies_query && site.entity == sub.entity).then_some(false)
    }

    pub(super) fn ecs_local_combat_context_available(&self, site: Site) -> Option<bool> {
        let sub = self.subject_comp()?;
        (sub.admits_local_command_query && site.entity == sub.entity).then_some(false)
    }

    pub(super) fn ecs_for_code_transport(&self, _site: Site) -> Option<bool> {
        self.subject_comp().is_some().then_some(false)
    }

    pub(super) fn ecs_body_on_fire(&self, site: Site, entity: u32) -> Option<OnFire> {
        let sub = self.subject_comp()?;
        if !sub.matches_site_entity(site.entity) || !sub.matches_site_entity(entity) {
            return None;
        }
        Some(OnFire::Active(sub.controller_on_fire))
    }

    pub(super) fn ecs_body_has_hardpoint(
        &self,
        site: Site,
        entity: u32,
        hardpoint: u64,
    ) -> Option<bool> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity || entity != sub.entity {
            return None;
        }
        let pose = self.pose()?;
        Some(
            pose.model_hardpoints
                .as_deref()?
                .reference_position(hardpoint)
                .is_some(),
        )
    }

    pub(super) fn ecs_body_active(&self, site: Site) -> Option<bool> {
        let sub = self.subject_comp()?;
        (site.entity == sub.entity).then_some(!sub.dead)
    }

    pub(super) fn ecs_room_actor_identity(&self, entity: u32) -> Option<u64> {
        self.spatial_frame()?.actor_identity(entity)
    }

    pub(super) fn ecs_room_body_generation(&self, wire: u32) -> Option<u64> {
        self.spatial_frame()?.actor_identity(wire)
    }

    pub(super) fn ecs_outline_context_available(&self, _site: Site) -> Option<bool> {
        None
    }

    pub(super) fn ecs_supports_static_model_protection(&self, _site: Site) -> bool {
        false
    }

    pub(super) fn ecs_spatial_binding_owner_available(&self, _site: Site) -> Option<bool> {
        None
    }

    pub(super) fn ecs_voice_category_service_available(&self, _site: Site) -> Option<bool> {
        None
    }

    pub(super) fn ecs_player_stats_available(&self, _site: Site) -> Option<bool> {
        None
    }

    pub(super) fn ecs_player_stats_service_available(&self, _site: Site) -> Option<bool> {
        None
    }

    pub(super) fn ecs_player_stats_sink_ready(&self, _site: Site) -> bool {
        false
    }

    pub(super) fn ecs_record_player_stat(
        &mut self,
        _site: Site,
        _target: u32,
        _stat: u64,
        _amount: f64,
    ) -> bool {
        false
    }

    pub(super) fn ecs_combat_targets(&self, _site: Site, _config: &Json) -> Option<Vec<u32>> {
        None
    }

    pub(super) fn ecs_targets_with_tag(
        &self,
        _site: Site,
        _tag: u64,
        _excluded: u64,
    ) -> Option<Vec<u32>> {
        None
    }

    pub(super) fn ecs_tagged_placements(&self, _site: Site, _tag: u64) -> Option<&[u32]> {
        None
    }

    pub(super) fn ecs_entity_component92(&self, _site: Site, _entity: u32) -> Option<bool> {
        None
    }

    pub(super) fn ecs_accepts_client_self_message(&self, site: Site, topic: u64) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        site.entity == sub.entity && !self.graphs().has_server_message_receiver(topic)
    }

    pub(super) fn ecs_write_foreign_entity_variable(
        &mut self,
        _site: Site,
        _target: u32,
        _variable: u32,
        _value: Value,
    ) -> bool {
        false
    }
}
