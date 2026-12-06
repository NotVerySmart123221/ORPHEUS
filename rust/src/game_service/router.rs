//! Lightweight UDP router running on the `orpheus-game` thread.
//!
//! Handles only non-blocking UDP datagram decryption, routing, immediate bare ACKs,
//! control replies, handoff admission, and lifecycle coordination with each room's
//! full-lifecycle resident OS thread (`orpheus-room-<id>`).

use std::{
    collections::{HashMap, VecDeque},
    io,
    net::{SocketAddr, UdpSocket as StdUdpSocket},
    sync::{Arc, Mutex, RwLock, mpsc},
    time::{Duration, Instant},
};

use indexmap::IndexMap;
#[cfg(feature = "lua-debug")]
use sha2::{Digest, Sha256};

#[cfg(any(test, feature = "inspector"))]
use std::collections::BTreeMap;

#[cfg(feature = "lua-debug")]
use super::AiReloadReport;
#[cfg(any(test, feature = "inspector"))]
use super::MAX_DEBUG_ROOMS;
use super::{
    AiPolicyStatus, MatchId, MatchPlayer, OpenRequest, Player, Request, Room, RoomMember,
    RoomStage, RoomWorld, WorkerError, WorldStart, guard_room, invalid, player_entity,
    room_thread::{
        ResidentRoomHandle, RoomCommand, SharedRouterTables, is_transient_udp_error, send_std,
    },
};
#[cfg(any(test, feature = "inspector"))]
use crate::game_clock::FIRST_TICK;
#[cfg(any(test, feature = "inspector"))]
use crate::game_debug;
use crate::{
    game_connection::{GameConnections, MAX_CONNECTION_ID},
    game_content::GameMap,
    game_messages::encode,
    game_timing::WorkerTiming,
    jam_codec::Schemas,
    match_handoff::Handoff,
    patrol_script::{self, PatrolScript},
    world::{MAX_PAYLOAD, frame},
};

pub(super) struct UdpRouter {
    tables: SharedRouterTables,
    exited_rx: mpsc::Receiver<MatchId>,
    residents: HashMap<MatchId, ResidentRoomHandle>,
    next_connection: u32,
    preloaded_patrol: Option<PatrolScript>,
    #[cfg(feature = "lua-debug")]
    active_patrol_source: Option<Arc<str>>,
    patrol_policy_digest: [u8; 32],
    patrol_reload_generation: u64,
    workshop_program: Option<Arc<orpheus_workshop::WorkshopProgram>>,
    #[cfg(feature = "lua-mods")]
    mod_host: Option<Arc<Mutex<crate::mod_script::ModHost>>>,
    #[cfg(any(test, feature = "inspector"))]
    debug_control_enabled: bool,
}

impl UdpRouter {
    pub(super) fn new(
        schemas: Arc<Schemas>,
        patrol: PatrolScript,
        tx_socket: Arc<StdUdpSocket>,
        start: Instant,
        collect_timing: bool,
        #[cfg(any(test, feature = "inspector"))] debug_control_enabled: bool,
    ) -> Self {
        let patrol_policy_digest = patrol.digest();
        let (exited_tx, exited_rx) = mpsc::channel();
        let tables = SharedRouterTables {
            links: Arc::new(Mutex::new(GameConnections::default())),
            routes: Arc::new(RwLock::new(HashMap::new())),
            recent_faults: Arc::new(Mutex::new(VecDeque::new())),
            tx_socket,
            schemas,
            career_recorder: Arc::new(Mutex::new(None)),
            timing: collect_timing.then(|| Arc::new(Mutex::new(WorkerTiming::new()))),
            start,
            exited_tx,
        };
        Self {
            tables,
            exited_rx,
            residents: HashMap::new(),
            next_connection: 1,
            preloaded_patrol: Some(patrol),
            #[cfg(feature = "lua-debug")]
            active_patrol_source: None,
            patrol_policy_digest,
            patrol_reload_generation: 0,
            workshop_program: None,
            #[cfg(feature = "lua-mods")]
            mod_host: None,
            #[cfg(any(test, feature = "inspector"))]
            debug_control_enabled,
        }
    }

    pub(super) fn reap_exited_rooms(&mut self) {
        while let Ok(id) = self.exited_rx.try_recv() {
            if let Some(mut handle) = self.residents.remove(&id) {
                handle.shutdown_and_join();
            }
        }
    }

    pub(super) fn shutdown(&mut self) {
        for (_, mut handle) in self.residents.drain() {
            handle.shutdown_and_join();
        }
    }

    pub(super) fn receive_datagram(
        &self,
        bytes: &[u8],
        address: SocketAddr,
        now: Duration,
    ) -> Result<(), WorkerError> {
        let Ok(received) = self
            .tables
            .links
            .lock()
            .map_err(|_| WorkerError::Routing("link table lock poisoned"))?
            .receive(bytes, address, now)
        else {
            return Ok(());
        };
        let connection = received.connection;
        let id = self
            .tables
            .routes
            .read()
            .map_err(|_| WorkerError::Routing("route table lock poisoned"))?
            .get(&connection)
            .copied();
        let Some(id) = id else {
            return Ok(());
        };
        let had_control = received.control.is_some();
        let mut forward = received;
        if matches!(forward.control, Some(Ok(_))) {
            if let Some(Ok(control)) = forward.control.take() {
                if let Err(error) = send_std(&self.tables.tx_socket, control) {
                    if !is_transient_udp_error(&error) {
                        return Err(WorkerError::Transport(error));
                    }
                }
            }
        }
        // Immediate bare ACK on the router thread for any client payload datagram.
        if forward.payload.is_some() && !had_control {
            let bare_ack = self
                .tables
                .links
                .lock()
                .map_err(|_| WorkerError::Routing("link table lock poisoned"))?
                .send_bare_ack(connection);
            if let Ok(bare_ack) = bare_ack {
                if let Err(error) = send_std(&self.tables.tx_socket, bare_ack) {
                    if !is_transient_udp_error(&error) {
                        return Err(WorkerError::Transport(error));
                    }
                }
            }
        }
        if let Some(resident) = self.residents.get(&id) {
            let _ = resident.tx.send(RoomCommand::Receive {
                received: forward,
                now,
            });
        }
        Ok(())
    }

    pub(super) fn sweep_expired(&mut self, now: Duration) -> Result<(), WorkerError> {
        self.reap_exited_rooms();
        let expired = self
            .tables
            .links
            .lock()
            .map_err(|_| WorkerError::Routing("link table lock poisoned"))?
            .expire(now, false);
        for item in expired {
            let id = self
                .tables
                .routes
                .read()
                .map_err(|_| WorkerError::Routing("route table lock poisoned"))?
                .get(&item.connection)
                .copied();
            if let Some(id) = id {
                if let Some(resident) = self.residents.get(&id) {
                    let _ = resident.tx.send(RoomCommand::Expire {
                        connection: item.connection,
                        reason: item.reason,
                    });
                }
            }
        }
        Ok(())
    }

    fn open_match(
        &mut self,
        id: MatchId,
        map: GameMap,
        players: Vec<MatchPlayer>,
        world: Option<WorldStart>,
        now: Duration,
    ) -> io::Result<Vec<Handoff>> {
        self.reap_exited_rooms();
        if self.residents.contains_key(&id) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "match already exists",
            ));
        }
        let count = players.len();
        if count == 0 || count > usize::from(u8::MAX) {
            return Err(invalid("invalid match roster size"));
        }
        if world
            .as_ref()
            .is_some_and(|start| start.cards.len() != count || start.slots.len() != count)
        {
            return Err(invalid("prepared match roster and world players disagree"));
        }
        let mut room = Room {
            map,
            players: players
                .into_iter()
                .enumerate()
                .map(|(slot, info)| Player {
                    info,
                    entity: player_entity(slot),
                    gone: false,
                    room_slot: world.as_ref().and_then(|start| start.slots[slot]),
                })
                .collect(),
            members: IndexMap::new(),
            world: None,
            #[cfg(any(test, feature = "inspector"))]
            debug_control: super::room::RoomDebugControl::new(FIRST_TICK, now),
            #[cfg(test)]
            injection: None,
        };
        let preloaded = world.as_ref().and_then(|_| self.preloaded_patrol.take());
        #[cfg(feature = "lua-debug")]
        let active_source = self.active_patrol_source.clone();
        #[cfg(any(test, feature = "inspector", feature = "lua-debug"))]
        let patrol_generation = self.patrol_reload_generation;
        let workshop_program = self.workshop_program.clone();
        #[cfg(feature = "lua-mods")]
        let mod_host = self.mod_host.clone();
        let schemas = Arc::clone(&self.tables.schemas);
        let prepared = guard_room(&mut room, RoomStage::Admission, |room| {
            if let Some(WorldStart {
                mut scene, cards, ..
            }) = world
            {
                let patrol = preloaded.map_or_else(
                    || {
                        #[cfg(feature = "lua-debug")]
                        if let Some(source) = &active_source {
                            return PatrolScript::from_source_checked(source)
                                .map_err(io::Error::from);
                        }
                        PatrolScript::load()
                    },
                    Ok,
                )?;
                scene
                    .simulation_mut()
                    .set_team_member_counts(room.team_member_counts());
                scene.simulation_mut().set_player_names(
                    room.players
                        .iter()
                        .map(|p| (p.entity, p.info.name.clone()))
                        .collect(),
                );
                scene
                    .simulation_mut()
                    .seat_bots(&room.map, room.players.len());
                let workshop_heroes = scene.heroes_arc();
                scene.simulation_mut().set_workshop_heroes(workshop_heroes);
                if let Some(program) = workshop_program {
                    scene
                        .simulation_mut()
                        .attach_workshop_program(program.as_ref().clone());
                }
                #[cfg(feature = "lua-mods")]
                {
                    let heroes = scene.heroes_arc();
                    let rays = scene.combat_rays_arc();
                    scene.simulation_mut().set_mod_world_assets(heroes, rays);
                    if let Some(host) = mod_host {
                        scene.simulation_mut().attach_mod_host(
                            host,
                            room.map.map_guid,
                            room.map.mode_guid,
                        );
                    }
                }
                room.world = Some(RoomWorld {
                    scene,
                    cards,
                    patrol,
                    #[cfg(any(test, feature = "inspector", feature = "lua-debug"))]
                    patrol_generation,
                });
            }
            for initial in std::iter::once(true).chain(room.world.is_some().then_some(false)) {
                let roster = room.message(0, initial)?;
                let bytes = encode(&schemas, roster.id, &roster.fields)?;
                let payload = frame(u32::MAX, u32::MAX, &[(0, bytes)], &[], &[])?;
                if payload.len() > MAX_PAYLOAD {
                    return Err(invalid("match roster exceeds the game datagram budget").into());
                }
            }
            Ok(())
        });
        if let Err(error) = prepared {
            return Err(io::Error::other(error));
        }

        let mut next = self.next_connection;
        let mut tickets = Vec::with_capacity(count);
        {
            let routes = self
                .tables
                .routes
                .read()
                .map_err(|_| io::Error::other("route table lock poisoned"))?;
            for _ in 0..count {
                let connection = next;
                next = next % MAX_CONNECTION_ID + 1;
                if routes.contains_key(&connection) {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "game seat ID is still in use",
                    ));
                }
                tickets.push(Handoff::new(connection, id)?);
            }
        }
        {
            let mut links = self
                .tables
                .links
                .lock()
                .map_err(|_| io::Error::other("link table lock poisoned"))?;
            for (index, ticket) in tickets.iter().enumerate() {
                if !links.reserve_handoff(ticket, u64::from(ticket.conn), now) {
                    for reserved in &tickets[..index] {
                        links.revoke(reserved.conn);
                    }
                    return Err(io::Error::other(WorkerError::Routing(
                        "seat and connection tables disagree during admission",
                    )));
                }
            }
        }
        {
            let mut routes = self
                .tables
                .routes
                .write()
                .map_err(|_| io::Error::other("route table lock poisoned"))?;
            for (slot, ticket) in tickets.iter().enumerate() {
                room.members
                    .insert(ticket.conn, RoomMember { slot, peer: None });
                routes.insert(ticket.conn, id);
            }
        }
        self.next_connection = next;
        let resident = ResidentRoomHandle::spawn(id, room, self.tables.clone())?;
        self.residents.insert(id, resident);
        Ok(tickets)
    }

    pub(super) fn handle_request(
        &mut self,
        request: Request,
        now: Duration,
    ) -> Result<(), WorkerError> {
        self.reap_exited_rooms();
        match request {
            Request::Open(request) => {
                let OpenRequest {
                    id,
                    map,
                    players,
                    world,
                    reply,
                } = *request;
                let result = self.open_match(id, map, players, world, now);
                let fatal = result.as_ref().err().is_some_and(|error| {
                    error
                        .get_ref()
                        .is_some_and(|source| source.is::<WorkerError>())
                });
                if let Err(mpsc::SendError(Ok(_))) = reply.send(result) {
                    if let Some(mut resident) = self.residents.remove(&id) {
                        resident.shutdown_and_join();
                    }
                }
                if fatal {
                    return Err(WorkerError::Routing(
                        "admission found inconsistent link ownership",
                    ));
                }
            }
            Request::Pending { connection, reply } => {
                let pending = self
                    .tables
                    .links
                    .lock()
                    .map_err(|_| WorkerError::Routing("link table lock poisoned"))?
                    .handoff_pending(connection, now);
                let _ = reply.send(pending);
            }
            Request::Cancel { connection, reply } => {
                let cancelled = self
                    .tables
                    .links
                    .lock()
                    .map_err(|_| WorkerError::Routing("link table lock poisoned"))?
                    .cancel_handoff(connection);
                let _ = reply.send(cancelled);
            }
            Request::Seat {
                connection,
                id,
                release,
                loaded_only,
                reply,
            } => {
                let route_ok = self
                    .tables
                    .routes
                    .read()
                    .map_err(|_| WorkerError::Routing("route table lock poisoned"))?
                    .get(&connection)
                    == Some(&id);
                let mut result = false;
                if route_ok {
                    if let Some(resident) = self.residents.get(&id) {
                        let loaded = if loaded_only {
                            let (tx, rx) = mpsc::sync_channel(1);
                            resident
                                .tx
                                .send(RoomCommand::CheckLoaded {
                                    connection,
                                    reply: tx,
                                })
                                .is_ok()
                                && rx.recv().unwrap_or(false)
                        } else {
                            true
                        };
                        if loaded {
                            if release {
                                let cancelled = self
                                    .tables
                                    .links
                                    .lock()
                                    .map_err(|_| WorkerError::Routing("link table lock poisoned"))?
                                    .cancel_handoff(connection);
                                let (tx, rx) = mpsc::sync_channel(1);
                                if cancelled {
                                    let _ = resident.tx.send(RoomCommand::RetireMember {
                                        connection,
                                        reply: tx,
                                    });
                                } else {
                                    let _ = resident.tx.send(RoomCommand::SendHome {
                                        connection,
                                        now,
                                        reason: "lobby released seat",
                                        reply: tx,
                                    });
                                }
                                let _ = rx.recv();
                            }
                            result = true;
                        }
                    }
                }
                let _ = reply.send(result);
            }
            Request::StartCustomMode {
                connection,
                id,
                reply,
            } => {
                let mut started = false;
                let route_ok = self
                    .tables
                    .routes
                    .read()
                    .map_err(|_| WorkerError::Routing("route table lock poisoned"))?
                    .get(&connection)
                    == Some(&id);
                if route_ok {
                    if let Some(resident) = self.residents.get(&id) {
                        let (tx, rx) = mpsc::sync_channel(1);
                        if resident
                            .tx
                            .send(RoomCommand::StartCustomMode {
                                connection,
                                reply: tx,
                            })
                            .is_ok()
                        {
                            started = rx.recv().unwrap_or(false);
                        }
                    }
                }
                let _ = reply.send(started);
            }
            Request::MoveCustomSeat {
                connection,
                id,
                lobby_team,
                slot,
                spectator_capacity,
                reply,
            } => {
                let mut moved = None;
                let route_ok = self
                    .tables
                    .routes
                    .read()
                    .map_err(|_| WorkerError::Routing("route table lock poisoned"))?
                    .get(&connection)
                    == Some(&id);
                if route_ok {
                    if let Some(resident) = self.residents.get(&id) {
                        let (tx, rx) = mpsc::sync_channel(1);
                        if resident
                            .tx
                            .send(RoomCommand::MoveCustomSeat {
                                connection,
                                lobby_team,
                                slot,
                                spectator_capacity,
                                reply: tx,
                            })
                            .is_ok()
                        {
                            moved = rx.recv().unwrap_or(None);
                        }
                    }
                }
                let _ = reply.send(moved);
            }
            Request::Skin {
                connection,
                id,
                hero,
                skin,
                reply,
            } => {
                let route_ok = self
                    .tables
                    .routes
                    .read()
                    .map_err(|_| WorkerError::Routing("route table lock poisoned"))?
                    .get(&connection)
                    == Some(&id);
                if route_ok {
                    if let Some(resident) = self.residents.get(&id) {
                        let (tx, rx) = mpsc::sync_channel(1);
                        if resident
                            .tx
                            .send(RoomCommand::Skin {
                                connection,
                                hero,
                                skin,
                                now,
                                reply: tx,
                            })
                            .is_ok()
                        {
                            let _ = rx.recv();
                        }
                    }
                }
                let _ = reply.send(());
            }
            #[cfg(feature = "lua-debug")]
            Request::ReloadAiScript { source, reply } => {
                let result = self.reload_patrol(&source);
                let _ = reply.send(result);
            }
            Request::AiPolicyStatus { reply } => {
                let _ = reply.send(self.ai_policy_status());
            }
            Request::SetCareerRecorder { recorder, reply } => {
                if let Ok(mut guard) = self.tables.career_recorder.lock() {
                    *guard = Some(recorder);
                }
                let _ = reply.send(());
            }
            Request::SetWorkshopProgram { program, reply } => {
                self.workshop_program = Some(Arc::clone(&program));
                for resident in self.residents.values() {
                    let _ = resident.tx.send(RoomCommand::SetWorkshopProgram {
                        program: Arc::clone(&program),
                    });
                }
                let _ = reply.send(());
            }
            #[cfg(feature = "lua-mods")]
            Request::SetModHost { host, reply } => {
                self.mod_host = Some(Arc::clone(&host));
                for resident in self.residents.values() {
                    let _ = resident.tx.send(RoomCommand::SetModHost {
                        host: Arc::clone(&host),
                    });
                }
                let _ = reply.send(());
            }
            #[cfg(feature = "lua-mods")]
            Request::ModChat {
                id,
                connection,
                sender_name,
                text,
                reply,
            } => {
                let replies = if let Some(resident) = self.residents.get(&id) {
                    let (tx, rx) = mpsc::sync_channel(1);
                    if resident
                        .tx
                        .send(RoomCommand::ModChat {
                            connection,
                            sender_name,
                            text,
                            now,
                            reply: tx,
                        })
                        .is_ok()
                    {
                        rx.recv().unwrap_or_default()
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                let _ = reply.send(replies);
            }
            #[cfg(feature = "lua-mods")]
            Request::DrainModChat { id, reply } => {
                let replies = if let Some(resident) = self.residents.get(&id) {
                    let (tx, rx) = mpsc::sync_channel(1);
                    if resident
                        .tx
                        .send(RoomCommand::DrainModChat { reply: tx })
                        .is_ok()
                    {
                        rx.recv().unwrap_or_default()
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                let _ = reply.send(replies);
            }
            #[cfg(any(test, feature = "inspector"))]
            Request::Debug { reply } => {
                let snapshot = self.debug_snapshot();
                let _ = reply.try_send(Ok(snapshot));
            }
            #[cfg(any(test, feature = "inspector"))]
            Request::DebugControl { id, command, reply } => {
                let result = if !self.debug_control_enabled {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "room debug control is disabled",
                    ))
                } else if let Some(resident) = self.residents.get(&id) {
                    let (tx, rx) = mpsc::sync_channel(1);
                    if resident
                        .tx
                        .send(RoomCommand::DebugControl { command, reply: tx })
                        .is_ok()
                    {
                        rx.recv().unwrap_or_else(|_| {
                            Err(io::Error::new(
                                io::ErrorKind::NotFound,
                                "active room not found",
                            ))
                        })
                    } else {
                        Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "active room not found",
                        ))
                    }
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "active room not found",
                    ))
                };
                let _ = reply.try_send(result);
            }
            #[cfg(test)]
            Request::Inject {
                id,
                stage,
                fault,
                reply,
            } => {
                let found = if let Some(resident) = self.residents.get(&id) {
                    let (tx, rx) = mpsc::sync_channel(1);
                    resident
                        .tx
                        .send(RoomCommand::Inject {
                            stage,
                            fault,
                            reply: tx,
                        })
                        .is_ok()
                        && rx.recv().unwrap_or(false)
                } else {
                    false
                };
                let _ = reply.send(found);
            }
            #[cfg(test)]
            Request::Faults { reply } => {
                let faults = self
                    .tables
                    .recent_faults
                    .lock()
                    .map(|guard| guard.iter().cloned().collect())
                    .unwrap_or_default();
                let _ = reply.send(faults);
            }
            #[cfg(test)]
            Request::RoomThreadId { id, reply } => {
                let thread_id = self.residents.get(&id).and_then(|resident| {
                    let (tx, rx) = mpsc::sync_channel(1);
                    resident
                        .tx
                        .send(RoomCommand::QueryThreadId { reply: tx })
                        .ok()?;
                    rx.recv().ok()
                });
                let _ = reply.send(thread_id);
            }
        }
        Ok(())
    }

    fn patrol_policy_abi(&self) -> u32 {
        #[cfg(feature = "lua-debug")]
        if self.active_patrol_source.is_some() {
            return crate::ai_script::AI_ABI_VERSION;
        }
        patrol_script::STATESCRIPT_ABI
    }

    fn active_world_ids(&self) -> Vec<MatchId> {
        let mut ids = Vec::new();
        for (&id, resident) in &self.residents {
            let (tx, rx) = mpsc::sync_channel(1);
            if resident
                .tx
                .send(RoomCommand::HasWorld { reply: tx })
                .is_ok()
                && rx.recv().unwrap_or(false)
            {
                ids.push(id);
            }
        }
        ids.sort_unstable();
        ids
    }

    fn ai_policy_status(&self) -> AiPolicyStatus {
        AiPolicyStatus {
            generation: self.patrol_reload_generation,
            abi_version: self.patrol_policy_abi(),
            digest: patrol_script::format_digest(&self.patrol_policy_digest),
            active_rooms: self.active_world_ids().len(),
        }
    }

    #[cfg(feature = "lua-debug")]
    fn reload_patrol(&mut self, source: &str) -> io::Result<AiReloadReport> {
        crate::ai_script::validate_ai_source_bounds(source).map_err(io::Error::from)?;
        let digest: [u8; 32] = Sha256::digest(source.as_bytes()).into();
        let active_ids = self.active_world_ids();
        if digest == self.patrol_policy_digest {
            return Ok(AiReloadReport {
                generation: self.patrol_reload_generation,
                abi_version: crate::ai_script::AI_ABI_VERSION,
                digest: patrol_script::format_digest(&digest),
                active_rooms: active_ids.len(),
                changed: false,
            });
        }
        let smoke = PatrolScript::from_source_checked(source).map_err(io::Error::from)?;
        smoke.smoke_check().map_err(io::Error::from)?;
        drop(smoke);

        let next_preloaded = PatrolScript::from_source_checked(source).map_err(io::Error::from)?;
        let mut staged = Vec::with_capacity(active_ids.len());
        for &id in &active_ids {
            let script = PatrolScript::from_source_checked(source).map_err(io::Error::from)?;
            staged.push((id, script));
        }

        let active_source: Arc<str> = Arc::from(source);
        let next_generation = self.patrol_reload_generation + 1;
        self.active_patrol_source = Some(active_source);
        self.preloaded_patrol = Some(next_preloaded);
        self.patrol_policy_digest = digest;
        self.patrol_reload_generation = next_generation;
        let mut swapped = 0usize;
        for (id, script) in staged {
            if let Some(resident) = self.residents.get(&id) {
                let (tx, rx) = mpsc::sync_channel(1);
                if resident
                    .tx
                    .send(RoomCommand::SwapPatrol {
                        script,
                        generation: next_generation,
                        reply: tx,
                    })
                    .is_ok()
                    && rx.recv().unwrap_or(false)
                {
                    swapped += 1;
                }
            }
        }
        Ok(AiReloadReport {
            generation: next_generation,
            abi_version: crate::ai_script::AI_ABI_VERSION,
            digest: patrol_script::format_digest(&digest),
            active_rooms: swapped,
            changed: true,
        })
    }

    #[cfg(any(test, feature = "inspector"))]
    fn debug_snapshot(&mut self) -> game_debug::Snapshot {
        let control_enabled = self.debug_control_enabled;
        let ids: Vec<_> = self.residents.keys().copied().collect();
        let mut rooms = BTreeMap::new();
        let mut truncated = false;
        let mut max_tick = FIRST_TICK;
        for id in ids {
            if rooms.len() == MAX_DEBUG_ROOMS {
                truncated = true;
                break;
            }
            if let Some(resident) = self.residents.get(&id) {
                let (tx, rx) = mpsc::sync_channel(1);
                if resident
                    .tx
                    .send(RoomCommand::DebugSnapshot {
                        control_enabled,
                        reply: tx,
                    })
                    .is_ok()
                {
                    if let Ok(Some((room, clipped, room_tick))) = rx.recv() {
                        rooms.insert(id, room);
                        truncated |= clipped;
                        max_tick = max_tick.max(room_tick);
                    }
                }
            }
        }
        self.reap_exited_rooms();
        let faults = self
            .tables
            .recent_faults
            .lock()
            .map(|guard| {
                guard
                    .iter()
                    .map(|fault| game_debug::RoomFault {
                        room: format!("{:016X}{:016X}", fault.id[0], fault.id[1]),
                        stage: fault.stage.name(),
                        connection: fault.connection,
                        tick: fault.tick,
                        reason: fault.reason,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let timing = self
            .tables
            .timing
            .as_ref()
            .and_then(|lock| lock.lock().ok().map(|guard| guard.clone()));
        game_debug::Snapshot {
            tick: max_tick,
            rooms: rooms.into_values().collect(),
            truncated,
            control_enabled,
            timing,
            ai_policy: Some(game_debug::AiPolicy {
                generation: self.patrol_reload_generation,
                abi_version: self.patrol_policy_abi(),
                digest: patrol_script::format_digest(&self.patrol_policy_digest),
            }),
            faults,
        }
    }
}
