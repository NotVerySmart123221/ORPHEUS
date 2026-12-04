//! Deterministic 7-stage Command-Frame simulation pipeline (`GDC 1024001`).
//!
//! Every room tick executes strictly in this fixed order:
//! 1. `CommandIngress`
//! 2. `Statescript`
//! 3. `Movement`
//! 4. `WeaponAndRewind`
//! 5. `CombatAndVitals`
//! 6. `ModeAndWorkshop` (Layer 1 Mode -> Layer 2 OW1 Workshop -> Layer 3 Lua Super-Mod)
//! 7. `ReplicationProjection` (read-only snapshot projection)

use bevy_ecs::world::World;

use crate::ecs::{
    CombatEventQueue, CommandFrameClock, MatchRulesResource, RewindHistoryResource,
    SpatialWorldResource,
};

/// The 7 deterministic stages of one 16 ms command-frame tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum SimStage {
    CommandIngress = 0,
    Statescript = 1,
    Movement = 2,
    WeaponAndRewind = 3,
    CombatAndVitals = 4,
    ModeAndWorkshop = 5,
    ReplicationProjection = 6,
}

impl SimStage {
    pub const ALL: [Self; 7] = [
        Self::CommandIngress,
        Self::Statescript,
        Self::Movement,
        Self::WeaponAndRewind,
        Self::CombatAndVitals,
        Self::ModeAndWorkshop,
        Self::ReplicationProjection,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::CommandIngress => "CommandIngressSystem",
            Self::Statescript => "StatescriptSystem",
            Self::Movement => "MovementSystem",
            Self::WeaponAndRewind => "WeaponAndRewindSystem",
            Self::CombatAndVitals => "CombatAndVitalsSystem",
            Self::ModeAndWorkshop => "ModeAndWorkshopSystem",
            Self::ReplicationProjection => "ReplicationProjectionSystem",
        }
    }
}

/// Deterministic 7-stage runner that guarantees stage ordering and initializes
/// canonical room resources on any `bevy_ecs::World`.
#[derive(Clone, Debug, Default)]
pub struct CommandFramePipeline {
    last_tick: u32,
    last_executed_stages: Vec<SimStage>,
}

impl CommandFramePipeline {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install the canonical room resources on `world` if not already present.
    pub fn init_world_resources(world: &mut World) {
        if !world.contains_resource::<CommandFrameClock>() {
            world.insert_resource(CommandFrameClock::default());
        }
        if !world.contains_resource::<MatchRulesResource>() {
            world.insert_resource(MatchRulesResource::default());
        }
        if !world.contains_resource::<RewindHistoryResource>() {
            world.insert_resource(RewindHistoryResource::with_capacity(64));
        }
        if !world.contains_resource::<SpatialWorldResource>() {
            world.insert_resource(SpatialWorldResource::default());
        }
        if !world.contains_resource::<CombatEventQueue>() {
            world.insert_resource(CombatEventQueue::default());
        }
    }

    /// Execute all 7 deterministic stages for `tick`, invoking `stage_fn` once
    /// per stage in canonical order `0..=6`.
    pub fn run_tick<E>(
        &mut self,
        world: &mut World,
        tick: u32,
        mut stage_fn: impl FnMut(SimStage, &mut World) -> Result<(), E>,
    ) -> Result<(), E> {
        Self::init_world_resources(world);
        world.resource_mut::<CommandFrameClock>().advance(tick);
        self.last_executed_stages.clear();
        for stage in SimStage::ALL {
            stage_fn(stage, world)?;
            self.last_executed_stages.push(stage);
        }
        self.last_tick = tick;
        Ok(())
    }

    pub fn last_tick(&self) -> u32 {
        self.last_tick
    }

    pub fn last_executed_stages(&self) -> &[SimStage] {
        &self.last_executed_stages
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::{IdentityComponent, TransformPoseComponent};

    #[test]
    fn pipeline_executes_all_seven_stages_in_canonical_order() {
        let mut world = World::new();
        world.spawn((
            IdentityComponent {
                wire_entity: 0xa000_0001,
                controller_entity: 0xa000_0002,
                generation: 1,
                hero_guid: 0x02e0_0000_0000_006e,
                body_guid: 0x0400_0000_0000_006e,
                team: 0,
                slot: 0,
            },
            TransformPoseComponent {
                position: [0.0, 0.0, 0.0],
                velocity: [0.0, 0.0, 0.0],
                yaw: 0,
                pitch: 0,
                eye_height: 1.5,
                grounded: true,
                crouched: false,
            },
        ));
        let mut pipeline = CommandFramePipeline::new();
        let mut seen = Vec::new();
        pipeline
            .run_tick::<()>(&mut world, 42, |stage, w| {
                seen.push(stage);
                assert_eq!(w.resource::<CommandFrameClock>().tick, 42);
                Ok(())
            })
            .unwrap();
        assert_eq!(seen, SimStage::ALL);
        assert_eq!(pipeline.last_tick(), 42);
        assert_eq!(pipeline.last_executed_stages(), &SimStage::ALL);
    }
}
