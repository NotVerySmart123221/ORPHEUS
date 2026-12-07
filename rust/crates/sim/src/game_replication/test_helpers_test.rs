//! Cross-crate test observation helpers for `orpheus` integration tests.

use std::{collections::BTreeMap, sync::Arc};

use serde_json::{Value as Json, json};

use super::{BodyId, Delivery, Record, WorldDelivery};
use crate::{
    game_combat::PlayerBodyState,
    game_egress::DeliveryReport,
    script_expr::{Scope, Variable, dynamic, truthy},
    script_graph::Graph,
    script_wire::Value as ScriptValue,
    world::{ComponentValue, Operation, POOLS},
};

pub fn body_script_receipts(
    receipt: &DeliveryReport<Arc<Record>>,
    body: BodyId,
) -> Vec<(u32, bool, u32)> {
    receipt
        .packets
        .iter()
        .flat_map(|packet| {
            packet
                .records
                .iter()
                .filter_map(move |record| match record.delivery {
                    Delivery::BodyScript { id, last, .. } if id == body => {
                        Some((packet.sequence, packet.arrived, last))
                    }
                    _ => None,
                })
        })
        .collect()
}

pub fn script_receipts(receipt: &DeliveryReport<Arc<Record>>, owner_body: u32) -> [u32; 2] {
    let mut counts = [0; 2];
    for packet in receipt.packets.iter().filter(|p| p.arrived) {
        for r in &packet.records {
            if let Delivery::BodyScript { id, delta, .. } = r.delivery {
                if id.entity == owner_body {
                    counts[usize::from(delta)] += 1;
                }
            }
        }
    }
    counts
}

pub fn selected(
    receipt: &DeliveryReport<Arc<Record>>,
    names: &BTreeMap<u32, String>,
) -> Vec<Vec<Json>> {
    let mut groups = Vec::new();
    for packet in &receipt.packets {
        assert!(
            packet.arrived,
            "the comparison schedule requires acknowledged deliveries"
        );
        let mut group = Vec::new();
        for r in &packet.records {
            let Some(actor) = names.get(&r.update.entity) else {
                continue;
            };
            if let Delivery::BodyScript {
                rifle_ammo_written: Some(ammo),
                ..
            } = r.delivery
            {
                group.push(json!(["owner", "ammo", actor, ammo]));
            }
            match &r.update.operation {
                Some(Operation::Create(_)) => group.push(json!(["owner", "create", actor, null])),
                Some(Operation::Destroy) => group.push(json!(["owner", "retire", actor, null])),
                Some(Operation::Update(parts)) if matches!(r.delivery, Delivery::Health { .. }) => {
                    for part in parts.iter().filter(|c| c.index == 51) {
                        let mut plain = [0.0_f64; 3];
                        let mut over = [0.0_f64; 3];
                        for (index, field) in part.fields.iter().enumerate() {
                            let Some(field) = field else { continue };
                            let ComponentValue::Blob20(data) = field else {
                                panic!("unexpected health field")
                            };
                            if u32::from_le_bytes(data[..4].try_into().unwrap()) == 0 {
                                continue;
                            }
                            let pools = if data[17] != 0 && data[18] == 0 {
                                &mut plain
                            } else {
                                &mut over
                            };
                            pools[index / POOLS] +=
                                f64::from(f32::from_le_bytes(data[8..12].try_into().unwrap()));
                        }
                        let current =
                            plain.into_iter().sum::<f64>() + over.into_iter().sum::<f64>();
                        assert!(current.is_finite());
                        group.push(json!([
                            "owner",
                            "health",
                            actor,
                            format!("{:016x}", current.to_bits())
                        ]));
                    }
                }
                _ => {}
            }
        }
        if !group.is_empty() {
            groups.push(group);
        }
    }
    groups
}

fn declared_reload_flag(graph: &Graph) -> bool {
    let reload = Variable {
        scope: Scope::Instance,
        id: 51,
    };
    let Some(switch) = graph
        .node(2)
        .filter(|n| n.class == "STUStatescriptStateBooleanSwitch")
    else {
        return false;
    };
    let Some(write) = graph
        .node(5)
        .filter(|n| n.class == "STUStatescriptActionSetVar")
    else {
        return false;
    };
    let reads = switch
        .fields
        .pointer("/m_condition/m_expression/m_dynamicVars")
        .and_then(serde_json::Value::as_array);
    reads.is_some_and(|vars| vars.iter().any(|v| dynamic(v) == Ok(Some(reload))))
        && write
            .fields
            .get("m_out_Var")
            .is_some_and(|v| dynamic(v) == Ok(Some(reload)))
}

pub fn rifle_state(body: &PlayerBodyState) -> (i64, Option<bool>) {
    let snapshot = body.runtime.as_ref().unwrap().snapshot().unwrap();
    assert!(snapshot.initialization_complete());
    let mut rifles = snapshot
        .instances
        .iter()
        .filter(|(_, instance)| instance.graph == 0x0254 && instance.parent.is_none());
    let (&id, rifle) = rifles.next().expect("stock Soldier rifle root");
    assert!(rifles.next().is_none(), "ambiguous stock rifle root");
    let value = |key| {
        snapshot
            .resolved_bindings
            .get(&(id, key))
            .or_else(|| rifle.variables.get(&key))
    };
    let Some(ScriptValue::Integer(ammo)) = value(53) else {
        panic!("stock rifle has no integer magazine value");
    };
    let graph = body
        .runtime
        .as_ref()
        .unwrap()
        .encoder()
        .graphs
        .graph(rifle.graph)
        .unwrap();
    let reload = if declared_reload_flag(graph)
        && snapshot.bindings.get(&(id, 51)).is_none_or(Vec::is_empty)
    {
        match rifle.variables.get(&51).unwrap_or(&ScriptValue::Null) {
            v @ (ScriptValue::Null | ScriptValue::Bool(_)) => Some(truthy(v)),
            _ => None,
        }
    } else {
        None
    };
    (*ammo, reload)
}

pub fn processed(world: &WorldDelivery) -> Option<u32> {
    world.input.processed
}

pub fn controller_acked(world: &WorldDelivery) -> bool {
    world.identity_ready(world.owner()) && world.controller.delivered() != 0
}

pub fn possession_acked(world: &WorldDelivery) -> bool {
    world.bound.is_some() && world.bound == world.active_body_id()
}

pub fn body_script_frame(world: &WorldDelivery) -> Option<u32> {
    world.body_script.as_ref().map(|script| script.frame)
}
