use super::*;

impl BodyWorld {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn world_cone_targets_directed(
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
        if !self.is_player_site(site) || !radius.is_finite() || radius < 0.0 {
            return None;
        }
        if self.vitals.death().is_some() {
            return Some(Vec::new());
        }
        let (origin_pos, origin_yaw) = if origin == self.entity && offset == [0.0; 3] {
            let [x, y, z] = self.position;
            let crouched = self.movement.flags & crate::mover_posture::CROUCHED != 0;
            (
                self.eye_position
                    .unwrap_or([x, y + eye_height(self.hero, crouched), z]),
                self.movement.yaw,
            )
        } else if origin == 0 {
            (offset, self.movement.yaw)
        } else {
            let (base, yaw) = if origin == self.entity {
                (self.position, self.movement.yaw)
            } else {
                self.spatial_frame.as_deref().and_then(|frame| {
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
        // When `m_8DCA77B6` names a reference entity (`origin != 0`), retail
        // `m_D45E22FA` is a yaw offset in degrees relative to that entity's yaw
        // (e.g. Wrecking Ball Fireball `0x1203:58` and Brigitte `0x1537:16`
        // compute `yaw(normalize(velocity)) - entity_yaw`). When `origin == 0`,
        // `m_D45E22FA` supplies the world-space yaw directly.
        let yaw = match yaw_deg {
            Some(deg) if origin != 0 => origin_yaw.wrapping_add(angle_units(deg)),
            Some(deg) => angle_units(deg),
            None => origin_yaw,
        };
        let forward = aim_direction(&Command {
            yaw,
            // Authored `m_E46A19A3` uses +deg = up (e.g. Tactical Visor `-STU_40AC5AE4(self)`),
            // whereas `Command.pitch` / `direction_for_angles` uses -pitch = up (`y = -sin(pitch)`).
            pitch: pitch_deg
                .map_or(self.movement.pitch, |deg| -angle_units(deg))
                .clamp(-16_384, 16_384),
            ..Command::default()
        });
        let relation = match filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0) {
            1 => 1,
            2 => 2,
            _ if filter.get("m_89831602").and_then(Json::as_u64) == Some(1) => 2,
            _ => 0,
        };
        let ids =
            if self.deadeye_scene.collision.is_some() || !self.deadeye_scene.targets.is_empty() {
                self.deadeye_scene
                    .select(origin_pos, forward, radius, angle, visible)
            } else {
                self.spatial_frame.as_deref()?.cone_targets(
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
                .map(|entity| crate::script_init::TrackedTarget {
                    entity,
                    surface_distance: self
                        .spatial_frame
                        .as_deref()
                        .and_then(|f| f.measured_actor_pose(entity))
                        .map(|pose| pose.surface_distance(origin_pos, None)),
                })
                .collect(),
        )
    }

    pub(super) fn world_entity_variable(&self, entity: u32, id: u32) -> Option<Value> {
        if let Some(source) = self
            .death_source
            .as_ref()
            .filter(|source| source.target.target == entity)
        {
            return source.target.script_state.read(id);
        }
        if entity == self.controller && self.spatial_frame.is_some() {
            return Some(Value::Null);
        }
        if entity != GAME_MODE_ENTITY {
            if let Some(target) = self
                .deadeye_scene
                .targets
                .iter()
                .find(|target| target.entity == entity)
            {
                return target.script_state.read(id);
            }
            if let Some(value) = self
                .spatial_frame
                .as_deref()
                .and_then(|frame| frame.actor_variable(entity, id))
            {
                return Some(value);
            }
            if self.spawned_possessables.contains_key(&entity)
                || self.pet_positions.contains_key(&entity)
                || self
                    .spatial_frame
                    .as_deref()
                    .is_some_and(|frame| frame.actor_pose(entity).is_some())
            {
                if matches!(id, 478 | 8193) {
                    return Some(Value::Float(250.0));
                }
                return Some(Value::Null);
            }
            return None;
        }
        self.graphs
            .mode_variables(self.mode)
            .map(|variables| variables.get(&id).copied().map_or(Value::Null, Value::from))
    }

    pub(super) fn world_body_bone_point(
        &mut self,
        entity: u32,
        bone: u64,
        local: Vec3,
    ) -> Option<Vec3> {
        if entity == self.entity {
            if self.vitals.death().is_some() {
                return None;
            }
            let model_point = if bone == 0 {
                local
            } else {
                self.model_hardpoints
                    .as_ref()?
                    .bone_reference_point(bone, local)?
            };
            return crate::script_expr::body_space_point(
                self.position,
                Some(direction_for_angles(self.movement.yaw, 0)),
                model_point,
            );
        }
        if let Some(frame) = self.spatial_frame.as_ref() {
            if frame.is_retired(entity) {
                return None;
            }
            if frame.actor_alive(entity) {
                return frame.actor_bone_point(&self.graphs, entity, bone, local);
            }
        }
        if bone != 0 || !valid_entity(entity) {
            return None;
        }
        let origin = self.authored_position(entity)?;
        crate::script_expr::body_space_point(origin, self.authored_forward(entity), local)
    }

    pub(super) fn world_entity_velocity(&self, entity: u32) -> crate::script_expr::VelocityQuery {
        use crate::script_expr::VelocityQuery;
        if entity == 0 {
            return VelocityQuery::Unbound;
        }
        if entity == self.entity {
            return VelocityQuery::Present(self.movement.velocity);
        }
        if let Some(source) = self
            .death_source
            .as_ref()
            .filter(|source| source.target.target == entity)
        {
            return VelocityQuery::Present(source.velocity);
        }
        if let Some(velocity) = self
            .spatial_frame
            .as_deref()
            .and_then(|frame| frame.actor_velocity(entity))
        {
            return VelocityQuery::Present(velocity);
        }
        self.deadeye_scene
            .targets
            .iter()
            .find(|target| target.entity == entity)
            .and_then(|target| target.velocity)
            .map_or(VelocityQuery::Unavailable, VelocityQuery::Present)
    }

    pub(super) fn world_contact_volume_targets(
        &self,
        site: Site,
        volume: crate::script_init::ContactVolume,
    ) -> Option<Vec<crate::script_init::ContactTarget>> {
        if !self.is_player_site(site)
            || self.vitals.death().is_some()
            || self.movement.frame != Some(volume.source_frame)
        {
            return None;
        }
        let category = self.graphs.static_ray_category(volume.profile)?;
        let yaw = self.movement.yaw;
        let right = direction_for_angles(yaw + 16384, 0);
        let forward = direction_for_angles(yaw, self.movement.pitch);
        let [x, y, z] = volume.offset;
        let vertical = [0.0, y, 0.0];
        let centre = std::array::from_fn(|axis| {
            self.movement.position[axis] + x * right[axis] + vertical[axis] + z * forward[axis]
        });
        self.spatial_frame.as_deref()?.hostile_contact_targets(
            site.entity,
            centre,
            volume.sight_origin,
            volume.radius,
            category,
        )
    }

    pub(super) fn world_body_scale(
        &self,
        site: Site,
        target: u32,
        override_value: &Value,
    ) -> Option<f64> {
        if !self.is_player_site(site) {
            return None;
        }
        let known_target = target == self.entity
            || self.spatial_frame.is_some()
            || self.pet_positions.contains_key(&target);
        if !known_target {
            return None;
        }
        crate::entity_script_host::EntityScriptHost::resolve_body_scale(override_value, true)
    }

    pub(super) fn world_total_health(
        &self,
        site: Site,
        entity: u32,
    ) -> crate::script_expr::HealthQuery {
        use crate::script_expr::HealthQuery;
        if !self.is_player_site(site) {
            return HealthQuery::Unavailable;
        }
        crate::entity_script_host::EntityScriptHost::resolve_total_health(
            self.entity,
            self.vitals.total(),
            entity,
            |other| {
                if let Some(health) = self
                    .spatial_frame
                    .as_deref()
                    .and_then(|frame| frame.actor_health(other, None, false))
                {
                    return Some(health);
                }
                if let Some(&(_, health)) = self.pet_positions.get(&other) {
                    return Some(health);
                }
                self.deadeye_scene
                    .health
                    .as_ref()
                    .and_then(|health| health.get(&other).copied())
                    .or_else(|| {
                        self.deadeye_scene
                            .targets
                            .iter()
                            .find(|target| target.entity == other)
                            .map(|target| target.health)
                    })
                    .or_else(|| {
                        self.spatial_frame
                            .as_deref()
                            .map(|frame| frame.actor_health(other, None, false).unwrap_or(0.0))
                    })
            },
        )
    }

    pub(super) fn world_entity_health(
        &self,
        site: Site,
        entity: u32,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        if entity == self.entity {
            return self.body_health(site, kind, maximum);
        }
        if !self.is_player_site(site) {
            return None;
        }
        if let Some(health) = self
            .spatial_frame
            .as_deref()
            .and_then(|frame| frame.actor_health(entity, kind, maximum))
        {
            return Some(health);
        }
        if let Some(&(_, health)) = self.pet_positions.get(&entity) {
            return Some(health);
        }
        if kind.is_none()
            && !maximum
            && (self.deadeye_scene.collision.is_some() || !self.deadeye_scene.targets.is_empty())
        {
            return Some(
                self.deadeye_scene
                    .targets
                    .iter()
                    .find(|target| target.entity == entity)
                    .map_or(0.0, |target| target.health),
            );
        }
        if let Some(frame) = self.spatial_frame.as_deref() {
            return Some(frame.actor_health(entity, kind, maximum).unwrap_or(0.0));
        }
        None
    }

    pub(super) fn world_shockwave_targets(&self, site: Site, reach: f64) -> Option<Vec<u32>> {
        if !self.is_player_site(site) {
            return None;
        }
        let frame = self.spatial_frame.as_deref()?;
        let radius = if reach.is_finite() && reach > 0.0 {
            reach
        } else {
            8.0
        };
        let origin = self.position;
        let my_team = u8::try_from((self.body_filter >> 23) & 31)
            .ok()
            .filter(|&bits| bits > 0)
            .map(|bits| bits.trailing_zeros() as u8);
        let mut out = Vec::new();
        for c in frame.candidates() {
            if c.entity == self.entity {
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

    pub(super) fn world_has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity != self.entity {
            if let Some(source) = self
                .death_source
                .as_ref()
                .filter(|source| source.target.target == entity)
            {
                return source.target.tags.presence(tag);
            }
            if let Some(present) = self
                .sighting_source
                .filter(|source| source.entity == entity)
                .and_then(|source| {
                    let index = SIGHTING_TAGS.iter().position(|&known| known == tag)?;
                    source.tags[index]
                })
                .or_else(|| {
                    self.deadeye_scene
                        .view_subjects
                        .get(&entity)
                        .and_then(|subject| subject.tags.presence(tag))
                })
            {
                return Some(present);
            }
            if let Some(entities) = self.room_entities() {
                if let Some(facts) = entities.get(&entity) {
                    return facts.tags.presence(tag);
                }
            }
            if self.spawned_possessables.contains_key(&entity)
                || self.pet_positions.contains_key(&entity)
                || entity >= 0xc008_0000
            {
                return Some(false);
            }
            return None;
        }
        if let Some(present) = self.target_tag_effects.presence(tag) {
            return Some(present);
        }
        Some(self.target_tags.as_ref()?.contains(&tag))
    }

    pub(super) fn world_targets_with_tag(
        &self,
        site: Site,
        tag: u64,
        excluded: u64,
    ) -> Option<Vec<u32>> {
        if !self.is_player_site(site) {
            return None;
        }
        let Some(entities) = self.room_entities() else {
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
        Some(matches)
    }

    pub(super) fn world_participant_targets(&self, site: Site, filter: &Json) -> Option<Vec<u32>> {
        if !self.is_player_site(site) {
            return None;
        }
        let Some(frame) = self.spatial_frame.as_deref() else {
            return Some(Vec::new());
        };
        let own_team = crate::match_scene::team_from_spawn_filter(self.body_filter);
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
                        .and_then(crate::accounts::parse_guid)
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
                    candidate.entity != self.entity
                        && (own_team.is_none() || candidate.team != own_team)
                }
                _ => true,
            };
            if !team_ok {
                continue;
            }
            if (any_mask | all_mask | exclude_mask) != 0 {
                let flags = self
                    .entity_filter_flags(site, candidate.entity)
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
                    .any(|&tag| self.has_target_tag(site, candidate.entity, tag) == Some(true))
            {
                continue;
            }
            if !all_tags.is_empty()
                && !all_tags
                    .iter()
                    .all(|&tag| self.has_target_tag(site, candidate.entity, tag) == Some(true))
            {
                continue;
            }
            if exclude_tags
                .iter()
                .any(|&tag| self.has_target_tag(site, candidate.entity, tag) == Some(true))
            {
                continue;
            }
            matches.push(candidate.entity);
        }
        Some(matches)
    }

    pub(super) fn world_select_landing(&self, site: Site) -> crate::script_init::LandingSelection {
        use crate::script_init::LandingSelection;
        if !self.is_player_site(site) {
            return LandingSelection::Unhandled;
        }
        let Some(frame) = self.spatial_frame.as_deref() else {
            return LandingSelection::Point(self.position);
        };
        let origin = self.eye_position.unwrap_or([
            self.position[0],
            self.position[1] + 1.5,
            self.position[2],
        ]);
        let raw_dir = direction_for_angles(self.movement.yaw, self.movement.pitch);
        let dir = if raw_dir[1] > -0.08 {
            let hlen = raw_dir[0].hypot(raw_dir[2]).max(1e-4);
            [raw_dir[0] / hlen * 0.995, -0.095, raw_dir[2] / hlen * 0.995]
        } else {
            raw_dir
        };
        let reach = if self.movement.air_ticks == 0 {
            8.5
        } else {
            22.0
        };
        let vm_frame = self.movement.frame.unwrap_or(0);
        let probe = match frame.ray_cast(site, vm_frame, origin, dir, reach).flatten() {
            Some(hit) => [
                hit.point[0] + hit.normal[0] * 0.35,
                hit.point[1] + hit.normal[1] * 0.35,
                hit.point[2] + hit.normal[2] * 0.35,
            ],
            None => crate::static_ray::along(origin, dir, reach),
        };
        // Snap onto walkable ground directly beneath the aimed probe point.
        let down_origin = [probe[0], probe[1] + 1.5, probe[2]];
        if let Some(floor) = frame
            .ray_cast(site, vm_frame, down_origin, [0.0, -1.0, 0.0], 25.0)
            .flatten()
        {
            return LandingSelection::Point(floor.point);
        }
        LandingSelection::Point(probe)
    }

    pub(super) fn world_tracked_targets(
        &mut self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        Some(
            self.swept_tracked_targets(site, origin, offset, None, false, radius, false, filter)?
                .into_iter()
                .map(|sample| sample.entity)
                .collect(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn world_swept_tracked_targets(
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
        if !self.is_player_site(site) || !radius.is_finite() || radius <= 0.0 {
            return None;
        }
        let (base_pos, yaw_raw) = if origin == 0 {
            ([0.0; 3], 0)
        } else if origin == self.entity {
            (self.position, self.movement.yaw)
        } else if let Some((pos, angles)) = self
            .spatial_frame
            .as_deref()
            .and_then(|frame| frame.actor_pose(origin))
        {
            (pos, angles[0])
        } else {
            (self.authored_position(origin)?, 0)
        };
        let frame = self.spatial_frame.as_deref()?;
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
        let own_team = crate::match_scene::team_from_spawn_filter(self.body_filter);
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
                    candidate.entity != self.entity
                        && (own_team.is_none() || candidate.team != own_team)
                }
                _ => candidate.entity != self.entity,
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
                .map(|(distance, entity)| crate::script_init::TrackedTarget {
                    entity,
                    surface_distance: Some(distance),
                })
                .collect(),
        )
    }

    pub(super) fn world_generic_beam_contact(
        &self,
        site: Site,
        origin: Option<[f64; 3]>,
        direction: Option<[f64; 3]>,
        length: Option<f64>,
        radius: f64,
        filter: &Json,
    ) -> Option<crate::script_init::GenericBeamContact> {
        if !self.is_player_site(site) {
            return None;
        }
        let Some(frame) = self.spatial_frame.as_deref() else {
            return Some(crate::script_init::GenericBeamContact::default());
        };
        let Some(origin) = origin.or(self.eye_position) else {
            return Some(crate::script_init::GenericBeamContact::default());
        };
        let direction = direction
            .and_then(|d| {
                let len = d[0].hypot(d[1]).hypot(d[2]);
                (len > 1e-6).then(|| d.map(|a| a / len))
            })
            .unwrap_or_else(|| direction_for_angles(self.movement.yaw, self.movement.pitch));
        let reach = length.filter(|l| l.is_finite() && *l > 0.0).unwrap_or(15.0);
        let radius = if radius.is_finite() && radius > 0.0 {
            radius
        } else {
            0.0
        };
        let own_team = crate::match_scene::team_from_spawn_filter(self.body_filter);
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let filter_mask = filter.get("m_4EA686DB").and_then(Json::as_u64).unwrap_or(0);
        let candidates: Vec<u32> = frame
            .candidates()
            .iter()
            .filter(|c| c.entity != self.entity)
            .filter(|c| match (team_mode, hostile_flag) {
                (1, 0) => own_team.is_some() && c.team == own_team,
                (2, _) | (_, 1) => own_team.is_none() || c.team != own_team,
                // Retail damage beams (Zarya 0241, Symmetra 157C, Echo 1FBD) set
                // `m_4EA686DB = 20` (0x14) with `(team_mode=0, hostile_flag=0)`:
                // exclude same-team allies so teammates do not occlude enemy hits.
                (0, 0) if filter_mask == 20 => own_team.is_none() || c.team != own_team,
                _ => true,
            })
            .map(|c| c.entity)
            .collect();
        let vm_frame = self.movement.frame.unwrap_or(0);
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
                Some(crate::script_init::GenericBeamContact {
                    entity: Some(actor.entity),
                    hit: true,
                    point: Some(crate::static_ray::along(origin, direction, actor.distance)),
                    normal: Some(actor.normal),
                    distance: Some(actor.distance),
                })
            }
            (Some(actor), None) => Some(crate::script_init::GenericBeamContact {
                entity: Some(actor.entity),
                hit: true,
                point: Some(crate::static_ray::along(origin, direction, actor.distance)),
                normal: Some(actor.normal),
                distance: Some(actor.distance),
            }),
            (_, Some(world)) => Some(crate::script_init::GenericBeamContact {
                entity: None,
                hit: true,
                point: Some(world.point),
                normal: Some(world.normal),
                distance: Some(world.distance),
            }),
            (None, None) => Some(crate::script_init::GenericBeamContact {
                entity: None,
                hit: false,
                point: Some(crate::static_ray::along(origin, direction, reach)),
                normal: None,
                distance: Some(reach),
            }),
        }
    }

    pub(super) fn world_summoner_beam_contact(
        &self,
        site: Site,
    ) -> Option<crate::script_init::BeamContact> {
        if !self.is_player_site(site) {
            return None;
        }
        let (Some(frame), Some(origin)) = (self.spatial_frame.as_deref(), self.eye_position) else {
            return Some(crate::script_init::BeamContact::default());
        };
        let direction = direction_for_angles(self.movement.yaw, self.movement.pitch);
        let candidates: Vec<u32> = frame
            .candidates()
            .iter()
            .map(|c| c.entity)
            .filter(|&e| e != self.entity)
            .collect();
        let vm_frame = self.movement.frame.unwrap_or(0);
        if let Some(Some(hit)) =
            frame.actor_ray_cast(site, vm_frame, origin, direction, 12.0, &candidates)
        {
            return Some(crate::script_init::BeamContact {
                entity: Some(hit.entity),
                hit: true,
            });
        }
        Some(crate::script_init::BeamContact::default())
    }

    pub(super) fn world_witch_staff_targets(&self, site: Site, radius: f64) -> Option<Vec<u32>> {
        if !self.is_player_site(site) {
            return None;
        }
        let Some(frame) = self.spatial_frame.as_deref() else {
            return Some(Vec::new());
        };
        let own_team = crate::match_scene::team_from_spawn_filter(self.body_filter);
        let max_sq = radius * radius;
        let targets = frame
            .candidates()
            .iter()
            .filter(|c| c.entity != self.entity && own_team.is_some() && c.team == own_team)
            .filter(|c| {
                let dx = c.position[0] - self.position[0];
                let dy = c.position[1] - self.position[1];
                let dz = c.position[2] - self.position[2];
                dx * dx + dy * dy + dz * dz <= max_sq
            })
            .map(|c| c.entity)
            .collect();
        Some(targets)
    }

    pub(super) fn world_entity_filter_flags(&self, site: Site, entity: u32) -> Option<u64> {
        if !self.is_player_site(site) {
            return None;
        }
        if entity == self.entity {
            Some(self.own_filter_flags() | crate::game_combat::DAMAGEABLE_BODY_MASK)
        } else {
            self.sighting_source
                .filter(|source| source.entity == entity)
                .and_then(|source| source.filter_flags)
                .or_else(|| {
                    self.death_source
                        .as_ref()
                        .filter(|source| source.target.target == entity)
                        .and_then(|source| source.target.filter_flags)
                })
                .or_else(|| self.spatial_frame.as_deref()?.actor_filter_flags(entity))
        }
    }

    pub(super) fn world_scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        if self.is_player_site(site) {
            if let Some(policy) =
                crate::entity_script_host::EntityScriptHost::decode_scene_filter_policy(
                    filter,
                    self.spatial_frame.is_some(),
                )
            {
                return Some(policy);
            }
        }
        let source = self.death_source.as_ref()?;
        self.settled_scene_filter_policy(site, filter, &source.target)
    }

    pub(super) fn world_entities_hostile(
        &self,
        site: Site,
        source: u32,
        target: u32,
        _option: bool,
    ) -> Option<bool> {
        if !self.is_player_site(site) {
            return None;
        }
        if !valid_entity(source) || !valid_entity(target) || source == target {
            return Some(false);
        }
        let left = self.entity_filter_flags(site, source);
        let right = self.entity_filter_flags(site, target);
        if let (Some(left), Some(right)) = (left, right) {
            if let Some(hostile) = crate::pve_encounter::host::ordinary_hostility(left, right) {
                return Some(hostile);
            }
        }
        let team_of = |ent: u32| -> Option<u8> {
            if ent == self.entity {
                return crate::match_scene::team_from_spawn_filter(self.body_filter);
            }
            self.spatial_frame
                .as_deref()?
                .candidates()
                .iter()
                .find(|c| c.entity == ent)
                .and_then(|c| c.team)
        };
        if let (Some(a), Some(b)) = (team_of(source), team_of(target)) {
            return Some(a != b);
        }
        self.spatial_frame.is_some().then_some(false)
    }
}

#[allow(clippy::too_many_arguments, clippy::needless_pass_by_ref_mut)]
impl BodyWorld {
    pub(crate) fn execute_recall(&mut self, site: Site, frame: u32) -> Option<[f64; 3]> {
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

    pub(crate) fn set_ball_roll_state(&mut self, site: Site, active: bool, max_speed: f64) -> bool {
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

    pub(crate) fn play_script(
        &mut self,
        site: Site,
        target: u32,
        request: crate::script_init::PlayScript,
    ) -> bool {
        self.world_play_script(site, target, request)
    }

    pub(crate) fn admits_generic_player_runtime(&self, site: Site) -> bool {
        self.is_player_site(site)
    }

    pub(crate) fn entity_knockback_scale(&self, _site: Site, entity: u32) -> f64 {
        if entity == self.entity && crate::game_heroes::hero_slug(self.hero) == Some("reinhardt") {
            0.7
        } else {
            1.0
        }
    }

    pub(crate) fn accepts_client_self_message(&self, site: Site, topic: u64) -> bool {
        self.is_player_site(site) && !self.graphs.has_server_message_receiver(topic)
    }

    pub(crate) fn witch_staff_targets(&self, site: Site, radius: f64) -> Option<Vec<u32>> {
        self.world_witch_staff_targets(site, radius)
    }

    pub(crate) fn set_witch_staff_effect(
        &mut self,
        site: Site,
        _effect: Option<(u32, f64)>,
    ) -> bool {
        self.is_player_site(site)
    }

    pub(crate) fn set_target_tag_effect(
        &mut self,
        site: Site,
        effect: TargetTagEffect,
        active: bool,
    ) -> bool {
        if !self.is_player_site(site) || effect.entity != self.entity {
            return false;
        }
        self.target_tag_effects.apply(effect, active)
    }

    pub(crate) fn entity_filter_flags(&self, site: Site, entity: u32) -> Option<u64> {
        self.world_entity_filter_flags(site, entity)
    }

    pub(crate) fn scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        self.world_scene_filter_policy(site, filter)
    }

    pub(crate) fn settled_scene_filter_policy(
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

    pub(crate) fn entities_hostile(
        &self,
        site: Site,
        source: u32,
        target: u32,
        _option: bool,
    ) -> Option<bool> {
        self.world_entities_hostile(site, source, target, _option)
    }

    pub(crate) fn settled_entities_hostile(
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

    pub(crate) fn body_on_fire(&mut self, site: Site, entity: u32) -> Option<OnFire> {
        self.related_entity(site, EntityRelation::CurrentPossessor, entity)
            .map(|_| OnFire::Active(self.controller_on_fire))
    }

    pub(crate) fn related_entity(
        &mut self,
        site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        self.world_related_entity(site, relation, entity)
    }

    pub(crate) fn native(&mut self, site: Site, config: &Json) -> Option<Value> {
        self.world_native(site, config)
    }
}
