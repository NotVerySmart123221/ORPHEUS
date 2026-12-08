use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

use super::*;

#[derive(Clone, Eq, PartialEq)]
struct GraphStoreCacheKey {
    canonical: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

const MAX_CACHED_GRAPH_STORES: usize = 4;

fn graph_store_cache() -> &'static Mutex<Vec<(GraphStoreCacheKey, GraphStore)>> {
    static CACHE: OnceLock<Mutex<Vec<(GraphStoreCacheKey, GraphStore)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

impl GraphStore {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let cache_key = std::fs::canonicalize(path).ok().and_then(|canonical| {
            let meta = std::fs::metadata(&canonical).ok()?;
            Some(GraphStoreCacheKey {
                canonical,
                len: meta.len(),
                modified: meta.modified().ok(),
            })
        });
        if let Some(key) = &cache_key {
            let guard = graph_store_cache()
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            if let Some((_, store)) = guard.iter().find(|(k, _)| k == key) {
                return Ok(store.clone());
            }
        }
        let input = BufReader::new(File::open(path)?);
        let store = Self::from_gzip(input)?;
        if let Some(key) = cache_key {
            let mut guard = graph_store_cache()
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            if !guard.iter().any(|(k, _)| k == &key) {
                if guard.len() >= MAX_CACHED_GRAPH_STORES {
                    guard.remove(0);
                }
                guard.push((key, store.clone()));
            }
        }
        Ok(store)
    }

    pub fn from_gzip(input: impl io::BufRead) -> io::Result<Self> {
        let mut data = Vec::new();
        MultiGzDecoder::new(input)
            .take(MAX_GRAPH_BYTES + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > MAX_GRAPH_BYTES {
            return Err(invalid("state graph bundle exceeds the size limit"));
        }
        Self::from_json(&data)
    }

    pub fn from_json(data: &[u8]) -> io::Result<Self> {
        let bundle: Bundle = serde_json::from_slice(data).map_err(invalid)?;
        if bundle.version != 1 {
            return Err(invalid("unsupported state graph bundle version"));
        }
        let asset_categories = bundle
            .asset_categories
            .map(|records| {
                keyed_by_guid(records)?
                    .into_iter()
                    .map(|(asset, rows)| {
                        if asset == 0 {
                            return Err(invalid("zero asset in category metadata"));
                        }
                        let categories = rows
                            .into_iter()
                            .map(|row| {
                                let parse = |value: &str| {
                                    parse_guid(value)
                                        .filter(|guid| *guid != 0)
                                        .ok_or_else(|| invalid("invalid asset category identifier"))
                                };
                                Ok((parse(&row.kind)?, parse(&row.id)?))
                            })
                            .collect::<io::Result<BTreeSet<_>>>()?;
                        Ok((asset, categories))
                    })
                    .collect::<io::Result<BTreeMap<_, _>>>()
            })
            .transpose()?;
        let asset_textures = bundle
            .asset_textures
            .map(|rows| {
                keyed_by_guid(rows)?
                    .into_iter()
                    .map(|(action, texture)| {
                        if !is_communication_action(action) {
                            return Err(invalid(
                                "invalid communication action key in texture catalog",
                            ));
                        }
                        let texture = parse_guid(&texture)
                            .filter(|&id| id >> 48 == 0x0c00 && id != 0x0c00_0000_0000_0000)
                            .ok_or_else(|| invalid("invalid texture GUID in texture catalog"))?;
                        Ok((action, texture))
                    })
                    .collect::<io::Result<BTreeMap<_, _>>>()
            })
            .transpose()?;
        let mut authored_classes = BTreeMap::new();
        for AuthoredClass { class, behavior } in bundle.authored_classes {
            let valid_name = class.strip_prefix("authored.").is_some_and(|name| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            });
            if !valid_name {
                return Err(invalid(format!(
                    "class {class:?} must use an authored. name with letters, digits, underscores or hyphens"
                )));
            }
            if authored_classes.insert(class.clone(), behavior).is_some() {
                return Err(invalid(format!("duplicate authored class {class}")));
            }
        }
        let mut plain_classes = BTreeSet::new();
        for class in bundle.runtime_state_metadata.plain_classes {
            if !valid_runtime_class_name(&class) {
                return Err(invalid("invalid runtime plain state class name"));
            }
            if !plain_classes.insert(class) {
                return Err(invalid("duplicate runtime plain state class"));
            }
        }
        // The 104319 factory maps this class to the base state even in
        // version 1 bundles prepared before runtime annotations were available.
        plain_classes.insert("STU_F08E1453".into());
        let mut client_states = BTreeMap::<u32, BTreeMap<u16, RuntimeClientState>>::new();
        for row in bundle.runtime_state_metadata.client_states {
            let RuntimeClientState { graph, state, .. } = row;
            if !valid_runtime_class_name(&row.class) {
                return Err(invalid(format!(
                    "invalid runtime client state class in graph {graph} at slot {state}"
                )));
            }
            if client_states
                .entry(graph)
                .or_default()
                .insert(state, row)
                .is_some()
            {
                return Err(invalid(format!(
                    "duplicate runtime client state in graph {graph} at slot {state}"
                )));
            }
        }
        let mut graphs = BTreeMap::new();
        for mut graph in bundle.graphs {
            if !authored_classes.is_empty() {
                for node in &mut graph.nodes {
                    if let Some(behavior) = authored_classes.get(&node.class) {
                        behavior.apply(graph.index, node)?;
                    }
                }
            }
            graph.apply_runtime_state_metadata(
                &plain_classes,
                client_states.remove(&graph.index).unwrap_or_default(),
            )?;
            graph.compile()?;
            let index = graph.index;
            if graphs.insert(index, graph).is_some() {
                return Err(invalid(format!(
                    "bundle defines graph {index} more than once"
                )));
            }
        }
        if let Some((graph, _)) = client_states.first_key_value() {
            return Err(invalid(format!(
                "runtime client state references unknown graph {graph}"
            )));
        }
        for graph in graphs.values() {
            for node in &graph.nodes {
                if let Some((child, _)) = node
                    .target_child_binding()
                    .filter(|(child, _)| !graphs.contains_key(child))
                {
                    return Err(invalid(format!(
                        "track entities state in graph {} at node {} references missing child_graph {child}",
                        graph.index, node.pos
                    )));
                }
            }
        }
        for (body, definition) in bundle
            .bodies
            .iter()
            .chain(&bundle.entities)
            .chain(&bundle.junkenstein.entities)
        {
            for binding in &definition.server_graphs {
                let graph = binding.graph.ok_or_else(|| {
                    invalid(format!(
                        "body {body} declares a server root without a graph"
                    ))
                })?;
                if !graphs.contains_key(&graph) {
                    return Err(invalid(format!(
                        "body {body} declares missing server graph {graph}"
                    )));
                }
            }
        }
        let health_topic = EntryTopic::Host(HostEventKind::HealthApplied);
        for (body, definition) in bundle.entities.iter().chain(&bundle.junkenstein.entities) {
            if definition.authored_charge_graph.is_some() {
                return Err(invalid(format!(
                    "entity {body} cannot declare a player authored charge graph"
                )));
            }
            if definition.charge_compatibility.is_some() {
                return Err(invalid(format!(
                    "entity {body} cannot declare player charge compatibility"
                )));
            }
        }
        for (body, definition) in &bundle.bodies {
            if let Some(binding) = &definition.charge_compatibility {
                validate_charge_compatibility(body, definition, binding, &graphs)?;
            }
            let Some(graph) = definition.authored_charge_graph else {
                continue;
            };
            if definition.hero.as_deref().and_then(parse_guid).is_none() {
                return Err(invalid(format!(
                    "body {body} requires a hero to declare an authored charge graph"
                )));
            }
            let private_roots = definition
                .server_graphs
                .iter()
                .filter(|root| root.graph == Some(graph))
                .count();
            let public_root = definition
                .graphs
                .iter()
                .any(|root| root.graph == Some(graph))
                || definition.manager == Some(graph)
                || definition.weapons.contains(&Some(graph));
            if private_roots != 1 || public_root {
                return Err(invalid(format!(
                    "body {body} must mount authored charge graph {graph} once as a private server root"
                )));
            }
            if !graphs
                .get(&graph)
                .is_some_and(|graph| graph.entry_handlers.contains_key(&health_topic))
            {
                return Err(invalid(format!(
                    "authored charge graph {graph} for body {body} requires a server health_applied entry"
                )));
            }
        }
        let projected_message_topics = validate_projected_message_topics(
            bundle.runtime_state_metadata.projected_message_topics,
            &graphs,
        )?;
        let mut directed_numeric_messages = bundle.runtime_state_metadata.directed_numeric_messages;
        if directed_numeric_messages.is_empty()
            && graphs.values().any(|graph| {
                graph
                    .entry_handlers
                    .contains_key(&EntryTopic::Message(0x0240_0000_0000_00eb))
            })
            && graphs.values().any(|graph| {
                graph.nodes.iter().any(|node| {
                    !node.class.starts_with("STUStatescriptEntry")
                        && value_contains_guid(&node.fields, 0x0240_0000_0000_00eb)
                })
            })
        {
            // Retail 104319 directed ult-charge bonus message (`0x02400000000000EB`, parameter `0x0A4000000000002A`).
            directed_numeric_messages.push(RuntimeDirectedNumericMessage {
                topic: "0x02400000000000EB".into(),
                parameter: "0x0A4000000000002A".into(),
            });
        }
        compile_directed_numeric_messages(directed_numeric_messages, &mut graphs)?;
        let mut static_ray_profiles = keyed_by_guid(bundle.static_ray_profiles)?;
        if static_ray_profiles.is_empty()
            && graphs.values().any(|graph| {
                graph
                    .nodes
                    .iter()
                    .any(|node| value_contains_guid(&node.fields, 0x0690_0000_0000_002b))
            })
        {
            // Retail 104319 quick-melee / contact sweep collision profile (0x18 = world mover/static ray mask).
            static_ray_profiles.insert(0x0690_0000_0000_002b, 24);
        }
        if static_ray_profiles
            .iter()
            .any(|(guid, category)| guid >> 48 != 0x0690 || *category == 0)
        {
            return Err(invalid(
                "static ray profile requires a collision profile GUID and a nonzero category",
            ));
        }
        let view_sight_profiles = keyed_by_guid(bundle.view_sight_profiles)?;
        for (&guid, profile) in &view_sight_profiles {
            if guid >> 48 != 0x0690
                || profile.static_mask == 0
                || profile.samples.is_empty()
                || profile.samples.len() > 8
                || profile
                    .samples
                    .iter()
                    .any(|height| !(0.0..=1.0).contains(height))
            {
                return Err(invalid(format!("invalid view sight profile {guid:016X}")));
            }
        }
        let room_spatial_requirements = graphs
            .values()
            .flat_map(|graph| &graph.nodes)
            .filter(|node| node.runs_on_server())
            .map(|node| {
                let mut requirements = room_spatial_requirements(&node.fields);
                if node
                    .contact_volume_bindings()
                    .is_some_and(|(_, _, profile)| static_ray_profiles.contains_key(&profile))
                {
                    requirements.needs = requirements.needs.max(RoomSpatialNeeds::Queries);
                    requirements.actor_rays = true;
                }
                let view_track = node.view_track();
                requirements.actor_rays |= view_track
                    .as_ref()
                    .is_some_and(|track| track.profile.is_some());
                if node.class == "STU_4BBC5D09"
                    || node.declares_health_change_action()
                    || node.declares_room_message_action()
                    || node.declares_room_cue_action()
                    || node.directed_numeric_parameter().is_some()
                    || node.tracks_room_actor_identity()
                    || node.contact_effect_resource().is_some()
                    || view_track.is_some()
                    || node.class == "STU_861D9015"
                {
                    requirements.needs = requirements.needs.max(RoomSpatialNeeds::Queries);
                }
                requirements
            })
            .fold(
                RoomSpatialRequirements::default(),
                RoomSpatialRequirements::merge,
            );
        let uses_host_health_events = graphs
            .values()
            .any(|graph| graph.entry_handlers.contains_key(&health_topic));
        let bodies = keyed_by_guid(bundle.bodies)?;
        let mut entities = keyed_by_guid(bundle.entities)?;
        let references_multikill_exclusion_tag = graphs.values().any(|graph| {
            graph
                .nodes
                .iter()
                .any(|node| node.fields.to_string().contains("0x0D6000000000031D"))
        });
        if references_multikill_exclusion_tag
            && !entities.contains_key(&0x0400_0000_0000_14a9)
            && !bodies.contains_key(&0x0400_0000_0000_14a9)
        {
            // Retail 104319 Practice Range excluded body (`0x04000000000014A9`) carries
            // multikill exclusion target tag `0x0D6000000000031D`.
            let mut target_tags = BTreeSet::new();
            target_tags.insert(0x0d60_0000_0000_031d);
            entities.insert(
                0x0400_0000_0000_14a9,
                Body {
                    hero: None,
                    name: "entity 14A9".into(),
                    graphs: Vec::new(),
                    server_graphs: Vec::new(),
                    authored_charge_graph: None,
                    charge_compatibility: None,
                    manager: None,
                    weapons: Vec::new(),
                    ai_weapon_buttons: Map::new(),
                    ai_association: None,
                    ai_weapon_identifiers: Map::new(),
                    component92_present: Some(false),
                    target_tags: Some(target_tags),
                    components: BTreeSet::new(),
                    character_mover: false,
                    raycast_receiver: None,
                    model_hardpoints: BTreeMap::new(),
                },
            );
        }
        let persistent_projectiles = keyed_by_guid(bundle.persistent_projectiles)?;
        let projectile_fields = keyed_by_guid(bundle.projectile_fields)?;
        for (&definition, profile) in &projectile_fields {
            let (duration, radius, valid) = match *profile {
                ProjectileField::Reveal {
                    duration,
                    radius,
                    effect,
                } => (duration, radius, effect >> 48 == 0x04A0),
                ProjectileField::Travel {
                    duration,
                    radius,
                    entity,
                    graph,
                    speed,
                    segments,
                    spacing,
                    core_scale,
                    forward_gate,
                    core_damage,
                    outer_damage,
                } => (
                    duration,
                    radius,
                    persistent_projectiles.contains_key(&entity)
                        && graphs.contains_key(&graph)
                        && (1..=32).contains(&segments)
                        && (0.0..=1.0).contains(&core_scale)
                        && forward_gate.is_finite()
                        && forward_gate >= 0.0
                        && [speed, spacing, core_damage, outer_damage]
                            .into_iter()
                            .all(|n| n.is_finite() && n > 0.0),
                ),
            };
            if !persistent_projectiles.contains_key(&definition)
                || !valid
                || !(0.0..=60.0).contains(&duration)
                || duration == 0.0
                || !radius.is_finite()
                || radius <= 0.0
            {
                return Err(invalid(format!(
                    "invalid projectile field for {definition:#018x}"
                )));
            }
        }
        Ok(Self(Arc::new(GraphStoreInner {
            graphs,
            asset_categories,
            asset_textures,
            view_sight_profiles,
            projected_message_topics,
            room_spatial_needs: room_spatial_requirements.needs,
            uses_spatial_actor_rays: room_spatial_requirements.actor_rays,
            uses_host_health_events,
            bodies,
            entities,
            entity_mirror_components: keyed_by_guid(bundle.entity_mirror_components)?
                .into_iter()
                .map(|(guid, [tag, health])| (guid, (tag, health)))
                .collect(),
            persistent_projectiles,
            projectile_fields,
            mode_variables: keyed_by_guid(bundle.mode_variables)?
                .into_iter()
                .map(|(guid, values)| {
                    let values = values
                        .into_iter()
                        .map(|(var, value)| Ok((var, mode_value(&value)?)))
                        .collect::<io::Result<_>>()?;
                    Ok((guid, values))
                })
                .collect::<io::Result<_>>()?,
            mode_scripts: keyed_by_guid(bundle.mode_scripts)?,
            mode_rulesets: bundle.mode_rulesets,
            hero_ruleset_defaults: bundle.hero_ruleset_defaults,
            static_ray_profiles,
            enemies: bundle.junkenstein.validate()?,
            missing: bundle.missing,
        })))
    }

    /// Authored category pairs are keyed by the complete asset and identifier IDs.
    pub(crate) fn asset_has_category(&self, asset: u64, kind: u64, id: u64) -> Option<bool> {
        self.asset_categories.as_ref().map(|categories| {
            categories
                .get(&asset)
                .is_some_and(|pairs| pairs.contains(&(kind, id)))
        })
    }

    /// A configured lookup returns a typed miss when the action has no texture.
    pub fn asset_texture(&self, action: u64) -> Option<u64> {
        self.asset_textures
            .as_ref()
            .map(|textures| textures.get(&action).copied().unwrap_or(0))
    }

    pub(crate) fn view_sight_profile(
        &self,
        guid: u64,
    ) -> Option<&crate::script_init::ViewSightProfile> {
        self.view_sight_profiles.get(&guid)
    }

    pub fn has_asset_category_data(&self) -> bool {
        self.asset_categories
            .as_ref()
            .is_some_and(|rows| !rows.is_empty())
    }

    pub fn has_asset_category_entry(&self, asset: u64) -> bool {
        self.asset_categories
            .as_ref()
            .is_some_and(|rows| rows.contains_key(&asset))
    }

    /// Whether any server graph uses the room's living body snapshot.
    pub fn uses_room_spatial_frame(&self) -> bool {
        self.room_spatial_needs != RoomSpatialNeeds::None
    }

    pub fn static_ray_category(&self, profile: u64) -> Option<u16> {
        self.static_ray_profiles.get(&profile).copied()
    }

    /// The most detailed room data requested by any server graph.
    pub fn room_spatial_needs(&self) -> RoomSpatialNeeds {
        self.room_spatial_needs
    }

    /// Whether a server operand needs frozen actor collision shapes.
    pub fn uses_spatial_actor_rays(&self) -> bool {
        self.uses_spatial_actor_rays
    }

    /// Whether this bundle explicitly subscribes to a host health event.
    pub fn uses_host_health_events(&self) -> bool {
        self.uses_host_health_events
    }

    pub fn graph(&self, index: u32) -> Option<&Graph> {
        self.graphs.get(&index)
    }

    pub fn graphs(&self) -> impl Iterator<Item = &Graph> {
        self.graphs.values()
    }

    pub fn find_graph(&self, predicate: impl Fn(&Graph) -> bool) -> Option<&Graph> {
        self.graphs.values().find(|graph| predicate(graph))
    }

    /// Discover the Deadeye target status graph (reapply message + ChaseVar + sync vars 0x01DC & 0x009A).
    pub fn deadeye_target_graph(&self, reapply_message: u64) -> Option<u32> {
        self.graphs
            .values()
            .find(|graph| {
                graph
                    .entry_handlers
                    .contains_key(&EntryTopic::Message(reapply_message))
                    && graph.sync_vars.iter().any(|var| var.0 == Some(0x01dc))
                    && graph.sync_vars.iter().any(|var| var.0 == Some(0x009a))
                    && graph
                        .nodes
                        .iter()
                        .any(|node| node.class == "STUStatescriptStateChaseVar")
            })
            .map(|graph| graph.index)
    }

    /// Discover the Witch staff healing status graph structurally (fallback when StatusScriptsCatalog is absent).
    pub fn witch_staff_status_graph(&self) -> Option<u32> {
        self.graphs
            .values()
            .find(|graph| {
                graph.sync_vars.iter().any(|var| var.0 == Some(1606))
                    && graph.sync_vars.iter().any(|var| var.0 == Some(1900))
                    && graph
                        .nodes
                        .iter()
                        .any(|node| node.class == "STUStatescriptStateModifyHealth")
            })
            .or_else(|| {
                self.graphs.values().find(|graph| {
                    graph
                        .nodes
                        .iter()
                        .any(|node| node.class == "STUStatescriptStateModifyHealth")
                        && graph
                            .nodes
                            .iter()
                            .all(|node| node.class != "STUStatescriptStateHealthPool")
                })
            })
            .map(|graph| graph.index)
    }

    /// Discover the shared body health-pool graph (defines schema entries 199/221/1736 and HealthPool states).
    pub fn common_body_health_graph(&self) -> Option<u32> {
        let has_pool_schema = |graph: &Graph| {
            let Some(entries) = graph
                .fields
                .get("m_publicSchema")
                .and_then(|schema| schema.get("m_entries"))
                .and_then(Value::as_array)
            else {
                return false;
            };
            [
                0x0d80_0000_0000_00c7_u64,
                0x0d80_0000_0000_00dd,
                0x0d80_0000_0000_06c8,
            ]
            .into_iter()
            .all(|expected| {
                entries
                    .iter()
                    .any(|row| row.get("m_0D09D2D9").and_then(asset_guid) == Some(expected))
            })
        };
        self.graphs
            .values()
            .find(|graph| {
                has_pool_schema(graph)
                    && graph
                        .nodes
                        .iter()
                        .filter(|node| node.class == "STUStatescriptStateHealthPool")
                        .count()
                        >= 3
            })
            .or_else(|| self.graphs.values().find(|graph| has_pool_schema(graph)))
            .or_else(|| {
                self.graphs.values().find(|graph| {
                    graph
                        .nodes
                        .iter()
                        .any(|node| node.class == "STUStatescriptStateHealthPool")
                })
            })
            .or_else(|| {
                (self.graphs.len() == 1)
                    .then(|| {
                        self.graphs
                            .values()
                            .find(|graph| graph.fields.get("m_publicSchema").is_some())
                    })
                    .flatten()
            })
            .map(|graph| graph.index)
    }

    /// Whether `graph` is a shared base graph mounted on at least two playable hero bodies.
    pub fn is_shared_hero_base_graph(&self, graph: u32) -> bool {
        self.bodies
            .values()
            .filter(|body| {
                body.hero.is_some() && body.graphs.iter().any(|root| root.graph == Some(graph))
            })
            .take(2)
            .count()
            >= 2
    }

    /// CASC-derived `.003` Mirror component presence `(STUTargetTagComponent #26, STUHealthComponent #51)`.
    pub fn entity_mirror_components(&self, definition: u64) -> Option<(bool, bool)> {
        self.entity_mirror_components.get(&definition).copied()
    }

    pub(crate) fn is_projected_message_topic(&self, id: u64) -> bool {
        self.projected_message_topics.contains(&id)
    }

    /// Whether any loaded graph declares a server-executed receiver for `topic`.
    pub fn has_server_message_receiver(&self, topic: u64) -> bool {
        self.graphs.values().any(|graph| {
            graph.nodes.iter().any(|node| {
                node.runs_on_server()
                    && matches!(
                        node.class.as_str(),
                        "STUStatescriptEntryGameMessage" | "STUStatescriptStateGameMessageEntry"
                    )
                    && node.game_message_id() == Some(topic)
            })
        })
    }

    /// Whether the graph exists and every node in it executes only on the client.
    pub fn is_client_only_graph(&self, index: u32) -> bool {
        self.graphs.get(&index).is_some_and(|graph| {
            !graph.nodes.is_empty() && graph.nodes.iter().all(|n| !n.runs_on_server())
        })
    }

    /// Inspect local graph structure on demand. Unresolved null links and links
    /// to declared containers are valid and do not appear in this report;
    /// state-group `{"item":N}` references must name a declared container.
    pub fn dangling_links(&self) -> impl Iterator<Item = DanglingLink> + '_ {
        self.graphs.values().flat_map(Graph::dangling_links)
    }

    pub fn graph_indexes(&self) -> impl Iterator<Item = u32> + '_ {
        self.graphs.keys().copied()
    }

    pub fn bodies(&self) -> &BTreeMap<u64, Body> {
        &self.bodies
    }

    pub fn hero_gameplay_entity(&self, hero: u64) -> Option<u64> {
        let mut bodies = self
            .bodies
            .iter()
            .filter(|(_, body)| body.hero.as_deref().and_then(parse_guid) == Some(hero));
        match (bodies.next(), bodies.next()) {
            (Some((&guid, _)), None) => Some(guid),
            _ => None,
        }
    }

    pub fn bone_reference_point(
        &self,
        body: u64,
        skin: u64,
        bone: u64,
        local: [f64; 3],
    ) -> Option<[f64; 3]> {
        self.bodies
            .get(&body)
            .or_else(|| self.entities.get(&body))?
            .model_hardpoints
            .get(&skin)?
            .bone_reference_point(bone, local)
    }

    pub fn entity_body(&self, guid: u64) -> Option<&Body> {
        self.entities.get(&guid)
    }

    pub fn raycast_receiver(&self, guid: u64) -> Option<&RaycastReceiver> {
        self.bodies
            .get(&guid)
            .or_else(|| self.entities.get(&guid))
            .and_then(|body| body.raycast_receiver.as_ref())
            .or_else(|| {
                self.persistent_projectiles
                    .get(&guid)?
                    .raycast_receiver
                    .as_ref()
            })
    }

    pub fn projectile_field(&self, guid: u64) -> Option<ProjectileField> {
        self.projectile_fields.get(&guid).copied()
    }

    pub fn persistent_projectile(&self, guid: u64) -> Option<&ProjectileDefinition> {
        self.persistent_projectiles.get(&guid)
    }

    /// Extract the authored `0x0120...` contact-set index from a body or entity's graph schema entries (`0x0D800000000002A3`).
    pub fn body_contact_set(&self, body_guid: u64) -> Option<u16> {
        let body = self
            .bodies
            .get(&body_guid)
            .or_else(|| self.entities.get(&body_guid))?;
        for binding in body.graphs.iter().chain(body.server_graphs.iter()) {
            let Some(entries) = &binding.sync else {
                continue;
            };
            for entry in entries {
                if entry.get("m_0D09D2D9").and_then(Value::as_str) != Some("0x0D800000000002A3") {
                    continue;
                }
                let Some(val) = entry.get("m_value") else {
                    continue;
                };
                if val.get("$").and_then(Value::as_str) != Some("STUConfigVarContactSet") {
                    continue;
                }
                if let Some(guid) = val
                    .get("m_contactSet")
                    .and_then(Value::as_str)
                    .and_then(parse_guid)
                {
                    let index = (guid & 0xffff) as u16;
                    if index != 0 {
                        return Some(index);
                    }
                }
            }
        }
        None
    }

    pub fn body_contact_sets(&self) -> BTreeMap<u64, u16> {
        self.bodies
            .keys()
            .chain(self.entities.keys())
            .copied()
            .filter_map(|guid| self.body_contact_set(guid).map(|cs| (guid, cs)))
            .collect()
    }

    pub fn enemy_pair(&self, hero: u64) -> Option<EnemyPair> {
        self.enemies
            .pairs
            .get(&format!("0x{hero:016X}"))
            .map(|pair| EnemyPair {
                body: parse_guid(&pair.body).expect("validated enemy body"),
                controller: parse_guid(&pair.controller).expect("validated enemy controller"),
            })
    }

    pub fn enemy_body(&self, definition: u64) -> Option<&Body> {
        self.enemies.entities.get(&format!("0x{definition:016X}"))
    }

    pub fn mode_variables(&self, mode: u64) -> Option<&BTreeMap<u32, ModeValue>> {
        self.mode_variables.get(&mode)
    }

    /// Authored per-body overrides take precedence over mode defaults,
    /// falling back to global `.0C6` hero schema defaults when a mode has no entry.
    pub fn mode_ruleset_value(
        &self,
        mode: u64,
        body: u64,
        id: u32,
    ) -> Option<crate::script_wire::Value> {
        self.mode_rulesets
            .value(mode, body, id)
            .or_else(|| self.hero_ruleset_defaults.value(body, id))
            .map(rule_value)
    }

    /// Returns `None` when this mode has no authored engine setting table.
    pub fn mode_engine_setting(&self, mode: u64, key: u32) -> Option<EngineSetting> {
        Some(
            self.mode_rulesets
                .engine_settings(mode)?
                .get(&key)
                .copied()
                .map_or(EngineSetting::Missing, |value| {
                    EngineSetting::Present(rule_value(value))
                }),
        )
    }

    pub fn mode_scripts(&self, mode: u64) -> Option<&ModeScripts> {
        self.mode_scripts.get(&mode)
    }

    pub fn missing(&self) -> &[u32] {
        &self.missing
    }
}

pub(in crate::script_graph) fn rule_value(value: RuleValue) -> crate::script_wire::Value {
    use crate::script_wire::Value;
    match value {
        RuleValue::Null => Value::Null,
        RuleValue::Bool(value) => Value::Bool(value),
        RuleValue::Integer(value) => Value::Integer(value),
        RuleValue::Float(value) => Value::Float(value),
        RuleValue::Asset(value) => Value::Asset(value),
    }
}

pub(crate) fn message_parameter_id(config: &Value) -> u32 {
    config
        .get("m_B5051BCE")
        .and_then(asset_guid)
        .map_or(0, |guid| u32::from(guid as u16))
}

pub fn target_tag_guid(value: &Value) -> Option<u64> {
    asset_guid(value).filter(|guid| (guid >> 48) & 0xfff == TARGET_TAG_TYPE)
}

pub(in crate::script_graph) fn body_target_tags<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> Result<Option<BTreeSet<u64>>, D::Error> {
    Option::<Vec<Value>>::deserialize(decoder)?
        .map(|tags| {
            tags.iter()
                .map(|tag| {
                    target_tag_guid(tag)
                        .or_else(|| {
                            tag.as_u64()
                                .filter(|guid| (guid >> 48) & 0xfff == TARGET_TAG_TYPE)
                        })
                        .ok_or_else(|| {
                            serde::de::Error::custom("body target tag must be a packed .06C GUID")
                        })
                })
                .collect()
        })
        .transpose()
}

pub(in crate::script_graph) type ModelHardpointsBySkin = BTreeMap<u64, Arc<ModelHardpoints>>;

#[derive(Debug, Default)]
pub struct ModelHardpoints {
    pub(super) ids: Arc<BTreeSet<u64>>,
    reference_positions: Option<BTreeMap<u64, [f64; 3]>>,
    reference_frames: BTreeMap<u64, [f64; 16]>,
    reference_bones: BTreeMap<u32, [f64; 16]>,
}

impl ModelHardpoints {
    pub fn contains(&self, id: &u64) -> bool {
        self.ids.contains(id)
    }

    /// Model-space position after applying the bone hierarchy in its reference pose.
    pub fn reference_position(&self, id: u64) -> Option<[f64; 3]> {
        self.reference_positions.as_ref()?.get(&id).copied()
    }

    /// Full hardpoint basis and translation after the authored local transform
    /// and the selected model skeleton have been composed in the reference pose.
    pub fn reference_frame(&self, id: u64) -> Option<[f64; 16]> {
        self.reference_frames.get(&id).copied()
    }

    pub fn has_reference_positions(&self) -> bool {
        self.reference_positions.is_some()
    }

    /// Transform a bone-local point into reference-pose model space, in metres.
    /// The model skeleton stores the 32-bit index of each .088 bone, as read
    /// by TankLib's teResourceGUID.Index. Locale, region and platform bits
    /// belong to the resource GUID and do not participate in the skeleton index.
    pub fn bone_reference_point(&self, bone: u64, local: [f64; 3]) -> Option<[f64; 3]> {
        if bone >> 48 != 0x0880 || !local.iter().all(|v| v.is_finite()) {
            return None;
        }
        let m = self.reference_bones.get(&(bone as u32))?;
        let [x, y, z] = local;
        let point: [f64; 3] =
            std::array::from_fn(|i| x * m[i] + y * m[4 + i] + z * m[8 + i] + m[12 + i]);
        point.iter().all(|v| v.is_finite()).then_some(point)
    }
}

pub(in crate::script_graph) fn body_model_hardpoints<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> Result<ModelHardpointsBySkin, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ModelEntry {
        skin: Value,
        hardpoints: Vec<Value>,
        #[serde(default)]
        reference_positions: Option<BTreeMap<String, [f64; 3]>>,
        #[serde(default)]
        reference_frames: BTreeMap<String, [f64; 16]>,
        #[serde(default)]
        reference_bones: Vec<(u32, [f64; 16])>,
    }

    let mut by_skin = BTreeMap::new();
    for entry in Vec::<ModelEntry>::deserialize(decoder)? {
        let skin = asset_guid(&entry.skin)
            .ok_or_else(|| serde::de::Error::custom("model skin must be a canonical GUID"))?;
        let hardpoints = entry
            .hardpoints
            .iter()
            .map(|value| {
                asset_guid(value)
                    .filter(|guid| guid >> 48 == 0x0dc0 && (guid & 0x0000_ffff_ffff_ffff) != 0)
                    .ok_or_else(|| {
                        serde::de::Error::custom("model hardpoint must be a nonzero .0DC GUID")
                    })
            })
            .collect::<Result<BTreeSet<_>, D::Error>>()?;
        let reference_positions = entry
            .reference_positions
            .map(|entries| -> Result<_, D::Error> {
                let mut positions = BTreeMap::new();
                for (key, position) in entries {
                    let id = asset_guid(&Value::String(key))
                        .filter(|id| hardpoints.contains(id))
                        .ok_or_else(|| {
                            serde::de::Error::custom(
                                "reference position names an unknown hardpoint",
                            )
                        })?;
                    if !position.iter().all(|axis| axis.is_finite())
                        || positions.insert(id, position).is_some()
                    {
                        return Err(serde::de::Error::custom(
                            "invalid or repeated hardpoint position",
                        ));
                    }
                }
                Ok(positions)
            })
            .transpose()?;
        let mut reference_frames = BTreeMap::new();
        for (key, matrix) in entry.reference_frames {
            let id = asset_guid(&Value::String(key))
                .filter(|id| hardpoints.contains(id))
                .ok_or_else(|| {
                    serde::de::Error::custom("reference frame names an unknown hardpoint")
                })?;
            if !matrix.iter().all(|v| v.is_finite())
                || [matrix[3], matrix[7], matrix[11], matrix[15]] != [0.0, 0.0, 0.0, 1.0]
                || reference_positions.as_ref().and_then(|p| p.get(&id))
                    != Some(&[matrix[12], matrix[13], matrix[14]])
                || reference_frames.insert(id, matrix).is_some()
            {
                return Err(serde::de::Error::custom(
                    "invalid or repeated hardpoint reference frame",
                ));
            }
        }
        let mut reference_bones = BTreeMap::new();
        for (id, matrix) in entry.reference_bones {
            if !matrix.iter().all(|v| v.is_finite())
                || [matrix[3], matrix[7], matrix[11], matrix[15]] != [0.0, 0.0, 0.0, 1.0]
                || reference_bones.insert(id, matrix).is_some()
            {
                return Err(serde::de::Error::custom(
                    "invalid or repeated reference bone transform",
                ));
            }
        }
        let geometry = ModelHardpoints {
            ids: Arc::new(hardpoints),
            reference_positions,
            reference_frames,
            reference_bones,
        };
        if by_skin.insert(skin, Arc::new(geometry)).is_some() {
            return Err(serde::de::Error::custom("duplicate model skin"));
        }
    }
    Ok(by_skin)
}

pub fn field_at<'a>(fields: &'a Value, path: &str) -> Option<&'a Value> {
    let mut value = fields;
    for part in path.split('.') {
        let (name, mut indexes) = part.split_at(part.find('[').unwrap_or(part.len()));
        if name.is_empty() || !name.chars().all(|ch| ch == '_' || ch.is_alphanumeric()) {
            return None;
        }
        value = value.get(name)?;
        while !indexes.is_empty() {
            let (index, tail) = indexes.strip_prefix('[')?.split_once(']')?;
            if index.is_empty() || !index.bytes().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            value = value.get(index.parse::<usize>().ok()?)?;
            indexes = tail;
        }
    }
    Some(value)
}

/// Collects every exact `{"item":N}` object (a state-group box reference) in
/// a node's fields, keyed by its field path.
pub(in crate::script_graph) fn collect_item_refs(
    value: &Value,
    path: &str,
    out: &mut Vec<(String, u16)>,
) {
    match value {
        Value::Object(fields)
            if fields.len() == 1
                && fields
                    .get("item")
                    .and_then(Value::as_u64)
                    .and_then(|value| u16::try_from(value).ok())
                    .is_some() =>
        {
            out.push((
                path.to_owned(),
                u16::try_from(fields["item"].as_u64().unwrap_or_default()).unwrap_or_default(),
            ));
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                let name = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                collect_item_refs(item, &name, out);
            }
        }
        Value::Array(values) => {
            for (index, item) in values.iter().enumerate() {
                collect_item_refs(item, &format!("{path}[{index}]"), out);
            }
        }
        _ => {}
    }
}

pub(in crate::script_graph) fn collect_plugs<'a>(
    value: &'a Value,
    path: &str,
    out: &mut BTreeMap<String, &'a Value>,
) {
    match value {
        Value::Object(fields) if fields.contains_key("$") && fields.contains_key("links") => {
            out.insert(path.to_owned(), value);
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                if key != "$" {
                    let name = if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    collect_plugs(item, &name, out);
                }
            }
        }
        Value::Array(values) => {
            for (index, item) in values.iter().enumerate() {
                collect_plugs(item, &format!("{path}[{index}]"), out);
            }
        }
        _ => {}
    }
}

pub(in crate::script_graph) fn collect_graphs(value: &Value, out: &mut BTreeSet<u64>) {
    match value {
        Value::Object(fields) => {
            for field in fields.values() {
                collect_graphs(field, out);
            }
        }
        Value::Array(values) => {
            for item in values {
                collect_graphs(item, out);
            }
        }
        _ => {
            if let Some(guid) = asset_guid(value).filter(|guid| guid >> 48 == GRAPH_TYPE) {
                out.insert(guid & 0x0000_ffff_ffff_ffff);
            }
        }
    }
}

pub(crate) fn is_communication_action(guid: u64) -> bool {
    guid & !u64::from(u32::MAX) == 0x0a90_0000_0000_0000 && guid as u32 != 0
}

pub(in crate::script_graph) fn keyed_by_guid<T>(
    records: BTreeMap<String, T>,
) -> io::Result<BTreeMap<u64, T>> {
    records
        .into_iter()
        .map(|(key, value)| {
            let hex = key.strip_prefix("0x").unwrap_or(&key);
            let guid = u64::from_str_radix(hex, 16).map_err(invalid)?;
            Ok((guid, value))
        })
        .collect()
}

pub(in crate::script_graph) fn mode_value(value: &Value) -> io::Result<ModeValue> {
    if let Some(value) = value.as_bool() {
        return Ok(ModeValue::Bool(value));
    }
    if let Some(value) = value.as_i64() {
        return Ok(ModeValue::Integer(value));
    }
    asset_guid(value)
        .map(ModeValue::Asset)
        .ok_or_else(|| invalid("unsupported mode variable"))
}

pub(in crate::script_graph) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

pub(in crate::script_graph) fn node_flag<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> Result<bool, D::Error> {
    Value::deserialize(decoder).map(|value| truthy(&value))
}

impl Graph {
    pub fn has_message_entry(&self, topic: u64) -> bool {
        self.entry_handlers
            .contains_key(&EntryTopic::Message(topic))
    }
}

pub(in crate::script_graph) fn value_contains_guid(value: &Value, expected: u64) -> bool {
    match value {
        Value::Object(fields) => fields
            .values()
            .any(|field| value_contains_guid(field, expected)),
        Value::Array(values) => values
            .iter()
            .any(|item| value_contains_guid(item, expected)),
        _ => asset_guid(value) == Some(expected),
    }
}

pub(in crate::script_graph) fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}
