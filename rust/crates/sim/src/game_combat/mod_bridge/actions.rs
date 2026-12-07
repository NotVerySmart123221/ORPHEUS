use super::*;

impl RoomSimulation {
    pub(super) fn apply_mod_actions(&mut self, actions: Vec<ModAction>, tick: u32, now: Duration) {
        for action in actions {
            match action {
                ModAction::Heal { entity, amount } => {
                    if amount > 0.0 && amount.is_finite() {
                        let scaled = amount * self.mod_healing_scale_for(entity, entity);
                        self.apply_mod_heal(entity, scaled);
                    }
                }
                ModAction::Damage { entity, amount } => {
                    if amount > 0.0 && amount.is_finite() {
                        self.apply_mod_direct_damage(entity, 0, amount, tick, now);
                    }
                }
                ModAction::SetHealth { entity, health } => {
                    if health >= 0.0 && health.is_finite() {
                        if let Some(current) = self.actor_current_health(entity) {
                            let delta = health - current;
                            if delta > 1e-6 {
                                self.apply_mod_heal(entity, delta);
                            } else if delta < -1e-6 {
                                self.apply_mod_direct_damage(entity, 0, -delta, tick, now);
                            }
                        }
                    }
                }
                ModAction::Kill { entity } => {
                    self.apply_mod_direct_damage(entity, 0, 100_000.0, tick, now);
                }
                ModAction::Respawn { entity } => {
                    if let Some(id) = self.player_handle_for_wire(entity) {
                        if let Some(state) = self.player_body_mut(id) {
                            state.respawn_at = Some(now);
                        }
                    } else if let Some(&ecs_entity) = self.actors_index().by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<BotState>(ecs_entity) {
                            state.respawn_at = Some(now);
                        }
                    }
                }
                ModAction::AddHealthPool {
                    entity,
                    kind,
                    amount,
                } => {
                    if !amount.is_finite() || amount <= 0.0 {
                        continue;
                    }
                    let pool_id = 0x0d80_7700_0000_0000_u64 | u64::from(tick & 0xffff);
                    if let Some(&ecs_entity) = self.actors_index().players_by_wire.get(&entity) {
                        if let Some(state) = self.world.get_mut::<PlayerBodyState>(ecs_entity) {
                            let state = state.into_inner();
                            if state.alive() {
                                if let Some(runtime) = state.runtime.as_deref_mut() {
                                    // Temporary shields replicate via the native named shield slot.
                                    let _ = runtime;
                                }
                                // Heal + add temporary shield pool when vitals support it.
                                let _ = kind;
                                state.heal(amount);
                                if let Some(component) = state.take_health_update() {
                                    self.events_mut().scripted_health.push(EntityUpdate {
                                        entity,
                                        operation: Some(Operation::Update(vec![component])),
                                        ..Default::default()
                                    });
                                }
                            }
                        }
                    } else if let Some(&ecs_entity) = self.actors_index().by_wire.get(&entity) {
                        if let Some(state) = self.world.get_mut::<BotState>(ecs_entity) {
                            let state = state.into_inner();
                            let update = if !state.bot.dead {
                                if kind.eq_ignore_ascii_case("shield") {
                                    let _ =
                                        state.vitals.add_temporary_shield(pool_id, amount, true);
                                } else {
                                    state.vitals.heal(amount);
                                }
                                Some(bot_health_update(state, false))
                            } else {
                                None
                            };
                            if let Some(update) = update {
                                self.events_mut().scripted_health.push(update);
                            }
                        }
                    }
                }
                ModAction::ApplyImpulse { entity, velocity } => {
                    let change = VelocityChange::Impulse(velocity);
                    if !change.valid() {
                        continue;
                    }
                    if let Some(&ecs_entity) = self.actors_index().players_by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs_entity) {
                            state.mover.queue_velocity_change(tick, change);
                        }
                    } else if let Some(&ecs_entity) = self.actors_index().by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<BotState>(ecs_entity) {
                            state.bot.queue_velocity_changes(vec![(tick, change)]);
                        }
                    }
                }
                ModAction::SetVelocity { entity, velocity } => {
                    if !velocity.iter().all(|v| v.is_finite()) {
                        continue;
                    }
                    if let Some(&ecs_entity) = self.actors_index().players_by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs_entity) {
                            let cur = state.mover.pose().velocity;
                            let delta = [
                                velocity[0] - cur[0],
                                velocity[1] - cur[1],
                                velocity[2] - cur[2],
                            ];
                            let change = VelocityChange::Delta(delta);
                            if change.valid() {
                                state.mover.queue_velocity_change(tick, change);
                            }
                        }
                    } else if let Some(&ecs_entity) = self.actors_index().by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<BotState>(ecs_entity) {
                            state.bot.set_mod_velocity(velocity, tick);
                        }
                    }
                }
                ModAction::Teleport { entity, position } => {
                    let Some(reloc) = Relocation::new(position) else {
                        continue;
                    };
                    if let Some(&ecs_entity) = self.actors_index().players_by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs_entity) {
                            state
                                .mover
                                .force_scripted_motion(tick, ScriptedMotion::Teleport(reloc));
                        }
                    } else if let Some(&ecs_entity) = self.actors_index().by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<BotState>(ecs_entity) {
                            state.bot.position = position;
                        }
                    }
                }
                ModAction::SetFacing { entity, yaw, pitch } => {
                    if !yaw.is_finite() || !pitch.is_finite() {
                        continue;
                    }
                    if let Some(&ecs_entity) = self.actors_index().players_by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs_entity) {
                            let y = ((yaw.rem_euclid(360.0) * 65536.0 / 360.0).round() as i32)
                                as i16 as i32;
                            let p = (pitch.clamp(-89.0, 89.0) * 65536.0 / 360.0).round() as i32;
                            state.mover.set_mod_facing(y, p);
                        }
                    } else if let Some(&ecs_entity) = self.actors_index().by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<BotState>(ecs_entity) {
                            state.bot.set_mod_facing(yaw, pitch, tick);
                        }
                    }
                }
                ModAction::SetSpeedScale { entity, scale } => {
                    if scale.is_finite() && scale > 0.0 {
                        self.services_mut()
                            .mod_state
                            .player_speed_overrides
                            .insert(entity, scale);
                        self.sync_player_mod_state();
                    }
                }
                ModAction::SetGravityScale { entity, scale } => {
                    if scale.is_finite() && scale > 0.0 {
                        self.services_mut()
                            .mod_state
                            .player_gravity_overrides
                            .insert(entity, scale);
                        self.sync_player_mod_state();
                    }
                }
                ModAction::SetDamageScale { entity, scale } => {
                    if scale.is_finite() && scale >= 0.0 {
                        self.services_mut()
                            .mod_state
                            .actor_damage_scales
                            .insert(entity, scale);
                    }
                }
                ModAction::SetDamageTakenScale { entity, scale } => {
                    if scale.is_finite() && scale >= 0.0 {
                        self.services_mut()
                            .mod_state
                            .actor_damage_taken_scales
                            .insert(entity, scale);
                    }
                }
                ModAction::SetHealingScale { entity, scale } => {
                    if scale.is_finite() && scale >= 0.0 {
                        self.services_mut()
                            .mod_state
                            .actor_healing_scales
                            .insert(entity, scale);
                    }
                }
                ModAction::PlayEmote { entity, slot } => {
                    let guid = EMOTE_WHEEL_ACTIONS[usize::from(slot.min(3))];
                    if let Some(&ecs_entity) = self.actors_index().players_by_wire.get(&entity) {
                        let triggered = self
                            .world
                            .get_mut::<PlayerBodyState>(ecs_entity)
                            .and_then(|mut s| {
                                let rt = s.runtime.as_deref_mut()?;
                                let _ = rt.queue_wheel_selection(
                                    ClientWheelAction::synthetic(guid),
                                    None,
                                );
                                Some(())
                            })
                            .is_some();
                        if triggered && !self.hook_silenced("on_emote") {
                            if let Some(snap) = self.snapshot_player_for_mod(entity) {
                                let (ctx, world_view) =
                                    self.build_mod_context_and_world(tick, now, Some(entity));
                                let gen_id = self.services().mod_state.last_generation;
                                let outcome = self.with_room_script(|script, _| {
                                    script.on_emote_with_world(&ctx, &snap, slot, &world_view)
                                });
                                if let Some(res) = outcome {
                                    match res {
                                        Ok(follow) => self.apply_mod_actions(follow, tick, now),
                                        Err(e) => self.log_mod_fault(gen_id, "on_emote", e),
                                    }
                                }
                            }
                        }
                    } else if let Some(&ecs_entity) = self.actors_index().by_wire.get(&entity) {
                        if let Some(state) = self.world.get::<BotState>(ecs_entity) {
                            let base_y = state.bot.position[1];
                            self.services_mut().mod_state.bot_ai_modes.insert(
                                entity,
                                BotModAi::Dance {
                                    base_y,
                                    until_tick: Some(tick.saturating_add(280)), // ~4.5s dance
                                },
                            );
                        }
                    }
                }
                ModAction::PlayVoiceline { entity, slot } => {
                    let guid = VOICELINE_WHEEL_ACTIONS[usize::from(slot.min(3))];
                    self.trigger_player_wheel_action(entity, guid);
                }
                ModAction::PlaceSpray { entity, slot } => {
                    let guid = SPRAY_WHEEL_ACTIONS[usize::from(slot.min(3))];
                    self.trigger_player_wheel_action(entity, guid);
                }
                ModAction::Communication { entity, kind } => {
                    let guid = match kind.to_ascii_lowercase().as_str() {
                        "need_healing" | "heal" => NEED_HEALING_WHEEL_ACTION,
                        "thanks" | "thank_you" => THANKS_WHEEL_ACTION,
                        _ => GREETING_WHEEL_ACTION,
                    };
                    self.trigger_player_wheel_action(entity, guid);
                }
                ModAction::PlayVoiceCue { entity, stimulus } => {
                    if stimulus == 0 {
                        continue;
                    }
                    let Some(source) = self.sample_health_body(entity) else {
                        continue;
                    };
                    let source_id = source.identity();
                    let listeners: Vec<(u32, BodyId)> = self
                        .actors_index()
                        .players_by_wire
                        .values()
                        .filter_map(|&e| self.world.get::<PlayerBodyState>(e))
                        .filter(|p| p.alive())
                        .map(|p| (p.owner, p.id))
                        .collect();
                    for (owner, listener) in listeners {
                        self.events_mut().player_cues.push(PlayerRoomCue {
                            owner,
                            listener,
                            source: source_id,
                            notice: CombatNotice::Voice {
                                anchor: entity,
                                speaker: entity,
                                listener: listener.entity,
                                stimulus,
                                line: 0,
                            },
                        });
                    }
                }
                ModAction::SetHero { entity, hero } => {
                    let hero_guid = self
                        .services()
                        .mod_state
                        .heroes
                        .as_deref()
                        .and_then(|cat| cat.find_hero(&hero))
                        .map(|h| h.guid)
                        .or_else(|| orpheus_core::parse_guid(&hero));
                    if let (Some(hero_guid), Some(&ecs_entity)) =
                        (hero_guid, self.actors_index().players_by_wire.get(&entity))
                    {
                        if let Some(owner) = self
                            .world
                            .get::<PlayerBodyState>(ecs_entity)
                            .map(|state| state.owner)
                        {
                            self.services_mut()
                                .mod_state
                                .pending_hero_switches
                                .insert(owner, hero_guid);
                        }
                    }
                }
                ModAction::SetStatus {
                    entity,
                    status,
                    duration,
                } => {
                    let ticks = (duration / TICK_PERIOD.as_secs_f64()).round().max(1.0) as u32;
                    let until = tick.saturating_add(ticks);
                    match status.to_ascii_lowercase().as_str() {
                        "stun" | "stunned" => self.apply_actor_stun(entity, tick, ticks),
                        "sleep" | "asleep" => {
                            self.apply_actor_stun(entity, tick, ticks);
                            if let Some(mut entry) = self.actor_status_mut(entity) {
                                entry.sleep_until =
                                    Some(entry.sleep_until.map_or(until, |cur| cur.max(until)));
                            }
                        }
                        "freeze" | "frozen" => {
                            self.apply_actor_stun(entity, tick, ticks);
                            if let Some(mut entry) = self.actor_status_mut(entity) {
                                entry.chill_stacks = 100;
                                entry.chill_last_tick = tick;
                            }
                        }
                        "anti_heal" | "antiheal" => {
                            if let Some(mut entry) = self.actor_status_mut(entity) {
                                entry.anti_heal_until =
                                    Some(entry.anti_heal_until.map_or(until, |cur| cur.max(until)));
                            }
                        }
                        "heal_boost" | "healboost" => {
                            if let Some(mut entry) = self.actor_status_mut(entity) {
                                entry.heal_boost_until = Some(
                                    entry.heal_boost_until.map_or(until, |cur| cur.max(until)),
                                );
                            }
                        }
                        "hack" | "hacked" => {
                            if let Some(mut entry) = self.actor_status_mut(entity) {
                                entry.hacked_until =
                                    Some(entry.hacked_until.map_or(until, |cur| cur.max(until)));
                            }
                        }
                        "invulnerable" | "invuln" => {
                            if let Some(mut entry) = self.actor_status_mut(entity) {
                                entry.invulnerable_until = Some(
                                    entry.invulnerable_until.map_or(until, |cur| cur.max(until)),
                                );
                            }
                        }
                        "cc_immune" | "fortify" => {
                            if let Some(mut entry) = self.actor_status_mut(entity) {
                                entry.cc_immune_until =
                                    Some(entry.cc_immune_until.map_or(until, |cur| cur.max(until)));
                            }
                        }
                        _ => {}
                    }
                }
                ModAction::ClearStatus { entity, status } => {
                    let name = status.to_ascii_lowercase();
                    if name == "all" {
                        self.remove_actor_status(entity);
                        self.clear_actor_stun_controls(entity);
                    } else {
                        let mut clear_stun = false;
                        if let Some(mut entry) = self.actor_status_mut(entity) {
                            match name.as_str() {
                                "stun" | "stunned" => {
                                    entry.stunned_until = None;
                                    clear_stun = true;
                                }
                                "sleep" | "asleep" => {
                                    entry.sleep_until = None;
                                    entry.stunned_until = None;
                                    clear_stun = true;
                                }
                                "freeze" | "frozen" => {
                                    entry.chill_stacks = 0;
                                    entry.stunned_until = None;
                                    clear_stun = true;
                                }
                                "anti_heal" | "antiheal" => entry.anti_heal_until = None,
                                "heal_boost" | "healboost" => entry.heal_boost_until = None,
                                "hack" | "hacked" => entry.hacked_until = None,
                                "invulnerable" | "invuln" => entry.invulnerable_until = None,
                                "cc_immune" | "fortify" => entry.cc_immune_until = None,
                                _ => {}
                            }
                        }
                        if clear_stun {
                            self.clear_actor_stun_controls(entity);
                        }
                    }
                }
                ModAction::SetUltCharge { entity, percent } => {
                    if let Some(&ecs_entity) = self.actors_index().players_by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs_entity) {
                            if let Some(rt) = state.runtime.as_deref_mut() {
                                let _ = rt.set_ult_charge_percent(percent);
                            }
                        }
                    }
                }
                ModAction::AddUltCharge { entity, amount } => {
                    if let Some(&ecs_entity) = self.actors_index().players_by_wire.get(&entity) {
                        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs_entity) {
                            if let Some(rt) = state.runtime.as_deref_mut() {
                                let _ = rt.add_ult_charge_points(amount);
                            }
                        }
                    }
                }
                ModAction::ResetCooldowns { entity } => {
                    if let Some(ecs_entity) = self.resolve_mod_player_ecs(entity) {
                        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs_entity) {
                            if let Some(rt) = state.runtime.as_deref_mut() {
                                let _ = rt.reset_all_cooldowns();
                            }
                        }
                    }
                }
                ModAction::SetSkin { entity, skin } => {
                    if let Some(ecs_entity) = self.resolve_mod_player_ecs(entity) {
                        if let Some((owner, hero_guid)) = self
                            .world
                            .get::<PlayerBodyState>(ecs_entity)
                            .map(|s| (s.owner, s.hero))
                        {
                            let resolved_guid = match skin {
                                ModSkinTarget::Guid(g) => g,
                                ModSkinTarget::Name(ref name) => self
                                    .config()
                                    .skin_resolver
                                    .resolve_for_hero_guid(name, hero_guid)
                                    .or_else(|| orpheus_core::parse_guid(name))
                                    .unwrap_or(0),
                            };
                            let snapshot = {
                                let entry = self
                                    .services_mut()
                                    .mod_state
                                    .skin_overrides
                                    .entry(owner)
                                    .or_default();
                                entry.skin_guid = Some(resolved_guid);
                                *entry
                            };
                            self.services_mut()
                                .mod_state
                                .pending_skin_updates
                                .insert(owner, Some(snapshot));
                        }
                    }
                }
                ModAction::SetWeaponSkin { entity, golden } => {
                    if let Some(ecs_entity) = self.resolve_mod_player_ecs(entity) {
                        if let Some(owner) = self
                            .world
                            .get::<PlayerBodyState>(ecs_entity)
                            .map(|s| s.owner)
                        {
                            let snapshot = {
                                let entry = self
                                    .services_mut()
                                    .mod_state
                                    .skin_overrides
                                    .entry(owner)
                                    .or_default();
                                entry.golden = Some(golden);
                                *entry
                            };
                            self.services_mut()
                                .mod_state
                                .pending_skin_updates
                                .insert(owner, Some(snapshot));
                        }
                    }
                }
                ModAction::ClearSkinOverride { entity } => {
                    if let Some(ecs_entity) = self.resolve_mod_player_ecs(entity) {
                        if let Some(owner) = self
                            .world
                            .get::<PlayerBodyState>(ecs_entity)
                            .map(|s| s.owner)
                        {
                            self.services_mut().mod_state.skin_overrides.remove(&owner);
                            self.services_mut()
                                .mod_state
                                .pending_skin_updates
                                .insert(owner, None);
                        }
                    }
                }
                ModAction::TriggerUltimate { entity } => {
                    if let Some(ecs_entity) = self.resolve_mod_player_ecs(entity) {
                        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs_entity) {
                            if let Some(rt) = state.runtime.as_deref_mut() {
                                let _ = rt.set_ult_charge_percent(100.0);
                            }
                            state.pending_mod_buttons |= 0x0020;
                        }
                    }
                }
                ModAction::TriggerAbility { entity, slot } => {
                    let mask = match slot.to_ascii_lowercase().as_str() {
                        "primary" => FIRE,
                        "secondary" => SECONDARY,
                        "ability1" | "shift" => 0x0008,
                        "ability2" | "e" => 0x0010,
                        "ultimate" | "q" => 0x0020,
                        "melee" => 0x0800,
                        _ => 0,
                    };
                    if mask != 0 {
                        if let Some(ecs_entity) = self.resolve_mod_player_ecs(entity) {
                            if let Some(mut state) =
                                self.world.get_mut::<PlayerBodyState>(ecs_entity)
                            {
                                if let Some(rt) = state.runtime.as_deref_mut() {
                                    let _ = rt.reset_all_cooldowns();
                                    if mask == 0x0020 {
                                        let _ = rt.set_ult_charge_percent(100.0);
                                    }
                                }
                                state.pending_mod_buttons |= mask;
                            }
                        }
                    }
                }
                ModAction::SpawnBot {
                    hero,
                    team,
                    position,
                    name,
                } => {
                    self.spawn_mod_bot(&hero, team, position, name, tick);
                }
                ModAction::DespawnBot { entity } => {
                    self.despawn_mod_bot(entity);
                }
                ModAction::SetBotAi { entity, mode } => {
                    if let Some(&ecs_entity) = self.actors_index().by_wire.get(&entity) {
                        let base_y = self
                            .world
                            .get::<BotState>(ecs_entity)
                            .map_or(0.0, |s| s.bot.position[1]);
                        match mode.to_ascii_lowercase().as_str() {
                            "idle" => {
                                self.services_mut()
                                    .mod_state
                                    .bot_ai_modes
                                    .insert(entity, BotModAi::Idle);
                            }
                            "dance" | "emote" => {
                                self.services_mut().mod_state.bot_ai_modes.insert(
                                    entity,
                                    BotModAi::Dance {
                                        base_y,
                                        until_tick: None,
                                    },
                                );
                            }
                            "follow" => {
                                self.services_mut()
                                    .mod_state
                                    .bot_ai_modes
                                    .insert(entity, BotModAi::Follow);
                            }
                            _ => {
                                self.services_mut().mod_state.bot_ai_modes.remove(&entity);
                            }
                        }
                    }
                }
                ModAction::SpawnProjectile {
                    source,
                    origin,
                    direction,
                    speed,
                    damage,
                    radius,
                    gravity,
                } => {
                    if self.services().mod_state.custom_projectiles.len() < MAX_CUSTOM_PROJECTILES {
                        let len = (direction[0] * direction[0]
                            + direction[1] * direction[1]
                            + direction[2] * direction[2])
                            .sqrt();
                        if len.is_finite() && len > 1e-6 {
                            let velocity = [
                                direction[0] / len * speed,
                                direction[1] / len * speed,
                                direction[2] / len * speed,
                            ];
                            self.services_mut().mod_state.custom_projectiles.push(
                                CustomProjectile {
                                    source,
                                    position: origin,
                                    velocity,
                                    damage,
                                    radius,
                                    gravity,
                                    ttl_ticks: 300, // 5 seconds max flight
                                },
                            );
                        }
                    }
                }
                ModAction::SetTimeScale { scale } => {
                    if scale.is_finite() && scale > 0.0 {
                        self.services_mut().mod_state.active_rules.time_scale =
                            scale.clamp(0.1, 3.0);
                        self.sync_player_mod_state();
                    }
                }
                ModAction::ResetInteractiveProp { prop_id } => {
                    self.interactive_props_mut().reset_prop(prop_id);
                }
                ModAction::ApplyPropImpulse { prop_id, velocity } => {
                    if let Some(prop) = self.interactive_props_mut().props.get_mut(&prop_id) {
                        prop.velocity[0] += velocity[0];
                        prop.velocity[1] += velocity[1];
                        prop.velocity[2] += velocity[2];
                    }
                }
                ModAction::SetRoomRule { key, value } => {
                    if !value.is_finite() {
                        continue;
                    }
                    match key.as_str() {
                        "damage_scale" if value >= 0.0 => {
                            self.services_mut().mod_state.active_rules.damage_scale = value;
                        }
                        "healing_scale" if value >= 0.0 => {
                            self.services_mut().mod_state.active_rules.healing_scale = value;
                        }
                        "gravity_scale" if value > 0.0 => {
                            self.services_mut().mod_state.active_rules.gravity_scale = value;
                            self.sync_player_mod_state();
                        }
                        "speed_scale" if value > 0.0 => {
                            self.services_mut().mod_state.active_rules.speed_scale = value;
                            self.sync_player_mod_state();
                        }
                        "ult_charge_scale" if value >= 0.0 => {
                            self.services_mut().mod_state.active_rules.ult_charge_scale = value;
                            self.sync_player_mod_state();
                        }
                        "cooldown_scale" if value > 0.0 => {
                            self.services_mut().mod_state.active_rules.cooldown_scale = value;
                            self.sync_player_mod_state();
                        }
                        "time_scale" if value > 0.0 => {
                            self.services_mut().mod_state.active_rules.time_scale =
                                value.clamp(0.1, 3.0);
                            self.sync_player_mod_state();
                        }
                        "friendly_fire" => {
                            self.services_mut().mod_state.active_rules.friendly_fire = value != 0.0;
                        }
                        _ => {}
                    }
                }
                ModAction::BroadcastChat { text }
                | ModAction::SendChat { text, .. }
                | ModAction::Announce { text } => {
                    eprintln!("[mod] {text}");
                    if self.services().mod_state.broadcast_log.len() >= MAX_BROADCAST_LOG {
                        self.services_mut().mod_state.broadcast_log.remove(0);
                    }
                    self.services_mut()
                        .mod_state
                        .broadcast_log
                        .push(text.clone());
                    if self.services().mod_state.pending_chat_replies.len()
                        >= MAX_PENDING_CHAT_REPLIES
                    {
                        self.services_mut()
                            .mod_state
                            .pending_chat_replies
                            .pop_front();
                    }
                    self.services_mut()
                        .mod_state
                        .pending_chat_replies
                        .push_back(text);
                }
            }
        }
    }

    pub(super) fn trigger_player_wheel_action(&mut self, wire: u32, action_guid: u64) {
        if let Some(&ecs_entity) = self.actors_index().players_by_wire.get(&wire) {
            if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs_entity) {
                if state.alive() {
                    if let Some(rt) = state.runtime.as_deref_mut() {
                        let _ = rt
                            .queue_wheel_selection(ClientWheelAction::synthetic(action_guid), None);
                    }
                }
            }
        }
    }

    pub(super) fn clear_actor_stun_controls(&mut self, wire: u32) {
        if let Ok(Some(state)) = self.state_mut(wire) {
            state.bot.clear_stun();
        } else if let Some(id) = self.player_handle_for_wire(wire) {
            if let Some(player) = self.player_body_mut(id) {
                player.mover.clear_stun();
            }
        }
    }

    pub(super) fn spawn_mod_bot(
        &mut self,
        hero_query: &str,
        team: u8,
        position: [f64; 3],
        name: Option<String>,
        tick: u32,
    ) {
        if self.services_mut().mod_state.spawned_mod_bots.len() >= MAX_MOD_SPAWNED_BOTS {
            return;
        }
        let resolved = self
            .services()
            .mod_state
            .heroes
            .as_deref()
            .and_then(|cat| cat.find_hero(hero_query))
            .map(|h| (h.guid, h.body, h.name.clone()));
        let (hero, body, default_name) = match resolved {
            Some(found) => found,
            None => {
                // Fallback to the first seated bot's template in this room so even rooms without
                // HeroCatalog can spawn bots cleanly without hardcoding any GUID.
                let Some(template) = self
                    .actors_index()
                    .by_wire
                    .values()
                    .find_map(|&e| self.world.get::<BotState>(e))
                    .map(|s| (s.bot.spawn.hero, s.bot.spawn.body, s.bot.spawn.name.clone()))
                else {
                    return;
                };
                template
            }
        };
        let wire = self.actors_index().next_bot;
        if !(BOT_ENTITY..0xd000_0000).contains(&wire)
            || self.actors_index().by_wire.contains_key(&wire)
        {
            return;
        }
        self.actors_index_mut().next_bot = wire.saturating_add(1);
        let display_name = name.unwrap_or(default_name);
        let health = 200.0;
        let bot = Bot::mod_spawned(
            wire,
            hero,
            body,
            display_name,
            team.min(1),
            health,
            position,
            0,
            tick,
        );
        let vitals = Vitals::new(health, 0.0, 0.0);
        if let Ok(update) = bot_create(&bot, Some(&vitals)) {
            let state = BotState {
                bot,
                vitals,
                history: crate::game_hitscan::TargetHistory::new(None),
                respawn_at: None,
                resurrect_pending: None,
                enemy: None,
                stock_script: None,
                base_target_tags: Default::default(),
            };
            let entity = self.world.spawn(state).id();
            self.actors_index_mut().by_wire.insert(wire, entity);
            self.events_mut().created.push(update);
            self.services_mut().mod_state.spawned_mod_bots.push(wire);
        }
    }

    pub(super) fn despawn_mod_bot(&mut self, wire: u32) {
        if let Some(ecs_entity) = self.actors_index_mut().by_wire.shift_remove(&wire) {
            self.world.despawn(ecs_entity);
            self.remove_actor_status(wire);
            self.services_mut().mod_state.bot_ai_modes.remove(&wire);
            self.services_mut()
                .mod_state
                .spawned_mod_bots
                .retain(|&w| w != wire);
            Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(wire);
            self.events_mut().retired_enemies.push(wire);
        }
    }

    pub(super) fn actor_current_health(&self, wire: u32) -> Option<f64> {
        if let Some(&entity) = self.actors_index().players_by_wire.get(&wire) {
            return self
                .world
                .get::<PlayerBodyState>(entity)
                .and_then(|state| state.vitals())
                .map(crate::vitals::Vitals::total);
        }
        if let Some(&entity) = self.actors_index().by_wire.get(&wire) {
            return self
                .world
                .get::<BotState>(entity)
                .map(|state| state.vitals.total());
        }
        None
    }

    pub(super) fn apply_mod_heal(&mut self, wire: u32, amount: f64) {
        if let Some(&entity) = self.actors_index().players_by_wire.get(&wire) {
            if let Some(state) = self.world.get_mut::<PlayerBodyState>(entity) {
                let state = state.into_inner();
                if state.alive() && state.vitals().is_some() {
                    let healed = state.heal(amount);
                    if healed > 0.0 {
                        if let Some(component) = state.take_health_update() {
                            self.events_mut().scripted_health.push(EntityUpdate {
                                entity: wire,
                                operation: Some(Operation::Update(vec![component])),
                                ..Default::default()
                            });
                        }
                    }
                }
            }
            return;
        }
        if let Some(&entity) = self.actors_index().by_wire.get(&wire) {
            let update = self.world.get_mut::<BotState>(entity).and_then(|state| {
                let state = state.into_inner();
                if state.bot.dead {
                    return None;
                }
                let healed = state.vitals.heal(amount);
                if healed > 0.0 {
                    if let Some(script) = &mut state.stock_script {
                        script.on_heal(wire, state.vitals.total(), healed);
                    }
                    Some(bot_health_update(state, false))
                } else {
                    None
                }
            });
            if let Some(update) = update {
                self.events_mut().scripted_health.push(update);
            }
        }
    }

    pub(super) fn apply_mod_direct_damage(
        &mut self,
        wire: u32,
        source: u32,
        amount: f64,
        tick: u32,
        now: Duration,
    ) {
        let death = Death {
            time: now.as_secs_f64(),
            frame: tick,
            killer: source,
        };
        if let Some(id) = self.player_handle_for_wire(wire) {
            let victim_team = self.player_body(id).map_or(0, |s| s.team);
            if let Some((owner, outcome, health)) =
                self.damage_player_body_by_wire(id, amount, death, None)
            {
                self.events_mut().scripted_health.extend(health);
                if outcome.dealt > 0.0 || outcome.killed {
                    self.record_actor_hurt_voice(wire, false, source, false, outcome.killed, tick);
                }
                if outcome.killed {
                    self.remove_actor_status(wire);
                    self.events_mut().player_deaths.push(PlayerDeath {
                        owner,
                        body: id,
                        source,
                        killed_by: source != 0 && source != wire,
                    });
                    self.record_enemy_elimination(source, wire, victim_team, tick);
                    self.mod_on_kill(source, wire, false, tick, now);
                }
            }
            return;
        }
        if let Some(&entity) = self.actors_index().by_wire.get(&wire) {
            let result = self.world.get_mut::<BotState>(entity).and_then(|state| {
                let state = state.into_inner();
                let team = state.bot.spawn.team;
                let dmg = Self::damage_bot_with_hit(state, amount, death, now, None)?;
                if dmg.killed && state.respawn_at.is_none() {
                    state.respawn_at = Some(now.saturating_add(BOT_RESPAWN_TIME));
                }
                let update = bot_health_update(state, dmg.killed);
                Some((team, dmg, update))
            });
            if let Some((victim_team, dmg, update)) = result {
                self.events_mut().scripted_health.push(update);
                if dmg.dealt > 0.0 || dmg.killed {
                    self.record_actor_hurt_voice(wire, true, source, false, dmg.killed, tick);
                }
                if dmg.killed {
                    self.record_enemy_elimination(source, wire, victim_team, tick);
                    self.mod_on_kill(source, wire, false, tick, now);
                }
            }
        }
    }
}
