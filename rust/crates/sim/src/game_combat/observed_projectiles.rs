//! Observer reports coupled to authoritative projectile lifetimes.

use std::sync::Arc;

use bevy_ecs::{component::Component, entity::Entity};

use crate::{
    game_clock::TICK_PERIOD, script_enemy::EnemyProjectile, script_snapshot_wire::FrozenVolley,
    static_ray::Vec3,
};

use super::RoomSimulation;

#[derive(Clone, Debug)]
pub struct ObservedShot {
    pub(crate) volley: FrozenVolley,
    pub(crate) definition: u64,
    pub(crate) origin: [f32; 3],
    pub(crate) direction: Vec3,
    pub(crate) launched: u32,
    pub(crate) lifetime_ticks: u32,
    pub(crate) skip_owner: bool,
    pub(crate) script_actor: Option<u32>,
}

impl ObservedShot {
    pub fn new(
        volley: FrozenVolley,
        definition: u64,
        origin: Vec3,
        direction: Vec3,
        launched: u32,
        lifetime: f64,
    ) -> Self {
        Self {
            volley,
            definition,
            origin: origin.map(|value| value as f32),
            direction,
            launched,
            lifetime_ticks: (lifetime / TICK_PERIOD.as_secs_f64()).ceil() as u32,
            skip_owner: false,
            script_actor: None,
        }
    }

    pub fn with_skip_owner(mut self, skip_owner: bool) -> Self {
        self.skip_owner = skip_owner;
        self
    }
}

pub(super) struct StockShotBatch {
    pub(super) flights: Vec<EnemyProjectile>,
    pub(super) presentation: Option<ObservedShot>,
}

#[derive(Clone)]
pub enum ObservedProjectileEvent {
    Handoff {
        id: u64,
        actor: u32,
    },
    Launched {
        id: u64,
        presentation: Arc<ObservedShot>,
        count: u16,
        script_actors: Vec<Option<u32>>,
    },
    Position {
        id: u64,
        ordinal: usize,
        frame: u32,
        point: [f32; 3],
        velocity: [f32; 3],
    },
    Completed {
        id: u64,
        ordinal: usize,
        frame: u32,
        impact: bool,
        point: Option<[f32; 3]>,
    },
}

#[derive(Component)]
struct ObservedFlight {
    batch: u64,
    ordinal: usize,
}

#[derive(Default)]
pub(super) struct RoomProjectileReports {
    next_id: u64,
    events: Vec<ObservedProjectileEvent>,
}

impl RoomSimulation {
    pub(super) fn report_projectile_handoff(&mut self, flight: Entity, actor: u32) {
        if let Some(batch) = self.world.get::<ObservedFlight>(flight).map(|l| l.batch) {
            self.services_mut()
                .projectile_reports
                .events
                .push(ObservedProjectileEvent::Handoff { id: batch, actor });
        }
    }
    pub(super) fn spawn_admitted_launches(
        &mut self,
        connection: u32,
        owner: crate::game_replication::BodyId,
        launches: Vec<super::AdmittedFlight>,
    ) {
        let mut iter = launches.into_iter().peekable();
        while let Some(first) = iter.next() {
            let Some(presentation) = first.presentation.clone() else {
                let sequence = self.alloc_ecs_order();
                self.world.spawn((
                    first,
                    super::FlightOwnerComponent {
                        connection,
                        owner,
                        sequence,
                    },
                ));
                continue;
            };
            let event_key = presentation.volley.event;
            let mut group = vec![first];
            while let Some(next) = iter.peek() {
                if next
                    .presentation
                    .as_ref()
                    .is_some_and(|p| p.volley.event == event_key)
                {
                    group.push(iter.next().expect("peeked launch"));
                } else {
                    break;
                }
            }
            let script_actors: Vec<Option<u32>> = group
                .iter()
                .map(|launch| launch.presentation.as_ref().and_then(|p| p.script_actor))
                .collect();
            let batch_id = u16::try_from(group.len())
                .ok()
                .filter(|&count| count > 0)
                .and_then(|count| {
                    let reports = &mut self.services_mut().projectile_reports;
                    let id = reports.next_id;
                    reports.next_id = id.checked_add(1)?;
                    reports.events.push(ObservedProjectileEvent::Launched {
                        id,
                        presentation,
                        count,
                        script_actors,
                    });
                    Some(id)
                });
            for (ordinal, launch) in group.into_iter().enumerate() {
                let sequence = self.alloc_ecs_order();
                let mut entity = self.world.spawn((
                    launch,
                    super::FlightOwnerComponent {
                        connection,
                        owner,
                        sequence,
                    },
                ));
                if let Some(batch) = batch_id {
                    entity.insert(ObservedFlight { batch, ordinal });
                }
            }
        }
    }

    pub(super) fn spawn_stock_shots(&mut self, batches: Vec<StockShotBatch>) {
        for StockShotBatch {
            flights,
            presentation,
        } in batches
        {
            let id = presentation.and_then(|presentation| {
                let count = u16::try_from(flights.len())
                    .ok()
                    .filter(|&count| count > 0)?;
                let reports = &mut self.services_mut().projectile_reports;
                let id = reports.next_id;
                reports.next_id = id.checked_add(1)?;
                let script_actors = vec![presentation.script_actor; usize::from(count)];
                reports.events.push(ObservedProjectileEvent::Launched {
                    id,
                    presentation: Arc::new(presentation),
                    count,
                    script_actors,
                });
                Some(id)
            });
            for (ordinal, flight) in flights.into_iter().enumerate() {
                let order = self.alloc_ecs_order();
                let mut entity = self
                    .world
                    .spawn((flight, super::EnemyFlightOrderComponent(order)));
                if let Some(id) = id {
                    entity.insert(ObservedFlight { batch: id, ordinal });
                }
            }
        }
    }

    pub(super) fn complete_observed_projectile(
        &mut self,
        entity: Entity,
        frame: u32,
        impact: bool,
        point: Option<Vec3>,
    ) {
        let Some(&ObservedFlight { batch, ordinal }) = self.world.get::<ObservedFlight>(entity)
        else {
            return;
        };
        self.services_mut()
            .projectile_reports
            .events
            .push(ObservedProjectileEvent::Completed {
                id: batch,
                ordinal,
                frame,
                impact,
                point: point.map(|p| p.map(|v| v as f32)),
            });
    }

    pub(super) fn report_rebound_position(&mut self, entity: Entity, frame: u32) {
        if frame % crate::game_clock::SEND_EVERY != 0 {
            return;
        }
        let Some(&ObservedFlight { batch, ordinal }) = self.world.get::<ObservedFlight>(entity)
        else {
            return;
        };
        let flight = self
            .world
            .get::<super::AdmittedFlight>(entity)
            .map(|active| &active.flight)
            .or_else(|| {
                self.world
                    .get::<EnemyProjectile>(entity)
                    .map(|active| &active.flight)
            });
        let Some(flight) = flight else {
            return;
        };
        if flight.has_rebounded() || flight.combat_owner().is_some() {
            let point = flight.position().map(|axis| axis as f32);
            let velocity = flight.velocity().map(|axis| axis as f32);
            self.services_mut()
                .projectile_reports
                .events
                .push(ObservedProjectileEvent::Position {
                    id: batch,
                    ordinal,
                    frame,
                    point,
                    velocity,
                });
        }
    }

    pub fn take_projectile_reports(&mut self) -> Vec<ObservedProjectileEvent> {
        std::mem::take(&mut self.services_mut().projectile_reports.events)
    }
}
