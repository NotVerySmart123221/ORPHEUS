//! Foundational shared primitives for ORPHEUS.

#![forbid(unsafe_code)]

pub mod guid;
pub mod log;
pub mod motion;
pub mod seat;
pub mod service_tcp;

pub use guid::{parse_guid, trim_python_whitespace};
pub use motion::{
    DebugContactNormal, DebugGroundProbe, FREE_FOR_ALL_TEAM, MAX_DEBUG_MOVER_NORMALS, Movement,
    NO_INPUT, PRACTICE_RANGE_MODE,
};
pub use seat::{FREE_FOR_ALL_ROSTER_TEAM, SPECTATOR_TEAM, choose_seat};
