//! Script effects share the identity and transform of the native projectile.

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

/// Confirmed aliases are peer-local. Remember native actor identities until
/// leaving the room so delayed captured effects cannot expose a retired actor.
/// The actor allocator bounds this ledger to its existing finite ID pool.
#[derive(Clone, Default)]
pub(super) struct ProjectileReferences {
    known: Arc<HashSet<u32>>,
    active: BTreeMap<u32, u32>,
}

impl ProjectileReferences {
    pub(super) fn remember(&mut self, actor: u32) -> bool {
        if self.known.contains(&actor) {
            return false;
        }
        Arc::make_mut(&mut self.known).insert(actor)
    }

    pub(super) fn refresh(&mut self, active: BTreeMap<u32, u32>) -> bool {
        let changed = active != self.active;
        for actor in active.keys() {
            self.remember(*actor);
        }
        self.active = active;
        changed
    }

    pub(super) fn resolve(&self, actor: u32) -> Option<u32> {
        self.active
            .get(&actor)
            .copied()
            .or_else(|| self.known.contains(&actor).then_some(0))
    }
}

use super::*;

impl WorldDelivery {
    pub(super) fn projectile_reference_aliases(
        &mut self,
        simulation: &RoomSimulation,
    ) -> ProjectileReferences {
        let active: BTreeMap<_, _> = simulation
            .scripted_projectile_positions()
            .map(|(actor, owner, token, _)| {
                let alias = self
                    .projectile_script_aliases_for(actor, owner, token)
                    .into_iter()
                    .filter(|alias| self.projectile_scene_ready(*alias))
                    .min()
                    .unwrap_or(0);
                (actor, alias)
            })
            .collect();
        if self.projectile_references.refresh(active) {
            // Alias receipt can change a reference without changing the VM's
            // revision, so a previously clean observer projection is now stale.
            for stream in self.scene_views.values_mut() {
                stream.invalidate_observer_clean();
            }
        }
        self.projectile_references.clone()
    }

    pub fn retain_scripted_projectiles(&mut self, simulation: &RoomSimulation, tick: u32) {
        let Some(script) = self.body_script.as_mut() else {
            return;
        };
        let Some(projectiles) = script.projectiles.as_mut() else {
            return;
        };
        for (_, owner, token, _) in simulation.scripted_projectile_positions() {
            if owner == script.id.entity {
                projectiles.retain_scripted_flight(token, tick);
            }
        }
    }

    pub(super) fn present_projectile_positions(
        &mut self,
        simulation: &RoomSimulation,
        tick: u32,
    ) -> io::Result<()> {
        // Predict the original airborne flight. After contact, authored motion
        // supplies both pose and velocity; a blank-baseline position alone would
        // stop that motion in the native consumer.
        for (actor, owner, token, position, velocity) in
            simulation.settled_scripted_projectile_positions()
        {
            for entity in self.projectile_script_aliases_for(actor, owner, token) {
                if self.projectile_scene_ready(entity) {
                    self.projectile_position_frames.insert(entity, tick);
                    let ch2 = crate::projectile_wire::flight_motion(
                        tick,
                        position.map(|v| v as f32),
                        velocity.map(|v| v as f32),
                    )
                    .map_err(io::Error::other)?;
                    self.push(Record {
                        update: EntityUpdate {
                            entity,
                            ch2: Some(ch2),
                            ..Default::default()
                        },
                        delivery: Delivery::ProjectilePosition { frame: tick },
                    });
                }
            }
        }
        self.remove_stale();
        Ok(())
    }

    pub fn projectile_scene_ready(&self, entity: u32) -> bool {
        self.body_script
            .as_ref()
            .and_then(|script| script.projectiles.as_ref())
            .is_some_and(|projectiles| projectiles.confirmed_entity(entity))
            || self.observed_projectiles.script_entity_ready(entity)
    }

    pub fn projectile_script_aliases(&self, actor: u32) -> Vec<u32> {
        self.observed_projectiles.script_entities(actor).collect()
    }

    pub(super) fn projectile_script_aliases_for(
        &self,
        actor: u32,
        owner: u32,
        token: ProjectileToken,
    ) -> Vec<u32> {
        let mut aliases: Vec<u32> = self.observed_projectiles.script_entities(actor).collect();
        if let Some(projectiles) = self
            .body_script
            .as_ref()
            .filter(|script| script.id.entity == owner)
            .and_then(|script| script.projectiles.as_ref())
        {
            aliases.extend(projectiles.confirmed_entities(token));
        }
        aliases
    }

    pub(super) fn present_projectile_script(
        &mut self,
        projection: &crate::script_snapshot_wire::SceneProjection<'_>,
        root: u16,
        alias: u32,
        references: &ProjectileReferences,
    ) -> io::Result<()> {
        if !self.projectile_scene_ready(alias) {
            return Ok(());
        }
        let stream = self
            .scene_views
            .entry(alias)
            .or_insert_with(|| BodyStream::new(alias));
        stream.create_arrived();
        if stream.pending().next().is_some() {
            return Ok(());
        }
        let mut snapshot = projection
            .encoder
            .scene_instances(
                projection.snapshot,
                std::slice::from_ref(&root),
                stream.base().map(|(_, base)| base),
            )
            .map_err(io::Error::other)?;
        snapshot.rebind_entity(alias);
        snapshot.map_entity_references(|id| references.resolve(id));
        let chunk = if stream.base().is_some() {
            projection
                .encoder
                .queue_delta(stream, &snapshot, DeltaKind::Observer { resend: true }, 16)
                .map_err(io::Error::other)?
        } else {
            Some(
                projection
                    .encoder
                    .queue_full(stream, &snapshot)
                    .map_err(io::Error::other)?,
            )
        };
        if let Some(chunk) = chunk {
            super::delivery::ensure_script_chunk_fits(
                &chunk.update,
                "projectile script exceeds datagram budget",
            )?;
            self.push(Record {
                update: chunk.update,
                delivery: Delivery::SceneScript { last: chunk.last },
            });
        }
        Ok(())
    }

    pub fn resolve_projectile_reference(&self, actor: u32) -> Option<u32> {
        self.projectile_references.resolve(actor)
    }

    pub fn refresh_projectile_references(&mut self, active: BTreeMap<u32, u32>) -> bool {
        self.projectile_references.refresh(active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_projectile_references_wait_for_receipt_and_remember_retired_captures() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../fixtures/behavior/projectile-reference-projection-v1.json"
        ))
        .unwrap();
        let input = &fixture["input"];
        let actor = input["actor"].as_u64().unwrap() as u32;
        let creator = input["creator"].as_u64().unwrap() as u32;
        let aliases = input["aliases"].as_array().unwrap();
        let mut instantaneous = ProjectileReferences::default();
        assert!(instantaneous.remember(actor));
        assert_eq!(
            instantaneous.resolve(actor),
            Some(0),
            "a launch and retirement in the same frame must not expose its captured internal reference"
        );
        assert!(!instantaneous.remember(actor));
        let mut peers = [
            ProjectileReferences::default(),
            ProjectileReferences::default(),
        ];
        for (peer, alias) in peers.iter_mut().zip(aliases) {
            assert!(peer.refresh(BTreeMap::from([(actor, 0)])));
            assert_eq!(peer.resolve(actor), Some(0));
            assert_eq!(peer.resolve(creator), None);
            let pending_capture = peer.clone();
            let alias = alias.as_u64().unwrap() as u32;
            assert!(peer.refresh(BTreeMap::from([(actor, alias)])));
            assert_eq!(peer.resolve(actor), Some(alias));
            assert_eq!(pending_capture.resolve(actor), Some(0));
            assert!(!peer.refresh(BTreeMap::from([(actor, alias)])));
            assert!(peer.refresh(BTreeMap::new()));
            assert_eq!(
                peer.resolve(actor),
                Some(0),
                "late captured actor must never become an internal reference"
            );
            assert_eq!(peer.resolve(creator), None);
        }
    }

    #[test]
    fn scripted_projectile_actor_alias_delivery_settlement_and_retirement() {
        use std::time::Duration;

        use serde_json::json;

        use crate::{
            bits::{BitReader, BitWriter},
            collision_cache::CollisionCache,
            collision_scene::CollisionScene,
            contact_world::ContactWorld,
            game_combat::{AdmittedFlight, ObservedShot, PlayerBodyState, ShotContext},
            game_egress::PacketDelivery,
            game_projectiles::{ImpactSpawn, OwnerProjectiles, ProjectileLeases},
            mover::Mover,
            mover_settings::{MoverCatalog, MoverSettings},
            projectile_flight::{ProjectileBallistics, ProjectileFlight},
            scene_assets::BotQueries,
            script_expr::{Scope, Variable},
            script_graph::GraphStore,
            script_init::ShotEvent,
            script_snapshot_wire::ProjectedSnapshot,
            script_wire::{Value, Variables},
            world::Operation,
        };

        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../fixtures/behavior/scripted-projectile-impact-once-v1.json"
        ))
        .unwrap();
        let impact_spawn_definition = u64::from_str_radix(
            fixture["input"]["impact_spawn_definition"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
            16,
        )
        .unwrap();
        let expected_spawns = fixture["expected"]["impact_spawns"].as_u64().unwrap() as usize;
        let def_guid: u64 = 0x0400_0000_0000_072c;
        let term_guid = crate::game_combat::projectile_controllers::PROJECTILE_TERMINATED;
        let graph = json!({
            "index": 30,
            "items": 1,
            "nodes": [{
                "pos": 0,
                "uid": 0,
                "rid": 0,
                "remote": -1,
                "state": null,
                "class": "STUStatescriptEntryGameMessage",
                "fields": {
                    "m_2BBEEAB8": false,
                    "m_ADEB6E05": false,
                    "m_gameMessage": {
                        "m_gameMessage": format!("0x{term_guid:016X}")
                    }
                },
                "server_only": false,
                "client_only": false
            }],
            "states": [],
            "entries": [0],
            "remote": [],
            "sync_vars": [],
            "unknown_nodes": [],
            "fields": {},
            "containers": {},
            "header": {
                "m_nodesBitCount": 4,
                "m_statesBitCount": 4,
                "m_remoteSyncNodesBitCount": 4,
                "m_syncVarsBitCount": 4
            }
        });
        let bundle = json!({
            "version": 1,
            "bodies": {},
            "graphs": [graph],
            "missing": [],
            "persistent_projectiles": {
                (format!("0x{def_guid:016X}")): {
                    "components": ["STUStatescriptComponent"],
                    "graphs": [{ "graph": 30, "m_75408640": 0 }]
                }
            }
        });
        let graphs = Arc::new(GraphStore::from_json(bundle.to_string().as_bytes()).unwrap());

        let shooter = BodyId {
            entity: 0xa000_0301,
            generation: 1,
        };
        let launch_tick = 100u32;
        let mut sim = RoomSimulation::new(Vec::new()).unwrap();
        sim.set_script_graphs(graphs, 1);
        sim.set_script_codecs(Arc::new(
            crate::script_codecs::CodecTable::from_json(r#"{"classes":{}}"#).unwrap(),
        ));
        let mover = Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(Vec::new()).unwrap()),
            [0.0, 0.0, 0.0],
            0,
            0x08,
        )
        .unwrap();
        sim.spawn_player_body(PlayerBodyState::new(
            shooter,
            shooter.entity + 100,
            0,
            0,
            1,
            mover,
            None,
            launch_tick,
            None,
        ))
        .unwrap();

        let shot = ShotEvent {
            entity: shooter.entity,
            instance: 2,
            graph: 0x0580,
            raw_state: 5,
            frame: launch_tick,
            time_ms: u64::from(launch_tick) * crate::script_runtime::FRAME_MS,
            activation: 1,
            activation_ms: u64::from(launch_tick) * crate::script_runtime::FRAME_MS,
            ordinal: 0,
        };
        let var = Variable {
            scope: Scope::Instance,
            id: 9,
        };
        let mut source_snap = ProjectedSnapshot::scene(shooter.entity, Variables::default());
        source_snap.instances.insert(
            shot.instance,
            Arc::new(crate::script_snapshot_wire::ProjectedInstance {
                graph: shot.graph,
                start_ms: 0,
                parent: None,
                variables: Default::default(),
                states: BTreeMap::from([(
                    shot.raw_state,
                    crate::script_snapshot_wire::ProjectedState {
                        active: true,
                        payload: BTreeMap::from([("volleys".to_string(), Value::Integer(1))]),
                        link: None,
                        volley: Some(crate::script_snapshot_wire::VolleyActivation {
                            identity: (shot.activation, shot.activation_ms),
                            ammo: None,
                        }),
                    },
                )]),
                events: Vec::new(),
                revision: 1,
                variables_revision: 1,
                time_dependent: false,
            }),
        );
        let volley = source_snap
            .freeze_volley(shot, vec![(var, Value::Bool(true))])
            .unwrap();
        Arc::make_mut(source_snap.instances.get_mut(&shot.instance).unwrap())
            .variables
            .values
            .insert(var.id, Value::Bool(true));

        let leases = ProjectileLeases::new(0, launch_tick, [def_guid, def_guid]).unwrap();
        let token = OwnerProjectiles::new(shooter.entity, leases)
            .admit(shot, def_guid, 10)
            .unwrap();
        let mut flight = ProjectileFlight::new(
            ProjectileBallistics {
                speed: 20.0,
                lifetime: 0.032,
                max_distance: None,
                terrain_rebound: None,
                terrain_radius: 0.0,
                radius: 0.0,
                definition: Some(def_guid),
                direct: None,
                blast: None,
            },
            [0.0, 1.5, 0.0],
            [0.0, 0.0, 1.0],
            Some(launch_tick),
        )
        .unwrap();
        flight.source_volley = Some(shot);

        let admitted = AdmittedFlight {
            expiry_volley: None,
            token,
            launch_frame: launch_tick,
            flight,
            stun: None,
            hit_effect: None,
            impact_spawn: Some(ImpactSpawn {
                definition: impact_spawn_definition,
                on_spawn_graph: None,
            }),
            mine: None,
            presentation: Some(Arc::new(ObservedShot {
                volley,
                definition: def_guid,
                origin: [0.0, 1.5, 0.0],
                direction: [0.0, 0.0, 1.0],
                launched: launch_tick,
                lifetime_ticks: 10,
                skip_owner: false,
                script_actor: None,
            })),
        };

        let ground = CollisionScene::movement_probe(
            &CollisionCache {
                header: serde_json::from_str(
                    r#"{"meshes":[],"hulls":0,"models":0,"placements":0,"identifiers":[]}"#,
                )
                .unwrap(),
                meshes: Vec::new(),
                hulls: Vec::new(),
                models: Vec::new(),
                placements: Vec::new(),
            },
            &std::collections::BTreeSet::new(),
        )
        .unwrap();
        let movers = MoverCatalog::default();
        let queries = BotQueries::new(false, &movers, &ground, None);
        let ctx = |tick: u32| ShotContext {
            team: 0,
            tick,
            quanta: 1,
            now: Duration::from_millis(u64::from(tick) * crate::script_runtime::FRAME_MS),
        };

        // 1. Production launch binds scripted projectile actor and publishes Launched with script_actor.
        sim.advance_projectiles(
            &queries,
            1,
            shooter,
            vec![admitted],
            ctx(launch_tick),
            |_| true,
        )
        .unwrap();
        let active_positions: Vec<_> = sim.scripted_projectile_positions().collect();
        assert_eq!(
            active_positions.len(),
            1,
            "start_projectile_controller must register scripted projectile actor"
        );
        let (actor, pos_owner, pos_token, _) = active_positions[0];
        assert_eq!(pos_owner, shooter.entity);
        assert_eq!(pos_token, token);

        // Late-joining peers must never receive a Create for the internal scripted projectile actor.
        assert!(
            !sim.initial_creates()
                .unwrap()
                .iter()
                .any(|update| update.entity == actor),
            "late-join initial_creates must exclude internal scripted projectile actor {actor:08X}"
        );

        let reports = sim.take_projectile_reports();
        assert_eq!(reports.len(), 1);
        match &reports[0] {
            crate::game_combat::ObservedProjectileEvent::Launched { presentation, .. } => {
                assert_eq!(
                    presentation.script_actor,
                    Some(actor),
                    "Launched presentation must carry the bound scripted actor ID"
                );
            }
            _ => panic!("expected Launched event"),
        }

        // 2. Observer receives Launched -> pre-ACK reference resolves to 0 (never leaks internal actor).
        let mut observer = WorldDelivery::new(200);
        observer.started = Some(launch_tick);
        observer
            .bots
            .insert(shooter.entity, super::BotLifetime::Live);
        let mut source_stream = BodyStream::new(shooter.entity);
        source_stream.create_arrived();
        let chunk = source_stream
            .full(&BitWriter::new(), source_snap.clone())
            .unwrap();
        assert!(source_stream.arrived(chunk.last).advanced);
        observer.scene_views.insert(shooter.entity, source_stream);

        observer.observe_projectiles(&reports);
        let pre_ack_refs = observer.projectile_reference_aliases(&sim);
        assert_eq!(
            pre_ack_refs.resolve(actor),
            Some(0),
            "unconfirmed projectile actor must resolve to 0"
        );

        let outgoing = |world: &mut WorldDelivery| -> Vec<Arc<Record>> {
            let (indices, records): (Vec<_>, Vec<_>) = world
                .ready()
                .iter()
                .map(|ready| (ready.index, ready.tracked()))
                .unzip();
            world.sent(&indices);
            records
        };
        let ack = |world: &mut WorldDelivery, records: Vec<Arc<Record>>, arrived: bool| {
            world.acknowledge(
                DeliveryReport {
                    requeued_reliable: 0,
                    owner_correction: None,
                    packets: vec![PacketDelivery {
                        sequence: 0,
                        arrived,
                        records,
                    }],
                },
                Duration::ZERO,
            );
        };

        // 3. Create -> ACK -> Launch -> ACK transitions observer to Phase::Visible with peer-local alias.
        observer.advance_observed_projectiles(launch_tick).unwrap();
        let creates = outgoing(&mut observer);
        assert_eq!(creates.len(), 1);
        assert!(matches!(
            creates[0].update.operation,
            Some(Operation::Create(_))
        ));
        let alias = creates[0].update.entity;
        assert_ne!(
            alias, actor,
            "observer alias must be peer-local, not internal actor"
        );
        ack(&mut observer, creates, true);

        observer
            .advance_observed_projectiles(launch_tick + 1)
            .unwrap();
        let ready = observer.ready();
        assert_eq!(ready.len(), 1);
        let launch_record = ready[0].tracked();
        let sent = observer
            .send_frame(
                launch_tick + 1,
                Vec::new(),
                false,
                None,
                &mut super::GameEgress::default(),
                |_| Ok::<_, ()>(1),
            )
            .unwrap();
        assert_eq!(sent.records, [super::RecordSource::Queued(0)]);
        ack(&mut observer, vec![launch_record], true);

        assert!(observer.projectile_scene_ready(alias));
        assert_eq!(observer.projectile_script_aliases(actor), vec![alias]);

        // 4. Post-ACK alias resolution rewrites internal actor -> peer-local alias in snapshots
        //    (including nested IdentifierMap values).
        let post_ack_refs = observer.projectile_reference_aliases(&sim);
        assert_eq!(post_ack_refs.resolve(actor), Some(alias));
        let mut id_map = crate::script_destination::IdentifierMap::default();
        id_map.set(7, Value::Entity(actor)).unwrap();
        id_map.set(8, Value::Entity(shooter.entity)).unwrap();
        let mut vars = Variables::default();
        vars.insert(1, Value::Entity(actor));
        vars.insert(2, Value::Entity(shooter.entity));
        vars.insert(3, Value::IdentifierMap(id_map));
        let mut projected = ProjectedSnapshot::scene(shooter.entity, vars);
        projected.map_entity_references(|id| post_ack_refs.resolve(id));
        assert_eq!(
            projected.variables.values.get(&1),
            Some(&Value::Entity(alias))
        );
        assert_eq!(
            projected.variables.values.get(&2),
            Some(&Value::Entity(shooter.entity))
        );
        match projected.variables.values.get(&3) {
            Some(Value::IdentifierMap(map)) => {
                assert_eq!(map.get(7), Some(&Value::Entity(alias)));
                assert_eq!(map.get(8), Some(&Value::Entity(shooter.entity)));
            }
            other => panic!("expected IdentifierMap, got {other:?}"),
        }

        // 4b. Scripted projectile delivers its own StateScript stream onto the confirmed alias,
        //     rebound from internal actor -> alias, surviving packet loss and ACK cleanly.
        let actor_projections: Vec<_> = sim.projectile_actor_projections().collect();
        assert_eq!(
            actor_projections.len(),
            1,
            "active scripted projectile actor must produce a scene projection"
        );
        let (actor_projection, root) = actor_projections.into_iter().next().unwrap();
        let root = root.expect("scripted projectile actor must resolve a root instance");
        assert_eq!(actor_projection.snapshot.entity, actor);
        assert!(sim.projectile_script_binding(actor).is_some());
        observer
            .present_projectile_script(&actor_projection, root, alias, &post_ack_refs)
            .unwrap();
        let script_records = outgoing(&mut observer);
        assert_eq!(script_records.len(), 1);
        assert_eq!(script_records[0].update.entity, alias);
        assert!(
            script_records[0].update.chunk.is_some(),
            "projectile script record must carry StateScript chunk bytes"
        );
        assert!(matches!(
            script_records[0].delivery,
            Delivery::SceneScript { .. }
        ));
        ack(&mut observer, script_records, false);
        let script_retry = outgoing(&mut observer);
        assert_eq!(script_retry.len(), 1);
        assert_eq!(script_retry[0].update.entity, alias);
        ack(&mut observer, script_retry, true);

        // 5. Flight expires -> finish_projectile_controller settles controller WITHOUT emitting
        //    premature Completed while the script actor is still alive; present_projectile_positions
        //    emits ch2 flight_motion to alias, retries on packet loss, and clears cleanly on ACK.
        let settle_tick = launch_tick + 3;
        for tick in (launch_tick + 1)..=settle_tick {
            sim.advance_projectiles(&queries, 1, shooter, Vec::new(), ctx(tick), |_| true)
                .unwrap();
        }
        let count_impact_spawns = |sim: &RoomSimulation| {
            sim.initial_creates()
                .unwrap()
                .iter()
                .filter(|update| matches!(
                    &update.operation,
                    Some(Operation::Create(create)) if create.definition == impact_spawn_definition
                ))
                .count()
        };
        assert_eq!(
            count_impact_spawns(&sim),
            expected_spawns,
            "expiry must create the distinct impact entity while the controller is retained"
        );
        assert!(
            sim.take_projectile_reports().is_empty(),
            "flight must not emit Completed while its scripted projectile actor is still alive"
        );
        let settled: Vec<_> = sim.settled_scripted_projectile_positions().collect();
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].0, actor);

        observer.advance_observed_projectiles(settle_tick).unwrap();
        assert!(
            outgoing(&mut observer).is_empty(),
            "observer must keep alias alive while scripted projectile actor is running"
        );
        assert!(observer.projectile_scene_ready(alias));

        observer
            .present_projectile_positions(&sim, settle_tick)
            .unwrap();
        let pos_records = outgoing(&mut observer);
        assert_eq!(pos_records.len(), 1);
        assert_eq!(pos_records[0].update.entity, alias);
        assert!(matches!(
            pos_records[0].delivery,
            Delivery::ProjectilePosition { frame } if frame == settle_tick
        ));
        let ch2 = pos_records[0]
            .update
            .ch2
            .as_ref()
            .expect("settled scripted projectile position must carry ch2 flight_motion");
        let mut reader = BitReader::new(ch2.as_bytes());
        assert!(!reader.bit().unwrap());
        assert!(reader.bit().unwrap());
        assert_eq!(reader.var_b().unwrap(), u32::MAX);
        assert_eq!(reader.var_b().unwrap(), settle_tick + 1);

        // Packet loss retries the same settled position update.
        ack(&mut observer, pos_records, false);
        let retry = outgoing(&mut observer);
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].update.entity, alias);
        ack(&mut observer, retry, true);

        // 6. Once the script controller finishes/retires, the next tick emits real Completed ->
        //    observer sends Destroy for alias -> Destroy ACK clears alias and remembers actor -> 0.
        //    Deferred retirement after controller retention carries impact=false, point=None (matching
        //    donor 8a418ea4 so clients do not replay a duplicate impact release_at on clean Destroy).
        sim.retire_projectile_controller(actor);
        let retire_tick = settle_tick + 1;
        let (retire_outcomes, _) = sim
            .advance_projectiles(&queries, 1, shooter, Vec::new(), ctx(retire_tick), |_| true)
            .unwrap();
        assert!(
            retire_outcomes.iter().any(|outcome| matches!(
                outcome,
                crate::game_combat::FlightOutcome::Ended {
                    impact: false,
                    point: None,
                    ..
                }
            )),
            "deferred retirement after controller retention must report Ended {{ impact: false, point: None }}"
        );
        assert_eq!(count_impact_spawns(&sim), expected_spawns);
        let retire_reports = sim.take_projectile_reports();
        assert!(
            retire_reports.iter().any(|event| matches!(
                event,
                crate::game_combat::ObservedProjectileEvent::Completed {
                    impact: false,
                    point: None,
                    ..
                }
            )),
            "retiring the scripted projectile actor must emit Completed {{ impact: false, point: None }}"
        );
        observer.observe_projectiles(&retire_reports);
        observer
            .advance_observed_projectiles(retire_tick + 4)
            .unwrap();
        let destroys = outgoing(&mut observer);
        assert_eq!(destroys.len(), 1);
        assert_eq!(destroys[0].update.entity, alias);
        assert!(matches!(
            destroys[0].update.operation,
            Some(Operation::Destroy)
        ));
        assert!(
            destroys[0].update.ch2.is_none(),
            "deferred controller Destroy must not emit a duplicate release_at ch2 impact"
        );
        ack(&mut observer, destroys, true);
        observer
            .advance_observed_projectiles(retire_tick + 5)
            .unwrap();
        assert!(!observer.projectile_scene_ready(alias));

        let retired_refs = observer.projectile_reference_aliases(&sim);
        assert_eq!(
            retired_refs.resolve(actor),
            Some(0),
            "retired scripted projectile actor must resolve to 0, never leak raw actor ID"
        );
    }

    #[test]
    fn multi_ordinal_volley_maps_each_script_actor_to_its_own_alias_independently() {
        use std::time::Duration;

        use serde_json::json;

        use crate::{
            bits::BitWriter,
            collision_cache::CollisionCache,
            collision_scene::CollisionScene,
            contact_world::ContactWorld,
            game_combat::{AdmittedFlight, ObservedShot, PlayerBodyState, ShotContext},
            game_egress::PacketDelivery,
            mover::Mover,
            mover_settings::{MoverCatalog, MoverSettings},
            projectile_flight::{ProjectileBallistics, ProjectileFlight},
            scene_assets::BotQueries,
            script_expr::{Scope, Variable},
            script_graph::GraphStore,
            script_init::ShotEvent,
            script_snapshot_wire::ProjectedSnapshot,
            script_wire::{Value, Variables},
            world::Operation,
        };

        let def_guid: u64 = 0x0400_0000_0000_072c;
        let term_guid = crate::game_combat::projectile_controllers::PROJECTILE_TERMINATED;
        let graph = json!({
            "index": 30,
            "items": 1,
            "nodes": [{
                "pos": 0,
                "uid": 0,
                "rid": 0,
                "remote": -1,
                "state": null,
                "class": "STUStatescriptEntryGameMessage",
                "fields": {
                    "m_2BBEEAB8": false,
                    "m_ADEB6E05": false,
                    "m_gameMessage": {
                        "m_gameMessage": format!("0x{term_guid:016X}")
                    }
                },
                "server_only": false,
                "client_only": false
            }],
            "states": [],
            "entries": [0],
            "remote": [],
            "sync_vars": [],
            "unknown_nodes": [],
            "fields": {},
            "containers": {},
            "header": {
                "m_nodesBitCount": 4,
                "m_statesBitCount": 4,
                "m_remoteSyncNodesBitCount": 4,
                "m_syncVarsBitCount": 4
            }
        });
        let bundle = json!({
            "version": 1,
            "bodies": {},
            "graphs": [graph],
            "missing": [],
            "persistent_projectiles": {
                (format!("0x{def_guid:016X}")): {
                    "components": ["STUStatescriptComponent"],
                    "graphs": [{ "graph": 30, "m_75408640": 0 }]
                }
            }
        });
        let graphs = Arc::new(GraphStore::from_json(bundle.to_string().as_bytes()).unwrap());

        let shooter = BodyId {
            entity: 0xa000_0302,
            generation: 1,
        };
        let launch_tick = 100u32;
        let mut sim = RoomSimulation::new(Vec::new()).unwrap();
        sim.set_script_graphs(graphs, 1);
        let mover = Mover::new(
            MoverSettings::default(),
            Arc::new(ContactWorld::new(Vec::new()).unwrap()),
            [0.0, 0.0, 0.0],
            0,
            0x08,
        )
        .unwrap();
        sim.spawn_player_body(PlayerBodyState::new(
            shooter,
            shooter.entity + 100,
            0,
            0,
            1,
            mover,
            None,
            launch_tick,
            None,
        ))
        .unwrap();

        let shot = ShotEvent {
            entity: shooter.entity,
            instance: 2,
            graph: 0x0580,
            raw_state: 5,
            frame: launch_tick,
            time_ms: u64::from(launch_tick) * crate::script_runtime::FRAME_MS,
            activation: 1,
            activation_ms: u64::from(launch_tick) * crate::script_runtime::FRAME_MS,
            ordinal: 0,
        };
        let var = Variable {
            scope: Scope::Instance,
            id: 9,
        };
        let mut source_snap = ProjectedSnapshot::scene(shooter.entity, Variables::default());
        source_snap.instances.insert(
            shot.instance,
            Arc::new(crate::script_snapshot_wire::ProjectedInstance {
                graph: shot.graph,
                start_ms: 0,
                parent: None,
                variables: Default::default(),
                states: BTreeMap::from([(
                    shot.raw_state,
                    crate::script_snapshot_wire::ProjectedState {
                        active: true,
                        payload: BTreeMap::from([("volleys".to_string(), Value::Integer(1))]),
                        link: None,
                        volley: Some(crate::script_snapshot_wire::VolleyActivation {
                            identity: (shot.activation, shot.activation_ms),
                            ammo: None,
                        }),
                    },
                )]),
                events: Vec::new(),
                revision: 1,
                variables_revision: 1,
                time_dependent: false,
            }),
        );
        let volley = source_snap
            .freeze_volley(shot, vec![(var, Value::Bool(true))])
            .unwrap();
        Arc::make_mut(source_snap.instances.get_mut(&shot.instance).unwrap())
            .variables
            .values
            .insert(var.id, Value::Bool(true));

        let make_flight = |ordinal: u32, dir: [f64; 3]| {
            let token = ProjectileToken::continuation(u64::from(ordinal) + 1);
            let mut flight = ProjectileFlight::new(
                ProjectileBallistics {
                    speed: 20.0,
                    lifetime: 0.5,
                    max_distance: None,
                    terrain_rebound: None,
                    terrain_radius: 0.0,
                    radius: 0.0,
                    definition: Some(def_guid),
                    direct: None,
                    blast: None,
                },
                [0.0, 1.5, 0.0],
                dir,
                Some(launch_tick),
            )
            .unwrap();
            flight.source_volley = Some(shot);
            AdmittedFlight {
                expiry_volley: None,
                token,
                launch_frame: launch_tick,
                flight,
                stun: None,
                hit_effect: None,
                impact_spawn: None,
                mine: None,
                presentation: Some(Arc::new(ObservedShot {
                    volley: volley.clone(),
                    definition: def_guid,
                    origin: [0.0, 1.5, 0.0],
                    direction: dir,
                    launched: launch_tick,
                    lifetime_ticks: 30,
                    skip_owner: false,
                    script_actor: None,
                })),
            }
        };
        let launches = vec![
            make_flight(0, [0.0, 0.0, 1.0]),
            make_flight(1, [1.0, 0.0, 0.0]),
        ];

        let ground = CollisionScene::movement_probe(
            &CollisionCache {
                header: serde_json::from_str(
                    r#"{"meshes":[],"hulls":0,"models":0,"placements":0,"identifiers":[]}"#,
                )
                .unwrap(),
                meshes: Vec::new(),
                hulls: Vec::new(),
                models: Vec::new(),
                placements: Vec::new(),
            },
            &std::collections::BTreeSet::new(),
        )
        .unwrap();
        let movers = MoverCatalog::default();
        let queries = BotQueries::new(false, &movers, &ground, None);
        let ctx = |tick: u32| ShotContext {
            team: 0,
            tick,
            quanta: 1,
            now: Duration::from_millis(u64::from(tick) * crate::script_runtime::FRAME_MS),
        };

        sim.advance_projectiles(&queries, 1, shooter, launches, ctx(launch_tick), |_| true)
            .unwrap();
        let reports = sim.take_projectile_reports();
        assert_eq!(
            reports.len(),
            1,
            "same-volley ordinals share one wire batch"
        );
        let (actor_0, actor_1) = match &reports[0] {
            crate::game_combat::ObservedProjectileEvent::Launched {
                count,
                script_actors,
                ..
            } => {
                assert_eq!(*count, 2);
                assert_eq!(script_actors.len(), 2);
                let a0 = script_actors[0].expect("ordinal 0 must bind actor_0");
                let a1 = script_actors[1].expect("ordinal 1 must bind actor_1");
                assert_ne!(a0, a1);
                (a0, a1)
            }
            _ => panic!("expected Launched event"),
        };

        let mut observer = WorldDelivery::new(201);
        observer.started = Some(launch_tick);
        observer
            .bots
            .insert(shooter.entity, super::BotLifetime::Live);
        let mut source_stream = BodyStream::new(shooter.entity);
        source_stream.create_arrived();
        let chunk = source_stream.full(&BitWriter::new(), source_snap).unwrap();
        assert!(source_stream.arrived(chunk.last).advanced);
        observer.scene_views.insert(shooter.entity, source_stream);

        let outgoing = |world: &mut WorldDelivery| -> Vec<Arc<Record>> {
            let (indices, records): (Vec<_>, Vec<_>) = world
                .ready()
                .iter()
                .map(|ready| (ready.index, ready.tracked()))
                .unzip();
            world.sent(&indices);
            records
        };
        let ack = |world: &mut WorldDelivery, records: Vec<Arc<Record>>, arrived: bool| {
            world.acknowledge(
                DeliveryReport {
                    requeued_reliable: 0,
                    owner_correction: None,
                    packets: vec![PacketDelivery {
                        sequence: 0,
                        arrived,
                        records,
                    }],
                },
                Duration::ZERO,
            );
        };

        observer.observe_projectiles(&reports);
        observer.advance_observed_projectiles(launch_tick).unwrap();
        let creates = outgoing(&mut observer);
        assert_eq!(creates.len(), 2);
        let alias_0 = creates[0].update.entity;
        let alias_1 = creates[1].update.entity;
        assert_ne!(alias_0, alias_1);
        ack(&mut observer, creates, true);

        observer
            .advance_observed_projectiles(launch_tick + 1)
            .unwrap();
        let ready = observer.ready();
        assert_eq!(ready.len(), 1);
        let launch_record = ready[0].tracked();
        observer
            .send_frame(
                launch_tick + 1,
                Vec::new(),
                false,
                None,
                &mut super::GameEgress::default(),
                |_| Ok::<_, ()>(1),
            )
            .unwrap();
        ack(&mut observer, vec![launch_record], true);

        // Each ordinal maps strictly to its own peer-local alias without cross-contamination.
        assert_eq!(observer.projectile_script_aliases(actor_0), vec![alias_0]);
        assert_eq!(observer.projectile_script_aliases(actor_1), vec![alias_1]);
        let refs = observer.projectile_reference_aliases(&sim);
        assert_eq!(refs.resolve(actor_0), Some(alias_0));
        assert_eq!(refs.resolve(actor_1), Some(alias_1));

        // Retiring ordinal 0 removes ONLY alias_0 while keeping alias_1 alive and ready.
        sim.retire_projectile_controller(actor_0);
        let retire_tick = launch_tick + 2;
        sim.advance_projectiles(&queries, 1, shooter, Vec::new(), ctx(retire_tick), |_| true)
            .unwrap();
        let retire_reports = sim.take_projectile_reports();
        assert_eq!(retire_reports.len(), 1);
        observer.observe_projectiles(&retire_reports);
        observer
            .advance_observed_projectiles(retire_tick + 4)
            .unwrap();
        let destroys = outgoing(&mut observer);
        assert_eq!(destroys.len(), 1);
        assert_eq!(destroys[0].update.entity, alias_0);
        assert!(matches!(
            destroys[0].update.operation,
            Some(Operation::Destroy)
        ));
        ack(&mut observer, destroys, true);

        assert!(!observer.projectile_scene_ready(alias_0));
        assert!(observer.projectile_scene_ready(alias_1));
        assert!(observer.projectile_script_aliases(actor_0).is_empty());
        assert_eq!(observer.projectile_script_aliases(actor_1), vec![alias_1]);
        let after_refs = observer.projectile_reference_aliases(&sim);
        assert_eq!(after_refs.resolve(actor_0), Some(0));
        assert_eq!(after_refs.resolve(actor_1), Some(alias_1));
    }
}
