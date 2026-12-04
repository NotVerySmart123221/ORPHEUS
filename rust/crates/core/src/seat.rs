//! Team and seat-assignment primitives shared between lobby custom rooms and simulation.

pub const SPECTATOR_TEAM: u8 = 3;
pub const FREE_FOR_ALL_ROSTER_TEAM: u8 = 2;

pub fn choose_seat(
    capacity: u8,
    requested: Option<u8>,
    current: Option<u8>,
    occupied: impl Fn(u8) -> bool,
) -> Option<u8> {
    let available = |slot| slot < capacity && !occupied(slot);
    if let Some(slot) = requested {
        return available(slot).then_some(slot);
    }
    current
        .filter(|&slot| available(slot))
        .or_else(|| (0..capacity).find(|&slot| available(slot)))
}
