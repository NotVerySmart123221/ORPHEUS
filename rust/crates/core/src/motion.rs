//! Shared pure-data movement, mode, and debug-probe structs.

use serde::Serialize;

pub const NO_INPUT: u32 = u32::MAX;
pub const MAX_DEBUG_MOVER_NORMALS: usize = 8;
pub const FREE_FOR_ALL_TEAM: u8 = 4;
pub const PRACTICE_RANGE_MODE: u64 = 0x0230_0000_0000_0018;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Movement {
    pub position: [f64; 3],
    pub yaw: i32,
    /// Euler rotation of the entity. `pitch` is the separate aim word.
    pub body_pitch: i32,
    pub pitch: i32,
    pub velocity: [f64; 3],
    pub flags: u32,
    /// Right, then forward.
    pub throttles: [i8; 2],
    /// Last command with throttles. None means this record's frame, NO_INPUT means never.
    pub input_frame: Option<u32>,
    pub input_throttles: [i8; 2],
    pub air_ticks: u32,
    pub gravity: f64,
    pub frame: Option<u32>,
    pub crouch_frame: Option<u32>,
    pub spring: [i32; 2],
    pub spring_speed: f64,
    pub fall: f32,
}

impl Movement {
    /// Observer records describe the pose at the outgoing packet's tick.
    /// Express the pose's auxiliary command stamps on the room clock used
    /// to sample it, independently of either client's command clock.
    pub fn for_observer(mut self, sampled_at: u32) -> Self {
        if let Some(command_frame) = self.frame.take() {
            let room_frame = |frame: u32| {
                if frame >= command_frame {
                    sampled_at.saturating_add(frame - command_frame)
                } else {
                    sampled_at.saturating_sub(command_frame - frame)
                }
            };
            self.input_frame = self.input_frame.map(|frame| {
                if frame == NO_INPUT {
                    NO_INPUT
                } else {
                    room_frame(frame)
                }
            });
            self.crouch_frame = self.crouch_frame.map(room_frame);
        }
        self
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct DebugContactNormal {
    pub tick: u32,
    pub entity: u32,
    pub point: [f64; 3],
    pub normal: [f64; 3],
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct DebugGroundProbe {
    pub tick: u32,
    pub entity: u32,
    pub origin: [f64; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hit: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normal: Option<[f64; 3]>,
    pub grounded: bool,
    pub non_ground_under: bool,
}
