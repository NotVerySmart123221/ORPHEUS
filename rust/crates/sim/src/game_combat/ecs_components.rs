//! Pure `bevy_ecs::Component` definitions for combat statuses, projectiles,
//! deployable mechanics, map health packs, and per-actor cooldowns inside
//! `RoomSimulation.world`.

use bevy_ecs::component::Component;

use crate::{game_replication::BodyId, static_ray::Vec3};

/// Room-authoritative per-actor combat status effects driven by retail `m_277A4ECA`
/// effect GUIDs (anti-heal / heal-boost, sleep, freeze buildup, lingering HoT).
///
/// Attached directly to the actor's ECS `Entity` in `RoomSimulation.world`.
#[derive(Component, Clone, Copy, Debug, Default)]
pub(crate) struct ActorStatusComponent {
    pub(crate) anti_heal_until: Option<u32>,
    pub(crate) heal_boost_until: Option<u32>,
    pub(crate) sleep_until: Option<u32>,
    pub(crate) stunned_until: Option<u32>,
    pub(crate) hacked_until: Option<u32>,
    pub(crate) invulnerable_until: Option<u32>,
    pub(crate) cc_immune_until: Option<u32>,
    pub(crate) chill_stacks: u8,
    pub(crate) chill_last_tick: u32,
    pub(crate) hot_ticks: u16,
    pub(crate) hot_per_tick: f64,
    pub(crate) hot_source: u32,
    pub(crate) dot_ticks: u16,
    pub(crate) dot_per_tick: f64,
    pub(crate) dot_source: u32,
    /// Root effect (e.g. Steel Trap): clamps horizontal velocity without blocking weapon fire.
    pub(crate) rooted_until: Option<u32>,
    /// Two-stage pull tether `(puller_wire, target_pos, expires_tick)`.
    pub(crate) hook_pull: Option<(u32, Vec3, u32)>,
    /// Continuous beam charge level `0.0..=2.0`.
    pub(crate) beam_charge: f32,
    pub(crate) beam_last_hit_tick: u32,
}

/// Active staff healing/damage link entity stored in `RoomSimulation.world`.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct WitchStaffLinkComponent {
    pub(crate) source_wire: u32,
    pub(crate) target_wire: u32,
    pub(crate) instance: u16,
}

/// Active Echo Duplicate transform attached to the owning player entity.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DuplicateStateComponent {
    pub(crate) owner: u32,
    pub(crate) original_body: u64,
    pub(crate) expires_tick: u32,
}

/// Pending body revert queued when a duplicated or possessed alternate body expires/reverts.
/// Spawned as an ECS entity so it survives body replacement until consumed.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PendingDuplicateRevertComponent {
    pub(crate) owner: u32,
    pub(crate) original_body: u64,
}

/// Per-actor jump-pad reuse cooldown attached to the actor entity.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct JumpPadCooldownComponent {
    pub(crate) ready_tick: u32,
}

/// Per-actor hurt-voice throttle history attached to the actor entity.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HurtVoiceHistoryComponent {
    pub(crate) last_tick: u32,
    pub(crate) variant: usize,
}

/// Per-actor bot voice-reply cooldown attached to the actor entity.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BotReplyCooldownComponent {
    pub(crate) ready_tick: u32,
}

/// Tracks the most recent hostile attacker `(attacker_body_wire, tick)` on a victim entity
/// for environmental cliff-kill attribution.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RecentAttackerComponent {
    pub(crate) attacker_wire: u32,
    pub(crate) tick: u32,
}

/// Ownership and deterministic launch order for a player `AdmittedFlight` projectile entity.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FlightOwnerComponent {
    pub(crate) connection: u32,
    pub(crate) owner: BodyId,
    pub(crate) sequence: u64,
}

/// Optional server-side replicated wire entity ID for a non-predicted projectile flight.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ServerProjectileWireComponent(pub(crate) u32);

/// Deterministic spawn order for an `EnemyProjectile` entity.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct EnemyFlightOrderComponent(pub(crate) u64);

/// Gliding Self-Destruct bomb entity: glides forward and detonates with LOS/barrier occlusion.
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct SelfDestructBombComponent {
    pub(crate) owner: u32,
    pub(crate) team: u8,
    pub(crate) position: Vec3,
    pub(crate) velocity: Vec3,
    pub(crate) detonate_tick: u32,
    pub(crate) order: u64,
}

/// Fallen ally soul anchor entity spawned on player or bot death (10s window).
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct SoulAnchorComponent {
    pub(crate) body: BodyId,
    pub(crate) bot: Option<u32>,
    pub(crate) team: u8,
    pub(crate) position: Vec3,
    pub(crate) expires_tick: u32,
}

/// Map health pack entity spawned from `MapEnvironment::health_packs()`.
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct HealthPackComponent {
    pub(crate) index: usize,
    pub(crate) position: Vec3,
    pub(crate) ready_at_tick: u32,
    pub(crate) hacked_by: Option<(u8, u32)>,
    pub(crate) last_picker: u32,
    pub(crate) generation: u8,
    pub(crate) was_cooling_down: bool,
    pub(crate) cooldown_ticks: u32,
}

impl super::RoomSimulation {
    pub(crate) fn spawn_soul_anchor(
        &mut self,
        body: BodyId,
        bot: Option<u32>,
        team: u8,
        position: Vec3,
        expires_tick: u32,
    ) {
        self.world.spawn(SoulAnchorComponent {
            body,
            bot,
            team,
            position,
            expires_tick,
        });
    }

    pub(crate) fn spawn_self_destruct_bomb_entity(
        &mut self,
        owner: u32,
        team: u8,
        position: Vec3,
        velocity: Vec3,
        detonate_tick: u32,
    ) {
        let order = self.alloc_ecs_order();
        self.world.spawn(SelfDestructBombComponent {
            owner,
            team,
            position,
            velocity,
            detonate_tick,
            order,
        });
    }

    pub(crate) fn insert_active_duplicate(
        &mut self,
        owner: u32,
        original_body: u64,
        expires_tick: u32,
    ) {
        let stale: Vec<bevy_ecs::entity::Entity> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                e.get::<DuplicateStateComponent>()
                    .is_some_and(|d| d.owner == owner)
                    .then_some(e.id())
            })
            .collect();
        for entity in stale {
            if let Ok(mut e) = self.world.get_entity_mut(entity) {
                e.remove::<DuplicateStateComponent>();
            }
        }
        if let Some(handle) = self.actors_index().players_by_owner.get(&owner).copied() {
            if let Ok(mut e) = self.world.get_entity_mut(handle.entity) {
                e.insert(DuplicateStateComponent {
                    owner,
                    original_body,
                    expires_tick,
                });
                return;
            }
        }
        self.world.spawn(DuplicateStateComponent {
            owner,
            original_body,
            expires_tick,
        });
    }

    pub(crate) fn remove_active_duplicate(
        &mut self,
        owner: u32,
    ) -> Option<DuplicateStateComponent> {
        let found = self.world.iter_entities().find_map(|e| {
            let d = e.get::<DuplicateStateComponent>()?;
            (d.owner == owner).then_some((e.id(), *d))
        })?;
        let (entity, dup) = found;
        let has_player = self.world.get::<super::PlayerBodyState>(entity).is_some();
        if has_player {
            if let Ok(mut e) = self.world.get_entity_mut(entity) {
                e.remove::<DuplicateStateComponent>();
            }
        } else {
            let _ = self.world.despawn(entity);
        }
        Some(dup)
    }

    pub(crate) fn insert_pending_duplicate_revert(&mut self, owner: u32, original_body: u64) {
        let stale: Vec<bevy_ecs::entity::Entity> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                e.get::<PendingDuplicateRevertComponent>()
                    .is_some_and(|p| p.owner == owner)
                    .then_some(e.id())
            })
            .collect();
        for entity in stale {
            let _ = self.world.despawn(entity);
        }
        self.world.spawn(PendingDuplicateRevertComponent {
            owner,
            original_body,
        });
    }

    pub(crate) fn remove_pending_duplicate_revert(&mut self, owner: u32) -> Option<u64> {
        let (entity, body) = self.world.iter_entities().find_map(|e| {
            let p = e.get::<PendingDuplicateRevertComponent>()?;
            (p.owner == owner).then_some((e.id(), p.original_body))
        })?;
        let _ = self.world.despawn(entity);
        Some(body)
    }

    pub(crate) fn has_any_witch_staff_links(&self) -> bool {
        self.world
            .iter_entities()
            .any(|e| e.get::<WitchStaffLinkComponent>().is_some())
    }

    pub(crate) fn take_witch_staff_links(&mut self) -> indexmap::IndexMap<u32, (u32, u16)> {
        let links: Vec<(bevy_ecs::entity::Entity, WitchStaffLinkComponent)> = self
            .world
            .iter_entities()
            .filter_map(|e| e.get::<WitchStaffLinkComponent>().map(|l| (e.id(), *l)))
            .collect();
        let mut out = indexmap::IndexMap::with_capacity(links.len());
        for (entity, link) in links {
            let _ = self.world.despawn(entity);
            out.insert(link.source_wire, (link.target_wire, link.instance));
        }
        out
    }

    pub(crate) fn store_witch_staff_links(&mut self, links: indexmap::IndexMap<u32, (u32, u16)>) {
        for (source_wire, (target_wire, instance)) in links {
            self.world.spawn(WitchStaffLinkComponent {
                source_wire,
                target_wire,
                instance,
            });
        }
    }

    pub(crate) fn player_flight_entities_by_connection(
        &self,
        connection: u32,
    ) -> Option<(BodyId, Vec<bevy_ecs::entity::Entity>)> {
        let mut flights: Vec<(u64, BodyId, bevy_ecs::entity::Entity)> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                let meta = e.get::<FlightOwnerComponent>()?;
                (meta.connection == connection).then_some((meta.sequence, meta.owner, e.id()))
            })
            .collect();
        if flights.is_empty() {
            return None;
        }
        flights.sort_by_key(|(seq, _, _)| *seq);
        let owner = flights[0].1;
        let order = flights.into_iter().map(|(_, _, entity)| entity).collect();
        Some((owner, order))
    }

    pub(crate) fn enemy_projectile_entities_ordered(&self) -> Vec<bevy_ecs::entity::Entity> {
        let mut flights: Vec<(u64, bevy_ecs::entity::Entity)> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                let _ = e.get::<crate::script_enemy::EnemyProjectile>()?;
                let order = e.get::<EnemyFlightOrderComponent>().map_or(0, |o| o.0);
                Some((order, e.id()))
            })
            .collect();
        flights.sort_by_key(|(order, _)| *order);
        flights.into_iter().map(|(_, e)| e).collect()
    }
}
