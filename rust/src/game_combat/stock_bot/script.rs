use super::*;

pub(crate) struct StockBotScript {
    pub(super) component: Component,
    pub(super) world: StockBotWorld,
    pub(super) graphs: Arc<GraphStore>,
    pub(super) codecs: Arc<CodecTable>,
    pub(super) frame: u32,
    pub(super) weapon_inputs: BTreeMap<i64, u32>,
    pub(super) faulted: bool,
}

#[derive(Clone, Copy)]
pub(in super::super) enum BodyEntry {
    Initial,
    Respawn,
}

impl StockBotScript {
    pub(in super::super::super) fn status_script(
        &mut self,
        op: super::super::status_scripts::StatusScriptOp<'_>,
    ) -> Result<Option<u16>, String> {
        if self.faulted {
            return Ok(None);
        }
        let mut world = self.world.clone();
        let outcome = op
            .run(
                &mut self.component,
                &mut super::super::SceneScriptWorld::stock_bot(&mut world),
            )
            .map_err(|error| error.to_string())?;
        self.world = world;
        self.drain_self_play_scripts();
        Ok(outcome)
    }

    pub(in super::super::super) fn set_anim_timing(
        &mut self,
        timing: Arc<crate::anim_timing::AnimationTiming>,
    ) {
        self.world.anim_timing = Some(timing);
    }

    pub(in super::super::super) fn combat_modifiers(&self) -> (f64, f64, f64, f64, bool) {
        const OUT_DMG: u64 = 0x0d80_0000_0000_0317;
        const IN_DMG: u64 = 0x0d80_0000_0000_0318;
        const OUT_HEAL: u64 = 0x0d80_0000_0000_0319;
        const IN_HEAL: u64 = 0x0d80_0000_0000_031a;
        let (mut out_d, mut in_d, mut out_h, mut in_h, mut cc_immune) =
            (1.0_f64, 1.0_f64, 1.0_f64, 1.0_f64, false);
        for entry in self.world.combat_mods.values() {
            cc_immune |= entry.cc_immune;
            let apply = |slot: &mut f64| {
                if entry.multiplicative {
                    *slot *= entry.value.max(0.0);
                } else {
                    *slot = (*slot + entry.value).max(0.0);
                }
            };
            match entry.stat {
                OUT_DMG => apply(&mut out_d),
                IN_DMG => apply(&mut in_d),
                OUT_HEAL => apply(&mut out_h),
                IN_HEAL => apply(&mut in_h),
                _ => {}
            }
        }
        (
            out_d.clamp(0.0, 5.0),
            in_d.clamp(0.0, 5.0),
            out_h.clamp(0.0, 5.0),
            in_h.clamp(0.0, 5.0),
            cc_immune,
        )
    }

    /// Snapshot the bot's StateScript vitals before a step/status call so callers
    /// can detect temporary shield/armor pool mutations and replicate Component 51.
    pub(in super::super::super) fn vitals_snapshot(&self) -> Vitals {
        self.world.vitals.clone()
    }

    /// Copy StateScript-authored vitals changes (e.g. Sound Barrier temporary
    /// shields, Rally/Repair Pack armor pools) into the room's authoritative
    /// `BotState::vitals`. Returns `true` when the pools changed.
    pub(in super::super::super) fn sync_vitals_into(
        &self,
        previous: &Vitals,
        target: &mut Vitals,
    ) -> bool {
        if self.world.vitals == *previous {
            return false;
        }
        *target = self.world.vitals.clone();
        true
    }

    pub(super) fn drain_self_play_scripts(&mut self) {
        if self.faulted || self.world.dead {
            self.world.pending_self_play_scripts.clear();
            return;
        }
        let mut depth = 0usize;
        while !self.world.pending_self_play_scripts.is_empty() && depth < 4 {
            depth += 1;
            let pending = std::mem::take(&mut self.world.pending_self_play_scripts);
            for (caller, request) in pending {
                let mut world = self.world.clone();
                if self
                    .component
                    .receive_room_play_script(
                        caller,
                        &request,
                        &mut super::super::SceneScriptWorld::stock_bot(&mut world),
                    )
                    .is_ok()
                {
                    self.world = world;
                }
            }
        }
        self.world.pending_self_play_scripts.clear();
    }

    pub(in super::super::super) fn on_hello(&mut self, speaker: u32) -> bool {
        if self.faulted || self.world.dead {
            return false;
        }
        let queued =
            self.component
                .queue_entity_message_from(speaker, HELLO_MESSAGE, Variables::new());
        match queued {
            Ok(count) if count > 0 => {
                let result =
                    self.component
                        .run_now(&mut super::super::SceneScriptWorld::stock_bot(
                            &mut self.world,
                        ));
                self.drain_self_play_scripts();
                self.check_projection(result);
                !self.faulted
            }
            Ok(_) => false,
            Err(error) => {
                self.check_projection(Err(error));
                false
            }
        }
    }

    pub(in super::super::super) fn on_resurrected(&mut self, healer: u32) {
        if self.faulted || self.world.dead {
            return;
        }
        let result = self
            .component
            .queue_entity_message_from(healer, RESURRECTED_MESSAGE, Variables::new())
            .and_then(|count| {
                if count == 0 {
                    Ok(())
                } else {
                    self.component
                        .run_now(&mut super::super::SceneScriptWorld::stock_bot(
                            &mut self.world,
                        ))
                }
            });
        self.drain_self_play_scripts();
        self.check_projection(result);
    }

    pub(in super::super::super) fn take_velocity_changes(
        &mut self,
    ) -> Vec<(u32, crate::mover::VelocityChange)> {
        std::mem::take(&mut self.world.velocity_changes)
    }
    pub(in super::super::super) fn start(
        catalog: &StockBotCatalog,
        bot: &Bot,
        tick: u32,
        entry: BodyEntry,
    ) -> Option<Self> {
        let entity_body = catalog.graphs.entity_body(bot.spawn.body)?;
        let mut roots = match script_init::body_roots(entity_body) {
            Ok(roots) => roots,
            Err(error) => {
                eprintln!("stock bot {:08X} roots unavailable: {error}", bot.entity);
                return None;
            }
        };
        let has_body_graph = roots
            .iter()
            .any(|root| !root.is_server_only() && root.graph == crate::game_pools::BODY_GRAPH);
        let initial = Variables::from([
            (OWNER_HEALTH, Value::Float(bot.spawn.health)),
            (HUD_HEALTH, Value::Float(bot.spawn.health)),
            (HUD_MAX_HEALTH, Value::Float(bot.spawn.health)),
        ]);
        let weapon_inputs = entity_body
            .ai_weapon_buttons
            .iter()
            .filter_map(|(slot, button)| {
                let slot = slot.parse::<i64>().ok()?;
                let button = u8::try_from(button.as_u64()?).ok()?;
                Some((slot, held_button_mask(button)?))
            })
            .collect::<BTreeMap<_, _>>();
        let mut placement_graphs = Vec::new();
        if !weapon_inputs.is_empty() {
            for index in bot
                .spawn
                .placement_graphs
                .iter()
                .copied()
                .filter_map(graph_asset_index)
            {
                if !roots.iter().any(|root| root.graph == index)
                    && catalog
                        .graphs
                        .graph(index)
                        .is_some_and(|graph| graph.drives_ai_weapon_input())
                {
                    roots.push(Root::server_only(index));
                    placement_graphs.push(index);
                }
            }
        }
        let mut world = StockBotWorld {
            graphs: Arc::clone(&catalog.graphs),
            mode: catalog.mode,
            entity: bot.entity,
            hero: bot.spawn.hero,
            body: bot.spawn.body,
            team: bot.spawn.team,
            dead: bot.dead,
            position: bot.position,
            velocity: bot.velocity,
            forward: forward_from_yaw(bot.yaw),
            movement: sample_bot_movement(bot, tick),
            walk_speed: bot.walk_speed(),
            vitals: if has_body_graph {
                Vitals::empty()
            } else {
                Vitals::new(bot.spawn.health, 0.0, 0.0)
            },
            target_tag_effects: TargetTagEffects::default(),
            display_names: HashMap::new(),
            ai_control_overrides: BTreeMap::new(),
            combat_mods: BTreeMap::new(),
            anim_timing: catalog.anim_timing.clone(),
            placement_graphs,
            spatial_frame: None,
            script_requests: RoomScriptRequests::default(),
            pending_self_play_scripts: Vec::new(),
            velocity_changes: Vec::new(),
            voice_variant_counter: 0,
        };
        let component = match Component::start_with_public_schema(
            Arc::clone(&catalog.graphs),
            bot.entity,
            initial,
            roots,
            tick,
            &mut super::super::SceneScriptWorld::stock_bot(&mut world),
            MAX_INIT_WORK,
        ) {
            Ok(component) => component,
            Err(error) => {
                eprintln!("stock bot {:08X} startup stopped: {error}", bot.entity);
                return None;
            }
        };
        let mut script = Self {
            component,
            world,
            graphs: Arc::clone(&catalog.graphs),
            codecs: Arc::clone(&catalog.codecs),
            frame: tick,
            weapon_inputs,
            faulted: false,
        };
        // Both initial spawns and respawns deliver RESET_MESSAGE (0x13) to the
        // full body entity so 0BA8:8 sets shared_var[1226] (combat anim layer)
        // and placement graphs (0B92) arm cleanly on both teams.
        let _ = entry;
        let queued =
            script
                .component
                .queue_entity_message_from(bot.entity, RESET_MESSAGE, Variables::new());
        let result = queued.and_then(|count| {
            if count == 0 {
                Ok(())
            } else {
                script
                    .component
                    .run_now(&mut super::super::SceneScriptWorld::stock_bot(
                        &mut script.world,
                    ))
            }
        });
        script.check_projection(result);
        Some(script)
    }

    pub(in super::super::super) fn receive_host_event(
        &mut self,
        event: crate::script_init::HostEvent,
        context: crate::script_init::HostHealthContext,
    ) {
        if self.faulted {
            return;
        }
        let result = self
            .component
            .queue_host_event_with_context(event, context)
            .and_then(|count| {
                if count == 0 {
                    Ok(())
                } else {
                    self.component
                        .run_now(&mut super::super::SceneScriptWorld::stock_bot(
                            &mut self.world,
                        ))
                }
            });
        self.check_projection(result);
    }

    pub(in super::super::super) fn on_damage(
        &mut self,
        remaining_health: f64,
        source: Death,
        tags: &crate::script_init::HitTags,
    ) {
        if self.faulted {
            return;
        }
        let current = self.world.vitals.total();
        let dealt = (current - remaining_health).max(0.0);
        if dealt > 0.0 {
            self.world.vitals.damage(dealt, source);
        }
        let result = self.publish_health(remaining_health).and_then(|()| {
            if dealt > 0.0 && !self.world.dead {
                // Retail damage-taken message (`0x0240000000000011`, params 0x13=amount,
                // 0x3D=hurt-flinch tags, 0x65=hit direction vector): drives `0x0E8C:14`
                // 3rd-person hurt-flinch (`Anim 0x0174`) and `0x08B6:6` wobble without
                // faulting `0x0E8C:49` (`0x03FA` vector sync var).
                use crate::game_combat_messages::{DAMAGE_TAKEN_MESSAGE, damage_taken_parameters};
                let default_dir = [-self.world.forward[0], 0.0, -self.world.forward[2]];
                let hit_dir = self
                    .world
                    .spatial_frame
                    .as_deref()
                    .and_then(|frame| frame.actor_eye_position(source.killer))
                    .map(|origin| {
                        let dx = self.world.position[0] - origin[0];
                        let dz = self.world.position[2] - origin[2];
                        let len = (dx * dx + dz * dz).sqrt();
                        if len > 1e-4 {
                            [dx / len, 0.0, dz / len]
                        } else {
                            default_dir
                        }
                    })
                    .unwrap_or(default_dir);
                let params = damage_taken_parameters(dealt, hit_dir, source.killer, tags);
                if self.component.queue_entity_message_from(
                    source.killer,
                    DAMAGE_TAKEN_MESSAGE,
                    params,
                )? > 0
                {
                    self.component
                        .run_now(&mut super::super::SceneScriptWorld::stock_bot(
                            &mut self.world,
                        ))?;
                }
            }
            Ok(())
        });
        self.check_projection(result);
    }

    pub(in super::super::super) fn on_heal(
        &mut self,
        healer: u32,
        current_health: f64,
        dealt: f64,
    ) {
        if self.faulted || self.world.dead {
            return;
        }
        let delta = current_health - self.world.vitals.total();
        if delta > 0.0 {
            self.world.vitals.heal(delta);
        }
        let result = self.publish_health(current_health).and_then(|()| {
            if dealt > 0.0 && crate::script_expr::valid_entity(healer) {
                let params = Variables::from([
                    (0x12, Value::Entity(healer)),
                    (0x3d, Value::Array(Vec::new())),
                ]);
                if self
                    .component
                    .queue_entity_message_from(healer, HEALED_MESSAGE, params)?
                    > 0
                {
                    self.component
                        .run_now(&mut super::super::SceneScriptWorld::stock_bot(
                            &mut self.world,
                        ))?;
                }
            }
            Ok(())
        });
        self.drain_self_play_scripts();
        self.check_projection(result);
    }

    pub(super) fn publish_health(&mut self, health: f64) -> Result<(), InitFault> {
        let health = Value::Float(health);
        let mut world = super::super::SceneScriptWorld::stock_bot(&mut self.world);
        self.component
            .set_entity_variable(OWNER_HEALTH, health.clone(), &mut world)
            .and_then(|()| {
                self.component
                    .set_entity_variable(HUD_HEALTH, health, &mut world)
            })
    }

    pub(in super::super::super) fn on_death(
        &mut self,
        source: Death,
        impact: Option<&crate::game_hitscan::Impact>,
    ) {
        if self.faulted || self.world.dead {
            return;
        }
        self.world.dead = true;
        self.component.set_owner_dead(true);
        let next_frame = source.frame.max(self.frame + 1);
        if let Err(error) = self.component.advance_frame(
            next_frame,
            &mut super::super::SceneScriptWorld::stock_bot(&mut self.world),
        ) {
            self.stop_script(error);
            return;
        }
        self.frame = next_frame;
        if let Err(error) = self.publish_health(0.0) {
            self.stop_script(error);
            return;
        }
        let result = crate::game_hitscan::queue_script_death(
            &mut self.component,
            source.killer,
            impact,
            Some(source.frame),
        )
        .and_then(|_| {
            self.component
                .run_now(&mut super::super::SceneScriptWorld::stock_bot(
                    &mut self.world,
                ))
        });
        self.check_projection(result);
    }

    pub(in super::super::super) fn target_tags(&self) -> crate::script_init::TargetTagSnapshot {
        static EMPTY_TAGS: std::sync::LazyLock<std::collections::BTreeSet<u64>> =
            std::sync::LazyLock::new(std::collections::BTreeSet::new);
        let base = self.graphs.entity_body(self.world.body);
        self.world.target_tag_effects.snapshot(Some(
            base.and_then(|body| body.target_tags.as_ref())
                .unwrap_or(&EMPTY_TAGS),
        ))
    }

    pub(in super::super::super) fn script_state(
        &self,
    ) -> crate::script_entity_state::EntityScriptState {
        use crate::script_entity_state::EntityScriptState;
        self.projection()
            .map_or(EntityScriptState::Unavailable, |projection| {
                EntityScriptState::Running(Arc::new(projection.snapshot.variables.clone()))
            })
    }

    pub(in super::super::super) fn set_spatial_frame(&mut self, frame: Arc<RoomSpatialFrame>) {
        self.world.spatial_frame = Some(frame);
    }

    pub(in super::super::super) fn accepts_room_messages(&self) -> bool {
        !self.faulted && !self.world.dead
    }

    pub(in super::super::super) fn receive_room_message(
        &mut self,
        sender: u32,
        message: RoomMessage,
    ) {
        if self.accepts_room_messages() {
            let _ = self.component.queue_room_message_from(sender, message);
        }
    }

    pub(in super::super::super) fn set_entity_variable(
        &mut self,
        variable: u32,
        value: crate::script_wire::Value,
    ) -> Result<(), crate::script_init::InitFault> {
        if self.accepts_room_messages() {
            self.component.set_entity_variable(
                variable,
                value,
                &mut super::super::SceneScriptWorld::stock_bot(&mut self.world),
            )?;
        }
        Ok(())
    }

    pub(in super::super::super) fn take_script_requests(&mut self) -> Vec<RoomScriptRequest> {
        let requests = self.world.script_requests.take();
        if self.accepts_room_messages() {
            requests
        } else {
            Vec::new()
        }
    }

    pub(in super::super::super) fn walk_request(&self) -> Option<([f64; 3], f64)> {
        if self.faulted || self.world.dead || self.world.placement_graphs.is_empty() {
            return None;
        }
        let mut requests = self
            .component
            .snapshot()?
            .instances
            .values()
            .filter(|instance| instance.is_server_only())
            .flat_map(|instance| instance.states.values())
            .filter_map(|state| state.move_request());
        let request = requests.next()?;
        requests.next().is_none().then_some(request)
    }

    pub(in super::super::super) fn advance(&mut self, tick: u32, bot: &Bot) {
        self.world.position = bot.position;
        self.world.velocity = bot.velocity;
        self.world.forward = forward_from_yaw(bot.yaw);
        self.world.movement = sample_bot_movement(bot, tick);
        if self.faulted || tick <= self.frame {
            return;
        }
        self.frame = tick;
        let result = if !self.world.placement_graphs.is_empty() && !bot.dead {
            let buttons = if bot.is_stunned(tick) {
                0
            } else {
                self.component
                    .ai_fire_slots()
                    .filter_map(|slot| self.weapon_inputs.get(&slot))
                    .fold(0, |buttons, mask| buttons | mask)
            };
            let command = Command {
                frame: tick,
                yaw: bot.yaw.round_ties_even() as i32,
                buttons,
                ..Command::default()
            };
            let mut world = super::super::SceneScriptWorld::stock_bot(&mut self.world);
            self.component.advance_command(command, &mut world)
        } else {
            let mut world = super::super::SceneScriptWorld::stock_bot(&mut self.world);
            self.component.advance_frame(tick, &mut world)
        }
        .and_then(|()| {
            self.component
                .poll_voice(&mut super::super::SceneScriptWorld::stock_bot(
                    &mut self.world,
                ))
        });
        self.drain_self_play_scripts();
        self.check_projection(result);
    }

    pub(in super::super::super) fn take_projectiles(
        &mut self,
        tick: u32,
        bot: &Bot,
    ) -> Vec<StockShotBatch> {
        let shots = self.component.take_reported_shots().unwrap_or_default();
        if self.faulted || bot.dead || bot.is_stunned(tick) {
            return Vec::new();
        }
        let [x, y, z] = bot.position;
        let origin = [x, y + super::super::eye_height(bot.spawn.hero, false), z];
        let forward = self.world.forward;
        let mut projectiles = Vec::new();
        let mut projected = None;
        for report in shots {
            let shot = report.event;
            let Some(node) = self.component.shot_node(&shot) else {
                continue;
            };
            let mut evaluate = |value: &Json| {
                self.component.evaluate_shot_config(
                    &shot,
                    value,
                    &mut super::super::SceneScriptWorld::stock_bot(&mut self.world),
                )
            };
            let Some(pattern) =
                projectile_pattern(&node.fields, forward, &shot, node.pos, &mut evaluate)
            else {
                continue;
            };
            let presentation = pattern
                .definition_and_lifetime()
                .filter(|_| {
                    node.field("m_49CBA3BC").is_none_or(|value| {
                        value.is_null() || value.as_array().is_some_and(Vec::is_empty)
                    }) && predicted_sync(node, &mut evaluate).unwrap_or(false)
                })
                .and_then(|(definition, lifetime)| {
                    let snapshot = projected
                        .get_or_insert_with(|| {
                            let projection = self.projection()?;
                            projection
                                .encoder
                                .project(projection.snapshot, View::Observer)
                                .ok()
                        })
                        .as_ref()?;
                    let volley = snapshot.freeze_volley_with_states(
                        shot,
                        report.presentation,
                        &report.presentation_states,
                    )?;
                    Some(ObservedShot::new(
                        volley, definition, origin, forward, tick, lifetime,
                    ))
                });
            let flights: Vec<_> = pattern
                .launch(bot.entity, bot.spawn.team, origin, tick)
                .collect();
            if !flights.is_empty() {
                projectiles.push(StockShotBatch {
                    flights,
                    presentation,
                });
            }
        }
        projectiles
    }

    pub(super) fn check_projection(&mut self, result: Result<(), InitFault>) {
        if let Err(error) = result {
            self.stop_script(error);
            return;
        }
        let diagnostic = self.component.snapshot().and_then(|snapshot| {
            snapshot.diagnostics.iter().find(|diagnostic| {
                !diagnostic.server_only && diagnostic.issue != Issue::ObservationUnavailable
            })
        });
        if let Some(diagnostic) = diagnostic {
            self.stop_script(format!(
                "{:04X}:{:?}: {:?}",
                diagnostic.site.graph, diagnostic.site.node, diagnostic.issue
            ));
        }
    }

    pub(super) fn stop_script(&mut self, reason: impl std::fmt::Display) {
        eprintln!(
            "stock bot {:08X} script stopped: {reason}",
            self.world.entity
        );
        self.faulted = true;
    }

    pub(in super::super::super) fn projection(&self) -> Option<SceneProjection<'_>> {
        if self.faulted {
            return None;
        }
        Some(SceneProjection {
            snapshot: self.component.snapshot()?,
            encoder: SnapshotEncoder::new(&self.graphs, &self.codecs),
        })
    }
}

pub(super) fn sample_bot_movement(bot: &Bot, tick: u32) -> Option<MovementSample> {
    let pose = bot.movement(tick);
    Some(MovementSample {
        flags: sample_movement_flags(&pose)?,
        air_ticks: pose.air_ticks,
        pose_frame: pose.frame,
    })
}

pub(super) fn forward_from_yaw(yaw: f64) -> [f64; 3] {
    let (sin, cos) = (yaw * TAU / YAW_UNITS).sin_cos();
    [sin, 0.0, cos]
}
