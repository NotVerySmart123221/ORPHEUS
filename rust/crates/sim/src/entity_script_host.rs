//! Unified `EntityScriptHost` shared across human players (`BodyWorld`),
//! AI/PvE units (`EnemyWorld`), training bots, and possessables/deployables.
//!
//! Centralizes common entity-relation, hostility, angle, velocity, vitals,
//! scale, target-tag, and scene-filter queries so both player and AI script
//! worlds share one authoritative implementation.

use orpheus_core::Movement;
use orpheus_statescript::script_expr::{
    AngleQuery, BodyAngle, EntityRelation, FilterPredicate, FilterRelation, HealthQuery,
    SceneFilterPolicy, Value, VelocityQuery,
};
use serde_json::Value as Json;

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

    /// Unified `total_health` prologue shared by player and AI hosts.
    pub fn resolve_total_health<F>(
        own_body: u32,
        own_total: f64,
        entity: u32,
        foreign_lookup: F,
    ) -> HealthQuery
    where
        F: FnOnce(u32) -> Option<f64>,
    {
        if entity == 0 {
            return HealthQuery::Unbound;
        }
        if entity == own_body {
            return HealthQuery::Present(own_total);
        }
        foreign_lookup(entity).map_or(HealthQuery::Unavailable, HealthQuery::Present)
    }

    /// Unified `body_scale` override interpretation shared by player and AI hosts.
    pub fn resolve_body_scale(override_value: &Value, allow_float_one: bool) -> Option<f64> {
        match override_value {
            Value::Null | Value::Integer(1) => Some(1.0),
            Value::Float(scale) if allow_float_one && *scale == 1.0 => Some(1.0),
            _ => None,
        }
    }

    /// Unified team-spawn filter flag encoding for an entity's own body.
    pub fn encode_body_filter_flags(team: u8, dead: bool) -> u64 {
        1 | (0x0080_0000_u64 << team) | if dead { 0x10 } else { 0 }
    }

    /// Unified STU scene-filter relation decoder (`m_66747E7D` / `m_89831602` / `m_condition`).
    pub fn decode_scene_filter_policy(
        filter: &Json,
        has_spatial_frame: bool,
    ) -> Option<SceneFilterPolicy> {
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let relation = if hostile_flag & 1 != 0 || team_mode == 2 {
            FilterRelation::Hostile
        } else if hostile_flag & 4 != 0 {
            FilterRelation::FriendlyOther
        } else if hostile_flag & 2 != 0 || team_mode == 1 {
            FilterRelation::Friendly
        } else {
            FilterRelation::Any
        };
        let predicate = if filter.get("m_condition").is_none_or(Json::is_null) {
            FilterPredicate::None
        } else {
            FilterPredicate::Target
        };
        if (relation == FilterRelation::Any
            && (predicate != FilterPredicate::None || has_spatial_frame))
            || (relation != FilterRelation::Any && has_spatial_frame)
        {
            Some(SceneFilterPolicy {
                relation,
                predicate,
            })
        } else {
            None
        }
    }
    /// Unified `STU_A3DEF368` (game-mode entity) native expression resolver.
    pub fn resolve_mode_entity_native(config: &Json, game_mode_entity: u32) -> Option<Value> {
        orpheus_statescript::script_expr::native_shape(config, "STU_A3DEF368", None)
            .then_some(Value::Entity(game_mode_entity))
    }

    /// Unified game-mode entity variable lookup shared across mode/objective/encounter hosts.
    pub fn resolve_mode_entity_variable(
        entity: u32,
        game_mode_entity: u32,
        mode_variables: &orpheus_statescript::script_wire::Variables,
        id: u32,
    ) -> Option<Value> {
        if entity == game_mode_entity {
            Some(mode_variables.get(&id).cloned().unwrap_or(Value::Null))
        } else {
            None
        }
    }

    /// Convert a 16-bit packed yaw angle into a unit horizontal forward vector `[sin, 0, cos]`.
    pub fn packed_yaw_forward(yaw: i32) -> [f64; 3] {
        let rad = f64::from(yaw) * std::f64::consts::TAU / 65_536.0;
        let (sin, cos) = rad.sin_cos();
        [sin, 0.0, cos]
    }

    /// Derive yaw/pitch degrees from a normalized forward direction vector.
    pub fn forward_body_angle(forward: [f64; 3], axis: BodyAngle) -> AngleQuery {
        let degrees = match axis {
            BodyAngle::Yaw => forward[0].atan2(forward[2]).to_degrees(),
            BodyAngle::Pitch => forward[1].clamp(-1.0, 1.0).asin().to_degrees(),
        };
        AngleQuery::Present(degrees)
    }

    /// Unified team-relation filter check (`m_66747E7D` / `m_89831602`) shared across
    /// `BodyWorld`, `EnemyWorld`, and `SceneScriptWorld`.
    pub fn matches_team_filter(
        own_team: Option<u8>,
        candidate_team: Option<u8>,
        filter: &Json,
        default_hostile: bool,
    ) -> bool {
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        match (team_mode, hostile_flag) {
            (1, 0) => candidate_team == own_team,
            (2, _) | (_, 1) => candidate_team != own_team,
            _ if default_hostile => candidate_team != own_team,
            _ => true,
        }
    }

    /// Unified participant target filter matching shared by `StockBotWorld`, `BodyWorld`,
    /// and `EnemyWorld`.
    pub fn matches_participant_filter(
        self_entity: u32,
        own_team: Option<u8>,
        candidate_entity: u32,
        candidate_team: Option<u8>,
        filter: &Json,
        flags: Option<u64>,
    ) -> bool {
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let relation = match (team_mode, hostile_flag) {
            (1, 0) => 1u64,
            (2, _) | (_, 1) => 2u64,
            _ => 0u64,
        };
        let team_ok = match relation {
            1 => candidate_team == own_team,
            2 => candidate_entity != self_entity && candidate_team != own_team,
            _ => true,
        };
        if !team_ok {
            return false;
        }
        let any_mask = filter.get("m_84065FD1").and_then(Json::as_u64).unwrap_or(0);
        let all_mask = filter.get("m_1E14CCA8").and_then(Json::as_u64).unwrap_or(0);
        let exclude_mask = filter.get("m_4EA686DB").and_then(Json::as_u64).unwrap_or(0);
        if (any_mask | all_mask | exclude_mask) == 0 {
            return true;
        }
        let flags = flags.unwrap_or(0);
        (any_mask == 0 || any_mask == 0x3fff_ffff || (flags & any_mask) != 0)
            && (flags & all_mask) == all_mask
            && (flags & exclude_mask) == 0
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
        assert_eq!(
            EntityScriptHost::resolve_total_health(host.body, 200.0, 0, |_| None),
            HealthQuery::Unbound
        );
        assert_eq!(
            EntityScriptHost::resolve_total_health(host.body, 200.0, host.body, |_| None),
            HealthQuery::Present(200.0)
        );
        assert_eq!(
            EntityScriptHost::resolve_total_health(host.body, 200.0, 42, |_| Some(125.0)),
            HealthQuery::Present(125.0)
        );
        assert_eq!(
            EntityScriptHost::resolve_body_scale(&Value::Integer(1), false),
            Some(1.0)
        );
        assert_eq!(
            EntityScriptHost::encode_body_filter_flags(1, true),
            1 | (0x0080_0000 << 1) | 0x10
        );
        let fwd = EntityScriptHost::packed_yaw_forward(0x4000);
        assert!((fwd[0] - 1.0).abs() < 1e-6 && fwd[2].abs() < 1e-6);
        assert_eq!(
            EntityScriptHost::forward_body_angle([0.0, 0.0, 1.0], BodyAngle::Yaw),
            AngleQuery::Present(0.0)
        );
        let hostile_filter = serde_json::json!({ "m_89831602": 1 });
        assert!(EntityScriptHost::matches_team_filter(
            Some(0),
            Some(1),
            &hostile_filter,
            false
        ));
        assert!(!EntityScriptHost::matches_team_filter(
            Some(0),
            Some(0),
            &hostile_filter,
            false
        ));
    }
}
