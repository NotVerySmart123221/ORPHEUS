//! Pose, kinematics, velocity, scripted motion, recall, and aim-lock operations
//! for [`super::ecs_host::RoomScriptWorld`].

use super::RoomScriptWorld;
use crate::{
    entity_script_host::EntityScriptHost,
    game_combat::eye_height,
    game_hitscan::direction_for_angles,
    mover::VelocityChange,
    script_expr::{AngleQuery, BodyAngle, VelocityQuery},
    script_init::*,
    script_wire::Value,
    world::GAME_MODE_ENTITY,
};

impl RoomScriptWorld<'_> {
    pub(super) fn ecs_edit_velocity(
        &mut self,
        site: Site,
        frame: u32,
        value: Value,
        cap: bool,
    ) -> bool {
        if self.owner_input().is_some() {
            return self.owner_edit_velocity(site, frame, value, cap);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if !sub.admits_velocity_ops || site.entity != sub.entity || sub.dead {
            return false;
        }
        if self
            .vitals_comp()
            .is_some_and(|v| v.vitals.death().is_some())
        {
            return false;
        }
        let change = match value {
            Value::Vector(velocity) => VelocityChange::SetVelocity(velocity),
            Value::Float(scalar) if scalar.is_finite() => VelocityChange::HorizontalCap(scalar),
            _ => return false,
        };
        if !change.valid() {
            return false;
        }
        let Some(outbox) = self.motion_outbox_mut() else {
            return false;
        };
        if outbox.velocity_changes.len() >= MAX_INIT_WORK {
            return false;
        }
        outbox
            .velocity_changes
            .push((frame.saturating_add(1), change, cap));
        true
    }

    pub(super) fn ecs_cap_horizontal_velocity(&mut self, site: Site, frame: u32, cap: f64) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_cap_horizontal_velocity(site, frame, cap);
        }
        if self.owner_input().is_some() {
            return self.owner_cap_horizontal_velocity(site, frame, cap);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if !sub.admits_velocity_ops || site.entity != sub.entity || sub.dead {
            return false;
        }
        if self
            .vitals_comp()
            .is_some_and(|v| v.vitals.death().is_some())
        {
            return false;
        }
        let change = VelocityChange::HorizontalCap(cap);
        if !change.valid() {
            return false;
        }
        let Some(outbox) = self.motion_outbox_mut() else {
            return false;
        };
        if outbox.velocity_changes.len() >= MAX_INIT_WORK {
            return false;
        }
        outbox
            .velocity_changes
            .push((frame.saturating_add(1), change, false));
        true
    }

    pub(super) fn ecs_apply_velocity_impulse(
        &mut self,
        site: Site,
        frame: u32,
        vertical: f64,
        delta: [f64; 3],
    ) -> bool {
        if self.owner_input().is_some() {
            return self.owner_apply_velocity_impulse(site, frame, vertical, delta);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if !sub.admits_velocity_ops || site.entity != sub.entity || sub.dead {
            return false;
        }
        if !vertical.is_finite() {
            return false;
        }
        let impulse = [delta[0], delta[1] + vertical, delta[2]];
        let change = VelocityChange::Impulse(impulse);
        if !change.valid() {
            return false;
        }
        let Some(outbox) = self.motion_outbox_mut() else {
            return false;
        };
        if outbox.velocity_changes.len() >= MAX_INIT_WORK {
            return false;
        }
        outbox
            .velocity_changes
            .push((frame.saturating_add(1), change, false));
        true
    }

    pub(super) fn ecs_admits_velocity_ops(&self, site: Site) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_admits_velocity_ops(site);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        sub.admits_velocity_ops
            && site.entity == sub.entity
            && !sub.dead
            && self
                .vitals_comp()
                .is_none_or(|v| v.vitals.death().is_none())
    }

    pub(super) fn ecs_apply_velocity_ops(
        &mut self,
        site: Site,
        frame: u32,
        ops: &[VelocityOp],
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_apply_velocity_ops(site, frame, ops);
        }
        if self.owner_input().is_some() {
            return self.owner_apply_velocity_ops(site, frame, ops);
        }
        if !self.ecs_admits_velocity_ops(site) {
            return false;
        }
        let Some(outbox) = self.motion_outbox_mut() else {
            return false;
        };
        let mut applied = false;
        for &op in ops {
            let change = VelocityChange::from_script_op(op);
            if change.valid() && outbox.velocity_changes.len() < MAX_INIT_WORK {
                outbox
                    .velocity_changes
                    .push((frame.saturating_add(1), change, false));
                applied = true;
            }
        }
        applied
    }

    pub(super) fn ecs_queue_blink(&mut self, site: Site, frame: u32, distance: f64) -> bool {
        if self.owner_input().is_some() {
            return self.owner_queue_blink(site, frame, distance);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if !sub.admits_generic_player_runtime(site) || !distance.is_finite() || distance <= 0.0 {
            return false;
        }
        let Some(pose) = self.pose() else {
            return false;
        };
        let forward = direction_for_angles(pose.movement.yaw, 0);
        let right = [forward[2], 0.0, -forward[0]];
        let fwd_in = f64::from(pose.throttles[0]);
        let right_in = f64::from(pose.throttles[1]);
        let raw = if fwd_in != 0.0 || right_in != 0.0 {
            [
                forward[0] * fwd_in + right[0] * right_in,
                0.0,
                forward[2] * fwd_in + right[2] * right_in,
            ]
        } else {
            [forward[0], 0.0, forward[2]]
        };
        let len = raw[0].hypot(raw[2]);
        if len <= 1e-6 {
            return false;
        }
        let dir = [raw[0] / len, 0.0, raw[2] / len];
        let mut travel = distance;
        if let Some(sf) = self.spatial_frame() {
            let origin = [pose.position[0], pose.position[1] + 0.9, pose.position[2]];
            if let Some(Some(hit)) = sf.ray_cast(site, frame, origin, dir, distance + 0.5) {
                travel = (hit.distance - 0.5).max(0.0);
            }
        }
        let destination = [
            pose.position[0] + dir[0] * travel,
            pose.position[1],
            pose.position[2] + dir[2] * travel,
        ];
        let Some(reloc) = Relocation::new(destination) else {
            return false;
        };
        let Some(outbox) = self.motion_outbox_mut() else {
            return false;
        };
        outbox.scripted_motion = Some((frame, ScriptedMotion::Teleport(reloc)));
        true
    }

    pub(super) fn ecs_queue_scripted_motion(
        &mut self,
        site: Site,
        frame: u32,
        motion: ScriptedMotion,
    ) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_queue_scripted_motion(site, frame, motion);
        }
        if self.owner_input().is_some() {
            return self.owner_queue_scripted_motion(site, frame, motion);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity || !crate::script_expr::valid_entity(site.entity) {
            return None;
        }
        let dead = sub.dead
            || self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some());
        let outbox = self.motion_outbox_mut()?;
        if dead || outbox.scripted_motion.is_some() {
            return Some(false);
        }
        outbox.scripted_motion = Some((frame, motion));
        Some(true)
    }

    pub(super) fn ecs_record_recall_sample(&mut self, site: Site, window_secs: f64) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || !window_secs.is_finite() || window_secs <= 0.0 {
            return false;
        }
        let frame = self.env().frame;
        let hp = self.vitals_comp().map_or(0.0, |v| v.vitals.total());
        let Some(pose) = self.pose_mut() else {
            return false;
        };
        let pos = pose.position;
        pose.recall_history.push_back((frame, pos, hp));
        let max_ticks = (window_secs * 62.5).ceil().max(1.0) as u32;
        while pose
            .recall_history
            .front()
            .is_some_and(|&(f, _, _)| frame.saturating_sub(f) > max_ticks)
        {
            pose.recall_history.pop_front();
        }
        true
    }

    pub(super) fn ecs_execute_recall(&mut self, site: Site, frame: u32) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        let (pos, recorded_hp) = {
            let pose = self.pose_mut()?;
            let &(_, pos, hp) = pose.recall_history.front()?;
            pose.recall_history.clear();
            (pos, hp)
        };
        if let Some(vitals) = self.vitals_comp_mut() {
            let cur = vitals.vitals.total();
            if recorded_hp > cur {
                vitals.vitals.heal(recorded_hp - cur);
            }
        }
        if let Some(reloc) = Relocation::new(pos) {
            if let Some(outbox) = self.motion_outbox_mut() {
                outbox.scripted_motion = Some((frame, ScriptedMotion::Teleport(reloc)));
            }
        }
        Some(pos)
    }

    pub(super) fn ecs_set_ball_roll_state(
        &mut self,
        site: Site,
        active: bool,
        max_speed: f64,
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
        tags.ball_roll_speed =
            (active && max_speed.is_finite() && max_speed > 0.0).then_some(max_speed);
        true
    }

    pub(super) fn ecs_set_cinematic_aim_lock(&mut self, site: Site, active: bool) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_set_cinematic_aim_lock(site, active);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity {
            return false;
        }
        let angles = self
            .pose()
            .map_or([0, 0], |p| [p.movement.yaw, p.movement.pitch]);
        let Some(outbox) = self.motion_outbox_mut() else {
            return false;
        };
        if active {
            outbox.cinematic_aim.insert(site, angles);
        } else {
            outbox.cinematic_aim.shift_remove(&site);
        }
        true
    }

    pub(super) fn ecs_set_captured_aim_lock(
        &mut self,
        site: Site,
        degrees: Option<[f64; 2]>,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_set_captured_aim_lock(site, degrees);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity {
            return false;
        }
        let Some(outbox) = self.motion_outbox_mut() else {
            return false;
        };
        if let Some([yaw_deg, pitch_deg]) = degrees {
            let yaw = ((yaw_deg.rem_euclid(360.0) * 65_536.0 / 360.0).round() as i32) as i16 as i32;
            let pitch = (pitch_deg.clamp(-89.0, 89.0) * 65_536.0 / 360.0).round() as i32;
            outbox.cinematic_aim.insert(site, [yaw, pitch]);
        } else {
            outbox.cinematic_aim.shift_remove(&site);
        }
        true
    }

    pub(super) fn ecs_set_pitch_lock(&mut self, site: Site, degrees: Option<f64>) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity {
            return false;
        }
        let Some(outbox) = self.motion_outbox_mut() else {
            return false;
        };
        if let Some(pitch_deg) = degrees {
            let pitch = (pitch_deg.clamp(-89.0, 89.0) * 65_536.0 / 360.0).round() as i32;
            outbox.pitch_lock.insert(site, pitch);
        } else {
            outbox.pitch_lock.shift_remove(&site);
        }
        true
    }

    pub(super) fn ecs_set_surface_target_mode(
        &mut self,
        site: Site,
        mode: Option<SurfaceTargetMode>,
    ) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity {
            return false;
        }
        let Some(outbox) = self.motion_outbox_mut() else {
            return false;
        };
        if let Some(mode) = mode {
            outbox.surface_target_mode.insert(site, mode);
        } else {
            outbox.surface_target_mode.shift_remove(&site);
        }
        true
    }

    pub(super) fn ecs_set_facing_claim(
        &mut self,
        site: Site,
        record: AiFacing,
        active: bool,
    ) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_set_facing_claim(site, record, active);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity || !crate::script_expr::valid_entity(sub.entity) {
            return None;
        }
        if active {
            if record.target != sub.entity
                || self
                    .vitals_comp()
                    .is_some_and(|v| v.vitals.death().is_some())
                || crate::facing::angles(record.direction).is_none()
            {
                return Some(false);
            }
            let outbox = self.motion_outbox_mut()?;
            outbox.facing_claims.insert(site, record);
        } else {
            let outbox = self.motion_outbox_mut()?;
            outbox.facing_claims.shift_remove(&site);
        }
        Some(true)
    }

    pub(super) fn ecs_entity_velocity(&self, entity: u32) -> VelocityQuery {
        if self.npc_pair().is_some() {
            return self.npc_entity_velocity(entity);
        }
        if self.owner_input().is_some() {
            return self.owner_entity_velocity(entity);
        }
        if let Some(sub) = self.subject_comp() {
            if entity == sub.entity {
                if let Some(pose) = self.pose() {
                    return VelocityQuery::Present(pose.velocity);
                }
            }
        }
        if let Some(frame) = self.spatial_frame() {
            if let Some(velocity) = frame.actor_velocity(entity) {
                return VelocityQuery::Present(velocity);
            }
        }
        VelocityQuery::Unbound
    }

    pub(super) fn ecs_body_angle(&self, entity: u32, axis: BodyAngle) -> AngleQuery {
        if self.npc_pair().is_some() {
            return self.npc_body_angle(entity, axis);
        }
        if self.owner_input().is_some() {
            return self.owner_body_angle(entity, axis);
        }
        self.ecs_forward(entity).map_or(AngleQuery::Unbound, |fwd| {
            EntityScriptHost::forward_body_angle(fwd, axis)
        })
    }

    pub(super) fn ecs_entity_exists(&self, entity: u32) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_entity_exists(entity);
        }
        if self.owner_input().is_some() {
            return self.owner_entity_exists(entity);
        }
        if self.gate().is_some() || self.encounter().is_some() {
            return None;
        }
        let sub = self.subject_comp()?;
        if entity == sub.entity {
            return Some(true);
        }
        if entity == GAME_MODE_ENTITY {
            return Some(self.graphs().mode_variables(self.mode()).is_some());
        }
        if crate::script_expr::valid_entity(entity)
            && self
                .spatial_frame()
                .is_some_and(|frame| frame.candidates().iter().any(|c| c.entity == entity))
        {
            return Some(true);
        }
        None
    }

    pub(super) fn ecs_known_position(&self, entity: u32) -> Option<[f64; 3]> {
        if self.npc_pair().is_some() {
            return self.npc_known_position(entity);
        }
        if let Some(sub) = self.subject_comp() {
            if entity == sub.entity
                || self
                    .tags_mods()
                    .is_some_and(|t| t.spawned_possessables.contains_key(&entity))
            {
                return self.pose().map(|p| p.position);
            }
        }
        if let Some((pos, _)) = self.tags_mods().and_then(|t| t.pet_positions.get(&entity)) {
            return Some(*pos);
        }
        let frame = self.spatial_frame()?;
        frame
            .actor_pose(entity)
            .map(|(position, _)| position)
            .or_else(|| frame.dead_position(entity))
    }

    pub(super) fn ecs_position(&self, entity: u32) -> Option<[f64; 3]> {
        if let Some(enc) = self.encounter() {
            return enc.anchors.position(entity);
        }
        if let Some(pos) = self.ecs_known_position(entity) {
            return Some(pos);
        }
        if let Some(owner) = self.owner_input() {
            if let Some(source) = owner.sighting_source.filter(|s| s.entity == entity) {
                return Some(source.position);
            }
            if let Some(subject) = owner.deadeye_scene.view_subjects.get(&entity) {
                return Some(subject.position);
            }
        }
        None
    }

    pub(super) fn ecs_forward(&self, entity: u32) -> Option<[f64; 3]> {
        if self.npc_pair().is_some() {
            return self.npc_forward(entity);
        }
        if self.owner_input().is_some() {
            return self.owner_forward(entity);
        }
        if let Some(enc) = self.encounter() {
            return enc.anchors.forward(entity);
        }
        if let Some(sub) = self.subject_comp() {
            if entity == sub.entity {
                if let Some(pose) = self.pose() {
                    if sub.owner != 0 {
                        // Deployable/pet facing towards nearest hostile if available.
                        if let Some(frame) = self.spatial_frame() {
                            if let Some(target) = frame.candidates().iter().find(|c| {
                                c.entity != sub.entity
                                    && c.entity != sub.owner
                                    && c.team != sub.team
                            }) {
                                let dx = target.position[0] - pose.position[0];
                                let dy = (target.position[1] + 1.0) - (pose.position[1] + 0.8);
                                let dz = target.position[2] - pose.position[2];
                                let len = dx.hypot(dy).hypot(dz);
                                if len > 1e-6 {
                                    return Some([dx / len, dy / len, dz / len]);
                                }
                            }
                        }
                    }
                    return Some(pose.forward);
                }
            }
        }
        let (_, [yaw, pitch]) = self.spatial_frame()?.actor_pose(entity)?;
        Some(direction_for_angles(yaw, pitch))
    }

    pub(super) fn ecs_pitch(&self, entity: u32) -> Option<f64> {
        let forward = self.ecs_forward(entity)?;
        Some(forward[1].clamp(-1.0, 1.0).asin().to_degrees())
    }

    pub(super) fn ecs_authored_position(&self, entity: u32) -> Option<[f64; 3]> {
        if self.npc_pair().is_some() {
            return self.npc_authored_position(entity);
        }
        if self.owner_input().is_some() {
            return self.owner_authored_position(entity);
        }
        self.ecs_known_position(entity).or_else(|| {
            let pose = self.pose()?;
            self.spatial_frame()
                .filter(|frame| frame.is_retired(entity))
                .map(|_| pose.position)
        })
    }

    pub(super) fn ecs_authored_forward(&self, entity: u32) -> Option<[f64; 3]> {
        if self.npc_pair().is_some() {
            return self.npc_authored_forward(entity);
        }
        if self.owner_input().is_some() {
            return self.owner_authored_forward(entity);
        }
        self.ecs_forward(entity)
    }

    pub(super) fn ecs_body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        if self.npc_pair().is_some() {
            return self.npc_body_eye_position(entity);
        }
        if self.owner_input().is_some() {
            return self.owner_body_eye_position(entity);
        }
        if let Some(sub) = self.subject_comp() {
            if entity == sub.entity {
                let pose = self.pose()?;
                return Some(pose.eye_position.unwrap_or([
                    pose.position[0],
                    pose.position[1] + eye_height(sub.hero, false),
                    pose.position[2],
                ]));
            }
        }
        self.spatial_frame()?.actor_eye_position(entity)
    }

    pub(super) fn ecs_body_hardpoint_frame(
        &self,
        entity: u32,
        hardpoint: u64,
    ) -> Option<[f64; 16]> {
        let sub = self.subject_comp()?;
        if entity != sub.entity {
            return self
                .spatial_frame()?
                .actor_hardpoint_frame(self.graphs(), entity, hardpoint);
        }
        if self
            .vitals_comp()
            .is_some_and(|v| v.vitals.death().is_some())
        {
            return None;
        }
        let pose = self.pose()?;
        let model = pose.model_hardpoints.as_deref()?;
        let local = if hardpoint == 0 || !model.contains(&hardpoint) {
            crate::script_expr::IDENTITY_FRAME
        } else {
            model.reference_frame(hardpoint)?
        };
        let forward = if self.owner_input().is_some() {
            Some(crate::game_hitscan::direction_for_angles(
                pose.movement.yaw,
                0,
            ))
        } else {
            self.ecs_forward(entity)
        };
        crate::script_expr::body_space_frame(pose.position, forward, local)
    }

    pub(super) fn ecs_body_hardpoint_fallback_position(
        &self,
        entity: u32,
        hardpoint: u64,
    ) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        if entity != sub.entity {
            return self.spatial_frame()?.actor_hardpoint_fallback_position(
                self.graphs(),
                entity,
                hardpoint,
            );
        }
        if self
            .vitals_comp()
            .is_some_and(|v| v.vitals.death().is_some())
            || self
                .spatial_frame()
                .is_some_and(|frame| frame.is_retired(entity))
        {
            return None;
        }
        let pose = self.pose()?;
        crate::game_combat::hardpoint_position_fallback(
            self.graphs(),
            sub.body_definition,
            hardpoint,
            pose.position,
        )
    }

    pub(super) fn ecs_body_hardpoint_position(
        &self,
        entity: u32,
        hardpoint: u64,
    ) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        if entity != sub.entity {
            return self.spatial_frame()?.actor_hardpoint_position(
                self.graphs(),
                entity,
                hardpoint,
            );
        }
        if self
            .vitals_comp()
            .is_some_and(|v| v.vitals.death().is_some())
        {
            return None;
        }
        let pose = self.pose()?;
        let Some(model) = pose
            .model_hardpoints
            .as_deref()
            .filter(|model| model.has_reference_positions())
        else {
            return self.ecs_body_eye_position(entity);
        };
        let local = model.reference_position(hardpoint)?;
        let position = pose.position;
        let forward = self.ecs_forward(entity);
        crate::script_expr::body_space_point(position, forward, local)
    }

    pub(super) fn ecs_native_model_animation_lifecycle(&self, site: Site) -> bool {
        self.owner_input().is_none()
            && self.subject_comp().is_some_and(|sub| {
                site.entity == sub.entity
                    && self
                        .graphs()
                        .persistent_projectile(sub.body_definition)
                        .is_some_and(|template| template.components.contains("STUModelComponent"))
            })
    }

    pub(super) fn ecs_body_bone_point(
        &self,
        entity: u32,
        bone: u64,
        local: [f64; 3],
    ) -> Option<[f64; 3]> {
        if self.npc_pair().is_some() {
            return self.npc_body_bone_point(entity, bone, local);
        }
        if self.owner_input().is_some() {
            return self.owner_body_bone_point(entity, bone, local);
        }
        if let Some(frame) = self.spatial_frame() {
            if frame.is_retired(entity) {
                return None;
            }
            if entity != self.subject_comp().map_or(0, |s| s.entity) {
                return frame.actor_bone_point(self.graphs(), entity, bone, local);
            }
            if self.subject_comp().is_some_and(|s| s.owner != 0) && frame.actor_alive(entity) {
                return frame.actor_bone_point(self.graphs(), entity, bone, local);
            }
        }
        let sub = self.subject_comp()?;
        if entity != sub.entity || sub.dead {
            return None;
        }
        let pose = self.pose()?;
        let point = if bone == 0 {
            local
        } else {
            self.graphs()
                .bone_reference_point(sub.body_definition, 0, bone, local)?
        };
        let forward = (sub.owner == 0).then_some(pose.forward);
        crate::script_expr::body_space_point(pose.position, forward, point)
    }

    pub(super) fn ecs_set_wall_contact_state(&mut self, site: Site, contact: bool) -> Option<bool> {
        if self.owner_input().is_none() || !self.is_owner_site(site) {
            return None;
        }
        let pose = self.pose_mut()?;
        if contact {
            pose.wall_contacts.insert(site);
        } else {
            pose.wall_contacts.remove(&site);
        }
        Some(!pose.wall_contacts.is_empty())
    }

    pub(super) fn ecs_movement_sample(&self, site: Site) -> Option<MovementSample> {
        if self.npc_pair().is_some() {
            return self.npc_movement_sample(site);
        }
        if self.owner_input().is_some() {
            return self.owner_movement_sample(site);
        }
        let sub = self.subject_comp()?;
        (site.entity == sub.entity)
            .then(|| self.pose().and_then(|p| p.movement_sample))
            .flatten()
    }

    pub(super) fn ecs_body_scale(
        &self,
        site: Site,
        target: u32,
        override_value: &Value,
    ) -> Option<f64> {
        if self.owner_input().is_some() {
            return self.owner_body_scale(site, target, override_value);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        if target != sub.entity && self.spatial_frame().is_none() {
            return None;
        }
        EntityScriptHost::resolve_body_scale(override_value, true)
    }

    pub(super) fn ecs_owner_collision_category(&self, site: Site) -> Option<u16> {
        let sub = self.subject_comp()?;
        (site.entity == sub.entity)
            .then(|| self.pose().map(|p| p.collision_category))
            .flatten()
    }
}
