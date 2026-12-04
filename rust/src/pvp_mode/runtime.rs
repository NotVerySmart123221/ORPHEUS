use super::*;

/// Unified data-driven PvP objective runtime selectable purely by mode GUID
/// (`MODE_ASSAULT`, `MODE_ESCORT`, `MODE_HYBRID`, `MODE_CONTROL`).
#[derive(Clone, Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "Each room stores one runtime and callers can construct the public variants directly"
)]
pub enum PvpObjectiveRuntime {
    Assault(AssaultRound),
    Escort(EscortRound),
    Hybrid(HybridRound),
    Control(ControlRound),
}

impl PvpObjectiveRuntime {
    pub(crate) fn escort_round(&self) -> Option<&EscortRound> {
        match self {
            Self::Escort(round) => Some(round),
            Self::Hybrid(round) => Some(&round.escort),
            _ => None,
        }
    }

    pub(crate) fn wait_for_assembly(&mut self) {
        match self {
            Self::Assault(round) => round.phase = MatchPhase::Waiting,
            Self::Escort(round) => round.phase = MatchPhase::Waiting,
            Self::Hybrid(round) => {
                round.capture.phase = MatchPhase::Waiting;
                round.escort.phase = MatchPhase::Waiting;
            }
            Self::Control(round) => {
                round.phase = MatchPhase::Waiting;
                round.barriers.gate_commands.clear();
            }
        }
    }

    pub(crate) fn start_custom_setup(&mut self, assembly_ends: f64) {
        if !matches!(self.phase(), MatchPhase::Waiting | MatchPhase::Assemble) {
            return;
        }
        match self {
            Self::Assault(round) => round.start_setup(assembly_ends),
            Self::Escort(round) => round.start_setup(assembly_ends),
            Self::Hybrid(round) => round.start_setup(assembly_ends),
            Self::Control(round) => round.start_setup(assembly_ends),
        }
    }

    pub(crate) fn start_custom_assembly(&mut self, now: f64) {
        match self {
            Self::Assault(round) if round.phase == MatchPhase::Waiting => {
                round.phase = MatchPhase::Assemble;
                transition_spawn_doors(
                    &mut round.barriers,
                    (MatchPhase::Waiting, 0),
                    (MatchPhase::Assemble, 0),
                    now,
                );
            }
            Self::Escort(round) if round.payload_origin.is_some() => round.start_assembly(now),
            Self::Control(round) if round.phase == MatchPhase::Waiting => {
                round.phase = MatchPhase::Assemble
            }
            Self::Hybrid(round) => {
                if round.capture.phase == MatchPhase::Waiting {
                    round.capture.phase = MatchPhase::Assemble;
                }
                round.escort.start_assembly(now);
            }
            _ => {}
        }
    }

    pub(crate) fn phase_seconds(&self, now: f64) -> u32 {
        let deadline = match self {
            Self::Assault(round) => round.deadline,
            Self::Escort(round) => round.deadline,
            Self::Hybrid(round) => round.escort.deadline,
            Self::Control(round) => round.deadline,
        };
        (deadline - now).ceil().max(0.0) as u32
    }

    /// Automatically construct a data-driven PvP objective runtime from a retail
    /// `GameMap`'s authored `objectives` list (`game_maps_174.json`).
    pub fn from_game_map(map: &crate::game_content::GameMap) -> Option<Self> {
        if map.objectives.is_empty() || map.free_for_all || map.is_junkenstein() {
            return None;
        }
        let make_zone = |pos: [f64; 3], half: [f64; 3]| {
            ObbZone::new(vec![crate::room_primitives::ObbTrigger {
                rotation: [0.0, 0.0, 0.0, 1.0],
                center: [pos[0], pos[1] + half[1] * 0.5, pos[2]],
                half_extents: half,
            }])
        };
        let capture_spec =
            |goal: &crate::game_content::MapObjective, time, duration| CapturePointSpec {
                placeable: goal.placeable.unwrap_or(0),
                position: goal.position,
                zone: if goal.capture_boxes.is_empty() {
                    make_zone(goal.position, [8.0, 4.0, 8.0])
                } else {
                    ObbZone::new(
                        goal.capture_boxes
                            .iter()
                            .copied()
                            .map(crate::room_primitives::ObbTrigger::from_raw)
                            .collect(),
                    )
                },
                round_seconds: time,
                capture_seconds: positive_seconds(goal.capture_seconds, duration),
                segments: 3,
            };
        if let Some(route) = &map.payload_route {
            let payload = map.objectives.iter().find(|goal| goal.kind == "payload")?;
            let track = SplineTrack::from_nodes(route.nodes.clone());
            let curve = SplineSpeedCurve {
                speed_scale: route.speed_scale * positive_seconds(payload.speed_multiplier, 1.0),
                ..SplineSpeedCurve::default()
            };
            let mut escort = EscortRound::new(
                track,
                curve,
                DynamicBarrierRegistry::new(route.barriers.clone()),
                route.stage_seconds.clone(),
                payload.auto_drive,
            );
            escort.payload_placeable = payload.placeable;
            escort.payload_origin = Some(payload.position);
            escort.payload_rotation = payload.rotation;
            if let Some(course) = &map.capture_course {
                let point = map.objectives.iter().find(|goal| goal.kind == "point")?;
                let time = positive_seconds(point.casual_seconds.or(point.round_seconds), 300.0);
                let capture =
                    CapturePointStage::new(capture_spec(point, time, 30.0), course.speed_scale);
                let mut round = HybridRound::new(
                    capture,
                    escort,
                    payload.unlock_delay,
                    payload.unlock_seconds,
                );
                round.capture.outlines[0] = point.outline;
                round.capture.decay_seconds[0] = positive_seconds(
                    point.decay_seconds,
                    round.capture.current().spec.capture_seconds,
                );
                round.start_setup(0.0);
                return Some(Self::Hybrid(round));
            }
            escort.start_setup(0.0);
            return Some(Self::Escort(escort));
        }
        if map.mode_guid == MODE_CONTROL {
            let course = map.capture_course.as_ref();
            let control = course.and_then(|course| course.control.as_ref());
            let rules = control
                .map(|course| course.rules.clone())
                .unwrap_or_default();
            let mut goals: Vec<_> = map
                .objectives
                .iter()
                .filter(|goal| goal.kind == "control point" && goal.placeable.is_some())
                .collect();
            goals.sort_by_key(|goal| goal.stage);
            let stages: Vec<_> = goals
                .into_iter()
                .enumerate()
                .map(|(stage, goal)| {
                    let zone = |boxes: &[[f64; 10]]| {
                        ObbZone::new(
                            boxes
                                .iter()
                                .copied()
                                .map(crate::room_primitives::ObbTrigger::from_raw)
                                .collect(),
                        )
                    };
                    ControlStageSpec {
                        point: CapturePointSpec {
                            zone: if goal.capture_boxes.is_empty() {
                                make_zone(goal.position, [7.5, 4.0, 7.5])
                            } else {
                                zone(&goal.capture_boxes)
                            },
                            segments: 1,
                            ..capture_spec(goal, 120.0, 8.0)
                        },
                        healing_rooms: std::array::from_fn(|team| {
                            let rooms: Vec<_> = control
                                .into_iter()
                                .flat_map(|course| &course.healing_rooms)
                                .filter(|room| {
                                    room.stage == goal.stage.unwrap_or(stage)
                                        && usize::from(room.team) == team
                                })
                                .flat_map(|room| room.boxes.iter().copied())
                                .collect();
                            (!rooms.is_empty()).then(|| zone(&rooms))
                        }),
                    }
                })
                .collect();
            if stages.is_empty() {
                return None;
            }
            let points_to_win = rules.points_to_win.unwrap_or(2);
            let order = control_stage_order(stages.len(), points_to_win);
            let fixed_stage = rules.fixed_stage.filter(|&stage| stage < stages.len());
            let barriers = DynamicBarrierRegistry::new(
                course
                    .map(|course| course.barriers.clone())
                    .unwrap_or_default(),
            );
            let mut round = ControlRound::new(
                stages,
                order,
                points_to_win,
                rules.capture_scale(),
                rules.score_scale(),
                fixed_stage,
                barriers,
            );
            round.start_setup(0.0);
            return Some(Self::Control(round));
        }

        let mut points: Vec<_> = map
            .objectives
            .iter()
            .filter(|o| o.kind.eq_ignore_ascii_case("point"))
            .collect();
        points.sort_by_key(|goal| goal.objective);
        let checkpoints: Vec<_> = map
            .objectives
            .iter()
            .filter(|o| o.kind.eq_ignore_ascii_case("checkpoint"))
            .collect();
        let payload = map
            .objectives
            .iter()
            .find(|o| o.kind.eq_ignore_ascii_case("payload"));

        let build_escort = |start_pos: [f64; 3]| -> Option<EscortRound> {
            if checkpoints.is_empty() {
                return None;
            }
            let mut nodes = Vec::with_capacity(checkpoints.len() + 1);
            nodes.push(crate::room_primitives::SplineNode::simple(start_pos));
            for (idx, cp) in checkpoints.iter().enumerate() {
                let mut node = crate::room_primitives::SplineNode::simple(cp.position);
                node.checkpoint = Some((idx + 1) as u32);
                nodes.push(node);
            }
            let track = SplineTrack::from_nodes(nodes);
            let stage_seconds = vec![240.0; checkpoints.len().max(1)];
            Some(EscortRound::new(
                track,
                SplineSpeedCurve::default(),
                DynamicBarrierRegistry::default(),
                stage_seconds,
                false,
            ))
        };

        // Hybrid: initial capture point A + payload escort checkpoints
        if let (Some(point_a), Some(pl)) = (points.first(), payload) {
            if let Some(mut escort) = build_escort(pl.position) {
                escort.payload_placeable = pl.placeable;
                let capture = CapturePointStage::new(
                    CapturePointSpec {
                        placeable: point_a.placeable.unwrap_or(0),
                        position: point_a.position,
                        zone: make_zone(point_a.position, [8.0, 4.0, 8.0]),
                        round_seconds: 240.0,
                        capture_seconds: 20.0,
                        segments: 3,
                    },
                    1.0,
                );
                let mut round = HybridRound::new(capture, escort, 2.0, 4.0);
                round.start_setup(0.0);
                return Some(Self::Hybrid(round));
            }
        }

        // Escort: payload + checkpoints
        if let Some(pl) = payload {
            if let Some(mut round) = build_escort(pl.position) {
                round.payload_placeable = pl.placeable;
                round.start_setup(0.0);
                return Some(Self::Escort(round));
            }
        }

        // Assault: 1..N capture points (Point A, Point B)
        if !points.is_empty() {
            let specs: Vec<CapturePointSpec> = points
                .iter()
                .enumerate()
                .map(|(index, o)| {
                    capture_spec(
                        o,
                        positive_seconds(o.round_seconds, if index == 0 { 240.0 } else { 180.0 }),
                        if index == 0 { 30.0 } else { 18.0 },
                    )
                })
                .collect();
            let course = map.capture_course.as_ref();
            let mut round =
                AssaultRound::new(specs, course.map_or(1.0, |course| course.speed_scale));
            round.outlines = points.iter().map(|goal| goal.outline).collect();
            round.decay_seconds = points
                .iter()
                .zip(&round.points)
                .map(|(goal, point)| {
                    positive_seconds(goal.decay_seconds, point.spec.capture_seconds)
                })
                .collect();
            if let Some(course) = course {
                round.barriers = DynamicBarrierRegistry::new(course.barriers.clone());
            }
            round.start_setup(0.0);
            return Some(Self::Assault(round));
        }

        None
    }

    pub fn is_on_objective(&self, pos: [f64; 3]) -> bool {
        match self {
            Self::Assault(round) => round.current().spec.zone.contains(pos),
            Self::Escort(round) => {
                let p = round.mover.pose().position;
                let dx = pos[0] - p[0];
                let dy = pos[1] - p[1];
                let dz = pos[2] - p[2];
                dx * dx + dz * dz <= 8.5 * 8.5 && dy.abs() <= 4.5
            }
            Self::Hybrid(round) => {
                if round.payload_active() {
                    let p = round.escort.mover.pose().position;
                    let dx = pos[0] - p[0];
                    let dy = pos[1] - p[1];
                    let dz = pos[2] - p[2];
                    dx * dx + dz * dz <= 8.5 * 8.5 && dy.abs() <= 4.5
                } else {
                    round.capture.current().spec.zone.contains(pos)
                }
            }
            Self::Control(round) => round.stages[round.stage()].point.zone.contains(pos),
        }
    }

    pub fn objective_occupants(&self, actors: &[ActorSample]) -> Vec<u32> {
        if self.phase() != MatchPhase::Active {
            return Vec::new();
        }
        actors
            .iter()
            .filter(|a| a.alive && self.is_on_objective(a.position))
            .map(|a| a.entity)
            .collect()
    }

    /// Live payload vehicle world pose (`MAP_ENTITY_BIT | placeable`) for Escort/Hybrid modes.
    pub fn payload_entity_update(&self) -> Option<([f64; 3], crate::world::EntityUpdate)> {
        let escort = match self {
            Self::Escort(round) => round,
            Self::Hybrid(round)
                if round.escort.payload_origin.is_some() || round.escort.unlocked_objective() =>
            {
                &round.escort
            }
            _ => return None,
        };
        let placeable = escort.payload_placeable?;
        let pose = escort.pose();
        let radians = std::f64::consts::TAU / 65536.0;
        let heading = f64::from(pose.yaw) * radians;
        let incline = -f64::from(pose.pitch) * radians;
        let speed = if escort.phase == MatchPhase::Active {
            escort.mover.speed
        } else {
            0.0
        };
        let horizontal = speed * incline.cos();
        let update = crate::world::EntityUpdate {
            entity: MAP_ENTITY_BIT | placeable,
            movement: Some(crate::world::Movement {
                position: pose.position,
                yaw: i32::from(pose.yaw),
                body_pitch: i32::from(pose.pitch),
                velocity: [
                    horizontal * heading.sin(),
                    speed * incline.sin(),
                    horizontal * heading.cos(),
                ],
                ..crate::world::Movement::default()
            }),
            ..crate::world::EntityUpdate::default()
        };
        Some((pose.position, update))
    }

    /// Compact state key `(phase, countdown_tenths, stage, progress_pct)` for dirty HUD replication.
    pub fn hud_state_key(&self, now: f64) -> (u8, i32, u8, u8) {
        let (deadline, stage, progress) = match self {
            Self::Assault(r) => (
                r.deadline,
                r.stage as u8,
                (r.current().progress * 100.0) as u8,
            ),
            Self::Escort(r) => {
                let len = r.mover.track.total_length.max(1e-6);
                (
                    r.deadline,
                    r.stage as u8,
                    ((r.mover.distance / len) * 100.0).clamp(0.0, 100.0) as u8,
                )
            }
            Self::Hybrid(r) => {
                let pct = if r.payload_active() {
                    let len = r.escort.mover.track.total_length.max(1e-6);
                    ((r.escort.mover.distance / len) * 100.0).clamp(0.0, 100.0) as u8
                } else {
                    (r.capture.current().progress * 100.0) as u8
                };
                (r.escort.deadline, r.room_stage() as u8, pct)
            }
            Self::Control(r) => (
                r.deadline,
                r.stage() as u8,
                r.scores[0].max(r.scores[1]).clamp(0.0, 100.0) as u8,
            ),
        };
        let rem = hud_clock_seconds((deadline - now).max(0.0));
        (
            self.phase() as u8,
            (rem * 10.0).round() as i32,
            stage,
            progress,
        )
    }

    /// Build `GAME_MODE_ENTITY` StateScript variables (`COUNTDOWN = 1303`) for live PvP HUD sync.
    pub fn hud_variables(&self, now: f64) -> crate::script_wire::Variables {
        let deadline = match self {
            Self::Assault(r) => r.deadline,
            Self::Escort(r) => r.deadline,
            Self::Hybrid(r) => r.escort.deadline,
            Self::Control(r) => r.deadline,
        };
        let rem = hud_clock_seconds((deadline - now).max(0.0));
        crate::script_wire::Variables::from([(1303, crate::script_wire::Value::Float(rem))])
    }

    pub fn mode_guid(&self) -> u64 {
        match self {
            Self::Assault(_) => MODE_ASSAULT,
            Self::Escort(_) => MODE_ESCORT,
            Self::Hybrid(_) => MODE_HYBRID,
            Self::Control(_) => MODE_CONTROL,
        }
    }

    pub fn phase(&self) -> MatchPhase {
        match self {
            Self::Assault(round) => round.phase,
            Self::Escort(round) => round.phase,
            Self::Hybrid(round) => round.escort.phase,
            Self::Control(round) => round.phase,
        }
    }

    pub fn winner(&self) -> Option<u8> {
        match self {
            Self::Assault(round) => round.winner,
            Self::Escort(round) => round.winner,
            Self::Hybrid(round) => round.escort.winner,
            Self::Control(round) => round.winner,
        }
    }

    pub fn movement_scale(&self) -> f64 {
        match self {
            Self::Control(round) => round.movement_scale(),
            _ => 1.0,
        }
    }

    pub fn in_healing_room(&self, team: u8, pos: [f64; 3]) -> bool {
        match self {
            Self::Control(round) => round.in_healing_room(team, pos),
            _ => false,
        }
    }

    pub fn advance(&mut self, now: f64, actors: &[ActorSample]) {
        match self {
            Self::Assault(round) => round.advance(now, actors),
            Self::Escort(round) => round.advance(now, actors),
            Self::Hybrid(round) => round.advance(now, actors),
            Self::Control(round) => round.advance(now, actors),
        }
    }
}

pub(super) fn positive_seconds(value: Option<f64>, fallback: f64) -> f64 {
    value
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .unwrap_or(fallback)
}

// ---------------------------------------------------------------------------
// 8. MatchAudioScheduler
// ---------------------------------------------------------------------------

pub const CUE_SELECT_HERO: VoiceCue = VoiceCue::new(0x1B3, 0x0646);
pub const CUE_PREPARE: [VoiceCue; 2] = [VoiceCue::new(0x168, 0x05DB), VoiceCue::new(0x167, 0x05DA)];
pub const CUE_ATTACK_STARTS: [VoiceCue; 2] =
    [VoiceCue::new(0x05D, 0x05F2), VoiceCue::new(0x06B, 0x05F1)];
pub const CUE_PAYLOAD: [VoiceCue; 2] = [VoiceCue::new(0x19B, 0x0620), VoiceCue::new(0x194, 0x0619)];
pub const CUE_OBJECTIVE_A: [VoiceCue; 2] =
    [VoiceCue::new(0x17B, 0x05F8), VoiceCue::new(0x178, 0x05F5)];
pub const CUE_OBJECTIVE_B: [VoiceCue; 2] =
    [VoiceCue::new(0x17C, 0x05FA), VoiceCue::new(0x179, 0x05F6)];
pub const CUE_POINT_A_TAKEN: [VoiceCue; 2] =
    [VoiceCue::new(0x061, 0x0613), VoiceCue::new(0x060, 0x060D)];
pub const CUE_CHECKPOINT: VoiceCue = VoiceCue::new(0x198, 0x061D);
pub const CUE_NEAR_FINISH: VoiceCue = VoiceCue::new(0x199, 0x061C);
pub const CUE_OVERTIME: VoiceCue = VoiceCue::new(0x066, 0x0625);
pub const CUE_RESULT: [VoiceCue; 2] = [VoiceCue::new(0x19F, 0x0628), VoiceCue::new(0x19E, 0x0627)];
pub const CUE_MATCH_COMPLETE: VoiceCue = VoiceCue::new(0x6C2, 0x8B45);
pub const CUE_PREPARE_FOR_BATTLE: VoiceCue = VoiceCue::new(0x70B, 0x8D9D);
pub const CUE_CONTROL_START: VoiceCue = VoiceCue::new(0x4FA, 0x7B53);
pub const CUE_CONTROL_ROUNDS: [VoiceCue; 5] = [
    CUE_CONTROL_START,
    VoiceCue::new(0x4FB, 0x7B54),
    VoiceCue::new(0x4FC, 0x7B55),
    VoiceCue::new(0x5D0, 0x8253),
    VoiceCue::new(0x5D1, 0x8254),
];
pub const CUE_CONTROL_UNLOCKED: VoiceCue = VoiceCue::new(0x464, 0x81F0);
pub const CUE_CONTROL_ROUND_RESULT: [[VoiceCue; 2]; 4] = [
    [VoiceCue::new(0x46A, 0x77BC), VoiceCue::new(0x469, 0x77BE)],
    [VoiceCue::new(0x47C, 0x7BEA), VoiceCue::new(0x47A, 0x7BEC)],
    [VoiceCue::new(0x5C4, 0x8244), VoiceCue::new(0x5C7, 0x8247)],
    [VoiceCue::new(0x5C5, 0x8245), VoiceCue::new(0x5C8, 0x8248)],
];
pub const CUE_CONTROL_SCORE: VoiceCue = VoiceCue::new(0x63B, 0x8447);
pub const CUE_CONTROL_SCORE_FIRST: [VoiceCue; 3] = [
    VoiceCue::new(0x61B, 0x8427),
    VoiceCue::new(0x5FD, 0x8408),
    VoiceCue::new(0x5FE, 0x840A),
];
pub const CUE_CONTROL_SCORE_SECOND: [VoiceCue; 3] = [
    VoiceCue::new(0x61C, 0x8431),
    VoiceCue::new(0x61D, 0x8426),
    VoiceCue::new(0x61E, 0x842A),
];

pub fn setup_clock_cue(seconds: i64, attacks: bool) -> Option<VoiceCue> {
    match seconds {
        60 => Some(if attacks {
            VoiceCue::new(0x169, 0x05DD)
        } else {
            VoiceCue::new(0x16A, 0x05DE)
        }),
        30 => Some(if attacks {
            VoiceCue::new(0x16B, 0x05DF)
        } else {
            VoiceCue::new(0x16C, 0x05E0)
        }),
        _ => None,
    }
}

pub fn round_clock_cue(seconds: i64) -> Option<VoiceCue> {
    match seconds {
        60 => Some(VoiceCue::new(0x19D, 0x0622)),
        30 => Some(VoiceCue::new(0x067, 0x0623)),
        10 => Some(VoiceCue::new(0x068, 0x0624)),
        _ => None,
    }
}

pub fn number_cue(seconds: i64) -> Option<VoiceCue> {
    match seconds {
        5 => Some(VoiceCue::new(0x057, 0x05EC)),
        4 => Some(VoiceCue::new(0x058, 0x05EB)),
        3 => Some(VoiceCue::new(0x059, 0x05EA)),
        2 => Some(VoiceCue::new(0x05B, 0x05E9)),
        1 => Some(VoiceCue::new(0x05C, 0x05E7)),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioTimeline {
    pub phase: MatchPhase,
    pub seconds: i64,
    pub stage: usize,
    pub overtime: bool,
    pub winner: Option<u8>,
    pub near_finish: bool,
    pub control_wins: Option<[u8; 2]>,
    pub round_winner: Option<u8>,
}

pub fn match_speech(
    previous: Option<&AudioTimeline>,
    current: &AudioTimeline,
    mode: u64,
    team: u8,
    single_countdown: bool,
) -> Vec<VoiceCue> {
    let attacks = team == FIRST_ATTACKING_TEAM;
    let spectator = team == SPECTATOR_TEAM;
    let att = usize::from(attacks);

    if current.phase == MatchPhase::Assemble
        && previous.is_none_or(|p| p.phase == MatchPhase::Waiting)
    {
        if spectator || current.seconds <= 2 {
            return Vec::new();
        }
        let prep = if mode == MODE_CONTROL {
            CUE_PREPARE_FOR_BATTLE
        } else {
            CUE_PREPARE[att]
        };
        return vec![prep, CUE_SELECT_HERO];
    }

    let Some(prev) = previous else {
        return Vec::new();
    };

    if mode == MODE_CONTROL && !single_countdown {
        if current.phase == MatchPhase::RoundEnd
            && prev.phase == MatchPhase::Active
            && current.stage == prev.stage
        {
            if let Some(rw) = current.round_winner {
                let won = usize::from(spectator || team == rw);
                return vec![
                    CUE_CONTROL_ROUND_RESULT[current.stage.min(CUE_CONTROL_ROUND_RESULT.len() - 1)]
                        [won],
                ];
            }
        }
        if current.phase == MatchPhase::Complete && prev.phase != MatchPhase::Complete {
            if let Some(w) = current.winner {
                return vec![if spectator {
                    CUE_MATCH_COMPLETE
                } else {
                    CUE_RESULT[usize::from(team == w)]
                }];
            }
            if let Some([w0, w1]) = current.control_wins {
                let (first, second) = if team == FIRST_ATTACKING_TEAM {
                    (w1 as usize, w0 as usize)
                } else {
                    (w0 as usize, w1 as usize)
                };
                return vec![
                    CUE_CONTROL_SCORE,
                    CUE_CONTROL_SCORE_FIRST[first.min(2)],
                    CUE_CONTROL_SCORE_SECOND[second.min(2)],
                ];
            }
        }
        if current.overtime && !prev.overtime {
            return vec![CUE_OVERTIME];
        }
        if current.phase == MatchPhase::Setup
            && prev.phase == MatchPhase::Setup
            && current.stage == prev.stage
            && current.seconds < prev.seconds
        {
            if let Some(c) = number_cue(current.seconds) {
                return vec![c];
            }
        }
        if current.phase == MatchPhase::Unlock
            && current.seconds > 5
            && (prev.phase != MatchPhase::Unlock || prev.stage != current.stage)
        {
            return CUE_CONTROL_ROUNDS
                .get(current.stage)
                .copied()
                .into_iter()
                .collect();
        }
        if current.phase == MatchPhase::Active
            && prev.phase == MatchPhase::Unlock
            && current.stage == prev.stage
        {
            return vec![CUE_CONTROL_UNLOCKED];
        }
        return Vec::new();
    }

    if current.phase == MatchPhase::Complete && prev.phase != MatchPhase::Complete {
        return vec![if spectator {
            CUE_MATCH_COMPLETE
        } else {
            CUE_RESULT[usize::from(current.winner == Some(team))]
        }];
    }

    let mut finish = Vec::new();
    if current.near_finish && !prev.near_finish {
        finish.push(CUE_NEAR_FINISH);
    }

    if current.overtime && (!prev.overtime || prev.stage != current.stage) {
        let mut out = vec![CUE_OVERTIME];
        out.extend(finish);
        return out;
    }

    if current.phase == MatchPhase::Active
        && matches!(prev.phase, MatchPhase::Assemble | MatchPhase::Setup)
    {
        if spectator || current.stage > 0 {
            return Vec::new();
        }
        if mode == MODE_CONTROL {
            return vec![CUE_CONTROL_START];
        }
        let obj = if mode == MODE_ESCORT {
            CUE_PAYLOAD[att]
        } else {
            CUE_OBJECTIVE_A[att]
        };
        return vec![CUE_ATTACK_STARTS[att], obj];
    }

    if current.phase == MatchPhase::Active && prev.phase == MatchPhase::Active {
        if prev.stage < current.stage {
            if mode == MODE_HYBRID && prev.stage == 0 {
                return if spectator {
                    Vec::new()
                } else {
                    vec![CUE_POINT_A_TAKEN[att], CUE_PAYLOAD[att]]
                };
            }
            if mode == MODE_ESCORT || mode == MODE_HYBRID {
                let mut out = vec![CUE_CHECKPOINT];
                out.extend(finish);
                return out;
            }
            return if spectator {
                Vec::new()
            } else {
                vec![CUE_POINT_A_TAKEN[att], CUE_OBJECTIVE_B[att]]
            };
        }
        if !finish.is_empty() {
            return finish;
        }
        if !current.overtime && prev.stage == current.stage && current.seconds < prev.seconds {
            return round_clock_cue(current.seconds).into_iter().collect();
        }
    }

    if current.phase == prev.phase && current.seconds < prev.seconds {
        if current.phase == MatchPhase::Setup {
            if !spectator {
                if let Some(c) = setup_clock_cue(current.seconds, attacks) {
                    return vec![c];
                }
            }
            return number_cue(current.seconds).into_iter().collect();
        }
        if current.phase == MatchPhase::Assemble && single_countdown {
            return number_cue(current.seconds).into_iter().collect();
        }
    }

    Vec::new()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModeActionSnapshot {
    pub phase: MatchPhase,
    pub stage: usize,
    pub seconds: f64,
    pub overtime: bool,
}

pub fn mode_action(prev: ModeActionSnapshot, cur: ModeActionSnapshot) -> Option<u16> {
    if prev.overtime && !cur.overtime {
        return Some(473);
    }
    if cur.overtime && !prev.overtime {
        return Some(471);
    }
    if prev.phase != cur.phase || prev.stage != cur.stage {
        return None;
    }
    if !(0.0 < cur.seconds && cur.seconds < prev.seconds) {
        return None;
    }
    match cur.phase {
        MatchPhase::Assemble if cur.seconds <= 10.0 && 10.0 < prev.seconds => Some(469),
        MatchPhase::Setup => {
            let sec = cur.seconds.ceil() as i64;
            if (1..=5).contains(&sec) && sec < (prev.seconds.ceil() as i64) {
                return Some((534 - sec) as u16); // 5->529, 4->530, 3->531, 2->532, 1->533
            }
            if 5.0 < cur.seconds && cur.seconds <= 15.0 && 15.0 < prev.seconds {
                return Some(470);
            }
            None
        }
        MatchPhase::Active if cur.seconds <= 30.0 && 30.0 < prev.seconds => Some(472),
        _ => None,
    }
}
