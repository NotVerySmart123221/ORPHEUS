//! Authored `projectile_fields` derivation.
//!
//! Ports the reveal-style continuation profiles of donor
//! `scripts/runtime_projectile_fields.py` without its hardcoded definition
//! allowlist: every `persistent_projectiles` entry with exactly one graph
//! binding is scanned, and a profile is emitted only on a complete,
//! unambiguous match whose values pass the consumer-side catalog
//! validation. Travel profiles stay out of scope: their damage-graph,
//! status and variable anchors are not yet proven on authored 104319
//! data, so emitting them would be a guess.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// Consumer-side catalog bounds for a reveal profile
/// (`orpheus-statescript` `store/catalog.rs`).
const EFFECT_TYPE: u64 = 0x04A0;
const DURATION_MAX: f64 = 60.0;

/// Derive `projectile_fields` from the assembled bundle and attach the key
/// when at least one profile was emitted. An empty result leaves the bundle
/// unchanged: the consumer treats a missing key as an empty map.
pub(super) fn attach_projectile_fields(bundle: &mut Value) {
    let Some(object) = bundle.as_object_mut() else {
        return;
    };
    let profiles = reveal_profiles(object);
    if !profiles.is_empty() {
        object.insert("projectile_fields".into(), Value::Object(profiles));
    }
}

fn reveal_profiles(bundle: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(graphs) = graphs_by_index(bundle) else {
        return out;
    };
    let Some(definitions) = bundle
        .get("persistent_projectiles")
        .and_then(Value::as_object)
    else {
        return out;
    };
    for (guid, definition) in definitions {
        if let Some(profile) = reveal_profile(definition, &graphs) {
            out.insert(guid.clone(), profile);
        }
    }
    out
}

fn graphs_by_index(bundle: &Map<String, Value>) -> Option<BTreeMap<u64, &Value>> {
    let mut graphs = BTreeMap::new();
    for graph in bundle.get("graphs")?.as_array()? {
        let index = graph.get("index")?.as_u64()?;
        graphs.insert(index, graph);
    }
    Some(graphs)
}

fn reveal_profile(definition: &Value, graphs: &BTreeMap<u64, &Value>) -> Option<Value> {
    let bindings: Vec<_> = definition
        .get("graphs")?
        .as_array()?
        .iter()
        .filter(|binding| binding.get("graph").is_some_and(|graph| !graph.is_null()))
        .collect();
    if bindings.len() != 1 {
        return None;
    }
    let source = graphs.get(&bindings[0].get("graph")?.as_u64()?)?;
    let nodes = Nodes::new(source);
    let track = nodes.exactly_one("STUStatescriptStateTrackTargets")?;
    let status = nodes.exactly_one("STU_431F3FCC")?;
    let waits: Vec<_> = nodes
        .of_class("STUStatescriptStateWait")
        .into_iter()
        .filter(|node| {
            node.get("fields")
                .and_then(|fields| fields.get("m_timeout"))
                .and_then(|timeout| timeout.get("$"))
                .and_then(Value::as_str)
                == Some("STUConfigVarDynamic")
        })
        .collect();
    if waits.len() != 1 {
        return None;
    }
    let duration_var = variable_id(waits[0].get("fields")?.get("m_timeout")?)?;
    let radius_var = variable_id(track.get("fields")?.get("m_8862A75D")?)?;
    let duration = nodes.assigned(duration_var)?;
    let radius = nodes.assigned(radius_var)?;
    let effect = status
        .get("fields")?
        .get("m_A76A8CF6")?
        .get("m_A76A8CF6")
        .and_then(guid_value)?;
    if !(duration.is_finite() && duration > 0.0 && duration <= DURATION_MAX)
        || !(radius.is_finite() && radius > 0.0)
        || effect >> 48 != EFFECT_TYPE
    {
        return None;
    }
    Some(serde_json::json!({
        "kind": "reveal",
        "duration": duration,
        "radius": radius,
        "effect": effect,
    }))
}

/// Node accessor over one source graph.
struct Nodes<'a> {
    nodes: Vec<&'a Value>,
}

impl<'a> Nodes<'a> {
    fn new(graph: &'a Value) -> Self {
        Self {
            nodes: graph
                .get("nodes")
                .and_then(Value::as_array)
                .map(|nodes| nodes.iter().collect())
                .unwrap_or_default(),
        }
    }

    fn of_class(&self, class: &str) -> Vec<&'a Value> {
        self.nodes
            .iter()
            .copied()
            .filter(|node| node.get("class").and_then(Value::as_str) == Some(class))
            .collect()
    }

    fn exactly_one(&self, class: &str) -> Option<&'a Value> {
        let matches = self.of_class(class);
        if matches.len() == 1 {
            Some(matches[0])
        } else {
            None
        }
    }

    /// The literal assigned to `variable` by the unique matching
    /// `STUStatescriptActionSetVar` node, resolving `[6, 0, 0]` expression
    /// literals the way the donor helper does.
    fn assigned(&self, variable: u64) -> Option<f64> {
        let assignments: Vec<_> = self
            .of_class("STUStatescriptActionSetVar")
            .into_iter()
            .filter(|node| {
                node.get("fields")
                    .and_then(|fields| fields.get("m_out_Var"))
                    .and_then(|out| out.get("m_identifier"))
                    .and_then(Value::as_u64)
                    == Some(variable)
            })
            .collect();
        if assignments.len() != 1 {
            return None;
        }
        let fields = assignments[0].get("fields")?;
        if let Some(value) = fields.get("m_value") {
            return value.as_f64();
        }
        let expression = fields.get("m_expression")?;
        let opcodes = expression.get("m_opcodes").and_then(Value::as_array)?;
        if opcodes.len() == 3
            && opcodes[0].as_u64() == Some(6)
            && opcodes[1].as_u64() == Some(0)
            && opcodes[2].as_u64() == Some(0)
        {
            let operands = expression.get("m_D99EF254").and_then(Value::as_array)?;
            if operands.len() == 1 {
                return operands[0].as_f64();
            }
        }
        None
    }
}

fn variable_id(config: &Value) -> Option<u64> {
    config.get("m_identifier").and_then(Value::as_u64)
}

/// A status-effect GUID, stored as a hex string or number.
fn guid_value(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => {
            let digits = text.strip_prefix("0x").unwrap_or(text);
            u64::from_str_radix(digits, 16).ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn graph(index: u64, nodes: Value) -> Value {
        let nodes: Vec<Value> = nodes
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(position, mut node)| {
                let object = node.as_object_mut().expect("nodes are objects");
                for (key, value) in [
                    ("pos", json!(position)),
                    ("uid", json!(position)),
                    ("rid", json!(0)),
                    ("remote", json!(-1)),
                    ("state", Value::Null),
                    ("server_only", json!(false)),
                    ("client_only", json!(false)),
                ] {
                    object.entry(key).or_insert(value);
                }
                node
            })
            .collect();
        let count = nodes.len();
        json!({
            "index": index, "items": count, "nodes": nodes, "states": [], "entries": [],
            "remote": [], "sync_vars": [], "unknown_nodes": [], "fields": {},
            "containers": {},
            "header": {"m_nodesBitCount": 4, "m_statesBitCount": 4,
                "m_remoteSyncNodesBitCount": 4, "m_syncVarsBitCount": 4}
        })
    }

    fn reveal_nodes(effect: &str) -> Value {
        json!([
            {"class": "STUStatescriptStateTrackTargets",
             "fields": {"m_8862A75D": {"m_identifier": 71}}},
            {"class": "STU_431F3FCC",
             "fields": {"m_A76A8CF6": {"m_A76A8CF6": effect}}},
            {"class": "STUStatescriptStateWait",
             "fields": {"m_timeout": {"$": "STUConfigVarDynamic", "m_identifier": 215}}},
            {"class": "STUStatescriptActionSetVar",
             "fields": {"m_out_Var": {"m_identifier": 215}, "m_value": 6.0}},
            {"class": "STUStatescriptActionSetVar",
             "fields": {"m_out_Var": {"m_identifier": 71}, "m_value": 3.0}}
        ])
    }

    fn bundle(graphs: Value, definitions: Value) -> Value {
        json!({"version": 1, "bodies": {}, "graphs": graphs, "missing": [],
               "persistent_projectiles": definitions})
    }

    fn definition() -> Value {
        json!({"graphs": [binding()], "graph_refs": [], "components": []})
    }

    const GUID: &str = "0x0400000000000149";

    fn binding() -> Value {
        json!({"graph": 30, "m_75408640": 0})
    }

    fn attached(value: &Value) -> Value {
        let mut bundle = value.clone();
        attach_projectile_fields(&mut bundle);
        bundle
    }

    #[test]
    fn reveal_profile_derives_and_survives_the_consumer_roundtrip() {
        let bundle = attached(&bundle(
            json!([graph(30, reveal_nodes("0x04A0000000000040"))]),
            json!({GUID: definition()}),
        ));
        assert_eq!(
            bundle["projectile_fields"][GUID],
            json!({"kind": "reveal", "duration": 6.0, "radius": 3.0,
                   "effect": 0x04A0_0000_0000_0040_u64})
        );
        let store =
            orpheus_statescript::script_graph::GraphStore::from_json(bundle.to_string().as_bytes())
                .unwrap();
        let guid = u64::from_str_radix(&GUID[2..], 16).unwrap();
        assert!(matches!(
            store.projectile_field(guid),
            Some(orpheus_statescript::script_graph::ProjectileField::Reveal {
                duration: 6.0,
                radius: 3.0,
                effect: 0x04A0_0000_0000_0040,
            })
        ));
    }

    #[test]
    fn expression_literal_resolves_the_assigned_duration() {
        let nodes = json!([
            {"class": "STUStatescriptStateTrackTargets",
             "fields": {"m_8862A75D": {"m_identifier": 71}}},
            {"class": "STU_431F3FCC",
             "fields": {"m_A76A8CF6": {"m_A76A8CF6": "0x04A0000000000040"}}},
            {"class": "STUStatescriptStateWait",
             "fields": {"m_timeout": {"$": "STUConfigVarDynamic", "m_identifier": 215}}},
            {"class": "STUStatescriptActionSetVar",
             "fields": {"m_out_Var": {"m_identifier": 215},
                        "m_expression": {"m_opcodes": [6, 0, 0], "m_D99EF254": [8.0]}}},
            {"class": "STUStatescriptActionSetVar",
             "fields": {"m_out_Var": {"m_identifier": 71}, "m_value": 2.0}}
        ]);
        let bundle = attached(&bundle(
            json!([graph(30, nodes)]),
            json!({GUID: definition()}),
        ));
        assert_eq!(bundle["projectile_fields"][GUID]["duration"], json!(8.0));
    }

    #[test]
    fn ambiguous_or_incomplete_graphs_emit_no_profile() {
        let doubled = {
            let mut nodes = reveal_nodes("0x04A0000000000040")
                .as_array()
                .unwrap()
                .clone();
            nodes.push(nodes[0].clone());
            Value::Array(nodes)
        };
        for (graphs, definitions) in [
            (json!([graph(30, doubled)]), json!({GUID: definition()})),
            (
                json!([graph(30, reveal_nodes("0x04A0000000000040"))]),
                json!({GUID: {"graphs": [{"graph": 30}, {"graph": 31}]}}),
            ),
            (
                json!([graph(30, reveal_nodes("0x04A0000000000040"))]),
                json!({GUID: {"graphs": [{"graph": 404}]}}),
            ),
        ] {
            let bundle = attached(&bundle(graphs, definitions));
            assert!(
                bundle.get("projectile_fields").is_none(),
                "no profile may be emitted for an ambiguous or dangling definition"
            );
        }
    }

    #[test]
    fn unassigned_variable_emits_no_profile() {
        let mut nodes = reveal_nodes("0x04A0000000000040");
        nodes.as_array_mut().unwrap().remove(4);
        let bundle = attached(&bundle(
            json!([graph(30, nodes)]),
            json!({GUID: definition()}),
        ));
        assert!(bundle.get("projectile_fields").is_none());
    }

    #[test]
    fn invalid_values_emit_no_profile() {
        for effect in ["0x04A0000000000040", "0x0230000000000010"] {
            for duration in [6.0, 120.0, 0.0] {
                let mut nodes = reveal_nodes(effect);
                nodes.as_array_mut().unwrap()[3]["fields"]["m_value"] = json!(duration);
                let bundle = attached(&bundle(
                    json!([graph(30, nodes)]),
                    json!({GUID: definition()}),
                ));
                if effect == "0x04A0000000000040" && duration == 6.0 {
                    assert!(bundle["projectile_fields"][GUID].is_object());
                } else {
                    assert!(
                        bundle.get("projectile_fields").is_none(),
                        "effect {effect} duration {duration} must not pass validation"
                    );
                }
            }
        }
    }
}
