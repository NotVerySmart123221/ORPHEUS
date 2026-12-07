use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

use serde_json::Value as Json;

use crate::{
    collision_scene::CollisionScene,
    commands::Command,
    game_combat::{RoomScriptRequests, eye_height},
    game_content::{TUTORIAL_MODE, is_junkenstein_mode},
    game_hitscan::{TargetPose, aim_direction, direction_for_angles},
    game_instance::TeamMemberCounts,
    game_replication::OwnerRoomActivity,
    mover::{VelocityChange, sample_movement_flags},
    pve_encounter::messages::{DefenderSighting, SIGHTING, SIGHTING_TAGS, SightingSource},
    script_expr::{EntityRelation, OnFire, RoomEntityFacts, native_shape, valid_entity},
    script_graph::GraphStore,
    script_init::{
        HealthTargetFacts, HookPullGeometry, MAX_INIT_WORK, MovementSample, RoomMessage,
        ScriptedMotion, Site, TargetTagEffect, TargetTagEffects, World,
    },
    script_wire::{Value, Variables},
    static_ray::{Vec3, capsule_entry_distance, norm},
    vitals::{PoolKind, Vitals},
    world::{GAME_MODE_ENTITY, Movement},
};

mod deadeye;
mod native;
mod queries;

#[cfg(test)]
pub(super) use deadeye::target_delta;
pub(crate) use deadeye::{DeadeyeScene, DeadeyeTarget, ViewSubject};

#[derive(Clone)]
pub(super) struct CommandView {
    frame: u32,
    eye: Vec3,
    direction: Vec3,
}

#[derive(Clone)]
pub(super) struct BodyWorld {
    pub(super) graphs: Arc<GraphStore>,
    pub(super) spatial_frame: Option<Arc<crate::game_combat::RoomSpatialFrame>>,
    pub(super) team_member_counts: Option<TeamMemberCounts>,
    pub(super) room_activity: Option<OwnerRoomActivity>,
    pub(super) script_requests: RoomScriptRequests,
    pub(super) controller: u32,
    pub(super) entity: u32,
    pub(super) body_filter: u64,
    pub(super) position: [f64; 3],
    pub(super) eye_position: Option<[f64; 3]>,
    pub(super) movement: Movement,
    pub(super) throttles: [i8; 2],
    pub(super) mode: u64,
    pub(super) hero: u64,
    pub(super) body_definition: u64,
    pub(super) anim_timing: Option<Arc<crate::anim_timing::AnimationTiming>>,
    pub(super) vitals: Vitals,
    pub(super) pool_types_known: bool,
    pub(super) target_tags: Option<BTreeSet<u64>>,
    pub(super) command_views: VecDeque<CommandView>,
    pub(super) wheel_cosmetics: crate::match_scene::WheelCosmetics,
    pub(super) model_hardpoints: Option<Arc<crate::script_graph::ModelHardpoints>>,
    pub(super) target_tag_effects: TargetTagEffects,
    pub(super) controller_on_fire: bool,
    pub(super) defenders: Arc<[u32]>,
    pub(super) sightings: Vec<DefenderSighting>,
    pub(super) sighting_source: Option<SightingSource>,
    pub(super) death_source: Option<crate::game_combat::DeathSourceFacts>,
    pub(super) cinematic_aim: indexmap::IndexMap<Site, [i32; 2]>,
    pub(super) pitch_lock: indexmap::IndexMap<Site, i32>,
    pub(super) surface_target_mode: indexmap::IndexMap<Site, crate::script_init::SurfaceTargetMode>,
    pub(super) facing_claims: indexmap::IndexMap<Site, crate::script_init::AiFacing>,
    pub(super) deadeye_scene: DeadeyeScene,
    pub(super) velocity_changes: Vec<(u32, crate::mover::VelocityChange, bool)>,
    pub(super) scripted_motion: Option<(u32, ScriptedMotion)>,
    pub(super) collision_category: u16,
    pub(super) mover_settings: crate::mover_settings::MoverSettings,
    pub(super) voice_variant_counter: usize,
    pub(super) voice_cooldowns: BTreeMap<(u64, u64), u32>,
    pub(super) pet_positions: BTreeMap<u32, ([f64; 3], f64)>,
    pub(super) spawned_possessables: BTreeMap<u32, u64>,
    pub(super) pending_body_swap: Option<u64>,
    pub(super) combat_mods: BTreeMap<Site, crate::script_init::CombatModEntry>,
    pub(super) deflect: BTreeMap<Site, crate::script_init::DeflectState>,
    pub(super) recall_history: VecDeque<(u32, [f64; 3], f64)>,
    pub(super) active_auras: BTreeMap<Site, (Vec<u32>, u64, Option<f64>)>,
    pub(super) ball_roll_speed: Option<f64>,
    pub(super) in_transfer_startup: bool,
    pub(super) unpossess_messages: Arc<BTreeSet<u64>>,
}

impl BodyWorld {
    pub(super) fn primary_hero_body(&self) -> Option<u64> {
        self.graphs.bodies().iter().find_map(|(&guid, body)| {
            (body.hero.as_deref().and_then(crate::accounts::parse_guid) == Some(self.hero))
                .then_some(guid)
        })
    }
}

impl World for BodyWorld {
    fn spray_placement(
        &self,
        reach: f64,
        command_frame: Option<u32>,
    ) -> Option<Option<crate::script_init::SprayPlacement>> {
        let view = command_frame.and_then(|frame| {
            self.command_views
                .iter()
                .rev()
                .find(|view| view.frame == frame)
        });
        let (eye, direction) = match view {
            Some(view) => (view.eye, view.direction),
            None => (
                self.eye_position?,
                direction_for_angles(self.movement.yaw, self.movement.pitch),
            ),
        };
        self.spatial_frame
            .as_deref()?
            .spray_placement(eye, direction, reach)
    }

    fn equipped_cosmetic(
        &self,
        entity: u32,
        slot: usize,
        cosmetic: crate::script_expr::EquippedCosmetic,
    ) -> Option<u64> {
        use crate::script_expr::EquippedCosmetic;
        if entity != self.entity && entity != self.controller {
            return None;
        }
        let slots = match cosmetic {
            EquippedCosmetic::Spray => &self.wheel_cosmetics.sprays,
            EquippedCosmetic::EmoteAlias => &self.wheel_cosmetics.emote_aliases,
            EquippedCosmetic::EmoteBlendTree => &self.wheel_cosmetics.emote_blend_trees,
        };
        slots.get(slot).copied()
    }

    fn local_command_present(&self, site: Site) -> Option<bool> {
        self.is_player_site(site).then_some(false)
    }

    fn local_combat_context_available(&self, site: Site) -> Option<bool> {
        // The headless owner body has no client-local combat accumulator.
        self.is_player_site(site).then_some(false)
    }

    fn has_dynamic_map_rigid_bodies(&self, site: Site) -> Option<bool> {
        // Native rooms load only static map collision, including during startup.
        self.is_player_site(site).then_some(false)
    }

    fn voice_context(&mut self, site: Site) -> Option<bool> {
        self.is_player_site(site)
            .then(|| self.actor_voice_available(site))
    }

    fn voice_manager(&mut self, site: Site) -> Option<bool> {
        self.voice_context(site)
    }

    fn voice_clock(&mut self, site: Site, now_ms: u64) -> Option<f64> {
        self.voice_context(site)
            .filter(|&ok| ok)
            .map(|_| now_ms as f64 / 1000.0)
    }

    fn voice_stimulus(
        &mut self,
        site: Site,
        guid: u64,
    ) -> Option<Option<crate::script_voice::Stimulus>> {
        if !self.actor_voice_available(site) {
            return None;
        }
        let playable = self
            .spatial_frame
            .as_deref()
            .is_some_and(|frame| frame.actor_voice_has_stimulus(site.entity, guid));
        Some(playable.then_some(crate::script_voice::Stimulus {
            guid,
            playable: true,
            mode: false,
        }))
    }

    fn voice_allow(&mut self, site: Site, stimulus: crate::script_voice::Stimulus) -> Option<bool> {
        self.actor_voice_available(site)
            .then_some(stimulus.playable)
    }

    fn voice_submit(
        &mut self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
        targets: &[u32],
        _actor: Option<&Value>,
    ) -> Result<Option<u32>, &'static str> {
        self.world_voice_submit(site, stimulus, targets, _actor)
    }

    fn voice_duration(&mut self, site: Site, handle: u32, guid: u64, _mode: bool) -> Option<f64> {
        if !self.actor_voice_available(site) || handle == 0 {
            return None;
        }
        Some(
            self.spatial_frame
                .as_deref()
                .and_then(|frame| frame.voice_line_duration(guid))
                .unwrap_or(1.0),
        )
    }

    fn voice_part(&mut self, site: Site, _number: u16) -> Option<f64> {
        self.actor_voice_available(site).then_some(0.0)
    }

    fn team_members(&self, team: u8) -> Option<u32> {
        self.team_member_counts?.count(team)
    }

    fn route_game_message(
        &mut self,
        site: Site,
        message: u64,
        parameters: &crate::script_wire::Variables,
    ) -> bool {
        self.world_route_game_message(site, message, parameters)
    }

    fn engine_setting(&self, _site: Site, key: u32) -> crate::script_expr::EngineSetting {
        crate::body_ruleset::engine_setting(&self.graphs, self.mode, key)
    }

    fn edit_velocity(&mut self, site: Site, frame: u32, value: Value, cap: bool) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        let change = match (value, cap) {
            (Value::Vector(desired), false) => VelocityChange::Delta(std::array::from_fn(|axis| {
                f64::from(desired[axis] as f32 - self.movement.velocity[axis] as f32)
            })),
            (Value::Float(cap), true) => VelocityChange::HorizontalCap(cap),
            _ => return false,
        };
        self.queue_velocity_change(site, frame, change)
    }

    fn apply_velocity_ops(
        &mut self,
        site: Site,
        frame: u32,
        ops: &[crate::script_init::VelocityOp],
    ) -> bool {
        self.world_apply_velocity_ops(site, frame, ops)
    }

    fn queue_blink(&mut self, site: Site, frame: u32, distance: f64) -> bool {
        self.world_queue_blink(site, frame, distance)
    }

    fn cap_horizontal_velocity(&mut self, site: Site, frame: u32, cap: f64) -> bool {
        self.is_player_site(site)
            && self.queue_velocity_change(site, frame, VelocityChange::HorizontalCap(cap))
    }

    fn queue_scripted_motion(
        &mut self,
        site: Site,
        frame: u32,
        motion: ScriptedMotion,
    ) -> Option<bool> {
        self.world_queue_scripted_motion(site, frame, motion)
    }

    fn apply_velocity_impulse(
        &mut self,
        site: Site,
        frame: u32,
        vertical: f64,
        delta: [f64; 3],
    ) -> bool {
        self.is_player_site(site)
            && self.queue_velocity_change(
                site,
                frame,
                VelocityChange::VerticalImpulse { vertical, delta },
            )
    }

    fn entity_alive(&self, site: Site, entity: u32) -> bool {
        if !self.is_player_site(site) || self.vitals.death().is_some() {
            return false;
        }
        if self.pet_positions.contains_key(&entity) {
            return true;
        }
        if self.deadeye_scene.collision.is_some() || !self.deadeye_scene.targets.is_empty() {
            return self
                .deadeye_scene
                .targets
                .iter()
                .any(|target| target.entity == entity);
        }
        self.spatial_frame
            .as_deref()
            .is_some_and(|frame| frame.actor_alive(entity))
    }

    fn cone_targets(
        &self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        angle: f64,
        visible: bool,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        self.cone_targets_with_cylinder(site, origin, offset, radius, angle, 0.0, visible, filter)
    }

    fn cone_targets_with_cylinder(
        &self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        angle: f64,
        cylinder_radius: f64,
        visible: bool,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        self.cone_targets_directed(
            site,
            origin,
            offset,
            radius,
            angle,
            cylinder_radius,
            None,
            None,
            visible,
            filter,
        )
        .map(|samples| samples.into_iter().map(|sample| sample.entity).collect())
    }

    fn cone_targets_directed(
        &self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        angle: f64,
        cylinder_radius: f64,
        yaw_deg: Option<f64>,
        pitch_deg: Option<f64>,
        visible: bool,
        filter: &Json,
    ) -> Option<Vec<crate::script_init::TrackedTarget>> {
        self.world_cone_targets_directed(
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
        )
    }

    fn player_stats_available(&self, site: Site) -> Option<bool> {
        self.is_player_site(site).then_some(true)
    }

    fn player_stats_service_available(&self, site: Site) -> Option<bool> {
        self.is_player_site(site).then_some(true)
    }

    fn player_stats_sink_ready(&self, site: Site) -> bool {
        self.is_player_site(site)
    }

    fn record_player_stat(&mut self, site: Site, target: u32, stat: u64, amount: f64) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        if let Some(frame) = self.spatial_frame.as_deref() {
            let _ = self
                .script_requests
                .queue_record_stat(frame, target, stat, amount);
        }
        true
    }

    fn spatial_binding_owner_available(&self, site: Site) -> Option<bool> {
        // The headless body has no local auxiliary view owner.
        self.is_player_site(site).then_some(false)
    }

    fn voice_category_service_available(&self, site: Site) -> Option<bool> {
        self.is_player_site(site).then_some(false)
    }

    fn outline_context_available(&self, site: Site) -> Option<bool> {
        // The headless body has no local outline presentation context.
        self.is_player_site(site).then_some(false)
    }

    fn set_cinematic_aim_lock(&mut self, site: Site, active: bool) -> bool {
        self.world_set_cinematic_aim_lock(site, active)
    }

    fn set_captured_aim_lock(&mut self, site: Site, degrees: Option<[f64; 2]>) -> bool {
        self.world_set_captured_aim_lock(site, degrees)
    }

    fn set_pitch_lock(&mut self, site: Site, degrees: Option<f64>) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        if let Some(degrees) = degrees {
            let Some([_, pitch]) = crate::linked_aim::unparented_lock([0.0, degrees]) else {
                return false;
            };
            self.pitch_lock.insert(site, pitch);
        } else {
            self.pitch_lock.shift_remove(&site);
        }
        true
    }

    fn set_surface_target_mode(
        &mut self,
        site: Site,
        mode: Option<crate::script_init::SurfaceTargetMode>,
    ) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        if let Some(mode) = mode {
            self.surface_target_mode.insert(site, mode);
        } else {
            self.surface_target_mode.shift_remove(&site);
        }
        true
    }

    fn set_facing_claim(
        &mut self,
        site: Site,
        record: crate::script_init::AiFacing,
        active: bool,
    ) -> Option<bool> {
        self.world_set_facing_claim(site, record, active)
    }

    fn ruleset(&mut self, id: u32) -> Option<Value> {
        crate::body_ruleset::get(
            &self.graphs,
            self.mode,
            self.hero,
            crate::body_ruleset::ActorKind::Player,
            id,
        )
    }

    fn entity_variable(&mut self, entity: u32, id: u32) -> Option<Value> {
        self.world_entity_variable(entity, id)
    }

    fn body_has_hardpoint(&self, site: Site, entity: u32, hardpoint: u64) -> Option<bool> {
        if entity != self.entity || !self.is_player_site(site) {
            return None;
        }
        self.model_hardpoints
            .as_ref()
            .map(|hardpoints| hardpoints.contains(&hardpoint))
    }

    fn body_bone_point(&mut self, entity: u32, bone: u64, local: Vec3) -> Option<Vec3> {
        self.world_body_bone_point(entity, bone, local)
    }

    fn body_hardpoint_position(&self, entity: u32, hardpoint: u64) -> Option<[f64; 3]> {
        if entity != self.entity || self.vitals.death().is_some() {
            return None;
        }
        // Older prepared packs only inventory attachment IDs. Use their live eye
        // sample until a measured model table is installed for the selected skin.
        let Some(model) = self
            .model_hardpoints
            .as_ref()
            .filter(|model| model.has_reference_positions())
        else {
            return self.body_eye_position(entity);
        };
        let [x, y, z] = model.reference_position(hardpoint)?;
        let [sin, _, cos] = direction_for_angles(self.movement.yaw, 0);
        let [px, py, pz] = self.position;
        Some([px + x * cos + z * sin, py + y, pz - x * sin + z * cos])
    }

    fn body_angle(
        &self,
        entity: u32,
        axis: crate::script_expr::BodyAngle,
    ) -> crate::script_expr::AngleQuery {
        use crate::script_expr::{AngleQuery, BodyAngle};
        if entity == 0 {
            return AngleQuery::Unbound;
        }
        if entity != self.entity {
            return AngleQuery::Unavailable;
        }
        AngleQuery::from_packed(match axis {
            BodyAngle::Yaw => self.movement.yaw,
            BodyAngle::Pitch => self.movement.pitch,
        })
    }

    fn entity_velocity(&self, entity: u32) -> crate::script_expr::VelocityQuery {
        self.world_entity_velocity(entity)
    }

    fn entity_exists(&self, entity: u32) -> Option<bool> {
        if entity == GAME_MODE_ENTITY {
            return match self.graphs.mode_variables(self.mode) {
                Some(_) => Some(true),
                None if is_junkenstein_mode(self.mode) => Some(false),
                None => None,
            };
        }
        if valid_entity(entity)
            && (entity == self.entity
                || entity == self.controller
                || self.pet_positions.contains_key(&entity)
                || self.spatial_frame.as_deref().is_some_and(|frame| {
                    frame
                        .candidates()
                        .iter()
                        .any(|candidate| candidate.entity == entity)
                }))
        {
            return Some(true);
        }
        if self.spatial_frame.is_some() {
            return Some(false);
        }
        None
    }

    fn entity_team(&self, site: Site, entity: u32) -> Option<i8> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity == self.entity {
            let team = crate::match_scene::team_from_spawn_filter(self.body_filter)?;
            return i8::try_from(team).ok();
        }
        self.spatial_frame
            .as_deref()?
            .candidates()
            .iter()
            .find(|candidate| candidate.entity == entity)
            .and_then(|candidate| candidate.team)
            .and_then(|team| i8::try_from(team).ok())
    }

    fn queue_health_change(&mut self, site: Site, target: u32, delta: f64) -> bool {
        self.world_queue_health_change(site, target, delta)
    }

    fn queue_modify_health(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
    ) -> bool {
        self.queue_modify_health_with_meta(
            site,
            target,
            delta,
            impulse,
            None,
            crate::script_init::HitTags::EMPTY,
        )
    }

    fn queue_modify_health_with_meta(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: crate::script_init::HitTags,
    ) -> bool {
        self.queue_modify_health_with_instigator(site, None, target, delta, impulse, loadout, tags)
    }

    fn queue_modify_health_with_instigator(
        &mut self,
        site: Site,
        instigator: Option<u32>,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: crate::script_init::HitTags,
    ) -> bool {
        self.world_queue_modify_health_with_instigator(
            site, instigator, target, delta, impulse, loadout, tags,
        )
    }

    fn queue_health_changes(&mut self, site: Site, changes: &[(u32, f64)]) -> bool {
        self.world_queue_health_changes(site, changes)
    }

    fn ground_wave_targets(
        &self,
        site: Site,
        wave: &crate::script_init::GroundWave,
        reach: f64,
    ) -> Option<Vec<u32>> {
        if !self.is_player_site(site) || self.vitals.death().is_some() {
            return None;
        }
        self.spatial_frame
            .as_deref()?
            .ground_wave_targets(site.entity, wave, reach)
    }

    fn contact_volume_targets(
        &self,
        site: Site,
        volume: crate::script_init::ContactVolume,
    ) -> Option<Vec<crate::script_init::ContactTarget>> {
        self.world_contact_volume_targets(site, volume)
    }

    fn queue_contact_damage(
        &mut self,
        site: Site,
        source_frame: u32,
        damage: f64,
        changes: &[(u32, Option<Vec3>)],
    ) -> bool {
        self.is_player_site(site)
            && self.spatial_frame.as_deref().is_some_and(|frame| {
                self.script_requests
                    .queue_contact_damage(frame, source_frame, damage, changes)
            })
    }

    fn room_body_generation(&self, wire: u32) -> Option<u64> {
        self.spatial_frame.as_deref()?.body_generation(wire)
    }

    fn queue_room_message(&mut self, site: Site, target: u32, message: RoomMessage) -> bool {
        self.world_queue_room_message(site, target, message)
    }

    fn write_foreign_entity_variable(
        &mut self,
        site: Site,
        target: u32,
        variable: u32,
        value: Value,
    ) -> bool {
        self.world_write_foreign_entity_variable(site, target, variable, value)
    }

    fn queue_room_cue(
        &mut self,
        site: Site,
        targets: &[u32],
        cue: crate::script_init::RoomCue,
    ) -> bool {
        self.world_queue_room_cue(site, targets, cue)
    }

    fn queue_equipped_voice(
        &mut self,
        site: Site,
        slot: usize,
        choose: &mut dyn FnMut(usize) -> usize,
    ) -> bool {
        let Some(&effect) = self.wheel_cosmetics.voice_effects.get(slot) else {
            return false;
        };
        let Some((cue, listeners)) = self.spatial_frame.as_deref().and_then(|frame| {
            frame.actor_voice_request(
                site.entity,
                crate::game_combat::ActorVoiceQuery::EquippedEffect(effect),
                choose,
            )
        }) else {
            return false;
        };
        self.queue_room_cue(site, &listeners, cue)
    }

    fn actor_voice_available(&self, site: Site) -> bool {
        self.is_player_site(site)
            && self
                .spatial_frame
                .as_deref()
                .is_some_and(|frame| frame.actor_voice_available(site.entity))
    }

    fn animation_duration(
        &mut self,
        site: Site,
        blend_tree: u64,
        alias: u64,
        category: u64,
    ) -> Option<f64> {
        self.is_player_site(site).then_some(())?;
        self.anim_timing
            .as_deref()?
            .duration(self.body_definition, blend_tree, alias, category)
    }

    fn queue_actor_voice(
        &mut self,
        site: Site,
        criterion: u64,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        self.queue_actor_voice_with_audience(site, criterion, site.entity, None, None, choose);
    }

    fn queue_actor_voice_with_audience(
        &mut self,
        site: Site,
        criterion: u64,
        speaker: u32,
        subject: Option<u32>,
        audience: Option<&[u32]>,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        self.world_queue_actor_voice_with_audience(
            site, criterion, speaker, subject, audience, choose,
        )
    }

    fn spatial_candidates(&self) -> Option<&[crate::script_expr::SpatialCandidate]> {
        Some(self.spatial_frame.as_deref()?.candidates())
    }

    fn view_targets(
        &self,
        site: Site,
        query: &crate::script_init::ViewTargetQuery<'_>,
    ) -> Option<Vec<u32>> {
        if !self.is_player_site(site) || query.source != site.entity {
            return None;
        }
        let frame = self.spatial_frame.as_deref()?;
        if query.sight.is_none() && query.eye_heading.is_none() {
            if let Some(empty) = frame.empty_view_targets(query) {
                return Some(empty);
            }
            let fallback = crate::script_init::ViewSightProfile {
                static_mask: frame.terrain_category(),
                block_actor_flags: 0,
                samples: vec![0.5],
            };
            return frame.view_targets(&crate::script_init::ViewTargetQuery {
                sight: Some(&fallback),
                ..*query
            });
        }
        frame.view_targets(query)
    }

    fn room_entities(&self) -> Option<&BTreeMap<u32, RoomEntityFacts>> {
        self.spatial_frame.as_deref()?.entity_facts()
    }

    fn room_actor_identity(&self, entity: u32) -> Option<u64> {
        self.spatial_frame.as_deref()?.actor_identity(entity)
    }

    fn body_active(&self, site: Site) -> Option<bool> {
        self.is_player_site(site).then_some(())?;
        self.room_activity
            .map(|activity| activity.allows_body_activity() && self.vitals.death().is_none())
    }

    fn spatial_line_clear(&self, origin: [f64; 3], target: [f64; 3]) -> Option<bool> {
        self.spatial_frame.as_deref()?.line_clear(origin, target)
    }

    fn ability_ground_ray(
        &self,
        site: Site,
        frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        length: f64,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        self.spatial_frame
            .as_deref()?
            .profile_ray_cast(site, frame, origin, direction, length, 0x1fdf)
    }

    fn spatial_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        self.spatial_frame
            .as_deref()?
            .ray_cast(site, vm_frame, origin, direction, max_distance)
    }

    fn profiled_static_ray(
        &self,
        site: Site,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        category: u16,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        if !self.is_player_site(site) || self.vitals.death().is_some() {
            return None;
        }
        self.spatial_frame.as_deref()?.profiled_static_ray(
            origin,
            direction,
            max_distance,
            category,
        )
    }

    fn owner_collision_category(&self, site: Site) -> Option<u16> {
        self.is_player_site(site).then_some(self.collision_category)
    }

    /// The standing-capsule dimensions, step band and walkable slope of the
    /// owner's own mover (the reference promotion reads exactly
    /// `mover.data.capsule(False)`, `step_down` and `slope_cos`), and only
    /// while the body lives: a dead body pulls nothing.
    fn hook_pull_geometry(&self, site: Site) -> Option<HookPullGeometry> {
        (self.is_player_site(site) && self.vitals.death().is_none()).then(|| {
            let radius = self.mover_settings.stand_radius.max(0.02);
            HookPullGeometry {
                radius,
                segment: (self.mover_settings.stand_height
                    - self.mover_settings.stand_pogo
                    - 2.0 * radius)
                    .max(0.1 * radius),
                step_down: self.mover_settings.step_down,
                slope_cos: self.mover_settings.max_slope.to_radians().cos(),
            }
        })
    }

    fn spatial_actor_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        targets: &[u32],
    ) -> Option<Option<crate::script_expr::SpatialActorRayHit>> {
        self.spatial_frame.as_deref()?.actor_ray_cast(
            site,
            vm_frame,
            origin,
            direction,
            max_distance,
            targets,
        )
    }

    fn known_position(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity || self.spawned_possessables.contains_key(&entity) {
            Some(self.position)
        } else {
            self.pet_positions.get(&entity).map(|(pos, _)| *pos)
        }
    }

    fn position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.known_position(entity).or_else(|| {
            self.sighting_source
                .filter(|source| source.entity == entity)
                .map(|source| source.position)
                .or_else(|| {
                    self.deadeye_scene
                        .view_subjects
                        .get(&entity)
                        .map(|subject| subject.position)
                })
                .or_else(|| {
                    self.spatial_frame
                        .as_deref()
                        .and_then(|frame| frame.actor_pose(entity).map(|(pos, _)| pos))
                })
        })
    }

    fn emit_contact_effect(
        &mut self,
        site: Site,
        source: u32,
        _resource: u64,
        targets: &[u32],
    ) -> bool {
        self.is_player_site(site)
            && source == self.entity
            && targets
                .iter()
                .all(|&target| self.authored_position(target).is_some())
    }

    fn authored_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        if let Some(position) = self.known_position(entity) {
            return Some(position);
        }
        match self.spatial_frame.as_deref() {
            Some(frame) => frame
                .actor_pose(entity)
                .map(|(position, _)| position)
                .or_else(|| frame.dead_position(entity))
                .or_else(|| self.pet_positions.get(&entity).map(|&(pos, _)| pos))
                .or_else(|| (frame.is_retired(entity) || entity != 0).then_some(self.position)),
            None => self.position(entity),
        }
    }

    fn authored_forward(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity || self.spawned_possessables.contains_key(&entity) {
            return Some(direction_for_angles(self.movement.yaw, self.movement.pitch));
        }
        match self.spatial_frame.as_deref() {
            Some(frame) => frame
                .actor_pose(entity)
                .map(|(_, [yaw, pitch])| direction_for_angles(yaw, pitch)),
            None => self.forward(entity),
        }
    }

    fn body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity {
            if self.vitals.death().is_some() {
                return None;
            }
            return self.eye_position.or_else(|| {
                Some([
                    self.position[0],
                    self.position[1] + eye_height(self.hero, false),
                    self.position[2],
                ])
            });
        }
        self.spatial_frame.as_deref()?.actor_eye_position(entity)
    }

    fn forward(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity
            || self.spawned_possessables.contains_key(&entity)
            || self.pet_positions.contains_key(&entity)
        {
            let yaw = f64::from(self.movement.yaw) * std::f64::consts::TAU / 65_536.0;
            let (sin, cos) = yaw.sin_cos();
            Some([sin, 0.0, cos])
        } else {
            self.deadeye_scene
                .view_subjects
                .get(&entity)
                .map(|subject| subject.forward)
                .or_else(|| {
                    self.spatial_frame
                        .as_deref()
                        .and_then(|frame| frame.actor_pose(entity))
                        .map(|(_, [yaw, _])| {
                            let rad = f64::from(yaw) * std::f64::consts::TAU / 65_536.0;
                            let (sin, cos) = rad.sin_cos();
                            [sin, 0.0, cos]
                        })
                })
        }
    }

    fn pitch(&self, entity: u32) -> Option<f64> {
        // Only the body's own mover pose is live in this replica; the
        // authored operand reads it through GetViewPitch (the hook line and
        // wheel aim accessors), where the 104319 reference converts the raw
        // pose pitch to degrees.
        (entity == self.entity).then(|| f64::from(self.movement.pitch) * 360.0 / 65_536.0)
    }

    fn send_message(
        &mut self,
        site: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        self.world_send_message(site, target, message, parameters)
    }

    fn movement_sample(&self, site: Site) -> Option<MovementSample> {
        if !self.is_player_site(site) {
            return None;
        }
        let pose = &self.movement;
        Some(MovementSample {
            flags: sample_movement_flags(pose)?,
            air_ticks: pose.air_ticks,
            pose_frame: pose.frame,
        })
    }

    fn entity_hero(&self, _site: Site, entity: u32) -> Option<u64> {
        if entity == self.entity {
            return (self.hero != 0).then_some(self.hero);
        }
        self.spatial_frame.as_deref()?.actor_hero(entity)
    }

    fn body_scale(&mut self, site: Site, target: u32, override_value: &Value) -> Option<f64> {
        self.world_body_scale(site, target, override_value)
    }

    fn body_health(&self, site: Site, kind: Option<PoolKind>, maximum: bool) -> Option<f64> {
        if !self.is_player_site(site) || (kind.is_some() && !self.pool_types_known) {
            return None;
        }
        let amount = match kind {
            None if maximum => self.vitals.maximum(),
            None => self.vitals.total(),
            Some(_) => self.vitals.amount(kind, maximum),
        };
        (amount.is_finite() && amount >= 0.0).then_some(amount)
    }

    fn total_health(&self, site: Site, entity: u32) -> crate::script_expr::HealthQuery {
        self.world_total_health(site, entity)
    }

    fn entity_health(
        &self,
        site: Site,
        entity: u32,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        self.world_entity_health(site, entity, kind, maximum)
    }

    fn add_health_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        if !self.is_player_site(site) || !self.pool_types_known {
            return None;
        }
        self.vitals.add_pool(kind, maximum, current)
    }

    fn add_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
        stacked: bool,
    ) -> Option<u32> {
        if !self.is_player_site(site) {
            return None;
        }
        self.vitals
            .add_temporary_shield(identifier, amount, stacked)
    }

    fn temporary_shield_current(&self, site: Site, identifier: u64) -> Option<f64> {
        (self.is_player_site(site)).then(|| self.vitals.temporary_shield_current(identifier))
    }

    fn drain_temporary_shield(&mut self, site: Site, identifier: u64, amount: f64) -> Option<f64> {
        (self.is_player_site(site)).then(|| self.vitals.drain_temporary_shield(identifier, amount))
    }

    fn recharge_shields(&mut self, site: Site, amount: f64) -> bool {
        if !self.is_player_site(site) || !amount.is_finite() || amount < 0.0 {
            return false;
        }
        if amount > 0.0 {
            self.vitals.recharge_shields(amount);
        }
        true
    }

    fn shockwave_targets(&mut self, site: Site, reach: f64) -> Option<Vec<u32>> {
        self.world_shockwave_targets(site, reach)
    }

    fn health_pool_current(&self, site: Site, pool: u32) -> Option<f64> {
        if !self.is_player_site(site) {
            return None;
        }
        self.vitals.pool_current(pool)
    }

    fn remove_health_pool(&mut self, site: Site, pool: u32) -> Option<f64> {
        if !self.is_player_site(site) {
            return None;
        }
        self.vitals.remove_pool(pool)
    }

    fn has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        self.world_has_target_tag(site, entity, tag)
    }

    fn entity_definition(&self, site: Site, entity: u32) -> Option<u64> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity == self.entity {
            return Some(self.body_definition);
        }
        if let Some(&def) = self.spawned_possessables.get(&entity) {
            return Some(def);
        }
        self.spatial_frame
            .as_deref()
            .is_some_and(|frame| frame.actor_pose(entity).is_some())
            .then_some(0)
    }

    fn targets_with_tag(&self, site: Site, tag: u64, excluded: u64) -> Option<Vec<u32>> {
        self.world_targets_with_tag(site, tag, excluded)
    }

    fn participant_targets(&self, site: Site, filter: &Json) -> Option<Vec<u32>> {
        self.world_participant_targets(site, filter)
    }

    fn select_landing(&mut self, site: Site) -> crate::script_init::LandingSelection {
        self.world_select_landing(site)
    }

    fn tracked_targets(
        &mut self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        self.world_tracked_targets(site, origin, offset, radius, filter)
    }

    fn swept_tracked_targets(
        &mut self,
        site: Site,
        origin: u32,
        start_offset: [f64; 3],
        end_offset: Option<[f64; 3]>,
        local_space: bool,
        radius: f64,
        visible: bool,
        filter: &Json,
    ) -> Option<Vec<crate::script_init::TrackedTarget>> {
        self.world_swept_tracked_targets(
            site,
            origin,
            start_offset,
            end_offset,
            local_space,
            radius,
            visible,
            filter,
        )
    }

    fn generic_beam_contact(
        &self,
        site: Site,
        origin: Option<[f64; 3]>,
        direction: Option<[f64; 3]>,
        length: Option<f64>,
        radius: f64,
        filter: &Json,
    ) -> Option<crate::script_init::GenericBeamContact> {
        self.world_generic_beam_contact(site, origin, direction, length, radius, filter)
    }

    fn summoner_beam_contact(&self, site: Site) -> Option<crate::script_init::BeamContact> {
        self.world_summoner_beam_contact(site)
    }

    fn spawn_pet(&mut self, site: Site, spawn: crate::script_init::PetSpawn) -> Option<u32> {
        self.world_spawn_pet(site, spawn)
    }

    fn despawn_pet(&mut self, site: Site, entity: u32) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        self.pet_positions.remove(&entity);
        self.spawned_possessables.remove(&entity);
        if let Some(frame) = self.spatial_frame.as_deref() {
            let _ = self
                .script_requests
                .queue_despawn_pet(frame, self.entity, entity);
        }
        true
    }

    fn assign_team(&mut self, site: Site, entity: u32, _team: i8) -> bool {
        self.is_player_site(site) && valid_entity(entity)
    }

    fn request_possess_entity(&mut self, site: Site, target: u32) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        if let Some(&definition) = self.spawned_possessables.get(&target) {
            if definition != self.body_definition
                && (self.graphs.bodies().contains_key(&definition)
                    || self.graphs.entity_body(definition).is_some())
            {
                self.pending_body_swap = Some(definition);
                return true;
            }
        }
        false
    }

    fn observe_local_game_message(&mut self, site: Site, message: u64) {
        if !self.is_player_site(site) || !self.unpossess_messages.contains(&message) {
            return;
        }
        if let Some(primary) = self.primary_hero_body() {
            if primary != self.body_definition {
                self.pending_body_swap = Some(primary);
            }
        }
    }

    fn request_corpse_retirement(&mut self, site: Site, entity: u32, _phase_exit: bool) -> bool {
        self.world_request_corpse_retirement(site, entity, _phase_exit)
    }

    fn duplicate_target_entity(&mut self, site: Site, target: u32) -> bool {
        if !self.is_player_site(site) || !valid_entity(target) || target == self.entity {
            return false;
        }
        let Some(frame) = self.spatial_frame.as_deref() else {
            return false;
        };
        self.script_requests
            .queue_start_duplicate(frame, self.entity, target, self.body_definition)
    }

    fn set_combat_mod(
        &mut self,
        site: Site,
        entry: Option<crate::script_init::CombatModEntry>,
    ) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        match entry {
            Some(entry) => {
                self.combat_mods.insert(site, entry);
            }
            None => {
                self.combat_mods.remove(&site);
            }
        }
        true
    }

    fn set_deflect_state(
        &mut self,
        site: Site,
        state: Option<crate::script_init::DeflectState>,
    ) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        match state {
            Some(state) => {
                self.deflect.insert(site, state);
            }
            None => {
                self.deflect.remove(&site);
            }
        }
        true
    }

    fn set_target_aura(
        &mut self,
        site: Site,
        targets: &[u32],
        effect: u64,
        param: Option<f64>,
        elapsed_ms: u64,
    ) -> bool {
        self.world_set_target_aura(site, targets, effect, param, elapsed_ms)
    }

    fn record_recall_sample(&mut self, site: Site, window_secs: f64) -> bool {
        if !self.is_player_site(site) || self.vitals.death().is_some() {
            return false;
        }
        let frame = self.movement.frame.unwrap_or(0);
        let window_frames = ((window_secs * 62.5).ceil() as u32).clamp(30, 625);
        if let Some(last) = self.recall_history.back_mut() {
            if last.0 == frame {
                last.1 = self.position;
                last.2 = self.vitals.total();
                return true;
            }
        }
        self.recall_history
            .push_back((frame, self.position, self.vitals.total()));
        while let Some(&(oldest_frame, _, _)) = self.recall_history.front() {
            if frame.saturating_sub(oldest_frame) > window_frames && self.recall_history.len() > 1 {
                self.recall_history.pop_front();
            } else {
                break;
            }
        }
        true
    }

    fn execute_recall(&mut self, site: Site, frame: u32) -> Option<[f64; 3]> {
        if !self.is_player_site(site) || self.vitals.death().is_some() {
            return None;
        }
        let (_, target_pos, target_hp) = self.recall_history.front().copied().unwrap_or((
            frame,
            self.position,
            self.vitals.total(),
        ));
        self.recall_history.clear();
        if let Some(reloc) = crate::script_init::Relocation::new(target_pos) {
            self.scripted_motion = Some((frame, ScriptedMotion::Teleport(reloc)));
        }
        let current_hp = self.vitals.total();
        if target_hp > current_hp {
            self.vitals.heal(target_hp - current_hp);
        }
        Some(target_pos)
    }

    fn set_ball_roll_state(&mut self, site: Site, active: bool, max_speed: f64) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        self.ball_roll_speed = active.then(|| {
            if max_speed.is_finite() && max_speed > 0.0 {
                max_speed
            } else {
                10.0
            }
        });
        true
    }

    fn play_script(
        &mut self,
        site: Site,
        target: u32,
        request: crate::script_init::PlayScript,
    ) -> bool {
        self.world_play_script(site, target, request)
    }

    fn admits_generic_player_runtime(&self, site: Site) -> bool {
        self.is_player_site(site)
    }

    fn entity_knockback_scale(&self, _site: Site, entity: u32) -> f64 {
        if entity == self.entity && crate::game_heroes::hero_slug(self.hero) == Some("reinhardt") {
            0.7
        } else {
            1.0
        }
    }

    fn accepts_client_self_message(&self, site: Site, topic: u64) -> bool {
        self.is_player_site(site) && !self.graphs.has_server_message_receiver(topic)
    }

    fn witch_staff_targets(&self, site: Site, radius: f64) -> Option<Vec<u32>> {
        self.world_witch_staff_targets(site, radius)
    }

    fn set_witch_staff_effect(&mut self, site: Site, _effect: Option<(u32, f64)>) -> bool {
        self.is_player_site(site)
    }

    fn set_target_tag_effect(&mut self, site: Site, effect: TargetTagEffect, active: bool) -> bool {
        if !self.is_player_site(site) || effect.entity != self.entity {
            return false;
        }
        self.target_tag_effects.apply(effect, active)
    }

    fn entity_filter_flags(&self, site: Site, entity: u32) -> Option<u64> {
        self.world_entity_filter_flags(site, entity)
    }

    fn scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        self.world_scene_filter_policy(site, filter)
    }

    fn settled_scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
        _target: &HealthTargetFacts,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        use crate::script_expr::{FilterPredicate, FilterRelation, SceneFilterPolicy};
        (self.is_player_site(site)
            && filter["m_66747E7D"] == 2
            && filter
                .get("m_89831602")
                .is_none_or(|v| v.is_null() || v == 0)
            && filter.get("m_condition").is_none_or(Json::is_null))
        .then_some(SceneFilterPolicy {
            relation: FilterRelation::Hostile,
            predicate: FilterPredicate::None,
        })
    }

    fn entities_hostile(
        &self,
        site: Site,
        source: u32,
        target: u32,
        _option: bool,
    ) -> Option<bool> {
        self.world_entities_hostile(site, source, target, _option)
    }

    fn settled_entities_hostile(
        &self,
        site: Site,
        source: u32,
        target: &HealthTargetFacts,
        option: bool,
    ) -> Option<bool> {
        if !self.is_player_site(site) || source != self.entity || option {
            return None;
        }
        let left = self.own_filter_flags();
        let right = target.filter_flags?;
        crate::pve_encounter::host::ordinary_hostility(left, right)
    }

    fn body_on_fire(&mut self, site: Site, entity: u32) -> Option<OnFire> {
        self.related_entity(site, EntityRelation::CurrentPossessor, entity)
            .map(|_| OnFire::Active(self.controller_on_fire))
    }

    fn related_entity(&mut self, site: Site, relation: EntityRelation, entity: u32) -> Option<u32> {
        self.world_related_entity(site, relation, entity)
    }

    fn native(&mut self, site: Site, config: &Json) -> Option<Value> {
        self.world_native(site, config)
    }
}
