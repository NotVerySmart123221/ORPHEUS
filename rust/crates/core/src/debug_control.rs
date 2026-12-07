//! Shared room debug-control types exchanged between `orpheus-sim`,
//! `orpheus-inspector`, and the host server.

use serde::Serialize;

/// Maximum number of ticks accepted in a single debug step request.
pub const MAX_DEBUG_STEP_BUDGET: u32 = 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoomControlCommand {
    Pause,
    Resume,
    Step(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct RoomControlStatus {
    pub paused: bool,
    pub pending_steps: u32,
    pub sim_tick: u32,
    pub stepped_ticks: u64,
    pub max_step_budget: u32,
}
