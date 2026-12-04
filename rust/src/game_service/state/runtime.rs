use super::*;

impl State {
    pub(in super::super::super) fn retire(&mut self, connection: u32) -> Result<(), WorkerError> {
        let Some(id) = self.resolve(connection)? else {
            return Ok(());
        };
        if self
            .rooms
            .iter()
            .any(|(&other, room)| other != id && room.members.contains_key(&connection))
        {
            return Err(WorkerError::Routing(
                "retired connection belongs to conflicting rooms",
            ));
        }
        let clock_frame = self.clock.frame();
        let result = self.room_work(id, RoomStage::Retire, Some(connection), |room| {
            let room_tick = room.sim_tick(clock_frame);
            let now_secs = f64::from(room_tick) * crate::game_clock::TICK_PERIOD.as_secs_f64();
            room.retire_member(connection, now_secs)
        })?;
        if let Some(recorder) = &self.career_recorder {
            if let Some(room) = self.rooms.get_mut(&id) {
                if let Some(world) = &mut room.world {
                    let records = world.scene.simulation_mut().take_completed_career_records();
                    for (owner, record) in records {
                        if let Some(player) = room.players.iter().find(|p| p.entity == owner) {
                            recorder(&player.info.name, &record);
                        }
                    }
                }
            }
        }
        if result.is_some() {
            self.links.revoke(connection);
            self.routes.remove(&connection);
            self.remove_order(connection);
            if self
                .rooms
                .get(&id)
                .is_some_and(|room| room.members.is_empty())
            {
                self.rooms.remove(&id);
                self.room_threads.remove(&id);
            }
        }
        Ok(())
    }

    pub(in super::super::super) fn receive(
        &mut self,
        socket: &UdpSocket,
        bytes: &[u8],
        address: SocketAddr,
        now: Duration,
    ) -> Result<(), WorkerError> {
        let Ok(received) = self.links.receive(bytes, address, now) else {
            return Ok(());
        };
        let connection = received.connection;
        let Some(id) = self.resolve(connection)? else {
            return Ok(());
        };
        let schemas = Arc::clone(&self.schemas);
        let tick = self.clock.frame();
        let draining = self.clock.draining();
        let result = self.room_work(id, RoomStage::Receive, Some(connection), |room| {
            let room_tick = room.sim_tick(tick);
            room.receive(connection, &received, &schemas, room_tick, now, draining)
        })?;
        if result.is_none() {
            return Ok(());
        }
        let had_control = received.control.is_some();
        if let Some(control) = received.control {
            match control {
                Ok(control) => {
                    if let Err(error) = send(socket, control) {
                        if !matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::Interrupted
                                | io::ErrorKind::ConnectionReset
                                | io::ErrorKind::ConnectionRefused
                        ) {
                            return Err(WorkerError::Transport(error));
                        }
                    }
                }
                Err(error) => {
                    self.finish::<()>(
                        id,
                        RoomStage::Receive,
                        Some(connection),
                        Err(RoomError::Link(error)),
                    )?;
                    return Ok(());
                }
            }
        }
        if received.closed {
            eprintln!("game peer {connection:08X} closed by client");
            return self.retire(connection);
        }
        if received.payload.is_some() && !had_control {
            if let Ok(bare_ack) = self.links.send_bare_ack(connection) {
                if let Err(error) = send(socket, bare_ack) {
                    if !matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::ConnectionRefused
                    ) {
                        return Err(WorkerError::Transport(error));
                    }
                }
            }
        }
        if received.admitted {
            self.order.insert(connection, ());
        }
        if draining && received.admitted {
            self.send_home(connection, now, "server draining on admit")?;
        }
        Ok(())
    }

    pub(in super::super::super) fn advance_input(
        &mut self,
        now: Duration,
    ) -> Result<bool, WorkerError> {
        let ordered: Vec<_> = self.order.keys().copied().collect();
        if ordered.is_empty() || self.clock.draining() {
            return Ok(false);
        }
        let start = self
            .next_input_peer
            .and_then(|next| ordered.iter().position(|&id| id == next))
            .unwrap_or(0);
        let tick = self.clock.frame();
        let mut remaining = INPUT_PER_TURN;
        let mut peer_limit_hits = 0;
        for offset in 0..ordered.len() {
            let connection = ordered[(start + offset) % ordered.len()];
            if !self.order.contains_key(&connection) {
                continue;
            }
            let Some(id) = self.resolve(connection)? else {
                continue;
            };
            let has_work = self
                .rooms
                .get(&id)
                .filter(|room| !room.is_paused())
                .and_then(|room| room.members.get(&connection))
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
            let result = self.room_work(id, RoomStage::Input, Some(connection), |room| {
                let room_tick = room.sim_tick(tick);
                let room_now = room.sim_now(now);
                room.input(connection, room_tick, room_now, budget)
            })?;
            let Some((used, leave)) = result else {
                // A failed turn still consumes its reservation; repeated faults
                // cannot evade the worker's global work bound.
                remaining -= budget;
                if remaining == 0 {
                    break;
                }
                continue;
            };
            remaining -= used;
            if self.timing.is_some() && used == INPUT_PER_PEER {
                peer_limit_hits += 1;
            }
            if leave {
                self.send_home(connection, now, "input queue requested leave")?;
            }
            if remaining == 0 {
                break;
            }
        }
        let backlog = self
            .rooms
            .values()
            .filter(|room| !room.is_paused())
            .flat_map(|room| room.members.values())
            .filter_map(|member| member.peer.as_ref())
            .any(|peer| peer.world.has_input_work());
        if let Some(timing) = &mut self.timing {
            timing.record_input(
                INPUT_PER_TURN - remaining,
                peer_limit_hits,
                remaining == 0,
                backlog,
            );
        }
        Ok(backlog)
    }

    pub(super) fn send_home(
        &mut self,
        connection: u32,
        now: Duration,
        reason: &'static str,
    ) -> Result<(), WorkerError> {
        let Some(id) = self.resolve(connection)? else {
            return Ok(());
        };
        if self.links.begin_leaving(connection, now) {
            eprintln!("game peer {connection:08X} sent home: {reason}");
            let schemas = Arc::clone(&self.schemas);
            self.room_work(id, RoomStage::Loading, Some(connection), |room| {
                room.with_peer(connection, |_, peer, _| {
                    peer.reliable(&schemas, leave_message())?;
                    Ok(())
                })
            })?;
        }
        Ok(())
    }

    pub(in super::super::super) fn world_started(&self) -> bool {
        self.rooms
            .values()
            .flat_map(|room| room.members.values())
            .filter_map(|member| member.peer.as_ref())
            .any(|peer| peer.world.world_started())
    }

    pub(in super::super::super) fn tick(
        &mut self,
        socket: &UdpSocket,
        now: Duration,
        missed: u64,
    ) -> Result<(), WorkerError> {
        let (tick, send_frames, drain, force) =
            match self.clock.step(missed, !self.routes.is_empty()) {
                Step::Simulate { frame, send_world } => (frame, send_world, false, false),
                Step::Drain {
                    frame,
                    entered,
                    force,
                    send_reliable,
                } => {
                    if entered {
                        let ids: Vec<_> = self.rooms.keys().copied().collect();
                        for id in ids {
                            self.room_work(id, RoomStage::Drain, None, |room| {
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
                            })?;
                        }
                        let connections: Vec<_> = self.order.keys().copied().collect();
                        for connection in connections {
                            self.send_home(connection, now, "game clock drain")?;
                        }
                    }
                    (frame, send_reliable, true, force)
                }
            };
        let expired: Vec<_> = self
            .links
            .expire(now, force)
            .into_iter()
            .map(|expired| {
                (
                    expired.connection,
                    self.routes.get(&expired.connection).copied(),
                    expired.reason,
                )
            })
            .collect();
        for (connection, owner, reason) in expired {
            if owner.is_some_and(|id| !self.rooms.contains_key(&id))
                && !self.routes.contains_key(&connection)
            {
                continue; // An earlier fault in this sweep retired the whole room.
            }
            if !force {
                eprintln!("game peer {connection:08X} expired: {reason:?}");
            }
            self.retire(connection)?;
        }
        #[cfg(any(test, feature = "inspector"))]
        let room_plans: TickPlans = if !drain {
            self.rooms
                .iter_mut()
                .map(|(&id, room)| (id, room.debug_control.plan_tick(tick, now, send_frames)))
                .collect()
        } else {
            HashMap::new()
        };
        #[cfg(not(any(test, feature = "inspector")))]
        #[allow(clippy::let_unit_value)]
        let room_plans: TickPlans = ();
        let mut spawned = HashMap::new();
        let mut created = HashMap::new();
        let mut scripted_health = HashMap::new();
        let mut retired_enemies = HashMap::new();
        let mut player_events = HashMap::new();
        let mut observer_player_health = HashMap::new();
        if !drain {
            #[cfg(any(test, feature = "inspector"))]
            if room_plans.values().any(|plan| plan.stepped) {
                let connections: Vec<_> = self.order.keys().copied().collect();
                for connection in connections {
                    if !self.order.contains_key(&connection) {
                        continue;
                    }
                    let Some(id) = self.resolve(connection)? else {
                        continue;
                    };
                    let Some(&plan) = room_plans.get(&id).filter(|plan| plan.stepped) else {
                        continue;
                    };
                    let has_work = self
                        .rooms
                        .get(&id)
                        .and_then(|room| room.members.get(&connection))
                        .and_then(|member| member.peer.as_ref())
                        .is_some_and(|peer| peer.world.has_input_work());
                    if !has_work {
                        continue;
                    }
                    let result =
                        self.room_work(id, RoomStage::Input, Some(connection), |room| {
                            room.input(connection, plan.tick, plan.now, INPUT_PER_PEER)
                        })?;
                    if matches!(result, Some((_, true))) {
                        self.send_home(connection, now, "debug step input leave")?;
                    }
                }
            }
            // Preserve the existing global phase order: movement, projectiles,
            // respawn/history, then loading and delivery.
            // Dispatch independent rooms in parallel across their dedicated per-room OS threads.
            let ids: Vec<_> = self.rooms.keys().copied().collect();
            let mut bot_pending = Vec::with_capacity(ids.len());
            for id in ids {
                let (simulate, room_tick, room_now, _) =
                    room_tick_plan(&room_plans, id, tick, now, drain, send_frames);
                if !simulate {
                    continue;
                }
                if let Some(room) = self.rooms.remove(&id) {
                    let rx =
                        self.room_threads
                            .ensure(id)
                            .dispatch(room, RoomStage::Bots, move |room| {
                                room.advance_custom_mode(room_now)?;
                                if let Some(world) = &mut room.world {
                                    world.scene.step_bots(room_tick, &world.patrol)?;
                                }
                                room.advance_mines(room_tick, room_now)?;
                                Ok(())
                            });
                    bot_pending.push((id, rx));
                }
            }
            for (id, rx) in bot_pending {
                if let Ok((room, result)) = rx.recv() {
                    self.rooms.insert(id, room);
                    self.finish(id, RoomStage::Bots, None, result)?;
                }
            }
            let connections: Vec<_> = self.order.keys().copied().collect();
            let schemas = Arc::clone(&self.schemas);
            for connection in connections {
                if !self.order.contains_key(&connection) {
                    continue;
                }
                let Some(id) = self.resolve(connection)? else {
                    continue;
                };
                let (simulate, room_tick, room_now, _) =
                    room_tick_plan(&room_plans, id, tick, now, drain, send_frames);
                if !simulate {
                    continue;
                }
                self.room_work(id, RoomStage::Projectiles, Some(connection), |room| {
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
                        let context = ShotContext {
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
                })?;
            }
            let ids: Vec<_> = self.rooms.keys().copied().collect();
            let mut finish_pending = Vec::with_capacity(ids.len());
            for id in ids {
                let (simulate, room_tick, room_now, _) =
                    room_tick_plan(&room_plans, id, tick, now, drain, send_frames);
                if !simulate {
                    continue;
                }
                if let Some(room) = self.rooms.remove(&id) {
                    let rx = self.room_threads.ensure(id).dispatch(
                        room,
                        RoomStage::FinishTick,
                        move |room| room.finish_simulation(room_tick, room_now),
                    );
                    finish_pending.push((id, rx));
                }
            }
            for (id, rx) in finish_pending {
                let Ok((room, raw_result)) = rx.recv() else {
                    continue;
                };
                self.rooms.insert(id, room);
                let result = self.finish(id, RoomStage::FinishTick, None, raw_result)?;
                if let Some(recorder) = &self.career_recorder {
                    if let Some(room) = self.rooms.get_mut(&id) {
                        if let Some(world) = &mut room.world {
                            let records =
                                world.scene.simulation_mut().take_completed_career_records();
                            for (owner, record) in records {
                                if let Some(player) =
                                    room.players.iter().find(|p| p.entity == owner)
                                {
                                    recorder(&player.info.name, &record);
                                }
                            }
                        }
                    }
                }
                if let Some(result) = result {
                    spawned.insert(id, result.replacements);
                    created.insert(id, result.created);
                    scripted_health.insert(id, result.health);
                    retired_enemies.insert(id, result.retired);
                    player_events.insert(id, result.player_events);
                    observer_player_health.insert(id, result.observer_player_health);
                }
            }
        }
        let connections: Vec<_> = self.order.keys().copied().collect();
        for connection in connections {
            if !self.order.contains_key(&connection) {
                continue;
            }
            let Some(id) = self.resolve(connection)? else {
                continue;
            };
            let (simulate, room_tick, room_now, send_world) =
                room_tick_plan(&room_plans, id, tick, now, drain, send_frames);
            let schemas = Arc::clone(&self.schemas);
            let loaded = self.room_work(id, RoomStage::Loading, Some(connection), |room| {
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
                            // Missing structural prerequisites are room faults. Other
                            // preparation errors keep the existing peer leave policy.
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
                    if let Some(records) = created.get(&id) {
                        for record in records {
                            peer.world.create_bot(record.clone());
                        }
                    }
                    if let Some(events) = player_events.get(&id) {
                        for event in events {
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
                    }
                    if let Some(records) = observer_player_health.get(&id) {
                        for (owner, record) in records {
                            if *owner != peer.world.owner() {
                                peer.world.queue_health(record.clone());
                            }
                        }
                    }
                    // Settled room health takes precedence over earlier owner snapshots.
                    if let Some(records) = scripted_health.get(&id) {
                        for record in records {
                            peer.world.queue_health(record.clone());
                        }
                    }
                    // A halt only carries health still pending at the room's
                    // event drain, after earlier combat health records.
                    if let Some(events) = player_events.get(&id) {
                        for event in events {
                            if let crate::game_combat::PlayerBodyEvent::ScriptHalted {
                                owner,
                                id,
                                health,
                            } = event
                            {
                                peer.world.player_script_halted(*owner, *id, health.clone());
                            }
                        }
                    }
                    if let Some(records) = retired_enemies.get(&id) {
                        for &entity in records {
                            peer.world.retire_enemy(entity);
                        }
                    }
                    if let Some(replacements) =
                        spawned.get(&id).filter(|_| peer.world.world_started())
                    {
                        let expires = room_now.saturating_add(SILENCE_TIME);
                        for replacement in replacements {
                            peer.queue_bot_replacement(replacement.clone(), expires);
                        }
                    }
                    Ok(leave)
                })
            })?;
            let Some(leave) = loaded else { continue };
            if leave {
                self.send_home(connection, now, "loading or encounter finished")?;
            }
            if !send_frames || !self.rooms.contains_key(&id) {
                continue;
            }
            // Sender borrows only this connection, never the routing map. It is
            // discarded and revoked along with the room on a caught panic.
            let Some(sender) = self.links.sender(connection) else {
                return Err(WorkerError::Routing("scheduled peer has no active link"));
            };
            let Some(room) = self.rooms.get_mut(&id) else {
                continue;
            };
            let mut sender = sender;
            let frame_tick = if drain { tick } else { room_tick };
            let sent = guard_room(room, RoomStage::Send, |room| {
                room.with_peer(connection, |room, peer, _| {
                    if !peer.open {
                        return Ok(());
                    }
                    // Stream every 16 ms (62.5 Hz) while this peer's body is
                    // inside a server-driven motion camera window (`STU_4773DA56`
                    // / `server_only STU_316CFEF2` + bounded tail), eliminating
                    // 20.8 Hz (`48 ms`) stepping during server-driven dashes.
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
                            let outgoing = sender.transmit(packet).map_err(RoomError::Link)?;
                            send(socket, outgoing).map_err(RoomError::Transport)
                        },
                    ) {
                        Ok(_) => Ok(()),
                        Err(SendError::Select(error)) => Err(RoomError::Frame(error)),
                        Err(SendError::Transport(RoomError::Transport(error)))
                            if matches!(
                                error.kind(),
                                io::ErrorKind::WouldBlock
                                    | io::ErrorKind::Interrupted
                                    | io::ErrorKind::ConnectionReset
                                    | io::ErrorKind::ConnectionRefused
                            ) =>
                        {
                            Ok(())
                        }
                        Err(SendError::Transport(error)) => Err(error),
                    }
                })
            });
            self.finish(id, RoomStage::Send, Some(connection), sent)?;
        }
        self.clock.renew_if_idle(!self.routes.is_empty(), false);
        Ok(())
    }
}
