//! Owner-input-backed spatial, cone/beam, velocity, vitals, and entity-variable
//! StateScript host helpers on [`RoomScriptWorld`].
//!
//! Activated purely by orthogonal component presence (`self.owner_input().is_some()`).

use serde_json::Value as Json;

use super::RoomScriptWorld;
use crate::{
    commands::Command,
    game_combat::eye_height,
    game_content::is_junkenstein_mode,
    game_hitscan::{aim_direction, direction_for_angles},
    mover::{VelocityChange, sample_movement_flags},
    script_expr::{AngleQuery, BodyAngle, HealthQuery, SpatialRayHit, VelocityQuery, valid_entity},
    script_init::{
        BeamContact, ContactTarget, ContactVolume, GenericBeamContact, GroundWave, HitTags,
        MAX_INIT_WORK, MovementSample, ScriptedMotion, Site, SprayPlacement, SweptDisplacement,
        TrackedTarget, VelocityOp,
    },
    script_wire::Value,
    vitals::PoolKind,
    world::GAME_MODE_ENTITY,
};

impl RoomScriptWorld<'_> {
    fn owner_is_server_only_site(&self, site: Site) -> bool {
        let Some(pos) = site.node else {
            return false;
        };
        self.graphs()
            .graph(site.graph)
            .and_then(|graph| graph.node(pos))
            .is_some_and(|node| node.server_only)
    }

    fn owner_queue_velocity_change(
        &mut self,
        site: Site,
        frame: u32,
        change: VelocityChange,
    ) -> bool {
        if !change.valid()
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
        {
            return false;
        }
        let server_only = self.owner_is_server_only_site(site);
        let Some(motion) = self.motion_outbox_mut() else {
            return false;
        };
        if motion.velocity_changes.len() >= MAX_INIT_WORK {
            return false;
        }
        motion
            .velocity_changes
            .push((frame.saturating_add(1), change, server_only));
        true
    }

    pub(super) fn owner_edit_velocity(
        &mut self,
        site: Site,
        frame: u32,
        value: Value,
        cap: bool,
    ) -> bool {
        if !self.is_owner_site(site) {
            return false;
        }
        let Some(vel) = self.pose().map(|p| p.movement.velocity) else {
            return false;
        };
        let change = match (value, cap) {
            (Value::Vector(desired), false) => VelocityChange::Delta(std::array::from_fn(|axis| {
                f64::from(desired[axis] as f32 - vel[axis] as f32)
            })),
            (Value::Float(cap), true) => VelocityChange::HorizontalCap(cap),
            _ => return false,
        };
        self.owner_queue_velocity_change(site, frame, change)
    }

    pub(super) fn owner_cap_horizontal_velocity(
        &mut self,
        site: Site,
        frame: u32,
        cap: f64,
    ) -> bool {
        self.is_owner_site(site)
            && self.owner_queue_velocity_change(site, frame, VelocityChange::HorizontalCap(cap))
    }

    pub(super) fn owner_apply_velocity_impulse(
        &mut self,
        site: Site,
        frame: u32,
        vertical: f64,
        delta: [f64; 3],
    ) -> bool {
        self.is_owner_site(site)
            && self.owner_queue_velocity_change(
                site,
                frame,
                VelocityChange::VerticalImpulse { vertical, delta },
            )
    }

    pub(super) fn owner_apply_velocity_ops(
        &mut self,
        site: Site,
        frame: u32,
        ops: &[VelocityOp],
    ) -> bool {
        if !self.is_owner_site(site)
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
        {
            return false;
        }
        let mut applied = false;
        for &op in ops {
            applied |=
                self.owner_queue_velocity_change(site, frame, VelocityChange::from_script_op(op));
        }
        applied
    }

    pub(super) fn owner_queue_blink(&mut self, site: Site, frame: u32, distance: f64) -> bool {
        if !self.is_owner_site(site)
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
            || !distance.is_finite()
            || distance <= 0.0
        {
            return false;
        }
        let Some((yaw_raw, throttles)) = self.pose().map(|p| (p.movement.yaw, p.throttles)) else {
            return false;
        };
        let yaw = f64::from(yaw_raw) * std::f64::consts::TAU / 65_536.0;
        let (sin, cos) = yaw.sin_cos();
        let forward = [sin, 0.0, cos];
        let right = [cos, 0.0, -sin];
        let [t_right, t_forward] = throttles.map(f64::from);
        let dir = if t_right != 0.0 || t_forward != 0.0 {
            let raw = [
                forward[0] * t_forward + right[0] * t_right,
                0.0,
                forward[2] * t_forward + right[2] * t_right,
            ];
            let len = raw[0].hypot(raw[2]);
            if len > 1e-6 {
                [raw[0] / len, 0.0, raw[2] / len]
            } else {
                forward
            }
        } else {
            forward
        };
        let delta = [dir[0] * distance, 0.0, dir[2] * distance];
        let Some(displacement) = SweptDisplacement::new(delta) else {
            return false;
        };
        self.owner_queue_scripted_motion(site, frame, ScriptedMotion::Sweep(displacement))
            == Some(true)
    }

    pub(super) fn owner_queue_scripted_motion(
        &mut self,
        site: Site,
        frame: u32,
        motion: ScriptedMotion,
    ) -> Option<bool> {
        if !self.is_owner_site(site) {
            return None;
        }
        let dead = self
            .vitals_comp()
            .is_some_and(|v| v.vitals.death().is_some());
        let outbox = self.motion_outbox_mut()?;
        if dead || outbox.scripted_motion.is_some() {
            return Some(false);
        }
        outbox.scripted_motion = Some((frame, motion));
        Some(true)
    }

    pub(super) fn owner_body_angle(&self, entity: u32, axis: BodyAngle) -> AngleQuery {
        if entity == 0 {
            return AngleQuery::Unbound;
        }
        let Some(sub) = self.subject_comp() else {
            return AngleQuery::Unavailable;
        };
        if entity != sub.entity {
            return AngleQuery::Unavailable;
        }
        let Some(pose) = self.pose() else {
            return AngleQuery::Unavailable;
        };
        AngleQuery::from_packed(match axis {
            BodyAngle::Yaw => pose.movement.yaw,
            BodyAngle::Pitch => pose.movement.pitch,
        })
    }

    pub(super) fn owner_entity_velocity(&self, entity: u32) -> VelocityQuery {
        if entity == 0 {
            return VelocityQuery::Unbound;
        }
        let Some(sub) = self.subject_comp() else {
            return VelocityQuery::Unavailable;
        };
        if entity == sub.entity {
            return self.pose().map_or(VelocityQuery::Unavailable, |p| {
                VelocityQuery::Present(p.movement.velocity)
            });
        }
        if let Some(source) = self
            .vitals_comp()
            .and_then(|v| v.death_source.as_ref())
            .filter(|source| source.target.target == entity)
        {
            return VelocityQuery::Present(source.velocity);
        }
        if let Some(velocity) = self
            .spatial_frame()
            .and_then(|frame| frame.actor_velocity(entity))
        {
            return VelocityQuery::Present(velocity);
        }
        self.owner_input()
            .and_then(|o| {
                o.deadeye_scene
                    .targets
                    .iter()
                    .find(|target| target.entity == entity)
                    .and_then(|target| target.velocity)
            })
            .map_or(VelocityQuery::Unavailable, VelocityQuery::Present)
    }

    pub(super) fn owner_entity_exists(&self, entity: u32) -> Option<bool> {
        if entity == GAME_MODE_ENTITY {
            return match self.graphs().mode_variables(self.mode()) {
                Some(_) => Some(true),
                None if is_junkenstein_mode(self.mode()) => Some(false),
                None => None,
            };
        }
        let sub = self.subject_comp()?;
        if valid_entity(entity)
            && (entity == sub.entity
                || entity == sub.controller
                || self
                    .tags_mods()
                    .is_some_and(|t| t.pet_positions.contains_key(&entity))
                || self.spatial_frame().is_some_and(|frame| {
                    frame
                        .candidates()
                        .iter()
                        .any(|candidate| candidate.entity == entity)
                }))
        {
            return Some(true);
        }
        if self.spatial_frame().is_some() {
            return Some(false);
        }
        None
    }

    pub(super) fn owner_authored_position(&self, entity: u32) -> Option<[f64; 3]> {
        if let Some(position) = self.ecs_known_position(entity) {
            return Some(position);
        }
        match self.spatial_frame() {
            Some(frame) => frame
                .actor_pose(entity)
                .map(|(position, _)| position)
                .or_else(|| frame.dead_position(entity))
                .or_else(|| {
                    self.tags_mods()
                        .and_then(|t| t.pet_positions.get(&entity).map(|&(pos, _)| pos))
                })
                .or_else(|| {
                    (frame.is_retired(entity) || entity != 0)
                        .then(|| self.pose().map(|p| p.position))
                        .flatten()
                }),
            None => self.ecs_position(entity),
        }
    }

    pub(super) fn owner_authored_forward(&self, entity: u32) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        if entity == sub.entity
            || self
                .tags_mods()
                .is_some_and(|t| t.spawned_possessables.contains_key(&entity))
        {
            let pose = self.pose()?;
            return Some(direction_for_angles(pose.movement.yaw, pose.movement.pitch));
        }
        match self.spatial_frame() {
            Some(frame) => frame
                .actor_pose(entity)
                .map(|(_, [yaw, pitch])| direction_for_angles(yaw, pitch)),
            None => self.owner_forward(entity),
        }
    }

    pub(super) fn owner_forward(&self, entity: u32) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        if entity == sub.entity
            || self.tags_mods().is_some_and(|t| {
                t.spawned_possessables.contains_key(&entity)
                    || t.pet_positions.contains_key(&entity)
            })
        {
            let yaw = f64::from(self.pose()?.movement.yaw) * std::f64::consts::TAU / 65_536.0;
            let (sin, cos) = yaw.sin_cos();
            return Some([sin, 0.0, cos]);
        }
        self.owner_input()?
            .deadeye_scene
            .view_subjects
            .get(&entity)
            .map(|subject| subject.forward)
            .or_else(|| {
                self.spatial_frame()
                    .and_then(|frame| frame.actor_pose(entity))
                    .map(|(_, [yaw, _])| {
                        let rad = f64::from(yaw) * std::f64::consts::TAU / 65_536.0;
                        let (sin, cos) = rad.sin_cos();
                        [sin, 0.0, cos]
                    })
            })
    }

    pub(super) fn owner_body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        if entity == sub.entity {
            if self.vitals_comp()?.vitals.death().is_some() {
                return None;
            }
            let pose = self.pose()?;
            return pose.eye_position.or_else(|| {
                Some([
                    pose.position[0],
                    pose.position[1] + eye_height(sub.hero, false),
                    pose.position[2],
                ])
            });
        }
        self.spatial_frame()?.actor_eye_position(entity)
    }

    pub(super) fn owner_body_bone_point(
        &self,
        entity: u32,
        bone: u64,
        local: [f64; 3],
    ) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        if entity == sub.entity {
            if self.vitals_comp()?.vitals.death().is_some() {
                return None;
            }
            let pose = self.pose()?;
            let model_point = if bone == 0 {
                local
            } else {
                pose.model_hardpoints
                    .as_ref()?
                    .bone_reference_point(bone, local)?
            };
            return crate::script_expr::body_space_point(
                pose.position,
                Some(direction_for_angles(pose.movement.yaw, 0)),
                model_point,
            );
        }
        if let Some(frame) = self.spatial_frame() {
            if frame.is_retired(entity) {
                return None;
            }
            if frame.actor_alive(entity) {
                return frame.actor_bone_point(self.graphs(), entity, bone, local);
            }
        }
        if bone != 0 || !valid_entity(entity) {
            return None;
        }
        let origin = self.owner_authored_position(entity)?;
        crate::script_expr::body_space_point(origin, self.owner_authored_forward(entity), local)
    }

    pub(super) fn owner_body_scale(
        &self,
        site: Site,
        target: u32,
        override_value: &Value,
    ) -> Option<f64> {
        if !self.is_owner_site(site) {
            return None;
        }
        let sub = self.subject_comp()?;
        let known_target = target == sub.entity
            || self.spatial_frame().is_some()
            || self
                .tags_mods()
                .is_some_and(|t| t.pet_positions.contains_key(&target));
        if !known_target {
            return None;
        }
        crate::entity_script_host::EntityScriptHost::resolve_body_scale(override_value, true)
    }

    pub(super) fn owner_movement_sample(&self, site: Site) -> Option<MovementSample> {
        if !self.is_owner_site(site) {
            return None;
        }
        let pose_comp = self.pose()?;
        let pose = &pose_comp.movement;
        Some(MovementSample {
            flags: sample_movement_flags(pose)?
                | (u16::from(!pose_comp.wall_contacts.is_empty()) << 8),
            air_ticks: pose.air_ticks,
            pose_frame: pose.frame,
        })
    }

    pub(super) fn owner_entity_alive(&self, site: Site, entity: u32) -> bool {
        if !self.is_owner_site(site)
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
        {
            return false;
        }
        if self
            .tags_mods()
            .is_some_and(|t| t.pet_positions.contains_key(&entity))
        {
            return true;
        }
        if let Some(owner) = self.owner_input() {
            if owner.deadeye_scene.collision.is_some() || !owner.deadeye_scene.targets.is_empty() {
                return owner
                    .deadeye_scene
                    .targets
                    .iter()
                    .any(|target| target.entity == entity);
            }
        }
        self.spatial_frame()
            .is_some_and(|frame| frame.actor_alive(entity))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn owner_cone_targets_directed(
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
        if !self.is_owner_site(site) || !radius.is_finite() || radius < 0.0 {
            return None;
        }
        if self
            .vitals_comp()
            .is_some_and(|v| v.vitals.death().is_some())
        {
            return Some(Vec::new());
        }
        let sub = self.subject_comp()?;
        let pose = self.pose()?;
        let (origin_pos, origin_yaw) = if origin == sub.entity && offset == [0.0; 3] {
            let [x, y, z] = pose.position;
            let crouched = pose.movement.flags & crate::mover_posture::CROUCHED != 0;
            (
                pose.eye_position
                    .unwrap_or([x, y + eye_height(sub.hero, crouched), z]),
                pose.movement.yaw,
            )
        } else if origin == 0 {
            (offset, pose.movement.yaw)
        } else {
            let (base, yaw) = if origin == sub.entity {
                (pose.position, pose.movement.yaw)
            } else {
                self.spatial_frame().and_then(|frame| {
                    frame
                        .actor_pose(origin)
                        .map(|(pos, angles)| (pos, angles[0]))
                })?
            };
            (
                [
                    base[0] + offset[0],
                    base[1] + offset[1],
                    base[2] + offset[2],
                ],
                yaw,
            )
        };
        let angle_units = |degrees: f64| (degrees * (65_536.0 / 360.0)).round() as i32;
        let yaw = match yaw_deg {
            Some(deg) if origin != 0 => origin_yaw.wrapping_add(angle_units(deg)),
            Some(deg) => angle_units(deg),
            None => origin_yaw,
        };
        let forward = aim_direction(&Command {
            yaw,
            pitch: pitch_deg
                .map_or(pose.movement.pitch, |deg| -angle_units(deg))
                .clamp(-16_384, 16_384),
            ..Command::default()
        });
        let relation = match filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0) {
            1 => 1,
            2 => 2,
            _ if filter.get("m_89831602").and_then(Json::as_u64) == Some(1) => 2,
            _ => 0,
        };
        let owner = self.owner_input()?;
        let ids =
            if owner.deadeye_scene.collision.is_some() || !owner.deadeye_scene.targets.is_empty() {
                owner
                    .deadeye_scene
                    .select(origin_pos, forward, radius, angle, visible)
            } else {
                self.spatial_frame()?.cone_targets(
                    site.entity,
                    origin_pos,
                    forward,
                    radius,
                    angle,
                    cylinder_radius,
                    visible,
                    relation,
                )?
            };
        Some(
            ids.into_iter()
                .map(|entity| TrackedTarget {
                    entity,
                    surface_distance: self
                        .spatial_frame()
                        .and_then(|f| f.measured_actor_pose(entity))
                        .map(|p| p.surface_distance(origin_pos, None)),
                })
                .collect(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn owner_swept_tracked_targets(
        &self,
        site: Site,
        origin: u32,
        start_offset: [f64; 3],
        end_offset: Option<[f64; 3]>,
        local_space: bool,
        radius: f64,
        visible: bool,
        filter: &Json,
    ) -> Option<Vec<TrackedTarget>> {
        if !self.is_owner_site(site) || !radius.is_finite() || radius <= 0.0 {
            return None;
        }
        let sub = self.subject_comp()?;
        let pose = self.pose()?;
        let (base_pos, yaw_raw) = if origin == 0 {
            ([0.0; 3], 0)
        } else if origin == sub.entity {
            (pose.position, pose.movement.yaw)
        } else if let Some((pos, angles)) = self
            .spatial_frame()
            .and_then(|frame| frame.actor_pose(origin))
        {
            (pos, angles[0])
        } else {
            (self.owner_authored_position(origin)?, 0)
        };
        let frame = self.spatial_frame()?;
        let to_world = |off: [f64; 3]| -> [f64; 3] {
            if origin == 0 {
                return off;
            }
            if local_space {
                let rad = f64::from(yaw_raw) * (std::f64::consts::TAU / 65536.0);
                let (sin, cos) = rad.sin_cos();
                [
                    base_pos[0] + off[0] * cos + off[2] * sin,
                    base_pos[1] + off[1],
                    base_pos[2] - off[0] * sin + off[2] * cos,
                ]
            } else {
                [
                    base_pos[0] + off[0],
                    base_pos[1] + off[1],
                    base_pos[2] + off[2],
                ]
            }
        };
        let start = to_world(start_offset);
        let end = end_offset.map(to_world);
        let own_team = crate::match_scene::team_from_spawn_filter(sub.body_filter);
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let relation = match (team_mode, hostile_flag) {
            (1, 0) => 1u64,
            (2, _) | (_, 1) => 2u64,
            _ => 0u64,
        };
        let mut matches = Vec::new();
        for candidate in frame
            .candidates()
            .iter()
            .filter(|candidate| match relation {
                1 => own_team.is_some() && candidate.team == own_team,
                2 => {
                    candidate.entity != sub.entity
                        && (own_team.is_none() || candidate.team != own_team)
                }
                _ => candidate.entity != sub.entity,
            })
        {
            let target = frame.actor_target_pose(candidate.entity, candidate.position);
            let distance = target.surface_distance(start, end);
            if distance <= radius && (!visible || frame.aim_point_visible(start, target)) {
                matches.push((distance, candidate.entity));
            }
        }
        matches.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        Some(
            matches
                .into_iter()
                .map(|(distance, entity)| TrackedTarget {
                    entity,
                    surface_distance: Some(distance),
                })
                .collect(),
        )
    }

    pub(super) fn owner_generic_beam_contact(
        &self,
        site: Site,
        origin: Option<[f64; 3]>,
        direction: Option<[f64; 3]>,
        length: Option<f64>,
        radius: f64,
        filter: &Json,
    ) -> Option<GenericBeamContact> {
        if !self.is_owner_site(site) {
            return None;
        }
        let Some(frame) = self.spatial_frame() else {
            return Some(GenericBeamContact::default());
        };
        let sub = self.subject_comp()?;
        let pose = self.pose()?;
        let Some(origin) = origin.or(pose.eye_position) else {
            return Some(GenericBeamContact::default());
        };
        let direction = direction
            .and_then(|d| {
                let len = d[0].hypot(d[1]).hypot(d[2]);
                (len > 1e-6).then(|| d.map(|a| a / len))
            })
            .unwrap_or_else(|| direction_for_angles(pose.movement.yaw, pose.movement.pitch));
        let reach = length.filter(|l| l.is_finite() && *l > 0.0).unwrap_or(15.0);
        let radius = if radius.is_finite() && radius > 0.0 {
            radius
        } else {
            0.0
        };
        let own_team = crate::match_scene::team_from_spawn_filter(sub.body_filter);
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let filter_mask = filter.get("m_4EA686DB").and_then(Json::as_u64).unwrap_or(0);
        let candidates: Vec<u32> = frame
            .candidates()
            .iter()
            .filter(|c| c.entity != sub.entity)
            .filter(|c| match (team_mode, hostile_flag) {
                (1, 0) => own_team.is_some() && c.team == own_team,
                (2, _) | (_, 1) => own_team.is_none() || c.team != own_team,
                (0, 0) if filter_mask == 20 => own_team.is_none() || c.team != own_team,
                _ => true,
            })
            .map(|c| c.entity)
            .collect();
        let vm_frame = pose.movement.frame.unwrap_or(0);
        let actor_hit = frame
            .actor_beam_cast(
                site,
                vm_frame,
                origin,
                direction,
                reach,
                radius,
                &candidates,
            )
            .flatten();
        let world_hit = frame
            .ray_cast(site, vm_frame, origin, direction, reach)
            .flatten();
        match (actor_hit, world_hit) {
            (Some(actor), Some(world)) if actor.distance <= world.distance => {
                Some(GenericBeamContact {
                    entity: Some(actor.entity),
                    hit: true,
                    point: Some(crate::static_ray::along(origin, direction, actor.distance)),
                    normal: Some(actor.normal),
                    distance: Some(actor.distance),
                })
            }
            (Some(actor), None) => Some(GenericBeamContact {
                entity: Some(actor.entity),
                hit: true,
                point: Some(crate::static_ray::along(origin, direction, actor.distance)),
                normal: Some(actor.normal),
                distance: Some(actor.distance),
            }),
            (_, Some(world)) => Some(GenericBeamContact {
                entity: None,
                hit: true,
                point: Some(world.point),
                normal: Some(world.normal),
                distance: Some(world.distance),
            }),
            (None, None) => Some(GenericBeamContact {
                entity: None,
                hit: false,
                point: Some(crate::static_ray::along(origin, direction, reach)),
                normal: None,
                distance: Some(reach),
            }),
        }
    }

    pub(super) fn owner_summoner_beam_contact(&self, site: Site) -> Option<BeamContact> {
        if !self.is_owner_site(site) {
            return None;
        }
        let sub = self.subject_comp()?;
        let pose = self.pose()?;
        let (Some(frame), Some(origin)) = (self.spatial_frame(), pose.eye_position) else {
            return Some(BeamContact::default());
        };
        let direction = direction_for_angles(pose.movement.yaw, pose.movement.pitch);
        let candidates: Vec<u32> = frame
            .candidates()
            .iter()
            .map(|c| c.entity)
            .filter(|&e| e != sub.entity)
            .collect();
        let vm_frame = pose.movement.frame.unwrap_or(0);
        if let Some(Some(hit)) =
            frame.actor_ray_cast(site, vm_frame, origin, direction, 12.0, &candidates)
        {
            return Some(BeamContact {
                entity: Some(hit.entity),
                hit: true,
            });
        }
        Some(BeamContact::default())
    }

    pub(super) fn owner_contact_volume_targets(
        &self,
        site: Site,
        volume: ContactVolume,
    ) -> Option<Vec<ContactTarget>> {
        if !self.is_owner_site(site)
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
        {
            return None;
        }
        let pose = self.pose()?;
        if pose.movement.frame != Some(volume.source_frame) {
            return None;
        }
        let category = self.graphs().static_ray_category(volume.profile)?;
        let yaw = pose.movement.yaw;
        let right = direction_for_angles(yaw + 16384, 0);
        let forward = direction_for_angles(yaw, pose.movement.pitch);
        let [x, y, z] = volume.offset;
        let vertical = [0.0, y, 0.0];
        let centre = std::array::from_fn(|axis| {
            pose.movement.position[axis] + x * right[axis] + vertical[axis] + z * forward[axis]
        });
        self.spatial_frame()?.hostile_contact_targets(
            site.entity,
            centre,
            volume.sight_origin,
            volume.radius,
            category,
        )
    }

    pub(super) fn owner_ground_wave_targets(
        &self,
        site: Site,
        wave: &GroundWave,
        reach: f64,
    ) -> Option<Vec<u32>> {
        if !self.is_owner_site(site)
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
        {
            return None;
        }
        self.spatial_frame()?
            .ground_wave_targets(site.entity, wave, reach)
    }

    pub(super) fn owner_profiled_static_ray(
        &self,
        site: Site,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        category: u16,
    ) -> Option<Option<SpatialRayHit>> {
        if !self.is_owner_site(site)
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some())
        {
            return None;
        }
        self.spatial_frame()?
            .profiled_static_ray(origin, direction, max_distance, category)
    }

    pub(super) fn owner_spray_placement(
        &self,
        reach: f64,
        command_frame: Option<u32>,
    ) -> Option<Option<SprayPlacement>> {
        let pose = self.pose()?;
        let view = command_frame.and_then(|frame| {
            pose.command_views
                .iter()
                .rev()
                .find(|view| view.frame == frame)
        });
        let (eye, direction) = match view {
            Some(view) => (view.eye, view.direction),
            None => (
                pose.eye_position?,
                direction_for_angles(pose.movement.yaw, pose.movement.pitch),
            ),
        };
        self.spatial_frame()?.spray_placement(eye, direction, reach)
    }

    pub(super) fn owner_body_health(
        &self,
        site: Site,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        let sub = self.subject_comp()?;
        if !self.is_owner_site(site) || (kind.is_some() && !sub.pool_types_known) {
            return None;
        }
        let vitals = &self.vitals_comp()?.vitals;
        let amount = match kind {
            None if maximum => vitals.maximum(),
            None => vitals.total(),
            Some(_) => vitals.amount(kind, maximum),
        };
        (amount.is_finite() && amount >= 0.0).then_some(amount)
    }

    pub(super) fn owner_add_health_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        let known = self.subject_comp()?.pool_types_known;
        if !self.is_owner_site(site) || !known {
            return None;
        }
        self.vitals_comp_mut()?
            .vitals
            .add_pool(kind, maximum, current)
    }

    pub(super) fn owner_recharge_shields(&mut self, site: Site, amount: f64) -> bool {
        if !self.is_owner_site(site) || !amount.is_finite() || amount < 0.0 {
            return false;
        }
        if amount > 0.0 {
            if let Some(v) = self.vitals_comp_mut() {
                v.vitals.recharge_shields(amount);
            }
        }
        true
    }

    pub(super) fn owner_total_health(&self, site: Site, entity: u32) -> HealthQuery {
        if !self.is_owner_site(site) {
            return HealthQuery::Unavailable;
        }
        let Some(sub) = self.subject_comp() else {
            return HealthQuery::Unavailable;
        };
        let total = self.vitals_comp().map_or(0.0, |v| v.vitals.total());
        crate::entity_script_host::EntityScriptHost::resolve_total_health(
            sub.entity,
            total,
            entity,
            |other| {
                if let Some(health) = self
                    .spatial_frame()
                    .and_then(|frame| frame.actor_health(other, None, false))
                {
                    return Some(health);
                }
                if let Some(&(_, health)) =
                    self.tags_mods().and_then(|t| t.pet_positions.get(&other))
                {
                    return Some(health);
                }
                let owner = self.owner_input()?;
                owner
                    .deadeye_scene
                    .health
                    .as_ref()
                    .and_then(|health| health.get(&other).copied())
                    .or_else(|| {
                        owner
                            .deadeye_scene
                            .targets
                            .iter()
                            .find(|target| target.entity == other)
                            .map(|target| target.health)
                    })
                    .or_else(|| {
                        self.spatial_frame()
                            .map(|frame| frame.actor_health(other, None, false).unwrap_or(0.0))
                    })
            },
        )
    }

    pub(super) fn owner_entity_health(
        &self,
        site: Site,
        entity: u32,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        let sub = self.subject_comp()?;
        if entity == sub.entity {
            return self.owner_body_health(site, kind, maximum);
        }
        if !self.is_owner_site(site) {
            return None;
        }
        if let Some(health) = self
            .spatial_frame()
            .and_then(|frame| frame.actor_health(entity, kind, maximum))
        {
            return Some(health);
        }
        if let Some(&(_, health)) = self.tags_mods().and_then(|t| t.pet_positions.get(&entity)) {
            return Some(health);
        }
        if let Some(owner) = self.owner_input() {
            if kind.is_none()
                && !maximum
                && (owner.deadeye_scene.collision.is_some()
                    || !owner.deadeye_scene.targets.is_empty())
            {
                return Some(
                    owner
                        .deadeye_scene
                        .targets
                        .iter()
                        .find(|target| target.entity == entity)
                        .map_or(0.0, |target| target.health),
                );
            }
        }
        if let Some(frame) = self.spatial_frame() {
            return Some(frame.actor_health(entity, kind, maximum).unwrap_or(0.0));
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn owner_queue_modify_health_with_instigator(
        &mut self,
        site: Site,
        instigator: Option<u32>,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: HitTags,
    ) -> bool {
        if !self.is_owner_site(site) || !delta.is_finite() {
            return false;
        }
        if delta < 0.0 || impulse.is_some() {
            let damage = (-delta).max(0.0);
            let frame_num = self.pose().and_then(|p| p.movement.frame).unwrap_or(0);
            let frame = self.env().spatial_frame.clone();
            if let (Some(frame), Some(outbox)) = (frame.as_deref(), self.requests_mut()) {
                return outbox.script_requests.queue_contact_damage_with_instigator(
                    frame,
                    frame_num,
                    instigator,
                    damage,
                    loadout,
                    tags,
                    &[(target, impulse)],
                );
            }
            return false;
        }
        if delta > 0.0 {
            return self.ecs_queue_health_change(site, target, delta);
        }
        false
    }

    pub(super) fn owner_entity_variable(&self, entity: u32, id: u32) -> Option<Value> {
        if let Some(source) = self
            .vitals_comp()
            .and_then(|v| v.death_source.as_ref())
            .filter(|source| source.target.target == entity)
        {
            return source.target.script_state.read(id);
        }
        let sub = self.subject_comp()?;
        if entity == sub.controller && self.spatial_frame().is_some() {
            return Some(Value::Null);
        }
        if entity != GAME_MODE_ENTITY {
            if let Some(target) = self.owner_input().and_then(|o| {
                o.deadeye_scene
                    .targets
                    .iter()
                    .find(|target| target.entity == entity)
            }) {
                return target.script_state.read(id);
            }
            if let Some(value) = self
                .spatial_frame()
                .and_then(|frame| frame.actor_variable(entity, id))
            {
                return Some(value);
            }
            if self.tags_mods().is_some_and(|t| {
                t.spawned_possessables.contains_key(&entity)
                    || t.pet_positions.contains_key(&entity)
            }) || self
                .spatial_frame()
                .is_some_and(|frame| frame.actor_pose(entity).is_some())
            {
                if matches!(id, 478 | 8193) {
                    return Some(Value::Float(250.0));
                }
                return Some(Value::Null);
            }
            return None;
        }
        self.graphs()
            .mode_variables(self.mode())
            .map(|variables| variables.get(&id).copied().map_or(Value::Null, Value::from))
    }

    pub(super) fn owner_participant_targets(&self, site: Site, filter: &Json) -> Option<Vec<u32>> {
        if !self.is_owner_site(site) {
            return None;
        }
        let Some(frame) = self.spatial_frame() else {
            return Some(Vec::new());
        };
        let sub = self.subject_comp()?;
        let own_team = crate::match_scene::team_from_spawn_filter(sub.body_filter);
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let relation = match (team_mode, hostile_flag) {
            (1, 0) => 1u64,
            (2, _) | (_, 1) => 2u64,
            _ => 0u64,
        };
        let any_mask = filter.get("m_84065FD1").and_then(Json::as_u64).unwrap_or(0);
        let all_mask = filter.get("m_1E14CCA8").and_then(Json::as_u64).unwrap_or(0);
        let exclude_mask = filter.get("m_4EA686DB").and_then(Json::as_u64).unwrap_or(0);
        let extract_tags = |field: Option<&Json>| -> Vec<u64> {
            let Some(value) = field else {
                return Vec::new();
            };
            if value.is_null() {
                return Vec::new();
            }
            let items = if value.get("$").and_then(Json::as_str) == Some("STU_06610EBC") {
                value
                    .get("m_configVars")
                    .and_then(Json::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
            } else {
                std::slice::from_ref(value)
            };
            items
                .iter()
                .filter_map(|item| {
                    item.get("m_7D7C86A1")
                        .and_then(Json::as_str)
                        .and_then(orpheus_core::parse_guid)
                        .filter(|&tag| tag != 0)
                })
                .collect()
        };
        let any_tags = extract_tags(filter.get("m_9C7BD8B8"));
        let all_tags = extract_tags(filter.get("m_B486603E"));
        let exclude_tags = extract_tags(filter.get("m_8B2A4DF3"));
        let mut matches = Vec::new();
        for candidate in frame.candidates() {
            let team_ok = match relation {
                1 => own_team.is_some() && candidate.team == own_team,
                2 => {
                    candidate.entity != sub.entity
                        && (own_team.is_none() || candidate.team != own_team)
                }
                _ => true,
            };
            if !team_ok {
                continue;
            }
            if (any_mask | all_mask | exclude_mask) != 0 {
                let flags = self
                    .ecs_entity_filter_flags(site, candidate.entity)
                    .unwrap_or(crate::match_scene::HERO_BIT);
                if !((any_mask == 0 || any_mask == 0x3fff_ffff || (flags & any_mask) != 0)
                    && (flags & all_mask) == all_mask
                    && (flags & exclude_mask) == 0)
                {
                    continue;
                }
            }
            if !any_tags.is_empty()
                && !any_tags
                    .iter()
                    .any(|&tag| self.ecs_has_target_tag(site, candidate.entity, tag) == Some(true))
            {
                continue;
            }
            if !all_tags.is_empty()
                && !all_tags
                    .iter()
                    .all(|&tag| self.ecs_has_target_tag(site, candidate.entity, tag) == Some(true))
            {
                continue;
            }
            if exclude_tags
                .iter()
                .any(|&tag| self.ecs_has_target_tag(site, candidate.entity, tag) == Some(true))
            {
                continue;
            }
            matches.push(candidate.entity);
        }
        Some(matches)
    }

    pub(super) fn owner_entity_definition(&self, site: Site, entity: u32) -> Option<u64> {
        if !self.is_owner_site(site) {
            return None;
        }
        let sub = self.subject_comp()?;
        if entity == sub.entity {
            return Some(sub.body_definition);
        }
        if let Some(&def) = self
            .tags_mods()
            .and_then(|t| t.spawned_possessables.get(&entity))
        {
            return Some(def);
        }
        self.spatial_frame()
            .is_some_and(|frame| frame.actor_pose(entity).is_some())
            .then_some(0)
    }

    pub(super) fn owner_entity_team(&self, site: Site, entity: u32) -> Option<i8> {
        if !self.is_owner_site(site) {
            return None;
        }
        let sub = self.subject_comp()?;
        if entity == sub.entity {
            let team = crate::match_scene::team_from_spawn_filter(sub.body_filter)?;
            return i8::try_from(team).ok();
        }
        self.spatial_frame()?
            .candidates()
            .iter()
            .find(|candidate| candidate.entity == entity)
            .and_then(|candidate| candidate.team)
            .and_then(|team| i8::try_from(team).ok())
    }
}
