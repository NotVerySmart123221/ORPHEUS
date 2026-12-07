//! Live `RoomSimulation` bridge for the bounded Lua 5.4 Mod / Workshop host (`--features lua-mods`).
//!
//! Each room owns its own isolated Lua 5.4 VM (`ModScript`) instantiated from the
//! shared `ModHost` source, so concurrent rooms never share mutable Lua state or
//! contend on the host mutex during 60Hz ticks. All hooks are fault-isolated per
//! hook name and never panic or retire the room.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{
    collision_scene::CollisionScene,
    commands::{CROUCH, FIRE, JUMP, SECONDARY},
    game_bots::{BOT_ENTITY, BOT_RESPAWN_TIME, Bot},
    game_clock::TICK_PERIOD,
    game_combat::{
        BotState, PlayerBodyState, RoomSimulation, bot_create, bot_health_update,
        player::PlayerDeath, script_requests::PlayerRoomCue,
    },
    game_combat_messages::CombatNotice,
    game_heroes::HeroCatalog,
    game_hitscan::aim_direction,
    game_parameters::{
        ClientWheelAction, EMOTE_WHEEL_ACTIONS, GREETING_WHEEL_ACTION, NEED_HEALING_WHEEL_ACTION,
        SPRAY_WHEEL_ACTIONS, THANKS_WHEEL_ACTION, VOICELINE_WHEEL_ACTIONS,
    },
    game_replication::BodyId,
    mod_script::{
        ModAction, ModDamageEvent, ModHealEvent, ModHeroInfo, ModHost, ModKillEvent,
        ModPlayerSnapshot, ModRaycastHit, ModRoomContext, ModRules, ModScript, ModSkinTarget,
        ModWorldView,
    },
    mover::VelocityChange,
    room_primitives::INTERACT_BUTTON_BIT,
    script_init::{Relocation, ScriptedMotion},
    vitals::{Death, Vitals},
    world::{EntityUpdate, Operation},
};

const MAX_BROADCAST_LOG: usize = 64;
const MAX_PENDING_CHAT_REPLIES: usize = 64;
const MAX_CUSTOM_PROJECTILES: usize = 64;
const MAX_MOD_SPAWNED_BOTS: usize = 24;
const MAX_FAULTS_PER_HOOK: u32 = 5;

/// Verified OW 1.74 wire input button masks (matches `script_runtime::INPUTS`).
const MOD_BUTTON_MAP: &[(u32, &str)] = &[
    (FIRE, "primary"),
    (SECONDARY, "secondary"),
    (0x0004, "weapon_swap"),
    (0x0008, "ability1"),
    (0x0010, "ability2"),
    (0x0020, "ultimate"),
    (JUMP, "jump"),
    (CROUCH, "crouch"),
    (0x0400, "reload"),
    (0x0800, "melee"),
    (INTERACT_BUTTON_BIT, "interact"),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum BotModAi {
    Idle,
    Dance {
        base_y: f64,
        until_tick: Option<u32>,
    },
    Follow,
}

#[derive(Clone, Debug)]
struct CustomProjectile {
    source: u32,
    position: [f64; 3],
    velocity: [f64; 3],
    damage: f64,
    radius: f64,
    gravity: f64,
    ttl_ticks: u32,
}

struct RoomModWorldView {
    actors: Vec<ModPlayerSnapshot>,
    heroes: Option<Arc<HeroCatalog>>,
    rays: Option<Arc<CollisionScene>>,
}

impl ModWorldView for RoomModWorldView {
    fn raycast(
        &self,
        origin: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
    ) -> Option<ModRaycastHit> {
        let rays = self.rays.as_deref()?;
        let len = (direction[0] * direction[0]
            + direction[1] * direction[1]
            + direction[2] * direction[2])
            .sqrt();
        if !len.is_finite() || len <= 1e-6 {
            return None;
        }
        let dir = [direction[0] / len, direction[1] / len, direction[2] / len];
        let hit = rays.cast_ray(origin, dir, max_distance, 0x0018).ok()??;
        Some(ModRaycastHit {
            distance: hit.distance,
            point: hit.point,
            normal: hit.normal,
        })
    }

    fn players_in_radius(
        &self,
        center: [f64; 3],
        radius: f64,
        team: Option<u8>,
    ) -> Vec<ModPlayerSnapshot> {
        let r2 = radius * radius;
        self.actors
            .iter()
            .filter(|a| {
                if let Some(t) = team {
                    if a.team != t {
                        return false;
                    }
                }
                let dx = a.position[0] - center[0];
                let dy = a.position[1] - center[1];
                let dz = a.position[2] - center[2];
                dx * dx + dy * dy + dz * dz <= r2
            })
            .cloned()
            .collect()
    }

    fn get_entity(&self, entity: u32) -> Option<ModPlayerSnapshot> {
        self.actors.iter().find(|a| a.entity == entity).cloned()
    }

    fn find_hero(&self, query: &str) -> Option<ModHeroInfo> {
        let hero = self.heroes.as_deref()?.find_hero(query)?;
        Some(ModHeroInfo {
            guid: hero.guid,
            name: hero.name.clone(),
            role: hero.role.clone(),
        })
    }

    fn heroes(&self) -> Vec<ModHeroInfo> {
        self.heroes
            .as_deref()
            .map(|cat| {
                cat.heroes()
                    .map(|h| ModHeroInfo {
                        guid: h.guid,
                        name: h.name.clone(),
                        role: h.role.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Active Layer 3 Lua Super-Mod skin / golden-weapon override for one entity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ModSkinOverride {
    pub(crate) skin_guid: Option<u64>,
    pub(crate) golden: Option<bool>,
}

fn compose_mod_rules(scripts: &[ModScript]) -> ModRules {
    let mut rules = ModRules::default();
    for script in scripts {
        let r = script.rules();
        rules.damage_scale *= r.damage_scale;
        rules.healing_scale *= r.healing_scale;
        rules.gravity_scale *= r.gravity_scale;
        rules.speed_scale *= r.speed_scale;
        rules.ult_charge_scale *= r.ult_charge_scale;
        rules.cooldown_scale *= r.cooldown_scale;
        rules.time_scale *= r.time_scale;
        rules.friendly_fire |= r.friendly_fire;
    }
    rules
}

#[derive(Default)]
pub(super) struct RoomModState {
    pub(super) map_guid: u64,
    pub(super) mode_guid: u64,
    pub(super) last_generation: u64,
    pub(super) started_generation: u64,
    pub(super) room_scripts: Vec<ModScript>,
    pub(super) active_rules: ModRules,
    pub(super) heroes: Option<Arc<HeroCatalog>>,
    pub(super) rays: Option<Arc<CollisionScene>>,
    pub(super) player_gravity_overrides: HashMap<u32, f64>,
    pub(super) player_speed_overrides: HashMap<u32, f64>,
    pub(super) actor_damage_scales: HashMap<u32, f64>,
    pub(super) actor_damage_taken_scales: HashMap<u32, f64>,
    pub(super) actor_healing_scales: HashMap<u32, f64>,
    pub(super) bot_ai_modes: HashMap<u32, BotModAi>,
    pub(super) spawned_mod_bots: Vec<u32>,
    pub(super) pending_hero_switches: HashMap<u32, u64>,
    pub(super) skin_overrides: HashMap<u32, ModSkinOverride>,
    pub(super) pending_skin_updates: HashMap<u32, Option<ModSkinOverride>>,
    pub(super) pending_chat_replies: VecDeque<String>,
    pub(super) broadcast_log: Vec<String>,
    pub(super) fault_counts: HashMap<&'static str, u32>,
    pub(super) joined_owners: HashMap<u32, u64>,
    custom_projectiles: Vec<CustomProjectile>,
    in_mod_callback: bool,
}

impl RoomSimulation {
    pub fn attach_mod_host(&mut self, host: Arc<Mutex<ModHost>>, map_guid: u64, mode_guid: u64) {
        let instantiated = host
            .lock()
            .ok()
            .and_then(|guard| guard.instantiate_stack_for_room().ok());
        self.services_mut().mod_host = Some(host);
        self.services_mut().mod_state.map_guid = map_guid;
        self.services_mut().mod_state.mode_guid = mode_guid;
        self.services_mut().mod_state.last_generation = 0;
        self.services_mut().mod_state.started_generation = 0;
        self.services_mut()
            .mod_state
            .player_gravity_overrides
            .clear();
        self.services_mut().mod_state.player_speed_overrides.clear();
        self.services_mut().mod_state.actor_damage_scales.clear();
        self.services_mut()
            .mod_state
            .actor_damage_taken_scales
            .clear();
        self.services_mut().mod_state.actor_healing_scales.clear();
        self.services_mut().mod_state.bot_ai_modes.clear();
        self.services_mut().mod_state.pending_hero_switches.clear();
        self.services_mut().mod_state.skin_overrides.clear();
        self.services_mut().mod_state.pending_skin_updates.clear();
        self.services_mut().mod_state.fault_counts.clear();
        if let Some((_, scripts)) = instantiated {
            self.services_mut().mod_state.active_rules = compose_mod_rules(&scripts);
            self.services_mut().mod_state.room_scripts = scripts;
        } else {
            self.services_mut().mod_state.active_rules = ModRules::default();
            self.services_mut().mod_state.room_scripts.clear();
        }
        self.sync_player_mod_state();
    }

    pub fn take_mod_skin_update(&mut self, owner: u32) -> Option<Option<ModSkinOverride>> {
        self.services_mut()
            .mod_state
            .pending_skin_updates
            .remove(&owner)
    }

    #[cfg(test)]
    pub fn mod_skin_override(&self, owner: u32) -> Option<ModSkinOverride> {
        self.services()
            .mod_state
            .skin_overrides
            .get(&owner)
            .copied()
    }

    pub fn take_mod_injected_buttons(&mut self, owner: u32) -> u32 {
        let Some(ecs) = self.resolve_mod_player_ecs(owner) else {
            return 0;
        };
        self.world
            .get_mut::<PlayerBodyState>(ecs)
            .map_or(0, |mut state| {
                std::mem::take(&mut state.pending_mod_buttons)
            })
    }

    #[cfg_attr(not(any(test, feature = "inspector")), allow(dead_code))]
    pub fn mod_stack_status(&self) -> Vec<String> {
        self.services()
            .mod_state
            .room_scripts
            .iter()
            .map(|s| format!("{} (abi v{})", s.info().name, s.abi_version()))
            .collect()
    }

    fn resolve_mod_player_ecs(&self, wire_or_owner: u32) -> Option<bevy_ecs::entity::Entity> {
        self.actors_index()
            .players_by_wire
            .get(&wire_or_owner)
            .copied()
            .or_else(|| {
                self.actors_index()
                    .players_by_owner
                    .get(&wire_or_owner)
                    .and_then(|h| {
                        self.actors_index()
                            .players_by_wire
                            .get(&h.id.entity)
                            .copied()
                    })
            })
    }

    pub fn set_mod_world_assets(&mut self, heroes: Arc<HeroCatalog>, rays: Arc<CollisionScene>) {
        self.services_mut().mod_state.heroes = Some(heroes);
        self.services_mut().mod_state.rays = Some(rays);
    }

    pub fn take_mod_hero_switch(&mut self, owner: u32) -> Option<u64> {
        self.services_mut()
            .mod_state
            .pending_hero_switches
            .remove(&owner)
    }

    pub fn drain_mod_chat_replies(&mut self) -> Vec<String> {
        self.services_mut()
            .mod_state
            .pending_chat_replies
            .drain(..)
            .collect()
    }

    pub(super) fn mod_friendly_fire(&self) -> bool {
        self.services().mod_host.is_some() && self.services().mod_state.active_rules.friendly_fire
    }

    pub(super) fn mod_healing_scale(&self) -> f64 {
        if self.services().mod_host.is_some() {
            self.services().mod_state.active_rules.healing_scale
        } else {
            1.0
        }
    }

    pub(super) fn mod_healing_scale_for(&self, healer: u32, target: u32) -> f64 {
        if self.services().mod_host.is_none() {
            return 1.0;
        }
        let base = self.services().mod_state.active_rules.healing_scale;
        let out = self
            .services()
            .mod_state
            .actor_healing_scales
            .get(&healer)
            .copied()
            .unwrap_or(1.0);
        let _ = target;
        (base * out).max(0.0)
    }

    #[cfg(test)]
    pub fn mod_active_rules(&self) -> ModRules {
        self.services().mod_state.active_rules
    }

    #[cfg(test)]
    pub fn mod_broadcast_log(&self) -> &[String] {
        &self.services().mod_state.broadcast_log
    }

    fn hero_name_for(&self, hero_guid: u64) -> String {
        self.services()
            .mod_state
            .heroes
            .as_deref()
            .and_then(|cat| cat.get(hero_guid))
            .map(|h| h.name.clone())
            .unwrap_or_default()
    }

    fn snapshot_player_for_mod(&self, wire: u32) -> Option<ModPlayerSnapshot> {
        let &entity = self.actors_index().players_by_wire.get(&wire)?;
        let state = self.world.get::<PlayerBodyState>(entity)?;
        let (health, max_health) = state
            .vitals()
            .map_or((0.0, 0.0), |v| (v.total(), v.maximum()));
        let pose = state.mover.pose();
        let facing = aim_direction(&crate::commands::Command {
            yaw: pose.yaw,
            pitch: pose.pitch,
            ..Default::default()
        });
        let ult_charge = state
            .runtime
            .as_deref()
            .map_or(0.0, |rt| rt.ult_charge_percent());
        let emoting = state.runtime.as_deref().is_some_and(|rt| rt.is_emoting());
        Some(ModPlayerSnapshot {
            entity: state.id.entity,
            name: state.name.clone(),
            team: state.team,
            hero_guid: state.hero,
            hero_name: self.hero_name_for(state.hero),
            health,
            max_health,
            position: pose.position,
            velocity: pose.velocity,
            yaw: f64::from(pose.yaw) * 360.0 / 65536.0,
            pitch: f64::from(pose.pitch) * 360.0 / 65536.0,
            facing,
            ult_charge,
            alive: state.alive(),
            crouching: state.mover.crouched(),
            grounded: pose.flags & crate::mover_posture::IN_AIR == 0,
            emoting,
            is_bot: false,
        })
    }

    fn snapshot_bot_for_mod(&self, wire: u32) -> Option<ModPlayerSnapshot> {
        let &entity = self.actors_index().by_wire.get(&wire)?;
        let state = self.world.get::<BotState>(entity)?;
        let yaw_rad = state.bot.yaw * std::f64::consts::TAU / 65536.0;
        let facing = [yaw_rad.sin(), 0.0, yaw_rad.cos()];
        let emoting = matches!(
            self.services().mod_state.bot_ai_modes.get(&wire),
            Some(BotModAi::Dance { .. })
        );
        Some(ModPlayerSnapshot {
            entity: state.bot.entity,
            name: state.bot.spawn.name.clone(),
            team: state.bot.spawn.team,
            hero_guid: state.bot.spawn.hero,
            hero_name: self.hero_name_for(state.bot.spawn.hero),
            health: state.vitals.total(),
            max_health: state.vitals.maximum(),
            position: state.bot.position,
            velocity: state.bot.velocity,
            yaw: state.bot.yaw * 360.0 / 65536.0,
            pitch: f64::from(state.bot.pitch()) * 360.0 / 65536.0,
            facing,
            ult_charge: 0.0,
            alive: !state.bot.dead && state.vitals.death().is_none(),
            crouching: false,
            grounded: true,
            emoting,
            is_bot: true,
        })
    }

    fn build_mod_context_and_world(
        &self,
        tick: u32,
        now: Duration,
        sender_entity: Option<u32>,
    ) -> (ModRoomContext, RoomModWorldView) {
        let players: Vec<ModPlayerSnapshot> = self
            .actors_index()
            .players_by_wire
            .keys()
            .filter_map(|&wire| self.snapshot_player_for_mod(wire))
            .collect();
        let bots: Vec<ModPlayerSnapshot> = self
            .actors_index()
            .by_wire
            .keys()
            .filter_map(|&wire| self.snapshot_bot_for_mod(wire))
            .collect();
        let mut actors = Vec::with_capacity(players.len() + bots.len());
        actors.extend(players.iter().cloned());
        actors.extend(bots.iter().cloned());
        let ctx = ModRoomContext {
            tick,
            elapsed_secs: now.as_secs_f64(),
            map_guid: self.services().mod_state.map_guid,
            mode_guid: self.services().mod_state.mode_guid,
            player_count: players.len(),
            time_scale: self.services().mod_state.active_rules.time_scale,
            rules: self.services().mod_state.active_rules,
            sender_entity,
            players,
            bots,
        };
        let world_view = RoomModWorldView {
            actors,
            heroes: self.services().mod_state.heroes.clone(),
            rays: self.services().mod_state.rays.clone(),
        };
        (ctx, world_view)
    }

    fn sync_player_mod_state(&mut self) {
        if self.services().mod_host.is_none() {
            return;
        }
        let time_scale = self
            .services()
            .mod_state
            .active_rules
            .time_scale
            .clamp(0.1, 3.0);
        let base_gravity =
            self.services().mod_state.active_rules.gravity_scale * time_scale * time_scale;
        let base_speed = self.services().mod_state.active_rules.speed_scale * time_scale;
        let ult_scale = self.services().mod_state.active_rules.ult_charge_scale;
        let cd_scale =
            (self.services().mod_state.active_rules.cooldown_scale / time_scale).clamp(0.05, 10.0);
        let entities: Vec<(u32, bevy_ecs::entity::Entity)> = self
            .actors_index()
            .players_by_wire
            .iter()
            .map(|(&wire, &entity)| (wire, entity))
            .collect();
        for (wire, entity) in entities {
            let gravity = self
                .services()
                .mod_state
                .player_gravity_overrides
                .get(&wire)
                .copied()
                .map_or(base_gravity, |g| g * time_scale * time_scale);
            let speed = self
                .services()
                .mod_state
                .player_speed_overrides
                .get(&wire)
                .copied()
                .map_or(base_speed, |s| s * time_scale);
            if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) {
                state.mover.set_mod_scales(gravity, speed);
                if let Some(runtime) = state.runtime.as_deref_mut() {
                    runtime.set_ult_charge_scale(ult_scale);
                    runtime.set_cooldown_scale(cd_scale);
                }
            }
        }
    }

    fn sync_room_vm_generation(&mut self) -> Option<(u64, bool)> {
        let host = self.services().mod_host.as_ref().map(Arc::clone)?;
        let current_gen = host.lock().ok()?.generation();
        if current_gen != self.services().mod_state.last_generation
            || self.services().mod_state.room_scripts.is_empty()
        {
            let (gen_id, scripts) = host.lock().ok()?.instantiate_stack_for_room().ok()?;
            self.services_mut().mod_state.last_generation = gen_id;
            self.services_mut().mod_state.active_rules = compose_mod_rules(&scripts);
            self.services_mut().mod_state.room_scripts = scripts;
            self.services_mut()
                .mod_state
                .player_gravity_overrides
                .clear();
            self.services_mut().mod_state.player_speed_overrides.clear();
            self.services_mut().mod_state.actor_damage_scales.clear();
            self.services_mut()
                .mod_state
                .actor_damage_taken_scales
                .clear();
            self.services_mut().mod_state.actor_healing_scales.clear();
            self.services_mut().mod_state.fault_counts.clear();
            self.sync_player_mod_state();
            return Some((gen_id, true));
        }
        Some((current_gen, false))
    }

    fn log_mod_fault(
        &mut self,
        generation: u64,
        hook: &'static str,
        error: impl std::fmt::Display,
    ) {
        let count = self
            .services_mut()
            .mod_state
            .fault_counts
            .entry(hook)
            .or_insert(0);
        *count = count.saturating_add(1);
        if *count <= MAX_FAULTS_PER_HOOK {
            eprintln!("[mod] hook `{hook}` fault #{count} (gen {generation}): {error}");
        }
    }

    fn hook_silenced(&self, hook: &'static str) -> bool {
        self.services()
            .mod_state
            .fault_counts
            .get(hook)
            .copied()
            .unwrap_or(0)
            >= MAX_FAULTS_PER_HOOK
    }

    fn with_room_script(
        &mut self,
        mut f: impl FnMut(
            &ModScript,
            &mut RoomSimulation,
        ) -> Result<Vec<ModAction>, crate::mod_script::ModScriptError>,
    ) -> Option<Result<Vec<ModAction>, crate::mod_script::ModScriptError>> {
        if self.services().mod_state.in_mod_callback
            || self.services().mod_state.room_scripts.is_empty()
        {
            return None;
        }
        let scripts = std::mem::take(&mut self.services_mut().mod_state.room_scripts);
        self.services_mut().mod_state.in_mod_callback = true;
        let mut combined = Vec::new();
        let mut first_err = None;
        for script in &scripts {
            match f(script, self) {
                Ok(actions) => combined.extend(actions),
                Err(err) if first_err.is_none() => first_err = Some(err),
                Err(_) => {}
            }
        }
        self.services_mut().mod_state.in_mod_callback = false;
        self.services_mut().mod_state.room_scripts = scripts;
        if let Some(err) = first_err {
            if combined.is_empty() {
                return Some(Err(err));
            }
        }
        Some(Ok(combined))
    }

    pub(super) fn mod_on_player_spawn(&mut self, id: BodyId, tick: u32) {
        let Some((gen_id, _)) = self.sync_room_vm_generation() else {
            return;
        };
        self.sync_player_mod_state();
        let Some(snapshot) = self.snapshot_player_for_mod(id.entity) else {
            return;
        };
        let owner = self.player_body(id).map(|s| s.owner).unwrap_or(0);
        let prev_hero = self
            .services_mut()
            .mod_state
            .joined_owners
            .insert(owner, snapshot.hero_guid);
        let now = Duration::from_secs_f64(f64::from(tick) * TICK_PERIOD.as_secs_f64());
        let (ctx, world_view) = self.build_mod_context_and_world(tick, now, Some(id.entity));

        // Fire on_player_join the first time this owner enters the room, or on_hero_switch on hero change.
        if prev_hero.is_none() && !self.hook_silenced("on_player_join") {
            let outcome = self.with_room_script(|script, _| {
                script.on_player_join_with_world(&ctx, &snapshot, &world_view)
            });
            if let Some(res) = outcome {
                match res {
                    Ok(actions) => self.apply_mod_actions(actions, tick, now),
                    Err(error) => self.log_mod_fault(gen_id, "on_player_join", error),
                }
            }
        } else if let Some(old_hero) = prev_hero {
            if old_hero != snapshot.hero_guid && !self.hook_silenced("on_hero_switch") {
                let outcome = self.with_room_script(|script, _| {
                    script.on_hero_switch_with_world(
                        &ctx,
                        &snapshot,
                        old_hero,
                        snapshot.hero_guid,
                        &world_view,
                    )
                });
                if let Some(res) = outcome {
                    match res {
                        Ok(actions) => self.apply_mod_actions(actions, tick, now),
                        Err(error) => self.log_mod_fault(gen_id, "on_hero_switch", error),
                    }
                }
            }
        }

        if !self.hook_silenced("on_player_spawn") {
            let outcome = self.with_room_script(|script, _| {
                script.on_player_spawn_with_world(&ctx, &snapshot, &world_view)
            });
            if let Some(res) = outcome {
                match res {
                    Ok(actions) => self.apply_mod_actions(actions, tick, now),
                    Err(error) => self.log_mod_fault(gen_id, "on_player_spawn", error),
                }
            }
        }
    }

    pub(super) fn mod_on_player_leave(&mut self, owner: u32, id: BodyId, tick: u32) {
        self.services_mut().mod_state.joined_owners.remove(&owner);
        self.services_mut()
            .mod_state
            .pending_hero_switches
            .remove(&owner);
        let Some((gen_id, _)) = self.sync_room_vm_generation() else {
            return;
        };
        if self.hook_silenced("on_player_leave") {
            return;
        }
        let Some(snapshot) = self.snapshot_player_for_mod(id.entity) else {
            return;
        };
        let now = Duration::from_secs_f64(f64::from(tick) * TICK_PERIOD.as_secs_f64());
        let (ctx, world_view) = self.build_mod_context_and_world(tick, now, Some(id.entity));
        let outcome = self.with_room_script(|script, _| {
            script.on_player_leave_with_world(&ctx, &snapshot, &world_view)
        });
        if let Some(res) = outcome {
            match res {
                Ok(actions) => self.apply_mod_actions(actions, tick, now),
                Err(error) => self.log_mod_fault(gen_id, "on_player_leave", error),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn mod_evaluate_damage(
        &mut self,
        attacker: u32,
        victim: u32,
        raw_damage: f64,
        headshot: bool,
        melee: bool,
        ability_slot: i32,
        tick: u32,
        now: Duration,
    ) -> f64 {
        let Some((gen_id, _)) = self.sync_room_vm_generation() else {
            return raw_damage;
        };
        let out_scale = self
            .services()
            .mod_state
            .actor_damage_scales
            .get(&attacker)
            .copied()
            .unwrap_or(1.0);
        let in_scale = self
            .services()
            .mod_state
            .actor_damage_taken_scales
            .get(&victim)
            .copied()
            .unwrap_or(1.0);
        let scaled = (raw_damage
            * self.services().mod_state.active_rules.damage_scale
            * out_scale
            * in_scale)
            .max(0.0);
        if self.hook_silenced("on_damage")
            || !self
                .services()
                .mod_state
                .room_scripts
                .iter()
                .any(ModScript::has_on_damage)
        {
            return scaled;
        }
        if self.services().mod_state.in_mod_callback {
            return scaled;
        }
        let (ctx, world_view) = self.build_mod_context_and_world(tick, now, Some(attacker));
        let mut current_damage = scaled;
        let mut all_actions = Vec::new();
        let scripts = std::mem::take(&mut self.services_mut().mod_state.room_scripts);
        self.services_mut().mod_state.in_mod_callback = true;
        for script in &scripts {
            if !script.has_on_damage() {
                continue;
            }
            let event = ModDamageEvent {
                attacker,
                victim,
                damage: current_damage,
                headshot,
                melee,
                ability_slot,
            };
            match script.on_damage_with_world(&ctx, &event, &world_view) {
                Ok(result) => {
                    current_damage = result.damage;
                    all_actions.extend(result.actions);
                }
                Err(error) => self.log_mod_fault(gen_id, "on_damage", error),
            }
        }
        self.services_mut().mod_state.in_mod_callback = false;
        self.services_mut().mod_state.room_scripts = scripts;
        if !all_actions.is_empty() {
            self.apply_mod_actions(all_actions, tick, now);
        }
        current_damage
    }

    pub(super) fn mod_on_heal(
        &mut self,
        healer: u32,
        target: u32,
        amount: f64,
        tick: u32,
        now: Duration,
    ) {
        if amount <= 0.0 || !amount.is_finite() {
            return;
        }
        let Some((gen_id, _)) = self.sync_room_vm_generation() else {
            return;
        };
        if self.hook_silenced("on_heal")
            || !self
                .services()
                .mod_state
                .room_scripts
                .iter()
                .any(ModScript::has_on_heal)
        {
            return;
        }
        let (ctx, world_view) = self.build_mod_context_and_world(tick, now, Some(healer));
        let event = ModHealEvent {
            healer,
            target,
            amount,
        };
        let outcome =
            self.with_room_script(|script, _| script.on_heal_with_world(&ctx, &event, &world_view));
        if let Some(res) = outcome {
            match res {
                Ok(actions) => self.apply_mod_actions(actions, tick, now),
                Err(error) => self.log_mod_fault(gen_id, "on_heal", error),
            }
        }
    }

    pub(super) fn mod_on_kill(
        &mut self,
        killer: u32,
        victim: u32,
        headshot: bool,
        tick: u32,
        now: Duration,
    ) {
        let Some((gen_id, _)) = self.sync_room_vm_generation() else {
            return;
        };
        if self.hook_silenced("on_kill") {
            return;
        }
        let (ctx, world_view) = self.build_mod_context_and_world(tick, now, Some(killer));
        let event = ModKillEvent {
            killer,
            victim,
            headshot,
        };
        let outcome =
            self.with_room_script(|script, _| script.on_kill_with_world(&ctx, &event, &world_view));
        if let Some(res) = outcome {
            match res {
                Ok(actions) => self.apply_mod_actions(actions, tick, now),
                Err(error) => self.log_mod_fault(gen_id, "on_kill", error),
            }
        }
    }

    /// Dispatch a live in-game chat message into the room's isolated Lua VM and return
    /// all chat replies generated by `on_chat` (and any actions it returned).
    pub fn mod_dispatch_chat_from(
        &mut self,
        sender_owner: Option<u32>,
        sender_name: &str,
        text: &str,
        tick: u32,
        now: Duration,
    ) -> Vec<String> {
        let sender_entity = sender_owner
            .and_then(|owner| {
                self.actors_index()
                    .players_by_owner
                    .get(&owner)
                    .map(|h| h.id.entity)
            })
            .or_else(|| {
                self.actors_index()
                    .players_by_wire
                    .iter()
                    .find_map(|(&wire, &ecs)| {
                        self.world
                            .get::<PlayerBodyState>(ecs)
                            .filter(|s| s.name.eq_ignore_ascii_case(sender_name))
                            .map(|_| wire)
                    })
            })
            .or_else(|| self.actors_index().players_by_wire.keys().next().copied());

        // Built-in `!skin <名称或GUID>` chat command backed by 104319 `SkinResolver`.
        if let Some(query) = text
            .trim()
            .strip_prefix("!skin ")
            .or_else(|| text.trim().strip_prefix("!SKIN "))
        {
            if let Some(entity) = sender_entity {
                if let Some(ecs_entity) = self.resolve_mod_player_ecs(entity) {
                    if let Some((owner, hero_guid)) = self
                        .world
                        .get::<PlayerBodyState>(ecs_entity)
                        .map(|s| (s.owner, s.hero))
                    {
                        if let Some(guid) = self
                            .config()
                            .skin_resolver
                            .resolve_for_hero_guid(query, hero_guid)
                        {
                            let snapshot = {
                                let entry = self
                                    .services_mut()
                                    .mod_state
                                    .skin_overrides
                                    .entry(owner)
                                    .or_default();
                                entry.skin_guid = Some(guid);
                                *entry
                            };
                            self.services_mut()
                                .mod_state
                                .pending_skin_updates
                                .insert(owner, Some(snapshot));
                            return vec![format!("[skin] applied 0x{guid:016X} for '{query}'")];
                        }
                    }
                }
            }
        }

        let Some((gen_id, _)) = self.sync_room_vm_generation() else {
            return Vec::new();
        };
        if self.hook_silenced("on_chat") {
            return Vec::new();
        }
        let (ctx, world_view) = self.build_mod_context_and_world(tick, now, sender_entity);
        let outcome = self.with_room_script(|script, _| {
            script.on_chat_with_world(&ctx, sender_name, text, &world_view)
        });
        if let Some(res) = outcome {
            match res {
                Ok(actions) => self.apply_mod_actions(actions, tick, now),
                Err(error) => self.log_mod_fault(gen_id, "on_chat", error),
            }
        }
        self.drain_mod_chat_replies()
    }

    #[cfg(test)]
    pub fn mod_dispatch_chat(&mut self, sender: &str, text: &str, tick: u32, now: Duration) {
        let _ = self.mod_dispatch_chat_from(None, sender, text, tick, now);
    }

    pub(super) fn step_mod_host(
        &mut self,
        button_edges: &[(u32, u32, u32)],
        tick: u32,
        now: Duration,
    ) {
        let Some((gen_id, reloaded)) = self.sync_room_vm_generation() else {
            return;
        };

        // 1. Fire `on_room_start` on initial attach or live hot-reload.
        if reloaded || self.services().mod_state.started_generation != gen_id {
            self.services_mut().mod_state.started_generation = gen_id;
            let (ctx, world_view) = self.build_mod_context_and_world(tick, now, None);
            let outcome = self
                .with_room_script(|script, _| script.on_room_start_with_world(&ctx, &world_view));
            if let Some(res) = outcome {
                match res {
                    Ok(actions) => self.apply_mod_actions(actions, tick, now),
                    Err(error) => self.log_mod_fault(gen_id, "on_room_start", error),
                }
            }
        } else {
            self.sync_player_mod_state();
        }

        // 2. Step Workshop bot AI overrides (`dance`, `follow`, `idle`) and custom projectiles.
        self.step_mod_bot_ai(tick);
        self.step_custom_projectiles(tick, now);

        // 3. Dispatch rising & falling button edges to `on_button`.
        if !self.hook_silenced("on_button") && !button_edges.is_empty() {
            for &(wire, pressed_mask, released_mask) in button_edges {
                if pressed_mask == 0 && released_mask == 0 {
                    continue;
                }
                let Some(snapshot) = self.snapshot_player_for_mod(wire) else {
                    continue;
                };
                let (ctx, world_view) = self.build_mod_context_and_world(tick, now, Some(wire));
                for &(bit, name) in MOD_BUTTON_MAP {
                    if pressed_mask & bit != 0 {
                        let outcome = self.with_room_script(|script, _| {
                            script.on_button_edge_with_world(
                                &ctx,
                                &snapshot,
                                name,
                                true,
                                &world_view,
                            )
                        });
                        if let Some(res) = outcome {
                            match res {
                                Ok(actions) => self.apply_mod_actions(actions, tick, now),
                                Err(error) => self.log_mod_fault(gen_id, "on_button", error),
                            }
                        }
                    }
                    if released_mask & bit != 0 {
                        let outcome = self.with_room_script(|script, _| {
                            script.on_button_edge_with_world(
                                &ctx,
                                &snapshot,
                                name,
                                false,
                                &world_view,
                            )
                        });
                        if let Some(res) = outcome {
                            match res {
                                Ok(actions) => self.apply_mod_actions(actions, tick, now),
                                Err(error) => self.log_mod_fault(gen_id, "on_button", error),
                            }
                        }
                    }
                }
            }
        }

        // 4. Dispatch per-tick hook `on_tick` (only builds context when script defines `on_tick`).
        if !self.hook_silenced("on_tick")
            && self
                .services()
                .mod_state
                .room_scripts
                .iter()
                .any(ModScript::has_on_tick)
        {
            let dt = TICK_PERIOD.as_secs_f64() * self.services().mod_state.active_rules.time_scale;
            let (ctx, world_view) = self.build_mod_context_and_world(tick, now, None);
            let outcome =
                self.with_room_script(|script, _| script.on_tick_with_world(&ctx, dt, &world_view));
            if let Some(res) = outcome {
                match res {
                    Ok(actions) => self.apply_mod_actions(actions, tick, now),
                    Err(error) => self.log_mod_fault(gen_id, "on_tick", error),
                }
            }
        }
    }

    fn step_mod_bot_ai(&mut self, tick: u32) {
        if self.services().mod_state.bot_ai_modes.is_empty() {
            return;
        }
        let speed_base = self.services().mod_state.active_rules.speed_scale
            * self.services().mod_state.active_rules.time_scale;
        let player_positions: Vec<[f64; 3]> = self
            .actors_index()
            .players_by_wire
            .values()
            .filter_map(|&e| self.world.get::<PlayerBodyState>(e))
            .filter(|p| p.alive())
            .map(|p| p.mover.pose().position)
            .collect();
        let entries: Vec<(u32, BotModAi)> = self
            .services()
            .mod_state
            .bot_ai_modes
            .iter()
            .map(|(&w, &m)| (w, m))
            .collect();
        let mut expired = Vec::new();
        for (wire, mode) in entries {
            let Some(&ecs_entity) = self.actors_index().by_wire.get(&wire) else {
                expired.push(wire);
                continue;
            };
            let speed_scale = self
                .services()
                .mod_state
                .player_speed_overrides
                .get(&wire)
                .copied()
                .unwrap_or(speed_base);
            let Some(mut state) = self.world.get_mut::<BotState>(ecs_entity) else {
                continue;
            };
            match mode {
                BotModAi::Idle => {
                    state.bot.stop_objective(tick);
                    state.bot.velocity = [0.0; 3];
                }
                BotModAi::Dance { base_y, until_tick } => {
                    if until_tick.is_some_and(|until| tick >= until) {
                        state.bot.position[1] = base_y;
                        expired.push(wire);
                    } else {
                        state.bot.step_mod_dance(tick, base_y);
                    }
                }
                BotModAi::Follow => {
                    if let Some(&target) = player_positions.iter().min_by(|a, b| {
                        let da = (a[0] - state.bot.position[0]).hypot(a[2] - state.bot.position[2]);
                        let db = (b[0] - state.bot.position[0]).hypot(b[2] - state.bot.position[2]);
                        da.total_cmp(&db)
                    }) {
                        state.bot.step_mod_follow(tick, target, speed_scale);
                    }
                }
            }
        }
        for wire in expired {
            self.services_mut().mod_state.bot_ai_modes.remove(&wire);
        }
    }

    fn step_custom_projectiles(&mut self, tick: u32, now: Duration) {
        if self.services().mod_state.custom_projectiles.is_empty() {
            return;
        }
        let dt = TICK_PERIOD.as_secs_f64() * self.services().mod_state.active_rules.time_scale;
        let rays = self.services().mod_state.rays.clone();
        let mut active = std::mem::take(&mut self.services_mut().mod_state.custom_projectiles);
        let mut survivors = Vec::with_capacity(active.len());
        let mut impacts: Vec<(u32, [f64; 3], f64, f64)> = Vec::new();

        for mut proj in active.drain(..) {
            if proj.ttl_ticks == 0 {
                continue;
            }
            proj.ttl_ticks -= 1;
            proj.velocity[1] -= proj.gravity * dt;
            let step = [
                proj.velocity[0] * dt,
                proj.velocity[1] * dt,
                proj.velocity[2] * dt,
            ];
            let step_len = (step[0] * step[0] + step[1] * step[1] + step[2] * step[2]).sqrt();
            let mut hit_pos = None;
            if step_len > 1e-6 {
                let dir = [step[0] / step_len, step[1] / step_len, step[2] / step_len];
                if let Some(rays) = rays.as_deref() {
                    if let Some(hit) = rays
                        .cast_ray(proj.position, dir, step_len, 0x0018)
                        .ok()
                        .flatten()
                    {
                        hit_pos = Some(hit.point);
                    }
                }
            }
            let next_pos = hit_pos.unwrap_or([
                proj.position[0] + step[0],
                proj.position[1] + step[1],
                proj.position[2] + step[2],
            ]);
            if hit_pos.is_none() {
                // Direct proximity hit against any living actor other than source
                let hit_r = proj.radius.clamp(0.45, 1.0);
                let hit_r2 = hit_r * hit_r;
                let direct = self
                    .actors_index()
                    .players_by_wire
                    .iter()
                    .filter(|&(&w, _)| w != proj.source)
                    .filter_map(|(_, &e)| self.world.get::<PlayerBodyState>(e))
                    .filter(|s| s.alive())
                    .any(|s| {
                        let p = s.mover.pose().position;
                        let dx = p[0] - next_pos[0];
                        let dy = (p[1] + 0.9) - next_pos[1];
                        let dz = p[2] - next_pos[2];
                        dx * dx + dy * dy + dz * dz <= hit_r2
                    })
                    || self
                        .actors_index()
                        .by_wire
                        .iter()
                        .filter(|&(&w, _)| w != proj.source)
                        .filter_map(|(_, &e)| self.world.get::<BotState>(e))
                        .filter(|s| !s.bot.dead)
                        .any(|s| {
                            let p = s.bot.position;
                            let dx = p[0] - next_pos[0];
                            let dy = (p[1] + 0.9) - next_pos[1];
                            let dz = p[2] - next_pos[2];
                            dx * dx + dy * dy + dz * dz <= hit_r2
                        });
                if direct {
                    hit_pos = Some(next_pos);
                }
            }
            if let Some(impact_at) = hit_pos {
                impacts.push((proj.source, impact_at, proj.damage, proj.radius));
            } else {
                proj.position = next_pos;
                survivors.push(proj);
            }
        }
        self.services_mut().mod_state.custom_projectiles = survivors;

        for (source, center, damage, radius) in impacts {
            let r2 = radius * radius;
            let mut victims = Vec::new();
            for (&wire, &e) in &self.actors_index().players_by_wire {
                if wire == source {
                    continue;
                }
                if let Some(s) = self.world.get::<PlayerBodyState>(e) {
                    if s.alive() {
                        let p = s.mover.pose().position;
                        let dx = p[0] - center[0];
                        let dy = (p[1] + 0.9) - center[1];
                        let dz = p[2] - center[2];
                        if dx * dx + dy * dy + dz * dz <= r2 {
                            victims.push(wire);
                        }
                    }
                }
            }
            for (&wire, &e) in &self.actors_index().by_wire {
                if wire == source {
                    continue;
                }
                if let Some(s) = self.world.get::<BotState>(e) {
                    if !s.bot.dead {
                        let p = s.bot.position;
                        let dx = p[0] - center[0];
                        let dy = (p[1] + 0.9) - center[1];
                        let dz = p[2] - center[2];
                        if dx * dx + dy * dy + dz * dz <= r2 {
                            victims.push(wire);
                        }
                    }
                }
            }
            for victim in victims {
                self.apply_mod_direct_damage(victim, source, damage, tick, now);
            }
        }
    }
}

mod actions;
