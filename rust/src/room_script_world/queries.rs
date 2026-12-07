//! Read-only StateScript `World` query dispatch for [`super::RoomScriptWorld`].

use super::RoomScriptWorld;
use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::{
    entity_script_host::EntityScriptHost,
    game_combat::RoomSpatialFrame,
    script_expr::{AngleQuery, VelocityQuery},
    script_init::*,
};

impl RoomScriptWorld<'_> {
    pub(super) fn dispatch_admits_velocity_ops(&self, site: Site) -> bool {
        match self {
            Self::Enemy(h) => h.admits_velocity_ops(site),
            Self::StockBot(h) => h.admits_velocity_ops(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
            Self::Player(_) => self.admits_generic_player_runtime(site),
        }
    }
    pub(super) fn dispatch_summoner_beam_contact(&self, site: Site) -> Option<BeamContact> {
        match self {
            Self::Player(h) => h.summoner_beam_contact(site),
            Self::Enemy(h) => h.summoner_beam_contact(site),
            _ => None,
        }
    }
    pub(super) fn dispatch_generic_beam_contact(
        &self,
        site: Site,
        origin: Option<[f64; 3]>,
        direction: Option<[f64; 3]>,
        length: Option<f64>,
        radius: f64,
        filter: &Json,
    ) -> Option<GenericBeamContact> {
        match self {
            Self::Player(h) => {
                h.generic_beam_contact(site, origin, direction, length, radius, filter)
            }
            Self::Deployable(h) => {
                h.generic_beam_contact(site, origin, direction, length, radius, filter)
            }
            Self::Gate(_) | Self::Encounter(_) | Self::StockBot(_) => None,
            Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_body_display_name(&self, site: Site, entity: u32) -> Option<String> {
        match self {
            Self::Enemy(h) => h.body_display_name(site, entity),
            _ => None,
        }
    }
    pub(super) fn dispatch_has_dynamic_map_rigid_bodies(&self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.has_dynamic_map_rigid_bodies(site),
            Self::Enemy(h) => h.has_dynamic_map_rigid_bodies(site),
            Self::StockBot(h) => h.has_dynamic_map_rigid_bodies(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_objective_route_active(&self, site: Site) -> Option<bool> {
        match self {
            Self::Enemy(h) => h.objective_route_active(site),
            _ => None,
        }
    }
    pub(super) fn dispatch_entity_velocity(
        &self,
        entity: u32,
    ) -> crate::script_expr::VelocityQuery {
        match self {
            Self::Player(h) => h.entity_velocity(entity),
            Self::Enemy(h) => h.entity_velocity(entity),
            Self::StockBot(h) => h.entity_velocity(entity),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => VelocityQuery::Unbound,
        }
    }
    pub(super) fn dispatch_body_angle(
        &self,
        entity: u32,
        axis: crate::script_expr::BodyAngle,
    ) -> crate::script_expr::AngleQuery {
        match self {
            Self::Player(h) => h.body_angle(entity, axis),
            Self::Enemy(h) => h.body_angle(entity, axis),
            Self::StockBot(h) => h.forward(entity).map_or(AngleQuery::Unbound, |fwd| {
                EntityScriptHost::forward_body_angle(fwd, axis)
            }),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => AngleQuery::Unbound,
        }
    }
    pub(super) fn dispatch_entity_exists(&self, entity: u32) -> Option<bool> {
        match self {
            Self::Player(h) => h.entity_exists(entity),
            Self::Enemy(h) => h.entity_exists(entity),
            Self::StockBot(h) => h.entity_exists(entity),
            Self::Deployable(h) => h.entity_exists(entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }
    pub(super) fn dispatch_known_position(&self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::Player(h) => h.known_position(entity),
            Self::Enemy(h) => h.known_position(entity),
            Self::StockBot(h) => h.known_position(entity),
            Self::Deployable(h) => h.known_position(entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_cone_targets(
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
            Self::Player(h) => h.cone_targets(site, origin, offset, radius, angle, visible, filter),
            Self::StockBot(h) => {
                h.cone_targets(site, origin, offset, radius, angle, visible, filter)
            }
            Self::Deployable(h) => {
                h.cone_targets(site, origin, offset, radius, angle, visible, filter)
            }
            Self::Gate(_) | Self::Encounter(_) => None,
            Self::Enemy(_) => None,
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_cone_targets_with_cylinder(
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
        match self {
            Self::Player(h) => h.cone_targets_with_cylinder(
                site,
                origin,
                offset,
                radius,
                angle,
                cylinder_radius,
                visible,
                filter,
            ),
            _ => self.cone_targets(site, origin, offset, radius, angle, visible, filter),
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_cone_targets_directed(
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
    ) -> Option<Vec<TrackedTarget>> {
        match self {
            Self::Player(h) => h.cone_targets_directed(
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
            ),
            _ => self
                .cone_targets_with_cylinder(
                    site,
                    origin,
                    offset,
                    radius,
                    angle,
                    cylinder_radius,
                    visible,
                    filter,
                )
                .map(|ids| ids.into_iter().map(Into::into).collect()),
        }
    }
    pub(super) fn dispatch_entity_alive(&self, site: Site, entity: u32) -> bool {
        match self {
            Self::Player(h) => h.entity_alive(site, entity),
            Self::Deployable(h) => h.entity_alive(site, entity),
            Self::Gate(_) | Self::Encounter(_) | Self::StockBot(_) => false,
            Self::Enemy(_) => false,
        }
    }
    pub(super) fn dispatch_view_targets(
        &self,
        site: Site,
        query: &ViewTargetQuery<'_>,
    ) -> Option<Vec<u32>> {
        match self {
            Self::Player(h) => h.view_targets(site, query),
            Self::StockBot(h) => h.view_targets(site, query),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
            Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_witch_staff_targets(&self, site: Site, radius: f64) -> Option<Vec<u32>> {
        match self {
            Self::Player(h) => h.witch_staff_targets(site, radius),
            Self::Enemy(h) => h.witch_staff_targets(site, radius),
            _ => None,
        }
    }
    pub(super) fn dispatch_contact_volume_targets(
        &self,
        site: Site,
        volume: ContactVolume,
    ) -> Option<Vec<ContactTarget>> {
        match self {
            Self::Player(h) => h.contact_volume_targets(site, volume),
            _ => None,
        }
    }
    pub(super) fn dispatch_entity_team(&self, site: Site, entity: u32) -> Option<i8> {
        match self {
            Self::Player(h) => h.entity_team(site, entity),
            Self::Enemy(h) => h.entity_team(site, entity),
            Self::StockBot(h) => h.entity_team(site, entity),
            Self::Deployable(h) => h.entity_team(site, entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }
    pub(super) fn dispatch_for_code_transport(&self, site: Site) -> Option<bool> {
        match self {
            Self::Enemy(h) => h.for_code_transport(site),
            Self::StockBot(h) => h.for_code_transport(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
            Self::Player(_) => None,
        }
    }
    pub(super) fn dispatch_entity_hero(&self, site: Site, entity: u32) -> Option<u64> {
        match self {
            Self::Player(h) => h.entity_hero(site, entity),
            Self::Enemy(h) => h.entity_hero(site, entity),
            Self::StockBot(h) => h.entity_hero(site, entity),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_entity_knockback_scale(&self, site: Site, entity: u32) -> f64 {
        match self {
            Self::Player(h) => h.entity_knockback_scale(site, entity),
            _ => 1.0,
        }
    }
    pub(super) fn dispatch_entity_definition(&self, site: Site, entity: u32) -> Option<u64> {
        match self {
            Self::Player(h) => h.entity_definition(site, entity),
            Self::Enemy(h) => h.entity_definition(site, entity),
            Self::StockBot(h) => h.entity_definition(site, entity),
            Self::Deployable(h) => h.entity_definition(site, entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }
    pub(super) fn dispatch_entity_health(
        &self,
        site: Site,
        entity: u32,
        kind: Option<crate::vitals::PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        match self {
            Self::Player(h) => h.entity_health(site, entity, kind, maximum),
            Self::Enemy(h) => h.entity_health(site, entity, kind, maximum),
            _ => (entity == site.entity)
                .then(|| self.body_health(site, kind, maximum))
                .flatten(),
        }
    }
    pub(super) fn dispatch_total_health(
        &self,
        site: Site,
        entity: u32,
    ) -> crate::script_expr::HealthQuery {
        match self {
            Self::Player(h) => h.total_health(site, entity),
            Self::Enemy(h) => h.total_health(site, entity),
            _ => self.entity_health(site, entity, None, false).map_or(
                crate::script_expr::HealthQuery::Unavailable,
                crate::script_expr::HealthQuery::Present,
            ),
        }
    }
    pub(super) fn dispatch_outline_context_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.outline_context_available(site),
            Self::Enemy(h) => h.outline_context_available(site),
            Self::StockBot(h) => h.outline_context_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_supports_static_model_protection(&self, site: Site) -> bool {
        match self {
            Self::Enemy(h) => h.supports_static_model_protection(site),
            _ => false,
        }
    }
    pub(super) fn dispatch_voice_actor_required(
        &self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
    ) -> bool {
        match self {
            Self::Enemy(h) => h.voice_actor_required(site, stimulus),
            _ => false,
        }
    }
    pub(super) fn dispatch_boss_intro_cue(
        &self,
        node: &crate::script_graph::Node,
    ) -> Option<crate::script_voice::IntroCue> {
        match self {
            Self::Enemy(h) => h.boss_intro_cue(node),
            _ => None,
        }
    }
    pub(super) fn dispatch_is_victory_voice(&self, node: &crate::script_graph::Node) -> bool {
        match self {
            Self::Encounter(h) => h.is_victory_voice(node),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => false,
            Self::Player(_) | Self::Enemy(_) => false,
        }
    }
    pub(super) fn dispatch_gate_voice_cue(&self, node: &crate::script_graph::Node) -> Option<u64> {
        match self {
            Self::Gate(h) => h.gate_voice_cue(node),
            Self::Encounter(_) | Self::StockBot(_) | Self::Deployable(_) => None,
            Self::Player(_) | Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_spatial_binding_owner_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.spatial_binding_owner_available(site),
            Self::StockBot(h) => h.spatial_binding_owner_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
            Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_voice_category_service_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.voice_category_service_available(site),
            Self::StockBot(h) => h.voice_category_service_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
            Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_player_stats_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.player_stats_available(site),
            Self::StockBot(h) => h.player_stats_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
            Self::Enemy(_) => self
                .player_stats_service_available(site)
                .filter(|&available| !available),
        }
    }
    pub(super) fn dispatch_player_stats_service_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.player_stats_service_available(site),
            Self::Enemy(h) => h.player_stats_service_available(site),
            Self::StockBot(h) => h.player_stats_service_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_player_stats_sink_ready(&self, site: Site) -> bool {
        match self {
            Self::Player(h) => h.player_stats_sink_ready(site),
            _ => false,
        }
    }
    pub(super) fn dispatch_local_combat_context_available(&self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.local_combat_context_available(site),
            Self::Enemy(h) => h.local_combat_context_available(site),
            Self::StockBot(h) => h.local_combat_context_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_forward(&self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::Player(h) => h.forward(entity),
            Self::Enemy(h) => h.forward(entity),
            Self::Gate(_) => None,
            Self::Encounter(h) => h.forward(entity),
            Self::StockBot(h) => h.forward(entity),
            Self::Deployable(h) => h.forward(entity),
        }
    }
    pub(super) fn dispatch_pitch(&self, entity: u32) -> Option<f64> {
        match self {
            Self::Player(h) => h.pitch(entity),
            Self::StockBot(h) => h.pitch(entity),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
            Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_authored_forward(&self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::Player(h) => h.authored_forward(entity),
            Self::Enemy(h) => h.authored_forward(entity),
            Self::StockBot(h) => h.forward(entity),
            Self::Deployable(h) => h.forward(entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }
    pub(super) fn dispatch_body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        match self {
            Self::Player(h) => h.body_eye_position(entity),
            Self::Enemy(h) => h.body_eye_position(entity),
            Self::StockBot(h) => h.body_eye_position(entity),
            Self::Deployable(h) => h.body_eye_position(entity),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }
    pub(super) fn dispatch_body_hardpoint_position(
        &self,
        entity: u32,
        hardpoint: u64,
    ) -> Option<[f64; 3]> {
        match self {
            Self::Player(h) => h.body_hardpoint_position(entity, hardpoint),
            _ => None,
        }
    }
    pub(super) fn dispatch_room_actor_identity(&self, entity: u32) -> Option<u64> {
        match self {
            Self::Player(h) => h.room_actor_identity(entity),
            Self::Enemy(h) => h.room_actor_identity(entity),
            _ => None,
        }
    }
    pub(super) fn dispatch_spray_placement(
        &self,
        reach: f64,
        command_frame: Option<u32>,
    ) -> Option<Option<SprayPlacement>> {
        match self {
            Self::Player(h) => h.spray_placement(reach, command_frame),
            _ => None,
        }
    }
    pub(super) fn dispatch_equipped_cosmetic(
        &self,
        entity: u32,
        slot: usize,
        cosmetic: crate::script_expr::EquippedCosmetic,
    ) -> Option<u64> {
        match self {
            Self::Player(h) => h.equipped_cosmetic(entity, slot, cosmetic),
            _ => None,
        }
    }
    pub(super) fn dispatch_body_has_hardpoint(
        &self,
        site: Site,
        entity: u32,
        hardpoint: u64,
    ) -> Option<bool> {
        match self {
            Self::Player(h) => h.body_has_hardpoint(site, entity, hardpoint),
            _ => None,
        }
    }
    pub(super) fn dispatch_body_active(&self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.body_active(site),
            Self::StockBot(h) => h.body_active(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
            Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_spatial_candidates(
        &self,
    ) -> Option<&[crate::script_expr::SpatialCandidate]> {
        match self {
            Self::Player(h) => h.spatial_candidates(),
            Self::Enemy(h) => h.spatial_candidates(),
            _ => self.spatial_frame().map(RoomSpatialFrame::candidates),
        }
    }
    pub(super) fn dispatch_room_entities(
        &self,
    ) -> Option<&BTreeMap<u32, crate::script_expr::RoomEntityFacts>> {
        match self {
            Self::Player(h) => h.room_entities(),
            Self::Enemy(h) => h.room_entities(),
            _ => None,
        }
    }
    pub(super) fn dispatch_spatial_line_clear(
        &self,
        origin: [f64; 3],
        target: [f64; 3],
    ) -> Option<bool> {
        match self {
            Self::Player(h) => h.spatial_line_clear(origin, target),
            Self::Enemy(h) => h.spatial_line_clear(origin, target),
            _ => self.spatial_frame()?.line_clear(origin, target),
        }
    }
    pub(super) fn dispatch_ability_ground_ray(
        &self,
        site: Site,
        frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        length: f64,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        match self {
            Self::Player(h) => h.ability_ground_ray(site, frame, origin, direction, length),
            _ => None,
        }
    }
    pub(super) fn dispatch_spatial_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        match self {
            Self::Player(h) => h.spatial_ray_cast(site, vm_frame, origin, direction, max_distance),
            Self::Enemy(h) => h.spatial_ray_cast(site, vm_frame, origin, direction, max_distance),
            _ => self
                .spatial_frame()?
                .ray_cast(site, vm_frame, origin, direction, max_distance),
        }
    }
    pub(super) fn dispatch_profiled_static_ray(
        &self,
        site: Site,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        category: u16,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        match self {
            Self::Player(h) => {
                h.profiled_static_ray(site, origin, direction, max_distance, category)
            }
            _ => None,
        }
    }
    pub(super) fn dispatch_hook_pull_geometry(&self, site: Site) -> Option<HookPullGeometry> {
        match self {
            Self::Player(h) => h.hook_pull_geometry(site),
            _ => None,
        }
    }
    pub(super) fn dispatch_owner_collision_category(&self, site: Site) -> Option<u16> {
        match self {
            Self::Player(h) => h.owner_collision_category(site),
            _ => None,
        }
    }
    pub(super) fn dispatch_spatial_actor_ray_cast(
        &self,
        site: Site,
        vm_frame: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        targets: &[u32],
    ) -> Option<Option<crate::script_expr::SpatialActorRayHit>> {
        match self {
            Self::Player(h) => {
                h.spatial_actor_ray_cast(site, vm_frame, origin, direction, max_distance, targets)
            }
            Self::Enemy(h) => {
                h.spatial_actor_ray_cast(site, vm_frame, origin, direction, max_distance, targets)
            }
            _ => None,
        }
    }
    pub(super) fn dispatch_movement_sample(&self, site: Site) -> Option<MovementSample> {
        match self {
            Self::Player(h) => h.movement_sample(site),
            Self::Enemy(h) => h.movement_sample(site),
            Self::StockBot(h) => h.movement_sample(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_local_command_present(&self, site: Site) -> Option<bool> {
        match self {
            Self::Player(h) => h.local_command_present(site),
            Self::Enemy(h) => h.local_command_present(site),
            Self::StockBot(h) => h.local_command_present(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_native_uses_initial(&self, site: Site, config: &Json) -> bool {
        match self {
            Self::Enemy(h) => h.native_uses_initial(site, config),
            _ => false,
        }
    }
    pub(super) fn dispatch_body_health(
        &self,
        site: Site,
        kind: Option<crate::vitals::PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        match self {
            Self::Player(h) => h.body_health(site, kind, maximum),
            Self::Enemy(h) => h.body_health(site, kind, maximum),
            Self::StockBot(h) => h.body_health(site, kind, maximum),
            Self::Deployable(h) => h.body_health(site, kind, maximum),
            Self::Gate(_) | Self::Encounter(_) => None,
        }
    }
    pub(super) fn dispatch_temporary_shield_current(
        &self,
        site: Site,
        identifier: u64,
    ) -> Option<f64> {
        match self {
            Self::Player(h) => h.temporary_shield_current(site, identifier),
            Self::Enemy(h) => h.temporary_shield_current(site, identifier),
            Self::StockBot(h) => h.temporary_shield_current(site, identifier),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_health_pool_current(&self, site: Site, pool: u32) -> Option<f64> {
        match self {
            Self::Player(h) => h.health_pool_current(site, pool),
            Self::Enemy(h) => h.health_pool_current(site, pool),
            Self::StockBot(h) => h.health_pool_current(site, pool),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_has_target_tag(
        &self,
        site: Site,
        entity: u32,
        tag: u64,
    ) -> Option<bool> {
        match self {
            Self::Player(h) => h.has_target_tag(site, entity, tag),
            Self::Enemy(h) => h.has_target_tag(site, entity, tag),
            Self::Encounter(h) => h.has_target_tag(site, entity, tag),
            Self::StockBot(h) => h.has_target_tag(site, entity, tag),
            Self::Gate(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_combat_targets(&self, site: Site, config: &Json) -> Option<Vec<u32>> {
        match self {
            Self::Enemy(h) => h.combat_targets(site, config),
            _ => None,
        }
    }
    pub(super) fn dispatch_static_target(&self, tag: u64) -> Option<u32> {
        match self {
            Self::Enemy(h) => h.static_target(tag),
            Self::Encounter(h) => h.static_target(tag),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => None,
            Self::Player(_) => None,
        }
    }
    pub(super) fn dispatch_targets_with_tag(
        &self,
        site: Site,
        tag: u64,
        excluded: u64,
    ) -> Option<Vec<u32>> {
        match self {
            Self::Player(h) => h.targets_with_tag(site, tag, excluded),
            Self::Enemy(h) => h.targets_with_tag(site, tag, excluded),
            _ => None,
        }
    }
    pub(super) fn dispatch_tagged_placements(&self, site: Site, tag: u64) -> Option<&[u32]> {
        match self {
            Self::Enemy(h) => h.tagged_placements(site, tag),
            _ => None,
        }
    }
    pub(super) fn dispatch_participant_targets(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        match self {
            Self::Player(h) => h.participant_targets(site, filter),
            Self::Encounter(h) => h.participant_targets(site, filter),
            Self::StockBot(h) => h.participant_targets(site, filter),
            Self::Gate(_) | Self::Deployable(_) => None,
            Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_encounter_body_alive(&self, entity: u32) -> Option<bool> {
        match self {
            Self::Encounter(h) => h.encounter_body_alive(entity),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => None,
            Self::Player(_) | Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_team_members(&self, team: u8) -> Option<u32> {
        match self {
            Self::Player(h) => h.team_members(team),
            Self::Enemy(h) => h.team_members(team),
            Self::Encounter(h) => h.team_members(team),
            Self::Gate(_) | Self::StockBot(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        match self {
            Self::Player(h) => h.scene_filter_policy(site, filter),
            Self::Enemy(h) => h.scene_filter_policy(site, filter),
            Self::Deployable(h) => h.scene_filter_policy(site, filter),
            Self::Gate(_) | Self::Encounter(_) | Self::StockBot(_) => None,
        }
    }
    pub(super) fn dispatch_settled_scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
        target: &HealthTargetFacts,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        match self {
            Self::Player(h) => h.settled_scene_filter_policy(site, filter, target),
            _ => self.scene_filter_policy(site, filter),
        }
    }
    pub(super) fn dispatch_entity_filter_flags(&self, site: Site, entity: u32) -> Option<u64> {
        match self {
            Self::Player(h) => h.entity_filter_flags(site, entity),
            Self::Enemy(h) => h.entity_filter_flags(site, entity),
            Self::StockBot(h) => h.entity_filter_flags(site, entity),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
        }
    }
    pub(super) fn dispatch_entities_hostile(
        &self,
        site: Site,
        source: u32,
        target: u32,
        option: bool,
    ) -> Option<bool> {
        match self {
            Self::Player(h) => h.entities_hostile(site, source, target, option),
            _ => None,
        }
    }
    pub(super) fn dispatch_settled_entities_hostile(
        &self,
        site: Site,
        source: u32,
        target: &HealthTargetFacts,
        option: bool,
    ) -> Option<bool> {
        match self {
            Self::Player(h) => h.settled_entities_hostile(site, source, target, option),
            _ => self.entities_hostile(site, source, target.target, option),
        }
    }
    pub(super) fn dispatch_entity_component92(&self, site: Site, entity: u32) -> Option<bool> {
        match self {
            Self::Enemy(h) => h.entity_component92(site, entity),
            _ => None,
        }
    }
    pub(super) fn dispatch_ai_walk_speed(&self, site: Site) -> Option<f64> {
        match self {
            Self::StockBot(h) => h.ai_walk_speed(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => None,
            Self::Player(_) | Self::Enemy(_) => None,
        }
    }
    pub(super) fn dispatch_room_body_generation(&self, wire: u32) -> Option<u64> {
        match self {
            Self::Player(h) => h.room_body_generation(wire),
            Self::Enemy(h) => h.room_body_generation(wire),
            _ => None,
        }
    }
    pub(super) fn dispatch_actor_voice_available(&self, site: Site) -> bool {
        match self {
            Self::Player(h) => h.actor_voice_available(site),
            Self::StockBot(h) => h.actor_voice_available(site),
            Self::Gate(_) | Self::Encounter(_) | Self::Deployable(_) => false,
            Self::Enemy(_) => false,
        }
    }
    pub(super) fn dispatch_ground_wave_targets(
        &self,
        site: Site,
        wave: &GroundWave,
        reach: f64,
    ) -> Option<Vec<u32>> {
        match self {
            Self::Player(h) => h.ground_wave_targets(site, wave, reach),
            _ => None,
        }
    }
    pub(super) fn dispatch_admits_generic_player_runtime(&self, site: Site) -> bool {
        match self {
            Self::Player(h) => h.admits_generic_player_runtime(site),
            Self::StockBot(h) => h.admits_generic_player_runtime(site),
            Self::Deployable(h) => h.admits_generic_player_runtime(site),
            Self::Gate(_) | Self::Encounter(_) => false,
            Self::Enemy(_) => false,
        }
    }
    pub(super) fn dispatch_accepts_client_self_message(&self, site: Site, topic: u64) -> bool {
        match self {
            Self::Player(h) => h.accepts_client_self_message(site, topic),
            Self::Deployable(h) => h.accepts_client_self_message(site, topic),
            Self::Gate(_) | Self::Encounter(_) | Self::StockBot(_) => false,
            Self::Enemy(_) => false,
        }
    }
}
