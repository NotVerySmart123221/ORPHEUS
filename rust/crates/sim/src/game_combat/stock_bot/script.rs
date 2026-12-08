use super::*;

pub(crate) struct StockBotScript {
    pub(super) component: Component,
    pub(super) ecs: EcsWorld,
    pub(super) subject: Entity,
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
    pub(super) fn subject_comp(&self) -> &ScriptSubjectComponent {
        self.ecs
            .get::<ScriptSubjectComponent>(self.subject)
            .expect("stock bot subject")
    }

    fn subject_comp_mut(&mut self) -> &mut ScriptSubjectComponent {
        self.ecs
            .get_mut::<ScriptSubjectComponent>(self.subject)
            .expect("stock bot subject")
            .into_inner()
    }

    fn pose(&self) -> &ScriptPoseComponent {
        self.ecs
            .get::<ScriptPoseComponent>(self.subject)
            .expect("stock bot pose")
    }

    fn pose_mut(&mut self) -> &mut ScriptPoseComponent {
        self.ecs
            .get_mut::<ScriptPoseComponent>(self.subject)
            .expect("stock bot pose")
            .into_inner()
    }

    pub(super) fn vitals(&self) -> &Vitals {
        &self
            .ecs
            .get::<ScriptVitalsComponent>(self.subject)
            .expect("stock bot vitals")
            .vitals
    }

    fn vitals_mut(&mut self) -> &mut Vitals {
        &mut self
            .ecs
            .get_mut::<ScriptVitalsComponent>(self.subject)
            .expect("stock bot vitals")
            .into_inner()
            .vitals
    }

    fn tags_mods(&self) -> &ScriptTagsAndModsComponent {
        self.ecs
            .get::<ScriptTagsAndModsComponent>(self.subject)
            .expect("stock bot tags/mods")
    }

    fn ai_control_mut(&mut self) -> &mut ScriptAiControlComponent {
        self.ecs
            .get_mut::<ScriptAiControlComponent>(self.subject)
            .expect("stock bot ai control")
            .into_inner()
    }

    fn snapshot_rollback(
        &self,
    ) -> (
        ScriptSubjectComponent,
        ScriptVitalsComponent,
        ScriptTagsAndModsComponent,
        ScriptMotionOutboxComponent,
        ScriptAiControlComponent,
        ScriptRequestsOutboxComponent,
    ) {
        (
            self.subject_comp().clone(),
            self.ecs
                .get::<ScriptVitalsComponent>(self.subject)
                .expect("stock bot vitals")
                .clone(),
            self.tags_mods().clone(),
            self.ecs
                .get::<ScriptMotionOutboxComponent>(self.subject)
                .expect("stock bot motion")
                .clone(),
            self.ecs
                .get::<ScriptAiControlComponent>(self.subject)
                .expect("stock bot ai")
                .clone(),
            self.ecs
                .get::<ScriptRequestsOutboxComponent>(self.subject)
                .expect("stock bot requests")
                .clone(),
        )
    }

    fn restore_rollback(
        &mut self,
        saved: (
            ScriptSubjectComponent,
            ScriptVitalsComponent,
            ScriptTagsAndModsComponent,
            ScriptMotionOutboxComponent,
            ScriptAiControlComponent,
            ScriptRequestsOutboxComponent,
        ),
    ) {
        self.ecs.entity_mut(self.subject).insert(saved);
    }

    pub(in super::super::super) fn status_script(
        &mut self,
        op: super::super::status_scripts::StatusScriptOp<'_>,
    ) -> Result<Option<u16>, String> {
        if self.faulted {
            return Ok(None);
        }
        let saved = self.snapshot_rollback();
        let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
        let outcome = op.run(&mut self.component, &mut host);
        match outcome {
            Ok(value) => {
                self.drain_self_play_scripts();
                Ok(value)
            }
            Err(error) => {
                self.restore_rollback(saved);
                Err(error.to_string())
            }
        }
    }

    pub(in super::super::super) fn set_anim_timing(
        &mut self,
        timing: Arc<crate::anim_timing::AnimationTiming>,
    ) {
        self.ecs.resource_mut::<ScriptEnvResource>().anim_timing = Some(timing);
    }

    pub(in super::super::super) fn combat_modifiers(&self) -> (f64, f64, f64, f64, bool) {
        const OUT_DMG: u64 = 0x0d80_0000_0000_0317;
        const IN_DMG: u64 = 0x0d80_0000_0000_0318;
        const OUT_HEAL: u64 = 0x0d80_0000_0000_0319;
        const IN_HEAL: u64 = 0x0d80_0000_0000_031a;
        let (mut out_d, mut in_d, mut out_h, mut in_h, mut cc_immune) =
            (1.0_f64, 1.0_f64, 1.0_f64, 1.0_f64, false);
        for entry in self.tags_mods().combat_mods.values() {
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

    pub(in super::super::super) fn vitals_snapshot(&self) -> Vitals {
        self.vitals().clone()
    }

    pub(in super::super::super) fn sync_vitals_into(
        &self,
        previous: &Vitals,
        target: &mut Vitals,
    ) -> bool {
        let current = self.vitals();
        if *current == *previous {
            return false;
        }
        *target = current.clone();
        true
    }

    pub(super) fn drain_self_play_scripts(&mut self) {
        if self.faulted || self.subject_comp().dead {
            self.ai_control_mut().pending_self_play_scripts.clear();
            return;
        }
        let mut depth = 0usize;
        while !self.ai_control_mut().pending_self_play_scripts.is_empty() && depth < 4 {
            depth += 1;
            let pending = std::mem::take(&mut self.ai_control_mut().pending_self_play_scripts);
            for (caller, request) in pending {
                let saved = self.snapshot_rollback();
                let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
                if self
                    .component
                    .receive_room_play_script(caller, &request, &mut host)
                    .is_err()
                {
                    self.restore_rollback(saved);
                }
            }
        }
        self.ai_control_mut().pending_self_play_scripts.clear();
    }

    pub(in super::super::super) fn on_hello(&mut self, speaker: u32) -> bool {
        if self.faulted || self.subject_comp().dead {
            return false;
        }
        let queued =
            self.component
                .queue_entity_message_from(speaker, HELLO_MESSAGE, Variables::new());
        match queued {
            Ok(count) if count > 0 => {
                let result = {
                    let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
                    self.component.run_now(&mut host)
                };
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
        if self.faulted || self.subject_comp().dead {
            return;
        }
        let result = self
            .component
            .queue_entity_message_from(healer, RESURRECTED_MESSAGE, Variables::new())
            .and_then(|count| {
                if count == 0 {
                    Ok(())
                } else {
                    let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
                    self.component.run_now(&mut host)
                }
            });
        self.drain_self_play_scripts();
        self.check_projection(result);
    }

    pub(in super::super::super) fn frame(&self) -> u32 {
        self.frame
    }

    pub(in super::super::super) fn movement_modifiers(
        &self,
    ) -> Option<BTreeMap<crate::mover_modifiers::ModifierKey, crate::mover_modifiers::Modifier>>
    {
        if self.faulted || self.subject_comp().dead {
            return Some(BTreeMap::new());
        }
        // check_projection already retires public script faults. A diagnostic
        // in an isolated private root must not freeze previously published
        // movement controls (including their later removal).
        self.component.published_movement_modifiers().cloned()
    }

    pub(in super::super::super) fn take_velocity_changes(
        &mut self,
    ) -> Vec<(u32, crate::mover::VelocityChange)> {
        std::mem::take(
            &mut self
                .ecs
                .get_mut::<ScriptMotionOutboxComponent>(self.subject)
                .expect("stock bot motion")
                .velocity_changes,
        )
        .into_iter()
        .map(|(f, c, _)| (f, c))
        .collect()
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
        let common_body_graph = catalog.graphs.common_body_health_graph();
        let has_body_graph = common_body_graph.is_some_and(|body_graph| {
            roots
                .iter()
                .any(|root| !root.is_server_only() && root.graph == body_graph)
        });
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
        let mut ecs = EcsWorld::new();
        let mut env = ScriptEnvResource::new(Arc::clone(&catalog.graphs), catalog.mode);
        env.anim_timing = catalog.anim_timing.clone();
        env.frame = tick;
        ecs.insert_resource(env);
        let subject = ecs
            .spawn((
                ScriptSubjectComponent {
                    entity: bot.entity,
                    controller: 0,
                    owner: 0,
                    hero: bot.spawn.hero,
                    body_definition: bot.spawn.body,
                    team: Some(bot.spawn.team),
                    body_filter: 0,
                    pool_types_known: true,
                    dead: bot.dead,
                    placement_graphs,
                    admits_velocity_ops: true,
                    admits_generic_runtime: true,
                    admits_generic_beam: false,
                    admits_dynamic_rigid_bodies_query: true,
                    admits_local_command_query: true,
                    in_transfer_startup: false,
                    controller_on_fire: false,
                    voice_variant_counter: 0,
                    voice_cooldowns: BTreeMap::new(),
                },
                ScriptPoseComponent {
                    position: bot.position,
                    velocity: bot.velocity,
                    forward: forward_from_yaw(bot.yaw),
                    movement_sample: sample_bot_movement(bot, tick),
                    walk_speed: bot.walk_speed(),
                    ..Default::default()
                },
                ScriptVitalsComponent {
                    vitals: if has_body_graph {
                        Vitals::empty()
                    } else {
                        Vitals::new(bot.spawn.health, 0.0, 0.0)
                    },
                    death_source: None,
                },
                ScriptTagsAndModsComponent {
                    base_target_tags: None,
                    target_tag_effects: TargetTagEffects::default(),
                    combat_mods: BTreeMap::new(),
                    deflect: BTreeMap::new(),
                    display_names: HashMap::new(),
                    active_auras: BTreeMap::new(),
                    ball_roll_speed: None,
                    pet_positions: BTreeMap::new(),
                    spawned_possessables: BTreeMap::new(),
                    pending_body_swap: None,
                },
                ScriptMotionOutboxComponent::default(),
                ScriptAiControlComponent::default(),
                ScriptRequestsOutboxComponent {
                    script_requests: RoomScriptRequests::default(),
                },
            ))
            .id();
        let component = {
            let mut host = RoomScriptWorld::new(&mut ecs, subject);
            match Component::start_with_public_schema(
                Arc::clone(&catalog.graphs),
                bot.entity,
                initial,
                roots,
                tick,
                &mut host,
                MAX_INIT_WORK,
            ) {
                Ok(component) => component,
                Err(error) => {
                    eprintln!("stock bot {:08X} startup stopped: {error}", bot.entity);
                    return None;
                }
            }
        };
        let mut script = Self {
            component,
            ecs,
            subject,
            graphs: Arc::clone(&catalog.graphs),
            codecs: Arc::clone(&catalog.codecs),
            frame: tick,
            weapon_inputs,
            faulted: false,
        };
        let _ = entry;
        let queued =
            script
                .component
                .queue_entity_message_from(bot.entity, RESET_MESSAGE, Variables::new());
        let result = queued.and_then(|count| {
            if count == 0 {
                Ok(())
            } else {
                let mut host = RoomScriptWorld::new(&mut script.ecs, script.subject);
                script.component.run_now(&mut host)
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
                    let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
                    self.component.run_now(&mut host)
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
        let current = self.vitals().total();
        let dealt = (current - remaining_health).max(0.0);
        if dealt > 0.0 {
            self.vitals_mut().damage(dealt, source);
        }
        let dead = self.subject_comp().dead;
        let result = self.publish_health(remaining_health).and_then(|()| {
            if dealt > 0.0 && !dead {
                use crate::game_combat_messages::{DAMAGE_TAKEN_MESSAGE, damage_taken_parameters};
                let (forward, position) = {
                    let p = self.pose();
                    (p.forward, p.position)
                };
                let default_dir = [-forward[0], 0.0, -forward[2]];
                let hit_dir = self
                    .ecs
                    .resource::<ScriptEnvResource>()
                    .spatial_frame
                    .as_deref()
                    .and_then(|frame| frame.actor_eye_position(source.killer))
                    .map(|origin| {
                        let dx = position[0] - origin[0];
                        let dz = position[2] - origin[2];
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
                    let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
                    self.component.run_now(&mut host)?;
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
        if self.faulted || self.subject_comp().dead {
            return;
        }
        let delta = current_health - self.vitals().total();
        if delta > 0.0 {
            self.vitals_mut().heal(delta);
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
                    let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
                    self.component.run_now(&mut host)?;
                }
            }
            Ok(())
        });
        self.drain_self_play_scripts();
        self.check_projection(result);
    }

    pub(super) fn publish_health(&mut self, health: f64) -> Result<(), InitFault> {
        let health = Value::Float(health);
        let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
        self.component
            .set_entity_variable(OWNER_HEALTH, health.clone(), &mut host)
            .and_then(|()| {
                self.component
                    .set_entity_variable(HUD_HEALTH, health, &mut host)
            })
    }

    pub(in super::super::super) fn on_death(
        &mut self,
        source: Death,
        impact: Option<&crate::game_hitscan::Impact>,
    ) {
        if self.faulted || self.subject_comp().dead {
            return;
        }
        self.subject_comp_mut().dead = true;
        self.component.set_owner_dead(true);
        let next_frame = source.frame.max(self.frame + 1);
        {
            let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
            if let Err(error) = self.component.advance_frame(next_frame, &mut host) {
                self.stop_script(error);
                return;
            }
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
            let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
            self.component.run_now(&mut host)
        });
        self.check_projection(result);
    }

    pub(in super::super::super) fn target_tags(&self) -> crate::script_init::TargetTagSnapshot {
        static EMPTY_TAGS: std::sync::LazyLock<std::collections::BTreeSet<u64>> =
            std::sync::LazyLock::new(std::collections::BTreeSet::new);
        let base = self.graphs.entity_body(self.subject_comp().body_definition);
        self.tags_mods().target_tag_effects.snapshot(Some(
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
                EntityScriptState::Running(Arc::new(
                    projection.snapshot.effective_entity_variables(),
                ))
            })
    }

    pub(in super::super::super) fn set_spatial_frame(&mut self, frame: Arc<RoomSpatialFrame>) {
        self.ecs.resource_mut::<ScriptEnvResource>().spatial_frame = Some(frame);
    }

    pub(in super::super::super) fn accepts_room_messages(&self) -> bool {
        !self.faulted && !self.subject_comp().dead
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

    pub(in super::super::super) fn receive_authored_entity_message(
        &mut self,
        sender: u32,
        message: RoomMessage,
    ) {
        if self.accepts_room_messages() {
            let _ = self
                .component
                .queue_authored_entity_message_from(sender, message);
        }
    }

    pub(in super::super::super) fn set_entity_variable(
        &mut self,
        variable: u32,
        value: crate::script_wire::Value,
    ) -> Result<(), crate::script_init::InitFault> {
        if self.accepts_room_messages() {
            let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
            self.component
                .set_entity_variable(variable, value, &mut host)?;
        }
        Ok(())
    }

    pub(in super::super::super) fn take_script_requests(&mut self) -> Vec<RoomScriptRequest> {
        let requests = self
            .ecs
            .get_mut::<ScriptRequestsOutboxComponent>(self.subject)
            .expect("stock bot requests")
            .script_requests
            .take();
        if self.accepts_room_messages() {
            requests
        } else {
            Vec::new()
        }
    }

    /// Recipient MoveTo states are body motion, independent of AI placement
    /// graphs and movement input restrictions applied by the recipient itself.
    pub(in super::super::super) fn owner_move(
        &self,
    ) -> Option<(script_init::MoveToKey, [f64; 3], f64)> {
        if self.faulted || self.subject_comp().dead {
            return None;
        }
        let mut requests = self
            .component
            .snapshot()?
            .instances
            .iter()
            .filter(|(_, instance)| !instance.is_server_only())
            .flat_map(|(&id, instance)| {
                instance.states.iter().filter_map(move |(&raw, state)| {
                    if !matches!(state.kind, script_init::StateKind::MoveTo { .. }) {
                        return None;
                    }
                    let (destination, speed) = state.move_request()?;
                    Some((
                        script_init::MoveToKey {
                            instance: id,
                            raw,
                            activation: state.activation,
                            start_ms: state.start_ms,
                        },
                        destination,
                        speed,
                    ))
                })
            });
        let request = requests.next()?;
        requests.next().is_none().then_some(request)
    }

    pub(in super::super::super) fn report_move(
        &mut self,
        frame: u32,
        key: script_init::MoveToKey,
        outcome: script_init::MoveOutcome,
    ) {
        if let Err(error) = self.component.queue_move_result(frame, key, outcome) {
            self.stop_script(error);
        }
    }

    pub(in super::super::super) fn walk_request(&self) -> Option<([f64; 3], f64)> {
        if self.faulted
            || self.subject_comp().dead
            || self.subject_comp().placement_graphs.is_empty()
        {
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
        {
            let pose = self.pose_mut();
            pose.position = bot.position;
            pose.velocity = bot.velocity;
            pose.forward = forward_from_yaw(bot.yaw);
            pose.movement_sample = sample_bot_movement(bot, tick);
        }
        self.ecs.resource_mut::<ScriptEnvResource>().frame = tick;
        if self.faulted || tick <= self.frame {
            return;
        }
        self.frame = tick;
        let has_placement = !self.subject_comp().placement_graphs.is_empty();
        let result = if has_placement && !bot.dead {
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
            let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
            self.component.advance_command(command, &mut host)
        } else {
            let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
            self.component.advance_frame(tick, &mut host)
        }
        .and_then(|()| {
            let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
            self.component.poll_voice(&mut host)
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
        let forward = self.pose().forward;
        let mut projectiles = Vec::new();
        let mut projected = None;
        for report in shots {
            let shot = report.event;
            let Some(node) = self.component.shot_node(&shot) else {
                continue;
            };
            let mut evaluate = |value: &Json| {
                let mut host = RoomScriptWorld::new(&mut self.ecs, self.subject);
                self.component.evaluate_shot_config(&shot, value, &mut host)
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
            self.subject_comp().entity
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
