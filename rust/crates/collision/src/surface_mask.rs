//! Unified collision category and surface mask policy shared across
//! weapon rays (`CollisionScene` / `TriangleIndex`) and character sweeps (`ContactWorld`).

/// Default mover & terrain collision category mask (team 0 `0x08` | team 1 `0x10`).
pub const MOVER_CATEGORY: u16 = 0x18;
/// Team 0 mover category bit.
pub const TEAM_0_MOVER_CATEGORY: u16 = 0x08;
/// Team 1 mover category bit.
pub const TEAM_1_MOVER_CATEGORY: u16 = 0x10;
/// Triangle surface flag marking steep/non-walkable or non-ground surfaces.
pub const NOT_GROUND: u16 = 1;

/// Shared category + surface mask filter for both static rays and swept contacts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceMaskPolicy {
    pub category_mask: u16,
    pub excluded_surface_flags: u16,
}

impl SurfaceMaskPolicy {
    pub const fn new(category_mask: u16, excluded_surface_flags: u16) -> Self {
        Self {
            category_mask,
            excluded_surface_flags,
        }
    }

    pub const fn mover(category_mask: u16) -> Self {
        Self::new(category_mask, 0)
    }

    pub const fn walkable_ground(category_mask: u16) -> Self {
        Self::new(category_mask, NOT_GROUND)
    }

    /// True when a triangle/hull/round shape category bitmask intersects `category_mask`.
    #[inline]
    pub const fn matches_category(self, shape_mask: u16) -> bool {
        matches_category_mask(shape_mask, self.category_mask)
    }

    /// True when a surface flag bitset does not carry any excluded bits.
    #[inline]
    pub const fn admits_surface(self, surface_flags: u16) -> bool {
        admits_surface_flags(surface_flags, self.excluded_surface_flags)
    }

    /// True when both category and surface checks pass.
    #[inline]
    pub const fn admits(self, shape_mask: u16, surface_flags: u16) -> bool {
        self.matches_category(shape_mask) && self.admits_surface(surface_flags)
    }
}

/// Shared category bitmask intersection test used by both `CollisionScene` and `ContactWorld`.
#[inline]
pub const fn matches_category_mask(shape_mask: u16, query_mask: u16) -> bool {
    (shape_mask & query_mask) != 0
}

/// Shared surface-flag exclusion test used by both `CollisionScene` and `ContactWorld`.
#[inline]
pub const fn admits_surface_flags(surface_flags: u16, excluded_surface_flags: u16) -> bool {
    (surface_flags & excluded_surface_flags) == 0
}

/// Canonical mover category mask for a team in PvP/PvE/FFA modes.
#[inline]
pub const fn mover_category_for_team(free_for_all: bool, team: u8) -> u16 {
    match (free_for_all, team) {
        (false, 0) => TEAM_0_MOVER_CATEGORY,
        (false, 1) => TEAM_1_MOVER_CATEGORY,
        _ => MOVER_CATEGORY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_mask_policy_unifies_category_and_surface_filtering() {
        let ground = SurfaceMaskPolicy::walkable_ground(mover_category_for_team(false, 0));
        assert!(ground.admits(TEAM_0_MOVER_CATEGORY, 0));
        assert!(!ground.admits(TEAM_1_MOVER_CATEGORY, 0));
        assert!(!ground.admits(TEAM_0_MOVER_CATEGORY, NOT_GROUND));
        assert!(SurfaceMaskPolicy::mover(MOVER_CATEGORY).admits(TEAM_1_MOVER_CATEGORY, NOT_GROUND));
        assert_eq!(mover_category_for_team(true, 0), MOVER_CATEGORY);
    }
}
