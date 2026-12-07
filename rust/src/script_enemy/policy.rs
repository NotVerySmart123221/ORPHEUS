use crate::script_control::LEGACY_PROJECTILE_CONTROL;

use super::*;

impl EnemyScripts {
    pub(crate) fn apply_legacy_projectile_control(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        caller: Site,
    ) -> Result<bool, String> {
        if !LEGACY_PROJECTILE_CONTROL.matches_recipient_mode(binding.mode) {
            return Ok(true);
        }
        let admission = self.legacy_projectile_control_allowed(graphs, binding);
        // VM reaction delivery owns its own filtering. Queue it even if the
        // room's control admission fails or the recipient reports an error.
        self.queue_legacy_projectile_effect(binding, caller);
        admission
    }

    pub(crate) fn legacy_projectile_control_allowed(
        &self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
    ) -> Result<bool, String> {
        if !LEGACY_PROJECTILE_CONTROL
            .entry_admits(graphs, |variable| self.body.resolved_variable(0, variable))?
            || !LEGACY_PROJECTILE_CONTROL.stack_admits(&self.body, graphs)?
        {
            return Ok(false);
        }
        let filter = LEGACY_PROJECTILE_CONTROL.exclusion_filter(graphs)?;
        LEGACY_PROJECTILE_CONTROL
            .exclusions_admit(filter, |tag| self.body_has_target_tag(graphs, binding, tag))
    }

    /// Queue the compatibility wrapper before its hit entry.
    pub(crate) fn queue_legacy_projectile_effect(&mut self, binding: &EnemyBinding, caller: Site) {
        let Some((request, message)) = LEGACY_PROJECTILE_CONTROL.reaction(binding.mode, caller)
        else {
            return;
        };
        let graph = request.graph;
        self.messages.push_back(PairDelivery {
            target: binding.body,
            input: PairInput::PlayScript { caller, request },
        });
        self.messages.push_back(PairDelivery {
            target: binding.body,
            input: PairInput::Message {
                sender: caller.entity,
                message,
                parameters: Variables::new(),
                required_graph: Some(graph),
            },
        });
    }

    pub(crate) fn set_control_blocked(&mut self, blocked: bool) {
        self.control_records.control_blocked = blocked;
    }

    pub(crate) fn take_velocity_changes(&mut self) -> Vec<(u32, crate::mover::VelocityChange)> {
        std::mem::take(&mut self.control_records.velocity_changes)
    }

    pub(crate) fn clear_pending_script_motion(&mut self) {
        self.control_records.velocity_changes.clear();
        self.control_records.scripted_motion = None;
    }

    pub(crate) fn take_scripted_motion(
        &mut self,
        tick: u32,
    ) -> Option<script_init::ScriptedMotion> {
        if self
            .control_records
            .scripted_motion
            .is_some_and(|(frame, _)| frame <= tick)
        {
            return self
                .control_records
                .scripted_motion
                .take()
                .map(|(_, motion)| motion);
        }
        None
    }

    pub(crate) fn movement_speed_scale(&self, frame: u32) -> f64 {
        self.movement_modifiers
            .at(frame)
            .intent(crate::mover_modifiers::SPEED_SLOT, 1.0)
            .max(0.0)
    }

    pub(crate) fn character_collision(
        &self,
        frame: u32,
        settings: &crate::mover_settings::MoverSettings,
    ) -> bool {
        self.movement_modifiers
            .at(frame)
            .character_collision(settings)
    }

    fn refresh_movement_modifiers(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
        frame: u32,
    ) -> Result<(), String> {
        let empty = Variables::new();
        let mut world = EnemyWorld {
            retirement_requested: &mut self.retirement_requested,
            messages: &mut self.messages,
            target_tag_effects: &mut self.target_tag_effects,
            behavior_records: &mut self.behavior_records,
            control_records: &mut self.control_records,
            binding,
            graphs,
            vitals,
            body_variables: &empty,
            controller_variables: &self
                .controller
                .snapshot()
                .ok_or("enemy controller halted")?
                .variables,
        };
        let modifiers = self
            .body
            .movement_modifiers(&mut world)
            .map_err(|error| error.to_string())?
            .ok_or("enemy movement modifier projection is unsupported")?;
        self.movement_modifiers.track(frame, &modifiers);
        Ok(())
    }
    pub(crate) fn teardown(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
    ) -> Result<(), String> {
        let empty = Variables::new();
        {
            let other = &self
                .controller
                .snapshot()
                .ok_or("controller teardown halted")?
                .variables;
            let mut world = EnemyWorld {
                retirement_requested: &mut self.retirement_requested,
                messages: &mut self.messages,
                target_tag_effects: &mut self.target_tag_effects,
                behavior_records: &mut self.behavior_records,
                control_records: &mut self.control_records,
                binding,
                graphs,
                vitals: &mut *vitals,
                body_variables: &empty,
                controller_variables: other,
            };
            self.body
                .teardown(&mut world)
                .map_err(|error| error.to_string())?;
        }
        let other = &self
            .body
            .snapshot()
            .ok_or("body teardown halted")?
            .variables;
        let mut world = EnemyWorld {
            retirement_requested: &mut self.retirement_requested,
            messages: &mut self.messages,
            target_tag_effects: &mut self.target_tag_effects,
            behavior_records: &mut self.behavior_records,
            control_records: &mut self.control_records,
            binding,
            graphs,
            vitals: &mut *vitals,
            body_variables: other,
            controller_variables: &empty,
        };
        self.controller
            .teardown(&mut world)
            .map_err(|error| error.to_string())?;
        self.deliver_messages(graphs, binding, vitals)
    }
    pub(crate) fn take_scene_messages(&mut self) -> Vec<SceneMessage> {
        std::mem::take(&mut self.scene_messages)
    }

    #[cfg(test)]
    pub(crate) fn ai_control_setting(&self) -> Option<(f32, bool)> {
        self.control_records.ai_control_setting
    }

    pub(crate) fn take_script_requests(&mut self) -> Vec<crate::game_combat::RoomScriptRequest> {
        self.control_records.script_requests.take()
    }

    pub(crate) fn receive_room_message(
        &mut self,
        sender: u32,
        message: RoomMessage,
    ) -> Result<usize, InitFault> {
        self.body.queue_room_message_from(sender, message)
    }

    pub(crate) fn set_entity_variable(
        &mut self,
        variable: u32,
        value: Value,
    ) -> Result<(), InitFault> {
        self.body
            .set_entity_variable(variable, value, &mut crate::script_init::EmptyWorld)
    }

    pub(crate) fn take_scripted_damage(&mut self) -> Vec<EnemyDamage> {
        std::mem::take(&mut self.control_records.scripted_damage)
    }

    pub(crate) fn take_local_health_changes(&mut self) -> Vec<LocalHealthChange> {
        std::mem::take(&mut self.control_records.local_health_changes)
    }

    pub(crate) fn set_objective_route(&mut self, active: bool) {
        self.control_records.objective_route_active = Some(active);
    }
    pub(crate) fn boss_pause_active(&self) -> bool {
        self.body
            .snapshot()
            .is_some_and(script_init::Snapshot::boss_pause_active)
    }

    pub(crate) fn set_room_boss_pause(&mut self, active: bool) {
        self.control_records.room_boss_pause = active;
    }

    pub(crate) fn is_boss(&self) -> bool {
        self.is_boss
    }

    pub(crate) fn has_ally_heal_beam(&self) -> bool {
        self.has_ally_heal_beam
    }

    pub(crate) fn has_dual_beam_pursuit(&self) -> bool {
        self.has_dual_beam_pursuit
    }

    pub(crate) fn has_ranged_arc_only(&self) -> bool {
        !self.is_boss && self.has_grenade_volley
    }

    pub(crate) fn boss_intro_finished(&self) -> bool {
        let graphs = self.body.graph_store();
        self.body.snapshot().is_some_and(|body| {
            body.instances.values().any(|instance| {
                let has_intro = graphs.graph(instance.graph).is_some_and(|g| {
                    g.nodes
                        .iter()
                        .any(|n| crate::pve_encounter::voice::intro_cue(n).is_some())
                });
                has_intro
                    && instance.states.values().any(|state| {
                        matches!(state.kind, script_init::StateKind::Wait)
                            && state.activation != 0
                            && !state.active
                    })
            })
        })
    }

    pub(crate) fn boss_combat_handoff(&self, binding: &EnemyBinding) -> bool {
        if self.boss_intro_finished()
            || self.controller.snapshot().is_some_and(|controller| {
                controller.instances.values().any(|instance| {
                    instance.states.values().any(|state| {
                        matches!(state.kind, script_init::StateKind::AiFacing(_))
                            && state.activation != 0
                            && !state.active
                    })
                })
            })
        {
            return true;
        }
        if !binding
            .mode_variables
            .get(&8566)
            .is_some_and(crate::script_expr::truthy)
            || ![8520, 8521, 8522].into_iter().any(|id| {
                binding
                    .mode_variables
                    .get(&id)
                    .is_some_and(crate::script_expr::truthy)
            })
        {
            return false;
        }
        let graphs = self.body.graph_store();
        self.body.snapshot().is_some_and(|body| {
            !body.instances.values().any(|instance| {
                graphs.graph(instance.graph).is_some_and(|g| {
                    g.nodes
                        .iter()
                        .any(|n| crate::pve_encounter::voice::intro_cue(n).is_some())
                })
            }) && body.instances.values().any(|instance| {
                instance.states.values().any(|state| {
                    matches!(state.kind, script_init::StateKind::SameTeamContact { .. })
                        && state.active
                })
            })
        })
    }

    pub(crate) fn set_weapon_target(&mut self, target: Option<BossTarget>) {
        self.control_records.weapon_target = target;
    }

    pub(crate) fn caster_ready(&self) -> bool {
        !self.behavior_records.is_empty()
            && !self.boss_pause_active()
            && self.cinematic_aim().is_none()
            && self.facing_direction().is_none()
    }

    pub(crate) fn set_witch_target_distance(&mut self, distance: Option<f64>) {
        self.control_records.witch_target_distance = distance;
    }

    pub(crate) fn witch_staff_effect(&self) -> Option<(u32, f64)> {
        self.control_records
            .witch_staff_effect
            .filter(|&(target, _)| {
                self.control_records.witch_ally == Some(target)
                    && self.control_records.witch_target_distance.is_some()
            })
    }

    pub(crate) fn record_witch_staff_source(&mut self, body: u32, source: WitchStaffSource) {
        self.control_records
            .witch_staff_sources
            .insert(body, source);
    }

    pub(crate) fn sync_witch_staff(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
        detach: Option<(u32, u16)>,
        attach: Option<(u32, f64)>,
    ) -> Result<Option<u16>, String> {
        self.with_body_world(graphs, binding, vitals, |body, world| {
            if let Some((source, instance)) = detach {
                body.detach_witch_staff(instance, world)?;
                world
                    .control_records
                    .witch_staff_sources
                    .shift_remove(&source);
            }
            attach
                .map(|(source, amount)| body.attach_witch_staff(source, amount, world))
                .transpose()
        })
    }

    pub(crate) fn status_script(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
        op: crate::game_combat::status_scripts::StatusScriptOp<'_>,
    ) -> Result<Option<u16>, String> {
        // An NPC graph can deliver messages to its paired controller while
        // mounting the wrapper. Publish the pair and the vitals together.
        let mut scripts = self.clone();
        let mut health = vitals.clone();
        let outcome = scripts.with_body_world(graphs, binding, &mut health, |body, world| {
            op.run(body, world)
        })?;
        *self = scripts;
        *vitals = health;
        Ok(outcome)
    }

    fn with_body_world<T>(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
        run: impl FnOnce(&mut Component, &mut EnemyWorld<'_>) -> Result<T, InitFault>,
    ) -> Result<T, String> {
        let mut world = EnemyWorld {
            retirement_requested: &mut self.retirement_requested,
            messages: &mut self.messages,
            target_tag_effects: &mut self.target_tag_effects,
            behavior_records: &mut self.behavior_records,
            control_records: &mut self.control_records,
            binding,
            graphs,
            vitals,
            body_variables: &Variables::new(),
            controller_variables: &self
                .controller
                .snapshot()
                .ok_or("enemy controller halted")?
                .variables,
        };
        let instance = run(&mut self.body, &mut world).map_err(|error| error.to_string())?;
        let body = self.body.snapshot().ok_or("enemy body halted")?;
        if !body.initialization_complete() {
            return Err(format!("enemy body: {:?}", body.diagnostics));
        }
        self.deliver_messages(graphs, binding, vitals)?;
        Ok(instance)
    }

    pub(crate) fn publish_witch_targets(
        &mut self,
        frame: u32,
        enemy: Option<u32>,
        ally: Option<u32>,
    ) -> Result<(), script_init::InitFault> {
        self.control_records.weapon_target = enemy.map(|entity| BossTarget {
            entity,
            secondary: false,
        });
        self.control_records.witch_ally = ally;
        self.publish_weapon_targets(frame, [(0, 2299, enemy), (1, 7126, ally)])
    }

    pub(crate) fn summoner_reaches(&self) -> Option<[f64; 2]> {
        let controller = self
            .controller
            .snapshot()?
            .instances
            .values()
            .find(|i| i.variables.contains_key(&7198) && i.variables.contains_key(&4074))?;
        let [primary, secondary] = [7198, 4074].map(|id| {
            controller
                .variables
                .get(&id)
                .map(crate::script_expr::to_float)
        });
        let [Some(primary), Some(secondary)] = [primary, secondary] else {
            return None;
        };
        (primary.is_finite() && primary > 0.0 && secondary.is_finite() && secondary > 0.0)
            .then_some([primary, secondary])
    }

    pub(crate) fn summoner_beam_reach(&self) -> Option<f64> {
        let graphs = self.body.graph_store();
        let (&id, _) = self
            .body
            .snapshot()?
            .instances
            .iter()
            .find(|(_, instance)| {
                graphs.graph(instance.graph).is_some_and(|g| {
                    g.nodes.iter().any(|n| {
                        n.class == "STUStatescriptStateTrackRay" && !n.tracks_ground_contact()
                    })
                })
            })?;
        let variable = crate::script_expr::Variable {
            scope: crate::script_expr::Scope::Instance,
            id: 1648,
        };
        let reach = crate::script_expr::to_float(&self.body.resolved_variable(id, variable)?);
        (reach.is_finite() && reach > 0.0).then_some(reach)
    }

    pub(crate) fn set_summoner_rays(&mut self, rays: [BeamContact; 2]) {
        self.control_records.summoner_rays = rays;
    }

    pub(crate) fn publish_summoner_targets(
        &mut self,
        frame: u32,
        [primary, secondary]: [Option<u32>; 2],
        target: Option<BossTarget>,
    ) -> Result<(), script_init::InitFault> {
        self.control_records.summoner_targets = [primary, secondary];
        self.control_records.weapon_target = target;
        self.publish_weapon_targets(frame, [(0, 8066, primary), (1, 11652, secondary)])
    }

    fn publish_weapon_targets(
        &mut self,
        frame: u32,
        targets: [(i64, u32, Option<u32>); 2],
    ) -> Result<(), script_init::InitFault> {
        let graphs = self.controller.graph_store();
        let Some((id, updates)) = self.controller.snapshot().and_then(|snapshot| {
            let (&id, controller) = snapshot.instances.iter().find(|(_, i)| {
                graphs.graph(i.graph).is_some_and(|g| {
                    g.entries
                        .iter()
                        .filter_map(|&pos| g.node(pos?))
                        .any(|n| n.game_message_id() == Some(0x0240_0000_0000_0079))
                })
            })?;
            let updates = targets.map(|(slot, variable, target)| {
                let current = match controller.variables.get(&variable) {
                    Some(Value::Entity(entity)) if crate::script_expr::valid_entity(*entity) => {
                        Some(*entity)
                    }
                    _ => None,
                };
                (current != target).then_some((slot, target.unwrap_or(0)))
            });
            Some((id, updates))
        }) else {
            return Ok(());
        };
        for (slot, entity) in updates.into_iter().flatten() {
            self.controller.queue_frame_message(
                frame,
                id,
                0x0240_0000_0000_0079,
                Variables::from([(0x57, Value::Integer(slot)), (0x59, Value::Entity(entity))]),
            )?;
        }
        Ok(())
    }

    pub(crate) fn grenade_arc(
        &self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
    ) -> Option<GrenadeArc> {
        if self.is_boss
            && (!crate::pve_encounter::navigation::uses_grenade_arc(binding.hero)
                || !self.ordinary_boss_weapon(binding))
        {
            return None;
        }
        let body = self.body.snapshot()?;
        for (&instance, inst) in &body.instances {
            if self.is_boss && !self.weapon_graphs.contains(&inst.graph) {
                continue;
            }
            let Some(graph) = graphs.graph(inst.graph) else {
                continue;
            };
            let is_primary_or_secondary_weapon = graph.nodes.iter().any(|n| {
                n.class == "STUStatescriptStateLogicalButton"
                    && n.field("m_logicalButton.m_logicalButton")
                        .and_then(Json::as_u64)
                        .and_then(|b| u8::try_from(b).ok())
                        .and_then(crate::script_runtime::held_button_mask)
                        .is_some_and(|m| m == FIRE || m == SECONDARY)
            });
            if !is_primary_or_secondary_weapon {
                continue;
            }
            for node in &graph.nodes {
                if node.class != "STUStatescriptStateWeaponVolley" {
                    continue;
                }
                let (Some(speed_cfg), Some(range_cfg)) =
                    (node.field("m_projectileSpeed"), node.field("m_FEC435C6"))
                else {
                    continue;
                };
                if speed_cfg.is_null() || range_cfg.is_null() {
                    continue;
                }
                let resolve = |config: &Json| match crate::script_expr::dynamic(config)? {
                    Some(variable) => self
                        .body
                        .resolved_variable(instance, variable)
                        .ok_or(ShotConfigError::MalformedConfig("grenade setting")),
                    None => {
                        crate::script_expr::evaluate(config, &mut crate::script_expr::EmptyContext)
                    }
                };
                let Ok(Some(gravity)) = authored_gravity(&node.fields, resolve) else {
                    continue;
                };
                let Ok(speed_val) = resolve(speed_cfg) else {
                    continue;
                };
                let Ok(range_val) = resolve(range_cfg) else {
                    continue;
                };
                let speed = crate::script_expr::to_float(&speed_val);
                let range = crate::script_expr::to_float(&range_val);
                if speed.is_finite() && speed > 0.0 && range.is_finite() && range > 0.0 {
                    return Some(GrenadeArc {
                        speed,
                        gravity,
                        range,
                    });
                }
            }
        }
        None
    }

    pub(crate) fn outgoing_damage(&self, amount: f64, tags: &[u64]) -> f64 {
        let adjustment = self
            .control_records
            .outgoing_damage_filters
            .values()
            .filter(|filter| filter.excluded_tags.iter().all(|tag| !tags.contains(tag)))
            .map(|filter| filter.adjustment)
            .sum::<f64>();
        if adjustment == 0.0 {
            amount
        } else {
            let scale = ((1.0 + adjustment) as f32).max(0.0);
            f64::from((amount * f64::from(scale)) as f32)
        }
    }

    pub(crate) fn take_weapon_shots(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
        frame: u32,
    ) -> EnemyWeaponShots {
        let shots = self.body.take_shots().unwrap_or_default();
        if self.control_records.control_blocked {
            return Default::default();
        }
        let mut weapons = EnemyWeaponShots::default();
        if shots.is_empty() || vitals.death().is_some() {
            return weapons;
        }
        let Some(controller) = self.controller.snapshot() else {
            return weapons;
        };
        let empty = Variables::new();
        let mut world = EnemyWorld {
            retirement_requested: &mut self.retirement_requested,
            messages: &mut self.messages,
            target_tag_effects: &mut self.target_tag_effects,
            behavior_records: &mut self.behavior_records,
            control_records: &mut self.control_records,
            binding,
            graphs,
            vitals,
            body_variables: &empty,
            controller_variables: &controller.variables,
        };
        let [x, y, z] = binding.pose.position;
        let origin = [
            x,
            y + crate::game_combat::eye_height(binding.hero, false),
            z,
        ];
        let forward = aim_direction(&Command {
            yaw: binding.pose.yaw,
            pitch: binding.pose.pitch,
            ..Command::default()
        });
        for shot in shots {
            let Some(node) = self.body.shot_node(&shot) else {
                continue;
            };
            let mut evaluate =
                |config: &Json| self.body.evaluate_shot_config(&shot, config, &mut world);
            if node
                .field("m_projectileSpeed")
                .is_some_and(|v| !v.is_null())
            {
                let Some(pattern) =
                    projectile_pattern(&node.fields, forward, &shot, node.pos, &mut evaluate)
                else {
                    continue;
                };
                let mut projectiles = pattern.launch(binding.body, binding.team, origin, frame);
                if let Some(transition) = node
                    .field("m_747ECB51")
                    .filter(|v| v["$"] == "STU_DB5FDC79")
                {
                    let Some(mut projectile) = projectiles.next() else {
                        continue;
                    };
                    projectile.split = projectile_pattern(
                        &transition["m_volley"],
                        forward,
                        &shot,
                        node.pos,
                        &mut evaluate,
                    );
                    weapons.projectiles.push(projectile);
                } else {
                    weapons.projectiles.extend(projectiles);
                }
            } else if let Some(direct) = node.field("m_6396149F").filter(|v| !v.is_null()) {
                let Some(reach) = node
                    .field("m_FEC435C6")
                    .and_then(|v| evaluate(v).ok())
                    .map(|v| crate::script_expr::to_float(&v))
                    .filter(|v| v.is_finite() && *v > 0.0)
                else {
                    continue;
                };
                let Ok(Some(hit)) = HitDefinition::from_authored(direct, &mut evaluate) else {
                    continue;
                };
                let Some(directions) = crate::weapon_spread::authored_ring_directions(
                    &node.fields,
                    forward,
                    &shot,
                    node.pos,
                    &mut evaluate,
                ) else {
                    continue;
                };
                weapons.hitscan.push(EnemyHitscanVolley {
                    damage_tags: damage_tags(direct, &mut evaluate).collect(),
                    pellets: directions
                        .into_iter()
                        .map(|direction| HitscanShot {
                            origin,
                            direction,
                            reach,
                            hit,
                        })
                        .collect(),
                });
            }
        }
        weapons
    }

    fn weapon_command(&self, binding: &EnemyBinding, frame: u32) -> Command {
        let secondary = self
            .control_records
            .weapon_target
            .is_some_and(|target| target.secondary);
        let graphs = self.body.graph_store();
        let mut has_fire = false;
        let mut has_secondary = false;
        if let Some(body) = self.body.snapshot() {
            for (&inst_id, instance) in &body.instances {
                if self.is_boss && !self.weapon_graphs.contains(&instance.graph) {
                    continue;
                }
                let Some(graph) = graphs.graph(instance.graph) else {
                    continue;
                };
                if !graph
                    .nodes
                    .iter()
                    .any(|n| n.class == "STUStatescriptStateWeaponVolley")
                {
                    continue;
                }
                for (&raw, state) in &instance.states {
                    if !state.active
                        || !matches!(state.kind, script_init::StateKind::LogicalButton { .. })
                    {
                        continue;
                    }
                    let Some(node) = graph.state(usize::from(raw)) else {
                        continue;
                    };
                    let button_id = node
                        .field("m_logicalButton.m_logicalButton")
                        .and_then(Json::as_u64)
                        .or_else(|| {
                            let cfg = node.field("m_logicalButton")?;
                            let var = crate::script_expr::dynamic(cfg).ok()??;
                            match self.body.resolved_variable(inst_id, var)? {
                                Value::Integer(v) => u64::try_from(v).ok(),
                                Value::Float(v) if v >= 0.0 => Some(v as u64),
                                _ => None,
                            }
                        });
                    let mask = button_id
                        .and_then(|b| u8::try_from(b).ok())
                        .and_then(crate::script_runtime::held_button_mask);
                    match mask {
                        Some(FIRE) => has_fire = true,
                        Some(SECONDARY) => has_secondary = true,
                        _ => {}
                    }
                }
            }
        }
        let button = if (secondary && has_secondary) || (!has_fire && (has_secondary || secondary))
        {
            SECONDARY
        } else {
            FIRE
        };
        let listening = if button == SECONDARY {
            has_secondary
        } else {
            has_fire
        };
        Command {
            frame,
            yaw: binding.pose.yaw,
            pitch: binding.pose.pitch,
            buttons: if self.control_records.weapon_target.is_some()
                && (!self.is_boss || self.ordinary_boss_weapon(binding))
                && (listening || self.body.command_buttons() & button != 0)
            {
                button
            } else {
                0
            },
            ..Command::default()
        }
    }

    fn witch_weapon_command(&mut self, binding: &EnemyBinding, frame: u32) -> Command {
        let mut command = Command {
            frame,
            yaw: binding.pose.yaw,
            pitch: binding.pose.pitch,
            ..Command::default()
        };
        if !self.caster_ready() || self.control_records.room_boss_pause {
            return command;
        }
        let healing = self.control_records.witch_ally.is_some();
        let action = if healing { 1 } else { 2 };
        let desired_slot = i64::from(healing);
        let ctrl_graphs = self.controller.graph_store();
        let activation = self.controller.snapshot().and_then(|snapshot| {
            let instance = snapshot.instances.values().find(|instance| {
                ctrl_graphs.graph(instance.graph).is_some_and(|g| {
                    g.entries
                        .iter()
                        .filter_map(|&pos| g.node(pos?))
                        .any(|n| n.game_message_id() == Some(0x0240_0000_0000_0079))
                })
            })?;
            let graph = ctrl_graphs.graph(instance.graph)?;
            instance.states.iter().find_map(|(&raw, state)| {
                if !state.active {
                    return None;
                }
                let node = graph.state(usize::from(raw))?;
                (node.class == "STU_D3CDCF04").then_some((raw, state.activation))
            })
        });
        if let Some(request) = activation {
            if self.control_records.witch_switch != Some(request) {
                self.control_records.witch_switch = Some(request);
                command.action = action;
            }
        }
        let body_graphs = self.body.graph_store();
        if command.action == 0
            && self.control_records.witch_target_distance.is_some()
            && self
                .control_records
                .weapons
                .iter()
                .any(|(site, rec)| site.entity == binding.controller && rec.slot == desired_slot)
            && self.body.snapshot().is_some_and(|body| {
                body.instances.values().any(|instance| {
                    let Some(g) = body_graphs.graph(instance.graph) else {
                        return false;
                    };
                    let matches_weapon = if healing {
                        g.nodes.iter().any(|n| {
                            n.class == "STUStatescriptStateTrackTargets"
                                && n.field("m_05BE62DD").is_some_and(|v| !v.is_null())
                        })
                    } else {
                        g.nodes
                            .iter()
                            .any(|n| n.class == "STUStatescriptStateWeaponVolley")
                    };
                    matches_weapon
                        && (instance.states.iter().any(|(&raw, state)| {
                            state.active
                                && matches!(
                                    state.kind,
                                    script_init::StateKind::LogicalButton { .. }
                                )
                                && g.state(usize::from(raw)).is_some_and(|n| {
                                    n.field("m_logicalButton.m_logicalButton")
                                        .and_then(Json::as_u64)
                                        .and_then(|b| u8::try_from(b).ok())
                                        .and_then(crate::script_runtime::held_button_mask)
                                        == Some(FIRE)
                                })
                        }) || self.body.command_buttons() & FIRE != 0)
                })
            })
        {
            command.buttons = FIRE;
        }
        command
    }

    fn summoner_weapon_command(&self, binding: &EnemyBinding, frame: u32) -> Command {
        let buttons = self
            .control_records
            .weapon_target
            .filter(|_| self.caster_ready() && !self.control_records.room_boss_pause)
            .map_or(0, |target| {
                let (slot, button) = if target.secondary {
                    (1i64, SECONDARY)
                } else {
                    (0i64, FIRE)
                };
                if self
                    .control_records
                    .weapons
                    .iter()
                    .any(|(site, rec)| site.entity == binding.controller && rec.slot == slot)
                {
                    button
                } else {
                    0
                }
            });
        Command {
            frame,
            yaw: binding.pose.yaw,
            pitch: binding.pose.pitch,
            buttons,
            ..Command::default()
        }
    }

    fn ordinary_boss_weapon(&self, binding: &EnemyBinding) -> bool {
        let mut body_record = false;
        let mut controller_record = false;
        for (site, record) in self
            .control_records
            .weapons
            .iter()
            .filter(|(_, record)| record.slot == 0)
        {
            if record.target != binding.body
                || record.identifier != 0x0d80_0000_0000_023a
                || record.enabled
            {
                return false;
            }
            if site.entity == binding.body {
                body_record = true;
            } else if site.entity == binding.controller {
                controller_record = true;
            } else {
                return false;
            }
        }
        let needs_controller = crate::pve_encounter::navigation::uses_grenade_arc(binding.hero);
        body_record && (!needs_controller || controller_record)
    }

    pub(crate) fn cinematic_aim(&self) -> Option<[i32; 2]> {
        self.control_records
            .cinematic_aim
            .last()
            .map(|(_, &aim)| aim)
    }

    pub(crate) fn facing_direction(&self) -> Option<[f64; 3]> {
        crate::facing::winner(self.control_records.facing.iter())
            .map(|(_, record)| record.direction)
    }

    pub(crate) fn authored_facing(&self, body: u32) -> Option<[i32; 2]> {
        let (site, record) = crate::facing::winner(self.control_records.facing.iter())?;
        (site.entity == body)
            .then(|| crate::facing::angles(record.direction))
            .flatten()
    }

    pub(crate) fn queue_wave_script(
        &mut self,
        binding: &EnemyBinding,
        caller: Site,
        request: PlayScript,
    ) -> bool {
        if caller.entity != GAME_MODE_ENTITY
            || !is_junkenstein_mode(binding.mode)
            || self.messages.len() >= MAX_INIT_WORK
        {
            return false;
        }
        self.messages.push_back(PairDelivery {
            target: binding.controller,
            input: PairInput::PlayScript { caller, request },
        });
        true
    }

    #[cfg(test)]
    pub(crate) fn controller_display_name(&self) -> Option<u64> {
        self.control_records
            .display_names
            .last()
            .map(|(_, &name)| name)
    }

    #[cfg(test)]
    pub(crate) fn behavior_requests(
        &self,
    ) -> impl Iterator<Item = &script_init::AiBehaviorRequest> {
        self.behavior_records.values()
    }
    pub(crate) fn queue_common_corpse_retirement(
        &mut self,
        binding: &EnemyBinding,
        vitals: &Vitals,
        frame: u32,
    ) -> Result<(), String> {
        let lifecycle = crate::pve_encounter::host::CorpseLifecycleComponent::from_enemy(
            self.body.graph_store(),
            binding.pair.body,
            &self.body,
            &self.controller,
        );
        if !lifecycle.due(vitals.death().map(|death| death.frame), frame) {
            return Ok(());
        }
        let body = self
            .body
            .snapshot()
            .ok_or("common corpse body unavailable")?;
        let controller = self
            .controller
            .snapshot()
            .ok_or("common corpse controller unavailable")?;
        if body.entity != binding.body
            || controller.entity != binding.controller
            || body.entity == controller.entity
            || !body.initialization_complete()
            || !controller.initialization_complete()
        {
            return Err("common corpse pair identity or script state is unavailable".into());
        }
        self.retirement_requested = true;
        Ok(())
    }

    pub(crate) fn queue_death(
        &mut self,
        source: crate::vitals::Death,
        impact: Option<&crate::game_hitscan::Impact>,
    ) -> Result<(), String> {
        self.clear_pending_script_motion();
        self.body.set_owner_dead(true);
        crate::game_hitscan::queue_script_death(
            &mut self.body,
            source.killer,
            impact,
            Some(source.frame),
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
    }

    pub fn advance(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
        frame: u32,
    ) -> Result<(), String> {
        self.body.set_owner_dead(vitals.death().is_some());
        let command = if self.has_ally_heal_beam {
            Some(self.witch_weapon_command(binding, frame))
        } else if self.has_dual_beam_pursuit {
            Some(self.summoner_weapon_command(binding, frame))
        } else if self.has_weapon_volley {
            Some(self.weapon_command(binding, frame))
        } else {
            None
        };
        let room_pause = self.control_records.room_boss_pause;
        let blocked = self.control_records.control_blocked;
        let empty = Variables::new();
        {
            let mut world = EnemyWorld {
                retirement_requested: &mut self.retirement_requested,
                messages: &mut self.messages,
                target_tag_effects: &mut self.target_tag_effects,
                behavior_records: &mut self.behavior_records,
                control_records: &mut self.control_records,
                binding,
                graphs,
                vitals: &mut *vitals,
                body_variables: &empty,
                controller_variables: &self
                    .controller
                    .snapshot()
                    .ok_or("enemy controller halted")?
                    .variables,
            };
            self.body
                .set_control_blocked(blocked, &mut world)
                .map_err(|error| error.to_string())?;
            match command {
                Some(command) => self.body.advance_command(command, &mut world),
                None => self.body.advance_frame(frame, &mut world),
            }
            .map_err(|error| error.to_string())?;
            self.body
                .refresh_boss_pause(&mut world, room_pause)
                .map_err(|error| error.to_string())?;
        }
        let body = self.body.snapshot().ok_or("enemy body halted")?;
        if !body.initialization_complete() {
            return Err(format!("enemy body: {:?}", body.diagnostics));
        }
        // Health services may have killed this body during its own update.
        self.body.set_owner_dead(vitals.death().is_some());
        let body = self.body.snapshot().ok_or("enemy body halted")?;
        let mut world = EnemyWorld {
            retirement_requested: &mut self.retirement_requested,
            messages: &mut self.messages,
            target_tag_effects: &mut self.target_tag_effects,
            behavior_records: &mut self.behavior_records,
            control_records: &mut self.control_records,
            binding,
            graphs,
            vitals: &mut *vitals,
            body_variables: &body.variables,
            controller_variables: &empty,
        };
        self.controller
            .advance_frame(frame, &mut world)
            .map_err(|error| error.to_string())?;
        let controller = self
            .controller
            .snapshot()
            .ok_or("enemy controller halted")?;
        if !controller.initialization_complete() {
            return Err(format!("enemy controller: {:?}", controller.diagnostics));
        }
        self.deliver_messages(graphs, binding, vitals)?;
        self.refresh_movement_modifiers(graphs, binding, vitals, frame)
    }

    pub(crate) fn has_polled_voice(&self) -> bool {
        self.body.has_polled_voice() || self.controller.has_polled_voice()
    }

    /// Called by the room only after every actor's ordinary component updates.
    pub(crate) fn poll_voice(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
    ) -> Result<(), String> {
        let empty = Variables::new();
        for body_phase in [true, false] {
            let (receiver, other) = if body_phase {
                (&mut self.body, &self.controller)
            } else {
                (&mut self.controller, &self.body)
            };
            if !receiver.has_polled_voice() {
                continue;
            }
            let other = &other.snapshot().ok_or("enemy voice peer halted")?.variables;
            let mut world = EnemyWorld {
                retirement_requested: &mut self.retirement_requested,
                messages: &mut self.messages,
                target_tag_effects: &mut self.target_tag_effects,
                behavior_records: &mut self.behavior_records,
                control_records: &mut self.control_records,
                binding,
                graphs,
                vitals: &mut *vitals,
                body_variables: if body_phase { &empty } else { other },
                controller_variables: if body_phase { other } else { &empty },
            };
            receiver
                .poll_voice(&mut world)
                .map_err(|error| error.to_string())?;
            let snapshot = receiver.snapshot().ok_or("enemy voice component halted")?;
            if !snapshot.initialization_complete() {
                return Err(format!("enemy voice: {:?}", snapshot.diagnostics));
            }
        }
        Ok(())
    }

    pub(super) fn deliver_messages(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
    ) -> Result<(), String> {
        let empty = Variables::new();
        let mut delivered = 0;
        while let Some(message) = self.messages.pop_front() {
            delivered += 1;
            if delivered > MAX_INIT_WORK {
                return Err("enemy cross-component message budget exhausted".into());
            }
            if message.target == GAME_MODE_ENTITY
                || binding
                    .gate
                    .is_some_and(|gate| gate.entity == message.target)
            {
                let PairInput::Message {
                    message: id,
                    parameters,
                    ..
                } = message.input
                else {
                    return Err("PlayScript cannot target the scene message queue".into());
                };
                self.scene_messages.push(SceneMessage {
                    target: message.target,
                    message: id,
                    parameters,
                });
                continue;
            }
            let (receiver, other) = if message.target == binding.body {
                (&mut self.body, &self.controller)
            } else {
                (&mut self.controller, &self.body)
            };
            let other = &other
                .snapshot()
                .ok_or("enemy message peer halted")?
                .variables;
            let mut world = EnemyWorld {
                retirement_requested: &mut self.retirement_requested,
                messages: &mut self.messages,
                target_tag_effects: &mut self.target_tag_effects,
                behavior_records: &mut self.behavior_records,
                control_records: &mut self.control_records,
                binding,
                graphs,
                vitals: &mut *vitals,
                body_variables: if message.target == binding.body {
                    &empty
                } else {
                    other
                },
                controller_variables: if message.target == binding.controller {
                    &empty
                } else {
                    other
                },
            };
            match message.input {
                PairInput::Message {
                    sender,
                    message,
                    parameters,
                    required_graph,
                } => {
                    if required_graph.is_some_and(|graph| {
                        !receiver.snapshot().is_some_and(|snapshot| {
                            snapshot.initialization_complete()
                                && snapshot
                                    .instances
                                    .values()
                                    .any(|instance| instance.graph == graph)
                        })
                    }) {
                        continue;
                    }
                    receiver
                        .queue_entity_message_from(sender, message, parameters)
                        .map_err(|error| error.to_string())?;
                    receiver.run_now(&mut world)
                }
                PairInput::PlayScript { caller, request } => {
                    receiver.receive_play_script(caller, &request, &mut world)
                }
            }
            .map_err(|error| error.to_string())?;
        }
        // A PlayScript start can already have submitted the peer's work
        // before encountering an unsupported branch on the sender.
        for (kind, receiver) in [("body", &self.body), ("controller", &self.controller)] {
            let snapshot = receiver.snapshot().ok_or("enemy script receiver halted")?;
            if !snapshot.initialization_complete() {
                return Err(format!("enemy {kind} delivery: {:?}", snapshot.diagnostics));
            }
        }
        Ok(())
    }
    /// Nothing is registered in the room until both components have started.
    pub fn start(
        graphs: Arc<GraphStore>,
        definition: &NpcDefinition,
        binding: &EnemyBinding,
        frame: u32,
        vitals: &mut Vitals,
    ) -> Result<Self, String> {
        if definition.hero != binding.hero || definition.body != binding.pair.body {
            return Err("enemy definition differs from the authored pair".into());
        }
        let record = graphs
            .enemy_body(binding.pair.body)
            .ok_or("missing enemy body record")?;
        let control = graphs
            .enemy_body(binding.pair.controller)
            .ok_or("missing enemy controller record")?;
        let initial =
            script_init::player_entity_variables(record, vitals.total(), vitals.maximum());
        let is_boss = record.manager.is_some();
        let roots = if is_boss {
            script_init::player_roots(record, &graphs)
        } else {
            script_init::body_roots(record)
        }
        .map_err(|error| error.to_string())?;
        let mut has_ally_heal_beam = false;
        let mut has_dual_beam_pursuit = false;
        let mut has_grenade_volley = false;
        let mut has_weapon_volley = false;
        let weapon_graphs: Vec<u32> = record.weapons.iter().copied().flatten().collect();
        if is_boss {
            for &weapon_graph in &weapon_graphs {
                if let Some(g) = graphs.graph(weapon_graph) {
                    for node in &g.nodes {
                        if node.class == "STUStatescriptStateTrackTargets"
                            && node.field("m_05BE62DD").is_some_and(|v| !v.is_null())
                        {
                            has_ally_heal_beam = true;
                        }
                        if node.class == "STUStatescriptStateTrackRay"
                            && !node.tracks_ground_contact()
                        {
                            has_dual_beam_pursuit = true;
                        }
                    }
                }
            }
        }
        for root in &roots {
            if let Some(g) = graphs.graph(root.graph) {
                for node in &g.nodes {
                    if node.class == "STUStatescriptStateWeaponVolley" {
                        has_weapon_volley = true;
                        if node
                            .field("m_projectileSpeed")
                            .is_some_and(|v| !v.is_null())
                            && node.field("m_FEC435C6").is_some_and(|v| !v.is_null())
                        {
                            has_grenade_volley = true;
                        }
                    }
                }
            }
        }
        // The common body graph owns its pools. Keep the profile's initial
        // bindings, then let its live states register each pool exactly once.
        // NPCs using 0C89's capacity binding retain their catalog-owned pools.
        if roots
            .iter()
            .any(|root| !root.is_server_only() && root.graph == crate::game_pools::BODY_GRAPH)
        {
            *vitals = Vitals::empty();
        }
        let empty = Variables::new();
        let mut control_records = AiControlRecords::default();
        let mut behavior_records = indexmap::IndexMap::new();
        let mut messages = VecDeque::new();
        let mut retirement_requested = false;
        let mut target_tag_effects = TargetTagEffects::default();
        let mut world = EnemyWorld {
            retirement_requested: &mut retirement_requested,
            messages: &mut messages,
            target_tag_effects: &mut target_tag_effects,
            behavior_records: &mut behavior_records,
            control_records: &mut control_records,
            binding,
            graphs: &graphs,
            vitals,
            body_variables: &initial,
            controller_variables: &empty,
        };
        let body = Component::start_with_public_schema(
            Arc::clone(&graphs),
            binding.body,
            initial.clone(),
            roots,
            frame,
            &mut world,
            MAX_INIT_WORK,
        )
        .map_err(|error| error.to_string())?;
        let snapshot = body.snapshot().ok_or("enemy body startup halted")?;
        if !snapshot.initialization_complete() {
            return Err(format!("enemy body startup: {:?}", snapshot.diagnostics));
        }
        world.body_variables = &snapshot.variables;
        let controller = Component::start_with_public_schema(
            Arc::clone(&graphs),
            binding.controller,
            Variables::new(),
            script_init::body_roots(control).map_err(|error| error.to_string())?,
            frame,
            &mut world,
            MAX_INIT_WORK,
        )
        .map_err(|error| error.to_string())?;
        let snapshot = controller
            .snapshot()
            .ok_or("enemy controller startup halted")?;
        if !snapshot.initialization_complete() {
            return Err(format!(
                "enemy controller startup: {:?}",
                snapshot.diagnostics
            ));
        }
        let mut scripts = Self {
            body,
            controller,
            control_records,
            behavior_records,
            target_tag_effects,
            messages,
            scene_messages: Vec::new(),
            retirement_requested,
            movement_modifiers: Default::default(),
            is_boss,
            has_ally_heal_beam,
            has_dual_beam_pursuit,
            has_grenade_volley,
            has_weapon_volley,
            weapon_graphs,
        };
        scripts.deliver_messages(&graphs, binding, vitals)?;
        scripts.refresh_movement_modifiers(&graphs, binding, vitals, frame)?;
        Ok(scripts)
    }
}

type ShotConfigError = crate::script_expr::EvalError;

fn damage_tags<'a>(
    direct: &'a Json,
    evaluate: &'a mut impl FnMut(&Json) -> Result<Value, ShotConfigError>,
) -> impl Iterator<Item = u64> + 'a {
    direct["m_modifyHealth"]["m_148F3152"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| match evaluate(&entry["m_EE3055BD"]).ok()? {
            Value::Asset(tag) => Some(tag),
            _ => None,
        })
}

pub(crate) fn projectile_pattern(
    fields: &Json,
    forward: [f64; 3],
    shot: &script_init::ShotEvent,
    position: u16,
    evaluate: &mut impl FnMut(&Json) -> Result<Value, ShotConfigError>,
) -> Option<ProjectilePattern> {
    let ballistics = ProjectileBallistics::from_fields(fields, &mut *evaluate).ok()??;
    let launch = &fields["m_5EC1EB38"];
    let directions = match launch["$"].as_str()? {
        "STU_613BDDB0" => crate::weapon_spread::authored_ring_directions(
            fields, forward, shot, position, evaluate,
        )?,
        "STU_239B571E" => vec![crate::projectile_flight::direct_projectile_direction(
            launch,
            forward,
            &mut *evaluate,
        )?],
        _ => return None,
    };
    Some(ProjectilePattern {
        ballistics,
        gravity: authored_gravity(fields, &mut *evaluate).ok()?,
        directions,
        damage_tags: damage_tags(&fields["m_6396149F"], evaluate).collect(),
    })
}

impl EnemyScripts {
    pub(crate) fn take_defender_messages(&mut self) -> Vec<DefenderMessage> {
        std::mem::take(&mut self.control_records.defender_messages)
    }

    pub(crate) fn take_voice_requests(&mut self) -> Vec<VoiceRequest> {
        std::mem::take(&mut self.control_records.voice_requests)
    }

    pub(crate) fn take_boss_intro_starts(&mut self) -> Vec<Variables> {
        std::mem::take(&mut self.control_records.boss_intro_starts)
    }

    pub(crate) fn target_tags(
        &self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
    ) -> script_init::TargetTagSnapshot {
        self.target_tag_effects.snapshot(
            graphs
                .enemy_body(binding.pair.body)
                .and_then(|body| body.target_tags.as_ref()),
        )
    }

    pub(crate) fn body_has_target_tag(
        &self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        tag: u64,
    ) -> Option<bool> {
        body_has_target_tag(graphs, binding, &self.target_tag_effects, tag)
    }

    pub(crate) fn set_defenders(&mut self, defenders: Arc<[u32]>) {
        self.control_records.defenders = defenders;
    }

    pub(crate) fn take_sightings(&mut self) -> Vec<DefenderSighting> {
        std::mem::take(&mut self.control_records.sightings)
    }
}

pub(super) fn body_has_target_tag(
    graphs: &GraphStore,
    binding: &EnemyBinding,
    effects: &TargetTagEffects,
    tag: u64,
) -> Option<bool> {
    effects.presence(tag).or_else(|| {
        let tags = graphs.enemy_body(binding.pair.body)?.target_tags.as_ref()?;
        Some(tags.contains(&tag))
    })
}

#[cfg(test)]
pub(crate) fn fixture(
    fail_controller: bool,
) -> (
    Arc<GraphStore>,
    Arc<crate::script_codecs::CodecTable>,
    NpcDefinition,
    script_init::EntityCreation,
) {
    fixture_with_graphs(fail_controller, &[])
}

#[cfg(test)]
pub(super) fn fixture_with_graphs(
    fail_controller: bool,
    extra: &[Json],
) -> (
    Arc<GraphStore>,
    Arc<crate::script_codecs::CodecTable>,
    NpcDefinition,
    script_init::EntityCreation,
) {
    use serde_json::json;
    let graph = |index, fail| {
        json!({"index":index,"items":if fail {2}else{0},
        "nodes":if fail {json!([{"pos":0,"class":"STUStatescriptEntry","uid":0,"rid":0,"remote":-1,
            "state":null,"client_only":false,"server_only":false,"fields":{"m_outPlug":{"$":"Plug","links":[[1,"m_inPlug"]],"m_FF3DAF1E":[]}}},
            {"pos":1,"class":"UnsupportedFixtureAction","uid":1,"rid":1,"remote":-1,
            "state":null,"client_only":false,"server_only":false,"fields":{"m_ADEB6E05":true}}
            ])}else{json!([])},
        "states":[],"entries":if fail {json!([0])}else{json!([])},"remote":[],"sync_vars":[],"containers":{},
        "unknown_nodes":[],"fields":{},"header":{"m_nodesBitCount":4,"m_statesBitCount":4,
        "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4}})
    };
    let body = json!({"hero":"0x02E0000000000175","name":"Fixture","manager":null,"weapons":[],
        "graphs":[{"graph":42,"m_1EB5A024":null,"m_75408640":0}],"target_tags":[]});
    let control = json!({"hero":null,"name":"Fixture control","manager":null,"weapons":[],
        "ai_weapon_identifiers":{"0":[0x0d80_0000_0000_023au64]},
        "graphs":[{"graph":43,"m_1EB5A024":null,"m_75408640":0}],"target_tags":[]});
    let mut data = json!({"version":1,"graphs":[graph(42,false),graph(43,fail_controller)],"bodies":{},"entities":{},"missing":[],
        "junkenstein":{"pairs":{"0x02E0000000000175":{"body":"0x04000000000016BE","controller":"0x04000000000016BF"}},
        "entities":{"0x04000000000016BE":body,"0x04000000000016BF":control}}});
    data["graphs"]
        .as_array_mut()
        .unwrap()
        .extend_from_slice(extra);
    let graphs = Arc::new(GraphStore::from_json(&serde_json::to_vec(&data).unwrap()).unwrap());
    let codecs =
        Arc::new(crate::script_codecs::CodecTable::from_json(r#"{"classes":{}}"#).unwrap());
    let definition = NpcDefinition {
        hero: 0x02e0_0000_0000_0175,
        body: 0x0400_0000_0000_16be,
        name: "Fixture".into(),
        pools: crate::game_pools::HealthPools {
            health: 200.0,
            armour: 50.0,
            shields: 25.0,
        },
    };
    let request = script_init::EntityCreation {
        position: [1.0, 2.0, 3.0],
        kind: script_init::CreationKind::Hero {
            hero: definition.hero,
            team: 1,
            yaw: 90.0,
            flags: [Value::Bool(false), Value::Bool(false)],
            controller: None,
            skin: Some(0x0b20_0000_0000_0010),
        },
    };
    (graphs, codecs, definition, request)
}
