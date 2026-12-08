//! Data-driven PvP objective, custom mode rule, placeable filtering, and match audio engine
//! composed from the five generic `room_primitives`.

use std::collections::BTreeMap;

use crate::room_primitives::{
    ActorSample, BarrierKind, DoorState, DynamicBarrierRegistry, MAP_ENTITY_BIT, ObbZone,
    SPECTATOR_TEAM, SplineMover, SplineSpeedCurve, SplineTrack, TeamOccupancy, VoiceCue,
    rotate_vec,
};

pub(crate) mod collision;
pub(crate) mod presentation;

pub(crate) mod runtime;

pub use crate::pvp_rules::{
    ASSEMBLY_TIME, CAPTURE_DECAY_DELAY, CAPTURE_RATES, CONTROL_INTERMISSION_SECONDS,
    CONTROL_ROUND_END_MOVEMENT_SCALE, CONTROL_ROUND_SUMMARY_DELAY, CONTROL_SETUP_SECONDS,
    CONTROL_UNLOCK_SECONDS, ControlRuleSettings, CustomMatchStart, CustomModeRules,
    FINISH_WARNING_DISTANCE, FIRST_ATTACKING_TEAM, FIRST_DEFENDING_TEAM, MODE_ASSAULT,
    MODE_CONTROL, MODE_ESCORT, MODE_HYBRID, MatchPhase, ModePlaceablesCatalog, OVERTIME_SECONDS,
    OvertimeFuse, SETTING_CAPTURE_SPEED, SETTING_CONTROL_SCORE_SPEED, SETTING_CONTROL_SCORE_TO_WIN,
    SETTING_CONTROL_VALID_POINTS, SETTING_PAYLOAD_SPEED, SETTING_START_MODE, SETUP_SECONDS,
    START_IMMEDIATELY, START_MANUALLY, START_WHEN_FULL, SettingRow, hud_clock_seconds,
};
pub use presentation::spawn_room_visual;
pub use runtime::*;

pub fn active_spawn_candidates(spawns: &[(u8, Option<u32>)]) -> [Vec<u32>; 2] {
    let mut out: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
    for &(team, placeable) in spawns {
        if let (0 | 1, Some(p)) = (team, placeable) {
            out[team as usize].push(MAP_ENTITY_BIT | p);
        }
    }
    out
}

pub fn fit_control_room_panel(
    panel_pos: [f64; 3],
    panel_scale: [f64; 3],
    rim_pos: [f64; 3],
    rim_rot: [f64; 4],
    rim_scale: [f64; 3],
    rim_size: [f64; 2],
    panel_base_size: f64,
) -> ([f32; 3], [f32; 3]) {
    let normal = rotate_vec(rim_rot, [0.0, 0.0, 1.0]);
    let delta = [
        panel_pos[0] - rim_pos[0],
        panel_pos[1] - rim_pos[1],
        panel_pos[2] - rim_pos[2],
    ];
    let dot = normal[0] * delta[0] + normal[1] * delta[1] + normal[2] * delta[2];
    let depth = dot.min(-0.02);
    let pos = [
        (rim_pos[0] + normal[0] * depth) as f32,
        (rim_pos[1] + normal[1] * depth) as f32,
        (rim_pos[2] + normal[2] * depth) as f32,
    ];
    let scale = [
        (rim_size[0] * rim_scale[0] / panel_base_size) as f32,
        (rim_size[1] * rim_scale[1] / panel_base_size) as f32,
        panel_scale[2] as f32,
    ];
    (pos, scale)
}

// ---------------------------------------------------------------------------
// 4. Composable CapturePointStage (Assault + Hybrid Point A + Control)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct CapturePointSpec {
    pub placeable: u32,
    pub position: [f64; 3],
    pub zone: ObbZone,
    pub round_seconds: f64,
    pub capture_seconds: f64,
    pub segments: usize,
}

#[derive(Clone, Debug)]
pub struct CapturePointStage {
    pub spec: CapturePointSpec,
    pub progress: f64,
    pub peak: f64,
    pub contested: bool,
    pub capture_scale: f64,
}

impl CapturePointStage {
    pub fn new(spec: CapturePointSpec, capture_scale: f64) -> Self {
        Self {
            spec,
            progress: 0.0,
            peak: 0.0,
            contested: false,
            capture_scale,
        }
    }

    pub fn milestone_floor(&self) -> f64 {
        let seg = self.spec.segments.max(1) as f64;
        (self.peak * seg).floor() / seg
    }

    pub fn captured_segments(&self) -> usize {
        let seg = self.spec.segments.max(1);
        let p = (self.progress as f32) * (seg as f32);
        (p.floor() as usize).min(seg.saturating_sub(1))
    }

    fn gain_progress(&mut self, seconds: f64, multiplier: f64) {
        let gain = seconds * multiplier * self.capture_scale / self.spec.capture_seconds.max(0.01);
        self.progress = (self.progress + gain).min(1.0);
        self.peak = self.peak.max(self.progress);
    }

    fn decay_progress(&mut self, seconds: f64, duration: f64) {
        let floor = self.milestone_floor();
        if self.progress > floor {
            self.progress = (self.progress - seconds / duration).max(floor);
        }
    }
}

#[derive(Clone, Debug)]
pub struct AssaultRound {
    pub points: Vec<CapturePointStage>,
    pub phase: MatchPhase,
    pub stage: usize,
    pub captured: usize,
    pub deadline: f64,
    pub last_update: f64,
    pub last_attacker: f64,
    pub overtime: bool,
    fuse: OvertimeFuse,
    pub winner: Option<u8>,
    pub(crate) occupancy: TeamOccupancy,
    pub(crate) capturing_bodies: Vec<u32>,
    pub(crate) outlines: Vec<Option<u32>>,
    pub(crate) barriers: DynamicBarrierRegistry,
    decay_seconds: Vec<f64>,
}

impl AssaultRound {
    pub fn new(specs: Vec<CapturePointSpec>, capture_scale: f64) -> Self {
        let decay_seconds = specs.iter().map(|spec| spec.capture_seconds).collect();
        let outlines = vec![None; specs.len()];
        let points = specs
            .into_iter()
            .map(|s| CapturePointStage::new(s, capture_scale))
            .collect();
        Self {
            points,
            phase: MatchPhase::Assemble,
            stage: 0,
            captured: 0,
            deadline: 0.0,
            last_update: 0.0,
            last_attacker: 0.0,
            overtime: false,
            fuse: OvertimeFuse::default(),
            winner: None,
            occupancy: TeamOccupancy::default(),
            capturing_bodies: Vec::new(),
            outlines,
            barriers: DynamicBarrierRegistry::default(),
            decay_seconds,
        }
    }

    pub fn start_setup(&mut self, assembly_ends: f64) {
        let previous = self.phase;
        self.phase = MatchPhase::Setup;
        self.deadline = assembly_ends + SETUP_SECONDS;
        self.last_update = assembly_ends;
        transition_spawn_doors(
            &mut self.barriers,
            (previous, self.stage),
            (self.phase, self.stage),
            assembly_ends,
        );
    }

    pub fn current(&self) -> &CapturePointStage {
        &self.points[self.stage.min(self.points.len() - 1)]
    }

    pub fn advance(&mut self, now: f64, actors: &[ActorSample]) {
        let before = (self.phase, self.stage);
        if self.phase == MatchPhase::Setup && now >= self.deadline {
            self.phase = MatchPhase::Active;
            self.last_update = self.deadline;
            self.last_attacker = self.deadline;
            self.deadline += self.points[0].spec.round_seconds;
        }
        if self.phase != MatchPhase::Active {
            return;
        }
        self.occupancy = self.current().spec.zone.occupants(actors);
        let attackers = self.occupancy.team1.len();
        let window = (now >= self.deadline).then_some((self.deadline, self.deadline));
        self.fuse.advance(now, attackers != 0, window);
        self.overtime = self.fuse.started.is_some();
        let end = if self.overtime {
            self.fuse.end
        } else {
            self.deadline
        };
        let elapsed = (now.min(end) - self.last_update).max(0.0);
        self.last_update = now;
        let point = &mut self.points[self.stage];
        point.contested = attackers != 0 && !self.occupancy.team0.is_empty();
        let completed = if attackers != 0 && now < end {
            self.last_attacker = now;
            if !point.contested {
                let speed = CAPTURE_RATES[(attackers - 1).min(CAPTURE_RATES.len() - 1)];
                point.gain_progress(elapsed, speed);
            }
            point.progress >= 1.0 - 1e-7
        } else {
            if attackers == 0 {
                let decay = elapsed.min((now - self.last_attacker - CAPTURE_DECAY_DELAY).max(0.0));
                point.decay_progress(decay, self.decay_seconds[self.stage]);
            }
            false
        };
        if completed {
            point.progress = 1.0;
            point.peak = 1.0;
            point.contested = false;
            if self.stage == 0 {
                self.capturing_bodies.clone_from(&self.occupancy.team1);
            }
            self.occupancy = TeamOccupancy::default();
            self.captured += 1;
            self.overtime = false;
            self.fuse = OvertimeFuse::default();
            if self.stage + 1 >= self.points.len() {
                self.phase = MatchPhase::Complete;
                self.winner = Some(FIRST_ATTACKING_TEAM);
            } else {
                self.stage += 1;
                self.last_attacker = now;
                self.deadline = self.deadline.max(now) + self.points[self.stage].spec.round_seconds;
            }
        } else if now >= end {
            self.phase = MatchPhase::Complete;
            self.overtime = false;
            self.fuse = OvertimeFuse::default();
            self.winner = Some(FIRST_DEFENDING_TEAM);
            self.occupancy = TeamOccupancy::default();
            point.contested = false;
        }
        transition_spawn_doors(&mut self.barriers, before, (self.phase, self.stage), now);
    }

    pub(crate) fn waypoint(&self, index: usize, phase: MatchPhase) -> bool {
        index == self.stage
            && index >= self.captured
            && matches!(phase, MatchPhase::Setup | MatchPhase::Active)
    }
}

pub(crate) fn spawn_door_open(
    entry: &crate::room_primitives::BarrierEntry,
    phase: MatchPhase,
    stage: usize,
) -> bool {
    match phase {
        MatchPhase::Waiting => {
            !entry.payload_unlock && entry.rooms.contains(&(0, FIRST_ATTACKING_TEAM))
        }
        MatchPhase::Active | MatchPhase::Complete => {
            entry.rooms.iter().any(|&(index, _)| index <= stage)
        }
        _ => false,
    }
}

fn transition_spawn_doors(
    barriers: &mut DynamicBarrierRegistry,
    previous: (MatchPhase, usize),
    current: (MatchPhase, usize),
    now: f64,
) {
    if previous == current {
        return;
    }
    for entry in &barriers.entries {
        if entry.kind != BarrierKind::Door || entry.gate_tag.is_some() || entry.payload_unlock {
            continue;
        }
        let open = spawn_door_open(entry, current.0, current.1);
        if open != spawn_door_open(entry, previous.0, previous.1) {
            barriers
                .gate_commands
                .insert(entry.entity, entry.door_command(open, now, 0.0));
        }
    }
}

pub(crate) fn stage_room_visual(
    phase: MatchPhase,
    stage: usize,
    entry: &crate::room_primitives::BarrierEntry,
    team: u8,
) -> bool {
    if team > 1 || phase == MatchPhase::Complete {
        return false;
    }
    match entry.kind {
        BarrierKind::TeamBarrier => entry.rooms.contains(&(stage, 1 - team)),
        BarrierKind::Overlay | BarrierKind::RestrictedSign => {
            entry.viewers.contains(&team)
                && entry
                    .rooms
                    .iter()
                    .any(|&(room_stage, _)| room_stage == stage)
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// 5. EscortRound (SplineMover + DynamicBarrierRegistry)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct EscortRound {
    pub mover: SplineMover,
    pub barriers: DynamicBarrierRegistry,
    pub payload_placeable: Option<u32>,
    pub payload_origin: Option<[f64; 3]>,
    pub payload_rotation: Option<[f64; 4]>,
    pub checkpoints: Vec<(f64, u32)>,
    pub stage_seconds: Vec<f64>,
    pub debris_distances: BTreeMap<u32, f64>,
    pub phase: MatchPhase,
    pub stage: usize,
    pub stage_offset: usize,
    pub deadline: f64,
    pub overtime: bool,
    fuse: OvertimeFuse,
    pub winner: Option<u8>,
    pub gate_impact_started: Option<f64>,
    pub(crate) unlock: Option<PayloadUnlock>,
}

#[derive(Clone, Debug)]
pub(crate) struct PayloadUnlock {
    pub(crate) delay: f64,
    pub(crate) duration: f64,
    pub(crate) handoff_at: Option<f64>,
}

impl PayloadUnlock {
    pub(crate) fn starts_at(&self) -> Option<f64> {
        self.handoff_at.map(|handoff| handoff + self.delay)
    }
}

impl EscortRound {
    pub fn new(
        track: SplineTrack,
        curve: SplineSpeedCurve,
        barriers: DynamicBarrierRegistry,
        stage_seconds: Vec<f64>,
        auto_drive: bool,
    ) -> Self {
        let mut checkpoints = Vec::new();
        let mut debris_distances = BTreeMap::new();
        for (idx, node) in track.nodes.iter().enumerate() {
            if let Some(cp) = node.checkpoint {
                checkpoints.push((track.node_distances[idx], cp));
            }
        }
        for entry in &barriers.entries {
            if entry.kind == BarrierKind::GateDebris {
                if let Some(node_idx) = entry.debris_rail_node {
                    if let Some(&d) = track.node_distances.get(node_idx) {
                        debris_distances.insert(entry.entity, d);
                    }
                }
            }
        }
        let mover = SplineMover::new(track, curve, auto_drive);
        Self {
            mover,
            barriers,
            payload_placeable: None,
            payload_origin: None,
            payload_rotation: None,
            checkpoints,
            stage_seconds,
            debris_distances,
            phase: MatchPhase::Assemble,
            stage: 0,
            stage_offset: 0,
            deadline: 0.0,
            overtime: false,
            fuse: OvertimeFuse::default(),
            winner: None,
            gate_impact_started: None,
            unlock: None,
        }
    }

    pub fn start_setup(&mut self, assembly_ends: f64) {
        let before = self.phase;
        self.phase = MatchPhase::Setup;
        self.deadline = assembly_ends + SETUP_SECONDS;
        self.mover.last_update = assembly_ends;
        self.transition_spawn_doors(before, self.stage, assembly_ends);
    }

    pub(crate) fn start_assembly(&mut self, now: f64) {
        if self.phase == MatchPhase::Waiting {
            self.phase = MatchPhase::Assemble;
            self.transition_spawn_doors(MatchPhase::Waiting, self.stage, now);
        }
    }

    pub fn checkpoint_fractions(&self) -> Vec<f64> {
        let len = self.mover.track.total_length.max(1e-9);
        self.checkpoints.iter().map(|(d, _)| d / len).collect()
    }

    pub(crate) fn stage_progress(&self) -> (usize, f64) {
        let index = self.stage.min(self.checkpoints.len() - 1);
        let start = index
            .checked_sub(1)
            .map_or(0.0, |previous| self.checkpoints[previous].0);
        let end = self.checkpoints[index].0;
        (
            index + self.stage_offset,
            ((self.mover.distance - start) / (end - start)).clamp(0.0, 1.0),
        )
    }

    pub(crate) fn pose(&self) -> crate::room_primitives::SplinePose {
        let mut pose = self.mover.pose();
        let blend = (1.0 - self.mover.distance / crate::room_primitives::RAIL_LOOKAHEAD).max(0.0);
        if let Some(origin) = self.payload_origin.filter(|_| blend > 0.0) {
            for (axis, position) in pose.position.iter_mut().enumerate() {
                *position += (origin[axis] - self.mover.track.nodes[0].position[axis]) * blend;
            }
        }
        if let Some(rotation) = self.payload_rotation.filter(|_| blend > 0.0) {
            let [x, y, z] = rotate_vec(rotation, [0.0, 0.0, 1.0]);
            let units = 65536.0 / std::f64::consts::TAU;
            let yaw = (x.atan2(z) * units).round_ties_even() as i32 as i16;
            let pitch = ((-y).atan2(x.hypot(z)) * units).round_ties_even() as i16;
            pose.yaw = pose.yaw.wrapping_add(
                (f64::from(yaw.wrapping_sub(pose.yaw)) * blend).round_ties_even() as i16,
            );
            pose.pitch = (f64::from(pose.pitch)
                + (f64::from(pitch) - f64::from(pose.pitch)) * blend)
                .round_ties_even() as i16;
            let (sy, cy) = (f64::from(pose.yaw) * std::f64::consts::TAU / 131072.0).sin_cos();
            let (sp, cp) = (f64::from(pose.pitch) * std::f64::consts::TAU / 131072.0).sin_cos();
            pose.rotation =
                crate::room_primitives::quat_mul([0.0, sy, 0.0, cy], [sp, 0.0, 0.0, cp]);
        }
        pose
    }

    pub fn near_finish(&self) -> bool {
        let rem = self.mover.track.total_length - self.mover.distance;
        self.phase == MatchPhase::Active
            && self.mover.distance > 0.0
            && rem > 0.0
            && rem < FINISH_WARNING_DISTANCE
    }

    pub(crate) fn room_stage(&self) -> usize {
        if self.unlocked_objective() {
            self.stage + self.stage_offset
        } else {
            0
        }
    }

    pub(crate) fn unlocked_objective(&self) -> bool {
        self.unlock
            .as_ref()
            .is_none_or(|unlock| unlock.handoff_at.is_some())
    }

    pub fn advance(&mut self, now: f64, actors: &[ActorSample]) {
        let (before_phase, before_stage) = (self.phase, self.stage);
        if self.phase == MatchPhase::Setup && now >= self.deadline {
            self.phase = MatchPhase::Active;
            self.mover.last_attacker = self.deadline;
            self.mover.last_update = self.deadline;
            self.deadline += self.stage_seconds[0];
        }
        if self.phase != MatchPhase::Active {
            return;
        }
        let prev_dist = self.mover.distance;
        self.mover.sample_occupants(
            self.pose().position,
            actors,
            FIRST_ATTACKING_TEAM,
            FIRST_DEFENDING_TEAM,
        );
        let window = (now >= self.deadline).then_some((self.deadline, self.deadline));
        self.fuse
            .advance(now, !self.mover.pushers.is_empty(), window);
        self.overtime = self.fuse.started.is_some();
        let end = if self.overtime {
            self.fuse.end
        } else {
            self.deadline
        };
        let events = self.mover.step_sampled(now, end);
        for (tag, wait) in events.open_gates {
            self.barriers.request_route_gate(tag, true, now, wait);
        }
        for tag in events.close_gates {
            self.barriers.request_route_gate(tag, false, now, 0.0);
        }
        if let Some(t) = events.gate_impact_at {
            self.gate_impact_started = Some(t);
        }
        for (&ent, &trigger_d) in &self.debris_distances {
            if prev_dist < trigger_d && self.mover.distance + 1e-9 >= trigger_d {
                self.barriers.debris_started.entry(ent).or_insert(now);
            }
        }
        for _cp in events.reached_checkpoints {
            self.stage += 1;
            self.overtime = false;
            self.fuse = OvertimeFuse::default();
            if self.stage >= self.checkpoints.len() {
                self.phase = MatchPhase::Complete;
                self.winner = Some(FIRST_ATTACKING_TEAM);
                self.mover.pushers.clear();
                self.mover.blockers.clear();
                self.transition_spawn_doors(before_phase, before_stage, now);
                return;
            }
            let extra = self.stage_seconds.get(self.stage).copied().unwrap_or(0.0);
            self.deadline = self.deadline.max(now) + extra;
        }

        if now >= end && self.deadline <= end {
            self.phase = MatchPhase::Complete;
            self.winner = Some(FIRST_DEFENDING_TEAM);
            self.overtime = false;
            self.fuse = OvertimeFuse::default();
            self.mover.pushers.clear();
            self.mover.blockers.clear();
        }
        self.transition_spawn_doors(before_phase, before_stage, now);
    }

    pub fn door_state(&self, entity: u32, now: f64, previous: Option<&DoorState>) -> DoorState {
        self.barriers.door_state(
            entity,
            now,
            self.room_stage(),
            self.phase == MatchPhase::Active
                || self.phase == MatchPhase::Complete
                || self.waiting_door_open(entity),
            previous,
        )
    }

    fn waiting_door_open(&self, entity: u32) -> bool {
        self.phase == MatchPhase::Waiting
            && self.barriers.entries.iter().any(|entry| {
                entry.entity == entity
                    && entry.kind == BarrierKind::Door
                    && !entry.payload_unlock
                    && entry.rooms.contains(&(0, FIRST_ATTACKING_TEAM))
            })
    }

    fn transition_spawn_doors(&mut self, before_phase: MatchPhase, before_stage: usize, now: f64) {
        if (before_phase, before_stage) == (self.phase, self.stage) {
            return;
        }
        let offset = if self.unlocked_objective() {
            self.stage_offset
        } else {
            0
        };
        let stage = self.room_stage();
        transition_spawn_doors(
            &mut self.barriers,
            (before_phase, before_stage + offset),
            (self.phase, stage),
            now,
        );
    }

    pub(crate) fn door_passable(
        &self,
        entry: &crate::room_primitives::BarrierEntry,
        now: f64,
        active: bool,
    ) -> bool {
        self.barriers.door_passable(
            entry.entity,
            now,
            self.room_stage(),
            active || self.waiting_door_open(entry.entity),
        )
    }

    pub(crate) fn room_visual_visible(
        &self,
        entry: &crate::room_primitives::BarrierEntry,
        team: u8,
    ) -> bool {
        stage_room_visual(self.phase, self.room_stage(), entry, team)
    }
}

// ---------------------------------------------------------------------------
// 6. HybridRound (CapturePointStage -> EscortRound)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct HybridRound {
    pub capture: AssaultRound,
    pub escort: EscortRound,
}

impl HybridRound {
    pub fn new(
        capture: CapturePointStage,
        mut escort: EscortRound,
        unlock_delay: f64,
        unlock_seconds: f64,
    ) -> Self {
        escort.stage_offset = 1;
        escort.unlock = Some(PayloadUnlock {
            delay: unlock_delay,
            duration: unlock_seconds,
            handoff_at: None,
        });
        let mut point = AssaultRound::new(vec![capture.spec.clone()], capture.capture_scale);
        point.points[0] = capture;
        Self {
            capture: point,
            escort,
        }
    }

    pub fn start_setup(&mut self, assembly_ends: f64) {
        self.capture.start_setup(assembly_ends);
        self.escort.start_setup(assembly_ends);
    }

    pub fn room_stage(&self) -> usize {
        self.escort.room_stage()
    }

    pub fn payload_active(&self) -> bool {
        self.escort.phase == MatchPhase::Active && self.escort.unlocked_objective()
    }

    pub fn advance(&mut self, now: f64, actors: &[ActorSample]) {
        let round = &mut self.escort;
        let unlock = round
            .unlock
            .as_mut()
            .expect("capture-to-payload transition");
        if unlock.handoff_at.is_none() {
            let previous = round.phase;
            self.capture.advance(now, actors);
            round.phase = self.capture.phase;
            round.deadline = self.capture.deadline;
            round.overtime = self.capture.overtime;
            round.winner = self.capture.winner;
            if self.capture.captured > 0 {
                unlock.handoff_at = Some(now);
                round.phase = MatchPhase::Active;
                round.winner = None;
                round.deadline = round.deadline.max(now) + round.stage_seconds[0];
                round.mover.last_update = now;
                round.mover.last_attacker = now;
            }
            let stage = round.room_stage();
            transition_spawn_doors(
                &mut round.barriers,
                (previous, 0),
                (round.phase, stage),
                now,
            );
            return;
        }
        if round.phase != MatchPhase::Active {
            return;
        }
        let start = unlock.starts_at().expect("completed capture");
        let end = start + unlock.duration;
        if now >= start && round.mover.last_update <= start {
            for entry in round
                .barriers
                .entries
                .iter()
                .filter(|entry| entry.payload_unlock)
            {
                round
                    .barriers
                    .gate_commands
                    .entry(entry.entity)
                    .or_insert_with(|| entry.door_command(true, start, 0.0));
            }
        }
        round.mover.last_update = round.mover.last_update.max(now.min(end));
        if now >= end {
            round.advance(now, actors);
        } else if now >= round.deadline {
            round.phase = MatchPhase::Complete;
            round.winner = Some(FIRST_DEFENDING_TEAM);
        }
    }
}

// ---------------------------------------------------------------------------
// 7. ControlRound (Multi-Round Capture + 0..100 Scoring + Healing Rooms)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ControlStageSpec {
    pub point: CapturePointSpec,
    pub healing_rooms: [Option<ObbZone>; 2],
}

#[derive(Clone, Debug)]
pub struct ControlRound {
    pub stages: Vec<ControlStageSpec>,
    pub stage_order: Vec<usize>,
    pub round_index: usize,
    pub points_to_win: u32,
    pub capture_scale: f64,
    pub score_scale: f64,
    pub fixed_stage: Option<usize>,
    pub phase: MatchPhase,
    pub owner: i8, // -1 neutral, 0 team0, 1 team1
    pub progress: f64,
    pub scores: [f64; 2],
    pub round_wins: [u32; 2],
    pub contested: bool,
    pub overtime: bool,
    pub round_winner: Option<u8>,
    pub winner: Option<u8>,
    pub deadline: f64,
    pub last_update: f64,
    pub last_capture: f64,
    fuse: OvertimeFuse,
    pub(crate) occupancy: TeamOccupancy,
    pub(crate) capturer: i8,
    pub(crate) capturing: bool,
    pub barriers: DynamicBarrierRegistry,
}

fn random_index(choices: usize) -> usize {
    let mut bytes = [0; 8];
    let _ = getrandom::fill(&mut bytes);
    (u64::from_le_bytes(bytes) % choices as u64) as usize
}

fn control_stage_order(stages: usize, wins: u32) -> Vec<usize> {
    let mut order: Vec<_> = (0..stages).collect();
    for index in (1..stages).rev() {
        order.swap(index, random_index(index + 1));
    }
    if stages > 1 {
        // Once all points have been used, the graph selects from the points
        // other than the one just played.
        while order.len() < (2 * wins - 1) as usize {
            let previous = order[order.len() - 1];
            let next = random_index(stages - 1);
            order.push(next + usize::from(next >= previous));
        }
    }
    order
}

impl ControlRound {
    pub fn new(
        stages: Vec<ControlStageSpec>,
        stage_order: Vec<usize>,
        points_to_win: u32,
        capture_scale: f64,
        score_scale: f64,
        fixed_stage: Option<usize>,
        barriers: DynamicBarrierRegistry,
    ) -> Self {
        Self {
            stages,
            stage_order,
            round_index: 0,
            points_to_win,
            capture_scale,
            score_scale,
            fixed_stage,
            phase: MatchPhase::Assemble,
            owner: -1,
            progress: 0.0,
            scores: [0.0, 0.0],
            round_wins: [0, 0],
            contested: false,
            overtime: false,
            round_winner: None,
            winner: None,
            deadline: 0.0,
            last_update: 0.0,
            last_capture: 0.0,
            fuse: OvertimeFuse::default(),
            occupancy: TeamOccupancy::default(),
            capturer: -1,
            capturing: false,
            barriers,
        }
    }

    pub fn stage(&self) -> usize {
        if let Some(fixed) = self.fixed_stage {
            return fixed;
        }
        self.stage_order[self.round_index % self.stage_order.len()]
    }

    pub fn movement_scale(&self) -> f64 {
        if self.phase == MatchPhase::RoundEnd {
            CONTROL_ROUND_END_MOVEMENT_SCALE
        } else {
            1.0
        }
    }

    pub fn start_setup(&mut self, now: f64) {
        let previous = (self.phase, self.stage());
        self.phase = MatchPhase::Setup;
        self.deadline = now + CONTROL_SETUP_SECONDS;
        self.last_update = now;
        self.transition_doors(previous, now);
    }

    pub(crate) fn door_open(
        entry: &crate::room_primitives::BarrierEntry,
        phase: MatchPhase,
        stage: usize,
    ) -> bool {
        matches!(phase, MatchPhase::Unlock | MatchPhase::Active)
            && entry.rooms.iter().any(|&(room, _)| room == stage)
    }

    fn transition_doors(&mut self, before: (MatchPhase, usize), now: f64) {
        let after = (self.phase, self.stage());
        for entry in self
            .barriers
            .entries
            .iter()
            .filter(|entry| entry.kind == BarrierKind::Door)
        {
            let open = Self::door_open(entry, after.0, after.1);
            if open != Self::door_open(entry, before.0, before.1) {
                self.barriers
                    .gate_commands
                    .insert(entry.entity, entry.door_command(open, now, 0.0));
            }
        }
    }

    pub fn in_healing_room(&self, team: u8, pos: [f64; 3]) -> bool {
        team < 2
            && matches!(
                self.phase,
                MatchPhase::Setup | MatchPhase::Unlock | MatchPhase::Active
            )
            && self.stages[self.stage()].healing_rooms[team as usize]
                .as_ref()
                .is_some_and(|zone| zone.contains(pos))
    }

    fn clear_overtime(&mut self) {
        self.overtime = false;
        self.fuse = OvertimeFuse::default();
    }

    pub fn next_round(&mut self, now: f64) {
        let previous = (self.phase, self.stage());
        self.round_index += 1;
        self.owner = -1;
        self.scores = [0.0, 0.0];
        self.progress = 0.0;
        self.last_capture = now;
        self.contested = false;
        self.occupancy = TeamOccupancy::default();
        self.capturer = -1;
        self.capturing = false;
        self.clear_overtime();
        self.round_winner = None;
        self.start_setup(now);
        self.transition_doors(previous, now);
    }

    pub fn finish_round(&mut self, winner: u8, now: f64) {
        let previous = (self.phase, self.stage());
        self.round_winner = Some(winner);
        self.round_wins[winner as usize] += 1;
        self.scores[winner as usize] = 100.0;
        self.clear_overtime();
        self.occupancy = TeamOccupancy::default();
        self.contested = false;
        self.capturer = -1;
        self.capturing = false;
        self.progress = 0.0;
        if self.round_wins[winner as usize] >= self.points_to_win {
            self.winner = Some(winner);
            self.phase = MatchPhase::Complete;
            self.deadline = now;
        } else {
            self.phase = MatchPhase::RoundEnd;
            self.deadline = now + CONTROL_ROUND_SUMMARY_DELAY;
        }
        self.transition_doors(previous, now);
    }

    pub fn advance(&mut self, now: f64, actors: &[ActorSample]) {
        let before = (self.phase, self.stage());
        if self.phase == MatchPhase::RoundEnd && now >= self.deadline {
            self.phase = MatchPhase::Complete;
            self.deadline += CONTROL_INTERMISSION_SECONDS;
        }
        if self.phase == MatchPhase::Complete && self.winner.is_none() && now >= self.deadline {
            self.next_round(self.deadline);
        }
        if self.phase == MatchPhase::Setup && now >= self.deadline {
            self.phase = MatchPhase::Unlock;
            self.last_update = self.deadline;
            self.deadline += CONTROL_UNLOCK_SECONDS;
        }
        if self.phase == MatchPhase::Unlock && now >= self.deadline {
            self.phase = MatchPhase::Active;
            self.last_update = self.deadline;
        }
        self.transition_doors(before, now);
        if self.phase != MatchPhase::Active || now < self.last_update {
            return;
        }

        let previous = self.last_update;
        let elapsed = now - previous;
        self.last_update = now;
        self.occupancy = self.stages[self.stage()].point.zone.occupants(actors);
        self.occupancy.team0.sort_unstable();
        self.occupancy.team1.sort_unstable();
        let counts = [self.occupancy.team0.len(), self.occupancy.team1.len()];
        self.contested = counts[0] > 0 && counts[1] > 0;
        if let Ok(owner) = usize::try_from(self.owner) {
            self.score(owner, counts[1 - owner] > 0, previous, now);
        }
        if self.phase == MatchPhase::Active {
            self.capture(counts, elapsed, now);
        }
    }

    fn score(&mut self, owner: usize, challenged: bool, previous: f64, now: f64) {
        let rate = (100.0 / 120.0) * self.score_scale;
        let score = self.scores[owner] + (now - previous) * rate;
        let window = (rate > 0.0 && score >= 99.0).then(|| {
            let threshold = previous + (99.0 - self.scores[owner]) / rate;
            (threshold, threshold + 1.0 / rate)
        });
        self.fuse.advance(now, challenged, window);
        self.overtime = self.fuse.started.is_some();
        if self.overtime {
            self.scores[owner] = 99.99;
            if now >= self.fuse.end {
                self.finish_round(owner as u8, now);
            }
        } else if score >= 100.0 - 1e-7 {
            self.finish_round(owner as u8, now);
        } else {
            self.scores[owner] = score;
        }
    }

    fn capture(&mut self, counts: [usize; 2], elapsed: f64, now: f64) {
        self.capturing = false;
        let team = match (self.capturer, self.owner) {
            (team @ 0..=1, _) if self.progress > 0.0 || counts[team as usize] > 0 => team as usize,
            (_, team @ 0..=1) => 1 - team as usize,
            _ => match counts[0].cmp(&counts[1]) {
                std::cmp::Ordering::Greater => 0,
                std::cmp::Ordering::Less => 1,
                std::cmp::Ordering::Equal if self.contested => random_index(2),
                _ => {
                    self.capturer = -1;
                    return;
                }
            },
        };
        let attackers = counts[team];
        let defenders = counts[1 - team];
        let seconds = self.stages[self.stage()].point.capture_seconds;
        self.capturing = attackers > 0 && defenders == 0;
        if attackers > 0 {
            self.capturer = team as i8;
            self.last_capture = now;
            if self.capturing {
                let multiplier = CAPTURE_RATES[attackers.min(CAPTURE_RATES.len()) - 1];
                self.progress =
                    (self.progress + elapsed * multiplier * self.capture_scale / seconds).min(1.0);
                if self.progress >= 1.0 - 1e-7 {
                    self.owner = self.capturer;
                    self.capturer = -1;
                    self.progress = 0.0;
                    self.capturing = false;
                    self.clear_overtime();
                }
            }
        } else {
            // With a neutral point, the other team first clears the previous claim.
            // Its presence satisfies the authored early exit from the decay wait.
            let decay = if self.owner == -1 && defenders > 0 {
                elapsed
            } else {
                elapsed.min((now - self.last_capture - CAPTURE_DECAY_DELAY).max(0.0))
            };
            let multiplier =
                CAPTURE_RATES[defenders.saturating_sub(1).min(CAPTURE_RATES.len() - 1)];
            self.progress =
                (self.progress - decay * multiplier * self.capture_scale / seconds).max(0.0);
            if self.progress == 0.0 {
                self.capturer = -1;
            }
        }
    }
}

#[cfg(test)]
mod tests;
