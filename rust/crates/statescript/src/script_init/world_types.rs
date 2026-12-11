//! Payload and parameter types for StateScript `World` queries and effects.

use std::{collections::BTreeMap, sync::Arc};

use serde_json::Value as Json;

use crate::{
    script_entity_state::EntityScriptState,
    script_expr::{self, StackPriority},
    script_graph::{HostEventKind, MAX_ROOM_MESSAGE_PARAMETERS},
    script_wire::{Value, Variables},
};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Site {
    pub entity: u32,
    pub instance: u16,
    pub graph: u32,
    pub node: Option<u16>,
}

/// One authored hostile body overlap, resolved at the current posed input.
#[derive(Clone, Copy, Debug)]
pub struct ContactVolume {
    pub source_frame: u32,
    pub offset: [f64; 3],
    pub sight_origin: [f64; 3],
    pub radius: f64,
    pub profile: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct ContactTarget {
    pub entity: u32,
    pub feet: [f64; 3],
}

/// A tracked entity and the surface range measured during the same spatial query.
#[derive(Clone, Copy, Debug)]
pub struct TrackedTarget {
    pub entity: u32,
    pub surface_distance: Option<f64>,
}

impl From<u32> for TrackedTarget {
    fn from(entity: u32) -> Self {
        Self {
            entity,
            surface_distance: None,
        }
    }
}

/// The body, aperture, collision profile and ranking requested by a view tracker.
#[derive(Debug)]
pub struct ViewTargetQuery<'a> {
    pub source: u32,
    pub offset: [f64; 3],
    /// When set, the vector is a world-space eye origin and the heading is in degrees.
    pub eye_heading: Option<f64>,
    /// Current input pitch in degrees for sight-tested casts from the player's eye.
    pub eye_pitch: Option<f64>,
    pub range: f64,
    pub aperture: f64,
    pub limit: usize,
    pub profile: u64,
    pub masks: [u64; 3],
    pub ranking: &'a Json,
    pub sight: Option<&'a ViewSightProfile>,
}

/// Room collision settings for a configured view query. Dynamic blockers use
/// the room's actor flags, which are distinct from asset receiver masks.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewSightProfile {
    pub static_mask: u16,
    pub block_actor_flags: u64,
    pub samples: Vec<f64>,
}

/// Authoritative movement facts captured from a single owner pose.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MovementSample {
    pub flags: u16,
    pub air_ticks: u32,
    /// Source frame of the movement record, when known.
    pub pose_frame: Option<u32>,
}

/// A finite, nonzero movement request bounded to 32 world units.
/// The host applies it through its ordinary collision and movement path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SweptDisplacement {
    delta: [f32; 3],
}

impl SweptDisplacement {
    pub fn new(delta: [f64; 3]) -> Option<Self> {
        const MAX_DISTANCE: f64 = 32.0;
        let length = delta.into_iter().fold(0.0_f64, f64::hypot);
        if !length.is_finite() || length <= 0.0 || length > MAX_DISTANCE {
            return None;
        }
        let delta = delta.map(|axis| axis as f32);
        let length = delta
            .into_iter()
            .fold(0.0_f64, |length, axis| length.hypot(f64::from(axis)));
        (length.is_finite() && length > 0.0 && length <= MAX_DISTANCE).then_some(Self { delta })
    }

    pub fn delta(self) -> [f32; 3] {
        self.delta
    }
}

/// A finite destination whose distance is checked against the consuming body's pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Relocation {
    destination: [f64; 3],
}

impl Relocation {
    pub fn new(destination: [f64; 3]) -> Option<Self> {
        destination
            .into_iter()
            .all(|axis| axis.is_finite() && (axis as f32).is_finite())
            .then_some(Self { destination })
    }

    /// Keep the requested feet coordinates; only finite displacements within the
    /// swept-motion reach bound are admissible for `ScriptedMotion::Relocate`.
    pub fn destination_from(self, origin: [f64; 3]) -> Option<[f64; 3]> {
        let delta = std::array::from_fn(|axis| self.destination[axis] - origin[axis]);
        SweptDisplacement::new(delta).map(|_| self.destination)
    }

    /// Long-range teleport destination (Reaper Shadow Step, Sombra Translocator,
    /// Symmetra Teleporter, Tracer Recall, Lua Mods) without the 32m cap.
    pub fn teleport_destination(self) -> Option<[f64; 3]> {
        const MAX_AXIS: f64 = 4096.0;
        self.destination
            .into_iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_AXIS)
            .then_some(self.destination)
    }
}

/// One scheduled body motion, with distinct path and destination collision policies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScriptedMotion {
    Sweep(SweptDisplacement),
    Relocate(Relocation),
    Teleport(Relocation),
}

/// A bounded, typed message evaluated by the sending StateScript VM.
#[derive(Clone, Debug, PartialEq)]
pub struct RoomMessage {
    pub id: u64,
    pub parameters: Variables,
}

impl RoomMessage {
    pub(super) fn is_valid(&self) -> bool {
        self.id != 0
            && self.parameters.len() <= MAX_ROOM_MESSAGE_PARAMETERS
            && self.parameters.iter().all(|(&slot, value)| {
                slot != 0
                    && u16::try_from(slot).is_ok()
                    && match value {
                        Value::Null | Value::Bool(_) | Value::Integer(_) | Value::Asset(_) => true,
                        Value::Float(value) => value.is_finite(),
                        Value::Entity(entity) => script_expr::valid_entity(*entity),
                        Value::Vector(parts) => parts.iter().all(|part| part.is_finite()),
                        _ => false,
                    }
            })
    }
}

/// An authored cue admitted by the room host for explicit listeners.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoomCue {
    pub stimulus: u64,
    pub line: u64,
    pub speaker: RoomCueSpeaker,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoomCueSpeaker {
    Actor,
    Mode,
}

impl RoomCue {
    pub const MAX_TARGETS: usize = 64;
}

// Host admission bound, independent of the size of a native tag list.
pub(super) const MAX_HIT_TAGS: usize = 16;

/// Bounded, ordered asset tags supplied by a settled hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitTags {
    values: [u64; MAX_HIT_TAGS],
    len: usize,
}

impl HitTags {
    pub const EMPTY: Self = Self {
        values: [0; MAX_HIT_TAGS],
        len: 0,
    };

    pub fn as_slice(&self) -> &[u64] {
        &self.values[..self.len]
    }

    /// The stock body-shield drain carries both the event credit tag and the
    /// pool restriction. Its barrier branch has a different set of identifiers.
    pub fn restricts_damage_to_shields(&self) -> bool {
        self.as_slice().contains(&0x0d80_0000_0000_2da6)
            && self.as_slice().contains(&0x0d80_0000_0000_2910)
    }

    pub fn push(&mut self, guid: u64) -> bool {
        if self.len == MAX_HIT_TAGS {
            return false;
        }
        self.values[self.len] = guid;
        self.len += 1;
        true
    }
}

/// Damage drained from a named pool during settlement.
#[derive(Clone, Debug, PartialEq)]
pub struct NamedPoolLoss {
    pub identifier: u64,
    pub amount: f64,
}

/// Encode the drained named pools in settlement order with native float precision.
pub fn named_pool_records(losses: &[NamedPoolLoss]) -> Value {
    Value::Array(
        losses
            .iter()
            .filter_map(|loss| {
                let amount = f64::from(loss.amount as f32);
                (amount.is_finite() && amount > 0.0).then(|| {
                    Value::Map(vec![
                        (Value::Integer(16056), Value::Asset(loss.identifier)),
                        (Value::Integer(499), Value::Float(amount)),
                    ])
                })
            })
            .collect(),
    )
}

/// Authoritative notification emitted by the simulation after a health change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HostEvent {
    HealthApplied {
        source: Option<u32>,
        target: u32,
        delta: f64,
        killed: bool,
        /// Optional asset list for parameter 5. An unavailable list leaves the
        /// parameter absent and clears a declared binding through message delivery.
        hit_tags: Option<HitTags>,
    },
}

impl HostEvent {
    pub(super) fn source(self) -> Option<u32> {
        let Self::HealthApplied { source, .. } = self;
        source
    }

    pub(super) fn target(self) -> u32 {
        let Self::HealthApplied { target, .. } = self;
        target
    }

    pub(super) fn bindings_for(
        self,
        receiver: u32,
        context: &HostHealthContext,
    ) -> Option<(HostEventKind, Variables)> {
        match self {
            Self::HealthApplied {
                source,
                target,
                delta,
                killed,
                hit_tags,
            } => {
                if !script_expr::valid_entity(target)
                    || source.is_some_and(|source| !script_expr::valid_entity(source))
                    || (receiver != target && source != Some(receiver))
                    || !delta.is_finite()
                    || delta == 0.0
                    || (killed && delta > 0.0)
                {
                    return None;
                }
                let mut parameters = Variables::from([
                    (1, source.map_or(Value::Null, Value::Entity)),
                    (2, Value::Entity(target)),
                    (3, Value::Float(delta)),
                    (4, Value::Bool(killed)),
                ]);
                if let Some(tags) = hit_tags {
                    parameters.insert(
                        5,
                        Value::Array(tags.as_slice().iter().copied().map(Value::Asset).collect()),
                    );
                }
                if let Some(losses) = context.named_pool_losses.as_deref().filter(|_| delta < 0.0) {
                    parameters.insert(6, named_pool_records(losses));
                }
                if let Some(critical) = context.critical_hit.filter(|_| delta < 0.0) {
                    parameters.insert(7, Value::Bool(critical));
                }
                if let Some(frame) = context.damage_frame.filter(|_| delta < 0.0) {
                    parameters.insert(8, Value::Integer(i64::from(frame)));
                }
                Some((HostEventKind::HealthApplied, parameters))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoomEntityStatus {
    /// None means an independent participant.
    pub team: Option<u8>,
    /// Liveness after the authoritative health mutation.
    pub alive: bool,
}

/// A room-resolved body identity. Generations are opaque to StateScript.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoomBodyIdentity {
    pub wire: u32,
    pub generation: u64,
}

/// Host-only context scoped to the immediate health event delivery.
#[derive(Clone, Default)]
pub struct HostHealthContext {
    pub source_body: Option<RoomBodyIdentity>,
    pub target_body: Option<RoomBodyIdentity>,
    pub target_facts: Option<Arc<HealthTargetFacts>>,
    /// Optional settlement records for damage parameter 6. None leaves it absent.
    pub named_pool_losses: Option<Arc<[NamedPoolLoss]>>,
    /// Confirmed impact classification for damage parameter 7.
    pub critical_hit: Option<bool>,
    /// Authoritative room frame of damage settlement for parameter 8.
    pub damage_frame: Option<u32>,
}

/// Room-sampled facts for the original target of a settled health event.
#[derive(Clone, Debug)]
pub struct HealthTargetFacts {
    pub target: u32,
    pub filter_flags: Option<u64>,
    /// None means no room affiliation or liveness was sampled.
    pub room_status: Option<RoomEntityStatus>,
    pub tags: TargetTagSnapshot,
    pub script_state: EntityScriptState,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CreationKind {
    Definition(u64),
    Hero {
        hero: u64,
        team: u8,
        yaw: f64,
        flags: [Value; 2],
        controller: Option<u64>,
        skin: Option<u64>,
    },
}

/// A fully evaluated authored request. The scene owns allocation and rollback.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityCreation {
    pub position: [f64; 3],
    pub kind: CreationKind,
}

/// Evaluated PlayScript inputs for a loaded target component.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayScript {
    pub policy: u8,
    pub overrides: Vec<(u64, Value)>,
    pub graph: u32,
    pub source: u32,
    pub parameters: Vec<(u64, Value)>,
    pub auto_retire: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AiWeaponOverride {
    pub target: u32,
    pub slot: i64,
    pub identifier: u64,
    pub enabled: bool,
    pub priority: f64,
    pub prefer_later: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AiControlOverride {
    pub target: u32,
    pub limits: Option<[f64; 2]>,
    pub priority: f64,
    pub prefer_later: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AiFacing {
    pub target: u32,
    pub direction: [f64; 3],
    pub priority: StackPriority,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AiBehaviorRequest {
    pub class: &'static str,
    pub priority: f64,
    pub prefer_later: bool,
    pub flag: bool,
    pub shared: [f64; 2],
    pub inputs: [f64; 5],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LandingSelection {
    Unhandled,
    Invalid,
    Point([f64; 3]),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TargetTagEffect {
    pub entity: u32,
    pub tag: u64,
    pub present: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TargetTagSnapshot {
    base: Option<Arc<std::collections::BTreeSet<u64>>>,
    overrides: BTreeMap<u64, bool>,
}

impl TargetTagSnapshot {
    pub fn apply_effects(&mut self, effects: &TargetTagEffects) {
        for (&tag, counts) in &effects.0 {
            let present = counts.suppressions == 0;
            self.overrides
                .entry(tag)
                .and_modify(|current| *current &= present)
                .or_insert(present);
        }
    }

    pub(super) fn has_known_base(&self) -> bool {
        self.base.is_some()
    }

    pub fn presence(&self, tag: u64) -> Option<bool> {
        self.overrides
            .get(&tag)
            .copied()
            .or_else(|| self.base.as_ref().map(|base| base.contains(&tag)))
    }
}

#[derive(Clone, Default)]
pub struct TargetTagEffects(BTreeMap<u64, TargetTagCounts>);

#[derive(Clone, Default)]
pub(super) struct TargetTagCounts {
    grants: u32,
    suppressions: u32,
}

impl TargetTagEffects {
    pub fn snapshot(&self, base: Option<&std::collections::BTreeSet<u64>>) -> TargetTagSnapshot {
        TargetTagSnapshot {
            base: base.cloned().map(Arc::new),
            overrides: self
                .0
                .iter()
                .map(|(&tag, counts)| (tag, counts.suppressions == 0))
                .collect(),
        }
    }

    pub fn presence(&self, tag: u64) -> Option<bool> {
        self.0.get(&tag).map(|counts| counts.suppressions == 0)
    }

    pub fn apply(&mut self, effect: TargetTagEffect, active: bool) -> bool {
        let counts = if active {
            self.0.entry(effect.tag).or_default()
        } else {
            let Some(counts) = self.0.get_mut(&effect.tag) else {
                return false;
            };
            counts
        };
        // The authored removal can mask existing grants. A later grant's
        // precedence over an already-active suppression is still unknown.
        if active && effect.present && counts.suppressions != 0 {
            return false;
        }
        let count = if effect.present {
            &mut counts.grants
        } else {
            &mut counts.suppressions
        };
        let next = if active {
            count.checked_add(1)
        } else {
            count.checked_sub(1)
        };
        let Some(next) = next else {
            return false;
        };
        *count = next;
        if counts.grants == 0 && counts.suppressions == 0 {
            self.0.remove(&effect.tag);
        }
        true
    }
}

#[derive(Clone, Copy, Default)]
pub struct BeamContact {
    pub entity: Option<u32>,
    pub hit: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GenericBeamContact {
    pub entity: Option<u32>,
    pub hit: bool,
    pub point: Option<[f64; 3]>,
    pub normal: Option<[f64; 3]>,
    pub distance: Option<f64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VelocityAxis {
    All,
    Horizontal,
    Vertical,
    VerticalUp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PetSpawn {
    pub definition: u64,
    pub pet_owner: Option<u32>,
    pub attach: Option<u32>,
    pub position: Option<[f64; 3]>,
    pub bone_attached: bool,
    pub possessable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeflectState {
    pub reflect: bool,
    pub half_angle_deg: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CombatModEntry {
    pub stat: u64,
    pub multiplicative: bool,
    pub value: f64,
    pub cc_immune: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VelocityOp {
    AddVector([f64; 3]),
    SetVector([f64; 3]),
    SetHorizontalVector([f64; 2]),
    SetSpeed {
        axis: VelocityAxis,
        value: f64,
    },
    CapSpeed {
        axis: VelocityAxis,
        max: f64,
    },
    ScaleSpeed {
        axis: VelocityAxis,
        factor: f64,
    },
    ClampSpeed {
        axis: VelocityAxis,
        min: f64,
        max: f64,
    },
}

/// Geometry captured once when a travelling ground wave begins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundWave {
    pub centre: [f64; 3],
    pub sight_origin: [f64; 3],
    pub yaw: f64,
    pub aperture: f64,
    pub distance: f64,
    pub speed: f64,
    pub max_rise: f64,
    pub max_drop: f64,
    pub ground_range: f64,
}

impl GroundWave {
    pub fn reach(&self, elapsed_ms: u64) -> f64 {
        (self.speed * elapsed_ms as f64 / 1000.0).min(self.distance)
    }
}

/// External authored queries for this initialization. The caller owns mode,
/// ruleset, and entity data and can decline a query without guessing its value.
/// The mover dimensions the hook promotion measures a lip against, taken
/// from the owner body's own character-mover settings (standing capsule,
/// step-down band, walkable slope cosine).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HookPullGeometry {
    pub radius: f64,
    pub segment: f64,
    pub step_down: f64,
    pub slope_cos: f64,
}
