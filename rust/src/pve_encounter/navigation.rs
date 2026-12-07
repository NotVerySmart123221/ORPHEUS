//! Incremental collision routing for Junkenstein's gate attackers.

use std::{
    cmp::{Ordering, Reverse},
    collections::{BTreeMap, BinaryHeap, HashMap, VecDeque},
    path::PathBuf,
    sync::OnceLock,
};

use serde::Deserialize;

use crate::{
    accounts::parse_guid,
    collision_index::TriangleIndex,
    collision_scene::CollisionScene,
    commands::Command,
    game_bots::Bot,
    game_clock::TICK_PERIOD,
    game_hitscan::{TargetPose, aim_direction},
    mover::{Mover, VelocityChange},
    mover_posture::IN_AIR,
    mover_settings::MoverSettings,
    projectile_flight::{gravity_step, launch_velocity},
    pve_encounter::spawn::walk_edge,
    static_ray::{along, capsule_entry_distance, norm},
};

#[derive(Deserialize)]
struct RawBalconyExit {
    hero: String,
    position: [f64; 3],
    exit_yaw: i32,
    exit_ticks: u32,
}

#[derive(Clone, Copy, Debug, Deserialize)]
struct NpcNavProfile {
    #[serde(default)]
    gate_reach: Option<f64>,
    #[serde(default)]
    firing_range: Option<f64>,
    #[serde(default)]
    primary_range: Option<f64>,
    #[serde(default)]
    secondary_min: Option<f64>,
    #[serde(default)]
    uses_grenade_arc: bool,
}

#[derive(Deserialize)]
struct RawNpcCombatProfiles {
    balcony_exit: RawBalconyExit,
    profiles: BTreeMap<String, NpcNavProfile>,
}

struct BalconyExitConfig {
    hero: u64,
    position: [f64; 3],
    exit_yaw: i32,
    exit_ticks: u32,
}

struct NpcCombatProfiles {
    balcony_exit: BalconyExitConfig,
    profiles: BTreeMap<u64, NpcNavProfile>,
}

fn load_npc_profiles_json() -> String {
    let candidates = [
        std::env::var_os("ORPHEUS_RUNTIME_DIR").map(PathBuf::from),
        orpheus_assets::cache::default_runtime_dir(),
    ];
    for dir in candidates.into_iter().flatten() {
        let path = dir.join(orpheus_assets::npc_profiles::NPC_PROFILES);
        if let Ok(text) = std::fs::read_to_string(path) {
            return text;
        }
    }
    include_str!("../../../fixtures/behavior/npc-combat-profiles-fallback-v1.json").to_owned()
}

fn npc_profiles() -> &'static NpcCombatProfiles {
    static TABLE: OnceLock<NpcCombatProfiles> = OnceLock::new();
    TABLE.get_or_init(|| {
        let raw_text = load_npc_profiles_json();
        let raw: RawNpcCombatProfiles = serde_json::from_str(&raw_text)
            .or_else(|_| {
                serde_json::from_str(include_str!(
                    "../../../fixtures/behavior/npc-combat-profiles-fallback-v1.json"
                ))
            })
            .expect("valid npc_combat_profiles_174.json");
        let balcony_hero = parse_guid(&raw.balcony_exit.hero).unwrap_or(0);
        let profiles = raw
            .profiles
            .into_iter()
            .filter_map(|(k, v)| Some((parse_guid(&k)?, v)))
            .collect();
        NpcCombatProfiles {
            balcony_exit: BalconyExitConfig {
                hero: balcony_hero,
                position: raw.balcony_exit.position,
                exit_yaw: raw.balcony_exit.exit_yaw,
                exit_ticks: raw.balcony_exit.exit_ticks,
            },
            profiles,
        }
    })
}

fn npc_nav_profile(hero: u64) -> Option<NpcNavProfile> {
    npc_profiles().profiles.get(&hero).copied()
}

pub(crate) fn is_pursuit_boss(hero: u64) -> bool {
    npc_nav_profile(hero).is_some_and(|p| p.firing_range.is_some() || p.uses_grenade_arc)
}

pub(crate) fn uses_grenade_arc(hero: u64) -> bool {
    npc_nav_profile(hero).is_some_and(|p| p.uses_grenade_arc)
}

pub(crate) fn is_contact_detonator(hero: u64) -> bool {
    npc_nav_profile(hero).is_some_and(|p| p.gate_reach.is_some_and(|r| r >= 5.0))
}

const REPLAN_TICKS: u32 = 30;
const SEARCH_POP_BUDGET: usize = 16;
const MAX_VISITED: usize = 2048;
const GRID_LIMIT: i32 = 32;
const HORIZON: f64 = 24.0;
const ARRIVAL_MARGIN: f64 = 0.05;
const WAYPOINT_TOLERANCE: f64 = 0.02;
const DIRECTIONS: [(i32, i32); 8] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
];

type Point = [f64; 3];
type Address = (i32, i32, i32);

#[derive(PartialEq)]
struct QueueEntry {
    score: f64,
    cost: f64,
    address: Address,
}

impl Eq for QueueEntry {}

impl PartialOrd for QueueEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueueEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.score
            .total_cmp(&other.score)
            .then_with(|| self.cost.total_cmp(&other.cost))
            .then_with(|| self.address.cmp(&other.address))
    }
}

struct Visit {
    point: Point,
    cost: f64,
    parent: Option<Address>,
    visited: bool,
}

struct Search {
    start: Point,
    frontier: BinaryHeap<Reverse<QueueEntry>>,
    visits: HashMap<Address, Visit>,
    visited: usize,
}

fn distance(from: Point, to: Point) -> f64 {
    norm(std::array::from_fn(|axis| from[axis] - to[axis]))
}

pub(crate) enum ReaperExit {
    Waiting,
    Walking { start: u32, mover: Box<Mover> },
}

impl ReaperExit {
    pub(crate) fn queue_velocity_change(&mut self, frame: u32, change: VelocityChange) -> bool {
        let Self::Walking { mover, .. } = self else {
            return false;
        };
        mover.queue_velocity_change(frame, change);
        true
    }

    #[cfg(any(test, feature = "inspector"))]
    pub(crate) fn debug_mover(&self) -> Option<&Mover> {
        match self {
            Self::Waiting => None,
            Self::Walking { mover, .. } => Some(mover),
        }
    }

    pub(crate) fn at_spawn(bot: &Bot) -> Option<Self> {
        let balcony = &npc_profiles().balcony_exit;
        (bot.spawn.hero == balcony.hero && distance(bot.position, balcony.position) < 0.25)
            .then_some(Self::Waiting)
    }

    /// Keep gravity active after forward input ends until the body lands.
    pub(crate) fn step(
        &mut self,
        bot: &mut Bot,
        rays: &TriangleIndex,
        tick: u32,
        can_walk: bool,
        new_mover: impl FnOnce(&Bot) -> std::io::Result<Option<Mover>>,
    ) -> std::io::Result<bool> {
        if bot.dead {
            return Ok(true);
        }
        if matches!(self, Self::Waiting) {
            if !can_walk || bot.has_combat_motion() {
                return Ok(false);
            }
            let Some(mover) = new_mover(bot)? else {
                return Ok(true);
            };
            *self = Self::Walking {
                start: tick,
                mover: Box::new(mover),
            };
        }
        let Self::Walking { start, mover } = self else {
            unreachable!();
        };
        let balcony = &npc_profiles().balcony_exit;
        let elapsed = tick.saturating_sub(*start);
        mover
            .step_against(
                rays,
                Command {
                    frame: tick,
                    yaw: balcony.exit_yaw,
                    forward: if can_walk && elapsed < balcony.exit_ticks {
                        i8::MAX
                    } else {
                        0
                    },
                    ..Command::default()
                },
                TICK_PERIOD.as_secs_f64(),
                bot.movement_blockers(tick),
                |_, _| {},
            )
            .map_err(std::io::Error::other)?;
        let pose = mover.pose();
        bot.apply_objective_pose(pose, tick);
        let landed = pose.flags & IN_AIR == 0
            && (pose.position[1] < balcony.position[1] - 3.0 || elapsed >= balcony.exit_ticks);
        if landed {
            bot.stop_objective(tick);
        }
        Ok(landed)
    }
}

fn address(x: i32, z: i32, y: f64) -> Address {
    (x, z, (y * 8.0).round_ties_even() as i32)
}

impl Search {
    fn new(start: Point, score: f64) -> Self {
        let origin = address(0, 0, start[1]);
        Self {
            start,
            frontier: BinaryHeap::from([Reverse(QueueEntry {
                score,
                cost: 0.0,
                address: origin,
            })]),
            visits: HashMap::from([(
                origin,
                Visit {
                    point: start,
                    cost: 0.0,
                    parent: None,
                    visited: false,
                },
            )]),
            visited: 0,
        }
    }

    /// Pending searches retain the frontier. An empty result means exhaustion.
    fn advance(
        &mut self,
        collision: &CollisionScene,
        mover: &MoverSettings,
        target: Point,
        reach: f64,
        accepts: impl Fn(Point) -> bool,
    ) -> Option<VecDeque<Point>> {
        let remaining = |point| (distance(point, target) - reach).max(0.0);
        let initial_distance = remaining(self.start);
        for _ in 0..SEARCH_POP_BUDGET {
            if self.visited >= MAX_VISITED {
                return Some(VecDeque::new());
            }
            let Some(Reverse(entry)) = self.frontier.pop() else {
                return Some(VecDeque::new());
            };
            let visit = self
                .visits
                .get_mut(&entry.address)
                .expect("queued route address");
            if visit.visited || visit.cost != entry.cost {
                continue;
            }
            visit.visited = true;
            self.visited += 1;
            let point = visit.point;
            let left = remaining(point);
            if (left == 0.0 && accepts(point))
                || (initial_distance > HORIZON
                    && entry.cost >= HORIZON
                    && left < initial_distance - 1.0)
            {
                let mut route = VecDeque::new();
                let mut visit = &self.visits[&entry.address];
                while let Some(parent) = visit.parent {
                    route.push_front(visit.point);
                    visit = &self.visits[&parent];
                }
                return Some(route);
            }
            let mut extended_cardinal = false;
            for (dx, dz) in DIRECTIONS {
                let diagonal = dx != 0 && dz != 0;
                if diagonal && extended_cardinal {
                    break;
                }
                let (x, z) = (entry.address.0 + dx, entry.address.1 + dz);
                if x.abs() > GRID_LIMIT || z.abs() > GRID_LIMIT {
                    continue;
                }
                let Some(neighbor) = walk_edge(
                    collision,
                    mover,
                    point,
                    self.start[0] + f64::from(x),
                    self.start[2] + f64::from(z),
                ) else {
                    continue;
                };
                let cost = entry.cost + distance(point, neighbor);
                let next = address(x, z, neighbor[1]);
                if self
                    .visits
                    .get(&next)
                    .is_some_and(|old| old.visited || cost >= old.cost)
                {
                    continue;
                }
                self.visits.insert(
                    next,
                    Visit {
                        point: neighbor,
                        cost,
                        parent: Some(entry.address),
                        visited: false,
                    },
                );
                self.frontier.push(Reverse(QueueEntry {
                    score: cost + remaining(neighbor),
                    cost,
                    address: next,
                }));
                extended_cardinal |= !diagonal;
            }
        }
        None
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BossTarget {
    pub entity: u32,
    pub secondary: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct GrenadeArc {
    pub speed: f64,
    pub gravity: f32,
    pub range: f64,
}

impl GrenadeArc {
    pub(crate) fn aim(
        self,
        hero: u64,
        from: Point,
        target: TargetPose,
        clear: &impl Fn(Point, Point, f64) -> bool,
    ) -> Option<Point> {
        let origin = [
            from[0],
            from[1] + crate::game_combat::eye_height(hero, false),
            from[2],
        ];
        let [bottom, top] = target.segment();
        let [dx, dy, dz] =
            std::array::from_fn(|axis| (bottom[axis] + top[axis]) * 0.5 - origin[axis]);
        let distance = dx.hypot(dz);
        if distance <= 1e-9 {
            return None;
        }
        let gravity = f64::from(self.gravity);
        let speed_sq = self.speed * self.speed;
        let numerator = gravity * distance * distance + 2.0 * dy * speed_sq;
        let discriminant = speed_sq * speed_sq - gravity * numerator;
        if !discriminant.is_finite() || discriminant < 0.0 {
            return None;
        }
        let tangent = numerator / (distance * (speed_sq + discriminant.sqrt()));
        let horizontal = self.speed / 1.0_f64.hypot(tangent);
        let seconds = TICK_PERIOD.as_secs_f64();
        let vertical = horizontal * tangent + gravity * seconds * 0.5;
        let units = 65536.0 / std::f64::consts::TAU;
        let direction = aim_direction(&Command {
            yaw: (dx.atan2(dz) * units).round_ties_even() as i32,
            pitch: (-vertical.atan2(horizontal) * units).round_ties_even() as i32,
            ..Command::default()
        });
        let mut velocity = launch_velocity(direction, self.speed);
        let stride = velocity[0].hypot(velocity[2]) * seconds;
        if stride <= 1e-9 {
            return None;
        }
        let mut point = origin;
        for _ in 0..((distance / stride).ceil() as usize)
            .saturating_add(1)
            .min(256)
        {
            velocity = gravity_step(velocity, self.gravity, seconds);
            let speed = norm(velocity);
            let heading = velocity.map(|axis| axis / speed);
            let length = speed * seconds;
            if let Some(contact) =
                capsule_entry_distance(point, heading, length, bottom, top, target.radius)
            {
                return clear(point, heading, contact).then_some(direction);
            }
            if !clear(point, heading, length) {
                return None;
            }
            point = along(point, heading, length);
        }
        None
    }
}

#[derive(Default)]
pub(crate) struct BossPursuit {
    goal: Option<(u32, Point)>,
    search: Option<Search>,
    path: VecDeque<Point>,
    retry_at: u32,
}

impl BossPursuit {
    #[cfg(any(test, feature = "inspector"))]
    pub(crate) fn debug_route(&self, entity: u32) -> Option<crate::game_debug::DebugBotRoute> {
        if self.goal.is_none() && self.path.is_empty() {
            return None;
        }
        let truncated = self.path.len() > crate::game_debug::MAX_DEBUG_ROUTE_WAYPOINTS;
        Some(crate::game_debug::DebugBotRoute {
            entity,
            kind: "boss_pursuit",
            patrol_index: None,
            waypoints: Vec::new(),
            target: self.goal.map(|(_, point)| point),
            target_entity: self.goal.map(|(target_entity, _)| target_entity),
            path: self
                .path
                .iter()
                .copied()
                .take(crate::game_debug::MAX_DEBUG_ROUTE_WAYPOINTS)
                .collect(),
            truncated,
        })
    }

    pub(crate) fn stop(&mut self, bot: &mut Bot, tick: u32) {
        *self = Self::default();
        bot.stop_objective(tick);
    }

    pub(crate) fn step(
        &mut self,
        bot: &mut Bot,
        tick: u32,
        collision: &CollisionScene,
        (mover, arc): (&MoverSettings, Option<GrenadeArc>),
        defenders: &[crate::script_enemy::EnemyTarget],
        clear: impl Fn(Point, Point, f64) -> bool,
    ) -> Option<BossTarget> {
        let profile = npc_nav_profile(bot.spawn.hero);
        let firing_range = match (profile, arc) {
            (Some(p), Some(arc)) if p.uses_grenade_arc => arc.range,
            (Some(p), _) if p.firing_range.is_some() => p.firing_range.unwrap_or(0.0),
            _ => {
                self.stop(bot, tick);
                return None;
            }
        };
        let mut enemies: Vec<_> = defenders
            .iter()
            .filter(|target| target.team == 0 && target.alive)
            .map(|target| (distance(bot.position, target.pose.feet), target))
            .collect();
        enemies.sort_unstable_by(|(a, first), (b, second)| {
            a.total_cmp(b)
                .then_with(|| first.entity.cmp(&second.entity))
        });
        let visible = |from, to: Point| {
            let [x, y, z] = from;
            let eye = [x, y + 1.55, z];
            [1.55, 0.9].into_iter().find_map(|height| {
                let point = [to[0], to[1] + height, to[2]];
                let delta = std::array::from_fn(|axis| point[axis] - eye[axis]);
                let reach = norm(delta);
                (reach > 0.001)
                    .then(|| delta.map(|axis| axis / reach))
                    .filter(|&direction| clear(eye, direction, reach))
            })
        };
        let hero = bot.spawn.hero;
        let firing_solution = |from, target: TargetPose| match arc {
            Some(arc) => arc.aim(hero, from, target, &clear),
            None => visible(from, target.feet),
        };
        for &(range, enemy) in enemies
            .iter()
            .take_while(|(range, _)| *range <= firing_range)
        {
            let secondary = profile
                .and_then(|p| p.secondary_min)
                .is_some_and(|min| range >= min);
            if let Some(primary) = profile.and_then(|p| p.primary_range) {
                if range > primary && !secondary {
                    continue;
                }
            }
            if let Some(direction) = firing_solution(bot.position, enemy.pose) {
                self.stop(bot, tick);
                bot.apply_objective_aim(direction, tick);
                return Some(BossTarget {
                    entity: enemy.entity,
                    secondary,
                });
            }
        }
        let Some(&(range, target)) = enemies.first() else {
            self.stop(bot, tick);
            return None;
        };
        let pursuit_range = if range <= firing_range {
            profile
                .and_then(|p| p.primary_range)
                .unwrap_or(firing_range)
        } else {
            firing_range
        };
        self.pursue(
            bot,
            tick,
            (collision, mover),
            target,
            pursuit_range,
            |from, pose| firing_solution(from, pose).is_some(),
        );
        None
    }

    pub(crate) fn pursue(
        &mut self,
        bot: &mut Bot,
        tick: u32,
        (collision, mover): (&CollisionScene, &MoverSettings),
        target: &crate::script_enemy::EnemyTarget,
        pursuit_range: f64,
        clear: impl Fn(Point, TargetPose) -> bool,
    ) {
        if self.goal.is_none_or(|(entity, goal)| {
            entity != target.entity
                || (tick >= self.retry_at
                    && self.search.is_none()
                    && distance(goal, target.pose.feet) > 1.0)
        }) {
            *self = Self {
                goal: Some((target.entity, target.pose.feet)),
                ..Self::default()
            };
        }
        if self.path.is_empty() && tick >= self.retry_at {
            let goal = self.goal.expect("selected pursuit target").1;
            let reach = pursuit_range - ARRIVAL_MARGIN;
            let range = distance(bot.position, target.pose.feet);
            let search = self
                .search
                .get_or_insert_with(|| Search::new(bot.position, (range - reach).max(0.0)));
            if let Some(path) = search.advance(collision, mover, goal, reach, |point| {
                clear(
                    point,
                    TargetPose {
                        feet: goal,
                        ..target.pose
                    },
                )
            }) {
                self.path = path;
                self.search = None;
                self.retry_at = tick.saturating_add(REPLAN_TICKS);
            }
        }
        let Some(&waypoint) = self.path.front() else {
            bot.stop_objective(tick);
            return;
        };
        let before = distance(bot.position, waypoint);
        bot.move_to_objective(tick, waypoint, mover.run_forward);
        let after = distance(bot.position, waypoint);
        if after <= WAYPOINT_TOLERANCE {
            self.path.pop_front();
        } else if before - after < 0.001 {
            self.path.clear();
            self.retry_at = tick.saturating_add(REPLAN_TICKS);
            bot.stop_objective(tick);
        }
    }
}

pub(crate) struct GateApproach {
    gate: Point,
    reach: f64,
    search: Option<Search>,
    path: VecDeque<Point>,
    blocked_at: Option<Point>,
    failed: bool,
    arrived: bool,
}

impl GateApproach {
    pub(crate) fn new(hero: u64, gate: Point) -> Option<Self> {
        let reach = npc_nav_profile(hero)?.gate_reach?;
        Some(Self {
            gate,
            reach,
            search: None,
            path: VecDeque::new(),
            blocked_at: None,
            failed: false,
            arrived: false,
        })
    }

    pub(crate) fn active(&self) -> bool {
        !self.failed
    }

    #[cfg(any(test, feature = "inspector"))]
    pub(crate) fn debug_route(&self, entity: u32) -> Option<crate::game_debug::DebugBotRoute> {
        if (self.arrived || self.failed) && self.path.is_empty() {
            return None;
        }
        let truncated = self.path.len() > crate::game_debug::MAX_DEBUG_ROUTE_WAYPOINTS;
        Some(crate::game_debug::DebugBotRoute {
            entity,
            kind: "gate_approach",
            patrol_index: None,
            waypoints: Vec::new(),
            target: Some(self.gate),
            target_entity: None,
            path: self
                .path
                .iter()
                .copied()
                .take(crate::game_debug::MAX_DEBUG_ROUTE_WAYPOINTS)
                .collect(),
            truncated,
        })
    }

    /// Returns true only on the tick the body reaches its gate threshold.
    pub(crate) fn step(
        &mut self,
        bot: &mut Bot,
        tick: u32,
        collision: &CollisionScene,
        mover: &MoverSettings,
        speed_scale: f64,
    ) -> bool {
        if self.failed || self.arrived || bot.dead {
            return false;
        }
        if speed_scale <= 0.0 {
            bot.stop_objective(tick);
            return false;
        }
        if distance(bot.position, self.gate) < self.reach {
            self.arrived = true;
            bot.stop_objective(tick);
            return true;
        }
        if self.path.is_empty() {
            let reach = self.reach - ARRIVAL_MARGIN;
            let search = self.search.get_or_insert_with(|| {
                Search::new(
                    bot.position,
                    (distance(bot.position, self.gate) - reach).max(0.0),
                )
            });
            let Some(path) = search.advance(collision, mover, self.gate, reach, |_| true) else {
                bot.stop_objective(tick);
                return false;
            };
            self.search = None;
            self.path = path;
        }
        let Some(&waypoint) = self.path.front() else {
            self.failed = true;
            bot.stop_objective(tick);
            return false;
        };
        let previous = distance(bot.position, waypoint);
        bot.move_to_objective(tick, waypoint, mover.run_forward * speed_scale);
        let remaining = distance(bot.position, waypoint);
        if remaining <= WAYPOINT_TOLERANCE {
            self.path.pop_front();
        } else if previous - remaining < 0.001 {
            self.path.clear();
            self.failed = self
                .blocked_at
                .is_some_and(|p| distance(p, bot.position) < 0.25);
            self.blocked_at = Some(bot.position);
            bot.stop_objective(tick);
        }
        false
    }
}

#[cfg(test)]
pub(crate) const REAPER: u64 = 0x02e0_0000_0000_0002;
#[cfg(test)]
pub(crate) const WITCH: u64 = 0x02e0_0000_0000_0004;
#[cfg(test)]
pub(crate) const SUMMONER: u64 = 0x02e0_0000_0000_0016;
#[cfg(test)]
pub(crate) const ROADHOG: u64 = 0x02e0_0000_0000_0040;
#[cfg(test)]
pub(crate) const JUNKRAT: u64 = 0x02e0_0000_0000_0065;
#[cfg(test)]
pub(crate) const SHOCK_TIRE: u64 = 0x02e0_0000_0000_0176;
#[cfg(test)]
pub(crate) const ZOMBARDIER: u64 = 0x02e0_0000_0000_0177;

#[cfg(test)]
pub(crate) fn balcony_anchor_position() -> [f64; 3] {
    npc_profiles().balcony_exit.position
}
