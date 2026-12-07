//! Settle authored map hazards from a room's final actor poses.

use std::time::Duration;

use crate::{map_environment::MapEnvironment, vitals::Death};

use super::{CombatError, PlayerBodyState, RoomSimulation, health::HealthEffect};

#[cfg(test)]
mod tests;

impl RoomSimulation {
    pub fn set_environment(&mut self, environment: MapEnvironment) {
        let pack_count = environment.health_packs().len();
        self.environment = environment;
        self.health_pack_states = vec![Default::default(); pack_count];
    }

    pub fn player_respawn_delay(&self, mode: u64) -> Option<Duration> {
        self.environment.player_respawn_delay(mode)
    }

    pub(crate) fn hack_health_pack(&mut self, position: [f64; 3], team: u8, tick: u32) -> bool {
        let packs = self.environment.health_packs();
        if self.health_pack_states.len() != packs.len() {
            self.health_pack_states
                .resize(packs.len(), Default::default());
        }
        let rule = self.ability_rules.sombra_hack;
        let mut best: Option<(usize, f64)> = None;
        for (idx, pack) in packs.iter().enumerate() {
            let d = (pack.position[0] - position[0])
                .hypot(pack.position[1] - position[1])
                .hypot(pack.position[2] - position[2]);
            if d <= rule.health_pack_range && best.is_none_or(|(_, prev)| d < prev) {
                best = Some((idx, d));
            }
        }
        let Some((idx, _)) = best else {
            return false;
        };
        self.health_pack_states[idx].hacked_by =
            Some((team, tick.saturating_add(rule.health_pack_duration_ticks)));
        true
    }

    pub(crate) fn health_pack_visual_states(
        &self,
        tick: u32,
    ) -> Vec<crate::game_combat::HealthPackVisual> {
        self.environment
            .health_packs()
            .iter()
            .enumerate()
            .map(|(idx, pack)| {
                let state = self
                    .health_pack_states
                    .get(idx)
                    .copied()
                    .unwrap_or_default();
                let ready = tick >= state.ready_at_tick;
                let total_ticks = if state.cooldown_ticks > 0 {
                    state.cooldown_ticks
                } else {
                    pack.respawn_ticks(state.hacked_by.is_some())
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
                    picker: if ready { 0 } else { state.last_picker },
                    generation: state.generation.max(1),
                    cooldown_secs,
                    remaining_ms,
                }
            })
            .collect()
    }

    pub(crate) fn practice_spawn_room_contains(&self, pos: [f64; 3]) -> bool {
        self.map_guid == Some(crate::game_content::PRACTICE_RANGE_MAP)
            && Self::practice_spawn_room_box(pos)
    }

    fn practice_spawn_room_box(pos: [f64; 3]) -> bool {
        (37.0..=63.0).contains(&pos[0])
            && (-1.0..=10.0).contains(&pos[1])
            && (27.0..=50.0).contains(&pos[2])
    }

    pub(crate) fn player_position(&self, wire: u32) -> Option<[f64; 3]> {
        let &entity = self.players_by_wire.get(&wire)?;
        let state = self.world.get::<PlayerBodyState>(entity)?;
        Some(state.mover.pose().position)
    }

    /// Whether this room defines hero-select zones (spawn rooms) at all.
    pub(crate) fn hero_select_zoned(&self) -> bool {
        self.map_guid == Some(crate::game_content::PRACTICE_RANGE_MAP)
            || self.pvp_objective.is_some()
    }

    pub(crate) fn player_in_spawn_room(&self, wire: u32) -> bool {
        let Some(&entity) = self.players_by_wire.get(&wire) else {
            return false;
        };
        let Some(state) = self.world.get::<PlayerBodyState>(entity) else {
            return false;
        };
        let pos = state.mover.pose().position;
        let team = state.team;
        if self.map_guid == Some(crate::game_content::PRACTICE_RANGE_MAP) {
            team == 0 && self.practice_spawn_room_contains(pos)
        } else if let Some(pvp) = &self.pvp_objective {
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
        #[cfg(any(test, feature = "test-support"))]
        let allow_practice_spawn_heal = !self.disable_practice_spawn_heal;
        #[cfg(not(any(test, feature = "test-support")))]
        let allow_practice_spawn_heal = true;
        if self.map_guid == Some(crate::game_content::PRACTICE_RANGE_MAP)
            && allow_practice_spawn_heal
        {
            let dt = crate::game_clock::TICK_PERIOD.as_secs_f64();
            let wires: Vec<u32> = self.players_by_wire.keys().copied().collect();
            for wire in wires {
                let Some(&entity) = self.players_by_wire.get(&wire) else {
                    continue;
                };
                let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) else {
                    continue;
                };
                if state.team != 0 || !state.alive() {
                    continue;
                }
                if Self::practice_spawn_room_box(state.mover.pose().position)
                    && state.heal(400.0 * dt) > 0.0
                {
                    if let Some(component) = state.take_health_update() {
                        self.scripted_health.push(crate::world::EntityUpdate {
                            entity: wire,
                            operation: Some(crate::world::Operation::Update(vec![component])),
                            ..Default::default()
                        });
                    }
                }
            }
        }
        if self.environment.is_empty() {
            return Ok(());
        }

        let mut victims = Vec::new();
        for state in self.states() {
            let state = state?;
            if !state.bot.dead
                && state.vitals.death().is_none()
                && self.environment.lethal_at(state.bot.position)
            {
                victims.push(state.bot.entity);
            }
        }
        for (&wire, &entity) in &self.players_by_wire {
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
                && self.environment.lethal_at(state.mover.pose().position)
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
            // Use the ordinary health/death path and consume all finite pools,
            // including armor and temporary shields.
            if let Some(outcome) =
                self.apply_health(wire, HealthEffect::Damage(f64::MAX), cause, now, None)?
            {
                if killer != 0 && outcome.killed {
                    if let Some((attacker_owner, _)) = self.resolve_player_owner(killer) {
                        self.scoreboard.record_elimination_detail(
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
        let pack_specs: Vec<_> = self.environment.health_packs().to_vec();
        if !pack_specs.is_empty() {
            if self.health_pack_states.len() != pack_specs.len() {
                self.health_pack_states
                    .resize(pack_specs.len(), Default::default());
            }
            for state in &mut self.health_pack_states {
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
            let players: Vec<(u32, u8, [f64; 3], bool)> = self
                .players_by_wire
                .iter()
                .filter_map(|(&wire, &entity)| {
                    let p = self.world.get::<PlayerBodyState>(entity)?;
                    let v = p.vitals()?;
                    let wounded = p.alive() && v.total() + 0.5 < v.maximum();
                    Some((wire, p.team, p.mover.pose().position, wounded))
                })
                .collect();
            let mut pickups: Vec<(usize, u32, f64, bool)> = Vec::new();
            for (idx, pack) in pack_specs.iter().enumerate() {
                let st = self.health_pack_states[idx];
                if tick < st.ready_at_tick {
                    continue;
                }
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
                        pickups.push((idx, wire, pack.heal_amount(), st.hacked_by.is_some()));
                        break;
                    }
                }
            }
            let cause = Death {
                time: now.as_secs_f64(),
                frame: tick,
                killer: 0,
            };
            for (idx, wire, amount, hacked) in pickups {
                if let Some(outcome) =
                    self.apply_health(wire, HealthEffect::Heal(amount), cause, now, None)?
                {
                    if outcome.delta > 0.0 {
                        let respawn_ticks = pack_specs[idx].respawn_ticks(hacked);
                        let st = &mut self.health_pack_states[idx];
                        st.ready_at_tick = tick.saturating_add(respawn_ticks);
                        st.last_picker = wire;
                        st.was_cooling_down = true;
                        st.cooldown_ticks = respawn_ticks;
                    }
                }
            }
        }
        let pads: Vec<_> = self.environment.jump_pads().to_vec();
        if !pads.is_empty() {
            let mut launches = Vec::new();
            for (&wire, &entity) in &self.players_by_wire {
                let Some(p) = self.world.get::<PlayerBodyState>(entity) else {
                    continue;
                };
                if !p.alive() {
                    continue;
                }
                if self
                    .jump_pad_cooldowns
                    .get(&wire)
                    .is_some_and(|&until| tick < until)
                {
                    continue;
                }
                let pos = p.mover.pose().position;
                for pad in &pads {
                    let d = (pos[0] - pad.position[0]).hypot(pos[2] - pad.position[2]);
                    let dy = (pos[1] - pad.position[1]).abs();
                    if d <= pad.radius && dy <= 1.2 {
                        launches.push((wire, pad.velocity));
                        break;
                    }
                }
            }
            for (wire, vel) in launches {
                self.jump_pad_cooldowns
                    .insert(wire, tick.saturating_add(24));
                self.queue_combat_impulse(wire, tick, vel)?;
            }
        }
        let platforms: Vec<_> = self.environment.moving_platforms().to_vec();
        if !platforms.is_empty() {
            let dt = crate::game_clock::TICK_PERIOD.as_secs_f64();
            let now_secs = now.as_secs_f64();
            let prev_secs = (now_secs - dt).max(0.0);
            let mut carries = Vec::new();
            for (&wire, &entity) in &self.players_by_wire {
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
