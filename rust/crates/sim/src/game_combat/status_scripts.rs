//! Lifetimes for recipient-side scripts attached by an admitted status effect.
use bevy_ecs::component::Component as EcsComponent;

use super::{Entity, RoomSimulation};
use crate::script_init::{Component, InitFault, World};
use crate::script_wire::Variables;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Control {
    Stun,
    Sleep,
}

#[derive(Clone, Copy, Debug)]
pub enum StatusScriptOp<'a> {
    Play {
        caller: crate::script_init::Site,
        request: &'a crate::script_init::PlayScript,
    },
    Attach {
        graph: u32,
        source: u32,
    },
    Detach {
        graph: u32,
        instance: u16,
    },
}

impl StatusScriptOp<'_> {
    pub fn run(
        self,
        body: &mut Component,
        world: &mut impl World,
    ) -> Result<Option<u16>, InitFault> {
        match self {
            Self::Play { caller, request } => body
                .receive_room_play_script(caller, request, world)
                .map(|()| None),
            Self::Attach { graph, source } => body
                .attach_status_script(graph, source, Variables::new(), world)
                .map(Some),
            Self::Detach { graph, instance } => body
                .detach_status_script(instance, graph, world)
                .map(|()| None),
        }
    }
}

#[derive(EcsComponent, Clone, Copy, Debug)]
pub(crate) struct ActiveStatusScriptComponent {
    pub(crate) target_wire: u32,
    pub(crate) graph: u32,
    pub(crate) body: Entity,
    pub(crate) instance: u16,
    pub(super) kind: Control,
    pub(crate) until: u32,
    pub(crate) retirement_failed: bool,
    pub(crate) order: u64,
}

#[derive(EcsComponent, Clone, Copy, Debug)]
pub(crate) struct ActiveAuraStatusComponent {
    pub(crate) key: AuraStatusKey,
    pub(crate) source_body: Entity,
    pub(crate) target_body: Entity,
    pub(crate) instance: u16,
    pub(crate) retirement_failed: bool,
    pub(crate) order: u64,
}

pub(super) type AuraStatusKey = (u32, crate::script_init::Site, u32, u32);

impl RoomSimulation {
    pub(super) fn admits_projectile_control(&mut self, wire: u32, effect: u64) -> bool {
        let legacy = &crate::script_control::LEGACY_PROJECTILE_CONTROL;
        if !legacy.has_effect_marker(&crate::script_wire::Value::Asset(effect)) {
            return true;
        }
        let Ok(Some(bot)) = self.state_mut(wire) else {
            return true;
        };
        let Some(enemy) = bot
            .enemy
            .as_mut()
            .filter(|e| legacy.matches_recipient_mode(e.binding.mode))
        else {
            return true;
        };
        match enemy
            .scripts
            .legacy_projectile_control_allowed(&enemy.graphs, &enemy.binding)
        {
            Ok(allowed) => allowed,
            Err(error) => {
                enemy.halt(&mut bot.bot, error);
                false
            }
        }
    }
    fn status_body(&self, wire: u32) -> Option<Entity> {
        let index = self.actors_index();
        index
            .players_by_wire
            .get(&wire)
            .or_else(|| index.by_wire.get(&wire))
            .copied()
    }

    pub(super) fn find_status_script_entity(&self, target_wire: u32, graph: u32) -> Option<Entity> {
        self.world.iter_entities().find_map(|e| {
            let link = e.get::<ActiveStatusScriptComponent>()?;
            (link.target_wire == target_wire && link.graph == graph).then_some(e.id())
        })
    }

    pub(super) fn find_aura_status_entity(&self, key: AuraStatusKey) -> Option<Entity> {
        self.world.iter_entities().find_map(|e| {
            let link = e.get::<ActiveAuraStatusComponent>()?;
            (link.key == key).then_some(e.id())
        })
    }

    pub(super) fn status_script_keys_for_wire(&self, wire: u32) -> Vec<(u32, u32)> {
        let mut keys: Vec<(u64, (u32, u32))> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                let link = e.get::<ActiveStatusScriptComponent>()?;
                (link.target_wire == wire).then_some((link.order, (link.target_wire, link.graph)))
            })
            .collect();
        keys.sort_by_key(|(order, _)| *order);
        keys.into_iter().map(|(_, k)| k).collect()
    }

    #[cfg(test)]
    pub(super) fn has_active_status_script(&self, target_wire: u32, graph: u32) -> bool {
        self.find_status_script_entity(target_wire, graph).is_some()
    }

    #[cfg(test)]
    pub(super) fn status_script_component(
        &self,
        target_wire: u32,
        graph: u32,
    ) -> Option<ActiveStatusScriptComponent> {
        let entity = self.find_status_script_entity(target_wire, graph)?;
        self.world
            .get::<ActiveStatusScriptComponent>(entity)
            .copied()
    }

    #[cfg(test)]
    pub(super) fn clear_all_status_scripts_ecs(&mut self) {
        let to_despawn: Vec<Entity> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                (e.get::<ActiveStatusScriptComponent>().is_some()
                    || e.get::<ActiveAuraStatusComponent>().is_some())
                .then_some(e.id())
            })
            .collect();
        for entity in to_despawn {
            let _ = self.world.despawn(entity);
        }
    }

    pub(super) fn run_status_script(&mut self, wire: u32, op: StatusScriptOp<'_>) -> Option<u16> {
        self.try_status_script(wire, op)
            .and_then(Result::ok)
            .flatten()
    }

    fn try_status_script(
        &mut self,
        wire: u32,
        op: StatusScriptOp<'_>,
    ) -> Option<Result<Option<u16>, String>> {
        let result = if let Some(id) = self.player_handle_for_wire(wire) {
            let player = self.player_body_mut(id)?;
            let runtime = player.runtime.as_mut()?;
            let outcome = runtime.status_script(op);
            if outcome.is_ok() {
                player.mover.set_cinematic_aim(runtime.cinematic_aim());
                player.mover.set_pitch_lock(runtime.pitch_lock());
                player
                    .mover
                    .set_surface_target_mode(runtime.surface_target_mode());
                player.mover.set_authored_facing(runtime.authored_facing());
                player.mover.set_tether(runtime.active_tether());
                player.mover.set_ball_roll_speed(runtime.ball_roll_speed());
                player.mover.set_mover_override(runtime.mover_override());
                let velocity_changes = runtime.take_velocity_changes();
                if runtime
                    .vitals()
                    .is_some_and(|vitals| vitals.death().is_some())
                {
                    player.mover.clear_pending_motion();
                } else {
                    if !player.mover.is_stunned() {
                        player.mover.set_move_request(runtime.move_request());
                    }
                    for (frame, change, _server_only) in velocity_changes {
                        player.mover.queue_status_velocity_change(frame, change);
                    }
                }
                if let Some(modifiers) = runtime.movement_modifiers() {
                    let frame = player.mover.pose().frame.unwrap_or(player.frame);
                    player.mover.track_modifiers(frame, modifiers);
                }
            }
            outcome
        } else if let Some(pet_entity) = self.actors_index().pet_entities.get(&wire).copied() {
            let component_opt = self
                .world
                .get_mut::<super::deployables::RoomPet>(pet_entity)
                .and_then(|mut pet| pet.component.take());
            let mut component = component_opt?;
            let outcome = {
                let mut host =
                    crate::room_script_world::RoomScriptWorld::new(&mut self.world, pet_entity);
                op.run(&mut component, &mut host)
                    .map_err(|err| err.to_string())
            };
            if let Some(mut pet) = self
                .world
                .get_mut::<super::deployables::RoomPet>(pet_entity)
            {
                pet.component = Some(component);
            }
            outcome
        } else if let Some(dep_entity) = self.actors_index().deployable_entities.get(&wire).copied()
        {
            let component_opt = self
                .world
                .get_mut::<super::deployables::RoomDeployable>(dep_entity)
                .and_then(|mut dep| dep.component.take());
            let mut component = component_opt?;
            let outcome = {
                let mut host =
                    crate::room_script_world::RoomScriptWorld::new(&mut self.world, dep_entity);
                op.run(&mut component, &mut host)
                    .map_err(|err| err.to_string())
            };
            if let Some(mut dep) = self
                .world
                .get_mut::<super::deployables::RoomDeployable>(dep_entity)
            {
                dep.component = Some(component);
            }
            outcome
        } else {
            let mut synced_health = None;
            let outcome = {
                let bot = self.state_mut(wire).ok()??;
                if let Some(script) = bot.stock_script.as_mut() {
                    let before_vitals = script.vitals_snapshot();
                    let outcome = script.status_script(op);
                    if outcome.is_ok() {
                        let changes = script.take_velocity_changes();
                        if !changes.is_empty() && !bot.bot.dead && bot.vitals.death().is_none() {
                            bot.bot.queue_status_velocity_changes(changes);
                        }
                        if script.sync_vitals_into(&before_vitals, &mut bot.vitals) {
                            synced_health = Some(super::bot_health_update(bot, false));
                        }
                    }
                    outcome
                } else {
                    let enemy = bot.enemy.as_mut().filter(|enemy| enemy.fault.is_none())?;
                    enemy
                        .scripts
                        .status_script(&enemy.graphs, &enemy.binding, &mut bot.vitals, op)
                }
            };
            if let Some(update) = synced_health {
                self.events_mut().scripted_health.push(update);
            }
            outcome
        };
        if let Err(error) = &result {
            eprintln!("status script {wire:08X} {op:?}: {error}");
        }
        Some(result)
    }

    pub(super) fn attach_control_script(
        &mut self,
        wire: u32,
        graph: Option<u32>,
        source: u32,
        kind: Control,
        tick: u32,
        ticks: u32,
    ) {
        let (Some(graph), Some(body)) = (graph, self.status_body(wire)) else {
            return;
        };
        let key = (wire, graph);
        let until = tick.saturating_add(ticks);
        if let Some(entity) = self.find_status_script_entity(wire, graph) {
            if let Some(mut link) = self.world.get_mut::<ActiveStatusScriptComponent>(entity) {
                if link.body == body && link.until > tick {
                    link.until = link.until.max(until);
                    return;
                }
            }
        }
        if !self.detach_control_script(key) {
            return;
        }
        if let Some(instance) =
            self.run_status_script(wire, StatusScriptOp::Attach { graph, source })
        {
            let order = self.alloc_ecs_order();
            self.world.spawn(ActiveStatusScriptComponent {
                target_wire: wire,
                graph,
                body,
                instance,
                kind,
                until,
                retirement_failed: false,
                order,
            });
        }
    }

    pub(super) fn detach_control_script(&mut self, key: (u32, u32)) -> bool {
        let Some(entity) = self.find_status_script_entity(key.0, key.1) else {
            return true;
        };
        let Some(link) = self
            .world
            .get::<ActiveStatusScriptComponent>(entity)
            .copied()
        else {
            return true;
        };
        if self.status_body(key.0) == Some(link.body) {
            if link.retirement_failed {
                return false;
            }
            let op = StatusScriptOp::Detach {
                graph: key.1,
                instance: link.instance,
            };
            if self
                .try_status_script(key.0, op)
                .is_some_and(|result| result.is_err())
            {
                // The host/VM transaction rolled back. Keep the instance identity
                // until this body retires, without replaying a broken exit each tick.
                if let Some(mut link) = self.world.get_mut::<ActiveStatusScriptComponent>(entity) {
                    link.retirement_failed = true;
                }
                return false;
            }
        }
        let _ = self.world.despawn(entity);
        true
    }

    pub(super) fn attach_aura_status_script(
        &mut self,
        source: u32,
        site: crate::script_init::Site,
        target: u32,
        effect: u64,
    ) -> Vec<super::RoomScriptRequest> {
        let Some(graph) = self.config().status_scripts.graph_for(effect) else {
            return Vec::new();
        };
        let (Some(source_body), Some(target_body)) =
            (self.status_body(source), self.status_body(target))
        else {
            return Vec::new();
        };
        let key = (source, site, target, graph);
        if let Some(entity) = self.find_aura_status_entity(key) {
            if self
                .world
                .get::<ActiveAuraStatusComponent>(entity)
                .is_some_and(|link| {
                    link.source_body == source_body && link.target_body == target_body
                })
            {
                return Vec::new();
            }
        }
        if !self.detach_aura_status_key(key) {
            return Vec::new();
        }
        let Some(instance) =
            self.run_status_script(target, StatusScriptOp::Attach { graph, source })
        else {
            return Vec::new();
        };
        let order = self.alloc_ecs_order();
        self.world.spawn(ActiveAuraStatusComponent {
            key,
            source_body,
            target_body,
            instance,
            retirement_failed: false,
            order,
        });
        self.take_immediate_status_requests(target)
    }

    pub(super) fn detach_aura_status_script(
        &mut self,
        source: u32,
        site: crate::script_init::Site,
        target: u32,
        effect: u64,
    ) {
        let Some(graph) = self.config().status_scripts.graph_for(effect) else {
            return;
        };
        self.detach_aura_status_key((source, site, target, graph));
    }

    fn detach_aura_status_key(&mut self, key: AuraStatusKey) -> bool {
        let Some(entity) = self.find_aura_status_entity(key) else {
            return true;
        };
        let Some(link) = self.world.get::<ActiveAuraStatusComponent>(entity).copied() else {
            return true;
        };
        let (_, _, target, graph) = key;
        if self.status_body(target) == Some(link.target_body) {
            if link.retirement_failed {
                return false;
            }
            let op = StatusScriptOp::Detach {
                graph,
                instance: link.instance,
            };
            if self
                .try_status_script(target, op)
                .is_some_and(|result| result.is_err())
            {
                if let Some(mut link) = self.world.get_mut::<ActiveAuraStatusComponent>(entity) {
                    link.retirement_failed = true;
                }
                return false;
            }
        }
        let _ = self.world.despawn(entity);
        true
    }

    fn take_immediate_status_requests(&mut self, wire: u32) -> Vec<super::RoomScriptRequest> {
        if let Some(id) = self.player_handle_for_wire(wire) {
            return self
                .player_body_mut(id)
                .and_then(|player| player.runtime.as_mut())
                .map(|runtime| runtime.take_script_requests())
                .unwrap_or_default();
        }
        if let Ok(Some(bot)) = self.state_mut(wire) {
            if let Some(script) = bot.stock_script.as_mut() {
                return script.take_script_requests();
            }
            if let Some(enemy) = bot.enemy.as_mut().filter(|e| e.fault.is_none()) {
                return enemy.scripts.take_script_requests();
            }
        }
        Vec::new()
    }

    pub(super) fn settle_control_scripts(&mut self, tick: u32) {
        let mut expired: Vec<(u64, (u32, u32))> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                let link = e.get::<ActiveStatusScriptComponent>()?;
                if link.retirement_failed && self.status_body(link.target_wire) == Some(link.body) {
                    return None;
                }
                let state = self.actor_status(link.target_wire);
                let deadline = state.and_then(|s| match link.kind {
                    Control::Sleep => s.sleep_until,
                    Control::Stun => s.stunned_until,
                });
                (tick >= link.until
                    || deadline.is_none_or(|t| t <= tick)
                    || self.status_body(link.target_wire) != Some(link.body))
                .then_some((link.order, (link.target_wire, link.graph)))
            })
            .collect();
        expired.sort_by_key(|(order, _)| *order);
        for (_, key) in expired {
            self.detach_control_script(key);
        }
        let mut expired_auras: Vec<(u64, AuraStatusKey)> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                let link = e.get::<ActiveAuraStatusComponent>()?;
                let (source, _, target, _) = link.key;
                if link.retirement_failed && self.status_body(target) == Some(link.target_body) {
                    return None;
                }
                (self.status_body(source) != Some(link.source_body)
                    || self.status_body(target) != Some(link.target_body))
                .then_some((link.order, link.key))
            })
            .collect();
        expired_auras.sort_by_key(|(order, _)| *order);
        for (_, key) in expired_auras {
            self.detach_aura_status_key(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{game_content::GameMap, scene_assets::SceneAssets, vitals::Death};
    use std::{path::PathBuf, time::Duration};

    #[test]
    #[ignore = "requires 104319 Practice Range and the extracted status script catalog"]
    fn prepared_room_attaches_admitted_sleep_and_stun_once_and_retires_each_effect() {
        let dir = PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
        let scene = SceneAssets::load(&dir).unwrap();
        let mut scene = scene.prepare(GameMap::practice_range()).unwrap();
        let room = scene.simulation_mut();
        let opponent = room
            .states()
            .flatten()
            .find(|s| s.stock_script.is_some())
            .unwrap();
        let target = opponent.bot.entity;
        let team = opponent.bot.spawn.team;
        let source = room
            .bodies()
            .unwrap()
            .find(|bot| bot.spawn.team != team)
            .unwrap()
            .entity;
        let sleep = 0x04a0_0000_0000_026f;
        let stun = 0x04a0_0000_0000_0079;
        for (effect, early_wake) in [(sleep, true), (stun, false)] {
            let graph = room.config().status_scripts.graph_for(effect).unwrap();
            let tick = if early_wake { 300 } else { 800 };
            room.prepare_spatial_frame(tick).unwrap();
            room.actor_status_mut(target)
                .expect("target actor status")
                .cc_immune_until = Some(tick + 3);
            room.apply_projectile_status_effect(effect, source, target, false, tick);
            room.apply_projectile_status_effect(effect, source, target, true, tick + 3);
            assert!(!room.has_active_status_script(target, graph));
            room.apply_projectile_status_effect(effect, source, target, false, tick + 4);
            let instance = room
                .status_script_component(target, graph)
                .unwrap()
                .instance;
            let observed = room
                .state_mut(target)
                .unwrap()
                .unwrap()
                .stock_script
                .as_ref()
                .unwrap()
                .projection()
                .unwrap();
            let branches: Vec<_> = observed
                .snapshot
                .instances
                .iter()
                .filter(|(_, i)| i.graph == graph || i.graph == 0x224e)
                .map(|(id, i)| {
                    (
                        id,
                        i.graph,
                        i.states
                            .iter()
                            .filter(|(_, state)| state.active)
                            .map(|(slot, _)| *slot)
                            .collect::<Vec<_>>(),
                    )
                })
                .collect();
            eprintln!("status {graph:04X} application instance/graph/active states {branches:X?}");
            let count = |room: &RoomSimulation| {
                let e = room.actors_index().by_wire[&target];
                let bot = room.world.get::<super::super::BotState>(e).unwrap();
                let projection = bot.stock_script.as_ref().unwrap().projection().unwrap();
                projection
                    .snapshot
                    .instances
                    .values()
                    .filter(|i| i.graph == graph || (graph == 0x0228 && i.graph == 0x224e))
                    .count()
            };
            assert_eq!(
                count(room),
                1,
                "room never attached exactly one recipient graph"
            );
            room.apply_projectile_status_effect(effect, source, target, false, tick + 5);
            assert_eq!(
                room.status_script_component(target, graph)
                    .unwrap()
                    .instance,
                instance
            );
            assert_eq!(count(room), 1);
            let deadline = room.status_script_component(target, graph).unwrap().until;
            if early_wake {
                let frame = tick + 6;
                room.settle_health(
                    target,
                    super::super::HealthEffect::Damage(1.0),
                    Death {
                        time: 0.0,
                        frame,
                        killer: source,
                    },
                    Duration::ZERO,
                )
                .unwrap();
            } else {
                room.step_status_effects(deadline);
            }
            assert!(!room.has_active_status_script(target, graph));
            assert_eq!(count(room), 0, "retired wrapper is still mounted");
        }

        let frame = 1200;
        let graph = room.config().status_scripts.graph_for(stun).unwrap();
        room.prepare_spatial_frame(frame).unwrap();
        room.apply_projectile_status_effect(stun, source, target, false, frame);
        assert!(room.has_active_status_script(target, graph));
        room.kill_bot_for_test(target, frame + 1, Duration::ZERO);
        let deadline = room.state_mut(target).unwrap().unwrap().respawn_at.unwrap();
        let replaced = room.respawn_due(frame + 2, deadline).unwrap();
        assert!(replaced.iter().any(|change| change.retired == target));
        assert!(!room.has_active_status_script(target, graph));
        assert!(room.status_body(target).is_none());
        room.apply_projectile_status_effect(stun, source, target, false, frame + 3);
        assert!(!room.has_active_status_script(target, graph));
    }
}
