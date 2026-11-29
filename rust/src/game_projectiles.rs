//! Predicted projectile leases and owner delivery for build 104319.
//!
//! Ported from ow174/game/projectiles.py. A report comes from the exact
//! datagram that carried an owner frame. Cumulative script acknowledgements
//! alone do not confirm a projectile.

pub(crate) use crate::script_expr::authored_number;

use std::{collections::HashSet, io};

use indexmap::IndexMap;
use serde_json::Value as Json;

use crate::{
    game_clock::MAX_LEASE_FRAME,
    projectile_wire,
    script_expr::EvalError,
    script_graph::{GraphStore, Node, asset_guid},
    script_init::{ShotEvent, Snapshot},
    script_wire::Value,
    world::{EntityUpdate, LeaseBlock, Operation},
};

const LEASE_FIRST: u32 = 0x0010_0000;
const LEASE_SPAN: u32 = 1 << 22;
const LEASE_WINDOWS: u32 = 2;
const DEFINITIONS_PER_BODY: usize = 4;
const PREDICTED_ID: u32 = 0xa000_0000;
const ID_LIMIT: u32 = 0x2000_0000;
const REPORT_WINDOW: u32 = 64;
const UNREPORTED_TICKS: u32 = 32;
const IMPACT_RELEASE_MARGIN: u32 = 2;
const RELEASE_MARGIN: u32 = 6;
const RELEASE_AHEAD: u32 = 4096;
pub(crate) const DELIVERY_GRACE: u32 = 64;
const MAX_PROJECTILES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ImpactSpawn {
    pub definition: u64,
    pub on_spawn_graph: Option<u64>,
}

impl ImpactSpawn {
    pub(crate) fn scripted_handoff(
        self,
        graphs: &GraphStore,
    ) -> Option<crate::game_combat::impact_mine::ActorSpawn> {
        let script = crate::script_graph::graph_asset_index(self.on_spawn_graph?)?;
        let contract = crate::game_combat::impact_mine::MineContract::from_actor(
            graphs,
            self.definition,
            script,
        )
        .ok()?;
        Some(crate::game_combat::impact_mine::ActorSpawn {
            definition: self.definition,
            script,
            contract,
        })
    }

    /// Read the entity resource and optional script on the landed actor.
    pub(crate) fn from_volley(
        node: &Node,
        mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        let Some(config) = node.field("m_49CBA3BC").filter(|value| !value.is_null()) else {
            return Ok(None);
        };
        if config["$"] != "STU_78BF9026" {
            return Err(EvalError::UnsupportedConfig(
                "projectile impact spawn class".into(),
            ));
        }
        let resource = |value, kind, name| match value {
            Value::Asset(asset) if asset >> 48 == kind && asset & 0x0000_ffff_ffff_ffff != 0 => {
                Ok(asset)
            }
            _ => Err(EvalError::MalformedConfig(name)),
        };
        let definition = resource(
            evaluate(&config["m_entityDefinition"])?,
            0x0400,
            "projectile impact entity",
        )?;
        let on_spawn_graph = config
            .get("m_410BF8BD")
            .filter(|value| !value.is_null())
            .map(|graph| resource(evaluate(graph)?, 0x0580, "projectile impact script"))
            .transpose()?;
        Ok(Some(Self {
            definition,
            on_spawn_graph,
        }))
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProjectileLeases {
    blocks: Vec<LeaseBlock>,
}

impl ProjectileLeases {
    pub fn new(
        slot: u8,
        frame: u32,
        definitions: impl IntoIterator<Item = u64>,
    ) -> io::Result<Self> {
        if frame > MAX_LEASE_FRAME {
            return Err(invalid("projectile leases cannot cross the command epoch"));
        }
        let mut blocks = Vec::new();
        let start = frame - frame % LEASE_SPAN;
        for definition in definitions {
            if blocks.len() == DEFINITIONS_PER_BODY * LEASE_WINDOWS as usize {
                break;
            }
            if definition == 0
                || blocks
                    .iter()
                    .any(|block: &LeaseBlock| block.definition == definition)
            {
                continue;
            }
            let index = blocks.len() / LEASE_WINDOWS as usize;
            let body = u32::from(slot) * DEFINITIONS_PER_BODY as u32 + index as u32;
            let first_id = LEASE_FIRST + body * LEASE_SPAN;
            if first_id > ID_LIMIT - LEASE_SPAN {
                return Err(invalid("projectile leases exceed the body slot range"));
            }
            for window in 0..LEASE_WINDOWS {
                let start = start + window * LEASE_SPAN;
                blocks.push(LeaseBlock {
                    definition,
                    start,
                    stop: start + LEASE_SPAN,
                    first_id,
                    per_frame: 1,
                });
            }
        }
        Ok(Self { blocks })
    }

    /// Inspect authored volley candidates in instance, state and field order.
    /// A conditional projectile field can name several predicted definitions.
    pub fn from_authored(
        graphs: &GraphStore,
        snapshot: &Snapshot,
        slot: u8,
        frame: u32,
        mut evaluate: impl FnMut(u16, u16, &Json) -> Result<Value, EvalError>,
    ) -> io::Result<Self> {
        let mut definitions = Vec::new();
        let mut visited_graphs = HashSet::new();
        let mut subgraph_queue = Vec::new();
        for (&instance, state) in &snapshot.instances {
            visited_graphs.insert(state.graph);
            let graph = graphs
                .graph(state.graph)
                .ok_or_else(|| invalid("missing volley graph"))?;
            for raw in 0..graph.states.len() {
                let Some(node) = graph.state(raw) else {
                    continue;
                };
                if node.class != "STUStatescriptStateWeaponVolley" || !local_prediction(node) {
                    continue;
                }
                let raw = u16::try_from(raw).map_err(io::Error::other)?;
                if predicted_sync(node, |config| evaluate(instance, raw, config))
                    .map_err(io::Error::other)?
                {
                    if let Some(field) = node.field("m_projectileEntity") {
                        projectile_definitions(field, &mut definitions);
                    }
                }
            }
            collect_subgraph_indices(graph, &mut visited_graphs, &mut subgraph_queue);
        }
        // Also collect locally-predicted projectile definitions from lazily mounted
        // hero subgraphs (e.g. Echo Sticky Bombs, Ashe Dynamite/B.O.B., Roadhog RMB)
        // so their leases exist when the ability activates mid-life.
        while let Some(gid) = subgraph_queue.pop() {
            let Some(graph) = graphs.graph(gid) else {
                continue;
            };
            for raw in 0..graph.states.len() {
                let Some(node) = graph.state(raw) else {
                    continue;
                };
                if node.class == "STUStatescriptStateWeaponVolley" && local_prediction(node) {
                    if let Some(field) = node.field("m_projectileEntity") {
                        projectile_definitions(field, &mut definitions);
                    }
                }
            }
            collect_subgraph_indices(graph, &mut visited_graphs, &mut subgraph_queue);
        }
        Self::new(slot, frame, definitions)
    }

    pub fn blocks(&self) -> &[LeaseBlock] {
        &self.blocks
    }

    pub fn entity(&self, definition: u64, frame: u32, index: u8) -> Option<u32> {
        let block = self.blocks.iter().find(|block| {
            block.definition == definition
                && (block.start..block.stop).contains(&frame)
                && index < block.per_frame
        })?;
        Some(
            PREDICTED_ID
                | (block.first_id
                    + (frame - block.start) * u32::from(block.per_frame)
                    + u32::from(index)),
        )
    }
}

pub(crate) fn local_prediction(node: &Node) -> bool {
    node.field("m_45271E8C").is_some_and(|value| {
        value
            .as_bool()
            .unwrap_or_else(|| value.as_i64().is_some_and(|value| value != 0))
    })
}

pub fn predicted_sync(
    node: &Node,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<bool, EvalError> {
    let mut field = |name, default| authored_number(node.field(name), default, &mut evaluate);
    let explicit = field("m_5E4A4E85", 0.0)? as i64;
    if explicit != 0 {
        return Ok(explicit == 1);
    }
    if field("m_A17BE89B", 1.0)? >= 2.0 && field("m_numShotsPerSecond", 0.0)? >= 5.5 {
        return Ok(false);
    }
    Ok(field("m_projectileLifetime", 0.0)? >= 1.19e-5
        && field("m_numProjectilesPerShot", 1.0)? <= 7.0)
}

fn collect_subgraph_indices(
    graph: &crate::script_graph::Graph,
    visited: &mut HashSet<u32>,
    queue: &mut Vec<u32>,
) {
    fn scan(value: &Json, visited: &mut HashSet<u32>, queue: &mut Vec<u32>) {
        match value {
            Json::String(_) => {
                if let Some(gid) =
                    asset_guid(value).and_then(crate::script_graph::graph_asset_index)
                {
                    if visited.insert(gid) {
                        queue.push(gid);
                    }
                }
            }
            Json::Object(map) => {
                for v in map.values() {
                    scan(v, visited, queue);
                }
            }
            Json::Array(items) => {
                for v in items {
                    scan(v, visited, queue);
                }
            }
            _ => {}
        }
    }
    for node in &graph.nodes {
        scan(&node.fields, visited, queue);
    }
}

fn projectile_definitions(value: &Json, out: &mut Vec<u64>) {
    match value {
        Json::Object(fields) => {
            if fields.get("$").and_then(Json::as_str) == Some("STU_8556841E") {
                if let Some(definition) = fields.get("m_entityDef").and_then(asset_guid) {
                    if !out.contains(&definition) {
                        out.push(definition);
                    }
                }
            }
            for value in fields.values() {
                projectile_definitions(value, out);
            }
        }
        Json::Array(values) => {
            for value in values {
                projectile_definitions(value, out);
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectileToken(u64);

impl ProjectileToken {
    /// Allocate a non-predicted server-authoritative token outside the predicted counter range.
    pub(crate) const fn server_only(seq: u64) -> Self {
        Self(seq | (1u64 << 63))
    }
}

#[derive(Clone, Copy, Debug)]
struct OwnerReport {
    frame: u32,
    introduces: bool,
    arrived: Option<bool>,
}

struct PendingProjectile {
    token: ProjectileToken,
    shot: ShotEvent,
    definition: u64,
    bound: u32,
    reports: IndexMap<u32, OwnerReport>,
    creates: IndexMap<u32, Confirmation>,
    created_at: Option<u32>,
    release_at: Option<(u32, bool)>,
    requires_report: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Confirmation {
    Pending,
    Arrived,
    Released,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectileDelivery {
    Confirm {
        token: ProjectileToken,
        entity: u32,
        definition: u64,
    },
    Destroy {
        token: ProjectileToken,
        entity: u32,
        explosion_frame: Option<u32>,
    },
}

impl ProjectileDelivery {
    pub fn update(self) -> Result<EntityUpdate, crate::bits::BitError> {
        match self {
            Self::Confirm {
                entity, definition, ..
            } => Ok(projectile_wire::confirmation(entity, definition)),
            Self::Destroy {
                entity,
                explosion_frame,
                ..
            } => Ok(EntityUpdate {
                entity,
                operation: Some(Operation::Destroy),
                ch2: explosion_frame
                    .map(|frame| projectile_wire::release(frame, 1))
                    .transpose()?,
                ..EntityUpdate::default()
            }),
        }
    }
}

/// One owner body generation's confirmation state. Keep it with the body
/// stream and retire it when that body is replaced or loses authority.
pub struct OwnerProjectiles {
    body: u32,
    leases: ProjectileLeases,
    pending: Vec<PendingProjectile>,
    occupied: HashSet<u32>,
    next: u64,
}

impl OwnerProjectiles {
    pub fn new(body: u32, leases: ProjectileLeases) -> Self {
        Self {
            body,
            leases,
            pending: Vec::new(),
            occupied: HashSet::new(),
            next: 0,
        }
    }

    pub fn admit(
        &mut self,
        shot: ShotEvent,
        definition: u64,
        flight_bound_ticks: u32,
    ) -> Option<ProjectileToken> {
        self.admit_with_report_policy(shot, definition, flight_bound_ticks, false)
    }

    pub(crate) fn admit_with_report_policy(
        &mut self,
        shot: ShotEvent,
        definition: u64,
        flight_bound_ticks: u32,
        requires_report: bool,
    ) -> Option<ProjectileToken> {
        if shot.entity != self.body || self.pending.len() == MAX_PROJECTILES {
            return None;
        }
        self.leases.entity(definition, shot.frame, 0)?;
        if self
            .pending
            .iter()
            .any(|active| active.definition == definition && active.shot.frame == shot.frame)
        {
            return None; // the advertised lease has one projectile ID per definition and frame
        }
        self.next = self.next.checked_add(1)?;
        let token = ProjectileToken(self.next);
        self.pending.push(PendingProjectile {
            token,
            shot,
            definition,
            bound: flight_bound_ticks,
            reports: IndexMap::new(),
            creates: IndexMap::new(),
            created_at: None,
            release_at: None,
            requires_report,
        });
        Some(token)
    }

    /// Call only for the first successful send of a logical owner report.
    pub fn owner_sent(
        &mut self,
        last: u32,
        frame: u32,
        identity: impl Fn(u16, u16) -> Option<(u16, u64)>,
        introduces: impl Fn(u16, u16) -> bool,
    ) {
        for pending in &mut self.pending {
            let shot = &pending.shot;
            if (shot.frame..=shot.frame.saturating_add(REPORT_WINDOW)).contains(&frame)
                && identity(shot.instance, shot.raw_state)
                    == Some((shot.activation, shot.activation_ms))
            {
                pending.reports.entry(last).or_insert(OwnerReport {
                    frame,
                    introduces: introduces(shot.instance, shot.raw_state),
                    arrived: None,
                });
            }
        }
    }

    pub fn owner_arrival(&mut self, last: u32, arrived: bool) {
        for pending in &mut self.pending {
            if let Some(report) = pending.reports.get_mut(&last) {
                if report.arrived.is_none() {
                    report.arrived = Some(arrived);
                }
            }
        }
    }

    pub fn create_arrived(&mut self, token: ProjectileToken, entity: u32) {
        if let Some(pending) = self
            .pending
            .iter_mut()
            .find(|pending| pending.token == token)
        {
            if let Some(state @ Confirmation::Pending) = pending.creates.get_mut(&entity) {
                *state = Confirmation::Arrived;
            }
        }
    }

    pub(crate) fn confirmed_entities(
        &self,
        token: ProjectileToken,
    ) -> impl Iterator<Item = u32> + '_ {
        self.pending
            .iter()
            .find(|pending| pending.token == token)
            .into_iter()
            .flat_map(|pending| pending.creates.iter())
            .filter_map(|(&entity, &state)| (state == Confirmation::Arrived).then_some(entity))
    }

    pub(crate) fn contains(&self, token: ProjectileToken) -> bool {
        self.pending.iter().any(|pending| pending.token == token)
    }

    pub(crate) fn original_entity(&self, token: ProjectileToken) -> Option<u32> {
        let pending = self.pending.iter().find(|pending| pending.token == token)?;
        self.leases
            .entity(pending.definition, pending.shot.frame, 0)
    }

    pub fn confirmation_current(&self, token: ProjectileToken, entity: u32) -> bool {
        self.pending.iter().any(|pending| {
            pending.token == token
                && pending
                    .creates
                    .get(&entity)
                    .is_some_and(|&state| state != Confirmation::Released)
        })
    }

    pub fn flight_ended(
        &mut self,
        token: ProjectileToken,
        travelled_ticks: u32,
        tick: u32,
        impact: bool,
    ) {
        let Some(pending) = self
            .pending
            .iter_mut()
            .find(|pending| pending.token == token)
        else {
            return;
        };
        if pending.release_at.is_none() {
            pending.release_at = Some((
                pending
                    .shot
                    .frame
                    .saturating_add(travelled_ticks)
                    .saturating_add(IMPACT_RELEASE_MARGIN)
                    .max(tick),
                impact,
            ));
        }
    }

    pub fn advance(&mut self, tick: u32) -> Vec<ProjectileDelivery> {
        let mut out = Vec::new();
        self.pending.retain_mut(|pending| {
            pending
                .reports
                .retain(|_, report| report.arrived != Some(false));
            let release = pending.release_at.or_else(|| {
                pending.created_at.map(|created| {
                    (
                        created
                            .saturating_add(pending.bound)
                            .saturating_add(RELEASE_MARGIN),
                        true,
                    )
                })
            });
            let impact_frame = release
                .filter(|&(_, impact)| impact)
                .map(|_| tick.saturating_add(RELEASE_AHEAD));
            if release.is_some_and(|(due, _)| tick >= due.saturating_add(DELIVERY_GRACE)) {
                retire(pending, &mut self.occupied, impact_frame, &mut out);
                return false;
            }
            let reports = pending
                .reports
                .values()
                .filter(|report| report.arrived == Some(true));
            let has_report = reports.clone().next().is_some();
            let fallback = !pending.requires_report
                && pending.reports.is_empty()
                && pending.creates.is_empty()
                && tick >= pending.shot.frame.saturating_add(UNREPORTED_TICKS);
            if has_report || fallback {
                let frames = std::iter::once(pending.shot.frame).chain(
                    reports
                        .filter(|report| !pending.requires_report && report.introduces)
                        .map(|report| report.frame),
                );
                for frame in frames {
                    let Some(entity) = self.leases.entity(pending.definition, frame, 0) else {
                        continue;
                    };
                    if self.occupied.insert(entity) {
                        pending.creates.insert(entity, Confirmation::Pending);
                        pending.created_at.get_or_insert(tick);
                        out.push(ProjectileDelivery::Confirm {
                            token: pending.token,
                            entity,
                            definition: pending.definition,
                        });
                    }
                }
            }
            if release.is_some_and(|(due, _)| tick >= due) {
                // Each alias has its own create receipt. A missing alias
                // must not hold a confirmed prediction past the impact.
                for (&entity, state) in &mut pending.creates {
                    if *state == Confirmation::Arrived {
                        out.push(ProjectileDelivery::Destroy {
                            token: pending.token,
                            entity,
                            explosion_frame: impact_frame,
                        });
                        *state = Confirmation::Released;
                    }
                }
                if !pending.creates.is_empty()
                    && pending
                        .creates
                        .values()
                        .all(|&state| state == Confirmation::Released)
                    // An earlier receipt may have exposed only the original ID.
                    // A later introduction can still name another prediction.
                    && !pending.reports.values().any(|report| {
                        !pending.requires_report &&
                        report.introduces
                            && report.arrived.is_none()
                            && self
                                .leases
                                .entity(pending.definition, report.frame, 0)
                                .is_some_and(|entity| !pending.creates.contains_key(&entity))
                    })
                {
                    retire(pending, &mut self.occupied, None, &mut out);
                    return false;
                }
            }
            true
        });
        out
    }

    pub fn retire(&mut self) -> Vec<ProjectileDelivery> {
        let mut out = Vec::new();
        for pending in &self.pending {
            retire(pending, &mut self.occupied, None, &mut out);
        }
        self.pending.clear();
        out
    }

    pub(crate) fn cancel(&mut self, token: ProjectileToken, out: &mut Vec<ProjectileDelivery>) {
        if let Some(index) = self
            .pending
            .iter()
            .position(|pending| pending.token == token)
        {
            let pending = self.pending.remove(index);
            retire(&pending, &mut self.occupied, None, out);
        }
    }
}

fn retire(
    pending: &PendingProjectile,
    occupied: &mut HashSet<u32>,
    impact_frame: Option<u32>,
    out: &mut Vec<ProjectileDelivery>,
) {
    for (&entity, &state) in &pending.creates {
        occupied.remove(&entity);
        if state != Confirmation::Released {
            let arrived = state == Confirmation::Arrived;
            out.push(ProjectileDelivery::Destroy {
                token: pending.token,
                entity,
                explosion_frame: impact_frame.filter(|_| arrived),
            });
        }
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script_init::{
        Component, EmptyWorld, MAX_INIT_WORK, player_entity_variables, player_roots,
    };
    use std::{path::PathBuf, sync::Arc};

    const BODY: u32 = 0xa000_0101;
    const CANISTER: u64 = 0x0400_0000_0000_072d;
    const VISOR: u64 = 0x0400_0000_0000_1c86;
    const HELIX: u64 = 0x0400_0000_0000_072c;

    fn shot(frame: u32) -> ShotEvent {
        ShotEvent {
            entity: BODY,
            instance: 11,
            graph: 0x0254,
            raw_state: 30,
            frame,
            time_ms: u64::from(frame) * 16,
            activation: 2,
            activation_ms: u64::from(frame) * 16,
            ordinal: 0,
        }
    }

    #[test]
    fn lease_windows_follow_body_slots_and_reserve_one_entity_per_frame() {
        let frame = LEASE_SPAN + 1234;
        let leases = ProjectileLeases::new(0, frame, [CANISTER, CANISTER, VISOR, HELIX]).unwrap();
        assert_eq!(leases.blocks().len(), 6);
        assert_eq!(
            leases.blocks()[4],
            LeaseBlock {
                definition: HELIX,
                start: LEASE_SPAN,
                stop: 2 * LEASE_SPAN,
                first_id: 0x0090_0000,
                per_frame: 1,
            }
        );
        assert_eq!(leases.entity(HELIX, frame, 0), Some(0xa090_04d2));
        assert_eq!(
            leases.entity(HELIX, frame + LEASE_SPAN, 0),
            Some(0xa090_04d2)
        );
        assert_eq!(leases.entity(HELIX, frame - LEASE_SPAN, 0), None);
        assert_eq!(leases.entity(HELIX, frame, 1), None);
        let next = ProjectileLeases::new(1, frame, [CANISTER, VISOR, HELIX]).unwrap();
        assert_eq!(next.entity(HELIX, frame, 0), Some(0xa190_04d2));
        assert!(ProjectileLeases::new(u8::MAX, frame, [HELIX]).is_err());
        assert!(ProjectileLeases::new(0, MAX_LEASE_FRAME + 1, [HELIX]).is_err());
        assert!(ProjectileLeases::new(0, MAX_LEASE_FRAME, [HELIX]).is_ok());
    }

    #[test]
    #[ignore = "requires the separately prepared 104319 statescript catalog"]
    fn authored_soldier_leases_match_python_and_exclude_the_rifle() {
        let root = PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
        let graphs = Arc::new(GraphStore::load(root.join("data/game_graphs_174.json.gz")).unwrap());
        let body = &graphs.bodies()[&0x0400_0000_0000_03cf];
        let mut component = Component::start(
            Arc::clone(&graphs),
            BODY,
            player_entity_variables(body, 200.0, 200.0),
            player_roots(body, &graphs).unwrap(),
            1000,
            &mut EmptyWorld,
            MAX_INIT_WORK,
        )
        .unwrap();
        component.advance_frame(1000, &mut EmptyWorld).unwrap();
        let leases = ProjectileLeases::from_authored(
            &graphs,
            component.snapshot().unwrap(),
            0,
            1000,
            |instance, raw, config| {
                component.evaluate_state_config(instance, raw, config, &mut EmptyWorld)
            },
        )
        .unwrap();
        assert_eq!(
            leases
                .blocks()
                .chunks_exact(2)
                .map(|windows| windows[0].definition)
                .collect::<Vec<_>>(),
            [CANISTER, VISOR, HELIX]
        );
        assert_eq!(leases.entity(0x0400_0000_0000_03d4, 1000, 0), None);
        assert_eq!(leases.entity(HELIX, 1234, 0), Some(0xa090_04d2));
    }

    #[test]
    fn each_prediction_releases_at_its_own_confirmation_after_contact() {
        let contract: Json = serde_json::from_str(include_str!(
            "../../fixtures/behavior/projectile-alias-release-v1.json"
        ))
        .unwrap();
        let input = &contract["input"];
        let expected = &contract["expected"];
        let read = |row: &Json, key| u32::try_from(row[key].as_u64().unwrap()).unwrap();
        let frame = read(input, "shot_frame");
        let shot = shot(frame);
        let leases = ProjectileLeases::new(0, frame, [CANISTER, VISOR, HELIX]).unwrap();
        let original = leases.entity(HELIX, frame, 0).unwrap();
        let alias = leases.entity(HELIX, frame + 4, 0).unwrap();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let token = tracker.admit(shot, HELIX, 80).unwrap();
        assert!(tracker.admit(shot, HELIX, 80).is_none());
        let identity = |instance, state| {
            (instance == shot.instance && state == shot.raw_state)
                .then_some((shot.activation, shot.activation_ms))
        };
        tracker.owner_sent(2, frame + 2, identity, |_, _| true);
        tracker.owner_sent(3, frame + 4, identity, |_, _| true);
        tracker.owner_sent(4, frame + 5, identity, |_, _| false);
        assert!(tracker.advance(frame + 5).is_empty());
        tracker.owner_arrival(2, false);
        tracker.owner_arrival(3, true);
        tracker.owner_arrival(4, true);
        assert_eq!(
            tracker.advance(frame + 5),
            [
                ProjectileDelivery::Confirm {
                    token,
                    entity: original,
                    definition: HELIX
                },
                ProjectileDelivery::Confirm {
                    token,
                    entity: alias,
                    definition: HELIX
                },
            ]
        );
        let impact_at = read(input, "contact_tick");
        tracker.flight_ended(token, 2, impact_at, true);
        tracker.create_arrived(token, original);
        let original_at = read(expected, "first_release_tick");
        assert_eq!(
            tracker.advance(original_at),
            [ProjectileDelivery::Destroy {
                token,
                entity: original,
                explosion_frame: Some(original_at + RELEASE_AHEAD),
            },]
        );
        tracker.create_arrived(token, original);
        assert!(!tracker.confirmation_current(token, original));
        assert!(tracker.advance(original_at + 1).is_empty());
        assert!(tracker.confirmation_current(token, alias));
        tracker.create_arrived(token, alias);
        let alias_at = read(expected, "second_release_tick");
        assert_eq!(
            tracker.advance(alias_at),
            [ProjectileDelivery::Destroy {
                token,
                entity: alias,
                explosion_frame: Some(alias_at + RELEASE_AHEAD),
            },]
        );
        assert!(!tracker.confirmation_current(token, alias));
        assert!(tracker.advance(alias_at + 1).is_empty());
    }

    #[test]
    fn an_introduction_in_flight_keeps_its_prediction_eligible_after_original_release() {
        let contract: Json = serde_json::from_str(include_str!(
            "../../fixtures/behavior/projectile-alias-release-v1.json"
        ))
        .unwrap();
        let late = &contract["late_introduction"];
        let frame = contract["input"]["shot_frame"].as_u64().unwrap() as u32;
        let impact_tick = contract["input"]["contact_tick"].as_u64().unwrap() as u32;
        let introduction = late["introduction_frame"].as_u64().unwrap() as u32;
        let receipt_tick = late["report_receipt_tick"].as_u64().unwrap() as u32;
        let alias_release = late["alias_release_tick"].as_u64().unwrap() as u32;
        let definition = 0x0400_0000_0000_abc1;
        let shot = shot(frame);
        let leases = ProjectileLeases::new(0, frame, [definition]).unwrap();
        let original = leases.entity(definition, frame, 0).unwrap();
        let alias = leases.entity(definition, introduction, 0).unwrap();
        let identity = |instance, state| {
            (instance == shot.instance && state == shot.raw_state)
                .then_some((shot.activation, shot.activation_ms))
        };

        for arrives in [false, true] {
            let mut tracker = OwnerProjectiles::new(BODY, leases.clone());
            let token = tracker.admit(shot, definition, 80).unwrap();
            tracker.owner_sent(1, frame, identity, |_, _| true);
            tracker.owner_sent(2, introduction, identity, |_, _| true);
            tracker.owner_arrival(1, true);
            assert_eq!(
                tracker.advance(impact_tick - 1),
                [ProjectileDelivery::Confirm {
                    token,
                    entity: original,
                    definition
                }]
            );
            tracker.create_arrived(token, original);
            tracker.flight_ended(token, 2, impact_tick, true);
            assert_eq!(
                tracker.advance(impact_tick),
                [ProjectileDelivery::Destroy {
                    token,
                    entity: original,
                    explosion_frame: Some(impact_tick + RELEASE_AHEAD),
                },]
            );
            assert!(!tracker.confirmation_current(token, original));
            assert!(tracker.advance(receipt_tick - 1).is_empty());
            tracker.owner_arrival(2, arrives);
            if arrives {
                assert_eq!(
                    tracker.advance(receipt_tick),
                    [ProjectileDelivery::Confirm {
                        token,
                        entity: alias,
                        definition
                    }]
                );
                assert!(tracker.advance(alias_release - 1).is_empty());
                tracker.create_arrived(token, alias);
                assert_eq!(
                    tracker.advance(alias_release),
                    [ProjectileDelivery::Destroy {
                        token,
                        entity: alias,
                        explosion_frame: Some(alias_release + RELEASE_AHEAD),
                    },]
                );
            } else {
                assert!(tracker.advance(receipt_tick).is_empty());
            }
            assert!(!tracker.confirmation_current(token, alias));
            assert!(tracker.pending.is_empty());
            assert!(tracker.occupied.is_empty());
            assert!(tracker.advance(alias_release + 1).is_empty());
        }
    }

    #[test]
    fn lost_reports_fall_back_and_unacknowledged_confirmation_destroys_without_explosion() {
        let frame = 1000;
        let shot = shot(frame);
        let leases = ProjectileLeases::new(0, frame, [HELIX]).unwrap();
        let entity = leases.entity(HELIX, frame, 0).unwrap();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let token = tracker.admit(shot, HELIX, 20).unwrap();
        tracker.owner_sent(
            2,
            frame + 1,
            |_, _| Some((shot.activation, shot.activation_ms)),
            |_, _| true,
        );
        tracker.owner_arrival(2, false);
        tracker.flight_ended(token, 2, frame + 2, true);
        assert!(tracker.advance(frame + UNREPORTED_TICKS - 1).is_empty());
        assert_eq!(
            tracker.advance(frame + UNREPORTED_TICKS),
            [ProjectileDelivery::Confirm {
                token,
                entity,
                definition: HELIX
            }]
        );
        assert!(tracker.advance(frame + 4 + DELIVERY_GRACE - 1).is_empty());
        assert_eq!(
            tracker.advance(frame + 4 + DELIVERY_GRACE),
            [ProjectileDelivery::Destroy {
                token,
                entity,
                explosion_frame: None,
            }]
        );
        tracker.create_arrived(token, entity);
        assert!(!tracker.confirmation_current(token, entity));
        assert!(tracker.retire().is_empty());
    }

    #[test]
    fn confirmed_impact_releases_without_delaying_for_later_owner_report_frame() {
        let frame = 1000;
        let shot = shot(frame);
        let leases = ProjectileLeases::new(0, frame, [HELIX]).unwrap();
        let original = leases.entity(HELIX, frame, 0).unwrap();
        let alias = leases.entity(HELIX, frame + 6, 0).unwrap();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let token = tracker.admit(shot, HELIX, 80).unwrap();
        let identity = |instance, state| {
            (instance == shot.instance && state == shot.raw_state)
                .then_some((shot.activation, shot.activation_ms))
        };
        tracker.owner_sent(2, frame + 6, identity, |_, _| true);
        tracker.owner_arrival(2, true);
        assert_eq!(
            tracker.advance(frame + 6).len(),
            2,
            "confirm both original and alias"
        );
        tracker.create_arrived(token, original);
        tracker.create_arrived(token, alias);
        tracker.flight_ended(token, 5, frame + 7, true);

        let due = frame + 5 + IMPACT_RELEASE_MARGIN;
        assert_eq!(due, frame + 7);
        let explosion_frame = Some(due + RELEASE_AHEAD);
        assert_eq!(
            tracker.advance(due),
            [
                ProjectileDelivery::Destroy {
                    token,
                    entity: original,
                    explosion_frame,
                },
                ProjectileDelivery::Destroy {
                    token,
                    entity: alias,
                    explosion_frame,
                },
            ]
        );
    }

    #[test]
    fn confirmed_natural_expiry_destroys_without_impact_state() {
        let frame = 1000;
        let leases = ProjectileLeases::new(0, frame, [HELIX]).unwrap();
        let entity = leases.entity(HELIX, frame, 0).unwrap();
        let mut tracker = OwnerProjectiles::new(BODY, leases);
        let shot = shot(frame);
        let token = tracker.admit(shot, HELIX, 80).unwrap();
        tracker.owner_sent(
            1,
            frame,
            |_, _| Some((shot.activation, shot.activation_ms)),
            |_, _| true,
        );
        tracker.owner_arrival(1, true);
        assert_eq!(tracker.advance(frame).len(), 1);
        tracker.create_arrived(token, entity);
        tracker.flight_ended(token, 4, frame + 4, false);
        let due = frame + 4 + IMPACT_RELEASE_MARGIN;
        assert_eq!(
            tracker.advance(due),
            [ProjectileDelivery::Destroy {
                token,
                entity,
                explosion_frame: None,
            },]
        );
        assert!(tracker.advance(due + 1).is_empty());
    }

    #[test]
    fn scripted_handoff_waits_for_volley_ack_and_retires_its_single_identity() {
        const HELIX: u64 = 0x0400_0000_0000_072c;
        let frame = 100;
        let leases = ProjectileLeases::new(0, frame, [HELIX]).unwrap();
        let entity = leases.entity(HELIX, frame, 0).unwrap();
        let shot = ShotEvent {
            entity: 7,
            frame,
            graph: 1,
            instance: 1,
            raw_state: 2,
            time_ms: 2000,
            activation: 3,
            activation_ms: 2000,
            ordinal: 0,
        };
        let mut tracker = OwnerProjectiles::new(7, leases);
        let token = tracker
            .admit_with_report_policy(shot, HELIX, 100, true)
            .unwrap();
        assert_eq!(tracker.original_entity(token), Some(entity));
        assert!(
            tracker
                .admit_with_report_policy(shot, HELIX, 100, true)
                .is_none()
        );
        assert!(tracker.advance(frame + UNREPORTED_TICKS).is_empty());
        tracker.owner_sent(1, frame + 1, |_, _| Some((3, 2000)), |_, _| true);
        assert!(tracker.advance(frame + UNREPORTED_TICKS).is_empty());
        tracker.owner_arrival(1, false);
        assert!(tracker.advance(frame + UNREPORTED_TICKS).is_empty());
        tracker.owner_sent(2, frame + 2, |_, _| Some((3, 2000)), |_, _| true);
        tracker.owner_arrival(2, true);
        assert_eq!(
            tracker.advance(frame + UNREPORTED_TICKS),
            [ProjectileDelivery::Confirm {
                token,
                entity,
                definition: HELIX,
            }]
        );
        tracker.flight_ended(token, 40, frame + 40, false);
        assert!(tracker.advance(frame + 42).is_empty());
        tracker.create_arrived(token, entity);
        assert_eq!(
            tracker.advance(frame + 42),
            [ProjectileDelivery::Destroy {
                token,
                entity,
                explosion_frame: None,
            },]
        );
        assert!(!tracker.contains(token));
        assert!(tracker.advance(frame + 43).is_empty());
    }
}
