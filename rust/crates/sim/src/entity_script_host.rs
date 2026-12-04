//! Unified `EntityScriptHost` shared across human players (`BodyWorld`),
//! AI/PvE units (`EnemyWorld`), training bots, and possessables/deployables.
//!
//! Centralizes common entity-relation, hostility, angle, velocity, and
//! team-filter queries so both player and AI script worlds share one
//! authoritative implementation.

use orpheus_core::Movement;
use orpheus_statescript::script_expr::{AngleQuery, BodyAngle, EntityRelation, VelocityQuery};

/// Normalized entity identity/pose facts shared by both player and AI hosts.
#[derive(Clone, Copy, Debug)]
pub struct EntityHostIdentity {
    pub body: u32,
    pub controller: u32,
    pub team: u8,
    pub position: [f64; 3],
    pub movement: Movement,
}

/// Shared `EntityScriptHost` utility namespace providing unified query logic
/// for `BodyWorld` (`script_player`) and `EnemyWorld` (`script_enemy`).
pub struct EntityScriptHost;

impl EntityScriptHost {
    /// Unified entity-relationship resolution (`Owner`, `OwningController`,
    /// `CurrentPossessor`, `PossessedBody`) shared by players and AI entities.
    pub fn resolve_relation(
        host: EntityHostIdentity,
        relation: EntityRelation,
        entity: u32,
        hide_possessor_during_transfer: bool,
    ) -> Option<u32> {
        match relation {
            EntityRelation::CurrentPossessor if entity == host.body => {
                Some(if hide_possessor_during_transfer {
                    0
                } else {
                    host.controller
                })
            }
            EntityRelation::OwningController if entity == host.body => Some(host.controller),
            EntityRelation::PossessedBody if entity == host.controller => Some(host.body),
            _ => None,
        }
    }

    /// Unified body yaw/pitch angle query for the host's own body.
    pub fn resolve_own_body_angle(
        host: EntityHostIdentity,
        entity: u32,
        axis: BodyAngle,
    ) -> Option<AngleQuery> {
        if entity != host.body {
            return None;
        }
        let raw = match axis {
            BodyAngle::Yaw => host.movement.yaw,
            BodyAngle::Pitch => host.movement.pitch,
        };
        Some(AngleQuery::from_packed(raw))
    }

    /// Unified velocity query for the host's own body.
    pub fn resolve_own_velocity(host: EntityHostIdentity, entity: u32) -> Option<VelocityQuery> {
        if entity != host.body {
            return None;
        }
        Some(VelocityQuery::Present(host.movement.velocity))
    }

    /// Unified two-team / FFA hostility check for filter flags or team indices.
    pub fn are_teams_hostile(
        free_for_all: bool,
        source_entity: u32,
        target_entity: u32,
        source_team: Option<u8>,
        target_team: Option<u8>,
    ) -> Option<bool> {
        if source_entity == target_entity {
            return Some(false);
        }
        if free_for_all {
            return Some(true);
        }
        Some(source_team? != target_team?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_host_resolves_relations_angles_and_hostility() {
        let host = EntityHostIdentity {
            body: 0xa000_0100,
            controller: 0xa000_0050,
            team: 0,
            position: [1.0, 2.0, 3.0],
            movement: Movement {
                yaw: 0x4000,
                pitch: 0,
                ..Movement::default()
            },
        };
        assert_eq!(
            EntityScriptHost::resolve_relation(
                host,
                EntityRelation::OwningController,
                host.body,
                false
            ),
            Some(host.controller)
        );
        assert_eq!(
            EntityScriptHost::resolve_relation(
                host,
                EntityRelation::CurrentPossessor,
                host.body,
                true
            ),
            Some(0)
        );
        assert_eq!(
            EntityScriptHost::resolve_relation(
                host,
                EntityRelation::PossessedBody,
                host.controller,
                false
            ),
            Some(host.body)
        );
        assert_eq!(
            EntityScriptHost::are_teams_hostile(false, 1, 2, Some(0), Some(1)),
            Some(true)
        );
        assert_eq!(
            EntityScriptHost::are_teams_hostile(false, 1, 2, Some(0), Some(0)),
            Some(false)
        );
        assert_eq!(
            EntityScriptHost::are_teams_hostile(true, 1, 2, Some(0), Some(0)),
            Some(true)
        );
    }
}
