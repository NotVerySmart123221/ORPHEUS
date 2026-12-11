use super::*;

fn pet_script_hidden(
    component: &Component,
    graphs: &GraphStore,
    host: &mut crate::room_script_world::RoomScriptWorld<'_>,
) -> Option<bool> {
    let snapshot = component.snapshot()?;
    let mut hidden = false;
    for (&id, instance) in &snapshot.instances {
        let graph = graphs.graph(instance.graph)?;
        for (&raw, state) in &instance.states {
            if !state.active {
                continue;
            }
            let node = graph.state(usize::from(raw))?;
            if node.class == "STU_33A46033" {
                let config = node.field("m_7E42F868")?;
                let value = component
                    .evaluate_state_config(id, raw, config, host)
                    .ok()?;
                hidden |= script_expr::truthy(&value);
            }
        }
    }
    Some(hidden)
}

impl RoomSimulation {
    pub(in crate::game_combat) fn initial_deployable_creates(
        &self,
    ) -> impl Iterator<Item = EntityUpdate> + '_ {
        let pets = self.iter_pets().filter_map(|(wire, pet)| {
            if pet
                .vitals
                .as_ref()
                .is_some_and(|vitals| vitals.death().is_some())
            {
                return None;
            }
            entity_create_update_ext(
                wire,
                pet.team,
                HERO_BIT,
                pet.definition,
                pet.attach,
                pet.position,
                pet.yaw,
                pet.local_offset,
                pet.vitals.as_ref(),
                pet.create_components,
                pet.pet_owner(),
                false,
            )
        });
        let deployables = self.iter_deployables().filter_map(|(wire, deployable)| {
            if deployable.native_projectile_token.is_some()
                || deployable
                    .vitals
                    .as_ref()
                    .is_some_and(|vitals| vitals.death().is_some())
            {
                return None;
            }
            entity_create_update_ext(
                wire,
                deployable.team,
                0,
                deployable.definition,
                None,
                deployable.position,
                deployable.yaw,
                None,
                deployable.vitals.as_ref(),
                deployable.create_components,
                deployable.has_pet_owner.then_some(deployable.owner),
                deployable.has_projectile_visual,
            )
        });
        pets.chain(deployables)
    }

    pub fn published_pet_movements(&self) -> impl Iterator<Item = EntityUpdate> + '_ {
        self.iter_pets()
            .filter(|(_, pet)| {
                pet.published_movement && !pet.hidden_by_script && pet.attach.is_none()
            })
            .map(|(entity, pet)| EntityUpdate {
                entity,
                movement: Some(Movement {
                    position: pet.position,
                    yaw: pet.yaw,
                    ..Movement::default()
                }),
                ..EntityUpdate::default()
            })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn proximity_readout(&self) -> Vec<Json> {
        self.iter_deployables()
            .filter_map(|(_, dep)| {
                let p = dep.proximity.as_ref()?;
                Some(serde_json::json!({"arm":p.arm_ticks,"health":p.health,
                "trigger":p.trigger_radius,"damage_radius":p.damage_radius,
                "damage":p.hit.amount,"loadout":p.hit.loadout,"lifetime":p.lifetime,
                "unit_x_impulse":p.impulse.as_ref().and_then(|force| force.radial_delta([1.0, 0.0], p.damage_radius * 0.5, true, 1.0))}))
            })
            .collect()
    }

    /// A new observer needs the current health and transform even after the spawn tick.
    #[cfg(test)]
    pub fn deployable_creates(&self) -> impl Iterator<Item = EntityUpdate> + '_ {
        self.iter_deployables().filter_map(|(entity, dep)| {
            if dep.native_projectile_token.is_some() {
                return None;
            }
            entity_create_update_ext(
                entity,
                dep.team,
                0,
                dep.definition,
                None,
                dep.position,
                dep.yaw,
                None,
                dep.vitals.as_ref(),
                dep.create_components,
                dep.has_pet_owner.then_some(dep.owner),
                dep.has_projectile_visual,
            )
        })
    }

    pub fn deployable_baselines(
        &self,
    ) -> impl Iterator<Item = &crate::script_snapshot_wire::StaticSceneBaseline> {
        self.iter_deployables()
            .filter_map(|(_, dep)| dep.observer_baseline.as_ref())
    }

    pub(in crate::game_combat) fn deployable_graphs(&self) -> Option<(Arc<GraphStore>, u64)> {
        self.config()
            .script_graphs
            .as_ref()
            .map(|(g, m)| (Arc::clone(g), *m))
            .or_else(|| {
                self.config()
                    .stock_bots
                    .as_ref()
                    .map(|c| (Arc::clone(&c.graphs), c.mode))
            })
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::game_combat) fn spawn_room_pet(
        &mut self,
        owner: u32,
        team: u8,
        pet_id: u32,
        definition: u64,
        attach: Option<u32>,
        position: Vec3,
        yaw: i32,
        max_health: Option<f64>,
        local_offset: Option<Vec3>,
        tick: u32,
    ) {
        self.spawn_room_pet_with_owner(
            owner,
            team,
            pet_id,
            definition,
            attach,
            position,
            yaw,
            max_health,
            local_offset,
            tick,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::game_combat) fn spawn_room_pet_with_owner(
        &mut self,
        owner: u32,
        team: u8,
        pet_id: u32,
        definition: u64,
        attach: Option<u32>,
        position: Vec3,
        yaw: i32,
        max_health: Option<f64>,
        local_offset: Option<Vec3>,
        tick: u32,
        pet_owner: Option<u32>,
    ) {
        if self.actors_index().pet_entities.contains_key(&pet_id) {
            return;
        }
        let graphs_and_mode = self.deployable_graphs();
        let entity_body_components = graphs_and_mode.as_ref().and_then(|(g, _)| {
            g.entity_body(definition)
                .or_else(|| g.bodies().get(&definition))
                .map(|b| b.components.clone())
        });
        let owner_component = entity_body_components
            .as_ref()
            .is_some_and(|components| components.contains("STUPetComponent"))
            || graphs_and_mode
                .as_ref()
                .and_then(|(g, _)| g.persistent_projectile(definition))
                .is_some_and(|p| p.components.contains("STUPetComponent"));
        let effective_pet_owner = owner_component.then_some(pet_owner.unwrap_or(owner));
        let (mut vitals, authored_body_vitals) = resolve_entity_vitals(
            graphs_and_mode.as_ref().map(|(g, _)| g.as_ref()),
            definition,
            max_health,
        );
        let create_components = resolve_entity_mirror_components(
            graphs_and_mode.as_ref().map(|(g, _)| g.as_ref()),
            definition,
            authored_body_vitals,
        );
        let ecs_entity = self.world.spawn_empty().id();
        if let Some(pet_owner) = effective_pet_owner {
            self.world.entity_mut(ecs_entity).insert(
                crate::room_script_world::components::AuthoredPetOwner(pet_owner),
            );
        }
        let component = if let Some((graphs, mode)) = graphs_and_mode {
            let spatial_frame = self
                .spatial()
                .spatial_frame
                .as_ref()
                .map(|(_, f)| Arc::clone(f));
            self.start_entity_vm_ecs(
                ecs_entity,
                graphs,
                mode,
                pet_id,
                owner,
                team,
                definition,
                position,
                tick,
                spatial_frame,
                None,
                false,
            )
        } else {
            None
        };
        // If the entity's retail StateScript added a health pool at start (e.g. `STUStatescriptStateHealthPool`),
        // adopt those vitals directly; otherwise seed `ScriptVitalsComponent` from `vitals`.
        if let Some(mut sv) = self
            .world
            .get_mut::<crate::room_script_world::components::ScriptVitalsComponent>(ecs_entity)
        {
            if sv.vitals.maximum() > 0.0 && vitals.is_none() {
                vitals = Some(sv.vitals.clone());
            } else if let Some(ref v) = vitals {
                sv.vitals = v.clone();
            }
        }
        let Some(update) = entity_create_update_ext(
            pet_id,
            team,
            HERO_BIT,
            definition,
            attach,
            position,
            yaw,
            local_offset,
            vitals.as_ref(),
            create_components,
            effective_pet_owner,
            false,
        ) else {
            let _ = self.world.despawn(ecs_entity);
            return;
        };
        let max_hp = vitals.as_ref().map_or(0.0, Vitals::maximum);
        let solid_wall = attach.is_none()
            && entity_body_components.as_ref().is_some_and(|c| {
                c.contains("STUHealthComponent")
                    && c.contains("STUPetComponent")
                    && !c.contains("STUWeaponComponent")
                    && !c.contains("STUProjectileVisualComponent")
                    && !c.contains("STUMoverComponent")
            });
        let charge_ticks = if attach.is_none() && max_hp >= 800.0 {
            186 // ~3.0s opening charge for B.O.B. companions
        } else {
            0
        };
        self.insert_pet_entity(
            pet_id,
            RoomPet {
                authored_owner: pet_owner,
                owner_component,
                owner,
                ecs_entity,
                team,
                definition,
                attach,
                local_offset,
                position,
                velocity: [0.0; 3],
                yaw,
                vitals,
                create_components,
                published_movement: false,
                hidden_by_script: false,
                solid_wall,
                parent_pet: None,
                ai_fire_cooldown: 16,
                charge_ticks,
                receiver: self
                    .deployable_graphs()
                    .and_then(|(g, _)| receivers::ReceiverShape::from_definition(&g, definition)),
                control_mover: None,
                component,
            },
        );
        self.events_mut().created.push(update);
    }

    /// Retain an unpossessed `.003` entity (e.g. D.Va's ejected MEKA running `0x0b2f`)
    /// as a room-authoritative `RoomPet` carrying its live StateScript `Component`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn retain_unpossessed_entity_pet(
        &mut self,
        owner: u32,
        hero: u64,
        team: u8,
        definition: u64,
        position: Vec3,
        velocity: Vec3,
        yaw: i32,
        mut component: Component,
        tick: u32,
    ) {
        let pet_id = next_pet_wire_id();
        component.rebind_owner(pet_id);
        let graphs_and_mode = self.deployable_graphs();
        let (vitals, authored_body_vitals) = resolve_entity_vitals(
            graphs_and_mode.as_ref().map(|(g, _)| g.as_ref()),
            definition,
            None,
        );
        let create_components = resolve_entity_mirror_components(
            graphs_and_mode.as_ref().map(|(g, _)| g.as_ref()),
            definition,
            authored_body_vitals,
        );
        let Some(update) = entity_create_update(
            pet_id,
            team,
            HERO_BIT,
            definition,
            None,
            position,
            yaw,
            None,
            vitals.as_ref(),
            create_components,
        ) else {
            return;
        };
        let ecs_entity = self.world.spawn_empty().id();
        if let Some((graphs, mode)) = graphs_and_mode {
            let mut env =
                crate::room_script_world::components::ScriptEnvResource::new(graphs, mode);
            env.spatial_frame = self
                .spatial()
                .spatial_frame
                .as_ref()
                .map(|(_, f)| Arc::clone(f));
            env.frame = tick;
            env.free_for_all = self.config().free_for_all;
            self.world.insert_resource(env);
        }
        self.world.entity_mut(ecs_entity).insert((
            crate::room_script_world::components::ScriptSubjectComponent {
                entity: pet_id,
                controller: 0,
                owner,
                hero,
                body_definition: definition,
                team: Some(team),
                body_filter: 0,
                pool_types_known: true,
                dead: false,
                placement_graphs: Vec::new(),
                admits_velocity_ops: false,
                admits_generic_runtime: true,
                admits_generic_beam: true,
                admits_dynamic_rigid_bodies_query: false,
                admits_local_command_query: false,
                in_transfer_startup: false,
                controller_on_fire: false,
                voice_variant_counter: 0,
                voice_cooldowns: std::collections::BTreeMap::new(),
            },
            crate::room_script_world::components::ScriptPoseComponent {
                position,
                ..Default::default()
            },
            crate::room_script_world::components::ScriptVitalsComponent {
                vitals: vitals.clone().unwrap_or_else(|| Vitals::new(0.0, 0.0, 0.0)),
                death_source: None,
            },
            crate::room_script_world::components::ScriptRequestsOutboxComponent::default(),
        ));
        let glide_vel = if velocity[0].hypot(velocity[2]) > 0.5 {
            velocity
        } else {
            [0.0; 3]
        };
        self.insert_pet_entity(
            pet_id,
            RoomPet {
                authored_owner: None,
                owner_component: false,
                owner,
                ecs_entity,
                team,
                definition,
                attach: None,
                local_offset: None,
                position,
                velocity: glide_vel,
                yaw,
                vitals,
                create_components,
                published_movement: glide_vel != [0.0; 3],
                hidden_by_script: false,
                solid_wall: false,
                parent_pet: None,
                ai_fire_cooldown: 0,
                charge_ticks: 0,
                receiver: self
                    .deployable_graphs()
                    .and_then(|(g, _)| receivers::ReceiverShape::from_definition(&g, definition)),
                control_mover: None,
                component: Some(component),
            },
        );
        self.events_mut().created.push(update);
    }

    /// Return solid blocking capsules for all living wall pillars so players
    /// cannot clip through them and can stand on top of them.
    pub(in crate::game_combat) fn solid_wall_capsules(
        &self,
    ) -> Vec<(u32, crate::contact_cache::CapsulePose)> {
        self.iter_pets()
            .filter(|(_, pet)| {
                pet.solid_wall && pet.vitals.as_ref().is_none_or(|v| v.death().is_none())
            })
            .map(|(wire, pet)| {
                (
                    wire,
                    crate::contact_cache::CapsulePose {
                        position: pet.position.map(|v| v as f32),
                        radius: 0.78,
                        top: 2.6,
                    },
                )
            })
            .collect()
    }

    pub(in crate::game_combat) fn despawn_room_pet(&mut self, pet_id: u32) {
        if self.remove_pet_entity(pet_id).is_some() {
            Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(pet_id);
            self.events_mut().retired_enemies.push(pet_id);
        }
        // Clean up any flanking sub-pillars linked to this parent pet (e.g. Mei Ice Wall).
        let children: Vec<u32> = self
            .iter_pets()
            .filter(|(_, p)| p.parent_pet == Some(pet_id))
            .map(|(id, _)| id)
            .collect();
        for child_id in children {
            if self.remove_pet_entity(child_id).is_some() {
                Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(child_id);
                self.events_mut().retired_enemies.push(child_id);
            }
        }
    }

    pub(in crate::game_combat) fn retire_owner_pets_and_deployables(&mut self, owner: u32) {
        let dead_pets: Vec<u32> = self
            .iter_pets()
            .filter(|(_, pet)| pet.owner == owner)
            .map(|(id, _)| id)
            .collect();
        for pet_id in dead_pets {
            self.despawn_room_pet(pet_id);
        }
        let dead_deployables: Vec<u32> = self
            .iter_deployables()
            .filter(|(_, d)| d.owner == owner)
            .map(|(id, _)| id)
            .collect();
        for id in dead_deployables {
            if self.remove_deployable_entity(id).is_some() {
                Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(id);
                self.events_mut().retired_enemies.push(id);
            }
        }
    }

    pub(in crate::game_combat) fn spawn_impact_deployable(
        &mut self,
        owner: u32,
        team: u8,
        spawn: ImpactSpawn,
        position: Vec3,
        yaw: i32,
        tick: u32,
    ) {
        // Bound active deployables per owner by retiring the oldest if needed.
        let owner_ids: Vec<u32> = self
            .iter_deployables()
            .filter(|(_, d)| d.owner == owner)
            .map(|(id, _)| id)
            .collect();
        if owner_ids.len() >= MAX_DEPLOYABLES_PER_OWNER {
            if let Some(&oldest) = owner_ids.first() {
                if self.remove_deployable_entity(oldest).is_some() {
                    self.events_mut().retired_enemies.push(oldest);
                }
            }
        }
        let entity = next_deployable_wire_id();
        let graphs_and_mode = self.deployable_graphs();
        let body = graphs_and_mode
            .as_ref()
            .and_then(|(graphs, _)| graphs.persistent_projectile(spawn.definition));
        let proximity = graphs_and_mode.as_ref().and_then(|(graphs, mode)| {
            let hero = self
                .actors_index()
                .players_by_wire
                .get(&owner)
                .and_then(|&e| self.world.get::<super::PlayerBodyState>(e))
                .map_or(0, |p| p.hero);
            proximity::Proximity::from_definition(
                body?,
                proximity::Inputs {
                    entity,
                    creator: owner,
                    frame: self
                        .spatial()
                        .spatial_frame
                        .as_ref()
                        .map(|(_, f)| f.as_ref()),
                    rules: graphs,
                    mode: *mode,
                    hero,
                    tick,
                },
            )
        });
        let (vitals, authored_body_vitals) = resolve_entity_vitals(
            graphs_and_mode.as_ref().map(|(g, _)| g.as_ref()),
            spawn.definition,
            proximity.as_ref().map(|p| p.health),
        );
        let supported = body.map(|body| &body.components).map_or_else(
            || {
                resolve_entity_mirror_components(
                    graphs_and_mode.as_ref().map(|(g, _)| g.as_ref()),
                    spawn.definition,
                    authored_body_vitals,
                )
            },
            |components| {
                (
                    components.contains("STUTargetTagComponent"),
                    components.contains("STUHealthComponent"),
                )
            },
        );
        let has_pet_owner = body.is_some_and(|b| b.components.contains("STUPetComponent"));
        let has_projectile_visual =
            body.is_some_and(|b| b.components.contains("STUProjectileVisualComponent"));
        let Some(update) = entity_create_update_ext(
            entity,
            team,
            0, // A deployed projectile inherits team affiliation alone.
            spawn.definition,
            None,
            position,
            yaw,
            None,
            vitals.as_ref(),
            supported,
            has_pet_owner.then_some(owner),
            has_projectile_visual,
        ) else {
            return;
        };
        let armed_effects = graphs_and_mode.as_ref().and_then(|(graphs, _)| {
            crate::script_snapshot_wire::ArmingEffects::from_definition(graphs, body?)
        });
        let ecs_entity = self.world.spawn_empty().id();
        let component = if proximity.is_some() {
            // The room owns the authored tracking and radial damage.
            None
        } else if let Some((graphs, mode)) = graphs_and_mode {
            let spatial_frame = self
                .spatial()
                .spatial_frame
                .as_ref()
                .map(|(_, f)| Arc::clone(f));
            self.start_entity_vm_ecs(
                ecs_entity,
                graphs,
                mode,
                entity,
                owner,
                team,
                spawn.definition,
                position,
                tick,
                spatial_frame,
                spawn.on_spawn_graph,
                false,
            )
        } else {
            None
        };
        let max_ticks = if let Some(p) = &proximity {
            p.lifetime
        } else if component.is_some() {
            SCRIPTED_DEPLOYABLE_MAX_TICKS
        } else {
            SCRIPTLESS_DEPLOYABLE_TICKS
        };
        self.insert_deployable_entity(
            entity,
            RoomDeployable {
                owner,
                ecs_entity,
                team,
                definition: spawn.definition,
                position,
                yaw,
                vitals,
                create_components: supported,
                has_pet_owner,
                has_projectile_visual,
                proximity,
                spawned_tick: tick,
                max_ticks,
                armed_effects,
                observer_baseline: None,
                receiver: self.deployable_graphs().and_then(|(g, _)| {
                    receivers::ReceiverShape::from_definition(&g, spawn.definition)
                }),
                native_projectile_token: None,
                projectile_controller_stopped: false,
                projectile_velocity: [0.0; 3],
                pull: None,
                component,
            },
        );
        self.events_mut().created.push(update);
    }

    pub(in crate::game_combat) fn transfer_owner_pets_and_deployables(
        &mut self,
        old_owner: u32,
        new_owner: u32,
    ) {
        let pet_ids: Vec<Entity> = self.actors_index().pet_entities.values().copied().collect();
        for entity in pet_ids {
            let mut updated_owner = false;
            let mut effective_pet_owner = None;
            if let Some(mut pet) = self.world.get_mut::<RoomPet>(entity) {
                if pet.owner == old_owner {
                    pet.owner = new_owner;
                    updated_owner = true;
                    effective_pet_owner = pet.pet_owner();
                }
                if pet.attach == Some(old_owner) {
                    pet.attach = Some(new_owner);
                }
            }
            if updated_owner {
                if let (Some(pet_owner), Some(mut component)) = (
                    effective_pet_owner,
                    self.world
                        .get_mut::<crate::room_script_world::components::AuthoredPetOwner>(entity),
                ) {
                    component.0 = pet_owner;
                }
                if let Some(mut sub) = self
                    .world
                    .get_mut::<crate::room_script_world::components::ScriptSubjectComponent>(
                    entity,
                ) {
                    sub.owner = new_owner;
                }
            }
        }
        let dep_ids: Vec<Entity> = self
            .actors_index()
            .deployable_entities
            .values()
            .copied()
            .collect();
        for entity in dep_ids {
            let mut updated_owner = false;
            if let Some(mut dep) = self.world.get_mut::<RoomDeployable>(entity) {
                if dep.owner == old_owner {
                    dep.owner = new_owner;
                    updated_owner = true;
                }
            }
            if updated_owner {
                if let Some(mut sub) = self
                    .world
                    .get_mut::<crate::room_script_world::components::ScriptSubjectComponent>(
                    entity,
                ) {
                    sub.owner = new_owner;
                }
            }
        }
    }

    pub(in crate::game_combat) fn barrier_probe_entries(&self) -> Vec<BarrierProbeEntry> {
        let mut out = Vec::with_capacity(
            self.actors_index().pet_entities.len() + self.actors_index().deployable_entities.len(),
        );
        for (wire, pet) in self.iter_pets() {
            let Some(vitals) = pet.vitals.as_ref() else {
                continue;
            };
            if vitals.death().is_some() {
                continue;
            }
            out.push(BarrierProbeEntry {
                wire,
                is_pet: true,
                team: pet.team,
                solid_wall: pet.solid_wall,
                attached_barrier: pet.attach.is_some() && vitals.maximum() >= 200.0,
                has_proximity: false,
                max_health: vitals.maximum(),
                position: pet.position,
                yaw: pet.yaw,
                local_offset: pet.local_offset,
                receiver: pet.receiver.clone(),
            });
        }
        for (wire, dep) in self.iter_deployables() {
            let Some(vitals) = dep.vitals.as_ref() else {
                continue;
            };
            if vitals.death().is_some() {
                continue;
            }
            out.push(BarrierProbeEntry {
                wire,
                is_pet: false,
                team: dep.team,
                solid_wall: false,
                attached_barrier: false,
                has_proximity: dep.proximity.is_some(),
                max_health: vitals.maximum(),
                position: dep.position,
                yaw: dep.yaw,
                local_offset: None,
                receiver: dep.receiver.clone(),
            });
        }
        out
    }

    pub(in crate::game_combat) fn probe_barrier_ray(
        &self,
        attacker_team: Option<u8>,
        ffa: bool,
        origin: Vec3,
        direction: Vec3,
        max_dist: f64,
    ) -> Option<(u32, bool, f64, Vec3)> {
        let entries = self.barrier_probe_entries();
        Self::probe_barrier_ray_entries(&entries, attacker_team, ffa, origin, direction, max_dist)
    }

    pub(in crate::game_combat) fn probe_barrier_ray_entries(
        entries: &[BarrierProbeEntry],
        attacker_team: Option<u8>,
        ffa: bool,
        origin: Vec3,
        direction: Vec3,
        max_dist: f64,
    ) -> Option<(u32, bool, f64, Vec3)> {
        if max_dist <= 0.0 || !max_dist.is_finite() {
            return None;
        }
        let mut best: Option<(u32, bool, f64, Vec3)> = None;
        for entry in entries {
            if !entry.solid_wall && !ffa && attacker_team == Some(entry.team) {
                continue;
            }
            let hit = if let Some(receiver) = &entry.receiver {
                if !receiver.policy.has_default_response() {
                    continue;
                }
                let position = if entry.is_pet && entry.attached_barrier {
                    receivers::attached_origin(
                        entry.position,
                        entry.yaw,
                        entry.local_offset.unwrap_or([0.0; 3]),
                    )
                } else {
                    entry.position
                };
                receiver.cast(position, entry.yaw, 0, origin, direction, max_dist)
            } else if entry.is_pet && entry.attached_barrier {
                // Oriented barrier panel in front of the owner (e.g. Reinhardt / Brigitte shields).
                let yaw = f64::from(entry.yaw) * std::f64::consts::TAU / 65_536.0;
                let (sin_y, cos_y) = yaw.sin_cos();
                let fwd = [sin_y, 0.0, cos_y];
                let right = [cos_y, 0.0, -sin_y];
                let offset = entry.local_offset.unwrap_or([0.0, 1.15, 1.1]);
                let fwd_dist = offset[2].max(0.85);
                let center = [
                    entry.position[0] + right[0] * offset[0] + fwd[0] * fwd_dist,
                    entry.position[1] + offset[1],
                    entry.position[2] + right[2] * offset[0] + fwd[2] * fwd_dist,
                ];
                let (half_w, half_h) = if entry.max_health >= 800.0 {
                    (2.8, 1.65)
                } else {
                    (0.95, 1.15)
                };
                let denom = direction[0] * fwd[0] + direction[2] * fwd[2];
                if denom.abs() > 1e-5 {
                    let t = ((center[0] - origin[0]) * fwd[0] + (center[2] - origin[2]) * fwd[2])
                        / denom;
                    if t >= 0.0 && t <= max_dist {
                        let p = [
                            origin[0] + direction[0] * t,
                            origin[1] + direction[1] * t,
                            origin[2] + direction[2] * t,
                        ];
                        let dx = p[0] - center[0];
                        let dy = p[1] - center[1];
                        let dz = p[2] - center[2];
                        let along_r = dx * right[0] + dz * right[2];
                        if along_r.abs() <= half_w && dy.abs() <= half_h {
                            let normal = if denom < 0.0 {
                                fwd
                            } else {
                                [-fwd[0], 0.0, -fwd[2]]
                            };
                            Some((t, normal))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else if entry.is_pet {
                let (radius, height): (f64, f64) = if entry.max_health >= 250.0 {
                    (1.9, 2.5)
                } else {
                    (0.65, 1.4)
                };
                let bottom = [
                    entry.position[0],
                    entry.position[1] + radius.min(0.6),
                    entry.position[2],
                ];
                let top = [
                    entry.position[0],
                    entry.position[1] + height,
                    entry.position[2],
                ];
                crate::static_ray::capsule_entry_distance(
                    origin, direction, max_dist, bottom, top, radius,
                )
                .map(|dist| {
                    let hit_pt = crate::static_ray::along(origin, direction, dist);
                    let nx = hit_pt[0] - entry.position[0];
                    let nz = hit_pt[2] - entry.position[2];
                    let nlen = nx.hypot(nz).max(1e-5);
                    (dist, [nx / nlen, 0.0, nz / nlen])
                })
            } else {
                let (radius, bottom_y, height) = if entry.has_proximity {
                    (0.28, 0.0, 0.35)
                } else if entry.max_health >= 250.0 {
                    (1.6, 0.3, 2.3)
                } else {
                    (0.55, 0.3, 1.1)
                };
                let bottom = [
                    entry.position[0],
                    entry.position[1] + bottom_y,
                    entry.position[2],
                ];
                let top = [
                    entry.position[0],
                    entry.position[1] + height,
                    entry.position[2],
                ];
                crate::static_ray::capsule_entry_distance(
                    origin, direction, max_dist, bottom, top, radius,
                )
                .map(|dist| {
                    let hit_pt = crate::static_ray::along(origin, direction, dist);
                    let nx = hit_pt[0] - entry.position[0];
                    let nz = hit_pt[2] - entry.position[2];
                    let nlen = nx.hypot(nz).max(1e-5);
                    (dist, [nx / nlen, 0.0, nz / nlen])
                })
            };
            if let Some((dist, normal)) = hit {
                if best.is_none_or(|(_, _, prev, _)| dist < prev) {
                    best = Some((entry.wire, entry.is_pet, dist, normal));
                }
            }
        }
        best
    }

    pub(in crate::game_combat) fn damage_barrier_or_deployable(
        &mut self,
        wire: u32,
        is_pet: bool,
        damage: f64,
        source: u32,
        tick: u32,
        now: Duration,
    ) -> f64 {
        if damage <= 0.0 || !damage.is_finite() {
            return 0.0;
        }
        let death = Death {
            time: now.as_secs_f64(),
            frame: tick,
            killer: source,
        };
        let applied = if is_pet {
            self.pet_mut(wire).and_then(|mut pet| {
                let owner = pet.owner;
                let is_barrier = pet.attach.is_some()
                    || pet.solid_wall
                    || pet
                        .vitals
                        .as_ref()
                        .is_some_and(|v| v.maximum() >= 450.0 && pet.ai_fire_cooldown == 0);
                let wire_vitals = pet.create_components.1;
                let vitals = pet.vitals.as_mut()?;
                if vitals.death().is_some() {
                    return None;
                }
                let max_hp = vitals.maximum();
                let outcome = vitals.damage(damage, death);
                let health_update = (outcome.dealt > 0.0 || outcome.killed)
                    .then(|| take_entity_health(wire, vitals, wire_vitals))
                    .flatten();
                Some((outcome, max_hp, owner, is_barrier, health_update))
            })
        } else {
            self.deployable_mut(wire).and_then(|mut dep| {
                let owner = dep.owner;
                let is_barrier = dep
                    .vitals
                    .as_ref()
                    .is_some_and(|v| v.maximum() >= 450.0 && dep.proximity.is_none());
                let wire_vitals = dep.create_components.1;
                let vitals = dep.vitals.as_mut()?;
                if vitals.death().is_some() {
                    return None;
                }
                let max_hp = vitals.maximum();
                let outcome = vitals.damage(damage, death);
                let health_update = (outcome.dealt > 0.0 || outcome.killed)
                    .then(|| take_entity_health(wire, vitals, wire_vitals))
                    .flatten();
                Some((outcome, max_hp, owner, is_barrier, health_update))
            })
        };
        let Some((outcome, max_hp, prop_owner, is_barrier, health_update)) = applied else {
            return 0.0;
        };
        self.events_mut().scripted_health.extend(health_update);
        if outcome.dealt > 0.0 && is_barrier && source != prop_owner {
            let now_secs = Self::sim_now_secs(tick);
            if let Some((blocker_owner, _)) = self.resolve_player_owner(prop_owner) {
                self.services_mut().scoreboard.record_damage_blocked(
                    blocker_owner,
                    outcome.dealt,
                    now_secs,
                );
            }
            if let Some((attacker_owner, _)) = self.resolve_player_owner(source) {
                self.services_mut().scoreboard.record_barrier_damage(
                    attacker_owner,
                    outcome.dealt,
                    now_secs,
                );
            }
        }
        if outcome.killed && !is_barrier && source != prop_owner {
            let points = if max_hp >= 500.0 { 50 } else { 25 };
            self.award_retail_score_event(
                source,
                points,
                crate::game_progression::SCORE_LABEL_PET_ELIMINATION,
                tick,
            );
        }
        outcome.dealt
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::game_combat) fn intercept_barrier_ray(
        &mut self,
        attacker_team: Option<u8>,
        ffa: bool,
        origin: Vec3,
        direction: Vec3,
        max_dist: f64,
        damage: f64,
        source: u32,
        tick: u32,
        now: Duration,
    ) -> Option<(u32, f64)> {
        let (wire, is_pet, dist, _) =
            self.probe_barrier_ray(attacker_team, ffa, origin, direction, max_dist)?;
        self.damage_barrier_or_deployable(wire, is_pet, damage, source, tick, now);
        Some((wire, dist))
    }

    /// Check whether a player's shot intersects one of their own active throwable
    /// explosive deployables (e.g. Ashe Dynamite) and detonate it immediately with
    /// splash + burn DoT.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game_combat) fn detonate_owner_deployable_ray(
        &mut self,
        shooter: u32,
        shooter_team: u8,
        ffa: bool,
        origin: Vec3,
        direction: Vec3,
        max_dist: f64,
        tick: u32,
        now: Duration,
    ) -> Option<f64> {
        if self.actors_index().deployable_entities.is_empty() || max_dist <= 0.0 {
            return None;
        }
        let mut hit: Option<(u32, f64, Vec3)> = None;
        for (wire, dep) in self.iter_deployables() {
            // Only owner-shootable unarmored/low-HP throwables (not turrets/lamps with >= 100 HP,
            // and never Wrecking Ball's own Proximity Mines).
            if dep.owner != shooter
                || dep.proximity.is_some()
                || dep.vitals.as_ref().is_some_and(|v| v.maximum() >= 100.0)
            {
                continue;
            }
            let center = [dep.position[0], dep.position[1] + 0.25, dep.position[2]];
            if let Some(dist) = crate::static_ray::capsule_entry_distance(
                origin, direction, max_dist, center, center, 0.45,
            ) {
                if hit.is_none_or(|(_, prev, _)| dist < prev) {
                    hit = Some((wire, dist, center));
                }
            }
        }
        let (wire, dist, center) = hit?;
        if self.remove_deployable_entity(wire).is_some() {
            Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(wire);
            self.events_mut().retired_enemies.push(wire);
        }
        let radius = 5.0_f64;
        let targets: Vec<(u32, f64)> = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, frame)| {
                frame
                    .candidates()
                    .iter()
                    .filter(|c| ffa || c.team != Some(shooter_team) || c.entity == shooter)
                    .filter_map(|c| {
                        let dx = c.position[0] - center[0];
                        let dy = (c.position[1] + 0.9) - center[1];
                        let dz = c.position[2] - center[2];
                        let d = dx.hypot(dy).hypot(dz);
                        (d <= radius).then_some((c.entity, d))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let death = Death {
            time: now.as_secs_f64(),
            frame: tick,
            killer: shooter,
        };
        let burn_ticks: u16 = 310; // ~5.0s at 62Hz
        let burn_per_tick = 100.0 / f64::from(burn_ticks);
        for (target, d) in targets {
            let falloff = (1.0 - (d / radius) * 0.6).clamp(0.4, 1.0);
            let burst = if target == shooter {
                37.5 * falloff
            } else {
                75.0 * falloff
            };
            if let Ok(Some(outcome)) = self.apply_health(
                target,
                crate::game_combat::HealthEffect::Damage(burst),
                death,
                now,
                None,
            ) {
                if outcome.delta < 0.0 {
                    self.emit_ability_damage_feedback(
                        shooter,
                        target,
                        tick,
                        -outcome.delta,
                        outcome.killed,
                        outcome.elim_fire,
                        None,
                    );
                }
            }
            if let Some(mut entry) = self.actor_status_mut(target) {
                entry.dot_ticks = burn_ticks;
                entry.dot_per_tick = if target == shooter {
                    burn_per_tick * 0.5
                } else {
                    burn_per_tick
                };
                entry.dot_source = shooter;
            }
        }
        Some(dist)
    }

    /// Teleporter interact (`F`): when an allied player presses Interact within 2.5m
    /// of one pad of a paired allied deployable/pet (e.g. Symmetra Teleporter),
    /// return the paired exit pad position.
    pub(in crate::game_combat) fn teleporter_exit_for(
        &self,
        position: Vec3,
        team: u8,
    ) -> Option<(Vec3, u32)> {
        let pads: Vec<(u32, u64, Vec3, u32)> = self
            .iter_pets()
            .filter(|(_, p)| p.team == team && p.attach.is_none())
            .map(|(w, p)| (w, p.definition, p.position, p.owner))
            .chain(
                self.iter_deployables()
                    .filter(|(_, d)| d.team == team)
                    .map(|(w, d)| (w, d.definition, d.position, d.owner)),
            )
            .collect();
        for &(wire, def, pos, owner) in &pads {
            let dist = (pos[0] - position[0])
                .hypot(pos[2] - position[2])
                .hypot(pos[1] - position[1]);
            if dist <= 2.5 {
                if let Some(&(_, _, dest, _)) = pads
                    .iter()
                    .find(|&&(other_w, other_def, _, _)| other_w != wire && other_def == def)
                {
                    return Some(([dest[0], dest[1] + 0.1, dest[2]], owner));
                }
            }
        }
        None
    }

    #[cfg(test)]
    pub(in crate::game_combat) fn advance_deployables(&mut self, tick: u32) {
        let now =
            Duration::from_secs_f64(f64::from(tick) * crate::game_clock::TICK_PERIOD.as_secs_f64());
        self.advance_deployables_at(tick, now);
    }

    pub(in crate::game_combat) fn advance_deployables_at(&mut self, tick: u32, now: Duration) {
        self.step_status_effects(tick);
        self.advance_scheduled_voices(tick);
        self.advance_progression_and_replay(tick);
        self.step_hero_mechanics(tick, now);
        let frame = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, f)| Arc::clone(f));

        // Step active room pets (barriers, turrets, walls, teleporters).
        if !self.actors_index().pet_entities.is_empty() {
            let mut dead_pets = Vec::new();
            let attached_poses: Vec<(u32, Vec3, i32)> = self
                .iter_pets()
                .filter_map(|(id, pet)| {
                    let parent = pet.attach?;
                    let (pos, angles) = frame.as_deref()?.actor_pose(parent)?;
                    Some((id, pos, angles[0]))
                })
                .collect();
            for (id, pos, yaw) in attached_poses {
                if let Some(mut pet) = self.pet_mut(id) {
                    pet.position = pos;
                    pet.yaw = yaw;
                }
            }
            let pet_pairs: Vec<(u32, Entity)> = self
                .actors_index()
                .pet_entities
                .iter()
                .map(|(&w, &e)| (w, e))
                .collect();
            for (id, entity) in pet_pairs {
                let (mut component_opt, pet_pos) = {
                    let Some(mut pet) = self.world.get_mut::<RoomPet>(entity) else {
                        continue;
                    };
                    let speed = pet.velocity[0].hypot(pet.velocity[2]);
                    if speed > 0.1 {
                        let dt = crate::game_clock::TICK_PERIOD.as_secs_f64();
                        let step = [
                            pet.velocity[0] * dt,
                            pet.velocity[1] * dt,
                            pet.velocity[2] * dt,
                        ];
                        let step_len = step[0].hypot(step[1]).hypot(step[2]);
                        let blocked = step_len > 1e-4
                            && frame.as_deref().is_some_and(|f| {
                                let origin =
                                    [pet.position[0], pet.position[1] + 0.9, pet.position[2]];
                                let dir =
                                    [step[0] / step_len, step[1] / step_len, step[2] / step_len];
                                let site = Site {
                                    entity: id,
                                    instance: 0,
                                    graph: 0,
                                    node: None,
                                };
                                f.ray_cast(site, tick, origin, dir, step_len + 0.7)
                                    .flatten()
                                    .is_some()
                            });
                        if blocked {
                            pet.velocity = [0.0; 3];
                        } else {
                            pet.position[0] += step[0];
                            pet.position[1] += step[1];
                            pet.position[2] += step[2];
                            pet.velocity[0] *= 0.97;
                            pet.velocity[2] *= 0.97;
                            pet.published_movement = true;
                        }
                    }
                    (pet.component.take(), pet.position)
                };
                if let Some(mut component) = component_opt.take() {
                    let graphs = self.deployable_graphs().map(|(graphs, _)| graphs);
                    if let Some(mut env) = self
                        .world
                        .get_resource_mut::<crate::room_script_world::components::ScriptEnvResource>()
                    {
                        env.frame = tick;
                        env.spatial_frame = frame.clone();
                    }
                    if let Some(mut pose) =
                        self.world
                            .get_mut::<crate::room_script_world::components::ScriptPoseComponent>(
                                entity,
                            )
                    {
                        pose.position = pet_pos;
                    }
                    let mut host =
                        crate::room_script_world::RoomScriptWorld::new(&mut self.world, entity);
                    if component.advance_unposed(tick, false, &mut host).is_ok() {
                        let hidden = graphs
                            .as_deref()
                            .and_then(|graphs| pet_script_hidden(&component, graphs, &mut host));
                        if let Some(shots) = component.take_reported_shots() {
                            if !shots.is_empty() {
                                queue_deployable_volley_hits(&component, &mut host, &shots, tick);
                            }
                        }
                        if let Some(mut pet) = self.world.get_mut::<RoomPet>(entity) {
                            if let Some(hidden) = hidden {
                                pet.observe_script_hidden(hidden);
                            }
                            pet.component = Some(component);
                        }
                    }
                }
                let script_dead = self
                    .world
                    .get::<crate::room_script_world::components::ScriptSubjectComponent>(entity)
                    .is_some_and(|s| s.dead);
                let synced_vitals = self
                    .world
                    .get::<crate::room_script_world::components::ScriptVitalsComponent>(entity)
                    .map(|sv| sv.vitals.clone());
                let health_info = self.world.get_mut::<RoomPet>(entity).and_then(|mut pet| {
                    if let Some(sv) = synced_vitals {
                        if sv.maximum() > 0.0 && pet.vitals.is_none() {
                            pet.vitals = Some(sv);
                        }
                    }
                    let wire_vitals = pet.create_components.1;
                    pet.vitals.as_mut().map(|vitals| {
                        (
                            take_entity_health(id, vitals, wire_vitals),
                            vitals.death().is_some(),
                        )
                    })
                });
                if let Some((health_update, died)) = health_info {
                    self.events_mut().scripted_health.extend(health_update);
                    if died || script_dead {
                        dead_pets.push(id);
                    }
                } else if script_dead {
                    dead_pets.push(id);
                }
            }
            for id in dead_pets {
                self.despawn_room_pet(id);
            }
        }

        if self.actors_index().deployable_entities.is_empty() {
            return;
        }
        let graphs_and_codecs = self
            .config()
            .script_graphs
            .as_ref()
            .map(|(g, _)| Arc::clone(g))
            .zip(self.config().script_codecs.as_ref().map(Arc::clone))
            .or_else(|| {
                self.config()
                    .stock_bots
                    .as_ref()
                    .map(|c| (Arc::clone(&c.graphs), Arc::clone(&c.codecs)))
            });
        let encoder = graphs_and_codecs.as_ref().map(|(graphs, codecs)| {
            crate::script_snapshot_wire::SnapshotEncoder::new(graphs, codecs)
        });
        let mut expired = Vec::new();
        let dep_pairs: Vec<(u32, Entity)> = self
            .actors_index()
            .deployable_entities
            .iter()
            .map(|(&w, &e)| (w, e))
            .collect();
        for (id, entity) in dep_pairs {
            let mut component_opt = self
                .world
                .get_mut::<RoomDeployable>(entity)
                .and_then(|mut d| d.component.take());
            if let Some(mut component) = component_opt.take() {
                if let Some(mut env) = self
                    .world
                    .get_resource_mut::<crate::room_script_world::components::ScriptEnvResource>(
                ) {
                    env.frame = tick;
                    env.spatial_frame = frame.clone();
                }
                let mut host =
                    crate::room_script_world::RoomScriptWorld::new(&mut self.world, entity);
                if component.advance_unposed(tick, false, &mut host).is_ok() {
                    if let Some(shots) = component.take_reported_shots() {
                        if !shots.is_empty() {
                            queue_deployable_volley_hits(&component, &mut host, &shots, tick);
                        }
                    }
                    if let Some(mut deployable) = self.world.get_mut::<RoomDeployable>(entity) {
                        deployable.component = Some(component);
                    }
                }
            }
            let script_dead = self
                .world
                .get::<crate::room_script_world::components::ScriptSubjectComponent>(entity)
                .is_some_and(|s| s.dead);
            let synced_vitals = self
                .world
                .get::<crate::room_script_world::components::ScriptVitalsComponent>(entity)
                .map(|sv| sv.vitals.clone());
            let Some(mut deployable) = self.world.get_mut::<RoomDeployable>(entity) else {
                continue;
            };
            let deployable = &mut *deployable;
            if let Some(sv) = synced_vitals {
                if sv.maximum() > 0.0 && deployable.vitals.is_none() {
                    deployable.vitals = Some(sv);
                }
            }
            if let (Some(effects), Some(encoder)) = (&deployable.armed_effects, &encoder) {
                if deployable.observer_baseline.is_none()
                    && tick.saturating_sub(deployable.spawned_tick) >= effects.ticks
                    && effects.enabled(deployable.component.as_ref().and_then(Component::snapshot))
                {
                    let snapshot = effects.snapshot(id);
                    if let Ok(payload) = encoder.full(&snapshot) {
                        deployable.observer_baseline =
                            Some(crate::script_snapshot_wire::StaticSceneBaseline {
                                snapshot,
                                payload,
                            });
                    }
                }
            }
            let wire_vitals = deployable.create_components.1;
            let health_update = deployable
                .vitals
                .as_mut()
                .and_then(|vitals| take_entity_health(id, vitals, wire_vitals));
            let is_expired = script_dead || deployable.is_expired(tick);
            self.events_mut().scripted_health.extend(health_update);
            if is_expired {
                expired.push(id);
            }
        }
        for id in expired {
            if self.remove_deployable_entity(id).is_some() {
                Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(id);
                self.events_mut().retired_enemies.push(id);
            }
        }
    }
}
