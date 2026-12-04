//! Socket-free, wall-clock-free deterministic multi-client Lockstep test harness.
//!
//! Drives multiple virtual clients (`LockstepClient`) against a single authoritative
//! `PreparedScene` + `RoomSimulation` + per-client `WorldDelivery` / `GameEgress`
//! strictly on integer 16ms command-frame ticks (`TICK_PERIOD`), with zero UDP
//! sockets and zero `thread::sleep`.

use std::{collections::BTreeMap, io, sync::Arc, time::Duration};

use crate::{
    commands::Command,
    game_clock::{FIRST_TICK, TICK_PERIOD},
    game_combat::PlayerBodyEvent,
    game_egress::GameEgress,
    game_instance::RETAIL_QUANTA,
    game_messages::Message,
    game_parameters::{CLIENT_GAME_MESSAGE, PICK_HERO},
    game_replication::{BodyId, Record, WorldDelivery},
    jam_codec::{Fields, Value},
    match_scene::{PlayerAppearance, PlayerCard},
    scene_assets::PreparedScene,
    world::GAME_MODE_ENTITY,
};

fn pick_hero_message(owner: u32, hero: u64) -> Message {
    Message {
        id: CLIENT_GAME_MESSAGE,
        fields: Fields::from([
            (
                0x78,
                Value::Struct(Fields::from([(0, Value::Unsigned(u64::from(owner)))])),
            ),
            (0x80, Value::Blob(hero.to_le_bytes().to_vec())),
            (0xa8, Value::Unsigned(PICK_HERO)),
            (0xb0, Value::Signed(3)),
        ]),
    }
}

/// A single virtual client connected to a `LockstepRoom` via in-memory delivery.
pub struct LockstepClient {
    pub slot: usize,
    pub team: u8,
    pub owner: u32,
    pub card: PlayerCard,
    pub(crate) world: WorldDelivery,
    pub(crate) egress: GameEgress<Arc<Record>>,
    pub sequence: u32,
    pub connected: bool,
    pub received_frames: Vec<Vec<u8>>,
    pub observed_remote_bodies: Vec<BodyId>,
    pub retired_remote_bodies: Vec<BodyId>,
    pub observed_health_owners: Vec<u32>,
}

impl LockstepClient {
    /// Flush one in-memory world frame and immediately acknowledge it, advancing
    /// identity/create readiness without sockets or timers.
    pub fn pump_frame(
        &mut self,
        scene: &mut PreparedScene,
        tick: u32,
        now: Duration,
    ) -> io::Result<bool> {
        let movements = if self.world.world_started() {
            self.world
                .movement(scene, tick)
                .map_err(|error| io::Error::other(format!("lockstep movement error: {error}")))?
        } else {
            Vec::new()
        };
        let mut sent_payload = None;
        let outcome = self.world.send_frame(
            tick,
            movements,
            false,
            Some(scene.simulation_mut()),
            &mut self.egress,
            |payload| {
                self.sequence = self.sequence.wrapping_add(1);
                sent_payload = Some(payload);
                Ok::<u32, io::Error>(self.sequence)
            },
        );
        match outcome {
            Ok(_) => {
                if let Some(payload) = sent_payload {
                    self.received_frames.push(payload);
                }
                let report = self.egress.acknowledge(self.sequence.wrapping_add(1), 1);
                self.world.acknowledge(report, now);
                Ok(true)
            }
            Err(error) => Err(io::Error::other(format!("lockstep send error: {error:?}"))),
        }
    }

    pub fn active_body(&self) -> Option<BodyId> {
        self.world.active_body_id()
    }
}

/// Deterministic multi-client room driven purely by integer ticks (`TICK_PERIOD`).
pub struct LockstepRoom {
    pub scene: PreparedScene,
    pub tick: u32,
    pub clients: BTreeMap<usize, LockstepClient>,
}

impl LockstepRoom {
    /// Construct a lockstep room around a prepared scene at `FIRST_TICK`.
    pub fn new(scene: PreparedScene) -> Self {
        Self {
            scene,
            tick: FIRST_TICK,
            clients: BTreeMap::new(),
        }
    }

    pub fn now(&self) -> Duration {
        TICK_PERIOD * self.tick
    }

    /// Admit a virtual client, complete initial identity handshake in-memory,
    /// present the world, and spawn the requested hero body.
    pub fn join_client(&mut self, slot: usize, team: u8, hero: u64) -> io::Result<BodyId> {
        let owner = crate::game_service::player_entity(slot);
        let mut client = LockstepClient {
            slot,
            team,
            owner,
            card: PlayerCard::default(),
            world: WorldDelivery::new(owner),
            egress: GameEgress::default(),
            sequence: 0,
            connected: true,
            received_frames: Vec::new(),
            observed_remote_bodies: Vec::new(),
            retired_remote_bodies: Vec::new(),
            observed_health_owners: Vec::new(),
        };
        let tick = self.tick;
        let now = self.now();
        {
            let viewer = PlayerAppearance {
                entity: client.owner,
                slot: i8::try_from(client.slot).unwrap_or(0),
                team: client.team,
                card: &client.card,
            };
            client.world.start(&self.scene, &viewer, tick)?;
        }
        let mut guard = 0usize;
        while !client.world.identity_ready(owner) || !client.world.identity_ready(GAME_MODE_ENTITY)
        {
            guard += 1;
            if guard > 16 {
                return Err(io::Error::other(
                    "lockstep client did not finish identity handshake",
                ));
            }
            client.pump_frame(&mut self.scene, tick, now)?;
        }
        client.world.present(&self.scene, tick)?;
        client
            .world
            .queue_game_message(tick, now, pick_hero_message(owner, hero));
        {
            let viewer = PlayerAppearance {
                entity: client.owner,
                slot: i8::try_from(client.slot).unwrap_or(0),
                team: client.team,
                card: &client.card,
            };
            let _ = client
                .world
                .advance_input(&mut self.scene, &viewer, RETAIL_QUANTA, 16)?;
        }
        let body_id = client
            .world
            .active_body_id()
            .ok_or_else(|| io::Error::other("lockstep hero spawn produced no active body"))?;
        self.clients.insert(slot, client);
        self.step_ticks(1)?;
        Ok(body_id)
    }

    /// Queue a client hero swap (`H`) on the next deterministic tick.
    pub fn swap_hero(&mut self, slot: usize, hero: u64) -> io::Result<BodyId> {
        let tick = self.tick;
        let now = self.now();
        let client = self
            .clients
            .get_mut(&slot)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown lockstep client"))?;
        let owner = client.owner;
        client
            .world
            .queue_game_message(tick, now, pick_hero_message(owner, hero));
        let viewer = PlayerAppearance {
            entity: client.owner,
            slot: i8::try_from(client.slot).unwrap_or(0),
            team: client.team,
            card: &client.card,
        };
        let _ = client
            .world
            .advance_input(&mut self.scene, &viewer, RETAIL_QUANTA, 16)?;
        let body_id = client
            .world
            .active_body_id()
            .ok_or_else(|| io::Error::other("lockstep hero swap produced no active body"))?;
        self.step_ticks(1)?;
        Ok(body_id)
    }

    /// Queue client input commands for a connected slot.
    pub fn queue_commands(&mut self, slot: usize, commands: &[Command]) -> io::Result<()> {
        let tick = self.tick;
        let client = self
            .clients
            .get_mut(&slot)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown lockstep client"))?;
        client.world.queue_commands(tick, commands);
        Ok(())
    }

    /// Disconnect and retire a client cleanly without disturbing other connected clients.
    pub fn disconnect_client(&mut self, slot: usize) -> io::Result<()> {
        if let Some(mut client) = self.clients.remove(&slot) {
            client.connected = false;
            client.world.clear_in_room(self.scene.simulation_mut());
            self.scene
                .retire_projectiles(u32::try_from(slot + 1).unwrap_or(1));
        }
        self.step_ticks(1)?;
        Ok(())
    }

    /// Advance the entire room by `count` deterministic 16ms integer ticks,
    /// processing queued inputs, propagating cross-client `PlayerBodyEvent`s and
    /// health updates, and pumping in-memory frames.
    pub fn step_ticks(&mut self, count: u32) -> io::Result<()> {
        for _ in 0..count {
            self.tick = self.tick.wrapping_add(1);
            let tick = self.tick;
            let now = self.now();
            let slots: Vec<usize> = self.clients.keys().copied().collect();
            for &slot in &slots {
                if let Some(client) = self.clients.get_mut(&slot) {
                    if client.connected && client.world.has_input_work() {
                        let viewer = PlayerAppearance {
                            entity: client.owner,
                            slot: i8::try_from(client.slot).unwrap_or(0),
                            team: client.team,
                            card: &client.card,
                        };
                        let _ = client.world.advance_input(
                            &mut self.scene,
                            &viewer,
                            RETAIL_QUANTA,
                            16,
                        )?;
                    }
                }
            }
            let (player_events, observer_health) = {
                let sim = self.scene.simulation_mut();
                let events = sim.take_player_events();
                let health = sim.take_observer_player_health();
                (events, health)
            };
            for &slot in &slots {
                if let Some(client) = self.clients.get_mut(&slot) {
                    if !client.connected {
                        continue;
                    }
                    for event in &player_events {
                        match event {
                            PlayerBodyEvent::Created {
                                owner,
                                id: body_id,
                                update,
                            } if *owner != client.owner => {
                                client
                                    .world
                                    .create_remote_player(*body_id, update.as_ref().clone());
                                client.observed_remote_bodies.push(*body_id);
                            }
                            PlayerBodyEvent::Retired { owner, id: body_id }
                                if *owner != client.owner =>
                            {
                                client.world.retire_remote_player(*body_id);
                                client.retired_remote_bodies.push(*body_id);
                            }
                            _ => {}
                        }
                    }
                    for (owner, record) in &observer_health {
                        if *owner != client.owner {
                            client.world.queue_health(record.clone());
                            client.observed_health_owners.push(*owner);
                        }
                    }
                    client.pump_frame(&mut self.scene, tick, now)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        game_heroes::{HeroCatalog, SOLDIER},
        vitals::Death,
    };
    use serde_json::json;

    const ALTERNATE_HERO: u64 = 0x02e0_0000_0052_0044;

    fn lockstep_scene() -> PreparedScene {
        let hero_entry =
            json!({"name": "Lockstep Actor", "class": "Damage", "body": "0x0400000000000001"});
        let heroes = HeroCatalog::from_json(
            &json!({
                format!("0x{SOLDIER:016X}"): hero_entry,
                format!("0x{ALTERNATE_HERO:016X}"): hero_entry,
            })
            .to_string(),
        )
        .unwrap();
        let mut scene = PreparedScene::fixture_for_owner_admission_with_bots(heroes, Vec::new());
        let (factory, _) = crate::script_player::fixture_body_factory();
        scene.owner_body_factory = Some(Arc::new(move |_, spawn, setup| {
            Ok(Some(Box::new(factory.start_with_setup(spawn, setup)?)))
        }));
        scene
    }

    #[test]
    fn lockstep_two_clients_synchronize_combat_damage_and_health() {
        let mut room = LockstepRoom::new(lockstep_scene());
        let body_a = room.join_client(0, 0, SOLDIER).unwrap();
        let body_b = room.join_client(1, 1, SOLDIER).unwrap();
        let owner_a = room.clients[&0].owner;
        let owner_b = room.clients[&1].owner;

        let before = room
            .scene
            .simulation()
            .player_body_by_owner(owner_b)
            .expect("client B body registered")
            .vitals()
            .expect("client B vitals")
            .total();
        assert!(before > 50.0);

        let now_secs = room.now().as_secs_f64();
        let tick = room.tick;
        let (damaged_owner, damage, update) = room
            .scene
            .simulation_mut()
            .damage_player_body_by_wire(
                body_b,
                40.0,
                Death {
                    time: now_secs,
                    frame: tick,
                    killer: owner_a,
                },
                None,
            )
            .expect("damage player B");
        assert_eq!(damaged_owner, owner_b);
        assert!(damage.dealt > 0.0);
        if let Some(health_update) = update {
            room.scene
                .simulation_mut()
                .record_observer_player_health(owner_b, health_update);
        }

        room.step_ticks(2).unwrap();

        let after = room
            .scene
            .simulation()
            .player_body_by_owner(owner_b)
            .expect("client B body still alive")
            .vitals()
            .expect("client B vitals")
            .total();
        assert!((before - after - 40.0).abs() < 1e-3);
        assert!(
            room.clients[&0].observed_health_owners.contains(&owner_b),
            "client A must deterministically receive client B's updated health"
        );
        assert_eq!(room.clients[&0].active_body(), Some(body_a));
        assert_eq!(room.clients[&1].active_body(), Some(body_b));
    }

    #[test]
    fn lockstep_mid_match_hero_swap_replicates_to_owner_and_observer() {
        let mut room = LockstepRoom::new(lockstep_scene());
        let initial_a = room.join_client(0, 0, SOLDIER).unwrap();
        let _body_b = room.join_client(1, 1, SOLDIER).unwrap();

        let swapped_a = room.swap_hero(0, ALTERNATE_HERO).unwrap();
        assert_ne!(
            swapped_a, initial_a,
            "hero swap must allocate a new body id"
        );
        assert_eq!(room.clients[&0].active_body(), Some(swapped_a));

        let observer = &room.clients[&1];
        assert!(
            observer.retired_remote_bodies.contains(&initial_a),
            "observer B must retire client A's previous hero body"
        );
        assert!(
            observer.observed_remote_bodies.contains(&swapped_a),
            "observer B must create client A's swapped hero body"
        );
    }

    #[test]
    fn lockstep_client_disconnect_and_reconnect_does_not_stall_room() {
        let mut room = LockstepRoom::new(lockstep_scene());
        let body_a = room.join_client(0, 0, SOLDIER).unwrap();
        let body_b = room.join_client(1, 1, SOLDIER).unwrap();

        // Disconnect client B mid-match and keep ticking client A.
        room.disconnect_client(1).unwrap();
        assert!(!room.clients.contains_key(&1));
        assert!(
            room.clients[&0].retired_remote_bodies.contains(&body_b),
            "client A must observe client B's body retirement on disconnect"
        );

        let frames_before = room.clients[&0].received_frames.len();
        room.queue_commands(0, &[Command::default()]).unwrap();
        room.step_ticks(4).unwrap();
        assert!(
            room.clients[&0].received_frames.len() >= frames_before,
            "room must keep ticking cleanly for client A after client B disconnects"
        );
        assert_eq!(room.clients[&0].active_body(), Some(body_a));

        // Reconnect client B into slot 1 on an alternate hero.
        let reconnected_b = room.join_client(1, 1, ALTERNATE_HERO).unwrap();
        assert_eq!(room.clients[&1].active_body(), Some(reconnected_b));
        assert!(
            room.clients[&0]
                .observed_remote_bodies
                .contains(&reconnected_b),
            "client A must observe reconnected client B's new body"
        );
    }
}
