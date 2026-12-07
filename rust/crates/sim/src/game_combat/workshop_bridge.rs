//! Layer 2 Native OW1 Workshop bridge (`orpheus-workshop`) on `RoomSimulation`.
//!
//! Runs strictly after Layer 1 (base mode / ECS / StateScript) and strictly before
//! Layer 3 (`orpheus-lua-mod` Super-Mod overlay), keeping Workshop variables and
//! rule execution completely isolated from Lua Super-Mods.

use std::{collections::HashMap, sync::Arc};

use orpheus_workshop::{
    WorkshopEffect, WorkshopEvent, WorkshopEventKind, WorkshopPlayerState, WorkshopProgram,
    WorkshopStatus, WorkshopVm, WorkshopWorldSnapshot,
};

use crate::{
    game_combat::{PlayerBodyState, RoomSimulation},
    game_heroes::HeroCatalog,
    mover::VelocityChange,
    script_init::{Relocation, ScriptedMotion},
    vitals::Death,
    world::{EntityUpdate, Operation},
};

const MAX_WORKSHOP_MESSAGES: usize = 64;

#[derive(Default)]
pub(super) struct RoomWorkshopState {
    pub(super) vm: Option<WorkshopVm>,
    pub(super) heroes: Option<Arc<HeroCatalog>>,
    pub(super) player_gravity_scales: HashMap<u32, f64>,
    pub(super) player_speed_scales: HashMap<u32, f64>,
    pub(super) messages: Vec<String>,
}

impl RoomSimulation {
    pub fn set_workshop_heroes(&mut self, heroes: Arc<HeroCatalog>) {
        self.services_mut().workshop_state.heroes = Some(heroes);
    }

    pub fn attach_workshop_program(&mut self, program: WorkshopProgram) {
        let ws = &mut self.services_mut().workshop_state;
        ws.vm = Some(WorkshopVm::new(program));
        ws.player_gravity_scales.clear();
        ws.player_speed_scales.clear();
        ws.messages.clear();
    }

    pub fn has_workshop_program(&self) -> bool {
        self.services().workshop_state.vm.is_some()
    }

    #[cfg_attr(not(any(test, feature = "inspector")), allow(dead_code))]
    pub fn workshop_status(&self) -> Option<WorkshopStatus> {
        self.services()
            .workshop_state
            .vm
            .as_ref()
            .map(WorkshopVm::status)
    }

    #[cfg(all(test, feature = "lua-mods"))]
    pub fn workshop_messages(&self) -> &[String] {
        &self.services().workshop_state.messages
    }

    #[cfg(all(test, feature = "lua-mods"))]
    pub fn workshop_vm(&self) -> Option<&WorkshopVm> {
        self.services().workshop_state.vm.as_ref()
    }

    fn resolve_workshop_player_ecs(&self, wire_or_owner: u32) -> Option<bevy_ecs::entity::Entity> {
        let players = &self.actors_index().players_by_wire;
        players.get(&wire_or_owner).copied().or_else(|| {
            players.values().copied().find(|&ecs| {
                self.world
                    .get::<PlayerBodyState>(ecs)
                    .is_some_and(|p| p.owner == wire_or_owner)
            })
        })
    }

    fn build_workshop_snapshot(&self, tick: u32) -> WorkshopWorldSnapshot {
        let players_by_wire = &self.actors_index().players_by_wire;
        let heroes = self.services().workshop_state.heroes.as_deref();
        let mut players = Vec::with_capacity(players_by_wire.len());
        for &ecs in players_by_wire.values() {
            let Some(state) = self.world.get::<PlayerBodyState>(ecs) else {
                continue;
            };
            let hero_name = heroes
                .and_then(|cat| cat.get(state.hero))
                .map(|h| h.name.clone())
                .unwrap_or_else(|| format!("0x{:016X}", state.hero));
            let (health, max_health) = state
                .vitals()
                .map(|v| (v.total(), v.maximum()))
                .unwrap_or((200.0, 200.0));
            let pose = state.mover.pose();
            let ult_charge = state
                .runtime
                .as_deref()
                .map_or(0.0, |r| r.ult_charge_percent());
            players.push(WorkshopPlayerState {
                entity: state.owner,
                team: state.team,
                hero_name,
                position: pose.position,
                velocity: pose.velocity,
                health,
                max_health,
                ult_charge,
                alive: state.alive(),
                grounded: pose.flags & crate::mover_posture::IN_AIR == 0,
                crouching: state.mover.crouched(),
                held_buttons: state.last_buttons,
                statuses: Vec::new(),
            });
        }
        WorkshopWorldSnapshot { tick, players }
    }

    /// Execute Layer 2 OW1 Workshop `Ongoing` rules and pending `Wait` timers for this tick.
    pub fn step_workshop_tick(&mut self, tick: u32) {
        if self.services().workshop_state.vm.is_none() {
            return;
        }
        let snapshot = self.build_workshop_snapshot(tick);
        let effects = match self.services_mut().workshop_state.vm.as_mut() {
            Some(vm) => vm.step_tick(&snapshot),
            None => return,
        };
        self.apply_workshop_effects(effects, tick);
    }

    /// Dispatch a discrete Layer 2 OW1 Workshop `Player Dealt Damage` / `Player Took Damage` event.
    pub fn workshop_dispatch_damage(
        &mut self,
        attacker: Option<u32>,
        victim: u32,
        damage: f64,
        tick: u32,
    ) {
        if self.services().workshop_state.vm.is_none() {
            return;
        }
        let snapshot = self.build_workshop_snapshot(tick);
        let mut effects = Vec::new();
        if let Some(vm) = self.services_mut().workshop_state.vm.as_mut() {
            if let Some(att) = attacker {
                effects.extend(vm.dispatch_event(
                    &snapshot,
                    WorkshopEvent {
                        kind: WorkshopEventKind::PlayerDealtDamage,
                        event_player: Some(att),
                        attacker: Some(att),
                        victim: Some(victim),
                        healer: None,
                        damage,
                    },
                ));
            }
            effects.extend(vm.dispatch_event(
                &snapshot,
                WorkshopEvent {
                    kind: WorkshopEventKind::PlayerTookDamage,
                    event_player: Some(victim),
                    attacker,
                    victim: Some(victim),
                    healer: None,
                    damage,
                },
            ));
        }
        self.apply_workshop_effects(effects, tick);
    }

    fn apply_workshop_effects(&mut self, effects: Vec<WorkshopEffect>, tick: u32) {
        for effect in effects {
            match effect {
                WorkshopEffect::Teleport { entity, position } => {
                    if let (Some(reloc), Some(ecs)) = (
                        Relocation::new(position),
                        self.resolve_workshop_player_ecs(entity),
                    ) {
                        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs) {
                            state
                                .mover
                                .queue_scripted_motion(tick, ScriptedMotion::Teleport(reloc));
                        }
                    }
                }
                WorkshopEffect::ApplyImpulse { entity, velocity } => {
                    let change = VelocityChange::Impulse(velocity);
                    if change.valid() {
                        if let Some(ecs) = self.resolve_workshop_player_ecs(entity) {
                            if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs) {
                                state.mover.queue_velocity_change(tick, change);
                            }
                        }
                    }
                }
                WorkshopEffect::SetGravityPercent { entity, percent } => {
                    let scale = (percent / 100.0).clamp(0.05, 5.0);
                    self.services_mut()
                        .workshop_state
                        .player_gravity_scales
                        .insert(entity, scale);
                }
                WorkshopEffect::SetMoveSpeedPercent { entity, percent } => {
                    let scale = (percent / 100.0).clamp(0.1, 5.0);
                    self.services_mut()
                        .workshop_state
                        .player_speed_scales
                        .insert(entity, scale);
                }
                WorkshopEffect::Damage {
                    target,
                    attacker,
                    amount,
                } => {
                    if let Some(ecs) = self.resolve_workshop_player_ecs(target) {
                        if let Some(id) = self.world.get::<PlayerBodyState>(ecs).map(|s| s.id) {
                            let now_secs =
                                f64::from(tick) * crate::game_clock::TICK_PERIOD.as_secs_f64();
                            let _ = self.damage_player_body_by_wire(
                                id,
                                amount,
                                Death {
                                    time: now_secs,
                                    frame: tick,
                                    killer: attacker.unwrap_or(0),
                                },
                                None,
                            );
                        }
                    }
                }
                WorkshopEffect::Heal { target, amount, .. } => {
                    if let Some(ecs) = self.resolve_workshop_player_ecs(target) {
                        let mut health_update = None;
                        if let Some(state) = self.world.get_mut::<PlayerBodyState>(ecs) {
                            let state = state.into_inner();
                            if state.alive() {
                                state.heal(amount);
                                if let Some(component) = state.take_health_update() {
                                    health_update = Some(EntityUpdate {
                                        entity: state.id.entity,
                                        operation: Some(Operation::Update(vec![component])),
                                        ..EntityUpdate::default()
                                    });
                                }
                            }
                        }
                        if let Some(update) = health_update {
                            self.events_mut().scripted_health.push(update);
                        }
                    }
                }
                WorkshopEffect::Kill { target, killer } => {
                    if let Some(ecs) = self.resolve_workshop_player_ecs(target) {
                        if let Some(id) = self.world.get::<PlayerBodyState>(ecs).map(|s| s.id) {
                            let now_secs =
                                f64::from(tick) * crate::game_clock::TICK_PERIOD.as_secs_f64();
                            let _ = self.damage_player_body_by_wire(
                                id,
                                10_000.0,
                                Death {
                                    time: now_secs,
                                    frame: tick,
                                    killer: killer.unwrap_or(0),
                                },
                                None,
                            );
                        }
                    }
                }
                WorkshopEffect::SetUltimateCharge { entity, percent } => {
                    if let Some(ecs) = self.resolve_workshop_player_ecs(entity) {
                        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(ecs) {
                            if let Some(rt) = state.runtime.as_deref_mut() {
                                let _ = rt.set_ult_charge_percent(percent);
                            }
                        }
                    }
                }
                WorkshopEffect::SmallMessage { text, .. }
                | WorkshopEffect::BigMessage { text, .. } => {
                    let messages = &mut self.services_mut().workshop_state.messages;
                    if messages.len() >= MAX_WORKSHOP_MESSAGES {
                        messages.remove(0);
                    }
                    messages.push(text);
                }
                WorkshopEffect::Respawn { .. }
                | WorkshopEffect::SetStatus { .. }
                | WorkshopEffect::ClearStatus { .. }
                | WorkshopEffect::CreateHudText { .. }
                | WorkshopEffect::DestroyHudText { .. }
                | WorkshopEffect::DestroyAllHudText => {}
            }
        }
    }
}
