//! State-scoped control of an owned character while its original body stays alive.

use std::io;

use super::*;
use crate::{
    collision_index::TriangleIndex,
    commands::Command,
    game_replication::{BodyId, TemporaryControl},
    mover::Mover,
    room_script_world::{
        RoomScriptWorld,
        components::{ScriptEnvResource, ScriptPoseComponent},
    },
    script_snapshot_wire::{SceneProjection, SnapshotEncoder},
};

impl RoomSimulation {
    pub(crate) fn temporary_control_request(&mut self, source: BodyId) -> Option<TemporaryControl> {
        let state = self.player_body_mut(source)?;
        if !state.alive() {
            return None;
        }
        state.runtime.as_mut()?.temporary_control()
    }

    pub(crate) fn controllable_pet(
        &self,
        source: BodyId,
        target: u32,
    ) -> Option<(u64, Vec3, i32, u8)> {
        self.player_body(source).filter(|s| s.alive())?;
        let &ecs_entity = self.actors_index().pet_entities.get(&target)?;
        let pet = self.world.get::<RoomPet>(ecs_entity)?;
        (pet.owner == source.entity
            && pet.attach.is_none()
            && pet.vitals.as_ref().is_none_or(|v| v.death().is_none())
            && pet.component.is_some())
        .then_some((pet.definition, pet.position, pet.yaw, pet.team))
    }

    pub(crate) fn start_temporary_control(
        &mut self,
        source: BodyId,
        target: u32,
        mover: Mover,
    ) -> bool {
        if self.controllable_pet(source, target).is_none() {
            return false;
        }
        let Some(&ecs_entity) = self.actors_index().pet_entities.get(&target) else {
            return false;
        };
        let Some(mut pet) = self.world.get_mut::<RoomPet>(ecs_entity) else {
            return false;
        };
        pet.published_movement = true;
        pet.control_mover = Some(mover);
        true
    }

    pub(crate) fn stop_temporary_control(&mut self, source: BodyId, target: u32) {
        let Some(&ecs_entity) = self.actors_index().pet_entities.get(&target) else {
            return;
        };
        if let Some(mut pet) = self
            .world
            .get_mut::<RoomPet>(ecs_entity)
            .filter(|p| p.owner == source.entity)
        {
            pet.control_mover = None;
            pet.velocity = [0.0; 3];
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn advance_temporary_control(
        &mut self,
        source: BodyId,
        target: u32,
        command: Command,
        rays: &TriangleIndex,
        dt: f64,
        budget: usize,
        blockers: &[crate::contact_cache::CapsulePose],
    ) -> io::Result<bool> {
        if self.controllable_pet(source, target).is_none() {
            return Ok(false);
        }
        let Some(&ecs_entity) = self.actors_index().pet_entities.get(&target) else {
            return Ok(false);
        };
        let frame = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, f)| Arc::clone(f));
        let (mut mover, mut component) = {
            let Some(mut pet) = self.world.get_mut::<RoomPet>(ecs_entity) else {
                return Ok(false);
            };
            let Some(mover) = pet.control_mover.take() else {
                return Ok(false);
            };
            let Some(component) = pet.component.take() else {
                pet.control_mover = Some(mover);
                return Ok(false);
            };
            (mover, component)
        };
        if let Some(mut env) = self.world.get_resource_mut::<ScriptEnvResource>() {
            env.spatial_frame = frame;
        }
        if let Some(modifiers) = component.published_movement_modifiers() {
            mover.track_modifiers(command.frame, modifiers);
        }
        let mut fault = None;
        let mut poses = mover.pending_poses(command);
        let step_result = mover.step_pending(
            rays,
            &mut poses,
            dt,
            budget,
            || blockers,
            |mover, command| {
                let pose = mover.pose();
                if let Some(mut p) = self.world.get_mut::<ScriptPoseComponent>(ecs_entity) {
                    p.position = pose.position;
                    p.velocity = pose.velocity;
                }
                if fault.is_none() {
                    let mut world = RoomScriptWorld {
                        world: &mut self.world,
                        subject: ecs_entity,
                    };
                    fault = component.advance_command(command, &mut world).err();
                }
            },
        );
        let pose = mover.pose();
        if let Some(mut pet) = self.world.get_mut::<RoomPet>(ecs_entity) {
            pet.position = pose.position;
            pet.yaw = pose.yaw;
            pet.velocity = pose.velocity;
            pet.control_mover = Some(mover);
            pet.component = Some(component);
        }
        step_result.map_err(io::Error::other)?;
        if let Some(error) = fault {
            return Err(io::Error::other(error));
        }
        Ok(true)
    }

    pub(crate) fn temporary_control_command_frame(&self, target: u32) -> Option<u32> {
        let &ecs_entity = self.actors_index().pet_entities.get(&target)?;
        self.world
            .get::<RoomPet>(ecs_entity)?
            .control_mover
            .as_ref()?
            .pose()
            .frame
    }

    pub(crate) fn temporary_control_projection(&self, target: u32) -> Option<SceneProjection<'_>> {
        let &ecs_entity = self.actors_index().pet_entities.get(&target)?;
        let pet = self.world.get::<RoomPet>(ecs_entity)?;
        let snapshot = pet.component.as_ref()?.snapshot()?;
        let (graphs, _) = self.config().script_graphs.as_ref()?;
        let codecs = self
            .config()
            .script_codecs
            .as_deref()
            .or_else(|| self.config().stock_bots.as_ref().map(|c| c.codecs.as_ref()))?;
        Some(SceneProjection {
            snapshot,
            encoder: SnapshotEncoder::new(graphs, codecs),
        })
    }
}
