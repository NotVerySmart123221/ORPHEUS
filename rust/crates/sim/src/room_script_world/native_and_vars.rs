//! Native STU expression evaluation, entity variables, metadata queries,
//! participant filtering, and static anchor lookups for [`super::ecs_host::RoomScriptWorld`].

use serde_json::Value as Json;

use super::RoomScriptWorld;
use crate::{
    entity_script_host::EntityScriptHost,
    game_combat::{BotState, PlayerBodyState, RoomActorsIndexResource},
    script_expr::{EntityRelation, EquippedCosmetic, OnFire, native_shape},
    script_init::*,
    script_wire::Value,
    world::{GAME_MODE_ENTITY, player_entity},
};

const HUD_HEALTH: u32 = 1732;

impl RoomScriptWorld<'_> {
    pub(super) fn ecs_entity_variable(&self, entity: u32, id: u32) -> Option<Value> {
        if self.npc_pair().is_some() {
            return self.npc_entity_variable(entity, id);
        }
        if self.owner_input().is_some() {
            return self.owner_entity_variable(entity, id);
        }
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
        if self.npc_pair().is_some() {
            return self.npc_native(site, config);
        }
        if self.owner_input().is_some() {
            return self.owner_native(site, config);
        }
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
                if let Some(class) = config.get("$").and_then(Json::as_str) {
                    match class {
                        "STU_1FF67CA6" => return Some(Value::Entity(sub.entity)),
                        "STU_37F20D24" => return Some(Value::Asset(self.mode())),
                        "STU_A77AC2AC" => {
                            return Some(Value::Bool(
                                self.mode() == crate::game_content::TUTORIAL_MODE,
                            ));
                        }
                        "STU_4A101787" | "STU_D3EB8D87" => return Some(Value::Bool(false)),
                        "STU_E72F6348"
                            if sub.owner == 0
                                && self.ecs_entity_exists(GAME_MODE_ENTITY) == Some(false)
                                && native_shape(config, class, Some("m_entity"))
                                && config.get("m_entity").is_some_and(|mode| {
                                    native_shape(mode, "STU_A3DEF368", None)
                                }) =>
                        {
                            return Some(Value::Bool(false));
                        }
                        "STU_295D117D" if sub.owner == 0 => return Some(Value::Null),
                        "STU_ED45C5E8"
                            if sub.owner == 0
                                && (crate::script_expr::is_zeroed_owner_selector(config)
                                    || crate::script_expr::native_fields(
                                        config,
                                        &[
                                            "m_B2ABF4FF",
                                            "m_2BA6230F",
                                            "m_5912C8DF",
                                            "m_5A72EEF5",
                                            "m_C9E6F46B",
                                        ],
                                    )) =>
                        {
                            return Some(Value::Null);
                        }
                        "STU_A3DEF368" if sub.owner != 0 => {
                            return self
                                .graphs()
                                .mode_variables(self.mode())
                                .map(|_| Value::Entity(GAME_MODE_ENTITY));
                        }
                        _ if sub.owner != 0 => return None,
                        _ => {}
                    }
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

    pub(super) fn ecs_native_uses_initial(&self, site: Site, config: &Json) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_native_uses_initial(site, config);
        }
        false
    }

    pub(super) fn ecs_ruleset(&self, id: u32) -> Option<Value> {
        if self.npc_pair().is_some() {
            return self.npc_ruleset(id);
        }
        let sub = self.subject_comp()?;
        if sub.hero != 0 || self.owner_input().is_some() {
            return crate::body_ruleset::get(
                self.graphs(),
                self.mode(),
                sub.hero,
                crate::body_ruleset::ActorKind::Player,
                id,
            );
        }
        None
    }

    pub(super) fn ecs_static_target(&self, tag: u64) -> Option<u32> {
        if self.npc_pair().is_some() {
            return self.npc_static_target(tag);
        }
        let enc = self.encounter()?;
        match enc.anchors.targets(tag)? {
            &[entity] => Some(entity),
            _ => None,
        }
    }

    pub(super) fn ecs_team_members(&self, team: u8) -> Option<u32> {
        if self.npc_pair().is_some() {
            return self.npc_team_members(team);
        }
        if let Some(enc) = self.encounter() {
            return (team < 5).then_some(u32::from(team == enc.director_team));
        }
        self.env()
            .team_member_counts
            .and_then(|counts| counts.count(team))
    }

    pub(super) fn ecs_participant_targets(&self, site: Site, filter: &Json) -> Option<Vec<u32>> {
        if self.owner_input().is_some() {
            return self.owner_participant_targets(site, filter);
        }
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
        if self.npc_pair().is_some() {
            return self.npc_related_entity(relation, entity);
        }
        if self.owner_input().is_some() {
            return self.owner_related_entity(site, relation, entity);
        }
        if self.encounter().is_some() {
            if (site.entity, relation) != (GAME_MODE_ENTITY, EntityRelation::CurrentPossessor) {
                return None;
            }
            return crate::game_combat::encounter_possessor_in_world(self.world, entity);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        if sub.owner != 0 {
            return match relation {
                EntityRelation::CreatorBody if entity == sub.entity => Some(sub.owner),
                EntityRelation::OwningController if entity == sub.entity => Some(
                    self.world
                        .get::<super::components::AuthoredPetOwner>(self.subject)
                        .map_or(0, |owner| owner.0),
                ),
                EntityRelation::PossessedBody if entity == 0 => Some(0),
                EntityRelation::PossessedBody => self.spatial_frame()?.controller_body(entity),
                _ => None,
            };
        }
        match relation {
            EntityRelation::PossessedBody
                if entity == sub.entity && sub.placement_graphs.contains(&site.graph) =>
            {
                Some(sub.entity)
            }
            EntityRelation::OwningController
            | EntityRelation::CurrentPossessor
            | EntityRelation::AiControlEntity
                if entity == sub.entity =>
            {
                Some(sub.controller)
            }
            EntityRelation::PossessedBody | EntityRelation::ControllerBodyField if entity == 0 => {
                Some(0)
            }
            EntityRelation::PossessedBody if sub.controller != 0 && entity == sub.controller => {
                Some(sub.entity)
            }
            _ => None,
        }
    }

    pub(super) fn ecs_linked_entity(&self, _site: Site, entity: u32, slot: u32) -> Option<u32> {
        if self.npc_pair().is_some() {
            return self.npc_linked_entity(entity, slot);
        }
        None
    }

    pub(super) fn ecs_entity_team(&self, site: Site, entity: u32) -> Option<i8> {
        if self.npc_pair().is_some() {
            return self.npc_entity_team(entity);
        }
        if self.owner_input().is_some() {
            return self.owner_entity_team(site, entity);
        }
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

    pub(super) fn ecs_entity_hero(&self, site: Site, entity: u32) -> Option<u64> {
        if self.npc_pair().is_some() {
            return self.npc_entity_hero(site, entity);
        }
        if let Some(sub) = self.subject_comp() {
            if entity == sub.entity && sub.hero != 0 {
                return Some(sub.hero);
            }
        }
        self.spatial_frame()?.actor_hero(entity)
    }

    pub(super) fn ecs_entity_definition(&self, site: Site, entity: u32) -> Option<u64> {
        if self.npc_pair().is_some() {
            return self.npc_entity_definition(site, entity);
        }
        if self.owner_input().is_some() {
            return self.owner_entity_definition(site, entity);
        }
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
        self.env().anim_timing.as_deref()?.duration(
            sub.body_definition,
            blend_tree,
            alias,
            category,
        )
    }

    pub(super) fn ecs_local_command_present(&self, site: Site) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_local_command_present(site);
        }
        let sub = self.subject_comp()?;
        (sub.admits_local_command_query
            && crate::script_expr::valid_entity(sub.entity)
            && site.entity == sub.entity)
            .then_some(false)
    }

    pub(super) fn ecs_has_dynamic_map_rigid_bodies(&self, site: Site) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_has_dynamic_map_rigid_bodies(site);
        }
        let sub = self.subject_comp()?;
        (sub.admits_dynamic_rigid_bodies_query && site.entity == sub.entity).then_some(false)
    }

    pub(super) fn ecs_local_combat_context_available(&self, site: Site) -> Option<bool> {
        if self.npc_pair().is_some() {
            return Some(false);
        }
        let sub = self.subject_comp()?;
        (sub.admits_local_command_query
            && crate::script_expr::valid_entity(sub.entity)
            && site.entity == sub.entity)
            .then_some(false)
    }

    pub(super) fn ecs_for_code_transport(&self, _site: Site) -> Option<bool> {
        self.subject_comp().is_some().then_some(false)
    }

    pub(super) fn ecs_body_on_fire(&self, site: Site, entity: u32) -> Option<OnFire> {
        if self.npc_pair().is_some() {
            return self.npc_body_on_fire(site, entity);
        }
        if self.owner_input().is_some() {
            let sub = self.subject_comp()?;
            return self
                .owner_related_entity(site, EntityRelation::CurrentPossessor, entity)
                .map(|_| OnFire::Active(sub.controller_on_fire));
        }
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
        if self.owner_input().is_some() {
            self.is_owner_site(site).then_some(())?;
            let dead = self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some());
            return self
                .env()
                .room_activity
                .map(|activity| activity.allows_body_activity() && !dead);
        }
        let sub = self.subject_comp()?;
        (sub.owner == 0 && site.entity == sub.entity).then_some(true)
    }

    pub(super) fn ecs_room_actor_identity(&self, entity: u32) -> Option<u64> {
        self.spatial_frame()?.actor_identity(entity)
    }

    pub(super) fn ecs_room_body_generation(&self, wire: u32) -> Option<u64> {
        self.spatial_frame()?.body_generation(wire)
    }

    pub(super) fn ecs_outline_context_available(&self, site: Site) -> Option<bool> {
        if self.npc_pair().is_some() {
            return Some(false);
        }
        let sub = self.subject_comp()?;
        (crate::script_expr::valid_entity(sub.entity) && site.entity == sub.entity).then_some(false)
    }

    pub(super) fn ecs_supports_static_model_protection(&self, site: Site) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_supports_static_model_protection(site);
        }
        false
    }

    pub(super) fn ecs_spatial_binding_owner_available(&self, site: Site) -> Option<bool> {
        let sub = self.subject_comp()?;
        (crate::script_expr::valid_entity(sub.entity) && site.entity == sub.entity).then_some(false)
    }

    pub(super) fn ecs_voice_category_service_available(&self, site: Site) -> Option<bool> {
        let sub = self.subject_comp()?;
        (crate::script_expr::valid_entity(sub.entity) && site.entity == sub.entity).then_some(false)
    }

    pub(super) fn ecs_player_stats_available(&self, site: Site) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_player_stats_service_available(site);
        }
        if self.owner_input().is_some() {
            return self.is_owner_site(site).then_some(true);
        }
        let sub = self.subject_comp()?;
        (crate::script_expr::valid_entity(sub.entity) && site.entity == sub.entity).then_some(false)
    }

    pub(super) fn ecs_player_stats_service_available(&self, site: Site) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_player_stats_service_available(site);
        }
        if self.owner_input().is_some() {
            return self.is_owner_site(site).then_some(true);
        }
        let sub = self.subject_comp()?;
        (sub.owner == 0
            && crate::script_expr::valid_entity(sub.entity)
            && site.entity == sub.entity)
            .then_some(false)
    }

    pub(super) fn ecs_player_stats_sink_ready(&self, site: Site) -> bool {
        if self.owner_input().is_some() {
            return self.is_owner_site(site);
        }
        false
    }

    pub(super) fn ecs_record_player_stat(
        &mut self,
        site: Site,
        target: u32,
        stat: u64,
        amount: f64,
    ) -> bool {
        if !self.is_owner_site(site) {
            return false;
        }
        let frame = self.env().spatial_frame.clone();
        if let (Some(frame), Some(outbox)) = (frame.as_deref(), self.requests_mut()) {
            let _ = outbox
                .script_requests
                .queue_record_stat(frame, target, stat, amount);
        }
        true
    }

    pub(super) fn ecs_combat_targets(&self, site: Site, config: &Json) -> Option<Vec<u32>> {
        if self.npc_pair().is_some() {
            return self.npc_combat_targets(site, config);
        }
        None
    }

    pub(super) fn ecs_targets_with_tag(
        &self,
        site: Site,
        tag: u64,
        excluded: u64,
    ) -> Option<Vec<u32>> {
        if self.npc_pair().is_some() {
            return self.npc_targets_with_tag(site, tag, excluded);
        }
        if self.is_owner_site(site) {
            let Some(entities) = self.spatial_frame().and_then(|f| f.entity_facts()) else {
                return Some(Vec::new());
            };
            let matches = entities
                .iter()
                .filter_map(|(&entity, facts)| {
                    (facts.tags.presence(tag) == Some(true)
                        && facts.tags.presence(excluded) != Some(true))
                    .then_some(entity)
                })
                .collect();
            return Some(matches);
        }
        None
    }

    pub(super) fn ecs_tagged_placements(&self, site: Site, tag: u64) -> Option<&[u32]> {
        if self.npc_pair().is_some() {
            return self.npc_tagged_placements(site, tag);
        }
        None
    }

    pub(super) fn ecs_entity_component92(&self, site: Site, entity: u32) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_entity_component92(site, entity);
        }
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
        site: Site,
        target: u32,
        variable: u32,
        value: Value,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_write_foreign_entity_variable(site, target, variable, value);
        }
        if self.is_owner_site(site) {
            let Some(entity) = self.subject_comp().map(|s| s.entity) else {
                return false;
            };
            if target == entity {
                return false;
            }
            let frame = self.env().spatial_frame.clone();
            return frame.as_deref().is_some_and(|frame| {
                self.requests_mut().is_some_and(|o| {
                    o.script_requests
                        .queue_entity_variable_write(frame, target, variable, value)
                })
            });
        }
        false
    }
}
