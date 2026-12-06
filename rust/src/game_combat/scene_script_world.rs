//! Unified `World` host adapter (`SceneScriptWorld`) collapsing `GateWorld`,
//! `EncounterWorld`, `StockBotWorld`, and `DeployableWorld` onto one `impl World`
//! backed by `orpheus_sim::entity_script_host::EntityScriptHost`.

use serde_json::Value as Json;

use super::{
    RoomSpatialFrame,
    deployables::DeployableWorld,
    encounter::{EncounterWorld, GateWorld},
    stock_bot::StockBotWorld,
};
use crate::{
    entity_script_host::EntityScriptHost,
    script_expr::{
        AngleQuery, BodyAngle, EngineSetting, EntityRelation, SceneFilterPolicy, SpatialCandidate,
        SpatialRayHit, VelocityQuery,
    },
    script_graph::{GraphStore, Node},
    script_init::{
        AiControlOverride, AiWeaponOverride, CombatModEntry, EntityCreation, GenericBeamContact,
        HitTags, MovementSample, PlayScript, RoomCue, RoomMessage, Site, TargetTagEffect,
        TrackedTarget, ViewTargetQuery, World,
    },
    script_wire::{Value, Variables},
    vitals::PoolKind,
};

/// Unified StateScript `World` host for all non-player / non-encounter-enemy
/// room entities: Castle Gate (`Gate`), PvE Encounter (`Encounter`), Stock
/// Training/AI Bots (`StockBot`), and Pets/Deployables (`Deployable`).
pub(crate) enum SceneScriptWorld<'a> {
    Gate(GateWorld<'a>),
    Encounter(EncounterWorld<'a>),
    StockBot(&'a mut StockBotWorld),
    Deployable(&'a mut DeployableWorld),
}

impl<'a> SceneScriptWorld<'a> {
    pub(crate) fn gate(host: GateWorld<'a>) -> Self {
        Self::Gate(host)
    }

    pub(crate) fn encounter(host: EncounterWorld<'a>) -> Self {
        Self::Encounter(host)
    }

    pub(crate) fn stock_bot(host: &'a mut StockBotWorld) -> Self {
        Self::StockBot(host)
    }

    pub(crate) fn deployable(host: &'a mut DeployableWorld) -> Self {
        Self::Deployable(host)
    }

    fn graphs_and_mode(&self) -> (&GraphStore, u64) {
        match self {
            Self::Gate(h) => (h.graphs, h.mode),
            Self::Encounter(h) => (h.graphs, h.mode),
            Self::StockBot(h) => (h.graphs_ref(), h.mode_guid()),
            Self::Deployable(h) => (h.graphs_ref(), h.mode_guid()),
        }
    }

    fn spatial_frame(&self) -> Option<&RoomSpatialFrame> {
        match self {
            Self::Gate(_) | Self::Encounter(_) => None,
            Self::StockBot(h) => h.spatial_frame_ref(),
            Self::Deployable(h) => h.spatial_frame_ref(),
        }
    }
}

impl World for SceneScriptWorld<'_> {
    fn engine_setting(&self, _site: Site, key: u32) -> EngineSetting {
        let (graphs, mode) = self.graphs_and_mode();
        crate::body_ruleset::engine_setting(graphs, mode, key)
    }

    fn admits_generic_player_runtime(&self, site: Site) -> bool {
        match self {
            Self::StockBot(h) => h.admits_generic_player_runtime(site),
            Self::Deployable(h) => h.admits_generic_player_runtime(site),
            Self::Gate(_) | Self::Encounter(_) => false,
        }
    }

    fn accepts_client_self_message(&self, site: Site, topic: u64) -> bool {
        match self {
            Self::Deployable(h) => h.accepts_client_self_message(site, topic),
            Self::Gate(_) | Self::Encounter(_) | Self::StockBot(_) => false,
        }
    }

    fn set_combat_mod(&mut self, site: Site, entry: Option<CombatModEntry>) -> bool {
        match self {
            Self::StockBot(h) => h.set_combat_mod(site, entry),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
        }
    }

    fn animation_duration(
        &mut self,
        site: Site,
        blend_tree: u64,
        alias: u64,
        category: u64,
    ) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.animation_duration(site, blend_tree, alias, category),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn is_victory_voice(&self, node: &Node) -> bool {
        match self {
            Self::Encounter(h) => h.is_victory_voice(node),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => false,
        }
    }

    fn play_victory_voice(&mut self, site: Site, actor: &Value) -> Option<u64> {
        match self {
            Self::Encounter(h) => h.play_victory_voice(site, actor),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => None,
        }
    }

    fn queue_mode_action(&mut self, site: Site) -> bool {
        match self {
            Self::Encounter(h) => h.queue_mode_action(site),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => false,
        }
    }

    fn send_message(
        &mut self,
        site: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        match self {
            Self::Gate(h) => h.send_message(site, target, message, parameters),
            Self::Encounter(h) => h.send_message(site, target, message, parameters),
            Self::StockBot(_) | Self::Deployable(_) => false,
        }
    }

    fn route_game_message(&mut self, site: Site, message: u64, parameters: &Variables) -> bool {
        match self {
            Self::Encounter(h) => h.route_game_message(site, message, parameters),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => false,
        }
    }

    fn assign_team(&mut self, site: Site, entity: u32, team: i8) -> bool {
        match self {
            Self::Gate(h) => h.assign_team(site, entity, team),
            Self::Encounter(_) | Self::StockBot(_) | Self::Deployable(_) => false,
        }
    }

    fn gate_voice_cue(&self, node: &Node) -> Option<u64> {
        match self {
            Self::Gate(h) => h.gate_voice_cue(node),
            Self::Encounter(_) | Self::StockBot(_) | Self::Deployable(_) => None,
        }
    }

    fn play_gate_voice(&mut self, site: Site, stimulus: u64, attacker: Option<u32>) -> Option<u64> {
        match self {
            Self::Gate(h) => h.play_gate_voice(site, stimulus, attacker),
            Self::Encounter(_) | Self::StockBot(_) | Self::Deployable(_) => None,
        }
    }

    fn play_script(&mut self, site: Site, target: u32, request: PlayScript) -> bool {
        match self {
            Self::Encounter(h) => h.play_script(site, target, request),
            Self::StockBot(h) => h.play_script(site, target, request),
            Self::Deployable(h) => h.play_script(site, target, request),
            Self::Gate(_) => false,
        }
    }

    fn create_entity(
        &mut self,
        site: Site,
        request: &EntityCreation,
    ) -> Result<Option<u32>, String> {
        match self {
            Self::Encounter(h) => h.create_entity(site, request),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => Ok(None),
        }
    }

    fn creation_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::Encounter(h) => h.creation_position(entity),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => None,
        }
    }

    fn queue_health_change(&mut self, site: Site, target: u32, delta: f64) -> bool {
        match self {
            Self::StockBot(h) => h.queue_health_change(site, target, delta),
            Self::Deployable(h) => h.queue_health_change(site, target, delta),
            Self::Gate(_) | Self::Encounter(_) => false,
        }
    }

    fn queue_health_changes(&mut self, site: Site, changes: &[(u32, f64)]) -> bool {
        match self {
            Self::StockBot(h) => h.queue_health_changes(site, changes),
            Self::Deployable(h) => h.queue_health_changes(site, changes),
            Self::Gate(_) | Self::Encounter(_) => false,
        }
    }

    fn queue_modify_health(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
    ) -> bool {
        match self {
            Self::Deployable(h) => h.queue_modify_health(site, target, delta, impulse),
            Self::StockBot(h) => h.queue_modify_health_with_instigator(
                site,
                None,
                target,
                delta,
                impulse,
                None,
                HitTags::EMPTY,
            ),
            Self::Gate(_) | Self::Encounter(_) => false,
        }
    }

    fn queue_modify_health_with_meta(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: HitTags,
    ) -> bool {
        match self {
            Self::Deployable(h) => {
                h.queue_modify_health_with_meta(site, target, delta, impulse, loadout, tags)
            }
            Self::StockBot(h) => h.queue_modify_health_with_instigator(
                site, None, target, delta, impulse, loadout, tags,
            ),
            Self::Gate(_) | Self::Encounter(_) => false,
        }
    }

    fn queue_modify_health_with_instigator(
        &mut self,
        site: Site,
        instigator: Option<u32>,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: HitTags,
    ) -> bool {
        match self {
            Self::StockBot(h) => h.queue_modify_health_with_instigator(
                site, instigator, target, delta, impulse, loadout, tags,
            ),
            Self::Deployable(h) => {
                h.queue_modify_health_with_meta(site, target, delta, impulse, loadout, tags)
            }
            Self::Gate(_) | Self::Encounter(_) => false,
        }
    }

    fn spatial_candidates(&self) -> Option<&[SpatialCandidate]> {
        self.spatial_frame().map(RoomSpatialFrame::candidates)
    }

    fn spatial_line_clear(&self, origin: [f64; 3], target: [f64; 3]) -> Option<bool> {
        self.spatial_frame()?.line_clear(origin, target)
    }

    fn spatial_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
    ) -> Option<Option<SpatialRayHit>> {
        self.spatial_frame()?
            .ray_cast(site, vm_frame, origin, direction, max_distance)
    }

    fn scene_filter_policy(&self, site: Site, filter: &Json) -> Option<SceneFilterPolicy> {
        match self {
            Self::Deployable(h) => h.scene_filter_policy(site, filter),
            Self::Gate(_) | Self::Encounter(_) | Self::StockBot(_) => None,
        }
    }

    fn participant_targets(&self, site: Site, filter: &Json) -> Option<Vec<u32>> {
        match self {
            Self::Encounter(h) => h.participant_targets(site, filter),
            Self::StockBot(h) => h.participant_targets(site, filter),
            Self::Gate(_) | Self::Deployable(_) => None,
        }
    }

    fn tracked_targets(
        &mut self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        match self {
            Self::StockBot(h) => h.tracked_targets(site, origin, offset, radius, filter),
            Self::Deployable(h) => h.tracked_targets(site, origin, offset, radius, filter),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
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
        match self {
            Self::StockBot(h) => {
                h.cone_targets(site, origin, offset, radius, angle, visible, filter)
            }
            Self::Deployable(h) => {
                h.cone_targets(site, origin, offset, radius, angle, visible, filter)
            }
            Self::Gate(_) | Self::Encounter(_) => None,
        }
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
    ) -> Option<Vec<TrackedTarget>> {
        match self {
            Self::StockBot(h) => h.swept_tracked_targets(
                site,
                origin,
                start_offset,
                end_offset,
                local_space,
                radius,
                visible,
                filter,
            ),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn view_targets(&self, site: Site, query: &ViewTargetQuery<'_>) -> Option<Vec<u32>> {
        match self {
            Self::StockBot(h) => h.view_targets(site, query),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn generic_beam_contact(
        &self,
        site: Site,
        origin: Option<[f64; 3]>,
        direction: Option<[f64; 3]>,
        length: Option<f64>,
        radius: f64,
        filter: &Json,
    ) -> Option<GenericBeamContact> {
        match self {
            Self::Deployable(h) => {
                h.generic_beam_contact(site, origin, direction, length, radius, filter)
            }
            Self::Gate(_) | Self::Encounter(_) | Self::StockBot(_) => None,
        }
    }

    fn admits_velocity_ops(&self, site: Site) -> bool {
        match self {
            Self::StockBot(h) => h.admits_velocity_ops(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
        }
    }

    fn apply_velocity_ops(
        &mut self,
        site: Site,
        frame: u32,
        ops: &[crate::script_init::VelocityOp],
    ) -> bool {
        match self {
            Self::StockBot(h) => h.apply_velocity_ops(site, frame, ops),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
        }
    }

    fn queue_room_message(&mut self, site: Site, target: u32, message: RoomMessage) -> bool {
        match self {
            Self::StockBot(h) => h.queue_room_message(site, target, message),
            Self::Deployable(h) => h.queue_room_message(site, target, message),
            Self::Gate(_) | Self::Encounter(_) => false,
        }
    }

    fn queue_room_cue(&mut self, site: Site, targets: &[u32], cue: RoomCue) -> bool {
        match self {
            Self::StockBot(h) => h.queue_room_cue(site, targets, cue),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
        }
    }

    fn actor_voice_available(&self, site: Site) -> bool {
        match self {
            Self::StockBot(h) => h.actor_voice_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
        }
    }

    fn queue_actor_voice(
        &mut self,
        site: Site,
        criterion: u64,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        if let Self::StockBot(h) = self {
            h.queue_actor_voice(site, criterion, choose);
        }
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
        if let Self::StockBot(h) = self {
            h.queue_actor_voice_with_audience(site, criterion, speaker, subject, audience, choose);
        }
    }

    fn entity_variable(&mut self, entity: u32, id: u32) -> Option<Value> {
        match self {
            Self::Gate(h) => h.entity_variable(entity, id),
            Self::Encounter(h) => h.entity_variable(entity, id),
            Self::StockBot(h) => h.entity_variable(entity, id),
            Self::Deployable(h) => h.entity_variable(entity, id),
        }
    }

    fn entity_velocity(&self, entity: u32) -> VelocityQuery {
        match self {
            Self::StockBot(h) => h.entity_velocity(entity),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => VelocityQuery::Unbound,
        }
    }

    fn body_scale(&mut self, site: Site, target: u32, override_value: &Value) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.body_scale(site, target, override_value),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn known_position(&self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::StockBot(h) => h.known_position(entity),
            Self::Deployable(h) => h.known_position(entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }

    fn static_target(&self, tag: u64) -> Option<u32> {
        match self {
            Self::Encounter(h) => h.static_target(tag),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => None,
        }
    }

    fn position(&mut self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::Gate(_) => None,
            Self::Encounter(h) => h.position(entity),
            Self::StockBot(h) => h.position(entity),
            Self::Deployable(h) => h.position(entity),
        }
    }

    fn forward(&self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::Gate(_) => None,
            Self::Encounter(h) => h.forward(entity),
            Self::StockBot(h) => h.forward(entity),
            Self::Deployable(h) => h.forward(entity),
        }
    }

    fn pitch(&self, entity: u32) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.pitch(entity),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn body_angle(&self, entity: u32, axis: BodyAngle) -> AngleQuery {
        match self {
            Self::StockBot(h) => h.forward(entity).map_or(AngleQuery::Unbound, |fwd| {
                EntityScriptHost::forward_body_angle(fwd, axis)
            }),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => AngleQuery::Unbound,
        }
    }

    fn authored_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::StockBot(h) => h.authored_position(entity),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn authored_forward(&self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::StockBot(h) => h.forward(entity),
            Self::Deployable(h) => h.forward(entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }

    fn body_bone_point(&mut self, entity: u32, bone: u64, local: [f64; 3]) -> Option<[f64; 3]> {
        match self {
            Self::StockBot(h) => h.body_bone_point(entity, bone, local),
            Self::Deployable(h) => h.body_bone_point(entity, bone, local),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }

    fn body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::StockBot(h) => h.body_eye_position(entity),
            Self::Deployable(h) => h.body_eye_position(entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }

    fn movement_sample(&self, site: Site) -> Option<MovementSample> {
        match self {
            Self::StockBot(h) => h.movement_sample(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn team_members(&self, team: u8) -> Option<u32> {
        match self {
            Self::Encounter(h) => h.team_members(team),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => None,
        }
    }

    fn encounter_body_alive(&self, entity: u32) -> Option<bool> {
        match self {
            Self::Encounter(h) => h.encounter_body_alive(entity),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => None,
        }
    }

    fn entity_exists(&self, entity: u32) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.entity_exists(entity),
            Self::Deployable(h) => h.entity_exists(entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }

    fn entity_alive(&self, site: Site, entity: u32) -> bool {
        match self {
            Self::Deployable(h) => h.entity_alive(site, entity),
            Self::Gate(_) | Self::Encounter(_) | Self::StockBot(_) => false,
        }
    }

    fn entity_hero(&self, site: Site, entity: u32) -> Option<u64> {
        match self {
            Self::StockBot(h) => h.entity_hero(site, entity),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn entity_definition(&self, site: Site, entity: u32) -> Option<u64> {
        match self {
            Self::StockBot(h) => h.entity_definition(site, entity),
            Self::Deployable(h) => h.entity_definition(site, entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }

    fn entity_team(&self, site: Site, entity: u32) -> Option<i8> {
        match self {
            Self::StockBot(h) => h.entity_team(site, entity),
            Self::Deployable(h) => h.entity_team(site, entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }

    fn entity_filter_flags(&self, site: Site, entity: u32) -> Option<u64> {
        match self {
            Self::StockBot(h) => h.entity_filter_flags(site, entity),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        match self {
            Self::Encounter(h) => h.has_target_tag(site, entity, tag),
            Self::StockBot(h) => h.has_target_tag(site, entity, tag),
            Self::Gate(_) | Self::Deployable(_) => None,
        }
    }

    fn set_target_tag_effect(&mut self, site: Site, effect: TargetTagEffect, active: bool) -> bool {
        match self {
            Self::StockBot(h) => h.set_target_tag_effect(site, effect, active),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
        }
    }

    fn set_display_name(&mut self, site: Site, entity: u32, name: u64, active: bool) -> bool {
        match self {
            Self::StockBot(h) => h.set_display_name(site, entity, name, active),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
        }
    }

    fn local_command_present(&self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.local_command_present(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn local_combat_context_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.local_combat_context_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn has_dynamic_map_rigid_bodies(&self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.has_dynamic_map_rigid_bodies(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn for_code_transport(&self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.for_code_transport(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn voice_context(&mut self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.voice_context(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn voice_manager(&mut self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.voice_manager(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn voice_clock(&mut self, site: Site, now_ms: u64) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.voice_clock(site, now_ms),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn voice_stimulus(
        &mut self,
        site: Site,
        guid: u64,
    ) -> Option<Option<crate::script_voice::Stimulus>> {
        match self {
            Self::StockBot(h) => h.voice_stimulus(site, guid),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn voice_allow(&mut self, site: Site, stimulus: crate::script_voice::Stimulus) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.voice_allow(site, stimulus),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn voice_submit(
        &mut self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
        targets: &[u32],
        actor: Option<&Value>,
    ) -> Result<Option<u32>, &'static str> {
        match self {
            Self::StockBot(h) => h.voice_submit(site, stimulus, targets, actor),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => Ok(None),
        }
    }

    fn voice_duration(&mut self, site: Site, handle: u32, guid: u64, mode: bool) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.voice_duration(site, handle, guid, mode),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn voice_part(&mut self, site: Site, number: u16) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.voice_part(site, number),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn player_stats_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.player_stats_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn player_stats_service_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.player_stats_service_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn spatial_binding_owner_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.spatial_binding_owner_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn outline_context_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.outline_context_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn voice_category_service_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.voice_category_service_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn set_cinematic_aim_lock(&mut self, site: Site, active: bool) -> bool {
        match self {
            Self::StockBot(h) => h.set_cinematic_aim_lock(site, active),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
        }
    }

    fn set_captured_aim_lock(&mut self, site: Site, degrees: Option<[f64; 2]>) -> bool {
        match self {
            Self::StockBot(h) => h.set_captured_aim_lock(site, degrees),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
        }
    }

    fn body_active(&self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.body_active(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn body_health(&self, site: Site, kind: Option<PoolKind>, maximum: bool) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.body_health(site, kind, maximum),
            Self::Deployable(h) => h.body_health(site, kind, maximum),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }

    fn add_health_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        match self {
            Self::StockBot(h) => h.add_health_pool(site, kind, maximum, current),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn remove_health_pool(&mut self, site: Site, pool: u32) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.remove_health_pool(site, pool),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn health_pool_current(&self, site: Site, pool: u32) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.health_pool_current(site, pool),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn add_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
        stacked: bool,
    ) -> Option<u32> {
        match self {
            Self::StockBot(h) => h.add_temporary_shield(site, identifier, amount, stacked),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn temporary_shield_current(&self, site: Site, identifier: u64) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.temporary_shield_current(site, identifier),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn drain_temporary_shield(&mut self, site: Site, identifier: u64, amount: f64) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.drain_temporary_shield(site, identifier, amount),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn related_entity(&mut self, site: Site, relation: EntityRelation, entity: u32) -> Option<u32> {
        match self {
            Self::Encounter(h) => h.related_entity(site, relation, entity),
            Self::StockBot(h) => h.related_entity(site, relation, entity),
            Self::Deployable(h) => h.related_entity(site, relation, entity),
            Self::Gate(_) => None,
        }
    }

    fn ai_walk_speed(&self, site: Site) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.ai_walk_speed(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn selects_ai_behavior(&mut self, site: Site) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.selects_ai_behavior(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn ai_control_override(
        &mut self,
        site: Site,
        record: AiControlOverride,
        active: bool,
    ) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.ai_control_override(site, record, active),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn ai_weapon_override(
        &mut self,
        site: Site,
        record: AiWeaponOverride,
        active: bool,
    ) -> Option<bool> {
        match self {
            Self::StockBot(h) => h.ai_weapon_override(site, record, active),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }

    fn native(&mut self, site: Site, config: &Json) -> Option<Value> {
        match self {
            Self::Gate(h) => h.native(site, config),
            Self::Encounter(h) => h.native(site, config),
            Self::StockBot(h) => h.native(site, config),
            Self::Deployable(h) => h.native(site, config),
        }
    }
}
