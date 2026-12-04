use super::*;

/// Authored velocity edits, applied once before the next collision-aware pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VelocityChange {
    Delta([f64; 3]),
    Impulse([f64; 3]),
    HorizontalCap(f64),
    VerticalImpulse {
        vertical: f64,
        delta: [f64; 3],
    },
    SetVelocity([f64; 3]),
    SetHorizontalVelocity([f64; 2]),
    SetAxisSpeed {
        axis: VelocityAxis,
        value: f64,
    },
    CapAxisSpeed {
        axis: VelocityAxis,
        max: f64,
    },
    ScaleAxisSpeed {
        axis: VelocityAxis,
        factor: f64,
    },
    ClampAxisSpeed {
        axis: VelocityAxis,
        min: f64,
        max: f64,
    },
}

impl VelocityChange {
    pub fn from_script_op(op: orpheus_statescript::script_init::VelocityOp) -> Self {
        use orpheus_statescript::script_init::VelocityOp;
        match op {
            VelocityOp::AddVector(delta) => Self::Impulse(delta),
            VelocityOp::SetVector(target) => Self::SetVelocity(target),
            VelocityOp::SetHorizontalVector(target) => Self::SetHorizontalVelocity(target),
            VelocityOp::SetSpeed { axis, value } => Self::SetAxisSpeed { axis, value },
            VelocityOp::CapSpeed { axis, max } => Self::CapAxisSpeed { axis, max },
            VelocityOp::ScaleSpeed { axis, factor } => Self::ScaleAxisSpeed { axis, factor },
            VelocityOp::ClampSpeed { axis, min, max } => Self::ClampAxisSpeed { axis, min, max },
        }
    }

    /// Apply this edit and report a positive launch that should leave the ground.
    pub fn apply(self, velocity: &mut [f64; 3]) -> bool {
        self.apply_with_jump(velocity, 6.0)
    }

    pub fn apply_with_jump(self, velocity: &mut [f64; 3], jump_speed: f64) -> bool {
        match self {
            Self::Delta(delta) => {
                for (axis, delta) in velocity.iter_mut().zip(delta) {
                    *axis = f64::from((*axis as f32) + delta as f32);
                }
            }
            Self::Impulse(delta) => {
                let mut next = *velocity;
                Self::Delta(delta).apply(&mut next);
                if next.iter().all(|axis| axis.is_finite()) {
                    *velocity = next;
                    return delta[1] > 0.0 && next[1] > 0.0;
                }
            }
            Self::HorizontalCap(cap) => {
                let speed = velocity[0].hypot(velocity[2]);
                if speed > cap && speed > 0.0 {
                    for axis in [0, 2] {
                        velocity[axis] = f64::from((velocity[axis] * cap / speed) as f32);
                    }
                }
            }
            Self::VerticalImpulse { vertical, delta } => {
                let mut next = *velocity;
                next[1] = vertical;
                Self::Delta(delta).apply(&mut next);
                if next.iter().all(|axis| axis.is_finite()) {
                    *velocity = next;
                    return next[1] > 0.0;
                }
            }
            Self::SetVelocity(target) => {
                let next = target.map(|axis| f64::from(axis as f32));
                if next.iter().all(|axis| axis.is_finite()) {
                    *velocity = next;
                    return next[1] > 0.0;
                }
            }
            Self::SetHorizontalVelocity([vx, vz]) => {
                let nx = f64::from(vx as f32);
                let nz = f64::from(vz as f32);
                if nx.is_finite() && nz.is_finite() {
                    velocity[0] = nx;
                    velocity[2] = nz;
                }
            }
            Self::SetAxisSpeed { axis, value } => match axis {
                VelocityAxis::All => {
                    let speed = velocity[0].hypot(velocity[1]).hypot(velocity[2]);
                    if speed > 1e-6 {
                        let scale = value / speed;
                        for comp in velocity.iter_mut() {
                            *comp = f64::from((*comp * scale) as f32);
                        }
                    }
                }
                VelocityAxis::Horizontal => {
                    let speed = velocity[0].hypot(velocity[2]);
                    if speed > 1e-6 {
                        let scale = value / speed;
                        for idx in [0, 2] {
                            velocity[idx] = f64::from((velocity[idx] * scale) as f32);
                        }
                    }
                }
                VelocityAxis::Vertical => {
                    velocity[1] = f64::from(value as f32);
                    return velocity[1] > 0.0;
                }
                VelocityAxis::VerticalUp => {
                    // Retail `STU_9AF0FA80` with `m_A9561CA0 == 3` encodes a jump_speed
                    // multiplier (e.g. Genji Double Jump 1.5x, Lucio wallride hop 1.15x).
                    let next = f64::from((value * jump_speed) as f32);
                    if next > velocity[1] {
                        velocity[1] = next;
                        return velocity[1] > 0.0;
                    }
                }
            },
            Self::CapAxisSpeed { axis, max } => match axis {
                VelocityAxis::All => {
                    let speed = velocity[0].hypot(velocity[1]).hypot(velocity[2]);
                    if speed > max && speed > 0.0 {
                        let scale = max / speed;
                        for comp in velocity.iter_mut() {
                            *comp = f64::from((*comp * scale) as f32);
                        }
                    }
                }
                VelocityAxis::Horizontal => {
                    Self::HorizontalCap(max).apply(velocity);
                }
                VelocityAxis::Vertical => {
                    if velocity[1].abs() > max {
                        velocity[1] = f64::from((velocity[1].signum() * max) as f32);
                    }
                }
                VelocityAxis::VerticalUp => {
                    if velocity[1] > max {
                        velocity[1] = f64::from(max as f32);
                    }
                }
            },
            Self::ScaleAxisSpeed { axis, factor } => match axis {
                VelocityAxis::All => {
                    for comp in velocity.iter_mut() {
                        *comp = f64::from((*comp * factor) as f32);
                    }
                }
                VelocityAxis::Horizontal => {
                    for idx in [0, 2] {
                        velocity[idx] = f64::from((velocity[idx] * factor) as f32);
                    }
                }
                VelocityAxis::Vertical | VelocityAxis::VerticalUp => {
                    velocity[1] = f64::from((velocity[1] * factor) as f32);
                }
            },
            Self::ClampAxisSpeed { axis, min, max } => match axis {
                VelocityAxis::All => {
                    let speed = velocity[0].hypot(velocity[1]).hypot(velocity[2]);
                    if speed > 1e-6 {
                        let clamped = speed.clamp(min, max);
                        if (clamped - speed).abs() > 1e-9 {
                            let scale = clamped / speed;
                            for comp in velocity.iter_mut() {
                                *comp = f64::from((*comp * scale) as f32);
                            }
                        }
                    }
                }
                VelocityAxis::Horizontal => {
                    let speed = velocity[0].hypot(velocity[2]);
                    if speed > 1e-6 {
                        let clamped = speed.clamp(min, max);
                        if (clamped - speed).abs() > 1e-9 {
                            let scale = clamped / speed;
                            for idx in [0, 2] {
                                velocity[idx] = f64::from((velocity[idx] * scale) as f32);
                            }
                        }
                    }
                }
                VelocityAxis::Vertical => {
                    velocity[1] = f64::from(velocity[1].clamp(min, max) as f32);
                }
                VelocityAxis::VerticalUp => {
                    if velocity[1] > 0.0 {
                        velocity[1] = f64::from(velocity[1].clamp(min, max) as f32);
                    }
                }
            },
        }
        false
    }

    pub fn is_scalar_speed_op(self) -> bool {
        matches!(
            self,
            Self::HorizontalCap(_)
                | Self::SetAxisSpeed { .. }
                | Self::CapAxisSpeed { .. }
                | Self::ScaleAxisSpeed { .. }
                | Self::ClampAxisSpeed { .. }
        )
    }

    pub fn valid(self) -> bool {
        match self {
            Self::Delta(delta) | Self::Impulse(delta) | Self::SetVelocity(delta) => {
                delta.iter().all(|value| (*value as f32).is_finite())
            }
            Self::SetHorizontalVelocity(delta) => {
                delta.iter().all(|value| (*value as f32).is_finite())
            }
            Self::HorizontalCap(cap) | Self::CapAxisSpeed { max: cap, .. } => {
                (cap as f32).is_finite() && cap >= 0.0
            }
            Self::VerticalImpulse { vertical, delta } => {
                (vertical as f32).is_finite()
                    && Self::Delta(delta).valid()
                    && (vertical as f32 + delta[1] as f32).is_finite()
            }
            Self::SetAxisSpeed { value, .. } => (value as f32).is_finite(),
            Self::ScaleAxisSpeed { factor, .. } => (factor as f32).is_finite() && factor >= 0.0,
            Self::ClampAxisSpeed { min, max, .. } => {
                (min as f32).is_finite() && (max as f32).is_finite() && min <= max
            }
        }
    }
}

/// Project the owner's current movement record into the authored 13-bit sample.
pub fn sample_movement_flags(pose: &Movement) -> Option<u16> {
    // These modes require nested native movement records. Regular Rust poses
    // cannot enter them or enqueue the scheduled transition represented by bit 10.
    if pose.flags & (0x20 | 0x80) != 0 {
        return None;
    }
    let [x, y, z] = pose.velocity.map(|value| value as f32);
    if ![x, y, z].iter().all(|value| value.is_finite()) {
        return None;
    }
    let airborne = pose.flags & IN_AIR != 0;
    let vertical_threshold = 100.0 * f32::EPSILON;
    let moving = (x * x + y * y) + z * z > 10.0 * f32::EPSILON;
    Some(
        u16::from(airborne)
            | u16::from(!airborne) << 1
            | u16::from(y > vertical_threshold) << 2
            | u16::from(y < -vertical_threshold) << 3
            | u16::from(moving) << 4
            | u16::from(pose.throttles != [0; 2]) << 5
            | u16::from(pose.flags & CROUCHED != 0) << 6
            | u16::from(pose.flags & NOT_GROUND_UNDER != 0) << 9
            | u16::from(pose.flags & JUMPED != 0) << 11,
    )
}
