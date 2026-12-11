use super::*;

pub(crate) fn hardpoint_position_fallback(
    graphs: &crate::script_graph::GraphStore,
    definition: u64,
    hardpoint: u64,
    position: Vec3,
) -> Option<Vec3> {
    let body = graphs
        .bodies()
        .get(&definition)
        .or_else(|| graphs.entity_body(definition))?;
    ((hardpoint == 0 || !body.has_model_hardpoints())
        && position.iter().all(|axis| axis.is_finite()))
    .then_some(position)
}

impl RoomSpatialFrame {
    pub(crate) fn is_retired(&self, wire: u32) -> bool {
        self.retired.contains(&wire)
    }

    pub(crate) fn dead_position(&self, wire: u32) -> Option<Vec3> {
        self.dead_positions.get(&wire).copied()
    }

    pub(crate) fn body_generation(&self, wire: u32) -> Option<u64> {
        Some(self.script_targets.get(&wire)?.entity.to_bits())
    }

    pub(crate) fn candidates(&self) -> &[SpatialCandidate] {
        &self.candidates
    }

    pub(crate) fn empty_view_targets(
        &self,
        query: &crate::script_init::ViewTargetQuery<'_>,
    ) -> Option<Vec<u32>> {
        self.actor_sample(query.source)?;
        (query.limit == 0
            || self
                .candidates
                .iter()
                .all(|c| c.entity == query.source || self.actor_sample(c.entity).is_none()))
        .then(Vec::new)
    }

    pub(crate) fn actor_pose(&self, entity: u32) -> Option<(Vec3, [i32; 2])> {
        let target = self.script_targets.get(&entity)?;
        Some((target.position, target.angles))
    }

    pub(crate) fn actor_bone_point(
        &self,
        graphs: &crate::script_graph::GraphStore,
        entity: u32,
        bone: u64,
        local: Vec3,
    ) -> Option<Vec3> {
        let target = self.script_targets.get(&entity)?;
        let model_point = if bone == 0 {
            local
        } else {
            let (body, skin) = target.model?;
            graphs.bone_reference_point(body, skin, bone, local)?
        };
        let forward = crate::game_hitscan::direction_for_angles(target.angles[0], 0);
        crate::script_expr::body_space_point(target.position, Some(forward), model_point)
    }

    pub(crate) fn actor_hardpoint_frame(
        &self,
        graphs: &crate::script_graph::GraphStore,
        entity: u32,
        hardpoint: u64,
    ) -> Option<[f64; 16]> {
        let target = self.script_targets.get(&entity)?;
        let (body, skin) = target.model?;
        let model = graphs
            .bodies()
            .get(&body)
            .or_else(|| graphs.entity_body(body))?
            .model_geometry(skin)?;
        // native 1AFCD30 falls back to actor frame for zero/unknown hardpoint keys;
        // known points without exported reference frames remain unavailable
        let local = if hardpoint == 0 || !model.contains(&hardpoint) {
            crate::script_expr::IDENTITY_FRAME
        } else {
            model.reference_frame(hardpoint)?
        };
        crate::script_expr::body_space_frame(
            target.position,
            Some(crate::game_hitscan::direction_for_angles(
                target.angles[0],
                0,
            )),
            local,
        )
    }

    pub(crate) fn actor_hardpoint_fallback_position(
        &self,
        graphs: &crate::script_graph::GraphStore,
        entity: u32,
        hardpoint: u64,
    ) -> Option<Vec3> {
        if self.is_retired(entity) {
            return None;
        }
        let target = self.script_targets.get(&entity)?;
        let (definition, _) = target.model?;
        hardpoint_position_fallback(graphs, definition, hardpoint, target.position)
    }

    pub(crate) fn actor_hardpoint_position(
        &self,
        graphs: &crate::script_graph::GraphStore,
        entity: u32,
        hardpoint: u64,
    ) -> Option<Vec3> {
        let target = self.script_targets.get(&entity)?;
        let model = target.model.and_then(|(body, skin)| {
            graphs
                .bodies()
                .get(&body)
                .or_else(|| graphs.entity_body(body))?
                .model_geometry(skin)
        });
        if let Some(local) = model.and_then(|m| m.reference_position(hardpoint)) {
            let forward = crate::game_hitscan::direction_for_angles(target.angles[0], 0);
            return crate::script_expr::body_space_point(target.position, Some(forward), local);
        }
        target.eye_position.or_else(|| {
            let pose = self.measured_actor_pose(entity)?;
            Some([pose.feet[0], pose.feet[1] + pose.eye, pose.feet[2]])
        })
    }

    pub(crate) fn actor_velocity(&self, entity: u32) -> Option<Vec3> {
        Some(self.script_targets.get(&entity)?.velocity)
    }

    pub(crate) fn actor_variable(&self, entity: u32, id: u32) -> Option<crate::script_wire::Value> {
        let target = self.script_targets.get(&entity)?;
        target
            .script_state
            .read(id)
            .or(Some(crate::script_wire::Value::Null))
    }

    pub(crate) fn actor_alive(&self, entity: u32) -> bool {
        self.script_targets.contains_key(&entity)
    }

    #[cfg(test)]
    pub(crate) fn actor_script_states(
        &self,
    ) -> impl Iterator<Item = (u32, &crate::script_entity_state::EntityScriptState)> {
        self.script_targets
            .iter()
            .map(|(&wire, target)| (wire, &target.script_state))
    }

    pub(crate) fn is_unowned_body(&self, entity: u32) -> bool {
        self.player_wires.values().any(|&wire| wire == entity)
            || self
                .script_targets
                .get(&entity)
                .is_some_and(|target| target.candidate_index.is_some())
    }

    pub(crate) fn measured_actor_pose(&self, entity: u32) -> Option<TargetPose> {
        self.actor_capsules.as_ref()?.get(&entity).copied()
    }

    pub(crate) fn actor_target_pose(&self, entity: u32, position: Vec3) -> TargetPose {
        self.measured_actor_pose(entity).unwrap_or(TargetPose {
            feet: position,
            height: 1.8,
            radius: 0.4,
            eye: 1.5,
        })
    }

    pub(crate) fn aim_point_visible(&self, origin: Vec3, target: TargetPose) -> bool {
        let [bottom, top] = target.segment();
        let delta = [
            target.feet[0] - origin[0],
            (target.feet[1] + target.eye).min(top[1]) - origin[1],
            target.feet[2] - origin[2],
        ];
        let length = crate::static_ray::norm(delta);
        if length <= 1e-9 {
            return true;
        }
        let direction = delta.map(|axis| axis / length);
        let Some(reach) = crate::static_ray::capsule_entry_distance(
            origin,
            direction,
            length,
            bottom,
            top,
            target.radius,
        ) else {
            return false;
        };
        reach <= 1e-9
            || self
                .ground
                .checked_cast_ray_with_breakables(
                    origin,
                    direction,
                    reach,
                    self.terrain_category(),
                    self.breakables.as_deref(),
                )
                .is_some_and(|hit| hit.is_none_or(|hit| hit.distance + 1e-9 >= reach))
    }

    pub(crate) fn target_aim_direction(&self, origin: Vec3, entity: u32) -> Option<Vec3> {
        let (candidate, _) = self.actor_sample(entity)?;
        let target = self.actor_target_pose(entity, candidate.position);
        let [_, top] = target.segment();
        let delta = [
            target.feet[0] - origin[0],
            (target.feet[1] + target.eye).min(top[1]) - origin[1],
            target.feet[2] - origin[2],
        ];
        let distance = crate::static_ray::norm(delta);
        (distance > 0.0 && self.aim_point_visible(origin, target))
            .then(|| delta.map(|axis| axis / distance))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn cone_targets(
        &self,
        source: u32,
        origin: Vec3,
        forward: Vec3,
        radius: f64,
        angle: f64,
        cylinder_radius: f64,
        visible: bool,
        relation: u64,
    ) -> Option<Vec<u32>> {
        let own_team = self.actor_sample(source)?.0.team;
        let check_cone = angle < 359.999;
        // Retail `m_A30B383E` is already authored as a half-angle in degrees
        // (e.g. Winston Tesla Cannon = 40 deg each side = 80 deg total cone;
        // Moira Biotic Grasp RMB = 0 deg with `m_16BDE607` lock-on cylinder radius).
        let half_angle_rad = angle.to_radians();
        let cyl = if cylinder_radius.is_finite() && cylinder_radius > 0.0 {
            cylinder_radius
        } else {
            0.0
        };
        let mut matches = Vec::new();
        for candidate in &self.candidates {
            let team_ok = match relation {
                1 => own_team.is_some() && candidate.team == own_team,
                2 => {
                    candidate.entity != source && (own_team.is_none() || candidate.team != own_team)
                }
                _ => candidate.entity != source,
            };
            if !team_ok {
                continue;
            }
            let target = self.actor_target_pose(candidate.entity, candidate.position);
            let [bottom, top] = target.segment();
            let centre_y = 0.5 * (bottom[1] + top[1]);
            let delta = [
                target.feet[0] - origin[0],
                centre_y - origin[1],
                target.feet[2] - origin[2],
            ];
            let distance = crate::static_ray::norm(delta);
            if distance <= 1e-6 || distance > radius + target.radius {
                continue;
            }
            let mut angular_error = distance;
            if check_cone {
                let projection: f64 = delta.iter().zip(forward).map(|(a, b)| a * b).sum();
                if projection <= 0.0 {
                    continue;
                }
                let perp_sq = (distance * distance - projection * projection).max(0.0);
                let allowed_radius =
                    target.radius + cyl + projection * half_angle_rad.tan().max(0.0);
                if perp_sq > allowed_radius * allowed_radius {
                    continue;
                }
                // For directional targeting cones (Tactical Visor, Moira RMB, Mercy beam),
                // rank targets closest to the aim axis first, breaking ties by 3D distance.
                angular_error = 1.0 - (projection / distance).clamp(-1.0, 1.0);
            }
            if visible && !self.aim_point_visible(origin, target) {
                continue;
            }
            matches.push((angular_error, distance, candidate.entity));
        }
        matches.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| a.1.total_cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        Some(matches.into_iter().map(|(_, _, entity)| entity).collect())
    }

    pub(crate) fn actor_eye_position(&self, entity: u32) -> Option<Vec3> {
        self.actor_sample(entity)?.1.eye_position
    }

    pub(crate) fn actor_controller(&self, body: u32) -> Option<u32> {
        Some(self.actor_sample(body)?.1.controller.unwrap_or(0))
    }

    pub(crate) fn actor_owner(&self, entity: u32) -> Option<u32> {
        if let Some(owner) = self
            .script_targets
            .get(&entity)
            .and_then(|target| target.pet_owner)
        {
            return Some(owner);
        }
        if self.is_unowned_body(entity) || self.is_retired(entity) {
            return Some(0);
        }
        self.actor_controller(entity)
    }

    pub(crate) fn actor_creator(&self, entity: u32) -> Option<u32> {
        self.script_targets
            .get(&entity)
            .and_then(|target| target.creator_body)
            .or_else(|| self.actor_owner(entity))
    }

    pub(crate) fn primary_possessor(&self, entity: u32) -> Option<u32> {
        if entity == 0 {
            return Some(0);
        }
        if self.player_wires.contains_key(&entity)
            || self
                .script_targets
                .values()
                .any(|actor| actor.controller == Some(entity))
        {
            return Some(entity);
        }
        let controller = self.script_targets.get(&entity)?.controller.unwrap_or(0);
        (controller == 0 || crate::script_expr::valid_entity(controller)).then_some(controller)
    }

    pub(crate) fn controller_body(&self, controller: u32) -> Option<u32> {
        self.player_wires.get(&controller).copied()
    }

    pub(crate) fn actor_filter_flags(&self, entity: u32) -> Option<u64> {
        let target = self.actor_sample(entity)?.1;
        Some(
            target.filter_flags?
                | if target.health {
                    DAMAGEABLE_BODY_MASK
                } else {
                    0
                },
        )
    }

    pub(crate) fn actor_health(
        &self,
        entity: u32,
        kind: Option<crate::vitals::PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        let amount = self
            .script_targets
            .get(&entity)?
            .health_snapshot?
            .amount(kind, maximum);
        (amount.is_finite() && amount >= 0.0).then_some(amount)
    }

    /// Opaque room-local identity from the same frozen actor admission as queries.
    pub(crate) fn actor_identity(&self, entity: u32) -> Option<u64> {
        Some(self.actor_sample(entity)?.1.entity.to_bits())
    }

    pub(in crate::game_combat) fn actor_sample(
        &self,
        entity: u32,
    ) -> Option<(&SpatialCandidate, &RoomScriptTarget)> {
        let target = self.script_targets.get(&entity)?;
        let candidate = self.candidates.get(target.candidate_index?)?;
        (candidate.entity == entity).then_some((candidate, target))
    }

    pub(crate) fn entity_facts(&self) -> Option<&BTreeMap<u32, RoomEntityFacts>> {
        self.entity_facts.as_ref()
    }

    pub(crate) fn voice_line_duration(&self, line: u64) -> Option<f64> {
        Some(self.actor_voice.as_deref()?.line_duration(line))
    }

    pub(crate) fn terrain_category(&self) -> u16 {
        crate::scene_assets::weapon_terrain_category(&self.ground)
    }

    pub(crate) fn line_clear(&self, origin: Vec3, target: Vec3) -> Option<bool> {
        self.ground.segment_clear_with_breakables(
            origin,
            target,
            self.terrain_category(),
            self.breakables.as_deref(),
        )
    }

    pub(crate) fn hostile_contact_targets(
        &self,
        source: u32,
        centre: Vec3,
        origin: Vec3,
        radius: f64,
        category: u16,
    ) -> Option<Vec<crate::script_init::ContactTarget>> {
        let source = self.actor_sample(source)?.0;
        let capsules = self.actor_capsules.as_ref()?;
        if !centre.into_iter().chain(origin).all(f64::is_finite)
            || !radius.is_finite()
            || radius <= 0.0
        {
            return None;
        }
        if let Some(breakables) = self.breakables.as_deref() {
            for placement in self
                .ground
                .breakables_in_sphere(centre, radius, Some(breakables))
            {
                breakables.mark_broken(placement);
            }
        }
        let mut targets = Vec::new();
        for candidate in &self.candidates {
            if candidate.entity == source.entity
                || source.team.is_some_and(|team| candidate.team == Some(team))
                || !self.script_targets.get(&candidate.entity)?.health
            {
                continue;
            }
            let pose = *capsules.get(&candidate.entity)?;
            let surface = HurtPose::from(pose).nearest_surface(centre, origin)?;
            if surface.distance > radius {
                continue;
            }
            if !surface
                .visible(|direction, reach| {
                    self.ground
                        .checked_cast_ray_with_breakables(
                            origin,
                            direction,
                            reach,
                            category,
                            self.breakables.as_deref(),
                        )
                        .map(|hit| hit.map(|hit| hit.distance))
                        .ok_or(())
                })
                .ok()?
            {
                continue;
            }
            if targets.len() == script_requests::MAX_BODY_SCRIPT_REQUESTS {
                return None;
            }
            targets.push(crate::script_init::ContactTarget {
                entity: candidate.entity,
                feet: pose.feet,
            });
        }
        Some(targets)
    }

    pub(crate) fn spray_placement(
        &self,
        origin: Vec3,
        direction: Vec3,
        reach: f64,
    ) -> Option<Option<crate::script_init::SprayPlacement>> {
        const SPRAY_SURFACE: u16 = 0x40;
        self.ground
            .checked_cast_ray_with_breakables(
                origin,
                direction,
                reach,
                SPRAY_SURFACE,
                self.breakables.as_deref(),
            )
            .map(|hit| {
                hit.map(|hit| crate::script_init::SprayPlacement {
                    direction: direction.map(|value| value as f32),
                    point: hit.point.map(|value| value as f32),
                    normal: hit.normal.map(|value| value as f32),
                    attachment: None,
                })
            })
    }

    pub(crate) fn ray_cast(
        &self,
        site: crate::script_init::Site,
        vm_frame: u32,
        origin: Vec3,
        direction: Vec3,
        max_distance: f64,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        self.profile_ray_cast(
            site,
            vm_frame,
            origin,
            direction,
            max_distance,
            self.terrain_category(),
        )
    }

    #[cfg(test)]
    pub(crate) fn hostile_sphere_candidates(
        &self,
        source: u32,
        centre: Vec3,
        radius: f64,
    ) -> Option<Vec<u32>> {
        if !radius.is_finite() || radius < 0.0 || !centre.into_iter().all(f64::is_finite) {
            return None;
        }
        let team = self.actor_sample(source)?.0.team;
        let poses = self.actor_capsules.as_ref()?;
        let mut result = Vec::new();
        for actor in &self.candidates {
            if actor.entity == source || team.is_some_and(|t| actor.team == Some(t)) {
                continue;
            }
            let capsule = poses.get(&actor.entity)?;
            let [a, b] = capsule.segment();
            if crate::static_ray::segment_distance(centre, a, b) <= radius + capsule.radius {
                result.push(actor.entity);
            }
        }
        Some(result)
    }

    pub(crate) fn profile_ray_cast(
        &self,
        site: crate::script_init::Site,
        vm_frame: u32,
        origin: Vec3,
        direction: Vec3,
        max_distance: f64,
        category: u16,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        #[cfg(not(any(test, feature = "inspector")))]
        let _ = (site, vm_frame);
        let result = self
            .ground
            .checked_cast_ray_with_breakables(
                origin,
                direction,
                max_distance,
                category,
                self.breakables.as_deref(),
            )
            .map(|hit| {
                hit.map(|hit| crate::script_expr::SpatialRayHit {
                    distance: hit.distance,
                    point: hit.point,
                    normal: hit.normal,
                })
            });
        #[cfg(any(test, feature = "inspector", feature = "test-support"))]
        {
            let (hit, end) = match result {
                Some(Some(hit)) => ("world", hit.point),
                Some(None) => (
                    "none",
                    crate::static_ray::along(origin, direction, max_distance),
                ),
                None => (
                    "unavailable",
                    crate::static_ray::along(origin, direction, max_distance),
                ),
            };
            self.record_script_ray(site, vm_frame, "script_static", [origin, end], (hit, None));
        }
        result
    }

    pub(crate) fn profiled_static_ray(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f64,
        category: u16,
    ) -> Option<Option<crate::script_expr::SpatialRayHit>> {
        self.ground
            .checked_cast_ray(origin, direction, max_distance, category)
            .map(|hit| {
                hit.map(|hit| crate::script_expr::SpatialRayHit {
                    distance: hit.distance,
                    point: hit.point,
                    normal: hit.normal,
                })
            })
    }

    pub(crate) fn actor_ray_cast(
        &self,
        site: crate::script_init::Site,
        vm_frame: u32,
        origin: Vec3,
        direction: Vec3,
        max_distance: f64,
        targets: &[u32],
    ) -> Option<Option<crate::script_expr::SpatialActorRayHit>> {
        self.actor_beam_cast(
            site,
            vm_frame,
            origin,
            direction,
            max_distance,
            0.0,
            targets,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn actor_beam_cast(
        &self,
        site: crate::script_init::Site,
        vm_frame: u32,
        origin: Vec3,
        direction: Vec3,
        max_distance: f64,
        beam_radius: f64,
        targets: &[u32],
    ) -> Option<Option<crate::script_expr::SpatialActorRayHit>> {
        #[cfg(not(any(test, feature = "inspector")))]
        let _ = (site, vm_frame);
        #[cfg(any(test, feature = "inspector", feature = "test-support"))]
        let mut occluding_point = None;
        let extra_radius = if beam_radius.is_finite() && beam_radius > 0.0 {
            beam_radius
        } else {
            0.0
        };
        // Keep availability and actor admission atomic: a partially checked
        // candidate list still returns unavailable, including in diagnostics.
        let result = (|| {
            let capsules = self.actor_capsules.as_ref()?;
            let wall = self.ground.checked_cast_ray_with_breakables(
                origin,
                direction,
                max_distance,
                self.terrain_category(),
                self.breakables.as_deref(),
            )?;
            let mut nearest: Option<crate::script_expr::SpatialActorRayHit> = None;
            for &entity in targets {
                let target = self.script_targets.get(&entity)?;
                let candidate = self.candidates.get(target.candidate_index?)?;
                let pose = capsules.get(&entity)?;
                if candidate.entity != entity
                    || candidate.position != pose.feet
                    || !pose.feet.into_iter().all(f64::is_finite)
                    || !pose.height.is_finite()
                    || pose.height < 0.0
                    || !pose.radius.is_finite()
                    || pose.radius <= 0.0
                {
                    return None;
                }
                let [bottom, top] = pose.segment();
                if !bottom.into_iter().chain(top).all(f64::is_finite) {
                    return None;
                }
                let Some(hit) = capsule_entry_hit(
                    origin,
                    direction,
                    max_distance,
                    bottom,
                    top,
                    pose.radius + extra_radius,
                ) else {
                    continue;
                };
                let distance = hit.distance;
                if wall.is_some_and(|wall| wall.distance < distance) {
                    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
                    {
                        occluding_point = wall.map(|wall| wall.point);
                    }
                    continue;
                }
                if nearest.as_ref().is_none_or(|hit| {
                    distance < hit.distance || (distance == hit.distance && entity < hit.entity)
                }) {
                    nearest = Some(crate::script_expr::SpatialActorRayHit {
                        entity,
                        distance,
                        normal: hit.normal,
                    });
                }
            }
            Some(nearest)
        })();
        #[cfg(any(test, feature = "inspector", feature = "test-support"))]
        {
            let (hit, end, target) = match result {
                Some(Some(hit)) => (
                    "actor",
                    crate::static_ray::along(origin, direction, hit.distance),
                    Some(hit.entity),
                ),
                Some(None) => match occluding_point {
                    Some(point) => ("world", point, None),
                    None => (
                        "none",
                        crate::static_ray::along(origin, direction, max_distance),
                        None,
                    ),
                },
                None => (
                    "unavailable",
                    crate::static_ray::along(origin, direction, max_distance),
                    None,
                ),
            };
            self.record_script_ray(site, vm_frame, "script_actor", [origin, end], (hit, target));
        }
        result
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub(in crate::game_combat) fn record_script_ray(
        &self,
        site: crate::script_init::Site,
        vm_frame: u32,
        kind: &'static str,
        [origin, end]: [Vec3; 2],
        (hit, target): (&'static str, Option<u32>),
    ) {
        if !origin.into_iter().chain(end).all(f64::is_finite) {
            return;
        }
        self.debug_rays.push(crate::game_debug::DebugRay {
            tick: self.captured_tick,
            source: site.entity,
            kind,
            origin,
            end,
            hit,
            target,
            critical: false,
            surface: None,
            script: Some(crate::game_debug::DebugScriptRay {
                graph: site.graph,
                instance: site.instance,
                node: site.node,
                vm_frame,
            }),
        });
    }
}
