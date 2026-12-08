//! Settle authored map hazards from a room's final actor poses.

use std::time::Duration;

use crate::{map_environment::MapEnvironment, vitals::Death};

use super::{
    CombatError, Entity, HealthPackComponent, JumpPadCooldownComponent, PlayerBodyState,
    RoomSimulation, health::HealthEffect,
};

#[cfg(test)]
mod tests;

impl RoomSimulation {
    pub(super) fn ultimate_station_creates(&self) -> Vec<crate::world::EntityUpdate> {
        use crate::world::{Create, EntityUpdate, Operation};
        let Some(station) = &self.config().environment.ultimate_station else {
            return Vec::new();
        };
        // Static room IDs below the first player's allocation for the synthetic
        // Practice Range convenience station; entity definitions come from config.
        const STATION_ENTITY_BASE: u32 = 0xa000_00e8;
        station
            .visuals
            .iter()
            .enumerate()
            .filter_map(|(index, visual)| {
                let definition = visual.definition_guid()?;
                let entity = STATION_ENTITY_BASE.checked_add(index as u32)?;
                let mut create = Create::new(definition, vec![]);
                let [x, y, z] = station.position;
                create.position = [x as f32, (y + visual.height_offset) as f32, z as f32];
                Some(EntityUpdate {
                    entity,
                    operation: Some(Operation::Create(Box::new(create))),
                    ..Default::default()
                })
            })
            .collect()
    }

    fn step_ultimate_station(&mut self) {
        let Some(station) = self.config().environment.ultimate_station.clone() else {
            return;
        };
        let entities: Vec<Entity> = self
            .actors_index()
            .players_by_wire
            .values()
            .copied()
            .collect();
        for entity in entities {
            let Some(mut body) = self.world.get_mut::<PlayerBodyState>(entity) else {
                continue;
            };
            if !body.alive() || !station.contains(body.mover.pose().position) {
                body.used_ultimate_station = false;
                continue;
            }
            if !body.used_ultimate_station {
                let body_wire = body.id.entity;
                if let Some(runtime) = body.runtime.as_mut() {
                    body.used_ultimate_station = runtime.refill_ultimate().unwrap_or_else(|e| {
                        eprintln!("ultimate station: could not charge body {body_wire:08x}: {e}");
                        true
                    });
                }
            }
        }
    }

    pub fn spawn_room_visuals(
        &self,
    ) -> Option<(
        &[crate::map_environment::SpawnRoomVisual],
        crate::script_snapshot_wire::SnapshotEncoder<'_>,
    )> {
        let config = self.config();
        let (graphs, _) = config.script_graphs.as_ref()?;
        let codecs = config.script_codecs.as_deref()?;
        Some((
            &config.environment.spawn_room_visuals,
            crate::script_snapshot_wire::SnapshotEncoder::new(graphs, codecs),
        ))
    }

    pub fn in_hero_change_room(
        &self,
        mode: u64,
        team: u8,
        feet: [f64; 3],
        active_spawn: [f64; 3],
    ) -> bool {
        self.config()
            .environment
            .allows_hero_change(mode, team, feet, active_spawn)
    }

    pub fn health_pack_placements(&self, tick: u32) -> Vec<(u32, bool)> {
        let mut by_index: Vec<(usize, HealthPackComponent)> = self
            .world
            .iter_entities()
            .filter_map(|e| e.get::<HealthPackComponent>().map(|c| (c.index, *c)))
            .collect();
        by_index.sort_by_key(|(idx, _)| *idx);
        self.config()
            .environment
            .health_packs()
            .iter()
            .enumerate()
            .filter_map(|(idx, pack)| {
                let placeable = pack.placeable?;
                let ready_at = by_index
                    .iter()
                    .find(|(i, _)| *i == idx)
                    .map_or(0, |(_, c)| c.ready_at_tick);
                Some((placeable, tick >= ready_at))
            })
            .collect()
    }

    fn sync_health_pack_entities(&mut self) {
        let specs: Vec<_> = self.config().environment.health_packs().to_vec();
        let existing_count = self
            .world
            .iter_entities()
            .filter(|e| e.get::<HealthPackComponent>().is_some())
            .count();
        if existing_count == specs.len() {
            return;
        }
        let stale: Vec<Entity> = self
            .world
            .iter_entities()
            .filter_map(|e| e.get::<HealthPackComponent>().map(|_| e.id()))
            .collect();
        for entity in stale {
            let _ = self.world.despawn(entity);
        }
        for (index, pack) in specs.into_iter().enumerate() {
            self.world.spawn(HealthPackComponent {
                index,
                position: pack.position,
                ready_at_tick: 0,
                hacked_by: None,
                last_picker: 0,
                generation: 0,
                was_cooling_down: false,
                cooldown_ticks: 0,
            });
        }
    }

    pub fn set_environment(&mut self, environment: MapEnvironment) {
        let stale: Vec<Entity> = self
            .world
            .iter_entities()
            .filter_map(|e| e.get::<HealthPackComponent>().map(|_| e.id()))
            .collect();
        for entity in stale {
            let _ = self.world.despawn(entity);
        }
        let specs: Vec<_> = environment.health_packs().to_vec();
        self.config_mut().environment = environment;
        for (index, pack) in specs.into_iter().enumerate() {
            self.world.spawn(HealthPackComponent {
                index,
                position: pack.position,
                ready_at_tick: 0,
                hacked_by: None,
                last_picker: 0,
                generation: 0,
                was_cooling_down: false,
                cooldown_ticks: 0,
            });
        }
    }

    pub fn player_respawn_delay(&self, mode: u64) -> Option<Duration> {
        self.config().environment.player_respawn_delay(mode)
    }

    pub(crate) fn hack_health_pack(&mut self, position: [f64; 3], team: u8, tick: u32) -> bool {
        self.sync_health_pack_entities();
        const HEALTH_PACK_INTERACT_RANGE: f64 = 15.0;
        const HEALTH_PACK_HACK_TICKS: u32 = 62 * 45;
        let mut best: Option<(Entity, f64)> = None;
        for e in self.world.iter_entities() {
            let Some(pack) = e.get::<HealthPackComponent>() else {
                continue;
            };
            let d = (pack.position[0] - position[0])
                .hypot(pack.position[1] - position[1])
                .hypot(pack.position[2] - position[2]);
            if d <= HEALTH_PACK_INTERACT_RANGE && best.is_none_or(|(_, prev)| d < prev) {
                best = Some((e.id(), d));
            }
        }
        let Some((entity, _)) = best else {
            return false;
        };
        if let Some(mut pack) = self.world.get_mut::<HealthPackComponent>(entity) {
            pack.hacked_by = Some((team, tick.saturating_add(HEALTH_PACK_HACK_TICKS)));
            return true;
        }
        false
    }

    pub(crate) fn health_pack_visual_states(
        &self,
        tick: u32,
    ) -> Vec<crate::game_combat::HealthPackVisual> {
        let mut by_index: Vec<(usize, HealthPackComponent)> = self
            .world
            .iter_entities()
            .filter_map(|e| e.get::<HealthPackComponent>().map(|c| (c.index, *c)))
            .collect();
        by_index.sort_by_key(|(idx, _)| *idx);
        let packs = self.config().environment.health_packs();
        packs
            .iter()
            .enumerate()
            .map(|(idx, pack)| {
                let state = by_index.iter().find(|(i, _)| *i == idx).map(|(_, c)| *c);
                let ready_at = state.map_or(0, |s| s.ready_at_tick);
                let ready = tick >= ready_at;
                let hacked = state.is_some_and(|s| s.hacked_by.is_some());
                let cooldown_ticks = state.map_or(0, |s| s.cooldown_ticks);
                let total_ticks = if cooldown_ticks > 0 {
                    cooldown_ticks
                } else {
                    pack.respawn_ticks(hacked)
                };
                let cooldown_secs = if pack.mega { 15.0 } else { 10.0 };
                let remaining_ms = if ready {
                    0
                } else {
                    (f64::from(total_ticks) * 16.0).round() as u32
                };
                crate::game_combat::HealthPackVisual {
                    mega: pack.mega,
                    ready,
                    picker: if ready {
                        0
                    } else {
                        state.map_or(0, |s| s.last_picker)
                    },
                    generation: state.map_or(1, |s| s.generation.max(1)),
                    cooldown_secs,
                    remaining_ms,
                }
            })
            .collect()
    }

    pub(crate) fn practice_spawn_room_contains(&self, pos: [f64; 3]) -> bool {
        self.config().map_guid == Some(crate::game_content::PRACTICE_RANGE_MAP)
            && Self::practice_spawn_room_box(pos)
    }

    fn practice_spawn_room_box(pos: [f64; 3]) -> bool {
        (37.0..=63.0).contains(&pos[0])
            && (-1.0..=10.0).contains(&pos[1])
            && (27.0..=50.0).contains(&pos[2])
    }

    pub(crate) fn player_position(&self, wire: u32) -> Option<[f64; 3]> {
        let &entity = self.actors_index().players_by_wire.get(&wire)?;
        let state = self.world.get::<PlayerBodyState>(entity)?;
        Some(state.mover.pose().position)
    }

    /// Whether this room defines hero-select zones (spawn rooms) at all.
    pub(crate) fn hero_select_zoned(&self) -> bool {
        self.config().map_guid == Some(crate::game_content::PRACTICE_RANGE_MAP)
            || self.services().pvp_objective.is_some()
    }

    pub(crate) fn player_in_spawn_room(&self, wire: u32) -> bool {
        let Some(&entity) = self.actors_index().players_by_wire.get(&wire) else {
            return false;
        };
        let Some(state) = self.world.get::<PlayerBodyState>(entity) else {
            return false;
        };
        let pos = state.mover.pose().position;
        let team = state.team;
        if self.config().map_guid == Some(crate::game_content::PRACTICE_RANGE_MAP) {
            team == 0 && self.practice_spawn_room_contains(pos)
        } else if let Some(pvp) = &self.services().pvp_objective {
            pvp.in_healing_room(team, pos)
        } else {
            false
        }
    }

    pub(super) fn settle_environment(
        &mut self,
        tick: u32,
        now: Duration,
    ) -> Result<(), CombatError> {
        self.step_health_packs_and_jump_pads(tick, now)?;
        self.step_ultimate_station();
        #[cfg(any(test, feature = "test-support"))]
        let allow_practice_spawn_heal = !self.config().disable_practice_spawn_heal;
        #[cfg(not(any(test, feature = "test-support")))]
        let allow_practice_spawn_heal = true;
        if self.config().map_guid == Some(crate::game_content::PRACTICE_RANGE_MAP)
            && allow_practice_spawn_heal
        {
            let dt = crate::game_clock::TICK_PERIOD.as_secs_f64();
            let players: Vec<(u32, Entity)> = self
                .actors_index()
                .players_by_wire
                .iter()
                .map(|(&wire, &entity)| (wire, entity))
                .collect();
            for (wire, entity) in players {
                let mut health_update = None;
                if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) {
                    if state.team == 0
                        && state.alive()
                        && Self::practice_spawn_room_box(state.mover.pose().position)
                        && state.heal(400.0 * dt) > 0.0
                    {
                        health_update = state.take_health_update();
                    }
                }
                if let Some(component) = health_update {
                    self.events_mut()
                        .scripted_health
                        .push(crate::world::EntityUpdate {
                            entity: wire,
                            operation: Some(crate::world::Operation::Update(vec![component])),
                            ..Default::default()
                        });
                }
            }
        }
        if self.config().environment.is_empty() {
            return Ok(());
        }

        let mut victims = Vec::new();
        for state in self.states() {
            let state = state?;
            if !state.bot.dead
                && state.vitals.death().is_none()
                && self.config().environment.lethal_at(state.bot.position)
            {
                victims.push(state.bot.entity);
            }
        }
        for (&wire, &entity) in &self.actors_index().players_by_wire {
            let state = self
                .world
                .get::<PlayerBodyState>(entity)
                .ok_or(CombatError::MissingPlayerBody { wire, entity })?;
            if state.id.entity != wire {
                return Err(CombatError::PlayerBodyIdentity {
                    wire,
                    actual: state.id.entity,
                });
            }
            if state.alive()
                && state.vitals().is_some()
                && self
                    .config()
                    .environment
                    .lethal_at(state.mover.pose().position)
            {
                victims.push(wire);
            }
        }

        victims.sort_unstable();
        for wire in victims {
            let killer = self
                .recent_attacker_for_environmental_kill(wire, tick)
                .unwrap_or(0);
            let cause = Death {
                time: now.as_secs_f64(),
                frame: tick,
                killer,
            };
            // Use the boundary death path so even invulnerable or duplicated
            // bodies retire cleanly upon crossing a lethal map volume.
            if let Some(outcome) = self.apply_boundary_death(wire, cause, now)? {
                if killer != 0 && outcome.killed {
                    if let Some((attacker_owner, _)) = self.resolve_player_owner(killer) {
                        self.services_mut().scoreboard.record_elimination_detail(
                            attacker_owner,
                            false,
                            true,
                            false,
                            Self::sim_now_secs(tick),
                        );
                    }
                    self.emit_ability_damage_feedback(
                        killer,
                        wire,
                        tick,
                        (-outcome.delta).max(1.0),
                        true,
                        outcome.elim_fire,
                        None,
                    );
                }
            }
        }
        Ok(())
    }

    fn step_health_packs_and_jump_pads(
        &mut self,
        tick: u32,
        now: Duration,
    ) -> Result<(), CombatError> {
        let pack_specs: Vec<_> = self.config().environment.health_packs().to_vec();
        if !pack_specs.is_empty() {
            self.sync_health_pack_entities();
            let mut pack_entities: Vec<(usize, Entity)> = self
                .world
                .iter_entities()
                .filter_map(|e| e.get::<HealthPackComponent>().map(|c| (c.index, e.id())))
                .collect();
            pack_entities.sort_by_key(|(idx, _)| *idx);

            for &(_, entity) in &pack_entities {
                if let Some(mut state) = self.world.get_mut::<HealthPackComponent>(entity) {
                    if state.hacked_by.is_some_and(|(_, until)| tick >= until) {
                        state.hacked_by = None;
                    }
                    if state.was_cooling_down && tick >= state.ready_at_tick {
                        state.was_cooling_down = false;
                        state.last_picker = 0;
                        state.cooldown_ticks = 0;
                        state.generation = (state.generation.max(1) % 3) + 1;
                    }
                }
            }
            let players: Vec<(u32, u8, [f64; 3], bool)> = self
                .actors_index()
                .players_by_wire
                .iter()
                .filter_map(|(&wire, &entity)| {
                    let p = self.world.get::<PlayerBodyState>(entity)?;
                    let v = p.vitals()?;
                    let wounded = p.alive() && v.total() + 0.5 < v.maximum();
                    Some((wire, p.team, p.mover.pose().position, wounded))
                })
                .collect();
            let mut pickups: Vec<(Entity, usize, u32, f64, bool)> = Vec::new();
            for &(idx, entity) in &pack_entities {
                let Some(st) = self.world.get::<HealthPackComponent>(entity).copied() else {
                    continue;
                };
                if tick < st.ready_at_tick {
                    continue;
                }
                let Some(pack) = pack_specs.get(idx) else {
                    continue;
                };
                for &(wire, team, pos, wounded) in &players {
                    if !wounded {
                        continue;
                    }
                    if st.hacked_by.is_some_and(|(hack_team, _)| hack_team != team) {
                        continue;
                    }
                    let d = (pos[0] - pack.position[0]).hypot(pos[2] - pack.position[2]);
                    let dy = (pos[1] - pack.position[1]).abs();
                    if d <= 1.6 && dy <= 1.5 {
                        pickups.push((
                            entity,
                            idx,
                            wire,
                            pack.heal_amount(),
                            st.hacked_by.is_some(),
                        ));
                        break;
                    }
                }
            }
            let cause = Death {
                time: now.as_secs_f64(),
                frame: tick,
                killer: 0,
            };
            for (entity, idx, wire, amount, hacked) in pickups {
                if let Some(outcome) =
                    self.apply_health(wire, HealthEffect::Heal(amount), cause, now, None)?
                {
                    if outcome.delta > 0.0 {
                        let respawn_ticks = pack_specs[idx].respawn_ticks(hacked);
                        if let Some(mut st) = self.world.get_mut::<HealthPackComponent>(entity) {
                            st.ready_at_tick = tick.saturating_add(respawn_ticks);
                            st.last_picker = wire;
                            st.was_cooling_down = true;
                            st.cooldown_ticks = respawn_ticks;
                        }
                    }
                }
            }
        }
        let pads: Vec<_> = self.config().environment.jump_pads().to_vec();
        if !pads.is_empty() {
            let mut launches = Vec::new();
            for (&wire, &entity) in &self.actors_index().players_by_wire {
                let Some(p) = self.world.get::<PlayerBodyState>(entity) else {
                    continue;
                };
                if !p.alive() {
                    continue;
                }
                if self
                    .world
                    .get::<JumpPadCooldownComponent>(entity)
                    .is_some_and(|cd| tick < cd.ready_tick)
                {
                    continue;
                }
                let pos = p.mover.pose().position;
                for pad in &pads {
                    let d = (pos[0] - pad.position[0]).hypot(pos[2] - pad.position[2]);
                    let dy = (pos[1] - pad.position[1]).abs();
                    if d <= pad.radius && dy <= 1.2 {
                        launches.push((entity, wire, pad.velocity));
                        break;
                    }
                }
            }
            for (entity, wire, vel) in launches {
                self.world
                    .entity_mut(entity)
                    .insert(JumpPadCooldownComponent {
                        ready_tick: tick.saturating_add(24),
                    });
                self.queue_combat_impulse(wire, tick, vel)?;
            }
        }
        let platforms: Vec<_> = self.config().environment.moving_platforms().to_vec();
        if !platforms.is_empty() {
            let dt = crate::game_clock::TICK_PERIOD.as_secs_f64();
            let now_secs = now.as_secs_f64();
            let prev_secs = (now_secs - dt).max(0.0);
            let mut carries = Vec::new();
            for (&wire, &entity) in &self.actors_index().players_by_wire {
                let Some(p) = self.world.get::<PlayerBodyState>(entity) else {
                    continue;
                };
                if !p.alive() {
                    continue;
                }
                let pos = p.mover.pose().position;
                for plat in &platforms {
                    let prev_c = plat.position_at(prev_secs);
                    let cur_c = plat.position_at(now_secs);
                    let top_y = prev_c[1] + plat.half_extents[1];
                    if (pos[0] - prev_c[0]).abs() <= plat.half_extents[0] + 0.35
                        && (pos[2] - prev_c[2]).abs() <= plat.half_extents[2] + 0.35
                        && (pos[1] - top_y).abs() <= 0.55
                    {
                        let vel = [
                            (cur_c[0] - prev_c[0]) / dt,
                            (cur_c[1] - prev_c[1]) / dt,
                            (cur_c[2] - prev_c[2]) / dt,
                        ];
                        if vel[0].abs() + vel[1].abs() + vel[2].abs() > 1e-3 {
                            carries.push((wire, vel));
                        }
                        break;
                    }
                }
            }
            for (wire, vel) in carries {
                let _ = self.queue_combat_impulse(
                    wire,
                    tick,
                    [vel[0] * 0.06, vel[1] * 0.06, vel[2] * 0.06],
                );
            }
        }
        Ok(())
    }
}
