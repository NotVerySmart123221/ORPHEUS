//! Moving projectile actors addressed by a second activation of the firing ability.

use crate::{
    game_clock::TICK_PERIOD,
    script_graph::{GraphStore, asset_guid, graph_asset_index},
};

use super::RoomSimulation;

/// Native projectile termination notification. The receiving graph supplies
/// health/status effects, targets and its own post-impact cleanup.
#[allow(dead_code)]
pub(super) const PROJECTILE_TERMINATED: u64 = 0x0240_0000_0000_059d;

#[allow(dead_code)]
pub(super) fn has_termination_script(graphs: &GraphStore, definition: u64) -> bool {
    graphs
        .persistent_projectile(definition)
        .is_some_and(|body| {
            body.graphs
                .iter()
                .filter_map(|binding| graphs.graph(binding.graph?))
                .any(|graph| {
                    graph.nodes.iter().any(|node| {
                        node.class == "STUStatescriptEntryGameMessage"
                            && node
                                .field("m_gameMessage.m_gameMessage")
                                .and_then(asset_guid)
                                == Some(PROJECTILE_TERMINATED)
                    })
                })
        })
}

#[allow(dead_code)]
pub(super) struct FlightPull {
    pub(super) activate: u64,
    pub(super) radius: f64,
    pub(super) speed: f64,
    pub(super) delay: u32,
    pub(super) move_timeout: u32,
    pub(super) requested: bool,
    pub(super) since: Option<u32>,
    pub(super) targets: Vec<u32>,
}

impl FlightPull {
    #[allow(dead_code)]
    pub(super) fn from_definition(graphs: &GraphStore, definition: u64) -> Option<Self> {
        let binding = graphs.persistent_projectile(definition)?;
        binding
            .graphs
            .iter()
            .filter_map(|b| graphs.graph(b.graph?))
            .find_map(|graph| {
                let (entry, tracker) = graph.nodes.iter().find_map(|entry| {
                    if entry.class != "STUStatescriptEntryGameMessage" {
                        return None;
                    }
                    entry
                        .links("m_outPlug")
                        .filter(|(_, plug)| *plug == "m_F198FD3A")
                        .filter_map(|(pos, _)| graph.node(pos?))
                        .find(|n| n.class == "STUStatescriptStateTrackTargets")
                        .map(|n| (entry, n))
                })?;
                let (play, speed, timeout) = graph.nodes.iter().find_map(|n| {
                    if n.class != "STUStatescriptActionPlayScript" {
                        return None;
                    }
                    let recipient = graphs.graph(graph_asset_index(asset_guid(
                        n.field("m_script.m_graph")?,
                    )?)?)?;
                    let movement = recipient
                        .nodes
                        .iter()
                        .find(|m| m.class == "STUStatescriptStateMoveTo")?;
                    let lifetime = recipient.nodes.iter().find(|node| {
                        node.class == "STUStatescriptStateWait"
                            && node
                                .links("m_subgraphPlug")
                                .any(|(pos, _)| pos == Some(movement.pos))
                    })?;
                    Some((
                        n,
                        movement.field("m_speed.m_value")?.as_f64()?,
                        lifetime.field("m_timeout.m_value")?.as_f64()?,
                    ))
                })?;
                let wait = play
                    .links("m_outPlug")
                    .filter_map(|(pos, _)| graph.node(pos?))
                    .find(|n| n.class == "STUStatescriptStateWait")?;
                let seconds = wait.field("m_timeout.m_value")?.as_f64()?;
                let radius = tracker.field("m_radius.m_value")?.as_f64()?;
                if [seconds, timeout, radius, speed]
                    .iter()
                    .any(|value| !value.is_finite() || *value < 0.0)
                    || radius == 0.0
                    || speed == 0.0
                {
                    return None;
                }
                Some(Self {
                    activate: asset_guid(entry.field("m_gameMessage.m_gameMessage")?)?,
                    radius,
                    speed,
                    delay: (seconds / TICK_PERIOD.as_secs_f64()).ceil() as u32,
                    move_timeout: (timeout / TICK_PERIOD.as_secs_f64()).ceil() as u32,
                    requested: false,
                    since: None,
                    targets: Vec::new(),
                })
            })
    }
}

impl RoomSimulation {
    /// Bind an emitted projectile entity ID into the shooter's authored output variable.
    #[allow(dead_code)]
    pub(super) fn bind_player_projectile_output(
        &mut self,
        source: u32,
        instance: u16,
        variable: crate::script_expr::Variable,
        wire: u32,
    ) -> bool {
        let Some(&entity) = self.actors_index().players_by_wire.get(&source) else {
            return false;
        };
        let Some(mut state) = self.world.get_mut::<super::PlayerBodyState>(entity) else {
            return false;
        };
        state
            .runtime
            .as_mut()
            .is_some_and(|runtime| runtime.bind_projectile_output(instance, variable, wire))
    }
}
