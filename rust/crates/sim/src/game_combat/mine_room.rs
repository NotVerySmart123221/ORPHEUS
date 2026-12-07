//! Room state for deployed Venom Mines: the projectile-to-actor handoff.
//!
//! A volley whose impact spawn names an entity definition and an on-spawn
//! script (see [`super::impact_mine`]) flies as a standard predicted
//! projectile but never detonates: the world hit deploys the authored actor
//! and ends the shot without impact damage, and an expiring flight ends
//! silently (the accepted lane lands it "gone"). The deployed actor
//! replicates on the movement-create shape the reference lane uses: the
//! landing position rides the movement block and the create carries no
//! components — health comes from the definition's own components and the
//! team tag follows as a comp-26 update, as for biotic fields.
//! The actor arms after the contract's
//! authored wait and scans for hostile actors inside the trigger radius on a
//! clear line. A trigger removes the actor and replaces the poison of every
//! hostile within the detonation radius that has a clear line from the mine:
//! the ModifyHealth total drains as integer pulses across the authored
//! window, exactly as the accepted reference lane settles it.
//!
//! The mine survives its owner's death. A replaced or removed owner body and
//! an owner team change both retire it; its poison follows the owner out.
//! Delivery reconciles per viewer: each connection that has not seen a live
//! actor yet receives the same create the first viewer got, and entities
//! that left the room are destroyed, like the reference `_deliver` pass.

use std::collections::BTreeSet;

use bevy_ecs::{component::Component, entity::Entity, resource::Resource, world::World};

use super::CombatError;
use super::impact_mine::{ActorSpawn, MineContract};
use crate::game_hitscan::DamageTags;
use crate::game_hitscan::HurtPose;
use crate::script_runtime::FRAME_MS;
use crate::world::SkinTheme;

/// Server actor range immediately after the pet and deployable ranges.
/// Predicted leases occupy the separate `0xa...`/`0xb...` namespace.
const DEPLOYED_FIRST: u32 = 0xc018_0000;
const DEPLOYED_SPAN: u32 = 0x0004_0000;
/// Accepted impact-spawn standoff, measured along the outward normal.
const SURFACE_OFFSET: f64 = 0.02;
/// One unit of the movement block's quantized angles, the same convention
/// the repo's `direction_for_angles` uses: 65536 units to a full turn.
const ANGLE_STEP: f64 = std::f64::consts::TAU / 65536.0;
/// Half a turn: the orientation that turns the local up axis downwards.
const PITCH_FLIP: i32 = 32768;
/// Below this squared horizontal length the normal points straight along
/// the vertical axis and the yaw from its projection degenerates.
const DEGENERATE_HORIZONTAL: f64 = 1.0e-9;

/// The unit attach normal, or `None` for a degenerate contact.
fn unit_normal(normal: [f64; 3]) -> Option<[f64; 3]> {
    let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    (length.is_finite() && length > f64::EPSILON).then(|| normal.map(|axis| axis / length))
}

/// Yaw about +Y after body pitch about +X, matching the pitched world pose.
/// Local up projects along the heading for positive pitch. Vertical normals
/// have no heading, so use zero yaw for both floor and ceiling.
pub(crate) fn surface_angles(normal: [f64; 3]) -> (i32, i32) {
    let Some(unit) = unit_normal(normal) else {
        return (0, 0);
    };
    let vertical = unit[1];
    let horizontal = (unit[0] * unit[0] + unit[2] * unit[2]).sqrt();
    if horizontal * horizontal < DEGENERATE_HORIZONTAL {
        // Straight up keeps the identity; straight down is the full flip.
        // Yaw is meaningless on the degenerate axis, so keep it fixed.
        let pitch = if vertical < 0.0 { PITCH_FLIP } else { 0 };
        return (0, pitch);
    }
    let yaw = (f64::atan2(unit[0], unit[2]) / ANGLE_STEP).round_ties_even() as i32;
    let pitch = (horizontal.atan2(vertical) / ANGLE_STEP).round_ties_even() as i32;
    (yaw, pitch)
}

/// Reported distance for a settlement without a measured flight ray.
const MIN_SPLASH_DISTANCE: f64 = 0.1;

/// A deployed Venom Mine actor entity stored in `RoomSimulation.world`.
#[derive(Component, Clone)]
pub(crate) struct DeployedMineComponent {
    pub(crate) entity: u32,
    pub(crate) owner: u32,
    pub(crate) body: u32,
    pub(crate) team: u8,
    pub(crate) skin: SkinTheme,
    pub(crate) position: [f64; 3],
    /// The unit attach normal: local up for the replicated orientation and
    /// the direction of the surface offset.
    pub(crate) normal: [f64; 3],
    pub(crate) ready: u32,
    pub(crate) definition: u64,
    pub(crate) script: u32,
    pub(crate) contract: MineContract,
    pub(crate) spawn_order: u64,
}

/// One poison settlement entity in flight inside `RoomSimulation.world`.
#[derive(Component, Clone)]
pub(crate) struct MinePoisonComponent {
    pub(crate) owner: u32,
    pub(crate) body: u32,
    pub(crate) target: u32,
    pub(crate) team: u8,
    pub(crate) remaining: f64,
    pub(crate) rate: f64,
    pub(crate) pending: f64,
    pub(crate) tags: DamageTags,
    pub(crate) loadout: Option<u64>,
    pub(crate) spawn_order: u64,
}

/// One live deployed actor: the delivery pass builds the movement create
/// and the team-tag update from this record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeployedMine {
    pub entity: u32,
    pub definition: u64,
    pub script: u32,
    pub position: [f64; 3],
    /// The unit attach normal carried from the world contact; local up for
    /// the replicated orientation (see [`surface_angles`]).
    pub normal: [f64; 3],
    pub ready: u32,
    pub owner: u32,
    pub team: u8,
    pub skin: SkinTheme,
}

/// A ModifyHealth settlement the room applies through the combat pipeline.
pub(crate) struct MineHit {
    pub source: u32,
    pub team: u8,
    pub target: u32,
    pub distance: f64,
    pub amount: f64,
    pub tags: DamageTags,
    pub loadout: Option<u64>,
}

/// Alive actors hostile to one team, as the room resolved them from this
/// tick's queries: the mine only measures distance and line of sight.
type Targets<'a> = &'a dyn Fn(u8) -> Vec<(u32, HurtPose)>;
/// The nearest scene wall along a ray, or `None` when the line is clear.
type Wall<'a> = &'a dyn Fn([f64; 3], [f64; 3], f64, f64) -> Option<f64>;
/// The current body and team of an owner wire, or `None` once they left.
type Live<'a> = &'a dyn Fn(u32) -> Option<(u32, u8)>;

/// Who deployed the actor: the shooting player, the body the shot came
/// from, that body's team and skin at throw time.
#[derive(Clone, Copy)]
pub(crate) struct MineDeployer {
    pub owner: u32,
    pub body: u32,
    pub team: u8,
    pub skin: SkinTheme,
}

/// Room-level ECS resource tracking mine wire ID allocation and tick deduplication.
#[derive(Resource, Default)]
pub(crate) struct MineTrackerResource {
    last_step: Option<u32>,
    next: u32,
    next_order: u64,
}

impl MineTrackerResource {
    fn alloc_order(&mut self) -> u64 {
        let id = self.next_order;
        self.next_order = self.next_order.wrapping_add(1);
        id
    }
}

fn ensure_tracker(world: &mut World) {
    if !world.contains_resource::<MineTrackerResource>() {
        world.insert_resource(MineTrackerResource::default());
    }
}

fn take_mine_identity(world: &mut World) -> Result<u32, CombatError> {
    ensure_tracker(world);
    let live_wires: BTreeSet<u32> = world
        .iter_entities()
        .filter_map(|e| e.get::<DeployedMineComponent>().map(|m| m.entity))
        .collect();
    let mut tracker = world.resource_mut::<MineTrackerResource>();
    for _ in 0..=DEPLOYED_SPAN {
        let entity = DEPLOYED_FIRST + tracker.next % DEPLOYED_SPAN;
        tracker.next = tracker.next.wrapping_add(1);
        if !live_wires.contains(&entity) {
            return Ok(entity);
        }
    }
    Err(CombatError::MineFault(
        "deployed mine identity pool exhausted".to_owned(),
    ))
}

fn despawn_mine_wire(world: &mut World, wire: u32) {
    let to_despawn: Vec<Entity> = world
        .iter_entities()
        .filter_map(|e| {
            e.get::<DeployedMineComponent>()
                .is_some_and(|m| m.entity == wire)
                .then_some(e.id())
        })
        .collect();
    for entity in to_despawn {
        let _ = world.despawn(entity);
    }
}

/// The world hit of a contract-carrying thrown model: deploy the actor
/// as an ECS entity in `world`. A previous mine of the same deploying
/// body is retired first, so one body never has two live actors.
pub(crate) fn deploy_mine_ecs(
    world: &mut World,
    spawn: &ActorSpawn,
    deployer: MineDeployer,
    point: [f64; 3],
    normal: [f64; 3],
    tick: u32,
) -> Result<u32, CombatError> {
    let wire = take_mine_identity(world)?;
    let MineDeployer {
        owner,
        body,
        team,
        skin,
    } = deployer;
    let old_wire = world
        .iter_entities()
        .filter_map(|e| e.get::<DeployedMineComponent>())
        .find(|mine| mine.body == body)
        .map(|mine| mine.entity);
    if let Some(old) = old_wire {
        despawn_mine_wire(world, old);
    }
    let contract = &spawn.contract;
    let normal = unit_normal(normal).unwrap_or([0.0, 1.0, 0.0]);
    let position = std::array::from_fn(|axis| point[axis] + normal[axis] * SURFACE_OFFSET);
    let ready = tick.saturating_add(arming_frames(contract));
    let spawn_order = world.resource_mut::<MineTrackerResource>().alloc_order();
    world.spawn(DeployedMineComponent {
        entity: wire,
        owner,
        body,
        team,
        skin,
        position,
        normal,
        ready,
        definition: spawn.definition,
        script: spawn.script,
        contract: *contract,
        spawn_order,
    });
    Ok(wire)
}

/// One ECS scan pass per room tick: owner guards, arming, the trigger scan
/// and the poison accumulator. Returns the settlements the room applies
/// through the combat pipeline this tick.
pub(crate) fn step_mines_ecs(
    world: &mut World,
    tick: u32,
    targets: Targets<'_>,
    wall: Wall<'_>,
    live: Live<'_>,
) -> Result<Vec<MineHit>, CombatError> {
    ensure_tracker(world);
    if world.resource::<MineTrackerResource>().last_step == Some(tick) {
        return Ok(Vec::new());
    }
    world.resource_mut::<MineTrackerResource>().last_step = Some(tick);

    // A replaced or departed body and a team change retire the actor;
    // death alone does not, so a mine waits out its owner's death.
    let stale_mines: Vec<Entity> = world
        .iter_entities()
        .filter_map(|e| {
            let mine = e.get::<DeployedMineComponent>()?;
            live(mine.owner)
                .is_none_or(|(body, team)| body != mine.body || team != mine.team)
                .then_some(e.id())
        })
        .collect();
    for entity in stale_mines {
        let _ = world.despawn(entity);
    }

    let stale_poisons: Vec<Entity> = world
        .iter_entities()
        .filter_map(|e| {
            let drop = e.get::<MinePoisonComponent>()?;
            (live(drop.owner) != Some((drop.body, drop.team))).then_some(e.id())
        })
        .collect();
    for entity in stale_poisons {
        let _ = world.despawn(entity);
    }

    let mut mines: Vec<(Entity, DeployedMineComponent)> = world
        .iter_entities()
        .filter_map(|e| Some((e.id(), e.get::<DeployedMineComponent>()?.clone())))
        .collect();
    mines.sort_by_key(|(_, m)| m.spawn_order);

    let detonated: Vec<(Entity, DeployedMineComponent)> = mines
        .into_iter()
        .filter(|(_, mine)| tick >= mine.ready && triggered(mine, targets, wall))
        .collect();

    let mut settlement = Vec::new();
    for (mine_ecs, mine) in detonated {
        let _ = world.despawn(mine_ecs);
        for (target, pose) in targets(mine.team) {
            if target == mine.owner {
                continue;
            }
            if !in_volume(&mine.position, pose, wall, mine.contract.poison_radius) {
                continue;
            }
            let replaced: Vec<Entity> = world
                .iter_entities()
                .filter_map(|e| {
                    let drop = e.get::<MinePoisonComponent>()?;
                    (drop.body == mine.body && drop.target == target).then_some(e.id())
                })
                .collect();
            for entity in replaced {
                let _ = world.despawn(entity);
            }
            let spawn_order = world.resource_mut::<MineTrackerResource>().alloc_order();
            world.spawn(MinePoisonComponent {
                owner: mine.owner,
                body: mine.body,
                target,
                team: mine.team,
                remaining: mine.contract.duration,
                rate: mine.contract.total / mine.contract.duration,
                pending: 0.0,
                tags: mine.contract.tags,
                loadout: mine.contract.loadout,
                spawn_order,
            });
        }
    }

    // The accepted lane's integer-pulse accumulator: the hit notice
    // carries whole numbers, so sub-point increments are held.
    let mut poison_entities: Vec<(u64, Entity)> = world
        .iter_entities()
        .filter_map(|e| Some((e.get::<MinePoisonComponent>()?.spawn_order, e.id())))
        .collect();
    poison_entities.sort_by_key(|(order, _)| *order);

    let mut done = Vec::new();
    for (_, entity) in poison_entities {
        let Some(mut drop) = world.get_mut::<MinePoisonComponent>(entity) else {
            continue;
        };
        if !targets(drop.team)
            .iter()
            .any(|(target_wire, _)| *target_wire == drop.target)
            || live(drop.owner).is_none()
        {
            done.push(entity);
            continue;
        }
        let duration = (FRAME_MS as f64) / 1_000.0;
        let duration = duration.min(drop.remaining);
        drop.pending += drop.rate * duration;
        drop.remaining -= duration;
        let mut amount = (drop.pending + 1e-9).floor();
        if drop.remaining <= 1e-9 {
            amount = drop.pending;
        }
        if amount > 1e-9 {
            drop.pending -= amount;
            settlement.push(MineHit {
                source: drop.owner,
                team: drop.team,
                target: drop.target,
                distance: MIN_SPLASH_DISTANCE,
                amount,
                tags: drop.tags,
                loadout: drop.loadout,
            });
        }
        if drop.remaining <= 1e-9 {
            done.push(entity);
        }
    }
    for entity in done {
        let _ = world.despawn(entity);
    }
    Ok(settlement)
}

/// Live deployed mine entities in deterministic spawn order.
pub(crate) fn live_mines_ecs(world: &World) -> Vec<DeployedMine> {
    let mut mines: Vec<(u64, DeployedMine)> = world
        .iter_entities()
        .filter_map(|e| {
            let mine = e.get::<DeployedMineComponent>()?;
            Some((
                mine.spawn_order,
                DeployedMine {
                    entity: mine.entity,
                    definition: mine.definition,
                    script: mine.script,
                    position: mine.position,
                    normal: mine.normal,
                    ready: mine.ready,
                    owner: mine.owner,
                    team: mine.team,
                    skin: mine.skin,
                },
            ))
        })
        .collect();
    mines.sort_by_key(|(order, _)| *order);
    mines.into_iter().map(|(_, mine)| mine).collect()
}

/// A replaced or removed body retires the mine and poison entities it deployed.
pub(crate) fn retire_body_mines_ecs(world: &mut World, body: u32) {
    let to_despawn: Vec<Entity> = world
        .iter_entities()
        .filter_map(|e| {
            let is_mine = e
                .get::<DeployedMineComponent>()
                .is_some_and(|m| m.body == body);
            let is_poison = e
                .get::<MinePoisonComponent>()
                .is_some_and(|p| p.body == body);
            (is_mine || is_poison).then_some(e.id())
        })
        .collect();
    for entity in to_despawn {
        let _ = world.despawn(entity);
    }
}

/// Clear all deployed mine and poison entities and reset tracker state.
pub(crate) fn clear_mines_ecs(world: &mut World) {
    let to_despawn: Vec<Entity> = world
        .iter_entities()
        .filter_map(|e| {
            (e.get::<DeployedMineComponent>().is_some() || e.get::<MinePoisonComponent>().is_some())
                .then_some(e.id())
        })
        .collect();
    for entity in to_despawn {
        let _ = world.despawn(entity);
    }
    world.insert_resource(MineTrackerResource::default());
}

/// Behavioural seams for the room's own tests.
#[cfg(test)]
pub(crate) fn mine_census_ecs(world: &World) -> (usize, usize) {
    let mines = world
        .iter_entities()
        .filter(|e| e.get::<DeployedMineComponent>().is_some())
        .count();
    let poisons = world
        .iter_entities()
        .filter(|e| e.get::<MinePoisonComponent>().is_some())
        .count();
    (mines, poisons)
}

/// The authored arming delay, rounded up to whole 16 ms frames.
pub(crate) fn arming_frames(contract: &MineContract) -> u32 {
    ((contract.arm * 1_000.0) / (FRAME_MS as f64)).ceil() as u32
}

/// Any hostile capsule inside the trigger radius on a clear line.
fn triggered(mine: &DeployedMineComponent, targets: Targets<'_>, wall: Wall<'_>) -> bool {
    targets(mine.team).into_iter().any(|(target, pose)| {
        target != mine.owner && in_volume(&mine.position, pose, wall, mine.contract.trigger_radius)
    })
}

/// Capsule surface distance inside `radius` with a clear line from the mine,
/// on the room's own hurt-volume and solid-world primitives (the reference
/// `capsule_visible` shape: surface distance plus a sight reach that already
/// excludes the capsule radius).
fn in_volume(point: &[f64; 3], pose: HurtPose, wall: Wall<'_>, radius: f64) -> bool {
    let Some(surface) = pose.nearest_surface(*point, *point) else {
        return false;
    };
    if surface.distance > radius {
        return false;
    }
    surface
        .visible::<std::convert::Infallible>(|toward, reach| Ok(wall(*point, toward, reach, 0.0)))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_combat::impact_mine::tests::RELOCATED as CONTRACT;

    use crate::game_hitscan::TargetPose;

    fn pose(at: [f64; 3]) -> HurtPose {
        TargetPose {
            feet: at,
            height: 0.64,
            radius: 0.32,
            eye: 1.56,
        }
        .into()
    }

    fn clear_wall(
        _origin: [f64; 3],
        _direction: [f64; 3],
        _reach: f64,
        _radius: f64,
    ) -> Option<f64> {
        None
    }

    fn owner(body: u32, team: u8) -> impl Fn(u32) -> Option<(u32, u8)> {
        move |_| Some((body, team))
    }

    #[derive(Default)]
    struct MineWorld(World);

    impl MineWorld {
        fn deploy(
            &mut self,
            spawn: &ActorSpawn,
            deployer: MineDeployer,
            point: [f64; 3],
            normal: [f64; 3],
            tick: u32,
        ) -> Result<u32, CombatError> {
            deploy_mine_ecs(&mut self.0, spawn, deployer, point, normal, tick)
        }

        fn step(
            &mut self,
            tick: u32,
            targets: Targets<'_>,
            wall: Wall<'_>,
            live: Live<'_>,
        ) -> Result<Vec<MineHit>, CombatError> {
            step_mines_ecs(&mut self.0, tick, targets, wall, live)
        }

        fn live(&self) -> Vec<DeployedMine> {
            live_mines_ecs(&self.0)
        }

        fn retire_body(&mut self, body: u32) {
            retire_body_mines_ecs(&mut self.0, body);
        }

        fn census(&self) -> (usize, usize) {
            mine_census_ecs(&self.0)
        }
    }

    fn deploy(room: &mut MineWorld, body: u32, team: u8, point: [f64; 3], tick: u32) {
        deploy_with_normal(room, body, team, point, [0.0, 1.0, 0.0], tick);
    }

    fn deploy_with_normal(
        room: &mut MineWorld,
        body: u32,
        team: u8,
        point: [f64; 3],
        normal: [f64; 3],
        tick: u32,
    ) {
        room.deploy(
            &ActorSpawn {
                definition: CONTRACT.deploy_definition,
                script: CONTRACT.deploy_script,
                contract: CONTRACT,
            },
            MineDeployer {
                owner: 1,
                body,
                team,
                skin: SkinTheme::default(),
            },
            point,
            normal,
            tick,
        )
        .expect("deploy");
    }

    /// The actor's local up as the movement block's yaw/pitch present it:
    /// the same convention as the repo's `direction_for_angles`, read for
    /// the up axis instead of the forward one.
    fn up_vector(angles: (i32, i32)) -> [f64; 3] {
        let (yaw, pitch) = angles;
        let (y_sin, y_cos) = (f64::from(yaw) * ANGLE_STEP).sin_cos();
        let (p_sin, p_cos) = (f64::from(pitch) * ANGLE_STEP).sin_cos();
        [p_sin * y_sin, p_cos, p_sin * y_cos]
    }

    fn assert_up(angles: (i32, i32), expected: [f64; 3]) {
        let up = up_vector(angles);
        for (axis, want) in up.iter().zip(expected) {
            assert!(
                (axis - want).abs() < 5.0e-4,
                "up {up:?} does not follow the surface normal {expected:?} \
                 within 16-bit angle quantization"
            );
        }
    }

    #[test]
    fn the_flat_floor_keeps_the_accepted_zero_angles() {
        assert_eq!(surface_angles([0.0, 1.0, 0.0]), (0, 0));
        let mut room = MineWorld::default();
        deploy(&mut room, 7, 0, [0.0, 0.0, 0.0], 100);
        assert_eq!(room.live()[0].normal, [0.0, 1.0, 0.0]);
    }

    #[test]
    fn a_wall_normal_maps_to_a_horizontal_local_up() {
        assert_eq!(surface_angles([0.0, 0.0, 1.0]), (0, 16384));
        assert_eq!(surface_angles([1.0, 0.0, 0.0]), (16384, 16384));
        assert_eq!(surface_angles([-1.0, 0.0, 0.0]), (-16384, 16384));
        assert_eq!(surface_angles([0.0, 0.0, -1.0]), (32768, 16384));
        assert_up(surface_angles([1.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
        assert_up(surface_angles([0.0, 0.0, 1.0]), [0.0, 0.0, 1.0]);
        assert_up(surface_angles([-1.0, 0.0, 0.0]), [-1.0, 0.0, 0.0]);
        assert_up(surface_angles([0.0, 0.0, -1.0]), [0.0, 0.0, -1.0]);
    }

    #[test]
    fn an_oblique_normal_maps_stably_across_the_full_tilt_range() {
        for tilt in [0.1, 1.0, 45.0, 89.9_f64] {
            let rad = tilt.to_radians();
            let normal = [0.0, rad.cos(), rad.sin()];
            assert_up(surface_angles(normal), normal);
        }
        let mut room = MineWorld::default();
        deploy_with_normal(&mut room, 7, 0, [1.0, 2.0, 3.0], [0.0, 2.0, 0.0], 100);
        assert_eq!(
            room.live()[0].normal,
            [0.0, 1.0, 0.0],
            "the stored attach normal is unit-length whatever the hit reported"
        );
        assert_eq!(
            room.live()[0].position,
            [1.0, 2.0 + SURFACE_OFFSET, 3.0],
            "the control: a flat floor keeps the accepted 0.02 m offset"
        );
        // Wall and floor use the same authored-reference standoff.
        deploy_with_normal(&mut room, 8, 0, [1.0, 2.0, 3.0], [0.0, 0.0, -1.0], 110);
        assert_eq!(
            room.live().last().expect("wall mine").position,
            [1.0, 2.0, 3.0 - SURFACE_OFFSET],
            "the wall offset runs outward from the struck surface"
        );
        deploy_with_normal(
            &mut room,
            9,
            0,
            [0.0, 0.0, 0.0],
            [
                0.0,
                -std::f64::consts::FRAC_1_SQRT_2,
                std::f64::consts::FRAC_1_SQRT_2,
            ],
            120,
        );
        let slope = room.live().last().expect("slope mine").position;
        // For n = (0, -√2/2, +√2/2): the outward distance is (z − y)·√2/2,
        // the tangential component along the face is (z + y)·√2/2.
        assert!(
            (slope[0]).abs() < 1e-12
                && ((slope[1] + slope[2]) * std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12,
            "the slope placement is purely along the outward normal: {slope:?}"
        );
        let outward = (slope[2] - slope[1]) * std::f64::consts::FRAC_1_SQRT_2;
        assert!(
            (outward - SURFACE_OFFSET).abs() < 1e-12,
            "the slope keeps the reference standoff: {slope:?}"
        );
    }

    #[test]
    fn the_ceiling_flips_upside_down_without_yaw_jitter() {
        let straight = surface_angles([0.0, -1.0, 0.0]);
        assert_eq!(straight.1, 32768, "a full flip is 180 degrees of pitch");
        assert_up(straight, [0.0, -1.0, 0.0]);
        // Normals grazing straight down keep the flip: cos(pitch) saturates,
        // so the orientation stays continuous across the degenerate axis
        // even though the projection-derived yaw itself swings to the
        // perpendicular (up = [sin(pitch)·sin(yaw), cos(pitch),
        // sin(pitch)·cos(yaw)] with sin(pitch) ≈ 0).
        for lean in [-1.0e-3, 1.0e-3] {
            let near = surface_angles([lean, -1.0, 0.0]);
            assert!(
                (f64::from(near.1) - 32768.0).abs() <= 16.0,
                "{near:?} must stay within the tilt's arc of the flip"
            );
            let length = (lean * lean + 1.0).sqrt();
            assert_up(near, [lean / length, -1.0 / length, 0.0]);
        }
        let mut room = MineWorld::default();
        deploy_with_normal(&mut room, 7, 0, [0.0, 0.0, 0.0], [0.0, 0.0, 0.0], 100);
        assert_eq!(
            room.live()[0].normal,
            [0.0, 1.0, 0.0],
            "a degenerate contact normal falls back to the floor"
        );
        deploy_with_normal(&mut room, 8, 0, [0.0, 4.0, 0.0], [0.0, -1.0, 0.0], 110);
        assert_eq!(
            room.live().last().expect("ceiling mine").position,
            [0.0, 4.0 - SURFACE_OFFSET, 0.0],
            "the ceiling spawn is offset below the struck face"
        );
    }

    #[test]
    fn a_relocated_mine_arms_on_the_authored_wait_and_never_earlier() {
        let mut room = MineWorld::default();
        deploy(&mut room, 7, 0, [0.0, 0.0, 0.0], 100);
        // The contract arms at 1.008 s: 63 frames on the 16 ms grid.
        let hostile = |_: u8| vec![(9, pose([0.0, 0.0, 2.0]))];
        let hits = room
            .step(
                100 + arming_frames(&CONTRACT) - 1,
                &hostile,
                &clear_wall,
                &owner(7, 0),
            )
            .unwrap();
        assert!(hits.is_empty(), "arming gate holds the trigger");
        assert_eq!(room.census(), (1, 0));
        let hits = room
            .step(
                100 + arming_frames(&CONTRACT),
                &hostile,
                &clear_wall,
                &owner(7, 0),
            )
            .unwrap();
        assert!(hits.is_empty(), "the poison starts undrained");
        assert_eq!(room.census(), (0, 1), "trigger removes the actor");
    }

    #[test]
    fn the_first_pulse_is_integer_and_the_window_settles_the_total() {
        let mut room = MineWorld::default();
        deploy(&mut room, 7, 0, [0.0, 0.0, 0.0], 100);
        let hostile = |_: u8| vec![(9, pose([0.0, 0.0, 2.0]))];
        let ready = 100 + arming_frames(&CONTRACT);
        room.step(ready, &hostile, &clear_wall, &owner(7, 0))
            .unwrap();
        let mut settled = Vec::new();
        for frame in ready + 1..ready + 400 {
            let hits = room
                .step(frame, &hostile, &clear_wall, &owner(7, 0))
                .unwrap();
            if !hits.is_empty() {
                settled.push((frame, hits[0].amount));
            }
        }
        assert_eq!(settled[0].1, 1.0, "the accumulator reports whole points");
        let settled_total = settled.iter().map(|(_, amount)| amount).sum::<f64>();
        assert!(
            (settled_total - CONTRACT.total).abs() < 1e-6,
            "the window settles the authored total: {settled_total}"
        );
        assert_eq!(room.census(), (0, 0), "the window drains the poison out");
    }

    #[test]
    fn a_replaced_or_reteammed_owner_retires_the_mine_and_its_poison() {
        let mut room = MineWorld::default();
        deploy(&mut room, 7, 0, [0.0, 0.0, 0.0], 100);
        let hostile = |_: u8| vec![(9, pose([0.0, 0.0, 2.0]))];
        let ready = 100 + arming_frames(&CONTRACT);
        room.step(ready, &hostile, &clear_wall, &owner(7, 0))
            .unwrap();
        // A replaced body retires the poison mid-window.
        let hits = room
            .step(ready + 1, &hostile, &clear_wall, &owner(8, 0))
            .unwrap();
        assert!(hits.is_empty());
        assert_eq!(room.census(), (0, 0));
        // A team change retires the actor before it arms.
        deploy(&mut room, 9, 0, [0.0, 0.0, 0.0], 200);
        room.step(201, &hostile, &clear_wall, &owner(9, 1)).unwrap();
        assert_eq!(room.census(), (0, 0));
    }

    #[test]
    fn a_second_throw_replaces_the_first_actor() {
        let mut room = MineWorld::default();
        deploy(&mut room, 7, 0, [0.0, 0.0, 0.0], 100);
        deploy(&mut room, 7, 0, [4.0, 0.0, 4.0], 120);
        assert_eq!(room.census(), (1, 0));
        assert_eq!(room.live().len(), 1);
        assert_eq!(
            room.live()[0].position,
            [4.0, 0.02, 4.0],
            "the surface offset rides the deployed position"
        );
    }

    #[test]
    fn a_wall_between_mine_and_target_blocks_trigger_and_poison() {
        let mut room = MineWorld::default();
        deploy(&mut room, 7, 0, [0.0, 0.0, 0.0], 100);
        let hostile = |_: u8| vec![(9, pose([0.0, 0.0, 2.0]))];
        let blocked = |_: [f64; 3], _: [f64; 3], _: f64, _: f64| Some(1.0);
        room.step(200, &hostile, &blocked, &owner(7, 0)).unwrap();
        assert_eq!(
            room.census(),
            (1, 0),
            "the wall keeps the mine armed and idle"
        );
    }

    #[test]
    fn identities_recycle_the_block_in_order() {
        let mut room = MineWorld::default();
        deploy(&mut room, 7, 0, [0.0, 0.0, 0.0], 100);
        assert_eq!(room.live()[0].entity, DEPLOYED_FIRST);
        room.retire_body(7);
        deploy(&mut room, 7, 0, [0.0, 0.0, 0.0], 120);
        assert_eq!(room.live()[0].entity, DEPLOYED_FIRST + 1);
        assert_eq!(room.live()[0].definition, CONTRACT.deploy_definition);
        assert_eq!(room.live()[0].team, 0);
    }

    #[test]
    fn standalone_actor_wires_are_outside_all_predicted_leases() {
        let mut room = MineWorld::default();
        deploy(&mut room, 7, 0, [0.0; 3], 100);
        let wire = room.live()[0].entity;
        assert_eq!(wire >> 29, 6, "standalone actors use the server namespace");
        assert_eq!((DEPLOYED_FIRST + DEPLOYED_SPAN - 1) >> 29, wire >> 29);
        let leases = crate::game_projectiles::ProjectileLeases::new(0, 0, [1]).unwrap();
        assert_ne!(Some(wire), leases.entity(1, 0, 0));
    }
}
