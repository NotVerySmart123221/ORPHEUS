use crate::room_script_world::components::ScriptNpcPairComponent;
use crate::script_control::LEGACY_PROJECTILE_CONTROL;

use super::{
    weapons::{ShotConfigError, damage_tags},
    *,
};

impl EnemyScripts {
    pub fn apply_legacy_projectile_control(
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
        self.queue_legacy_projectile_effect(graphs, binding, caller);
        admission
    }

    pub fn legacy_projectile_control_allowed(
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
    pub fn queue_legacy_projectile_effect(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        caller: Site,
    ) {
        let Some((request, message)) =
            LEGACY_PROJECTILE_CONTROL.reaction(graphs, binding.mode, caller)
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

    pub fn set_control_blocked(&mut self, blocked: bool) {
        self.control_records.control_blocked = blocked;
    }

    pub fn take_velocity_changes(&mut self) -> Vec<(u32, crate::mover::VelocityChange)> {
        std::mem::take(&mut self.control_records.velocity_changes)
    }

    pub fn clear_pending_script_motion(&mut self) {
        self.control_records.velocity_changes.clear();
        self.control_records.scripted_motion = None;
    }

    pub fn take_scripted_motion(&mut self, tick: u32) -> Option<script_init::ScriptedMotion> {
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

    pub fn movement_speed_scale(&self, frame: u32) -> f64 {
        self.movement_modifiers
            .at(frame)
            .intent(crate::mover_modifiers::SPEED_SLOT, 1.0)
            .max(0.0)
    }

    pub fn character_collision(
        &self,
        frame: u32,
        settings: &crate::mover_settings::MoverSettings,
    ) -> bool {
        self.movement_modifiers
            .at(frame)
            .character_collision(settings)
    }

    pub(super) fn with_npc_ecs_world<T>(
        &mut self,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
        body_variables: Variables,
        controller_variables: Variables,
        run: impl FnOnce(
            &mut Component,
            &mut Component,
            &mut crate::room_script_world::RoomScriptWorld<'_>,
        ) -> T,
    ) -> T {
        use crate::room_script_world::components::*;
        let (mut ecs, subject) = build_npc_ecs_world(
            Arc::clone(&self.graphs),
            binding,
            std::mem::replace(vitals, Vitals::empty()),
            std::mem::take(&mut self.target_tag_effects),
            std::mem::take(&mut self.control_records),
            std::mem::take(&mut self.behavior_records),
            std::mem::take(&mut self.messages),
            self.retirement_requested,
            body_variables,
            controller_variables,
        );
        let outcome = {
            let mut world = crate::room_script_world::RoomScriptWorld::new(&mut ecs, subject);
            run(&mut self.body, &mut self.controller, &mut world)
        };
        if let Some(mut v) = ecs.get_mut::<ScriptVitalsComponent>(subject) {
            *vitals = std::mem::replace(&mut v.vitals, Vitals::empty());
        }
        if let Some(mut t) = ecs.get_mut::<ScriptTagsAndModsComponent>(subject) {
            self.target_tag_effects = std::mem::take(&mut t.target_tag_effects);
        }
        if let Some(mut npc) = ecs.get_mut::<ScriptNpcPairComponent>(subject) {
            self.control_records = std::mem::take(&mut npc.control_records);
            self.behavior_records = std::mem::take(&mut npc.behavior_records);
            self.messages = std::mem::take(&mut npc.messages);
            self.retirement_requested = npc.retirement_requested;
        }
        outcome
    }

    fn refresh_movement_modifiers(
        &mut self,
        _graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
        frame: u32,
    ) -> Result<(), String> {
        let ctrl_vars = self
            .controller
            .snapshot()
            .ok_or("enemy controller halted")?
            .variables
            .clone();
        let modifiers = self.with_npc_ecs_world(
            binding,
            vitals,
            Variables::new(),
            ctrl_vars,
            |body, _controller, world| {
                body.movement_modifiers(world)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| "enemy movement modifier projection is unsupported".to_string())
            },
        )?;
        self.movement_modifiers.track(frame, &modifiers);
        Ok(())
    }
    pub fn teardown(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
    ) -> Result<(), String> {
        let ctrl_vars = self
            .controller
            .snapshot()
            .ok_or("controller teardown halted")?
            .variables
            .clone();
        self.with_npc_ecs_world(
            binding,
            vitals,
            Variables::new(),
            ctrl_vars,
            |body, _controller, world| body.teardown(world).map_err(|error| error.to_string()),
        )?;
        let body_vars = self
            .body
            .snapshot()
            .ok_or("body teardown halted")?
            .variables
            .clone();
        self.with_npc_ecs_world(
            binding,
            vitals,
            body_vars,
            Variables::new(),
            |_body, controller, world| {
                controller
                    .teardown(world)
                    .map_err(|error| error.to_string())
            },
        )?;
        self.deliver_messages(graphs, binding, vitals)
    }
    pub fn take_scene_messages(&mut self) -> Vec<SceneMessage> {
        std::mem::take(&mut self.scene_messages)
    }

    #[cfg(test)]
    pub fn ai_control_setting(&self) -> Option<(f32, bool)> {
        self.control_records.ai_control_setting
    }

    pub fn take_script_requests(&mut self) -> Vec<crate::game_combat::RoomScriptRequest> {
        self.control_records.script_requests.take()
    }

    pub fn receive_room_message(
        &mut self,
        sender: u32,
        message: RoomMessage,
    ) -> Result<usize, InitFault> {
        self.body.queue_room_message_from(sender, message)
    }

    pub fn set_entity_variable(&mut self, variable: u32, value: Value) -> Result<(), InitFault> {
        self.body
            .set_entity_variable(variable, value, &mut crate::script_init::EmptyWorld)
    }

    pub fn take_scripted_damage(&mut self) -> Vec<EnemyDamage> {
        std::mem::take(&mut self.control_records.scripted_damage)
    }

    pub fn take_local_health_changes(&mut self) -> Vec<LocalHealthChange> {
        std::mem::take(&mut self.control_records.local_health_changes)
    }

    pub fn set_objective_route(&mut self, active: bool) {
        self.control_records.objective_route_active = Some(active);
    }
    pub fn boss_pause_active(&self) -> bool {
        self.body
            .snapshot()
            .is_some_and(script_init::Snapshot::boss_pause_active)
    }

    pub fn set_room_boss_pause(&mut self, active: bool) {
        self.control_records.room_boss_pause = active;
    }

    pub fn is_boss(&self) -> bool {
        self.is_boss
    }

    pub fn has_ally_heal_beam(&self) -> bool {
        self.has_ally_heal_beam
    }

    pub fn has_dual_beam_pursuit(&self) -> bool {
        self.has_dual_beam_pursuit
    }

    pub fn has_ranged_arc_only(&self) -> bool {
        !self.is_boss && self.has_grenade_volley
    }

    pub fn boss_intro_finished(&self) -> bool {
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

    pub fn boss_combat_handoff(&self, binding: &EnemyBinding) -> bool {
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

    pub fn set_weapon_target(&mut self, target: Option<BossTarget>) {
        self.control_records.weapon_target = target;
    }

    pub fn caster_ready(&self) -> bool {
        !self.behavior_records.is_empty()
            && !self.boss_pause_active()
            && self.cinematic_aim().is_none()
            && self.facing_direction().is_none()
    }

    pub fn set_witch_target_distance(&mut self, distance: Option<f64>) {
        self.control_records.witch_target_distance = distance;
    }

    pub fn witch_staff_effect(&self) -> Option<(u32, f64)> {
        self.control_records
            .witch_staff_effect
            .filter(|&(target, _)| {
                self.control_records.witch_ally == Some(target)
                    && self.control_records.witch_target_distance.is_some()
            })
    }

    pub fn record_witch_staff_source(&mut self, body: u32, source: WitchStaffSource) {
        self.control_records
            .witch_staff_sources
            .insert(body, source);
    }

    pub fn sync_witch_staff(
        &mut self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
        detach: Option<(u32, u16)>,
        attach: Option<(u32, f64)>,
    ) -> Result<Option<u16>, String> {
        let staff_graph = graphs
            .witch_staff_status_graph()
            .ok_or_else(|| "missing witch staff status graph".to_string())?;
        self.with_body_world(graphs, binding, vitals, |body, world| {
            if let Some((source, instance)) = detach {
                body.detach_witch_staff(instance, staff_graph, world)?;
                if let Some(mut npc) = world.world.get_mut::<ScriptNpcPairComponent>(world.subject)
                {
                    npc.control_records
                        .witch_staff_sources
                        .shift_remove(&source);
                }
            }
            attach
                .map(|(source, amount)| body.attach_witch_staff(staff_graph, source, amount, world))
                .transpose()
        })
    }

    pub fn status_script(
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
        run: impl FnOnce(
            &mut Component,
            &mut crate::room_script_world::RoomScriptWorld<'_>,
        ) -> Result<T, InitFault>,
    ) -> Result<T, String> {
        let ctrl_vars = self
            .controller
            .snapshot()
            .ok_or("enemy controller halted")?
            .variables
            .clone();
        let instance = self.with_npc_ecs_world(
            binding,
            vitals,
            Variables::new(),
            ctrl_vars,
            |body, _controller, world| run(body, world).map_err(|error| error.to_string()),
        )?;
        let body = self.body.snapshot().ok_or("enemy body halted")?;
        if !body.initialization_complete() {
            return Err(format!("enemy body: {:?}", body.diagnostics));
        }
        self.deliver_messages(graphs, binding, vitals)?;
        Ok(instance)
    }

    pub fn publish_witch_targets(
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

    pub fn summoner_reaches(&self) -> Option<[f64; 2]> {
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

    pub fn summoner_beam_reach(&self) -> Option<f64> {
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

    pub fn set_summoner_rays(&mut self, rays: [BeamContact; 2]) {
        self.control_records.summoner_rays = rays;
    }

    pub fn publish_summoner_targets(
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

    pub fn grenade_arc(&self, graphs: &GraphStore, binding: &EnemyBinding) -> Option<GrenadeArc> {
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

    pub fn outgoing_damage(&self, amount: f64, tags: &[u64]) -> f64 {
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

    pub fn take_weapon_shots(
        &mut self,
        _graphs: &GraphStore,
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
        let Some(controller_vars) = self.controller.snapshot().map(|s| s.variables.clone()) else {
            return weapons;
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
        self.with_npc_ecs_world(
            binding,
            vitals,
            Variables::new(),
            controller_vars,
            |body, _controller, world| {
                for shot in shots {
                    let Some(node) = body.shot_node(&shot) else {
                        continue;
                    };
                    let mut evaluate =
                        |config: &Json| body.evaluate_shot_config(&shot, config, world);
                    if node
                        .field("m_projectileSpeed")
                        .is_some_and(|v| !v.is_null())
                    {
                        let Some(pattern) = projectile_pattern(
                            &node.fields,
                            forward,
                            &shot,
                            node.pos,
                            &mut evaluate,
                        ) else {
                            continue;
                        };
                        let mut projectiles =
                            pattern.launch(binding.body, binding.team, origin, frame);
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
                        let Ok(Some(hit)) = HitDefinition::from_authored(direct, &mut evaluate)
                        else {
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
            },
        );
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

    pub fn cinematic_aim(&self) -> Option<[i32; 2]> {
        self.control_records
            .cinematic_aim
            .last()
            .map(|(_, &aim)| aim)
    }

    pub fn facing_direction(&self) -> Option<[f64; 3]> {
        crate::facing::winner(self.control_records.facing.iter())
            .map(|(_, record)| record.direction)
    }

    pub fn authored_facing(&self, body: u32) -> Option<[i32; 2]> {
        let (site, record) = crate::facing::winner(self.control_records.facing.iter())?;
        (site.entity == body)
            .then(|| crate::facing::angles(record.direction))
            .flatten()
    }

    pub fn queue_wave_script(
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
    pub fn controller_display_name(&self) -> Option<u64> {
        self.control_records
            .display_names
            .last()
            .map(|(_, &name)| name)
    }

    #[cfg(test)]
    pub fn behavior_requests(&self) -> impl Iterator<Item = &script_init::AiBehaviorRequest> {
        self.behavior_records.values()
    }
    pub fn queue_common_corpse_retirement(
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

    pub fn queue_death(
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
        let ctrl_vars = self
            .controller
            .snapshot()
            .ok_or("enemy controller halted")?
            .variables
            .clone();
        self.with_npc_ecs_world(
            binding,
            vitals,
            Variables::new(),
            ctrl_vars,
            |body, _controller, world| -> Result<(), String> {
                body.set_control_blocked(blocked, world)
                    .map_err(|error| error.to_string())?;
                match command {
                    Some(command) => body.advance_command(command, world),
                    None => body.advance_frame(frame, world),
                }
                .map_err(|error| error.to_string())?;
                body.refresh_boss_pause(world, room_pause)
                    .map_err(|error| error.to_string())?;
                Ok(())
            },
        )?;
        let body = self.body.snapshot().ok_or("enemy body halted")?;
        if !body.initialization_complete() {
            return Err(format!("enemy body: {:?}", body.diagnostics));
        }
        // Health services may have killed this body during its own update.
        self.body.set_owner_dead(vitals.death().is_some());
        let body_vars = self
            .body
            .snapshot()
            .ok_or("enemy body halted")?
            .variables
            .clone();
        self.with_npc_ecs_world(
            binding,
            vitals,
            body_vars,
            Variables::new(),
            |_body, controller, world| {
                controller
                    .advance_frame(frame, world)
                    .map_err(|error| error.to_string())
            },
        )?;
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

    pub fn has_polled_voice(&self) -> bool {
        self.body.has_polled_voice() || self.controller.has_polled_voice()
    }

    /// Called by the room only after every actor's ordinary component updates.
    pub fn poll_voice(
        &mut self,
        _graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
    ) -> Result<(), String> {
        for body_phase in [true, false] {
            let has_voice = if body_phase {
                self.body.has_polled_voice()
            } else {
                self.controller.has_polled_voice()
            };
            if !has_voice {
                continue;
            }
            let other = if body_phase {
                self.controller
                    .snapshot()
                    .ok_or("enemy voice peer halted")?
                    .variables
                    .clone()
            } else {
                self.body
                    .snapshot()
                    .ok_or("enemy voice peer halted")?
                    .variables
                    .clone()
            };
            let (body_vars, ctrl_vars) = if body_phase {
                (Variables::new(), other)
            } else {
                (other, Variables::new())
            };
            self.with_npc_ecs_world(
                binding,
                vitals,
                body_vars,
                ctrl_vars,
                |body, controller, world| {
                    let receiver = if body_phase { body } else { controller };
                    receiver
                        .poll_voice(world)
                        .map_err(|error| error.to_string())
                },
            )?;
            let receiver = if body_phase {
                &self.body
            } else {
                &self.controller
            };
            let snapshot = receiver.snapshot().ok_or("enemy voice component halted")?;
            if !snapshot.initialization_complete() {
                return Err(format!("enemy voice: {:?}", snapshot.diagnostics));
            }
        }
        Ok(())
    }

    pub(super) fn deliver_messages(
        &mut self,
        _graphs: &GraphStore,
        binding: &EnemyBinding,
        vitals: &mut Vitals,
    ) -> Result<(), String> {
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
            let is_body = message.target == binding.body;
            let other = if is_body {
                self.controller
                    .snapshot()
                    .ok_or("enemy message peer halted")?
                    .variables
                    .clone()
            } else {
                self.body
                    .snapshot()
                    .ok_or("enemy message peer halted")?
                    .variables
                    .clone()
            };
            let (body_vars, ctrl_vars) = if is_body {
                (Variables::new(), other)
            } else {
                (other, Variables::new())
            };
            let input = message.input;
            self.with_npc_ecs_world(
                binding,
                vitals,
                body_vars,
                ctrl_vars,
                |body, controller, world| -> Result<(), String> {
                    let receiver = if is_body { body } else { controller };
                    match input {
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
                                return Ok(());
                            }
                            receiver
                                .queue_entity_message_from(sender, message, parameters)
                                .map_err(|error| error.to_string())?;
                            receiver.run_now(world).map_err(|error| error.to_string())
                        }
                        PairInput::PlayScript { caller, request } => receiver
                            .receive_play_script(caller, &request, world)
                            .map_err(|error| error.to_string()),
                    }
                },
            )?;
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
        // Common body graph owns its pools; capacity-only NPCs retain catalog pools.
        if let Some(bg) = graphs.common_body_health_graph() {
            if roots.iter().any(|r| !r.is_server_only() && r.graph == bg) {
                *vitals = Vitals::empty();
            }
        }
        let (mut ecs, subject) = build_npc_ecs_world(
            Arc::clone(&graphs),
            binding,
            std::mem::replace(vitals, Vitals::empty()),
            TargetTagEffects::default(),
            AiControlRecords::default(),
            indexmap::IndexMap::new(),
            VecDeque::new(),
            false,
            initial.clone(),
            Variables::new(),
        );
        use crate::room_script_world::{RoomScriptWorld, components::*};
        let startup: Result<(Component, Component), String> = (|| {
            let mut host = RoomScriptWorld::new(&mut ecs, subject);
            let body = Component::start_with_public_schema(
                Arc::clone(&graphs),
                binding.body,
                initial.clone(),
                roots,
                frame,
                &mut host,
                MAX_INIT_WORK,
            )
            .map_err(|e| e.to_string())?;
            let snap = body.snapshot().ok_or("enemy body startup halted")?;
            if !snap.initialization_complete() {
                return Err(format!("enemy body startup: {:?}", snap.diagnostics));
            }
            if let Some(mut npc) = ecs.get_mut::<ScriptNpcPairComponent>(subject) {
                npc.body_variables = snap.variables.clone();
            }
            let mut host = RoomScriptWorld::new(&mut ecs, subject);
            let controller = Component::start_with_public_schema(
                Arc::clone(&graphs),
                binding.controller,
                Variables::new(),
                script_init::body_roots(control).map_err(|e| e.to_string())?,
                frame,
                &mut host,
                MAX_INIT_WORK,
            )
            .map_err(|e| e.to_string())?;
            let snap = controller
                .snapshot()
                .ok_or("enemy controller startup halted")?;
            if !snap.initialization_complete() {
                return Err(format!("enemy controller startup: {:?}", snap.diagnostics));
            }
            Ok((body, controller))
        })();
        if let Some(mut v) = ecs.get_mut::<ScriptVitalsComponent>(subject) {
            *vitals = std::mem::replace(&mut v.vitals, Vitals::empty());
        }
        let (body, controller) = startup?;
        let target_tag_effects = ecs
            .get_mut::<ScriptTagsAndModsComponent>(subject)
            .map(|mut t| std::mem::take(&mut t.target_tag_effects))
            .unwrap_or_default();
        let (control_records, behavior_records, messages, retirement_requested) = ecs
            .get_mut::<ScriptNpcPairComponent>(subject)
            .map(|mut n| {
                (
                    std::mem::take(&mut n.control_records),
                    std::mem::take(&mut n.behavior_records),
                    std::mem::take(&mut n.messages),
                    n.retirement_requested,
                )
            })
            .unwrap_or_default();
        let mut scripts = Self {
            graphs: Arc::clone(&graphs),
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
