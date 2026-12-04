use super::*;

#[derive(Clone, Default)]
pub(crate) struct DeadeyeScene {
    pub health: Option<std::collections::BTreeMap<u32, f64>>,
    pub targets: Vec<DeadeyeTarget>,
    pub collision: Option<Arc<CollisionScene>>,
    pub view_subjects: BTreeMap<u32, ViewSubject>,
}

#[derive(Clone)]
pub(crate) struct ViewSubject {
    pub position: Vec3,
    pub forward: Vec3,
    pub tags: crate::script_init::TargetTagSnapshot,
}

#[derive(Clone)]
pub(crate) struct DeadeyeTarget {
    pub velocity: Option<[f64; 3]>,
    pub script_state: crate::script_entity_state::EntityScriptState,
    pub entity: u32,
    pub pose: TargetPose,
    pub health: f64,
}

impl DeadeyeScene {
    pub(in super::super) fn shot_direction(&self, origin: Vec3, entity: u32) -> Option<Vec3> {
        let target = self
            .targets
            .iter()
            .find(|target| target.entity == entity)?
            .pose;
        let delta = target_delta(origin, target);
        let distance = norm(delta);
        (distance > 0.0 && self.aim_point_visible(origin, target))
            .then(|| delta.map(|axis| axis / distance))
    }

    pub(in super::super) fn aim_point_visible(&self, origin: Vec3, target: TargetPose) -> bool {
        let Some(collision) = &self.collision else {
            return true;
        };
        let [bottom, top] = target.segment();
        // Admission must use the same ray as the emitted auto-aim shot. The
        // nearest capsule point can be hidden below a balcony while the actual
        // aim point is exposed; it is not a valid proxy for this shot's path.
        let delta = target_delta(origin, target);
        let length = norm(delta);
        if length <= 1e-9 {
            return true;
        }
        let direction = delta.map(|axis| axis / length);
        let Some(reach) =
            capsule_entry_distance(origin, direction, length, bottom, top, target.radius)
        else {
            return false;
        };
        reach <= 1e-9
            || collision
                .cast_ray(
                    origin,
                    direction,
                    reach,
                    crate::scene_assets::weapon_terrain_category(collision),
                )
                .is_ok_and(|hit| hit.is_none_or(|hit| hit.distance + 1e-9 >= reach))
    }

    pub(in super::super) fn select(
        &self,
        origin: Vec3,
        forward: Vec3,
        radius: f64,
        angle: f64,
        visible: bool,
    ) -> Vec<u32> {
        let threshold = (angle * 0.5).to_radians().cos();
        let mut matches = Vec::new();
        for &DeadeyeTarget {
            entity,
            pose: target,
            ..
        } in &self.targets
        {
            let delta = target_delta(origin, target);
            let distance = norm(delta);
            let projection: f64 = delta.iter().zip(forward).map(|(a, b)| a * b).sum();
            if distance == 0.0 || distance > radius || projection < threshold * distance {
                continue;
            }
            if visible && !self.aim_point_visible(origin, target) {
                continue;
            }
            matches.push((distance, entity));
        }
        matches.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        matches.into_iter().map(|(_, entity)| entity).collect()
    }
}

pub(in super::super) fn target_delta(origin: Vec3, target: TargetPose) -> Vec3 {
    let [x, y, z] = target.feet;
    let [_, top] = target.segment();
    [
        x - origin[0],
        (y + target.eye).min(top[1]) - origin[1],
        z - origin[2],
    ]
}

impl BodyWorld {
    pub(in super::super) fn record_command_view(&mut self, frame: u32) {
        const HISTORY_FRAMES: usize = 64;
        if let Some(eye) = self.eye_position {
            if self.command_views.len() == HISTORY_FRAMES {
                self.command_views.pop_front();
            }
            self.command_views.push_back(CommandView {
                frame,
                eye,
                direction: direction_for_angles(self.movement.yaw, self.movement.pitch),
            });
        }
    }

    pub(super) fn is_server_only_site(&self, site: Site) -> bool {
        let Some(pos) = site.node else {
            return false;
        };
        self.graphs
            .graph(site.graph)
            .and_then(|graph| graph.node(pos))
            .is_some_and(|node| node.server_only)
    }

    pub(super) fn queue_velocity_change(
        &mut self,
        site: Site,
        frame: u32,
        change: VelocityChange,
    ) -> bool {
        if !change.valid()
            || self.vitals.death().is_some()
            || self.velocity_changes.len() >= MAX_INIT_WORK
        {
            return false;
        }
        let server_only = self.is_server_only_site(site);
        self.velocity_changes
            .push((frame.saturating_add(1), change, server_only));
        true
    }

    pub(in super::super) fn has_deadeye(&self) -> bool {
        self.hero == crate::game_heroes::CASSIDY
    }

    pub(in super::super) fn own_filter_flags(&self) -> u64 {
        let mut flags = self.body_filter;
        if is_junkenstein_mode(self.mode) {
            flags |= 1;
            if self.vitals.death().is_some() {
                flags |= 0x10;
            }
        }
        flags
    }

    pub(super) fn is_player_site(&self, site: Site) -> bool {
        site.entity == self.entity && valid_entity(self.entity)
    }

    pub(super) fn authored_pet_max_health(&self, graph_index: u32) -> Option<f64> {
        let graph = self.graphs.graph(graph_index)?;
        // Retail barrier graphs (0x0095 Rein, 0x0EE3 Brig, 0x1B55 Sigma) declare their
        // authored barrier max health via a literal assignment into var[587].
        // Note: `STU_12F5D52D` uses `m_143D4C5B` in retail 1.74 data.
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
            if node.class == "STUStatescriptActionSetVar"
                && node
                    .fields
                    .pointer("/m_out_Var/m_identifier")
                    .and_then(Json::as_u64)
                    == Some(587)
            {
                if let Some(v) = node
                    .fields
                    .pointer("/m_value/m_value")
                    .and_then(Json::as_f64)
                    .filter(|v| v.is_finite() && *v > 1.0)
                {
                    return Some(v);
                }
            }
        }
        None
    }
}
