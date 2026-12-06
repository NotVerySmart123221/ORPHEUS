//! Full-lifecycle dedicated per-room OS thread workers (`orpheus-room-<id>`).
//!
//! Each live `Room` resides exclusively inside its own persistent OS thread from
//! `open_match` until retirement or fault, running an independent 16ms grid clock
//! with `guard_room` (`catch_unwind`) fault isolation and atomic link/route cleanup.

use std::{
    collections::{HashMap, VecDeque},
    io,
    net::UdpSocket as StdUdpSocket,
    sync::{Arc, Mutex, RwLock, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use indexmap::IndexMap;

#[cfg(any(test, feature = "inspector"))]
use super::MAX_DEBUG_ACTORS;
use super::{
    CareerRecorder, FaultRecord, INPUT_PER_PEER, INPUT_PER_TURN, MatchId, Room, RoomError,
    RoomStage, guard_room, leave_message,
};
#[cfg(any(test, feature = "inspector"))]
use crate::game_debug;
#[cfg(feature = "lua-debug")]
use crate::patrol_script::PatrolScript;
use crate::{
    game_clock::{GameClock, Step, next_tick_after},
    game_connection::{GameConnections, Outgoing, Received, SILENCE_TIME, Timeout},
    game_egress::SendError,
    game_ingress::MapReadiness,
    game_link::{ACK, KIND_FRAME, Packet},
    game_timing::WorkerTiming,
    jam_codec::Schemas,
};

pub(super) const MAX_RECENT_FAULTS: usize = 64;

/// Shared lightweight tables accessed for sub-microsecond cipher/route ops.
#[derive(Clone)]
pub(super) struct SharedRouterTables {
    pub(super) links: Arc<Mutex<GameConnections>>,
    pub(super) routes: Arc<RwLock<HashMap<u32, MatchId>>>,
    pub(super) recent_faults: Arc<Mutex<VecDeque<FaultRecord>>>,
    pub(super) tx_socket: Arc<StdUdpSocket>,
    pub(super) schemas: Arc<Schemas>,
    pub(super) career_recorder: Arc<Mutex<Option<CareerRecorder>>>,
    pub(super) timing: Option<Arc<Mutex<WorkerTiming>>>,
    pub(super) start: Instant,
    pub(super) exited_tx: mpsc::Sender<MatchId>,
}

pub(super) fn send_std(socket: &StdUdpSocket, outgoing: Outgoing) -> io::Result<u32> {
    let count = socket.send_to(&outgoing.datagram, outgoing.address)?;
    if count != outgoing.datagram.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "partial game datagram",
        ));
    }
    Ok(outgoing.sequence)
}

pub(super) fn is_transient_udp_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock
            | io::ErrorKind::Interrupted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionRefused
    )
}

pub(super) enum RoomCommand {
    Receive {
        received: Received,
        now: Duration,
    },
    Expire {
        connection: u32,
        reason: Timeout,
    },
    RetireMember {
        connection: u32,
        reply: mpsc::SyncSender<()>,
    },
    SendHome {
        connection: u32,
        now: Duration,
        reason: &'static str,
        reply: mpsc::SyncSender<()>,
    },
    CheckLoaded {
        connection: u32,
        reply: mpsc::SyncSender<bool>,
    },
    HasWorld {
        reply: mpsc::SyncSender<bool>,
    },
    StartCustomMode {
        connection: u32,
        reply: mpsc::SyncSender<bool>,
    },
    MoveCustomSeat {
        connection: u32,
        lobby_team: u8,
        slot: Option<u8>,
        spectator_capacity: u8,
        reply: mpsc::SyncSender<Option<u8>>,
    },
    Skin {
        connection: u32,
        hero: u64,
        skin: crate::world::SkinTheme,
        now: Duration,
        reply: mpsc::SyncSender<()>,
    },
    SetWorkshopProgram {
        program: Arc<orpheus_workshop::WorkshopProgram>,
    },
    #[cfg(feature = "lua-mods")]
    SetModHost {
        host: Arc<Mutex<crate::mod_script::ModHost>>,
    },
    #[cfg(feature = "lua-mods")]
    ModChat {
        connection: u32,
        sender_name: String,
        text: String,
        now: Duration,
        reply: mpsc::SyncSender<Vec<String>>,
    },
    #[cfg(feature = "lua-mods")]
    DrainModChat {
        reply: mpsc::SyncSender<Vec<String>>,
    },
    #[cfg(feature = "lua-debug")]
    SwapPatrol {
        script: PatrolScript,
        generation: u64,
        reply: mpsc::SyncSender<bool>,
    },
    #[cfg(any(test, feature = "inspector"))]
    DebugSnapshot {
        control_enabled: bool,
        reply: mpsc::SyncSender<Option<(game_debug::Room, bool, u32)>>,
    },
    #[cfg(any(test, feature = "inspector"))]
    DebugControl {
        command: game_debug::RoomControlCommand,
        reply: mpsc::SyncSender<io::Result<game_debug::RoomControlStatus>>,
    },
    #[cfg(test)]
    Inject {
        stage: RoomStage,
        fault: super::room::InjectedFault,
        reply: mpsc::SyncSender<bool>,
    },
    #[cfg(test)]
    QueryThreadId {
        reply: mpsc::SyncSender<thread::ThreadId>,
    },
    Shutdown,
}

/// Handle held by the light UDP router for one full-lifecycle resident room thread.
pub(super) struct ResidentRoomHandle {
    pub(super) tx: mpsc::Sender<RoomCommand>,
    handle: Option<JoinHandle<()>>,
}

impl ResidentRoomHandle {
    pub(super) fn spawn(id: MatchId, room: Room, tables: SharedRouterTables) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let name = format!("orpheus-room-{:08x}", id[0] as u32);
        orpheus_core::log_debug!(
            "room",
            "spawning resident thread {name} match={:016x}",
            id[0]
        );
        let handle = thread::Builder::new().name(name).spawn(move || {
            let mut actor = ResidentRoom::new(id, room, tables);
            actor.run(rx);
        })?;
        Ok(Self {
            tx,
            handle: Some(handle),
        })
    }

    pub(super) fn shutdown_and_join(&mut self) {
        let _ = self.tx.send(RoomCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ResidentRoomHandle {
    fn drop(&mut self) {
        self.shutdown_and_join();
    }
}

struct ResidentRoom {
    id: MatchId,
    room: Room,
    tables: SharedRouterTables,
    clock: GameClock,
    order: IndexMap<u32, ()>,
    next_input_peer: Option<u32>,
    alive: bool,
}

impl ResidentRoom {
    fn new(id: MatchId, room: Room, tables: SharedRouterTables) -> Self {
        Self {
            id,
            room,
            tables,
            clock: GameClock::default(),
            order: IndexMap::new(),
            next_input_peer: None,
            alive: true,
        }
    }

    fn run(&mut self, rx: mpsc::Receiver<RoomCommand>) {
        let _timer_guard = orpheus_launcher::HighResTimerGuard::acquire();
        let mut due = self.tables.start.elapsed();
        while self.alive {
            // 1. Drain any queued commands non-blockingly.
            let mut handled = 0usize;
            while handled < 64 {
                match rx.try_recv() {
                    Ok(cmd) => {
                        self.handle_command(cmd);
                        handled += 1;
                        if !self.alive {
                            break;
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.retire_all_links();
                        self.alive = false;
                        break;
                    }
                }
            }
            if !self.alive {
                break;
            }
            // 2. Advance room-local input backlog.
            let input_backlog = self.advance_input(self.tables.start.elapsed());
            if !self.alive {
                break;
            }
            // 3. Advance independent 16ms grid tick when due.
            let now = self.tables.start.elapsed();
            if now >= due {
                let scheduled = due;
                let Some((next, missed)) = next_tick_after(scheduled, now) else {
                    self.fault_and_retire(
                        RoomStage::FinishTick,
                        None,
                        RoomError::Invariant("room tick clock exhausted"),
                    );
                    break;
                };
                due = next;
                let sample =
                    self.tables.timing.is_some() && !self.clock.draining() && self.world_started();
                let began = sample.then(Instant::now);
                self.tick(now, missed);
                if let (Some(timing_lock), Some(began)) = (&self.tables.timing, began) {
                    if let Ok(mut timing) = timing_lock.lock() {
                        timing.record_tick(began.elapsed(), now - scheduled, missed);
                    }
                }
                if !self.alive {
                    break;
                }
            }
            // 4. Wait until the next command or 16ms tick boundary.
            if input_backlog || handled == 64 {
                continue;
            }
            let wait = due.saturating_sub(self.tables.start.elapsed());
            match rx.recv_timeout(wait) {
                Ok(cmd) => self.handle_command(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.retire_all_links();
                    self.alive = false;
                }
            }
        }
        orpheus_core::log_debug!("room", "exiting resident thread match={:016x}", self.id[0]);
        let _ = self.tables.exited_tx.send(self.id);
    }

    fn world_started(&self) -> bool {
        self.room
            .members
            .values()
            .filter_map(|member| member.peer.as_ref())
            .any(|peer| peer.world.world_started())
    }

    fn remove_order(&mut self, connection: u32) {
        if self.next_input_peer == Some(connection) {
            self.next_input_peer = self.order.get_index_of(&connection).and_then(|index| {
                (1..self.order.len()).find_map(|offset| {
                    self.order
                        .get_index((index + offset) % self.order.len())
                        .map(|(&id, _)| id)
                })
            });
        }
        self.order.shift_remove(&connection);
    }

    fn retire_all_links(&mut self) {
        let mut connections: Vec<u32> = self.room.members.keys().copied().collect();
        if let Ok(mut routes) = self.tables.routes.write() {
            routes.retain(|&conn, &mut owner| {
                if owner == self.id {
                    connections.push(conn);
                    false
                } else {
                    true
                }
            });
        }
        connections.sort_unstable();
        connections.dedup();
        if let Ok(mut links) = self.tables.links.lock() {
            for conn in connections {
                links.revoke(conn);
            }
        }
        self.order.clear();
        self.next_input_peer = None;
        self.room.members.clear();
    }

    fn fault_and_retire(&mut self, stage: RoomStage, connection: Option<u32>, error: RoomError) {
        let record = FaultRecord {
            id: self.id,
            tick: self.clock.frame(),
            stage,
            connection,
            reason: error.category(),
        };
        // Atomically revoke all links & routes BEFORE publishing the fault record,
        // guaranteeing retired_seats_absent & retired_link_rejects with zero race.
        self.retire_all_links();
        if let Ok(mut faults) = self.tables.recent_faults.lock() {
            if faults.len() == MAX_RECENT_FAULTS {
                faults.pop_front();
            }
            faults.push_back(record);
        }
        eprintln!(
            "game room {:016X}{:016X} retired after {} fault at tick {}: {error}",
            self.id[0],
            self.id[1],
            stage.name(),
            self.clock.frame()
        );
        self.alive = false;
    }

    fn run_stage<T>(
        &mut self,
        stage: RoomStage,
        connection: Option<u32>,
        work: impl FnOnce(&mut Room) -> Result<T, RoomError>,
    ) -> Option<T> {
        match guard_room(&mut self.room, stage, work) {
            Ok(value) => Some(value),
            Err(error) => {
                self.fault_and_retire(stage, connection, error);
                None
            }
        }
    }

    fn flush_career_records(&mut self) {
        let recorder = self
            .tables
            .career_recorder
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        if let Some(recorder) = recorder {
            if let Some(world) = &mut self.room.world {
                let records = world.scene.simulation_mut().take_completed_career_records();
                for (owner, record) in records {
                    if let Some(player) = self.room.players.iter().find(|p| p.entity == owner) {
                        recorder(&player.info.name, &record);
                    }
                }
            }
        }
    }

    fn retire_member(&mut self, connection: u32) {
        if !self.room.members.contains_key(&connection) {
            return;
        }
        let clock_frame = self.clock.frame();
        let done = self.run_stage(RoomStage::Retire, Some(connection), |room| {
            let room_tick = room.sim_tick(clock_frame);
            let now_secs = f64::from(room_tick) * crate::game_clock::TICK_PERIOD.as_secs_f64();
            room.retire_member(connection, now_secs)
        });
        self.flush_career_records();
        if done.is_some() {
            if let Ok(mut links) = self.tables.links.lock() {
                links.revoke(connection);
            }
            if let Ok(mut routes) = self.tables.routes.write() {
                routes.remove(&connection);
            }
            self.remove_order(connection);
            if self.room.members.is_empty() {
                self.alive = false;
            }
        }
    }

    fn send_home(&mut self, connection: u32, now: Duration, reason: &'static str) {
        let begin = self
            .tables
            .links
            .lock()
            .ok()
            .is_some_and(|mut links| links.begin_leaving(connection, now));
        if begin {
            eprintln!("game peer {connection:08X} sent home: {reason}");
            let schemas = Arc::clone(&self.tables.schemas);
            self.run_stage(RoomStage::Loading, Some(connection), |room| {
                room.with_peer(connection, |_, peer, _| {
                    peer.reliable(&schemas, leave_message())?;
                    Ok(())
                })
            });
        }
    }

    fn handle_receive(&mut self, received: Received, now: Duration) {
        let connection = received.connection;
        let schemas = Arc::clone(&self.tables.schemas);
        let tick = self.clock.frame();
        let draining = self.clock.draining();
        let ok = self.run_stage(RoomStage::Receive, Some(connection), |room| {
            let room_tick = room.sim_tick(tick);
            room.receive(connection, &received, &schemas, room_tick, now, draining)
        });
        if ok.is_none() {
            return;
        }
        if let Some(Err(error)) = received.control {
            self.fault_and_retire(RoomStage::Receive, Some(connection), RoomError::Link(error));
            return;
        }
        if received.closed {
            eprintln!("game peer {connection:08X} closed by client");
            self.retire_member(connection);
            return;
        }
        if received.admitted {
            self.order.insert(connection, ());
        }
        if draining && received.admitted {
            self.send_home(connection, now, "server draining on admit");
        }
    }

    fn advance_input(&mut self, now: Duration) -> bool {
        let ordered: Vec<_> = self.order.keys().copied().collect();
        if ordered.is_empty() || self.clock.draining() || self.room.is_paused() {
            return false;
        }
        let start = self
            .next_input_peer
            .and_then(|next| ordered.iter().position(|&id| id == next))
            .unwrap_or(0);
        let tick = self.clock.frame();
        let mut remaining = INPUT_PER_TURN;
        let mut peer_limit_hits = 0u64;
        for offset in 0..ordered.len() {
            let connection = ordered[(start + offset) % ordered.len()];
            if !self.order.contains_key(&connection) {
                continue;
            }
            let has_work = self
                .room
                .members
                .get(&connection)
                .and_then(|member| member.peer.as_ref())
                .is_some_and(|peer| peer.world.has_input_work());
            if !has_work {
                continue;
            }
            if let Some(index) = self.order.get_index_of(&connection) {
                self.next_input_peer = self
                    .order
                    .get_index((index + 1) % self.order.len())
                    .map(|(&id, _)| id);
            }
            let budget = remaining.min(INPUT_PER_PEER);
            let result = self.run_stage(RoomStage::Input, Some(connection), |room| {
                let room_tick = room.sim_tick(tick);
                let room_now = room.sim_now(now);
                room.input(connection, room_tick, room_now, budget)
            });
            let Some((used, leave)) = result else {
                return false;
            };
            remaining -= used;
            if self.tables.timing.is_some() && used == INPUT_PER_PEER {
                peer_limit_hits += 1;
            }
            if leave {
                self.send_home(connection, now, "input queue requested leave");
                if !self.alive {
                    return false;
                }
            }
            if remaining == 0 {
                break;
            }
        }
        let backlog = !self.room.is_paused()
            && self
                .room
                .members
                .values()
                .filter_map(|member| member.peer.as_ref())
                .any(|peer| peer.world.has_input_work());
        if let Some(timing_lock) = &self.tables.timing {
            if let Ok(mut timing) = timing_lock.lock() {
                timing.record_input(
                    INPUT_PER_TURN - remaining,
                    peer_limit_hits,
                    remaining == 0,
                    backlog,
                );
            }
        }
        backlog
    }

    fn tick(&mut self, now: Duration, missed: u64) {
        let has_members = !self.room.members.is_empty();
        let (tick, send_frames, drain, _force) = match self.clock.step(missed, has_members) {
            Step::Simulate { frame, send_world } => (frame, send_world, false, false),
            Step::Drain {
                frame,
                entered,
                force,
                send_reliable,
            } => {
                if entered {
                    self.run_stage(RoomStage::Drain, None, |room| {
                        #[cfg(any(test, feature = "inspector"))]
                        room.debug_control.reset_on_drain();
                        if let Some(world) = &mut room.world {
                            world.scene.clear_projectiles();
                            world.scene.simulation_mut().clear_players();
                        }
                        for peer in room
                            .members
                            .values_mut()
                            .filter_map(|member| member.peer.as_mut())
                        {
                            peer.clear_world();
                        }
                        Ok(())
                    });
                    if !self.alive {
                        return;
                    }
                    let connections: Vec<_> = self.order.keys().copied().collect();
                    for connection in connections {
                        self.send_home(connection, now, "game clock drain");
                        if !self.alive {
                            return;
                        }
                    }
                }
                (frame, send_reliable, true, force)
            }
        };

        #[cfg(any(test, feature = "inspector"))]
        let (simulate, room_tick, room_now, send_world, stepped) = if !drain {
            let plan = self.room.debug_control.plan_tick(tick, now, send_frames);
            (
                plan.simulate,
                plan.tick,
                plan.now,
                plan.send_world,
                plan.stepped,
            )
        } else {
            (false, tick, now, false, false)
        };
        #[cfg(not(any(test, feature = "inspector")))]
        let (simulate, room_tick, room_now, send_world, stepped) =
            (!drain, tick, now, send_frames, false);

        let mut finish_out = None;
        if !drain {
            if stepped {
                let connections: Vec<_> = self.order.keys().copied().collect();
                for connection in connections {
                    let has_work = self
                        .room
                        .members
                        .get(&connection)
                        .and_then(|member| member.peer.as_ref())
                        .is_some_and(|peer| peer.world.has_input_work());
                    if !has_work {
                        continue;
                    }
                    let result = self.run_stage(RoomStage::Input, Some(connection), |room| {
                        room.input(connection, room_tick, room_now, INPUT_PER_PEER)
                    });
                    if !self.alive {
                        return;
                    }
                    if matches!(result, Some((_, true))) {
                        self.send_home(connection, now, "debug step input leave");
                        if !self.alive {
                            return;
                        }
                    }
                }
            }
            if simulate {
                self.run_stage(RoomStage::Bots, None, |room| {
                    room.advance_custom_mode(room_now)?;
                    if let Some(world) = &mut room.world {
                        world.scene.step_bots(room_tick, &world.patrol)?;
                    }
                    room.advance_mines(room_tick, room_now)?;
                    Ok(())
                });
                if !self.alive {
                    return;
                }
                let connections: Vec<_> = self.order.keys().copied().collect();
                let schemas = Arc::clone(&self.tables.schemas);
                for connection in connections {
                    self.run_stage(RoomStage::Projectiles, Some(connection), |room| {
                        room.with_peer(connection, |room, peer, slot| {
                            let Some(world) = &mut room.world else {
                                return Ok(());
                            };
                            let player = &room.players[slot];
                            if !player.gone && peer.world.world_started() {
                                let encounter_hero = world
                                    .scene
                                    .simulation()
                                    .player_body_by_owner(peer.world.owner())
                                    .map(|state| state.hero);
                                world.scene.try_step_encounter(room_tick, encounter_hero)?;
                                peer.world.queue_encounter_presentation(&world.scene)?;
                                peer.advance_payload_voice(&schemas, player.info.team, room_now)?;
                                peer.world.queue_custom_mode_presentation(
                                    &world.scene,
                                    room_tick,
                                    player.info.team,
                                    room_now,
                                )?;
                                peer.world.advance_controller_ack(room_now)?;
                            }
                            let activity = world.scene.owner_room_activity();
                            if let Some(body_id) = peer.world.active_body_id() {
                                world
                                    .scene
                                    .simulation_mut()
                                    .set_player_activity(body_id, activity);
                            }
                            let context = crate::game_combat::ShotContext {
                                team: player.info.team,
                                quanta: player.quanta(),
                                tick: room_tick,
                                now: room_now,
                            };
                            if let Some((source, pulses)) = peer
                                .world
                                .advance_fields(world.scene.simulation_mut(), room_tick)?
                            {
                                let (simulation, queries) = world.scene.bot_simulation();
                                simulation.heal_allies(
                                    &queries,
                                    context.team,
                                    Some(source.entity),
                                    Some(source),
                                    &pulses,
                                )?;
                            }
                            peer.world
                                .advance_biotic_views(world.scene.simulation(), room_tick)?;
                            let Some((owner, launches)) = peer
                                .world
                                .take_projectile_launches(world.scene.simulation_mut())
                            else {
                                world.scene.retire_projectiles(connection);
                                return Ok(());
                            };
                            let (simulation, queries) = world.scene.bot_simulation();
                            let (outcomes, hits) = simulation.advance_projectiles(
                                &queries,
                                connection,
                                owner,
                                launches,
                                context,
                                |entity| peer.world.actor_contact_ready(entity),
                            )?;
                            peer.world.finish_projectiles(owner, room_tick, outcomes)?;
                            simulation.deliver_coalesced_hits(peer.world.owner(), &hits);
                            for hit in hits {
                                peer.bot_hit(hit);
                            }
                            Ok(())
                        })
                    });
                    if !self.alive {
                        return;
                    }
                }
                finish_out = self.run_stage(RoomStage::FinishTick, None, |room| {
                    room.finish_simulation(room_tick, room_now)
                });
                if !self.alive {
                    return;
                }
                self.flush_career_records();
            }
        }

        let connections: Vec<_> = self.order.keys().copied().collect();
        for connection in connections {
            let schemas = Arc::clone(&self.tables.schemas);
            let finish_ref = finish_out.as_ref();
            let loaded = self.run_stage(RoomStage::Loading, Some(connection), |room| {
                room.with_peer(connection, |room, peer, slot| {
                    let mut leave = false;
                    let encounter_finished = peer.world.encounter_screens_delivered()
                        && room.world.as_ref().is_some_and(|world| {
                            world.scene.simulation().encounter_screens_complete()
                        });
                    if simulate && encounter_finished {
                        if let Some(world) = &mut room.world {
                            peer.clear_world_in_room(world.scene.simulation_mut());
                            world.scene.retire_projectiles(connection);
                        } else {
                            peer.clear_world();
                        }
                        peer.loading = MapReadiness::default();
                        leave = true;
                    } else if simulate {
                        if let Err(error) =
                            peer.advance_loading(&schemas, room, slot, now, room_tick)
                        {
                            match error {
                                RoomError::Operation(error) => {
                                    eprintln!(
                                        "Game loading for connection {connection} stopped: {error}"
                                    );
                                    if let Some(world) = &mut room.world {
                                        peer.clear_world_in_room(world.scene.simulation_mut());
                                        world.scene.retire_projectiles(connection);
                                    } else {
                                        peer.clear_world();
                                    }
                                    peer.loading = MapReadiness::default();
                                    leave = true;
                                }
                                error => return Err(error),
                            }
                        }
                    }
                    if let Some(res) = finish_ref {
                        for record in &res.created {
                            peer.world.create_bot(record.clone());
                        }
                        for event in &res.player_events {
                            match event {
                                crate::game_combat::PlayerBodyEvent::Created {
                                    owner,
                                    id: body_id,
                                    update,
                                } if *owner != peer.world.owner() => {
                                    peer.world
                                        .create_remote_player(*body_id, update.as_ref().clone());
                                }
                                crate::game_combat::PlayerBodyEvent::Retired {
                                    owner,
                                    id: body_id,
                                } if *owner != peer.world.owner() => {
                                    peer.world.retire_remote_player(*body_id);
                                }
                                _ => {}
                            }
                        }
                        for (owner, record) in &res.observer_player_health {
                            if *owner != peer.world.owner() {
                                peer.world.queue_health(record.clone());
                            }
                        }
                        for record in &res.health {
                            peer.world.queue_health(record.clone());
                        }
                        for event in &res.player_events {
                            if let crate::game_combat::PlayerBodyEvent::ScriptHalted {
                                owner,
                                id,
                                health,
                            } = event
                            {
                                peer.world.player_script_halted(*owner, *id, health.clone());
                            }
                        }
                        for &entity in &res.retired {
                            peer.world.retire_enemy(entity);
                        }
                        if peer.world.world_started() {
                            let expires = room_now.saturating_add(SILENCE_TIME);
                            for replacement in &res.replacements {
                                peer.queue_bot_replacement(replacement.clone(), expires);
                            }
                        }
                    }
                    Ok(leave)
                })
            });
            let Some(leave) = loaded else {
                return;
            };
            if leave {
                self.send_home(connection, now, "loading or encounter finished");
                if !self.alive {
                    return;
                }
            }
            if !send_frames {
                continue;
            }
            let frame_tick = if drain { tick } else { room_tick };
            let links = Arc::clone(&self.tables.links);
            let tx_socket = Arc::clone(&self.tables.tx_socket);
            let schemas = Arc::clone(&self.tables.schemas);
            self.run_stage(RoomStage::Send, Some(connection), |room| {
                room.with_peer(connection, |room, peer, _| {
                    if !peer.open {
                        return Ok(());
                    }
                    let reliable_only =
                        drain || (!send_world && !peer.world.has_server_camera_motion());
                    if !reliable_only {
                        let simulation = room.world.as_ref().map(|world| world.scene.simulation());
                        peer.flush_combat(&schemas, room_now, simulation)?;
                    }
                    let movements = if reliable_only {
                        Vec::new()
                    } else {
                        match &room.world {
                            Some(world) => peer.world.movement(&world.scene, frame_tick)?,
                            None => Vec::new(),
                        }
                    };
                    let simulation = if reliable_only {
                        None
                    } else {
                        room.world
                            .as_mut()
                            .map(|world| world.scene.simulation_mut())
                    };
                    match peer.world.send_frame(
                        frame_tick,
                        movements,
                        reliable_only,
                        simulation,
                        &mut peer.egress,
                        |payload| {
                            let packet = Packet {
                                conn: connection,
                                kind: KIND_FRAME,
                                flags: ACK,
                                payload,
                                ..Packet::default()
                            };
                            let outgoing = {
                                let mut guard = links.lock().map_err(|_| {
                                    RoomError::Invariant("link table lock poisoned")
                                })?;
                                let Some(mut sender) = guard.sender(connection) else {
                                    return Err(RoomError::Invariant(
                                        "scheduled peer has no active link",
                                    ));
                                };
                                sender.transmit(packet).map_err(RoomError::Link)?
                            };
                            send_std(&tx_socket, outgoing).map_err(RoomError::Transport)
                        },
                    ) {
                        Ok(_) => Ok(()),
                        Err(SendError::Select(error)) => Err(RoomError::Frame(error)),
                        Err(SendError::Transport(RoomError::Transport(error)))
                            if is_transient_udp_error(&error) =>
                        {
                            Ok(())
                        }
                        Err(SendError::Transport(error)) => Err(error),
                    }
                })
            });
            if !self.alive {
                return;
            }
        }
        self.clock
            .renew_if_idle(!self.room.members.is_empty(), false);
    }

    fn handle_command(&mut self, command: RoomCommand) {
        match command {
            RoomCommand::Receive { received, now } => self.handle_receive(received, now),
            RoomCommand::Expire { connection, reason } => {
                eprintln!("game peer {connection:08X} expired: {reason:?}");
                self.retire_member(connection);
            }
            RoomCommand::RetireMember { connection, reply } => {
                self.retire_member(connection);
                let _ = reply.send(());
            }
            RoomCommand::SendHome {
                connection,
                now,
                reason,
                reply,
            } => {
                self.send_home(connection, now, reason);
                let _ = reply.send(());
            }
            RoomCommand::CheckLoaded { connection, reply } => {
                let _ = reply.send(self.room.member_loaded(connection));
            }
            RoomCommand::HasWorld { reply } => {
                let _ = reply.send(self.room.world.is_some());
            }
            RoomCommand::StartCustomMode { connection, reply } => {
                let mut started = false;
                self.run_stage(RoomStage::Loading, Some(connection), |room| {
                    let loaded = room.member_loaded(connection);
                    if let Some(world) = room.world.as_mut().filter(|_| loaded) {
                        started = world.scene.request_custom_mode_start();
                    }
                    Ok(())
                });
                let _ = reply.send(started);
            }
            RoomCommand::MoveCustomSeat {
                connection,
                lobby_team,
                slot,
                spectator_capacity,
                reply,
            } => {
                let mut moved = None;
                let schemas = Arc::clone(&self.tables.schemas);
                self.run_stage(RoomStage::Loading, Some(connection), |room| {
                    moved = room.move_custom_seat(
                        connection,
                        lobby_team,
                        slot,
                        spectator_capacity,
                        &schemas,
                    )?;
                    Ok(())
                });
                let _ = reply.send(moved);
            }
            RoomCommand::Skin {
                connection,
                hero,
                skin,
                now,
                reply,
            } => {
                let tick = self.clock.frame();
                self.run_stage(RoomStage::Skin, Some(connection), |room| {
                    let room_tick = room.sim_tick(tick);
                    if let (Some(world), Some(member)) =
                        (&mut room.world, room.members.get(&connection))
                    {
                        world.cards[member.slot].skins.insert(hero, skin);
                        if let Some(peer) = room
                            .members
                            .get_mut(&connection)
                            .and_then(|member| member.peer.as_mut())
                        {
                            peer.world.queue_skin(hero, room_tick, now);
                        }
                    }
                    Ok(())
                });
                let _ = reply.send(());
            }
            RoomCommand::SetWorkshopProgram { program } => {
                if let Some(world) = &mut self.room.world {
                    let workshop_heroes = world.scene.heroes_arc();
                    world
                        .scene
                        .simulation_mut()
                        .set_workshop_heroes(workshop_heroes);
                    world
                        .scene
                        .simulation_mut()
                        .attach_workshop_program(program.as_ref().clone());
                }
            }
            #[cfg(feature = "lua-mods")]
            RoomCommand::SetModHost { host } => {
                if let Some(world) = &mut self.room.world {
                    let heroes = world.scene.heroes_arc();
                    let rays = world.scene.combat_rays_arc();
                    world
                        .scene
                        .simulation_mut()
                        .set_mod_world_assets(heroes, rays);
                    world.scene.simulation_mut().attach_mod_host(
                        host,
                        self.room.map.map_guid,
                        self.room.map.mode_guid,
                    );
                }
            }
            #[cfg(feature = "lua-mods")]
            RoomCommand::ModChat {
                connection,
                sender_name,
                text,
                now,
                reply,
            } => {
                let tick = self.clock.frame();
                let room_tick = self.room.sim_tick(tick);
                let room_now = self.room.sim_now(now);
                let sender_owner = self
                    .room
                    .members
                    .get(&connection)
                    .and_then(|m| self.room.players.get(m.slot))
                    .map(|p| p.entity);
                let replies = if let Some(world) = &mut self.room.world {
                    world.scene.simulation_mut().mod_dispatch_chat_from(
                        sender_owner,
                        &sender_name,
                        &text,
                        room_tick,
                        room_now,
                    )
                } else {
                    Vec::new()
                };
                let _ = reply.send(replies);
            }
            #[cfg(feature = "lua-mods")]
            RoomCommand::DrainModChat { reply } => {
                let replies = self
                    .room
                    .world
                    .as_mut()
                    .map(|world| world.scene.simulation_mut().drain_mod_chat_replies())
                    .unwrap_or_default();
                let _ = reply.send(replies);
            }
            #[cfg(feature = "lua-debug")]
            RoomCommand::SwapPatrol {
                script,
                generation,
                reply,
            } => {
                let swapped = if let Some(world) = &mut self.room.world {
                    world.patrol = script;
                    world.patrol_generation = generation;
                    true
                } else {
                    false
                };
                let _ = reply.send(swapped);
            }
            #[cfg(any(test, feature = "inspector"))]
            RoomCommand::DebugSnapshot {
                control_enabled,
                reply,
            } => {
                let id = self.id;
                let room_clock_frame = self.clock.frame();
                let snapshot = self
                    .run_stage(RoomStage::Debug, None, |room| {
                        let Some(world) = &room.world else {
                            return Ok(None);
                        };
                        let bots = world.scene.bot_actors()?;
                        let truncated = bots.len() > MAX_DEBUG_ACTORS;
                        let mut actors: Vec<_> = bots.take(MAX_DEBUG_ACTORS).collect();
                        actors.sort_unstable_by_key(|actor| actor.entity);
                        let simulation = world.scene.simulation();
                        let physics = simulation.debug_physics()?;
                        let navigation = simulation.debug_navigation()?;
                        let (scripts, scripts_truncated) = simulation.debug_scripts()?;
                        let workshop = simulation.workshop_status();
                        #[cfg(feature = "lua-mods")]
                        let lua_mods = simulation.mod_stack_status();
                        #[cfg(not(feature = "lua-mods"))]
                        let lua_mods = Vec::new();
                        Ok(Some((
                            game_debug::Room {
                                id: format!("{:016X}{:016X}", id[0], id[1]),
                                map: format!("{:016X}", room.map.map_guid),
                                name: room.map.name.clone(),
                                actors,
                                encounter: simulation.encounter_debug(),
                                ai_generation: Some(world.patrol_generation),
                                control: control_enabled.then(|| room.debug_control.status()),
                                physics,
                                navigation,
                                scripts,
                                scripts_truncated,
                                workshop,
                                lua_mods,
                            },
                            truncated,
                            room_clock_frame,
                        )))
                    })
                    .flatten();
                let _ = reply.send(snapshot);
            }
            #[cfg(any(test, feature = "inspector"))]
            RoomCommand::DebugControl { command, reply } => {
                let result = if self.clock.draining() {
                    Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "game clock is draining",
                    ))
                } else if self.room.world.is_none() {
                    Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "active room not found",
                    ))
                } else {
                    self.room.debug_control.apply(command)
                };
                let _ = reply.send(result);
            }
            #[cfg(test)]
            RoomCommand::Inject {
                stage,
                fault,
                reply,
            } => {
                self.room.injection = Some((stage, fault));
                let _ = reply.send(true);
            }
            #[cfg(test)]
            RoomCommand::QueryThreadId { reply } => {
                let _ = reply.send(thread::current().id());
            }
            RoomCommand::Shutdown => {
                self.retire_all_links();
                self.alive = false;
            }
        }
    }
}
