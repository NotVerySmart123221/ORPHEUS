//! Owner-input-backed player ability, pet/possession, aura, targeting, and native
//! StateScript host helpers on [`RoomScriptWorld`].
//!
//! Activated purely by orthogonal component presence (`self.owner_input().is_some()`),
//! reading and mutating `ScriptSubjectComponent`, `ScriptPoseComponent`,
//! `ScriptVitalsComponent`, `ScriptTagsAndModsComponent`, `ScriptOwnerInputComponent`,
//! `ScriptRequestsOutboxComponent`, and `ScriptEnvResource`.

use serde_json::Value as Json;

use super::RoomScriptWorld;
use crate::{
    game_content::{TUTORIAL_MODE, is_junkenstein_mode},
    game_hitscan::direction_for_angles,
    pve_encounter::messages::{DefenderSighting, SIGHTING, SIGHTING_TAGS, SightingSource},
    script_expr::{EntityRelation, native_shape, valid_entity},
    script_init::{
        HookPullGeometry, LandingSelection, MAX_INIT_WORK, PetSpawn, PlayScript, RoomMessage, Site,
        ViewSightProfile, ViewTargetQuery,
    },
    script_wire::{Value, Variables},
    world::GAME_MODE_ENTITY,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntityVectorQuery {
    Forward,
    Right,
    Up,
    EyePosition,
}

const ENTITY_VECTOR_QUERIES: &[(&str, EntityVectorQuery)] = &[
    ("STU_021D01CD", EntityVectorQuery::Forward),
    ("STU_24087C9E", EntityVectorQuery::Forward),
    ("STU_66F3B89E", EntityVectorQuery::Right),
    ("STU_EE66D6C3", EntityVectorQuery::Up),
    ("STU_FC99C77E", EntityVectorQuery::EyePosition),
];

impl EntityVectorQuery {
    fn from_stu_class(class: &str) -> Option<Self> {
        ENTITY_VECTOR_QUERIES
            .iter()
            .find(|&&(name, _)| name == class)
            .map(|&(_, kind)| kind)
    }
}

impl RoomScriptWorld<'_> {
    pub(super) fn is_owner_site(&self, site: Site) -> bool {
        self.owner_input().is_some()
            && self
                .subject_comp()
                .is_some_and(|s| site.entity == s.entity && valid_entity(s.entity))
    }

    pub(super) fn owner_own_filter_flags(&self) -> u64 {
        let Some(sub) = self.subject_comp() else {
            return 0;
        };
        let mut flags = sub.body_filter;
        if is_junkenstein_mode(self.mode()) {
            flags |= 1;
            if self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
            {
                flags |= 0x10;
            }
        }
        flags
    }

    pub(crate) fn owner_primary_hero_body(&self) -> Option<u64> {
        let hero = self.subject_comp()?.hero;
        self.graphs().bodies().iter().find_map(|(&guid, body)| {
            (body.hero.as_deref().and_then(orpheus_core::parse_guid) == Some(hero)).then_some(guid)
        })
    }

    fn authored_pet_max_health(&self, graph_index: u32) -> Option<f64> {
        let graph = self.graphs().graph(graph_index)?;
        for node in &graph.nodes {
            if let Some(entries) = node
                .fields
                .get("m_143D4C5B")
                .or_else(|| node.fields.get("m_4E87690F"))
                .and_then(Json::as_array)
            {
                for entry in entries {
                    if entry
                        .pointer("/m_out_Var/m_identifier")
                        .and_then(Json::as_u64)
                        == Some(587)
                    {
                        if let Some(v) = entry
                            .pointer("/m_value/m_value")
                            .and_then(Json::as_f64)
                            .filter(|v| v.is_finite() && *v > 1.0)
                        {
                            return Some(v);
                        }
                    }
                }
            }
        }
        None
    }

    pub(super) fn owner_hook_pull_geometry(&self, site: Site) -> Option<HookPullGeometry> {
        if !self.is_owner_site(site)
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
        {
            return None;
        }
        let settings = &self.pose()?.mover_settings;
        let radius = settings.stand_radius.max(0.02);
        Some(HookPullGeometry {
            radius,
            segment: (settings.stand_height - settings.stand_pogo - 2.0 * radius).max(0.1 * radius),
            step_down: settings.step_down,
            slope_cos: settings.max_slope.to_radians().cos(),
        })
    }

    pub(super) fn owner_shockwave_targets(&self, site: Site, reach: f64) -> Option<Vec<u32>> {
        if !self.is_owner_site(site) {
            return None;
        }
        let frame = self.spatial_frame()?;
        let sub = self.subject_comp()?;
        let origin = self.pose()?.position;
        let radius = if reach.is_finite() && reach > 0.0 {
            reach
        } else {
            8.0
        };
        let my_team = u8::try_from((sub.body_filter >> 23) & 31)
            .ok()
            .filter(|&bits| bits > 0)
            .map(|bits| bits.trailing_zeros() as u8);
        let mut out = Vec::new();
        for c in frame.candidates() {
            if c.entity == sub.entity {
                continue;
            }
            if my_team.is_some() && c.team == my_team {
                continue;
            }
            let dx = c.position[0] - origin[0];
            let dy = c.position[1] - origin[1];
            let dz = c.position[2] - origin[2];
            if dx.hypot(dz) <= radius && dy.abs() <= 4.0 {
                out.push(c.entity);
            }
        }
        Some(out)
    }

    pub(super) fn owner_select_landing(&self, site: Site) -> LandingSelection {
        if !self.is_owner_site(site) {
            return LandingSelection::Unhandled;
        }
        let Some(pose) = self.pose() else {
            return LandingSelection::Unhandled;
        };
        let Some(frame) = self.spatial_frame() else {
            return LandingSelection::Point(pose.position);
        };
        let origin = pose.eye_position.unwrap_or([
            pose.position[0],
            pose.position[1] + 1.5,
            pose.position[2],
        ]);
        let raw_dir = direction_for_angles(pose.movement.yaw, pose.movement.pitch);
        let dir = if raw_dir[1] > -0.08 {
            let hlen = raw_dir[0].hypot(raw_dir[2]).max(1e-4);
            [raw_dir[0] / hlen * 0.995, -0.095, raw_dir[2] / hlen * 0.995]
        } else {
            raw_dir
        };
        let reach = if pose.movement.air_ticks == 0 {
            8.5
        } else {
            22.0
        };
        let vm_frame = pose.movement.frame.unwrap_or(0);
        let probe = match frame.ray_cast(site, vm_frame, origin, dir, reach).flatten() {
            Some(hit) => [
                hit.point[0] + hit.normal[0] * 0.35,
                hit.point[1] + hit.normal[1] * 0.35,
                hit.point[2] + hit.normal[2] * 0.35,
            ],
            None => crate::static_ray::along(origin, dir, reach),
        };
        let down_origin = [probe[0], probe[1] + 1.5, probe[2]];
        if let Some(floor) = frame
            .ray_cast(site, vm_frame, down_origin, [0.0, -1.0, 0.0], 25.0)
            .flatten()
        {
            return LandingSelection::Point(floor.point);
        }
        LandingSelection::Point(probe)
    }

    pub(super) fn owner_view_targets(
        &self,
        site: Site,
        query: &ViewTargetQuery<'_>,
    ) -> Option<Vec<u32>> {
        if !self.is_owner_site(site) || query.source != site.entity {
            return None;
        }
        let frame = self.spatial_frame()?;
        if query.sight.is_none() && query.eye_heading.is_none() {
            if let Some(empty) = frame.empty_view_targets(query) {
                return Some(empty);
            }
            let fallback = ViewSightProfile {
                static_mask: frame.terrain_category(),
                block_actor_flags: 0,
                samples: vec![0.5],
            };
            return frame.view_targets(&ViewTargetQuery {
                sight: Some(&fallback),
                ..*query
            });
        }
        frame.view_targets(query)
    }

    pub(super) fn owner_spawn_pet(&mut self, site: Site, spawn: PetSpawn) -> Option<u32> {
        if !self.is_owner_site(site)
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
        {
            return None;
        }
        let pet_id = crate::game_combat::next_pet_wire_id();
        if spawn.possessable && self.graphs().entity_body(spawn.definition).is_some() {
            self.tags_mods_mut()?
                .spawned_possessables
                .insert(pet_id, spawn.definition);
            return Some(pet_id);
        }
        let (entity, own_pos, yaw) = {
            let sub = self.subject_comp()?;
            let pose = self.pose()?;
            (sub.entity, pose.position, pose.movement.yaw)
        };
        let mut pos = spawn.position.unwrap_or(own_pos);
        let rules = crate::hero_ability_rules::HeroAbilityRules::defaults();
        let at_self = (pos[0] - own_pos[0]).hypot(pos[2] - own_pos[2]) < 0.35;
        if spawn.attach.is_none() && at_self && spawn.definition == rules.ice_wall.entity {
            let aimed = match self.owner_select_landing(site) {
                LandingSelection::Point(pt) => pt,
                LandingSelection::Unhandled | LandingSelection::Invalid => {
                    let rad = f64::from(yaw) * std::f64::consts::TAU / 65_536.0;
                    let (sin_y, cos_y) = rad.sin_cos();
                    [
                        own_pos[0] + sin_y * 6.0,
                        own_pos[1],
                        own_pos[2] + cos_y * 6.0,
                    ]
                }
            };
            pos = aimed;
        }
        let authored_pools = self
            .graphs()
            .entity_body(spawn.definition)
            .and_then(|body| {
                crate::game_pools::authored_pools(self.graphs(), body)
                    .ok()
                    .flatten()
            });
        let max_health = authored_pools
            .map(|p| p.total())
            .filter(|h| *h > 0.0)
            .or_else(|| self.authored_pet_max_health(site.graph));
        let local_offset = spawn.attach.map(|_| {
            if let Some(world_pos) = spawn.position {
                let dx = world_pos[0] - own_pos[0];
                let dy = (world_pos[1] - own_pos[1]).clamp(0.0, 2.2);
                let dz = world_pos[2] - own_pos[2];
                let rad = f64::from(yaw) * std::f64::consts::TAU / 65_536.0;
                let (sin, cos) = rad.sin_cos();
                let local_x = (dx * cos - dz * sin).clamp(-2.0, 2.0);
                let mut local_z = (dx * sin + dz * cos).clamp(-2.0, 2.0);
                let y = if spawn.bone_attached {
                    if local_z < 0.85 {
                        local_z = 1.35;
                    }
                    dy.clamp(1.05, 1.45)
                } else {
                    dy
                };
                [local_x, y, local_z]
            } else if spawn.bone_attached {
                [0.0, 1.15, 1.35]
            } else {
                [0.0, 0.0, 0.0]
            }
        });
        let cached_hp = max_health.unwrap_or_else(|| {
            self.vitals_comp()
                .map_or(200.0, |v| v.vitals.maximum().max(200.0))
        });
        self.tags_mods_mut()?
            .pet_positions
            .insert(pet_id, (pos, cached_hp));
        let frame = self.env().spatial_frame.clone();
        if let (Some(frame), Some(outbox)) = (frame.as_deref(), self.requests_mut()) {
            let _ = outbox.script_requests.queue_spawn_pet(
                frame,
                entity,
                pet_id,
                spawn.definition,
                spawn.attach,
                pos,
                yaw,
                max_health,
                local_offset,
            );
        }
        Some(pet_id)
    }

    pub(super) fn owner_despawn_pet(&mut self, site: Site, pet_entity: u32) -> bool {
        if !self.is_owner_site(site) {
            return false;
        }
        let Some(entity) = self.subject_comp().map(|s| s.entity) else {
            return false;
        };
        if let Some(tags) = self.tags_mods_mut() {
            tags.pet_positions.remove(&pet_entity);
            tags.spawned_possessables.remove(&pet_entity);
        }
        let frame = self.env().spatial_frame.clone();
        if let (Some(frame), Some(outbox)) = (frame.as_deref(), self.requests_mut()) {
            let _ = outbox
                .script_requests
                .queue_despawn_pet(frame, entity, pet_entity);
        }
        true
    }

    pub(super) fn owner_request_possess_entity(&mut self, site: Site, target: u32) -> bool {
        if !self.is_owner_site(site) {
            return false;
        }
        let Some(body_def) = self.subject_comp().map(|s| s.body_definition) else {
            return false;
        };
        let Some(definition) = self
            .tags_mods()
            .and_then(|t| t.spawned_possessables.get(&target).copied())
        else {
            return false;
        };
        if definition != body_def
            && (self.graphs().bodies().contains_key(&definition)
                || self.graphs().entity_body(definition).is_some())
        {
            if let Some(tags) = self.tags_mods_mut() {
                tags.pending_body_swap = Some(definition);
                return true;
            }
        }
        false
    }

    pub(super) fn owner_observe_local_game_message(&mut self, site: Site, message: u64) {
        if !self.is_owner_site(site) || !self.env().unpossess_messages.contains(&message) {
            return;
        }
        let Some(body_def) = self.subject_comp().map(|s| s.body_definition) else {
            return;
        };
        if let Some(primary) = self.owner_primary_hero_body() {
            if primary != body_def {
                if let Some(tags) = self.tags_mods_mut() {
                    tags.pending_body_swap = Some(primary);
                }
            }
        }
    }

    pub(super) fn owner_request_corpse_retirement(&mut self, site: Site, entity: u32) -> bool {
        if !self.is_owner_site(site) || !valid_entity(entity) {
            return false;
        }
        let Some((own_entity, body_def)) =
            self.subject_comp().map(|s| (s.entity, s.body_definition))
        else {
            return false;
        };
        if entity == own_entity {
            if let Some(primary) = self.owner_primary_hero_body() {
                if primary != body_def {
                    if let Some(tags) = self.tags_mods_mut() {
                        tags.pending_body_swap = Some(primary);
                        return true;
                    }
                }
            }
            return false;
        }
        let is_pet = self.tags_mods().is_some_and(|t| {
            t.pet_positions.contains_key(&entity) || t.spawned_possessables.contains_key(&entity)
        });
        if is_pet {
            return self.owner_despawn_pet(site, entity);
        }
        false
    }

    pub(super) fn owner_duplicate_target_entity(&mut self, site: Site, target: u32) -> bool {
        if !self.is_owner_site(site) || !valid_entity(target) {
            return false;
        }
        let Some((entity, body_def)) = self.subject_comp().map(|s| (s.entity, s.body_definition))
        else {
            return false;
        };
        if target == entity {
            return false;
        }
        let frame = self.env().spatial_frame.clone();
        let Some(frame) = frame.as_deref() else {
            return false;
        };
        self.requests_mut().is_some_and(|o| {
            o.script_requests
                .queue_start_duplicate(frame, entity, target, body_def)
        })
    }

    pub(super) fn owner_set_target_aura(
        &mut self,
        site: Site,
        targets: &[u32],
        effect: u64,
        param: Option<f64>,
        elapsed_ms: u64,
    ) -> bool {
        if !self.is_owner_site(site) {
            return false;
        }
        let Some((entity, body_filter, position)) = self.subject_comp().and_then(|s| {
            let pos = self.pose()?.position;
            Some((s.entity, s.body_filter, pos))
        }) else {
            return false;
        };
        let rules = crate::hero_ability_rules::HeroAbilityRules::defaults();
        let frame = self.env().spatial_frame.clone();
        if targets.is_empty() {
            let removed = self
                .tags_mods_mut()
                .and_then(|t| t.active_auras.remove(&site));
            if let (Some(frame), Some(outbox)) = (frame.as_deref(), self.requests_mut()) {
                if let Some((prev, prev_effect, _)) = removed {
                    for prev_target in prev {
                        if valid_entity(prev_target) {
                            let _ = outbox.script_requests.queue_detach_aura_status(
                                frame,
                                prev_target,
                                site,
                                prev_effect,
                            );
                        }
                    }
                }
                if effect == rules.sombra_hack.effect {
                    let _ = outbox
                        .script_requests
                        .queue_hack_health_pack(frame, entity, position);
                }
            }
            return true;
        }
        let previously_latched = self
            .tags_mods()
            .and_then(|t| t.active_auras.get(&site))
            .map(|(prev, _, _)| prev.clone())
            .unwrap_or_default();
        if let Some(tags) = self.tags_mods_mut() {
            tags.active_auras
                .insert(site, (targets.to_vec(), effect, param));
        }
        let Some(frame) = frame.as_deref() else {
            return true;
        };
        let Some(outbox) = self.requests_mut() else {
            return true;
        };
        for &prev_target in &previously_latched {
            if valid_entity(prev_target) && !targets.contains(&prev_target) {
                let _ = outbox.script_requests.queue_detach_aura_status(
                    frame,
                    prev_target,
                    site,
                    effect,
                );
            }
        }
        let dt = (elapsed_ms as f64 / 1000.0).min(0.05);
        let own_team = crate::match_scene::team_from_spawn_filter(body_filter);
        let mut hacked_enemy = false;
        for &target in targets {
            if !valid_entity(target) {
                continue;
            }
            if !previously_latched.contains(&target) {
                let _ = outbox
                    .script_requests
                    .queue_attach_aura_status(frame, target, site, effect);
            }
            let is_ally = target == entity
                || frame
                    .candidates()
                    .iter()
                    .find(|c| c.entity == target)
                    .is_some_and(|c| own_team.is_some() && c.team == own_team);
            if is_ally {
                if dt > 0.0 && rules.is_heal_aura_effect(effect) {
                    if let Some(rate) = param.filter(|r| r.is_finite() && *r > 1.0 && *r <= 300.0) {
                        let _ = outbox
                            .script_requests
                            .queue_health(frame, target, rate * dt);
                    }
                }
            } else if effect == rules.sombra_hack.effect && !previously_latched.contains(&target) {
                let _ = outbox.script_requests.queue_stun(
                    frame,
                    target,
                    rules.sombra_hack.interrupt_ticks,
                );
                hacked_enemy = true;
            }
        }
        if effect == rules.sombra_hack.effect && !hacked_enemy && previously_latched.is_empty() {
            let _ = outbox
                .script_requests
                .queue_hack_health_pack(frame, entity, position);
        }
        true
    }

    pub(super) fn owner_send_message(
        &mut self,
        site: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if !self.is_owner_site(site) {
            return false;
        }
        let Some((entity, controller, body_filter)) = self
            .subject_comp()
            .map(|s| (s.entity, s.controller, s.body_filter))
        else {
            return false;
        };
        if is_junkenstein_mode(self.mode())
            && message == SIGHTING
            && self
                .owner_input()
                .is_some_and(|o| o.defenders.contains(&target) && o.sightings.len() < MAX_INIT_WORK)
        {
            let position = self.pose().map_or([0.0; 3], |p| p.position);
            let tags = SIGHTING_TAGS.map(|tag| self.ecs_has_target_tag(site, entity, tag));
            if let Some(owner) = self.owner_input_mut() {
                owner.sightings.push(DefenderSighting {
                    target,
                    source: SightingSource {
                        entity,
                        position,
                        tags,
                        filter_flags: Some(body_filter),
                    },
                    parameters: parameters.clone(),
                });
                return true;
            }
        }
        let frame = self.env().spatial_frame.clone();
        if (target == GAME_MODE_ENTITY || target == controller) && frame.is_some() {
            return true;
        }
        if valid_entity(target) {
            if let (Some(frame), Some(outbox)) = (frame.as_deref(), self.requests_mut()) {
                let _ = outbox.script_requests.queue_message(
                    frame,
                    target,
                    RoomMessage {
                        id: message,
                        parameters: parameters.clone(),
                    },
                );
                return true;
            }
        }
        false
    }

    pub(super) fn owner_route_game_message(
        &mut self,
        site: Site,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if !self.is_owner_site(site) {
            return false;
        }
        let Some(entity) = self.subject_comp().map(|s| s.entity) else {
            return false;
        };
        let frame = self.env().spatial_frame.clone();
        if let (Some(frame), Some(outbox)) = (frame.as_deref(), self.requests_mut()) {
            let _ = outbox.script_requests.queue_broadcast_others(
                frame,
                entity,
                RoomMessage {
                    id: message,
                    parameters: parameters.clone(),
                },
            );
        }
        true
    }

    pub(super) fn owner_play_script(
        &mut self,
        site: Site,
        target: u32,
        request: PlayScript,
    ) -> bool {
        if !self.is_owner_site(site) {
            return false;
        }
        let Some(entity) = self.subject_comp().map(|s| s.entity) else {
            return false;
        };
        let graphs = std::sync::Arc::clone(&self.env().graphs);
        let frame = self.env().spatial_frame.clone();
        if target != entity && valid_entity(target) {
            if let Some(ticks) =
                crate::game_combat::extract_play_script_stun_ticks(&graphs, &request)
            {
                if let (Some(frame), Some(outbox)) = (frame.as_deref(), self.requests_mut()) {
                    let _ = outbox.script_requests.queue_stun(frame, target, ticks);
                }
            }
            if graphs.graph(request.graph).is_some() && !graphs.is_client_only_graph(request.graph)
            {
                if let (Some(frame), Some(outbox)) = (frame.as_deref(), self.requests_mut()) {
                    if outbox.script_requests.queue_play_script(
                        frame,
                        site,
                        target,
                        request.clone(),
                    ) {
                        return true;
                    }
                }
            }
            if self.tags_mods().is_some_and(|t| {
                t.pet_positions.contains_key(&target)
                    || t.spawned_possessables.contains_key(&target)
            }) {
                return true;
            }
        }
        graphs.is_client_only_graph(request.graph) || graphs.graph(request.graph).is_some()
    }

    pub(super) fn owner_queue_equipped_voice(
        &mut self,
        site: Site,
        slot: usize,
        choose: &mut dyn FnMut(usize) -> usize,
    ) -> bool {
        let Some(effect) = self
            .owner_input()
            .and_then(|o| o.wheel_cosmetics.voice_effects.get(slot).copied())
        else {
            return false;
        };
        let frame = self.env().spatial_frame.clone();
        let Some((cue, listeners)) = frame.as_deref().and_then(|frame| {
            frame.actor_voice_request(
                site.entity,
                crate::game_combat::ActorVoiceQuery::EquippedEffect(effect),
                choose,
            )
        }) else {
            return false;
        };
        self.ecs_queue_room_cue(site, &listeners, cue)
    }

    pub(super) fn owner_related_entity(
        &self,
        site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        let sub = self.subject_comp()?;
        if !self.is_owner_site(site)
            || !valid_entity(sub.controller)
            || sub.controller == sub.entity
        {
            return None;
        }
        if matches!(relation, EntityRelation::OwningController)
            && self
                .spatial_frame()
                .is_some_and(|frame| frame.is_unowned_body(entity) || frame.is_retired(entity))
        {
            return Some(0);
        }
        let pose = self.pose()?;
        let host = crate::entity_script_host::EntityHostIdentity {
            body: sub.entity,
            controller: sub.controller,
            team: 0,
            position: pose.position,
            movement: pose.movement,
        };
        if let Some(resolved) = crate::entity_script_host::EntityScriptHost::resolve_relation(
            host,
            relation,
            entity,
            sub.in_transfer_startup,
        ) {
            return Some(resolved);
        }
        match relation {
            EntityRelation::OwningController => self.spatial_frame()?.actor_controller(entity),
            EntityRelation::PossessedBody if !valid_entity(entity) => Some(0),
            EntityRelation::ControllerBodyField if entity == sub.controller => Some(sub.entity),
            EntityRelation::ControllerBodyField
                if entity == sub.entity || !valid_entity(entity) =>
            {
                Some(0)
            }
            EntityRelation::AiControlEntity
                if entity == sub.entity || self.spatial_frame().is_some() =>
            {
                Some(0)
            }
            _ => None,
        }
    }

    pub(super) fn owner_native(&self, site: Site, config: &Json) -> Option<Value> {
        let sub = self.subject_comp()?;
        let pose = self.pose()?;
        let is_owner = self.is_owner_site(site);
        if is_owner
            && config
                .get("m_entity")
                .is_some_and(|entity| native_shape(entity, "STU_B5A0CAF0", None))
        {
            if let Some(kind) = config
                .get("$")
                .and_then(Json::as_str)
                .and_then(EntityVectorQuery::from_stu_class)
            {
                let yaw = f64::from(pose.movement.yaw) * std::f64::consts::TAU / 65_536.0;
                let (sin, cos) = yaw.sin_cos();
                let vector = match kind {
                    EntityVectorQuery::Forward => [sin, 0.0, cos],
                    EntityVectorQuery::Right => [cos, 0.0, -sin],
                    EntityVectorQuery::Up => [0.0, 1.0, 0.0],
                    EntityVectorQuery::EyePosition => pose.eye_position.unwrap_or(pose.position),
                };
                return Some(Value::Vector(vector.map(|v| f64::from(v as f32))));
            }
        }
        if is_owner {
            if crate::pve_encounter::messages::sighting_selector(config) {
                if let Some(owner) = self.owner_input() {
                    if !owner.defenders.is_empty() {
                        return Some(crate::pve_encounter::messages::recipients(&owner.defenders));
                    }
                }
                if let Some(frame) = self.spatial_frame() {
                    let bits = (sub.body_filter >> 23) & 31;
                    let own_team = (bits != 0).then(|| bits.trailing_zeros() as u8);
                    let allies: Vec<Value> = frame
                        .candidates()
                        .iter()
                        .filter(|c| {
                            c.entity != sub.entity && own_team.is_some() && c.team == own_team
                        })
                        .map(|c| Value::Entity(c.entity))
                        .collect();
                    return Some(Value::Array(allies));
                }
            }
            if crate::pve_encounter::messages::self_team_query(config) {
                let team = (sub.body_filter >> 23) & 31;
                return Some(Value::Integer(if team == 0 {
                    -1
                } else {
                    i64::from(team.trailing_zeros())
                }));
            }
        }
        match config.get("$")?.as_str()? {
            "STU_1FF67CA6" => Some(Value::Entity(sub.entity)),
            "STU_310D6529" => {
                const THROTTLE_UNIT: f32 = 1.0 / 127.0;
                let [right, forward] = pose
                    .throttles
                    .map(|byte| f64::from(f32::from(byte) * THROTTLE_UNIT));
                Some(Value::Vector([right, forward, 0.0]))
            }
            "STU_F4C77F4A"
                if is_owner
                    && self.mode() != 0
                    && self
                        .owner_related_entity(site, EntityRelation::OwningController, sub.entity)
                        .is_some()
                    && crate::script_expr::native_fields(config, &["m_4BA4C058", "m_value"])
                    && config["m_4BA4C058"].as_u64() == Some(1) =>
            {
                let inner = config.get("m_value")?;
                if !native_shape(inner, "STU_37F20D24", Some("m_resourceKey"))
                    || inner.get("m_resourceKey") != Some(&Json::Null)
                {
                    return None;
                }
                self.owner_native(site, inner)
            }
            "STU_37F20D24" => Some(Value::Asset(self.mode())),
            "STU_A3DEF368"
                if is_owner
                    && native_shape(config, "STU_A3DEF368", None)
                    && self.ecs_entity_exists(GAME_MODE_ENTITY) == Some(true) =>
            {
                Some(Value::Entity(GAME_MODE_ENTITY))
            }
            "STU_E72F6348"
                if is_owner
                    && self.ecs_entity_exists(GAME_MODE_ENTITY) == Some(false)
                    && native_shape(config, "STU_E72F6348", Some("m_entity"))
                    && config
                        .get("m_entity")
                        .is_some_and(|mode| native_shape(mode, "STU_A3DEF368", None)) =>
            {
                Some(Value::Bool(false))
            }
            "STU_4A101787" => Some(Value::Bool(false)),
            "STU_D3685C04" if is_owner && native_shape(config, "STU_D3685C04", None) => {
                Some(Value::Bool(false))
            }
            "STU_ED45C5E8"
                if is_owner
                    && config
                        .get("m_B2ABF4FF")
                        .is_some_and(|owner| native_shape(owner, "STU_B5A0CAF0", None)) =>
            {
                let max_range = config
                    .pointer("/m_2BA6230F/m_value")
                    .and_then(Json::as_f64)
                    .unwrap_or(0.0);
                let allies: Vec<Value> = if let Some(frame) = self.spatial_frame() {
                    let bits = (sub.body_filter >> 23) & 31;
                    let own_team = (bits != 0).then(|| bits.trailing_zeros() as u8);
                    frame
                        .candidates()
                        .iter()
                        .filter(|c| {
                            if c.entity == sub.entity || own_team.is_none() || c.team != own_team {
                                return false;
                            }
                            if max_range > 0.0 {
                                let dx = c.position[0] - pose.position[0];
                                let dy = c.position[1] - pose.position[1];
                                let dz = c.position[2] - pose.position[2];
                                dx.hypot(dy).hypot(dz) <= max_range
                            } else {
                                true
                            }
                        })
                        .map(|c| Value::Entity(c.entity))
                        .collect()
                } else {
                    Vec::new()
                };
                Some(Value::Array(allies))
            }
            "STU_65ABFCCC"
                if is_owner
                    && config
                        .get("m_target")
                        .is_some_and(|owner| native_shape(owner, "STU_B5A0CAF0", None)) =>
            {
                Some(Value::Null)
            }
            "STU_A77AC2AC"
                if is_owner && self.mode() != 0 && native_shape(config, "STU_A77AC2AC", None) =>
            {
                Some(Value::Bool(self.mode() == TUTORIAL_MODE))
            }
            "STU_ED45C5E8"
                if is_owner
                    && self.mode() != 0
                    && crate::script_expr::is_zeroed_owner_selector(config) =>
            {
                Some(Value::Null)
            }
            _ => None,
        }
    }
}
