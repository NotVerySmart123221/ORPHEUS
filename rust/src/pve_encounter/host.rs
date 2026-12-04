//! Generic data-driven encounter host helpers and ECS components.

use crate::{
    script_expr::EngineSetting, script_graph::GraphStore,
    script_init::Component as ScriptComponent, script_wire::Value,
};

/// Default automatic corpse cleanup grace period (ms) for bodies whose authored
/// StateScript graphs do not register their own corpse-retirement handler.
pub(crate) const DEFAULT_CORPSE_GRACE_MS: u64 = 8000;

/// Data-driven ECS component controlling post-death corpse retirement for any
/// AI/PvE body without hardcoding unit or hero GUIDs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, bevy_ecs::component::Component)]
pub(crate) struct CorpseLifecycleComponent {
    /// `Some(ms)` when the host retires the corpse after `ms` milliseconds;
    /// `None` when the body's own StateScript graphs author corpse retirement.
    pub(crate) grace_ms: Option<u64>,
}

impl CorpseLifecycleComponent {
    pub(crate) const fn with_grace(grace_ms: u64) -> Self {
        Self {
            grace_ms: Some(grace_ms),
        }
    }

    pub(crate) const fn script_owned() -> Self {
        Self { grace_ms: None }
    }

    /// Derive corpse retirement policy structurally from an AI/PvE body's mounted
    /// StateScript graphs (zero unit/hero GUID hardcoding).
    ///
    /// Playable hero bodies spawned as mode bosses and NPCs whose graphs author
    /// their own body-death retirement use `script_owned()`; ordinary NPC units
    /// without an authored death-retirement handler receive `DEFAULT_CORPSE_GRACE_MS`.
    pub(crate) fn from_enemy(
        graphs: &GraphStore,
        body_def: u64,
        body_comp: &ScriptComponent,
        ctrl_comp: &ScriptComponent,
    ) -> Self {
        if graphs.bodies().contains_key(&body_def) {
            return Self::script_owned();
        }
        let has_authored_retirement = [body_comp, ctrl_comp]
            .into_iter()
            .filter_map(|c| c.snapshot())
            .flat_map(|s| s.instances.values())
            .any(|inst| graph_authors_corpse_retirement(graphs, inst.graph));
        if has_authored_retirement {
            Self::script_owned()
        } else {
            Self::with_grace(DEFAULT_CORPSE_GRACE_MS)
        }
    }

    /// True once the body has been dead for at least `grace_ms`.
    pub(crate) fn due(self, death_frame: Option<u32>, frame: u32) -> bool {
        let Some(grace_ms) = self.grace_ms else {
            return false;
        };
        death_frame
            .and_then(|death| frame.checked_sub(death))
            .is_some_and(|elapsed| u64::from(elapsed) * crate::script_runtime::FRAME_MS >= grace_ms)
    }
}

fn graph_authors_corpse_retirement(graphs: &GraphStore, graph_id: u32) -> bool {
    let Some(graph) = graphs.graph(graph_id) else {
        return false;
    };
    const BODY_DEATH_MESSAGE: u64 = 0x0240_0000_0000_003e;
    let has_death_handler = graph.nodes.iter().any(|node| {
        node.class == "STUStatescriptEntryGameMessage"
            && node
                .fields
                .get("m_gameMessage")
                .and_then(|msg| msg.get("m_gameMessage"))
                .and_then(serde_json::Value::as_str)
                .and_then(crate::accounts::parse_guid)
                == Some(BODY_DEATH_MESSAGE)
    });
    let has_retire_node = graph.nodes.iter().any(|node| {
        matches!(
            node.class.as_str(),
            "STU_5D1A2B26" | "STU_EE3B5B63" | "STUStatescriptActionDestroyEntity" | "STU_9028E035"
        )
    });
    has_death_handler && has_retire_node
}

/// Legacy test-only shim kept exclusively for the `statescript.charge.v1`
/// shared contract fixture; production code uses `CorpseLifecycleComponent`.
#[cfg(test)]
pub(crate) fn common_corpse_due(hero: u64, death_frame: Option<u32>, frame: u32) -> bool {
    let lifecycle = if matches!(hero, 0x02e0_0000_0000_0175 | 0x02e0_0000_0000_0177) {
        CorpseLifecycleComponent::with_grace(DEFAULT_CORPSE_GRACE_MS)
    } else {
        CorpseLifecycleComponent::script_owned()
    };
    lifecycle.due(death_frame, frame)
}

/// C1CF60's evidenced ordinary two-team branch. Other team layouts remain
/// unavailable; the first team bit and spectator exclusion are independent.
pub(crate) fn ordinary_hostility(source: u64, target: u64) -> Option<bool> {
    let team = |flags: u64| {
        let bits = (flags >> 23) & 31;
        (bits != 0).then(|| bits.trailing_zeros())
    };
    let (left, right) = (team(source)?, team(target)?);
    if left > 1 || right > 1 {
        return None;
    }
    Some(left != right && (source | target) & (1 << 28) == 0)
}

/// The table exists on this host. Unknown keys retain the evaluator's destination.
pub(crate) fn engine_setting(key: u32) -> EngineSetting {
    match key {
        0x0fe1_e03e => EngineSetting::Present(Value::Bool(false)),
        0xe1c1_e402 => EngineSetting::Present(Value::Integer(128)),
        0x6ce2_9bab => EngineSetting::Present(Value::Float(1.0)),
        _ => EngineSetting::Missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corpse_lifecycle_component_enforces_grace_window_without_guid_checks() {
        let auto = CorpseLifecycleComponent::with_grace(8000);
        assert!(!auto.due(None, 1000));
        assert!(!auto.due(Some(100), 599));
        assert!(auto.due(Some(100), 600));

        let scripted = CorpseLifecycleComponent::script_owned();
        assert!(!scripted.due(Some(100), 10_000));
    }

    #[test]
    fn captured_engine_table_keeps_types_and_distinguishes_unknown_keys() {
        assert_eq!(
            engine_setting(0x0fe1_e03e),
            EngineSetting::Present(Value::Bool(false))
        );
        assert_eq!(
            engine_setting(0xe1c1_e402),
            EngineSetting::Present(Value::Integer(128))
        );
        assert_eq!(
            engine_setting(0x6ce2_9bab),
            EngineSetting::Present(Value::Float(1.0))
        );
        assert_eq!(engine_setting(0xd645_f578), EngineSetting::Missing);
        assert_eq!(engine_setting(0), EngineSetting::Missing);
    }
}
