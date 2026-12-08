//! Server-side movement for an authored 104319 character capsule.

use std::{collections::BTreeMap, sync::Arc};

use crate::{
    collision_index::TriangleIndex,
    commands::Command,
    contact_body::CharacterBody,
    contact_cache::CapsulePose,
    contact_gjk::PointSetSize,
    contact_hull::HullContactError,
    contact_solver::clip_velocity,
    contact_world::ContactWorld,
    mover_ground::{GroundProbe, NOT_GROUND, ProbePose, pogo, standing_body},
    mover_kinematics::{Ground, MotionInput, Poses, VelocityStep, poses},
    mover_modifiers::{DirectionModifier, Modifier, ModifierKey, ModifierTimeline},
    mover_posture::{
        CROUCHED, IN_AIR, JUMPED, NOT_GROUND_UNDER, Posture, PostureStep, TOUCHING, snap,
    },
    mover_settings::MoverSettings,
    script_init::{
        MoveOutcome, MoveToKey, Relocation, ScriptedMotion, SweptDisplacement, VelocityAxis,
    },
    world::{Movement, NO_INPUT},
};

const ABYSS: f64 = 100.0;
pub fn abyss_floor(lowest: f64) -> f64 {
    snap(lowest - ABYSS)
}
const EPSILON: f64 = 1.1754943508222875e-36;

mod velocity;
pub use velocity::{VelocityChange, sample_movement_flags};

pub struct Mover {
    base: MoverSettings,
    mover_override: Option<MoverSettings>,
    category: u16,
    probe: GroundProbe,
    body: CharacterBody,
    posture: Posture,
    modifiers: ModifierTimeline,
    cinematic_aim: Option<[i32; 2]>,
    pitch_lock: Option<i32>,
    surface_target_mode: Option<orpheus_statescript::script_init::SurfaceTargetMode>,
    authored_facing: Option<[i32; 2]>,
    tether: Option<orpheus_statescript::script_init::TetherConstraint>,
    move_request: Option<([f64; 3], f64)>,
    player_dead: bool,
    player_stunned: bool,
    stop_for_stun: Option<u32>,
    velocity_changes: Vec<(u32, VelocityChange)>,
    script_velocity_changes: Vec<(u32, VelocityChange, bool)>,
    scripted_motion: Option<(u32, ScriptedMotion)>,
    scripted_motion_frame: Option<u32>,
    owner_move: Option<(MoveToKey, [f64; 3], f64)>,
    owner_move_result: Option<(u32, MoveToKey, MoveOutcome)>,
    /// measured velocity along the last posed drive; retired when its request leaves
    owner_drive_velocity: [f64; 3],
    /// Whether the last pose ran the owner-move drive AND moved the pose
    /// (reference: the owner's correction window opens on a committed,
    /// feet-moving drive pose only — a dt-discarded or fully seated drive
    /// is no scripted motion). Set by `move_body`, consumed by `step`.
    drive_pose_moved: bool,
    actor_contact: bool,
    corrected_input: bool,
    ball_roll_speed: Option<f64>,
    last_command: Option<Command>,
    last_input: Option<u32>,
    pose: Movement,
    #[cfg(feature = "lua-mods")]
    mod_gravity_scale: f64,
    #[cfg(feature = "lua-mods")]
    mod_speed_scale: f64,
    #[cfg(any(test, feature = "inspector"))]
    last_ground_probe: Option<orpheus_core::motion::DebugGroundProbe>,
    #[cfg(any(test, feature = "inspector"))]
    last_contact_normals: Vec<orpheus_core::motion::DebugContactNormal>,
}

impl Mover {
    pub fn new(
        base: MoverSettings,
        world: Arc<ContactWorld>,
        position: [f64; 3],
        yaw: i32,
        category: u16,
    ) -> Result<Self, PointSetSize> {
        let position = position.map(snap);
        Ok(Self {
            base,
            mover_override: None,
            category,
            probe: GroundProbe::new(&base)?,
            body: standing_body(&base, world, position, category),
            posture: Posture::new(&base),
            modifiers: ModifierTimeline::default(),
            cinematic_aim: None,
            pitch_lock: None,
            surface_target_mode: None,
            authored_facing: None,
            tether: None,
            move_request: None,
            player_dead: false,
            player_stunned: false,
            stop_for_stun: None,
            velocity_changes: Vec::new(),
            script_velocity_changes: Vec::new(),
            scripted_motion: None,
            scripted_motion_frame: None,
            owner_move: None,
            owner_move_result: None,
            owner_drive_velocity: [0.0; 3],
            drive_pose_moved: false,
            actor_contact: false,
            corrected_input: false,
            ball_roll_speed: None,
            last_command: None,
            last_input: None,
            pose: Movement {
                position,
                yaw,
                gravity: base.gravity_scale,
                ..Movement::default()
            },
            #[cfg(feature = "lua-mods")]
            mod_gravity_scale: 1.0,
            #[cfg(feature = "lua-mods")]
            mod_speed_scale: 1.0,
            #[cfg(any(test, feature = "inspector"))]
            last_ground_probe: None,
            #[cfg(any(test, feature = "inspector"))]
            last_contact_normals: Vec::new(),
        })
    }

    /// immutable placement probe sharing this mover's map and broken-prop state
    pub fn placement_probe(&self) -> CharacterBody {
        self.body.fresh_at(self.body.capsule_pose().position)
    }

    pub fn pose(&self) -> Movement {
        self.pose
    }

    /// The team proxy collision category this mover queries map geometry with.
    pub fn collision_category(&self) -> u16 {
        self.category
    }

    fn effective_base(&self) -> &MoverSettings {
        self.mover_override.as_ref().unwrap_or(&self.base)
    }

    pub fn set_mover_override(&mut self, override_settings: Option<MoverSettings>) {
        if self.mover_override == override_settings {
            return;
        }
        let active = override_settings.as_ref().unwrap_or(&self.base);
        let Ok(probe) = GroundProbe::new(active) else {
            return;
        };
        let mut posture = self.posture.clone();
        posture.set_spring_limits(active);
        let crouched = posture.crouched();
        let (radius, segment) = crate::mover_ground::capsule(active, crouched);
        let lift = pogo(active, crouched) as f32 + posture.spring_offset();
        let origin = crate::mover_ground::standing_origin(self.pose.position, lift);
        let mut body = self.body.fresh_at(origin);
        let mut resized = matches!(body.try_resize(radius, segment + radius), Ok(true));
        if !resized && override_settings.is_none() {
            // Near a wall or corner, exiting a temporary mover override (e.g.
            // Wrecking Ball leaving Roll mode back to Crab mode) expands the
            // capsule. Probe small radial/upward nudges so Crab mode never stays
            // permanently trapped in Roll mover physics, while blocked entry into
            // a wider override still leaves the active capsule untouched.
            const NUDGES: [[f64; 3]; 11] = [
                [0.0, 0.2, 0.0],
                [0.25, 0.0, 0.0],
                [-0.25, 0.0, 0.0],
                [0.0, 0.0, 0.25],
                [0.0, 0.0, -0.25],
                [0.25, 0.2, 0.25],
                [-0.25, 0.2, 0.25],
                [0.25, 0.2, -0.25],
                [-0.25, 0.2, -0.25],
                [0.5, 0.2, 0.0],
                [-0.5, 0.2, 0.0],
            ];
            for offset in NUDGES {
                let candidate_feet = [
                    self.pose.position[0] + offset[0],
                    self.pose.position[1] + offset[1],
                    self.pose.position[2] + offset[2],
                ];
                let candidate_origin = crate::mover_ground::standing_origin(candidate_feet, lift);
                let mut probe_body = self.body.fresh_at(candidate_origin);
                if matches!(probe_body.try_resize(radius, segment + radius), Ok(true)) {
                    body = probe_body;
                    self.pose.position = candidate_feet.map(snap);
                    resized = true;
                    break;
                }
            }
        }
        if !resized {
            return;
        }
        self.body = body;
        self.posture = posture;
        self.probe = probe;
        self.mover_override = override_settings;
    }

    pub fn eye_height(&self) -> f64 {
        self.effective_base().eye_height(self.crouched())
    }

    pub fn contact_capsule(&self) -> CapsulePose {
        self.body.capsule_pose()
    }

    pub fn set_breakables(&mut self, breakables: Arc<crate::collision_scene::BreakableState>) {
        self.body.set_breakables(breakables);
    }

    #[cfg(feature = "lua-mods")]
    pub fn set_mod_scales(&mut self, gravity_scale: f64, speed_scale: f64) {
        if gravity_scale.is_finite() && gravity_scale > 0.0 {
            self.mod_gravity_scale = gravity_scale.clamp(0.05, 10.0);
            self.pose.gravity = self.effective_base().gravity_scale * self.mod_gravity_scale;
        }
        if speed_scale.is_finite() && speed_scale > 0.0 {
            self.mod_speed_scale = speed_scale.clamp(0.1, 10.0);
        }
    }

    #[cfg(feature = "lua-mods")]
    pub fn mod_scales(&self) -> (f64, f64) {
        (self.mod_gravity_scale, self.mod_speed_scale)
    }

    #[cfg(any(test, feature = "inspector"))]
    pub fn debug_ground_probe(
        &self,
        entity: u32,
    ) -> Option<orpheus_core::motion::DebugGroundProbe> {
        self.last_ground_probe.map(|mut probe| {
            probe.entity = entity;
            probe
        })
    }

    #[cfg(any(test, feature = "inspector"))]
    pub fn debug_contact_normals(
        &self,
        entity: u32,
    ) -> impl Iterator<Item = orpheus_core::motion::DebugContactNormal> + '_ {
        self.last_contact_normals
            .iter()
            .copied()
            .map(move |mut contact| {
                contact.entity = entity;
                contact
            })
    }

    pub fn capsule(&self) -> (f64, f64) {
        let base = self.effective_base();
        if self.crouched() {
            (base.crouch_height, base.crouch_radius)
        } else {
            (base.stand_height, base.stand_radius)
        }
    }

    pub fn crouched(&self) -> bool {
        self.posture.crouched()
    }

    pub fn spring_offset(&self) -> f32 {
        self.posture.spring_offset()
    }

    pub fn track_modifiers(&mut self, frame: u32, active: &BTreeMap<ModifierKey, Modifier>) {
        self.modifiers.track(frame, active);
    }

    pub fn track_direction_modifiers(
        &mut self,
        frame: u32,
        active: &BTreeMap<ModifierKey, DirectionModifier>,
    ) {
        self.modifiers.track_directions(frame, active);
    }

    pub fn character_collision_for_snapshot(&self, admitted_at: u32) -> bool {
        // Room ticks and input frames can diverge. Use the next frame on the
        // capsule's own clock to include newly started or retired intervals.
        let frame = self.pose.frame.unwrap_or(admitted_at).wrapping_add(1);
        self.character_collision_at(frame)
    }

    fn character_collision_at(&self, frame: u32) -> bool {
        self.modifiers
            .at(frame)
            .character_collision(self.effective_base())
    }

    pub fn set_cinematic_aim(&mut self, aim: Option<[i32; 2]>) {
        self.cinematic_aim = aim;
    }

    pub fn set_pitch_lock(&mut self, pitch: Option<i32>) {
        self.pitch_lock = pitch;
    }

    pub fn set_surface_target_mode(
        &mut self,
        mode: Option<orpheus_statescript::script_init::SurfaceTargetMode>,
    ) {
        self.surface_target_mode = mode;
    }

    pub fn set_authored_facing(&mut self, facing: Option<[i32; 2]>) {
        self.authored_facing = facing;
    }

    pub fn set_tether(
        &mut self,
        tether: Option<orpheus_statescript::script_init::TetherConstraint>,
    ) {
        self.tether = tether;
    }

    pub fn set_move_request(&mut self, request: Option<([f64; 3], f64)>) {
        self.move_request = request;
    }

    pub fn queue_velocity_change(&mut self, frame: u32, change: VelocityChange) {
        Self::push_merged_velocity_change(&mut self.velocity_changes, frame, change);
    }

    /// Stage a StateScript `STU_FF3471E9` velocity action to run in the retail
    /// post-step velocity-action phase (`RVA C31870`), after friction and
    /// gravity, with scalar speed channels applied before vector deltas.
    pub fn queue_script_velocity_change(
        &mut self,
        frame: u32,
        change: VelocityChange,
        server_only: bool,
    ) {
        if !change.valid() {
            return;
        }
        self.script_velocity_changes
            .push((frame, change, server_only));
    }

    /// Stage a velocity edit produced by a room-triggered status script
    /// (such as Piledriver `0x165A` or Uppercut `0x0E7D`). Non-impulse resets
    /// and clamps apply before any external combat impulse queued for the same
    /// frame so a victim script clears prior momentum without cancelling the
    /// knockback that attached it.
    pub fn queue_status_velocity_change(&mut self, frame: u32, change: VelocityChange) {
        Self::push_status_velocity_change(&mut self.velocity_changes, frame, change);
    }

    pub fn push_status_velocity_change(
        queue: &mut Vec<(u32, VelocityChange)>,
        frame: u32,
        change: VelocityChange,
    ) {
        if !change.valid() {
            return;
        }
        if matches!(change, VelocityChange::Impulse(_)) {
            Self::push_merged_velocity_change(queue, frame, change);
            return;
        }
        if let Some(index) = queue
            .iter()
            .position(|(due, queued)| *due == frame && matches!(queued, VelocityChange::Impulse(_)))
        {
            queue.insert(index, (frame, change));
        } else {
            queue.push((frame, change));
        }
    }

    pub fn push_merged_velocity_change(
        queue: &mut Vec<(u32, VelocityChange)>,
        frame: u32,
        change: VelocityChange,
    ) {
        if !change.valid() {
            return;
        }
        if let VelocityChange::Impulse(incoming) = change {
            if let Some((_, VelocityChange::Impulse(existing))) = queue
                .iter_mut()
                .find(|(due, queued)| *due == frame && matches!(queued, VelocityChange::Impulse(_)))
            {
                for axis in 0..3 {
                    if incoming[axis].abs() > existing[axis].abs() {
                        existing[axis] = incoming[axis];
                    }
                }
                return;
            }
        }
        queue.push((frame, change));
    }

    /// Keep the first request until its first actual pose at or after `frame`.
    pub fn queue_scripted_motion(&mut self, frame: u32, motion: ScriptedMotion) -> bool {
        if self.scripted_motion.is_some() {
            return false;
        }
        self.scripted_motion = Some((frame, motion));
        true
    }

    #[cfg(feature = "lua-mods")]
    pub fn force_scripted_motion(&mut self, frame: u32, motion: ScriptedMotion) {
        self.scripted_motion = Some((frame, motion));
    }

    #[cfg(feature = "lua-mods")]
    pub fn set_mod_facing(&mut self, yaw: i32, pitch: i32) {
        self.pose.yaw = yaw;
        self.pose.pitch = pitch;
    }

    pub fn queue_swept_displacement(
        &mut self,
        frame: u32,
        displacement: SweptDisplacement,
    ) -> bool {
        self.queue_scripted_motion(frame, ScriptedMotion::Sweep(displacement))
    }

    /// Drop queued and continuous script controls while keeping the resolved
    /// pose, current momentum and queued external impulses.
    pub fn clear_pending_script_motion(&mut self) {
        self.tether = None;
        self.modifiers.clear_directions();
        self.velocity_changes
            .retain(|(_, change)| matches!(change, VelocityChange::Impulse(_)));
        self.script_velocity_changes.clear();
        self.scripted_motion = None;
        self.owner_move = None;
        self.owner_drive_velocity = [0.0; 3];
        self.move_request = None;
        self.ball_roll_speed = None;
    }

    pub fn clear_pending_motion(&mut self) {
        self.tether = None;
        self.velocity_changes.clear();
        self.script_velocity_changes.clear();
        self.stop_for_stun = None;
        self.clear_pending_script_motion();
    }

    pub fn has_pending_script_motion(&self) -> bool {
        self.scripted_motion.is_some()
    }

    /// Whether this successfully completed pose moved through a script request.
    pub fn scripted_motion_at(&self, frame: u32) -> bool {
        self.scripted_motion_frame == Some(frame)
    }

    pub fn set_owner_move(&mut self, request: Option<(MoveToKey, [f64; 3], f64)>) {
        if self.owner_move.is_some() && request.is_none() {
            // fixed-target drive contributes movement only while owned; retire its measured
            // component while preserving later impulses and perpendicular velocity
            for axis in 0..3 {
                self.pose.velocity[axis] -= self.owner_drive_velocity[axis];
            }
            self.owner_drive_velocity = [0.0; 3];
        }
        self.owner_move = request;
    }

    pub fn owner_move_result(&self, frame: u32) -> Option<(MoveToKey, MoveOutcome)> {
        self.owner_move_result
            .filter(|(posed, _, _)| *posed == frame)
            .map(|(_, key, outcome)| (key, outcome))
    }

    pub fn needs_owner_correction_at(&self, frame: u32) -> bool {
        self.scripted_motion_at(frame)
            || (self.pose.frame == Some(frame) && (self.actor_contact || self.corrected_input))
    }

    pub fn set_ball_roll_speed(&mut self, speed: Option<f64>) {
        self.ball_roll_speed = speed.filter(|s| s.is_finite() && *s > 0.0);
    }

    /// Apply a soft horizontal separation nudge when overlapping an allied actor.
    pub fn apply_ally_separation(&mut self, delta: [f64; 2], blockers: &[CapsulePose], dt: f64) {
        if delta == [0.0; 2]
            || !delta[0].is_finite()
            || !delta[1].is_finite()
            || dt <= 0.0
            || !dt.is_finite()
            || !self
                .pose
                .frame
                .is_some_and(|frame| self.character_collision_at(frame))
        {
            return;
        }
        let start = self.body.position();
        let mut staged = self.body.fresh_at(start);
        let Ok(moved) = staged.move_capsule_against(
            [delta[0] as f32, 0.0, delta[1] as f32],
            dt as f32,
            blockers,
        ) else {
            return;
        };
        let feet = std::array::from_fn(|axis| {
            self.pose.position[axis] + f64::from(moved.position[axis]) - f64::from(start[axis])
        })
        .map(snap);
        if feet == self.pose.position {
            return;
        }
        staged.teleport(self.capsule_origin(feet));
        self.body = staged;
        self.pose.position = feet;
        self.actor_contact = true;
    }

    /// Simulate the newest command and any reconstructible poses before it.
    /// The callback can advance the body's statescript at each posed frame.
    pub fn step(
        &mut self,
        rays: &TriangleIndex,
        newest: Command,
        dt: f64,
        after_pose: impl FnMut(&mut Self, Command),
    ) -> Result<(), HullContactError> {
        self.step_against(rays, newest, dt, &[], after_pose)
    }

    /// Use one frozen actor-contact slice for this command's recovered poses.
    pub fn step_against(
        &mut self,
        rays: &TriangleIndex,
        newest: Command,
        dt: f64,
        blockers: &[CapsulePose],
        after_pose: impl FnMut(&mut Self, Command),
    ) -> Result<(), HullContactError> {
        let mut pending = self.pending_poses(newest);
        self.step_pending(rays, &mut pending, dt, usize::MAX, || blockers, after_pose)?;
        Ok(())
    }

    pub fn pending_poses(&self, newest: Command) -> Poses {
        poses(self.last_command, newest)
    }

    pub fn set_player_dead(&mut self, dead: bool) {
        self.player_dead = dead;
    }

    pub fn stun(&mut self, frame: u32) {
        self.player_stunned = true;
        self.clear_pending_script_motion();
        self.stop_for_stun = Some(self.stop_for_stun.map_or(frame, |due| due.min(frame)));
    }

    pub fn clear_stun(&mut self) {
        self.player_stunned = false;
    }

    pub fn is_stunned(&self) -> bool {
        self.player_stunned
    }

    pub fn step_pending<B: AsRef<[CapsulePose]>>(
        &mut self,
        rays: &TriangleIndex,
        pending: &mut Poses,
        dt: f64,
        limit: usize,
        mut actor_capsules: impl FnMut() -> B,
        mut after_pose: impl FnMut(&mut Self, Command),
    ) -> Result<usize, HullContactError> {
        let blockers = if limit != 0 && pending.len() != 0 {
            Some(actor_capsules())
        } else {
            None
        };
        let blockers = blockers.as_ref().map_or(&[][..], AsRef::as_ref);
        let mut stepped = 0;
        let mut last_stepped = None;
        for mut command in pending.by_ref().take(limit) {
            let corrected_input = self.player_stunned
                && (command.right != 0
                    || command.forward != 0
                    || command.buttons
                        & (orpheus_wire::commands::CROUCH | orpheus_wire::commands::JUMP)
                        != 0);
            if self.player_dead || self.player_stunned {
                command = Command {
                    frame: command.frame,
                    yaw: command.yaw,
                    pitch: command.pitch,
                    ..Command::default()
                };
            }
            last_stepped = Some(command);
            if let Some(aim) = self.cinematic_aim.or(self.authored_facing) {
                [command.yaw, command.pitch] = aim;
            } else if let Some(pitch) = self.pitch_lock {
                command.pitch = pitch;
            }
            self.step_pose(rays, command, dt, blockers)?;
            self.corrected_input = corrected_input;
            after_pose(self, command);
            stepped += 1;
        }
        if let Some(command) = last_stepped.filter(|_| pending.len() == 0) {
            self.last_command = Some(command);
        }
        Ok(stepped)
    }

    fn step_pose(
        &mut self,
        rays: &TriangleIndex,
        command: Command,
        dt: f64,
        blockers: &[CapsulePose],
    ) -> Result<(), HullContactError> {
        let active = self.modifiers.at(command.frame);
        let base_settings = *self.effective_base();
        #[cfg(feature = "lua-mods")]
        let settings = {
            let mut settings = active.settings(&base_settings);
            if (self.mod_gravity_scale - 1.0).abs() > 1e-6 {
                settings.gravity_scale *= self.mod_gravity_scale;
            }
            if (self.mod_speed_scale - 1.0).abs() > 1e-6 {
                settings.run_forward *= self.mod_speed_scale;
                settings.run_backward *= self.mod_speed_scale;
                settings.run_strafe *= self.mod_speed_scale;
                settings.crouch_forward *= self.mod_speed_scale;
                settings.crouch_backward *= self.mod_speed_scale;
                settings.crouch_strafe *= self.mod_speed_scale;
            }
            settings
        };
        #[cfg(not(feature = "lua-mods"))]
        let mut settings = active.settings(&base_settings);
        #[cfg(feature = "lua-mods")]
        let mut settings = settings;
        if let Some(roll_speed) = self.ball_roll_speed {
            settings.run_forward = settings.run_forward.max(roll_speed);
            settings.run_backward = settings.run_backward.max(roll_speed);
            settings.run_strafe = settings.run_strafe.max(roll_speed);
        }
        let blockers = if settings.character_collision != 0 {
            blockers
        } else {
            &[]
        };
        self.scripted_motion_frame = None;
        self.owner_move_result = None;
        let mut scripted_motion_changed = false;
        let mut swept_actor_contact = false;
        if self
            .scripted_motion
            .is_some_and(|(frame, _)| frame <= command.frame)
        {
            // Consume once even if the solver rejects the attempt. Stage on a
            // fresh capsule so an error cannot separate the body from its feet.
            if let Some((_, motion)) = self.scripted_motion.take() {
                let before = self.pose.position;
                match motion {
                    ScriptedMotion::Sweep(displacement) => {
                        swept_actor_contact =
                            self.apply_swept_displacement(displacement, dt, blockers)?;
                    }
                    ScriptedMotion::Relocate(relocation) => {
                        self.apply_relocation(relocation, blockers)?;
                    }
                    ScriptedMotion::Teleport(relocation) => {
                        self.apply_teleport(relocation, blockers)?;
                    }
                }
                scripted_motion_changed = self.pose.position != before;
            }
        }
        let mut launched = false;
        let mut velocity_edited = false;
        if self
            .stop_for_stun
            .is_some_and(|frame| frame <= command.frame)
        {
            self.stop_for_stun = None;
            velocity_edited = self.pose.velocity[0] != 0.0 || self.pose.velocity[2] != 0.0;
            self.pose.velocity[0] = 0.0;
            self.pose.velocity[2] = 0.0;
            scripted_motion_changed |= velocity_edited;
        }
        self.velocity_changes.retain(|&(frame, change)| {
            if frame <= command.frame {
                let before = self.pose.velocity;
                launched |= change.apply_with_jump(&mut self.pose.velocity, settings.jump_speed);
                if self.pose.velocity[1] > 0.0 && before[1] <= 0.0 {
                    launched = true;
                }
                velocity_edited |= self.pose.velocity != before;
                scripted_motion_changed |=
                    !matches!(change, VelocityChange::Delta(_)) && self.pose.velocity != before;
                false
            } else {
                true
            }
        });
        let move_to_velocity = self.move_request.and_then(|(dest, speed)| {
            let delta = [
                dest[0] - self.pose.position[0],
                dest[1] - self.pose.position[1],
                dest[2] - self.pose.position[2],
            ];
            let dist = delta[0].hypot(delta[1]).hypot(delta[2]);
            if dist <= 0.1 || !dist.is_finite() || speed <= 0.0 {
                return None;
            }
            let step_speed = speed.min(dist / dt.max(1e-4));
            let scale = step_speed / dist;
            let hop_y = if dist > 2.2
                && (-0.25..0.75).contains(&delta[1])
                && self.posture.ground() == Ground::Standing
            {
                4.8
            } else {
                delta[1] * scale
            };
            Some([delta[0] * scale, hop_y, delta[2] * scale])
        });
        if let Some(mv) = move_to_velocity {
            self.pose.velocity = mv;
            if mv[1] > 0.0 {
                launched = true;
            }
            scripted_motion_changed = true;
        }
        if launched && self.pose.velocity[1] > 0.0 {
            self.posture.begin_velocity_launch();
        }
        let mut input = MotionInput::from(&command).with_modifiers(&active);
        // The authored direction has already been packed by the server. Keep
        // its pitch, including straight up or down, when it supplies the pose.
        if let (None, Some(_), Ok(pitch)) = (
            self.cinematic_aim,
            self.authored_facing,
            i16::try_from(command.pitch),
        ) {
            input.pitch = pitch;
            input.pitch_held = false;
        }
        let mut probe = self.probe.probe(
            rays,
            self.body.world(),
            &settings,
            ProbePose {
                feet: self.pose.position,
                velocity: self.pose.velocity,
                spring: self.posture.spring_offset(),
                crouched: self.posture.crouched(),
                airborne: self.posture.ground() != Ground::Standing,
            },
            dt,
            self.category,
        )?;
        // Allow standing solidly on top of an enemy actor's head capsule.
        let mut standing_on_actor = false;
        if !blockers.is_empty() && self.pose.velocity[1] <= 0.5 {
            let self_radius = if self.posture.crouched() {
                settings.crouch_radius
            } else {
                settings.stand_radius
            };
            let feet_y = self.pose.position[1];
            let mut best_crown: Option<f64> = None;
            for blocker in blockers {
                let b_top = f64::from(blocker.position[1] + blocker.top + blocker.radius);
                let dx = self.pose.position[0] - f64::from(blocker.position[0]);
                let dz = self.pose.position[2] - f64::from(blocker.position[2]);
                let min_dist = self_radius + f64::from(blocker.radius);
                if dx.hypot(dz) < min_dist
                    && feet_y >= b_top - 0.55
                    && feet_y <= b_top + settings.step_down + 0.15
                    && best_crown.is_none_or(|prev| b_top > prev)
                {
                    best_crown = Some(b_top);
                }
            }
            if let Some(crown_y) = best_crown {
                if probe.ground.is_none_or(|hit| crown_y > hit.y) {
                    probe.ground = Some(crate::collision_index::GroundHit {
                        y: crown_y,
                        normal: [0.0, 1.0, 0.0],
                        plane_offset: 0.0,
                        mask: self.category,
                        surface: 0,
                    });
                    standing_on_actor = true;
                }
            }
        }
        #[cfg(any(test, feature = "inspector"))]
        {
            let origin = self.pose.position;
            self.last_ground_probe = Some(orpheus_core::motion::DebugGroundProbe {
                tick: command.frame,
                entity: 0,
                origin,
                hit: probe.ground.map(|hit| [origin[0], hit.y, origin[2]]),
                normal: probe.ground.map(|hit| hit.normal),
                grounded: probe.ground.is_some(),
                non_ground_under: probe.non_ground_under,
            });
        }
        self.posture.advance(
            PostureStep {
                command: &command,
                base: &base_settings,
                values: &settings,
                mods: &active,
                probe,
                dt,
                pitch_held: input.pitch_held,
            },
            &mut self.pose.position,
            &mut self.pose.velocity,
            |radius, top| self.body.try_resize_against(radius, top, blockers),
        )?;
        let ground = self.posture.ground();
        let mut velocity = if let Some(mv) = move_to_velocity {
            mv
        } else {
            let mut velocity = VelocityStep {
                base: &base_settings,
                settings: &settings,
                input,
                ground,
                crouched: self.posture.crouched(),
                dt,
            }
            .advance(self.pose.velocity);
            active.apply_velocity(&mut velocity, settings.jump_speed);
            velocity
        };
        let normal = probe.ground.map_or([0.0, 1.0, 0.0], |hit| hit.normal);
        // Retail `RVA C31870`: StateScript `STU_FF3471E9` velocity actions run
        // after `VelocityStep::advance` (friction, steering, gravity), with
        // scalar speed channels (`32..35`) applied before world-space vector
        // deltas so a same-tick exit cap + jump-cancel impulse produces
        // `cap + impulse` rather than capping the impulse away.
        let mut due_script_velocity = Vec::new();
        self.script_velocity_changes.retain(|&entry| {
            if entry.0 <= command.frame {
                due_script_velocity.push(entry);
                false
            } else {
                true
            }
        });
        if !due_script_velocity.is_empty() {
            let before = velocity;
            let mut any_server_only = false;
            let mut script_launched = false;
            for &(_, change, server_only) in &due_script_velocity {
                if change.is_scalar_speed_op() {
                    script_launched |= change.apply_with_jump(&mut velocity, settings.jump_speed);
                    any_server_only |= server_only;
                }
            }
            for &(_, change, server_only) in &due_script_velocity {
                if !change.is_scalar_speed_op() {
                    script_launched |= change.apply_with_jump(&mut velocity, settings.jump_speed);
                    any_server_only |= server_only;
                }
            }
            if !velocity.iter().all(|v| v.is_finite()) {
                velocity = before;
            } else if velocity != before {
                velocity_edited = true;
                if any_server_only {
                    scripted_motion_changed = true;
                }
                let lift_along_normal = (velocity[0] - before[0]) * normal[0]
                    + (velocity[1] - before[1]) * normal[1]
                    + (velocity[2] - before[2]) * normal[2];
                if ground == Ground::Standing
                    && (script_launched || (lift_along_normal > 0.004 && velocity[1] > 0.004))
                {
                    self.posture.begin_velocity_launch();
                }
            }
        }
        if ground != Ground::Standing && move_to_velocity.is_none() {
            self.posture.apply_fall(settings.gravity_scale, dt);
        }
        // A pre-cast jump is history, not a jump request on the terminal pose.
        let allow_arrival_settle = settings.gravity_scale > 0.0
            && active.intent(
                crate::mover_modifiers::JUMP_INTENT,
                f64::from(u8::from(
                    command.buttons & orpheus_wire::commands::JUMP != 0,
                )),
            ) <= 0.5
            && !velocity_edited
            && !scripted_motion_changed;
        let (vertical, actor_contact, tether_limited) = if let Some(mode) = self.surface_target_mode
        {
            self.step_surface_target(rays, velocity, dt, mode);
            (0.0, false, false)
        } else {
            self.move_body(
                rays,
                velocity,
                normal,
                dt,
                command.frame,
                blockers,
                &settings,
                allow_arrival_settle,
                standing_on_actor,
            )?
        };
        // Reference parity: the owner's correction window opens on a pose
        // whose dt-valid drive actually moved the feet, not on every predicted
        // tether swing tick (client predicts `0x14E4` tether locally; forcing
        // corrections every tick rubber-bands the swing).
        let _ = tether_limited;
        scripted_motion_changed |= self.drive_pose_moved;
        self.posture.finish_fall(settings.gravity_scale, vertical);

        if input.throttles != [0; 2] {
            self.last_input = Some(command.frame);
            self.pose.input_throttles = input.throttles;
        }
        self.pose.frame = Some(command.frame);
        self.pose.input_frame = match self.last_input {
            Some(frame) if frame == command.frame => None,
            frame => Some(frame.unwrap_or(NO_INPUT)),
        };
        self.pose.throttles = input.throttles;
        self.pose.yaw = input.yaw;
        self.pose.pitch = i32::from(input.pitch);
        self.pose.flags = self.posture.flags;
        self.pose.air_ticks = self.posture.air_ticks;
        self.pose.crouch_frame = self.posture.crouch_end;
        self.pose.gravity = settings.gravity_scale;
        self.pose.spring = self.posture.spring_steps().map(i32::from);
        self.pose.spring_speed = f64::from(self.posture.spring_speed());
        self.pose.fall = self.posture.fall;
        self.scripted_motion_frame = scripted_motion_changed.then_some(command.frame);
        // A clipped sweep can leave the snapped pose unchanged while still
        // needing to correct the owner's prediction of that displacement.
        self.actor_contact = swept_actor_contact || actor_contact || standing_on_actor;
        Ok(())
    }

    /// Advance surface-targeting ghost motion (retail `STU_6154B909`, e.g. Meteor Strike).
    /// Probes walkable surfaces up to `cur_y + max_climb_height` without colliding against
    /// the vertical face of climbable ledges, while still blocking full-height sealed walls
    /// and respecting `stay_under_roof` overhead ceilings.
    fn step_surface_target(
        &mut self,
        rays: &TriangleIndex,
        velocity: [f64; 3],
        dt: f64,
        mode: orpheus_statescript::script_init::SurfaceTargetMode,
    ) {
        self.drive_pose_moved = false;
        let [mut cx, mut cy, mut cz] = self.pose.position;
        let start = [cx, cy, cz];
        let total_dx = velocity[0] * dt;
        let total_dz = velocity[2] * dt;
        let total_dist = total_dx.hypot(total_dz);
        let substeps = ((total_dist / 0.45).ceil() as usize).clamp(1, 8);
        let step_dx = total_dx / substeps as f64;
        let step_dz = total_dz / substeps as f64;

        let try_step = |ox: f64, oy: f64, oz: f64, nx: f64, nz: f64| -> Option<f64> {
            let mut ceiling_y = oy + mode.max_climb_height;
            if mode.stay_under_roof {
                if let Ok(Some(roof)) = rays.cast_ray(
                    [ox, oy + 0.5, oz],
                    [0.0, 1.0, 0.0],
                    mode.max_climb_height + 2.0,
                    self.category,
                ) {
                    ceiling_y = ceiling_y.min((oy + 0.5 + roof.distance - 0.35).max(oy + 1.0));
                }
            }
            let min_y = mode.min_y.max(oy - 30.0);
            let floor_hit = rays.ground(nx, nz, ceiling_y, min_y, self.category)?;
            let ddx = nx - ox;
            let ddz = nz - oz;
            let dist = ddx.hypot(ddz);
            if dist > 1e-4 {
                // Check clearance above the higher of the current and destination surfaces:
                // open air passes freely onto climbable high ground, while full-height sealed
                // perimeter/room walls block and slide cleanly.
                let probe_y = oy.max(floor_hit.y) + 0.8;
                let dir = [ddx / dist, 0.0, ddz / dist];
                if let Ok(Some(wall)) =
                    rays.cast_ray([ox, probe_y, oz], dir, dist + 0.25, self.category)
                {
                    if wall.normal[1].abs() < 0.5 && wall.distance < dist + 0.05 {
                        return None;
                    }
                }
            }
            Some(snap(floor_hit.y))
        };

        for _ in 0..substeps {
            if let Some(ny) = try_step(cx, cy, cz, cx + step_dx, cz + step_dz) {
                cx += step_dx;
                cy = ny;
                cz += step_dz;
            } else if let Some(ny) = (step_dx.abs() > 1e-6)
                .then(|| try_step(cx, cy, cz, cx + step_dx, cz))
                .flatten()
            {
                cx += step_dx;
                cy = ny;
            } else if let Some(ny) = (step_dz.abs() > 1e-6)
                .then(|| try_step(cx, cy, cz, cx, cz + step_dz))
                .flatten()
            {
                cz += step_dz;
                cy = ny;
            } else {
                // Still snap vertical elevation cleanly even when blocked horizontally.
                if let Some(ny) = try_step(cx, cy, cz, cx, cz) {
                    cy = ny;
                }
                break;
            }
        }
        let next_pos = [snap(cx), snap(cy), snap(cz)];
        self.pose.position = next_pos;
        self.body = self.body.fresh_at(self.capsule_origin(next_pos));
        if dt > 1e-6 {
            self.pose.velocity = [
                f64::from(((next_pos[0] - start[0]) / dt) as f32),
                0.0,
                f64::from(((next_pos[2] - start[2]) / dt) as f32),
            ];
        } else {
            self.pose.velocity = [velocity[0], 0.0, velocity[2]];
        }
    }

    fn apply_swept_displacement(
        &mut self,
        displacement: SweptDisplacement,
        dt: f64,
        actor_capsules: &[CapsulePose],
    ) -> Result<bool, HullContactError> {
        let start = self.body.position();
        let mut staged = self.body.fresh_at(start);
        let movement =
            staged.move_capsule_against(displacement.delta(), dt as f32, actor_capsules)?;
        let actor_contact = movement.actor_contact;
        let end = movement.position;
        let feet = std::array::from_fn(|axis| {
            self.pose.position[axis] + f64::from(end[axis]) - f64::from(start[axis])
        })
        .map(snap);
        staged.teleport(self.capsule_origin(feet));
        self.body = staged;
        self.pose.position = feet;
        Ok(actor_contact)
    }

    pub fn set_room_contacts(
        &mut self,
        world: Arc<ContactWorld>,
        carry: Option<[f64; 3]>,
        dt: f64,
    ) -> Result<(), HullContactError> {
        if let Some(displacement) = carry.and_then(SweptDisplacement::new) {
            self.apply_swept_displacement(displacement, dt, &[])?;
        }
        self.body.set_contact_layer(world);
        Ok(())
    }

    fn apply_relocation(
        &mut self,
        relocation: Relocation,
        blockers: &[CapsulePose],
    ) -> Result<(), HullContactError> {
        let Some(feet) = relocation
            .destination_from(self.pose.position)
            .map(|feet| feet.map(snap))
        else {
            return Ok(());
        };
        let delta = std::array::from_fn(|axis| feet[axis] - self.pose.position[axis]);
        if SweptDisplacement::new(delta).is_none() {
            return Ok(());
        }
        let origin = self.capsule_origin(feet);
        if self.body.relocate_if_clear(origin, blockers)? {
            self.pose.position = feet;
        }
        Ok(())
    }

    fn apply_teleport(
        &mut self,
        relocation: Relocation,
        blockers: &[CapsulePose],
    ) -> Result<(), HullContactError> {
        let Some(feet) = relocation.teleport_destination().map(|feet| feet.map(snap)) else {
            return Ok(());
        };
        let origin = self.capsule_origin(feet);
        if self.body.relocate_if_clear(origin, blockers)? {
            self.pose.position = feet;
            return Ok(());
        }
        let lifted = [feet[0], feet[1] + 0.35, feet[2]];
        let lifted_origin = self.capsule_origin(lifted);
        if self.body.relocate_if_clear(lifted_origin, blockers)? {
            self.pose.position = lifted;
        }
        Ok(())
    }

    fn capsule_origin(&self, [x, y, z]: [f64; 3]) -> [f32; 3] {
        let lift = pogo(self.effective_base(), self.posture.crouched()) as f32
            + self.posture.spring_offset();
        [x as f32, (y + f64::from(lift)) as f32, z as f32]
    }

    #[allow(clippy::too_many_arguments)]
    fn move_body(
        &mut self,
        rays: &TriangleIndex,
        velocity: [f64; 3],
        normal: [f64; 3],
        dt: f64,
        _frame: u32,
        blockers: &[CapsulePose],
        settings: &MoverSettings,
        allow_arrival_settle: bool,
        standing_on_actor: bool,
    ) -> Result<(f64, bool, bool), HullContactError> {
        let grounded = self.posture.ground() == Ground::Standing;
        self.drive_pose_moved = false;
        let [x, y, z] = velocity;
        let velocity = if grounded && (x * x + y * y) + z * z >= EPSILON {
            along_ground([x, z], normal)
        } else {
            velocity
        };
        let [x, y, z] = velocity.map(|axis| axis as f32);
        let dt = dt as f32;
        let rise = self.posture.spring_speed();
        // Replace this pose's displacement, not the capsule solver. The
        // measured sweep velocity seeds ordinary movement after scope exit.
        // A drive whose whole step falls under the quantisation is dropped
        // for this pose: the driven velocity reads the authored zero and no
        // ending fires (reference mover.py:942-946, 215).
        let drive = self.owner_move.filter(|(_, _, speed)| {
            speed.is_finite() && f64::from(dt).is_finite() && *speed * f64::from(dt) >= SCRIPT_STEP
        });
        let [x, y, z] = if self.owner_move.is_some() && drive.is_none() {
            [0.0, 0.0, 0.0]
        } else {
            [x, y, z]
        };
        let ordinary_displacement = [
            ((0.0 * rise + x) * dt) + 0.0,
            ((rise + y) * dt) + 0.0,
            ((0.0 * rise + z) * dt) + 0.0,
        ];
        let start = self.body.position();
        let previous_feet = self.pose.position;
        let displacement = drive.map_or(ordinary_displacement, |(_, destination, speed)| {
            let delta = std::array::from_fn::<_, 3, _>(|i| destination[i] - previous_feet[i]);
            let length = distance(delta);
            let step = (speed * f64::from(dt)).min(length).min(32.0);
            delta.map(|axis| {
                if length > 0.0 {
                    (axis * step / length) as f32
                } else {
                    0.0
                }
            })
        });
        // Constrain the same proposed step that reaches map and actor collision,
        // after the current input, script impulses, ground slope and spring.
        let limited = self
            .tether
            .and_then(|tether| tether.constrain_step(previous_feet, displacement.map(f64::from)));
        let (displacement, velocity) = if let Some(step) = limited {
            let step = step.map(|axis| axis as f32);
            (step, [step[0] / dt, step[1] / dt - rise, step[2] / dt])
        } else {
            (displacement, [x, y, z])
        };
        let movement = self.body.move_capsule_against(displacement, dt, blockers)?;
        let actor_contact = movement.actor_contact;
        let [mut x, mut y, mut z] = clip_velocity(velocity, movement.planes).map(f64::from);
        let tether_liftoff = grounded && limited.is_some() && y > 0.5;
        if tether_liftoff {
            self.posture.flags |= u32::from(crate::mover_ground::NOT_GROUND);
            self.posture.air_ticks = self.posture.air_ticks.max(1);
        } else if grounded {
            let squared = (x * x + y * y) + z * z;
            let flat = x * x + z * z;
            if squared >= EPSILON && flat >= EPSILON {
                let factor = (squared / flat).sqrt();
                (x, y, z) = (x * factor, 0.0, z * factor);
            }
        }
        self.posture.flags =
            (self.posture.flags & !TOUCHING) | (u32::from(movement.touching) * TOUCHING);
        // Preserve wall-ride / wall-climb vertical glide when touching a wall with
        // reduced gravity so Lúcio/Genji/Hanzo are not dragged down by wall friction.
        if !grounded && movement.touching && settings.gravity_scale <= 0.25 && y < 0.0 {
            y = 0.0;
        }
        let active_base = *self.mover_override.as_ref().unwrap_or(&self.base);
        let lift =
            pogo(&active_base, self.posture.crouched()) as f32 + self.posture.spring_offset();
        #[cfg(any(test, feature = "inspector"))]
        let contact_planes: Vec<[f64; 3]> = movement
            .planes
            .iter()
            .take(orpheus_core::motion::MAX_DEBUG_MOVER_NORMALS)
            .map(|plane| plane.normal.map(f64::from))
            .collect();
        let mut capsule_end = movement.position;
        if drive.is_some() && displacement[1] < 0.0 {
            let [end_x, end_y, end_z] = capsule_end;
            let foot_y = f64::from(end_y - lift);
            let start_foot_y = f64::from(start[1] - lift);
            if foot_y < start_foot_y {
                let max_slope = settings.max_slope.to_radians().clamp(0.0, 1.5707845).cos();
                if let Some(hit) = rays.ground(
                    f64::from(end_x),
                    f64::from(end_z),
                    start_foot_y + SCRIPT_STEP,
                    foot_y - SCRIPT_STEP,
                    self.category,
                ) {
                    if hit.surface & NOT_GROUND == 0 && hit.normal[1] > max_slope && hit.y > foot_y
                    {
                        capsule_end[1] = (hit.y + f64::from(lift)) as f32;
                    }
                }
            }
        }
        let [px, py, pz] = capsule_end;
        let feet = f64::from(py - lift);
        let floor = abyss_floor(rays.lowest());
        let feet_raw = [f64::from(px), feet.max(floor), f64::from(pz)];
        self.pose.position = std::array::from_fn(|i| {
            let v = feet_raw[i];
            if v.is_finite() {
                snap(v.clamp(-8000.0, 8000.0))
            } else {
                previous_feet[i]
            }
        });
        #[cfg(any(test, feature = "inspector"))]
        {
            let point = self.pose.position;
            self.last_contact_normals.clear();
            self.last_contact_normals
                .extend(contact_planes.into_iter().map(|normal| {
                    orpheus_core::motion::DebugContactNormal {
                        tick: _frame,
                        entity: 0,
                        point,
                        normal,
                    }
                }));
        }
        let [px, py, pz] = self.pose.position;
        self.body
            .teleport([px as f32, (py + f64::from(lift)) as f32, pz as f32]);
        if feet < floor {
            y = 0.0;
        }
        if let Some((key, destination, _)) = drive {
            // The drive branch ran (dt-valid): the pose counts as scripted
            // motion for the owner's correction window only if the drive
            // actually moved the feet (reference: server_motion opens the
            // window on a committed, feet-moving drive pose; a fully seated
            // drive commits no motion).
            self.drive_pose_moved = self.pose.position != previous_feet;
            let applied = std::array::from_fn::<_, 3, _>(|i| capsule_end[i] - start[i]);
            [x, y, z] = applied.map(|delta| f64::from(delta / dt));
            if grounded && self.drive_pose_moved && y > 0.0 && py > previous_feet[1] {
                // Check the committed feet without the standing step-down band
                // that can reseat the mover on the old floor.
                let support = self.probe.probe(
                    rays,
                    self.body.world(),
                    settings,
                    ProbePose {
                        feet: [px, py - SCRIPT_STEP, pz],
                        velocity: [x, y, z],
                        spring: self.posture.spring_offset(),
                        crouched: self.posture.crouched(),
                        airborne: true,
                    },
                    f64::from(dt),
                    self.category,
                )?;
                // Keep upstream crown support if it still reaches the feet.
                let crown_support = standing_on_actor
                    && blockers.iter().any(|blocker| {
                        let crown = f64::from(blocker.position[1] + blocker.top + blocker.radius);
                        let radius = f64::from(blocker.radius)
                            + if self.posture.crouched() {
                                settings.crouch_radius
                            } else {
                                settings.stand_radius
                            };
                        (py - crown).abs() <= SCRIPT_STEP
                            && (px - f64::from(blocker.position[0]))
                                .hypot(pz - f64::from(blocker.position[2]))
                                < radius
                    });
                if !crown_support && support.ground.is_none_or(|hit| hit.y < py - SCRIPT_STEP) {
                    self.posture.begin_velocity_launch();
                }
            }
            // RAW solver feet, exactly as the reference (whose position is
            // float, not the wire grid): the drive ends when the remaining
            // distance is within the quantisation (arrival) or this pose
            // closed less than half a quantisation of the line (geometric
            // block). Anything that keeps closing the line — a graze along
            // a face included — keeps the drive alive on the measured sweep
            // velocity. The wire-grid snap stays for pose/records; measuring
            // on it would let the half-up ratchet fake one grid tick of
            // progress per pose on a head-on press and tunnel the capsule.
            let delta = std::array::from_fn::<_, 3, _>(|i| destination[i] - previous_feet[i]);
            let whole = distance(delta);
            let remaining = distance(std::array::from_fn(|i| destination[i] - feet_raw[i]));
            let outcome = if remaining <= SCRIPT_STEP {
                Some(MoveOutcome::Arrived)
            } else if whole - remaining < SCRIPT_STEP / 2.0 {
                Some(MoveOutcome::Blocked)
            } else {
                None
            };
            self.owner_move_result = outcome.map(|outcome| (_frame, key, outcome));
            if outcome == Some(MoveOutcome::Blocked) {
                [x, y, z] = [0.0; 3];
            } else if outcome == Some(MoveOutcome::Arrived)
                && allow_arrival_settle
                && whole > 0.0
                && [destination, self.pose.position]
                    .into_iter()
                    .all(|[px, py, pz]| {
                        rays.ground(px, pz, py + SCRIPT_STEP, py - SCRIPT_STEP, self.category)
                            .is_some_and(|hit| {
                                hit.surface & NOT_GROUND == 0
                                    && hit.normal[1]
                                        > self
                                            .base
                                            .max_slope
                                            .to_radians()
                                            .clamp(0.0, 1.5707845)
                                            .cos()
                            })
                    })
            {
                let axis = delta.map(|v| v / whole);
                let forward = (x * axis[0] + y * axis[1] + z * axis[2]).max(0.0);
                [x, y, z] = std::array::from_fn(|i| [x, y, z][i] - axis[i] * forward);
            }
        }
        self.pose.velocity = [x, y, z].map(|v| {
            if v.is_finite() {
                snap(v.clamp(-500.0, 500.0))
            } else {
                0.0
            }
        });
        self.owner_drive_velocity = drive.map_or([0.0; 3], |(_, destination, _)| {
            let delta =
                std::array::from_fn::<_, 3, _>(|axis| destination[axis] - previous_feet[axis]);
            let length = distance(delta);
            if length <= 0.0 {
                return [0.0; 3];
            }
            let axis = delta.map(|value| value / length);
            let forward = self
                .pose
                .velocity
                .iter()
                .zip(axis)
                .map(|(value, axis)| value * axis)
                .sum::<f64>()
                .max(0.0);
            axis.map(|value| value * forward)
        });
        Ok((y, actor_contact, limited.is_some()))
    }
}

/// Position quantisation, the reference mover's `STEP`
/// (mover.py:215; engine constant 0x7FF789B77730). Scripted drives
/// compare progress against it, not against an invented epsilon.
const SCRIPT_STEP: f64 = 1.0 / 1024.0;

fn distance(delta: [f64; 3]) -> f64 {
    delta.into_iter().fold(0.0, f64::hypot)
}

fn along_ground([x, z]: [f64; 2], [nx, ny, nz]: [f64; 3]) -> [f64; 3] {
    let speed = (x * x + z * z).sqrt();
    let along = x * nx + z * nz;
    let projected = [x - nx * along, -ny * along, z - nz * along];
    let (px, pz) = (-z, x);
    let length = (px * px + pz * pz).sqrt();
    if length * length < EPSILON || speed <= 0.0 {
        return projected;
    }
    let (px, pz) = (px / length, pz / length);
    let direction = [-pz * ny, pz * nx - px * nz, px * ny];
    let [dx, dy, dz] = direction;
    let norm = (dx * dx + dy * dy + dz * dz).sqrt();
    if norm <= 0.0 {
        return projected;
    }
    let sign = if (dx * projected[0] + dy * projected[1]) + dz * projected[2] < 0.0 {
        -norm
    } else {
        norm
    };
    direction.map(|axis| axis / sign * speed)
}

#[cfg(test)]
mod tests;
