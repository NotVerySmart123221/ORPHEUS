//! Map AI spawners and the training bots' server-side patrol movement.
//!
//! The catalog and patrol behavior follow ow174/game/bots.py.

use std::{
    collections::{HashMap, VecDeque},
    f64::consts,
    fs, io,
    path::Path,
    sync::Arc,
    time::Duration,
};

use serde::Deserialize;

use crate::collision_scene::CollisionScene;
use crate::commands::Command;
use crate::contact_body::CharacterBody;
use crate::contact_cache::CapsulePose;
use crate::contact_math::{add, sub};
use crate::contact_solver::clip_velocity;
use crate::contact_world::ContactWorld;
use crate::game_clock::TICK_PERIOD;
use crate::game_debug::ContactClip;
use crate::mover::VelocityChange;
use crate::mover_ground::{pogo, standing_body, standing_capsule, standing_origin};
use crate::mover_kinematics::{Ground, MotionInput, VelocityStep};
use crate::mover_posture::{IN_AIR, snap};
use crate::mover_settings::MoverSettings;
use crate::navigation::{PathOptions, PathQuery, find_path};
use crate::patrol_script::{AiActorSnapshot, AiPatrolSnapshot, PatrolScript, WaitEvent};
use crate::script_init::ScriptedMotion;
use crate::world::{Movement, NO_INPUT};
use orpheus_core::parse_guid;

pub const BOT_ENTITY: u32 = 0xc000_1000;
pub const BOT_CONTROLLER_BASE: u32 = 0xa000_8000;
pub const DEAD_MOVEMENT_FLAG: u32 = 0x2000;
pub const SETTLE_TICKS: u32 = 63;
pub const BOT_RESPAWN_TIME: Duration = Duration::from_secs(3);
pub const BOT_RECORD_DELAY: u32 = 8;

const ARRIVED: f64 = 0.05;
const MAX_DETOUR_SAMPLES: usize = 64;
const STEP_UP: f64 = 0.6;
const DROP: f64 = 4.0;
const MAX_SLOPE: f64 = 1.0;
const FORWARD: f64 = 127.0;
const YAW_UNITS: f64 = 65536.0;
const TURN_RATE: f64 = YAW_UNITS / 6.0;
const TURN_AFTER: f64 = 0.5;
const CATCH_UP: u32 = 625;
const EPSILON: f64 = 1.0e-9;
const GRAVITY_SCALE: f64 = 1.75;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotWalk {
    pub speed: f64,
    pub acceleration: f64,
    pub brake: f64,
}

impl BotWalk {
    pub fn from_mover(run_forward: f64, accel_ground: f64, decel_ground_base: f64) -> Self {
        Self {
            speed: run_forward,
            acceleration: accel_ground * run_forward,
            brake: decel_ground_base * run_forward,
        }
    }
}

impl Default for BotWalk {
    fn default() -> Self {
        Self::from_mover(5.5, 35.0, 15.0)
    }
}

#[derive(Debug)]
pub struct BotSpawn {
    pub hero: u64,
    pub name: String,
    pub body: u64,
    pub team: u8,
    pub health: f64,
    pub position: [f64; 3],
    pub yaw: i32,
    pub placement_graphs: Vec<u64>,
    pub route: Vec<[f64; 3]>,
    initial_index: i64,
    pub hero_body: bool,
}

#[derive(Debug, Default)]
pub struct BotCatalog {
    maps: HashMap<u64, Vec<Arc<BotSpawn>>>,
}

impl BotCatalog {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        match path.metadata() {
            Ok(metadata) if !metadata.is_file() => Ok(Self::default()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
            Ok(_) => Self::from_json(&fs::read_to_string(path)?),
        }
    }

    pub fn from_json(text: &str) -> io::Result<Self> {
        let raw: RawTable = serde_json::from_str(text)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let mut maps = HashMap::with_capacity(raw.maps.len());
        for (map, entry) in raw.maps {
            let mut spawns = Vec::new();
            for row in entry.spawners {
                let Some(hero) = raw.heroes.get(&row.hero) else {
                    continue;
                };
                if row.identifier.is_some() {
                    continue;
                }
                let placement_graphs = row
                    .graphs
                    .iter()
                    .map(|graph| guid(graph))
                    .collect::<io::Result<Vec<_>>>()?;
                let route = if !placement_graphs.is_empty() && !row.vars.route.is_empty() {
                    row.vars
                        .route
                        .iter()
                        .filter_map(|point| entry.hints.get(point).copied())
                        .collect()
                } else {
                    Vec::new()
                };
                let team = u8::try_from(row.team)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                spawns.push(Arc::new(BotSpawn {
                    hero: guid(&row.hero)?,
                    name: hero.name.clone(),
                    body: guid(&hero.body)?,
                    team,
                    health: hero.health,
                    position: row.position,
                    yaw: yaw_of(row.rotation),
                    placement_graphs,
                    route,
                    initial_index: row.vars.index,
                    hero_body: false,
                }));
            }
            maps.insert(guid(&map)?, spawns);
        }
        Ok(Self { maps })
    }

    /// Entity IDs follow the authored order after excluding mode-specific
    /// spawners and unknown heroes. Body physics comes from the shared mover.
    pub fn make(&self, map_guid: u64, mover: impl Fn(u64) -> BotWalk) -> Vec<Bot> {
        self.maps
            .get(&map_guid)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, spawn)| {
                Bot::new(
                    BOT_ENTITY + index as u32,
                    Arc::clone(spawn),
                    mover(spawn.body),
                )
            })
            .collect()
    }
}

#[derive(Deserialize)]
struct RawTable {
    heroes: HashMap<String, RawHero>,
    maps: HashMap<String, RawMap>,
}

#[derive(Deserialize)]
struct RawHero {
    name: String,
    body: String,
    health: f64,
}

#[derive(Deserialize)]
struct RawMap {
    spawners: Vec<RawSpawner>,
    hints: HashMap<String, [f64; 3]>,
}

#[derive(Deserialize)]
struct RawSpawner {
    hero: String,
    team: i32,
    identifier: Option<String>,
    position: [f64; 3],
    rotation: [f64; 4],
    graphs: Vec<String>,
    #[serde(default)]
    vars: RawVars,
}

#[derive(Default, Deserialize)]
struct RawVars {
    #[serde(default, rename = "0x0D80000000001B23")]
    route: Vec<String>,
    #[serde(default, rename = "0x0D80000000000027")]
    index: i64,
}

fn guid(text: &str) -> io::Result<u64> {
    parse_guid(text).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid bot catalog GUID {text:?}"),
        )
    })
}

fn s16(angle: f64) -> f64 {
    (angle + YAW_UNITS / 2.0).rem_euclid(YAW_UNITS) - YAW_UNITS / 2.0
}

fn yaw_of([_, y, _, w]: [f64; 4]) -> i32 {
    s16((y.atan2(w) * YAW_UNITS / consts::PI).round_ties_even()) as i32
}

fn heading([dx, dz]: [f64; 2]) -> f64 {
    s16((dx.atan2(dz) * YAW_UNITS / consts::TAU).round_ties_even())
}

fn throttles(yaw: f64, [dx, dz]: [f64; 2]) -> [i8; 2] {
    let (sin, cos) = (yaw * consts::TAU / YAW_UNITS).sin_cos();
    let right = -dx * cos + dz * sin;
    let forward = dx * sin + dz * cos;
    [
        (right * FORWARD).round_ties_even() as i8,
        (forward * FORWARD).round_ties_even() as i8,
    ]
}

fn planar_distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

type Detour = [Option<[f64; 3]>; 2];

#[derive(Debug)]
struct PatrolPlans {
    first_index: usize,
    first: Detour,
    legs: Vec<Detour>,
}

#[derive(Debug)]
struct PatrolCollision {
    body: CharacterBody,
    lift: f32,
    trace: Option<Box<PatrolTrace>>,
}

#[derive(Debug, Default)]
struct PatrolTrace {
    last_clip: Option<ContactClip>,
    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    last_normals: Vec<crate::game_debug::DebugContactNormal>,
}

impl PatrolCollision {
    pub(in crate::game_bots) fn clear(&self, from: [f64; 3], to: [f64; 3]) -> bool {
        self.body
            .sweep(
                standing_origin(from, self.lift),
                standing_origin(to, self.lift),
            )
            .is_ok_and(|hit| hit.is_none())
    }

    pub(in crate::game_bots) fn supported(
        &self,
        from: [f64; 3],
        to: [f64; 3],
        floor_tolerance: f64,
        ground: &mut impl FnMut(f64, f64, f64, f64) -> Option<f64>,
    ) -> bool {
        let width = 2.0 * f64::from(self.body.radius());
        let samples = (planar_distance(from, to) / width).ceil() as usize;
        if samples == 0 || samples > MAX_DETOUR_SAMPLES || !self.clear(from, to) {
            return false;
        }
        (0..=samples).all(|sample| {
            let t = sample as f64 / samples as f64;
            let [x, y, z] = std::array::from_fn(|axis| from[axis] + (to[axis] - from[axis]) * t);
            ground(x, z, y + floor_tolerance, y - floor_tolerance).is_some()
        })
    }

    pub(in crate::game_bots) fn advance(
        &mut self,
        tick: u32,
        from: [f64; 3],
        to: [f64; 3],
        dt: f64,
        blockers: &[CapsulePose],
    ) -> [f64; 3] {
        self.try_advance(tick, from, to, dt, blockers, None)
            .unwrap_or(from)
    }

    pub(in crate::game_bots) fn try_advance(
        &mut self,
        tick: u32,
        from: [f64; 3],
        to: [f64; 3],
        dt: f64,
        actor_capsules: &[CapsulePose],
        velocity_after_contacts: Option<&mut [f64; 3]>,
    ) -> Result<[f64; 3], crate::contact_hull::HullContactError> {
        let start = standing_origin(from, self.lift);
        self.body.teleport(start);
        let delta = sub(standing_origin(to, self.lift), start);
        let mut clip = None;
        let movement = if self.trace.is_some() {
            self.body
                .move_capsule_against_traced(delta, dt as f32, actor_capsules, &mut clip)
        } else {
            self.body
                .move_capsule_against(delta, dt as f32, actor_capsules)
        };
        let after = match movement {
            Ok(moved) => {
                if let Some(velocity) = velocity_after_contacts {
                    *velocity = clip_velocity(velocity.map(|axis| axis as f32), moved.planes)
                        .map(f64::from);
                }
                let after = if moved.position == add(start, delta) {
                    to
                } else {
                    let [x, y, z] = moved.position.map(f64::from);
                    [x, y - f64::from(self.lift), z]
                };
                #[cfg(any(test, feature = "inspector", feature = "test-support"))]
                if let Some(trace) = &mut self.trace {
                    trace.last_normals.clear();
                    trace.last_normals.extend(
                        moved
                            .planes
                            .iter()
                            .take(crate::game_debug::MAX_DEBUG_MOVER_NORMALS)
                            .map(|plane| crate::game_debug::DebugContactNormal {
                                tick,
                                entity: 0,
                                point: after,
                                normal: plane.normal.map(f64::from),
                            }),
                    );
                }
                after
            }
            Err(error) => {
                self.body.teleport(start);
                #[cfg(any(test, feature = "inspector", feature = "test-support"))]
                if let Some(trace) = &mut self.trace {
                    trace.last_normals.clear();
                }
                return Err(error);
            }
        };
        if let (Some(trace), Some(clip)) = (&mut self.trace, clip) {
            trace.last_clip = Some(ContactClip {
                tick,
                proxy_id: clip.proxy_id,
                category: clip.category,
                fraction: clip.fraction,
                before: from,
                intended: to,
                after,
            });
        }
        Ok(after)
    }
}

#[derive(Debug)]
struct WalkRoute {
    destination: [f64; 3],
    waypoints: VecDeque<[f64; 3]>,
}

#[derive(Debug)]
pub struct Bot {
    pub entity: u32,
    pub slot: Option<u8>,
    pub spawn: Arc<BotSpawn>,
    pub position: [f64; 3],
    pub yaw: f64,
    pitch: i32,
    pub velocity: [f64; 3],
    movement_flags: u32,
    pub dead: bool,
    walk: BotWalk,
    pace: f64,
    direction: [f64; 2],
    index: usize,
    wait: f64,
    target: Option<[f64; 3]>,
    waypoints: VecDeque<[f64; 3]>,
    walk_route: Option<WalkRoute>,
    patrol_rejoin: Option<[f64; 3]>,
    collision: Option<PatrolCollision>,
    movement_blockers: Option<(u32, Arc<[CapsulePose]>)>,
    plans: Option<Arc<PatrolPlans>>,
    start: [f64; 3],
    keys: bool,
    turning: f64,
    held: [i8; 2],
    last_held: [i8; 2],
    input_tick: Option<u32>,
    moved_tick: Option<u32>,
    last_tick: Option<u32>,
    records_from: Option<u32>,
    hitbox_ready_from: Option<u32>,
    patrol_failed: bool,
    stunned_until: u32,
    velocity_changes: Vec<(u32, crate::mover::VelocityChange)>,
    script_modifiers: crate::mover_modifiers::ModifierTimeline,
    script_move_active: bool,
    combat_motion_tick: Option<u32>,
    anchor_return: Option<[f64; 3]>,
    rejoin_retry_tick: u32,
    rejoin_failures: u8,
    ally_separation: [f64; 2],
}

mod movement;
#[cfg(test)]
mod tests;

impl Bot {
    pub(crate) fn scene_enemy(
        entity: u32,
        definition: &crate::npc_catalog::NpcDefinition,
        team: u8,
        position: [f64; 3],
        yaw: f64,
        walk: BotWalk,
        tick: u32,
    ) -> Self {
        let mut bot = Self::new(
            entity,
            Arc::new(BotSpawn {
                hero: definition.hero,
                body: definition.body,
                name: definition.name.clone(),
                team,
                health: definition.pools.total(),
                position,
                yaw: s16((yaw * 65536.0 / 360.0).round_ties_even()) as i32,
                placement_graphs: Vec::new(),
                route: Vec::new(),
                initial_index: 0,
                hero_body: false,
            }),
            walk,
        );
        bot.records_from = Some(tick.saturating_add(BOT_RECORD_DELAY));
        bot
    }

    /// Spawn a Lua Workshop custom bot at an arbitrary map position.
    #[cfg(feature = "lua-mods")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mod_spawned(
        entity: u32,
        hero: u64,
        body: u64,
        name: String,
        team: u8,
        health: f64,
        position: [f64; 3],
        yaw: i32,
        tick: u32,
    ) -> Self {
        let mut bot = Self::new(
            entity,
            Arc::new(BotSpawn {
                hero,
                body,
                name,
                team,
                health,
                position,
                yaw,
                placement_graphs: Vec::new(),
                route: Vec::new(),
                initial_index: 0,
                hero_body: false,
            }),
            BotWalk::default(),
        );
        bot.records_from = Some(tick.saturating_add(1));
        bot
    }

    #[allow(clippy::too_many_arguments)]
    pub fn practice_target(
        entity: u32,
        hero: u64,
        body: u64,
        name: String,
        health: f64,
        position: [f64; 3],
        yaw: f64,
        walk: BotWalk,
        tick: u32,
    ) -> Self {
        let mut bot = Self::new(
            entity,
            Arc::new(BotSpawn {
                hero,
                body,
                name,
                team: 1,
                health,
                position,
                yaw: s16((yaw * 65536.0 / 360.0).round_ties_even()) as i32,
                placement_graphs: Vec::new(),
                route: Vec::new(),
                initial_index: 0,
                hero_body: true,
            }),
            walk,
        );
        bot.records_from = Some(tick.saturating_add(1));
        bot
    }

    #[cfg(feature = "lua-mods")]
    pub(crate) fn pitch(&self) -> i32 {
        self.pitch
    }

    #[cfg(feature = "lua-mods")]
    pub(crate) fn set_mod_facing(&mut self, yaw_degrees: f64, pitch_degrees: f64, tick: u32) {
        if yaw_degrees.is_finite() {
            self.yaw = s16((yaw_degrees * YAW_UNITS / 360.0).round_ties_even());
        }
        if pitch_degrees.is_finite() {
            self.pitch = (pitch_degrees.clamp(-89.0, 89.0) * YAW_UNITS / 360.0).round() as i32;
        }
        self.moved_tick = Some(tick);
    }

    #[cfg(feature = "lua-mods")]
    pub(crate) fn set_mod_velocity(&mut self, velocity: [f64; 3], tick: u32) {
        if velocity.iter().all(|v| v.is_finite()) {
            self.velocity = velocity;
            self.moved_tick = Some(tick);
        }
    }

    /// Perform a rhythmic dance spin + celebratory bob visible to all players.
    #[cfg(feature = "lua-mods")]
    pub(crate) fn step_mod_dance(&mut self, tick: u32, base_y: f64) {
        if self.dead {
            return;
        }
        self.stop_objective(tick);
        // Smooth rhythmic rotation (~180 deg/s) and subtle bounce
        self.yaw = s16(self.yaw + (YAW_UNITS / 120.0));
        let phase = (f64::from(tick % 30) / 30.0) * consts::TAU;
        self.position[1] = base_y + phase.sin().abs() * 0.35;
        self.pitch = (phase.cos() * 1400.0) as i32;
        self.velocity = [0.0, 0.0, 0.0];
        self.moved_tick = Some(tick);
    }

    /// Move a Workshop bot smoothly toward a target world position (`follow` mode).
    #[cfg(feature = "lua-mods")]
    pub(crate) fn step_mod_follow(&mut self, tick: u32, target: [f64; 3], speed_scale: f64) {
        if self.dead {
            return;
        }
        let dx = target[0] - self.position[0];
        let dz = target[2] - self.position[2];
        let dist = dx.hypot(dz);
        if dist <= 2.5 {
            self.yaw = heading([dx, dz]);
            self.velocity = [0.0; 3];
            self.moved_tick = Some(tick);
            return;
        }
        let dt = TICK_PERIOD.as_secs_f64();
        let speed = self.walk.speed * speed_scale.clamp(0.1, 10.0);
        let step = (speed * dt).min(dist - 2.0).max(0.0);
        let nx = dx / dist;
        let nz = dz / dist;
        self.position[0] += nx * step;
        self.position[2] += nz * step;
        self.yaw = heading([nx, nz]);
        self.velocity = [nx * speed, 0.0, nz * speed];
        self.moved_tick = Some(tick);
    }

    /// Persistent controller entity ID for a seated bot across respawns.
    pub fn controller(&self) -> Option<u32> {
        self.slot
            .map(|slot| 0xa000_0000 | ((0x80 + u32::from(slot)) << 8))
    }

    pub(in crate::game_bots) fn new(entity: u32, spawn: Arc<BotSpawn>, walk: BotWalk) -> Self {
        let index = if spawn.route.is_empty() {
            0
        } else {
            spawn.initial_index.rem_euclid(spawn.route.len() as i64) as usize
        };
        Self {
            entity,
            slot: None,
            position: spawn.position,
            yaw: f64::from(spawn.yaw),
            pitch: 0,
            velocity: [0.0; 3],
            movement_flags: 0,
            dead: false,
            walk,
            pace: 0.0,
            direction: [0.0, 1.0],
            index,
            wait: 0.0,
            target: None,
            waypoints: VecDeque::new(),
            walk_route: None,
            patrol_rejoin: None,
            collision: None,
            movement_blockers: None,
            plans: None,
            start: spawn.position,
            keys: false,
            turning: 0.0,
            held: [0; 2],
            last_held: [0; 2],
            input_tick: None,
            moved_tick: None,
            last_tick: None,
            records_from: None,
            hitbox_ready_from: None,
            patrol_failed: false,
            stunned_until: 0,
            velocity_changes: Vec::new(),
            script_modifiers: Default::default(),
            script_move_active: false,
            combat_motion_tick: None,
            anchor_return: None,
            rejoin_retry_tick: 0,
            rejoin_failures: 0,
            ally_separation: [0.0; 2],
            spawn,
        }
    }

    pub(crate) fn set_breakables(
        &mut self,
        breakables: Arc<crate::collision_scene::BreakableState>,
    ) {
        if let Some(collision) = &mut self.collision {
            collision.body.set_breakables(breakables);
        }
    }

    pub(crate) fn attach_collision(
        &mut self,
        settings: &MoverSettings,
        world: Arc<ContactWorld>,
        category: u16,
        ground: impl FnMut(f64, f64, f64, f64) -> Option<f64>,
    ) {
        self.attach_scene_collision(settings, None, world, category, ground);
    }

    pub(crate) fn attach_scene_collision(
        &mut self,
        settings: &MoverSettings,
        scene: Option<&CollisionScene>,
        world: Arc<ContactWorld>,
        category: u16,
        mut ground: impl FnMut(f64, f64, f64, f64) -> Option<f64>,
    ) {
        self.collision = Some(PatrolCollision {
            body: standing_body(settings, Arc::clone(&world), self.position, category),
            lift: pogo(settings, false) as f32,
            trace: None,
        });
        let count = self.spawn.route.len();
        if count != 0 {
            let nav = scene.map(|s| (s, world.as_ref(), settings.nav_agent(category)));
            let first_index = (self.index + 1) % count;
            self.plans = Some(Arc::new(PatrolPlans {
                first_index,
                first: self.detour(
                    self.position,
                    self.spawn.route[first_index],
                    nav,
                    &mut ground,
                ),
                legs: (0..count)
                    .map(|index| {
                        let from = self.spawn.route[(index + count - 1) % count];
                        self.detour(from, self.spawn.route[index], nav, &mut ground)
                    })
                    .collect(),
            }));
        }
    }

    pub(crate) fn enable_contact_trace(&mut self) {
        if let Some(collision) = &mut self.collision {
            collision.trace.get_or_insert_with(Box::default);
        }
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub(crate) fn last_contact_clip(&self) -> Option<ContactClip> {
        self.collision.as_ref()?.trace.as_ref()?.last_clip
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub(crate) fn debug_contact_normals(&self) -> Vec<crate::game_debug::DebugContactNormal> {
        let Some(trace) = self
            .collision
            .as_ref()
            .and_then(|collision| collision.trace.as_ref())
        else {
            return Vec::new();
        };
        trace
            .last_normals
            .iter()
            .copied()
            .map(|mut contact| {
                contact.entity = self.entity;
                contact
            })
            .collect()
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub(crate) fn debug_route(&self) -> Option<crate::game_debug::DebugBotRoute> {
        if self.spawn.route.is_empty() && self.target.is_none() && self.waypoints.is_empty() {
            return None;
        }
        let truncated = self.spawn.route.len() > crate::game_debug::MAX_DEBUG_ROUTE_WAYPOINTS
            || self.waypoints.len() > crate::game_debug::MAX_DEBUG_ROUTE_WAYPOINTS;
        Some(crate::game_debug::DebugBotRoute {
            entity: self.entity,
            kind: "patrol",
            patrol_index: (!self.spawn.route.is_empty()).then_some(self.index),
            waypoints: self
                .spawn
                .route
                .iter()
                .copied()
                .take(crate::game_debug::MAX_DEBUG_ROUTE_WAYPOINTS)
                .collect(),
            target: self.target,
            target_entity: None,
            path: self
                .waypoints
                .iter()
                .copied()
                .take(crate::game_debug::MAX_DEBUG_ROUTE_WAYPOINTS)
                .collect(),
            truncated,
        })
    }

    pub(in crate::game_bots) fn detour(
        &self,
        from: [f64; 3],
        target: [f64; 3],
        nav: Option<(&CollisionScene, &ContactWorld, crate::navigation::NavAgent)>,
        ground: &mut impl FnMut(f64, f64, f64, f64) -> Option<f64>,
    ) -> Detour {
        let Some(collision) = &self.collision else {
            return [None; 2];
        };
        let same_floor = |point: [f64; 3]| (point[1] - from[1]).abs() <= ARRIVED;
        let distance = planar_distance(from, target);
        if distance <= ARRIVED || !same_floor(target) || collision.clear(from, target) {
            return [None; 2];
        }
        let hint = self
            .spawn
            .route
            .iter()
            .copied()
            .filter(|&point| {
                same_floor(point)
                    && planar_distance(from, point) > ARRIVED
                    && planar_distance(point, target) > ARRIVED
                    && collision.supported(from, point, STEP_UP, ground)
                    && collision.supported(point, target, STEP_UP, ground)
            })
            .min_by(|&a, &b| {
                let length = |point| planar_distance(from, point) + planar_distance(point, target);
                length(a).total_cmp(&length(b))
            });
        if hint.is_some() {
            return [hint, None];
        }

        // Try a body-width lane to either side. Each leg must fit the same
        // capsule and stay supported by the same floor as ordinary movement.
        let [x, _, z] = from;
        let [tx, _, tz] = target;
        let scale = 2.0 * f64::from(collision.body.radius()) / distance;
        for sign in [1.0, -1.0] {
            let offset = [(tz - z) * scale * sign, 0.0, (x - tx) * scale * sign];
            let side = |point: [f64; 3]| std::array::from_fn(|axis| point[axis] + offset[axis]);
            let [a, b] = [side(from), side(target)];
            if collision.supported(from, a, ARRIVED, ground)
                && collision.supported(a, b, ARRIVED, ground)
                && collision.supported(b, target, ARRIVED, ground)
            {
                return [Some(a), Some(b)];
            }
        }
        if let Some((scene, world, agent)) = nav {
            if let PathQuery::Found(path) = find_path(
                scene,
                Some(world),
                &agent,
                from,
                target,
                &PathOptions::default(),
            ) {
                if path.len() == 3 {
                    return [Some(path[1]), None];
                } else if path.len() >= 4 {
                    return [Some(path[1]), Some(path[path.len() - 2])];
                }
            }
        }
        [None; 2]
    }

    pub(in crate::game_bots) fn planned_detour(&self, previous: usize) -> Detour {
        let Some(plans) = &self.plans else {
            return [None; 2];
        };
        if self.index != (previous + 1) % self.spawn.route.len() {
            // The cached leg belongs to the authored cyclic edge only.
            return [None; 2];
        }
        if self.index == plans.first_index && self.position == self.spawn.position {
            return plans.first;
        }
        let from = self.spawn.route[previous];
        if planar_distance(self.position, from) <= ARRIVED
            && (self.position[1] - from[1]).abs() <= STEP_UP
        {
            plans.legs[self.index]
        } else {
            [None; 2]
        }
    }

    /// The floor provider can give a surface Y within the top and bottom
    /// probe bounds. A missing surface uses the authored hint heights.
    pub(crate) fn step(
        &mut self,
        tick: u32,
        script: &PatrolScript,
        mut ground: impl FnMut(f64, f64, f64, f64) -> Option<f64>,
    ) -> io::Result<()> {
        if self.script_move_active && !self.dead {
            self.last_tick = Some(tick);
            return Ok(());
        }
        // Apply passive gravity whenever a collision-backed bot is unsupported over empty air
        // (e.g. knocked off a cliff or ledge) instead of letting patrol/anchor logic walk mid-air.
        if !self.dead && self.collision.is_some() {
            let [x, y, z] = self.position;
            if ground(x, z, y + ARRIVED, y - STEP_UP).is_none() {
                let dt = TICK_PERIOD.as_secs_f64();
                let mut velocity = self.velocity;
                velocity[1] = (velocity[1]
                    - crate::mover_kinematics::WORLD_GRAVITY * GRAVITY_SCALE * dt)
                    .max(-30.0);
                let from = self.position;
                let intended = [
                    from[0] + velocity[0] * dt,
                    from[1] + velocity[1] * dt,
                    from[2] + velocity[2] * dt,
                ];
                let blockers = self.movement_blocker_snapshot(tick);
                let blocker_slice = blockers.as_deref().unwrap_or(&[]);
                let mut after = if let Some(collision) = self.collision.as_mut() {
                    match collision.try_advance(
                        tick,
                        from,
                        intended,
                        dt,
                        blocker_slice,
                        Some(&mut velocity),
                    ) {
                        Ok(next) => next,
                        Err(_) => intended,
                    }
                } else {
                    intended
                };
                if let Some(floor_y) = ground(
                    after[0],
                    after[2],
                    from[1] + STEP_UP,
                    after[1].min(from[1]) - 0.15,
                ) {
                    if after[1] <= floor_y + 0.02 && velocity[1] <= 0.0 {
                        after[1] = floor_y;
                        velocity[1] = 0.0;
                        self.movement_flags &= !IN_AIR;
                    } else {
                        self.movement_flags |= IN_AIR;
                    }
                } else {
                    self.movement_flags |= IN_AIR;
                }
                self.position = after;
                self.velocity = velocity;
                self.target = None;
                self.waypoints.clear();
                self.held = [0; 2];
                self.last_tick = Some(tick);
                self.moved_tick = Some(tick);
                return Ok(());
            }
        }
        let sep = std::mem::take(&mut self.ally_separation);
        if !self.dead && sep != [0.0; 2] && !self.is_stunned(tick) {
            let dt = TICK_PERIOD.as_secs_f64();
            let [x, y, z] = self.position;
            let nx = x + sep[0];
            let nz = z + sep[1];
            let ny = ground(nx, nz, y + STEP_UP, y - DROP).unwrap_or(y);
            let intended = [nx, ny, nz];
            let blockers = self.movement_blocker_snapshot(tick);
            let after = self.collision.as_mut().map_or(intended, |collision| {
                collision.advance(
                    tick,
                    self.position,
                    intended,
                    dt,
                    blockers.as_deref().unwrap_or(&[]),
                )
            });
            if after != self.position {
                self.position = after;
                self.moved_tick = Some(tick);
            }
        }
        if !self.patrol_active() {
            if !self.dead && self.anchor_return.is_some() && self.walk_route.is_none() {
                if self.is_stunned(tick) {
                    self.last_tick = Some(tick);
                    self.stop_objective(tick);
                    return Ok(());
                }
                let ticks = self
                    .last_tick
                    .map_or(1, |last| tick.saturating_sub(last))
                    .min(CATCH_UP)
                    .min(if self.stunned_until == 0 {
                        u32::MAX
                    } else {
                        tick.saturating_sub(self.stunned_until.saturating_sub(1))
                    });
                if ticks == 0 {
                    return Ok(());
                }
                self.last_tick = Some(tick);
                self.step_anchor_return(tick, ticks, &mut ground);
            }
            return Ok(());
        }
        if self.is_stunned(tick) {
            self.last_tick = Some(tick);
            self.stop_objective(tick);
            return Ok(());
        }
        let ticks = self
            .last_tick
            .map_or(1, |last| tick.saturating_sub(last))
            .min(CATCH_UP)
            .min(if self.stunned_until == 0 {
                u32::MAX
            } else {
                tick.saturating_sub(self.stunned_until.saturating_sub(1))
            });
        if ticks == 0 {
            return Ok(());
        }
        let first_step = self.last_tick.is_none();
        self.last_tick = Some(tick);
        let result = self.step_patrol(tick, ticks, first_step, script, &mut ground);
        if result.is_err() {
            self.patrol_failed = true;
            self.keys = false;
            self.held = [0; 2];
            self.stand();
            self.moved_tick = Some(tick);
        }
        result
    }

    pub(crate) fn is_stunned(&self, tick: u32) -> bool {
        !self.dead && tick < self.stunned_until
    }

    pub(crate) fn stun_for(&mut self, tick: u32, ticks: u32) {
        if self.dead || ticks == 0 {
            return;
        }
        self.stunned_until = self.stunned_until.max(tick.saturating_add(ticks));
        self.stop_objective(tick);
    }

    pub(crate) fn clear_stun(&mut self) {
        self.stunned_until = 0;
    }

    pub fn patrol_active(&self) -> bool {
        !self.spawn.route.is_empty() && !self.dead && !self.patrol_failed
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_walker(target: [f64; 3]) -> Self {
        Self::new(
            BOT_ENTITY,
            Arc::new(BotSpawn {
                hero: 0x02e0_0000_0000_016b,
                name: "Training Bot".into(),
                body: 0x0400_0000_0000_1403,
                team: 1,
                health: 200.0,
                position: [0.0; 3],
                yaw: 0,
                placement_graphs: Vec::new(),
                route: vec![[0.0; 3], target],
                initial_index: 0,
                hero_body: false,
            }),
            BotWalk::from_mover(4.5, 1.0, 15.0),
        )
    }

    pub(in crate::game_bots) fn ai_actor_snapshot(&self, tick: u32) -> AiActorSnapshot {
        AiActorSnapshot {
            entity: self.entity,
            generation: None,
            team: self.spawn.team,
            position: self.position,
            yaw: self.yaw,
            alive: !self.dead,
            health: self.spawn.health,
            max_health: self.spawn.health,
            stunned: self.is_stunned(tick),
            patrol: Some(AiPatrolSnapshot {
                route_index: self.index,
                route_count: self.spawn.route.len(),
                wait_seconds: self.wait,
                walking: self.keys,
            }),
        }
    }

    pub(in crate::game_bots) fn step_patrol(
        &mut self,
        tick: u32,
        ticks: u32,
        first_step: bool,
        script: &PatrolScript,
        ground: &mut impl FnMut(f64, f64, f64, f64) -> Option<f64>,
    ) -> io::Result<()> {
        let blockers = self.movement_blocker_snapshot(tick);
        let blockers = blockers.as_deref().unwrap_or(&[]);
        if first_step {
            self.wait = script.wait(self.ai_actor_snapshot(tick), WaitEvent::Spawn, tick)?;
        }
        let dt = TICK_PERIOD.as_secs_f64();
        for at in tick - (ticks - 1)..=tick {
            self.tick(at, dt, script, ground, blockers)?;
        }
        Ok(())
    }

    pub(in crate::game_bots) fn tick(
        &mut self,
        tick: u32,
        dt: f64,
        script: &PatrolScript,
        ground: &mut impl FnMut(f64, f64, f64, f64) -> Option<f64>,
        blockers: &[CapsulePose],
    ) -> io::Result<()> {
        let before = (self.position, self.yaw.round_ties_even());
        self.held = [0; 2];
        if !self.keys {
            self.wait -= dt;
            if self.target.is_none() && self.wait <= EPSILON {
                let previous = self.index;
                self.index = script.think(self.ai_actor_snapshot(tick), tick)?;
                let goal = self.spawn.route[self.index];
                let detour = self.planned_detour(previous);
                self.waypoints.extend(detour.into_iter().flatten());
                self.target = Some(self.waypoints.pop_front().unwrap_or(goal));
                if self.target != Some(goal) {
                    self.waypoints.push_back(goal);
                }
                self.start = self.position;
                self.keys = true;
                self.turning = 0.0;
            }
        }
        if self.keys {
            self.walk(tick, dt, script, ground, blockers)?;
        } else {
            if self.target.is_some() {
                self.slide(tick, dt, ground, blockers);
            }
            if self.turning > EPSILON {
                self.turning -= dt;
                self.turn(dt);
            }
        }
        if (self.position, self.yaw.round_ties_even()) != before {
            self.moved_tick = Some(tick);
        }
        Ok(())
    }

    pub(in crate::game_bots) fn walk(
        &mut self,
        tick: u32,
        dt: f64,
        script: &PatrolScript,
        ground: &mut impl FnMut(f64, f64, f64, f64) -> Option<f64>,
        blockers: &[CapsulePose],
    ) -> io::Result<()> {
        let mut offset = self.to_target();
        let mut distance = offset[0].hypot(offset[1]);
        if distance <= ARRIVED {
            if let Some(goal) = self.waypoints.pop_front() {
                self.target = Some(goal);
                self.start = self.position;
                offset = self.to_target();
                distance = offset[0].hypot(offset[1]);
            }
        }
        if distance <= ARRIVED {
            self.wait = script.wait(self.ai_actor_snapshot(tick), WaitEvent::Release, tick)?;
            self.keys = false;
            self.stand();
            return Ok(());
        }
        let pace = self.walk.speed.min(self.pace + self.walk.acceleration * dt);
        let mut stride = pace * dt;
        let stop = self
            .waypoints
            .is_empty()
            .then(|| self.slide_length(pace, dt))
            .filter(|&slide| distance - stride <= slide);
        if let Some(slide) = stop {
            // Resolve the decision before publishing this tick's steering.
            self.wait = script.wait(self.ai_actor_snapshot(tick), WaitEvent::Release, tick)?;
            stride = (distance - slide).max(0.0);
            self.keys = false;
            self.turning = TURN_AFTER;
        }
        self.direction = offset.map(|axis| axis / distance);
        self.turn(dt);
        self.pace = pace;
        self.held = throttles(self.yaw, self.direction);
        self.last_held = self.held;
        self.input_tick = Some(tick);
        self.advance(tick, stride, distance, ground, blockers);
        Ok(())
    }

    pub(in crate::game_bots) fn slide(
        &mut self,
        tick: u32,
        dt: f64,
        ground: &mut impl FnMut(f64, f64, f64, f64) -> Option<f64>,
        blockers: &[CapsulePose],
    ) {
        self.pace = (self.pace - self.walk.brake * dt).max(0.0);
        let [dx, dz] = self.to_target();
        let distance = dx.hypot(dz);
        if self.pace > 0.0
            && distance > EPSILON
            && self.advance(tick, self.pace * dt, distance, ground, blockers) < distance - EPSILON
        {
            return;
        }
        self.stand();
    }

    pub(in crate::game_bots) fn stand(&mut self) {
        self.pace = 0.0;
        self.velocity = [0.0; 3];
        self.target = None;
        self.waypoints.clear();
    }

    pub(in crate::game_bots) fn to_target(&self) -> [f64; 2] {
        let [tx, _, tz] = self.target.expect("a walking bot has a target");
        [tx - self.position[0], tz - self.position[2]]
    }

    pub(in crate::game_bots) fn slide_length(&self, pace: f64, dt: f64) -> f64 {
        let slow = self.walk.brake * dt;
        let mut pace = pace - slow;
        let mut length = 0.0;
        if slow <= 0.0 && pace > 0.0 {
            return f64::INFINITY;
        }
        for _ in 0..CATCH_UP {
            if pace <= 0.0 {
                return length;
            }
            length += pace * dt;
            pace -= slow;
        }
        // Invalid or extremely weak braking must not stall the tick.
        f64::INFINITY
    }

    pub(in crate::game_bots) fn turn(&mut self, dt: f64) {
        let left = s16(heading(self.direction) - self.yaw);
        let units = TURN_RATE * dt;
        self.yaw = s16(self.yaw + left.clamp(-units, units));
    }

    pub(in crate::game_bots) fn advance(
        &mut self,
        tick: u32,
        mut stride: f64,
        distance: f64,
        ground: &mut impl FnMut(f64, f64, f64, f64) -> Option<f64>,
        blockers: &[CapsulePose],
    ) -> f64 {
        let dt = TICK_PERIOD.as_secs_f64();
        let [x, y, z] = self.position;
        let [dx, dz] = self.direction;
        let probe = stride.min(distance);
        let probe_y = self.floor(x + dx * probe, y, z + dz * probe, ground);
        let rise = (probe_y - y).abs();
        if 0.0 < rise && rise <= MAX_SLOPE * probe {
            stride *= probe / probe.hypot(rise);
        }
        let reuse_probe = stride == probe && stride < distance;
        let [nx, nz] = if stride >= distance {
            stride = distance;
            let [tx, _, tz] = self.target.expect("a walking bot has a target");
            [tx, tz]
        } else {
            [x + dx * stride, z + dz * stride]
        };
        let ny = if reuse_probe {
            probe_y
        } else {
            self.floor(nx, y, nz, ground)
        };
        let intended = [nx, ny, nz];
        let [nx, ny, nz] = self.collision.as_mut().map_or(intended, |collision| {
            collision.advance(tick, self.position, intended, dt, blockers)
        });
        self.position = [nx, ny, nz];
        self.velocity = [(nx - x) / dt, (ny - y) / dt, (nz - z) / dt];
        if self.position == intended {
            stride
        } else {
            ((nx - x) * dx + (nz - z) * dz).max(0.0)
        }
    }

    pub(in crate::game_bots) fn floor(
        &self,
        x: f64,
        y: f64,
        z: f64,
        ground: &mut impl FnMut(f64, f64, f64, f64) -> Option<f64>,
    ) -> f64 {
        if let Some(height) = ground(x, z, y + STEP_UP, y - DROP) {
            return height;
        }
        if self.collision.is_some() {
            // Never float a collision-backed bot back up toward a target over missing ground.
            return y;
        }
        let [sx, sy, sz] = self.start;
        let [tx, ty, tz] = self.target.expect("a walking bot has a target");
        let whole = (tx - sx).hypot(tz - sz);
        let gone = if whole <= 0.0 {
            1.0
        } else {
            ((x - sx).hypot(z - sz) / whole).min(1.0)
        };
        sy + (ty - sy) * gone
    }

    pub fn walking(&self) -> bool {
        self.target.is_some()
    }

    pub fn died(&mut self, tick: u32) {
        self.dead = true;
        self.walk_route = None;
        self.patrol_rejoin = None;
        self.anchor_return = None;
        self.rejoin_retry_tick = 0;
        self.rejoin_failures = 0;
        self.ally_separation = [0.0; 2];
        self.movement_blockers = None;
        self.clear_velocity_changes();
        self.script_modifiers = Default::default();
        self.keys = false;
        self.held = [0; 2];
        self.stand();
        self.moved_tick = Some(tick);
    }

    pub(crate) fn spawn_hitbox_ready(&self, tick: u32) -> bool {
        !self.dead && self.hitbox_ready_from.is_none_or(|ready| tick >= ready)
    }

    pub(crate) fn set_ally_separation(&mut self, delta: [f64; 2]) {
        self.ally_separation = delta;
    }

    pub(crate) fn has_anchor_return(&self) -> bool {
        !self.dead && self.anchor_return.is_some()
    }

    pub fn respawned(&self, entity: u32, records_from: u32) -> Self {
        let mut fresh = Self::new(entity, Arc::clone(&self.spawn), self.walk);
        fresh.slot = self.slot;
        fresh.collision = self.collision.as_ref().map(|collision| PatrolCollision {
            body: collision
                .body
                .fresh_at(standing_origin(fresh.position, collision.lift)),
            lift: collision.lift,
            trace: collision.trace.as_ref().map(|_| Box::default()),
        });
        fresh.plans = self.plans.clone();
        fresh.records_from = Some(records_from);
        fresh.hitbox_ready_from = Some(records_from);
        fresh
    }

    /// Respawn a resurrected bot directly at its fallen location instead of its spawn anchor.
    pub fn respawned_at(
        &self,
        entity: u32,
        records_from: u32,
        position: [f64; 3],
        yaw: f64,
    ) -> Self {
        let mut fresh = self.respawned(entity, records_from);
        fresh.position = position;
        fresh.yaw = yaw;
        if let Some(collision) = &mut fresh.collision {
            collision
                .body
                .teleport(standing_origin(position, collision.lift));
        }
        fresh
    }

    pub fn record_due(&self, tick: u32, every: u32) -> bool {
        if self.records_from.is_some_and(|from| tick < from) {
            return false;
        }
        if self.walking()
            || self
                .moved_tick
                .is_some_and(|moved| tick.saturating_sub(moved) < SETTLE_TICKS)
        {
            return true;
        }
        let every = every.max(1);
        let period = (SETTLE_TICKS / every).max(1);
        (tick / every) % period == self.entity % period
    }

    pub(crate) fn apply_encounter_facing(&mut self, [x, _, z]: [f64; 3], tick: u32) {
        if self.dead || (x == 0.0 && z == 0.0) {
            return;
        }
        let yaw = heading([x, z]);
        if self.yaw != yaw {
            self.yaw = yaw;
            self.moved_tick = Some(tick);
        }
    }

    pub(crate) fn queue_velocity_changes(
        &mut self,
        changes: Vec<(u32, crate::mover::VelocityChange)>,
    ) {
        for (frame, change) in changes {
            crate::mover::Mover::push_merged_velocity_change(
                &mut self.velocity_changes,
                frame,
                change,
            );
        }
    }
}
