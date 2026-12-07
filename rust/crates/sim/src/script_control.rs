//! Compatibility binding for the existing native timed projectile control.

use serde_json::Value as Json;

use crate::{
    script_expr::{self, Context, Scope, Variable},
    script_graph::{Graph, GraphStore, Node, asset_guid, graph_asset_index},
    script_init::{Component, PlayScript, Site},
    script_wire::Value,
};

pub(crate) const LEGACY_PROJECTILE_CONTROL: LegacyProjectileControl = LegacyProjectileControl {
    projectile_entity: 0x0400_0000_0000_037d,
    effect_marker: 0x04a0_0000_0000_0079,
    duration_variable: 0x0d80_0000_0000_00d7,
    hit_message: 0x0240_0000_0000_000f,
};

pub(crate) struct LegacyProjectileControl {
    projectile_entity: u64,
    effect_marker: u64,
    duration_variable: u64,
    hit_message: u64,
}

impl LegacyProjectileControl {
    pub(crate) fn matches_shot(&self, graphs: &GraphStore, graph: u32, node: u16) -> bool {
        graphs
            .graph(graph)
            .and_then(|g| g.node(node))
            .and_then(|n| n.field("m_projectileEntity.m_entityDef.m_entityDef"))
            .and_then(asset_guid)
            == Some(self.projectile_entity)
    }

    pub(crate) fn has_effect_marker(&self, value: &Value) -> bool {
        *value == Value::Asset(self.effect_marker)
    }

    pub(crate) fn matches_recipient_mode(&self, mode: u64) -> bool {
        crate::game_content::is_junkenstein_mode(mode)
    }

    fn find_wrapper<'a>(&self, graphs: &'a GraphStore) -> Option<(&'a Graph, Option<&'a Node>)> {
        let has_hit_entry = |graph: &Graph| {
            graph.nodes.iter().any(|node| {
                node.class == "STUStatescriptEntryGameMessage"
                    && node.game_message_id() == Some(self.hit_message)
            })
        };
        for require_hit_entry in [true, false] {
            for graph in graphs.graphs() {
                if require_hit_entry && !has_hit_entry(graph) {
                    continue;
                }
                for node in &graph.nodes {
                    let Some(rows) = node
                        .field("m_69F4B52C.m_6525E98B.m_1EB5A024")
                        .and_then(Json::as_array)
                    else {
                        continue;
                    };
                    if variable_row(rows, self.duration_variable).is_some() {
                        return Some((graph, Some(node)));
                    }
                }
            }
        }
        for graph in graphs.graphs() {
            for node in &graph.nodes {
                if node
                    .field("m_69F4B52C.m_6525E98B.m_1EB5A024")
                    .is_some_and(Json::is_array)
                {
                    return Some((graph, Some(node)));
                }
            }
        }
        graphs
            .find_graph(|graph| {
                graph.nodes.iter().any(|node| {
                    node.class == "STUStatescriptEntryGameMessage"
                        && node.game_message_id() == Some(self.hit_message)
                        && node.field("m_FF703F20.m_identifier").and_then(Json::as_u64) == Some(41)
                })
            })
            .map(|graph| (graph, None))
    }

    fn find_control_graph<'a>(&self, graphs: &'a GraphStore) -> Option<&'a Graph> {
        if let Some(control) = self
            .find_wrapper(graphs)
            .and_then(|(_, node)| node)
            .and_then(|node| {
                node.field("m_69F4B52C.m_6525E98B.m_graph")
                    .or_else(|| node.field("m_script.m_graph"))
            })
            .and_then(asset_guid)
            .and_then(graph_asset_index)
            .and_then(|index| graphs.graph(index))
        {
            return Some(control);
        }
        graphs.find_graph(|graph| {
            graph
                .fields
                .get("m_publicSchema")
                .and_then(|s| s.get("m_entries"))
                .is_some_and(Json::is_array)
                && graph.nodes.iter().any(|node| {
                    node.field("m_condition.m_expression.m_dynamicVars")
                        .is_some_and(Json::is_array)
                })
        })
    }

    fn wrapper_overrides<'a>(&self, graphs: &'a GraphStore) -> Option<&'a [Json]> {
        self.find_wrapper(graphs)?
            .1?
            .field("m_69F4B52C.m_6525E98B.m_1EB5A024")?
            .as_array()
            .map(Vec::as_slice)
    }

    pub(crate) fn duration<'a>(&self, graphs: &'a GraphStore) -> Option<&'a Json> {
        variable_row(self.wrapper_overrides(graphs)?, self.duration_variable)?.get("m_value")
    }

    pub(crate) fn entry_admits(
        &self,
        graphs: &GraphStore,
        mut entity_value: impl FnMut(Variable) -> Option<Value>,
    ) -> Result<bool, String> {
        struct Inputs(Vec<(Variable, Value)>);
        impl Context for Inputs {
            fn variable(&mut self, variable: Variable) -> Value {
                self.0
                    .iter()
                    .find(|(key, _)| *key == variable)
                    .map_or(Value::Null, |(_, value)| value.clone())
            }
        }

        let graph = self
            .find_control_graph(graphs)
            .ok_or("Flashbang effect graph unavailable")?;
        let condition = graph
            .nodes
            .iter()
            .find(|node| {
                node.class == "STUStatescriptEntryGameMessage"
                    && node.game_message_id() == Some(self.hit_message)
                    && node
                        .field("m_condition.m_expression.m_dynamicVars")
                        .is_some_and(Json::is_array)
            })
            .or_else(|| {
                graph.nodes.iter().find(|node| {
                    node.field("m_condition.m_expression.m_dynamicVars")
                        .is_some_and(Json::is_array)
                })
            })
            .and_then(|node| node.field("m_condition"))
            .ok_or("Flashbang entry predicate unavailable")?;
        let variables = condition
            .get("m_expression")
            .and_then(|value| value.get("m_dynamicVars"))
            .and_then(Json::as_array)
            .ok_or("Flashbang entry variables unavailable")?;
        let schema = graph
            .fields
            .get("m_publicSchema")
            .and_then(|value| value.get("m_entries"))
            .and_then(Json::as_array)
            .ok_or("Flashbang entry defaults unavailable")?;
        let overrides = self
            .wrapper_overrides(graphs)
            .ok_or("Flashbang wrapper overrides unavailable")?;

        let mut inputs = Inputs(Vec::new());
        for config in variables {
            let variable = script_expr::dynamic(config)
                .map_err(|error| error.to_string())?
                .ok_or("Flashbang entry variable unavailable")?;
            let value = match variable.scope {
                Scope::Entity => {
                    entity_value(variable).ok_or("Flashbang target component halted")?
                }
                Scope::Instance => {
                    let identifier = 0x0d80_0000_0000_0000 | u64::from(variable.id);
                    // This entry uses schema defaults. An override must not
                    // silently change the predicate evaluated by the host.
                    if variable_row(overrides, identifier).is_some() {
                        return Err("Flashbang entry override requires evaluation".into());
                    }
                    let default = variable_row(schema, identifier)
                        .and_then(|row| row.get("m_value"))
                        .ok_or("Flashbang entry default unavailable")?;
                    script_expr::evaluate(default, &mut inputs)
                        .map_err(|error| error.to_string())?
                }
            };
            inputs.0.push((variable, value));
        }
        script_expr::evaluate(condition, &mut inputs)
            .map(|value| script_expr::truthy(&value))
            .map_err(|error| error.to_string())
    }

    pub(crate) fn stack_admits(
        &self,
        body: &Component,
        graphs: &GraphStore,
    ) -> Result<bool, String> {
        let graph = self
            .find_control_graph(graphs)
            .ok_or("Flashbang control-stack predicate unavailable")?;
        let config = graph
            .nodes
            .iter()
            .filter_map(|node| node.field("m_condition"))
            .find(|config| config["$"] == "STU_3ACE35FB")
            .ok_or("Flashbang control-stack predicate unavailable")?;
        let variable = script_expr::dynamic(&config["m_E50CF556"])
            .map_err(|error| error.to_string())?
            .filter(|variable| variable.scope == Scope::Entity)
            .ok_or("Flashbang control-stack target unavailable")?;
        let priority = script_expr::stack_priority(&config["m_012B7AF7"])
            .map_err(|error| error.to_string())?;
        body.permits_entity_stack(variable.id, priority)
            .ok_or_else(|| "Flashbang target component halted".into())
    }

    pub(crate) fn exclusion_filter<'a>(&self, graphs: &'a GraphStore) -> Result<&'a Json, String> {
        let graph = self
            .find_control_graph(graphs)
            .ok_or("Flashbang exclusion filter unavailable")?;
        graph
            .nodes
            .iter()
            .filter_map(|node| node.field("m_condition.m_filter"))
            .find(|filter| filter["$"] == "STUConfigVarFilter" && !filter["m_8B2A4DF3"].is_null())
            .or_else(|| {
                graph
                    .nodes
                    .iter()
                    .filter_map(|node| node.field("m_condition.m_filter"))
                    .find(|filter| filter["$"] == "STUConfigVarFilter")
            })
            .ok_or_else(|| "Flashbang exclusion filter unavailable".into())
    }

    pub(crate) fn exclusions_admit(
        &self,
        filter: &Json,
        presence: impl FnMut(u64) -> Option<bool>,
    ) -> Result<bool, String> {
        if filter["$"] != "STUConfigVarFilter" {
            return Err("Flashbang exclusion filter unavailable".into());
        }
        // The host checks the independent tag clause. Actor category
        // initialization follows its existing script path.
        script_expr::excluded_tags_admit(&filter["m_8B2A4DF3"], presence)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "Flashbang target tags unavailable".into())
    }

    pub(crate) fn reaction(
        &self,
        graphs: &GraphStore,
        mode: u64,
        caller: Site,
    ) -> Option<(PlayScript, u64)> {
        if !self.matches_recipient_mode(mode)
            || !caller
                .node
                .is_some_and(|node| self.matches_shot(graphs, caller.graph, node))
        {
            return None;
        }
        let (wrapper, _) = self.find_wrapper(graphs)?;
        Some((
            PlayScript {
                policy: 2,
                overrides: vec![],
                graph: wrapper.index,
                source: caller.entity,
                parameters: vec![],
                auto_retire: false,
            },
            self.hit_message,
        ))
    }
}

fn variable_row(rows: &[Json], identifier: u64) -> Option<&Json> {
    rows.iter()
        .find(|row| row.get("m_0D09D2D9").and_then(asset_guid) == Some(identifier))
}
