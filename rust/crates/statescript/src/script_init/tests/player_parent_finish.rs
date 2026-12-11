use super::*;

struct GenericPlayerWorld;

impl World for GenericPlayerWorld {
    fn entity_variable(&mut self, _entity: u32, _id: u32) -> Option<Value> {
        None
    }

    fn position(&mut self, _entity: u32) -> Option<[f64; 3]> {
        None
    }

    fn admits_generic_player_runtime(&self, _site: Site) -> bool {
        true
    }
}

#[test]
fn player_parent_finishes_only_with_an_authored_continuation() {
    let contract: Json = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../fixtures/behavior/script-player-parent-finish-v1.json"
    )))
    .unwrap();
    assert_eq!(contract["evidence"], "synthetic-rust");
    for placement in contract["placements"].as_array().unwrap() {
        let graph_index = placement[0].as_u64().unwrap() as u32;
        let position = placement[1].as_u64().unwrap() as u16;
        for case in contract["cases"].as_array().unwrap() {
            let mut fields = json!({"m_0B1AA8CA": {"item": 1}});
            if let Some(path) = case["continuation"].as_str() {
                fields[path] = plug(&[(position + 1, "m_inPlug")], &[]);
            }
            let nodes = vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({
                        "m_outPlug": plug(&[(1, "m_beginPlug")], &[])
                    }),
                ),
                node(
                    1,
                    "STUStatescriptState",
                    Some(0),
                    json!({
                        "m_subgraphPlug": plug(&[(position, "m_beginPlug")], &[1])
                    }),
                ),
                node(position, "STU_54FEB21C", Some(1), fields),
                node(
                    position + 1,
                    "STUStatescriptActionSetVar",
                    None,
                    json!({
                        "m_out_Var": var(9101, true), "m_value": true
                    }),
                ),
            ];
            let mut data = graph(graph_index, nodes, json!([1, position]), json!([0]));
            data["items"] = json!(position + 2);
            let mut component = Component::start(
                Arc::new(store(vec![data])),
                71,
                Variables::new(),
                vec![Root::new(1, graph_index)],
                0,
                &mut GenericPlayerWorld,
                MAX_INIT_WORK,
            )
            .unwrap();
            component.run_now(&mut GenericPlayerWorld).unwrap();
            let snapshot = component.snapshot().unwrap();
            assert!(
                snapshot.initialization_complete(),
                "{:?}",
                snapshot.diagnostics
            );
            assert_eq!(
                snapshot.instances[&1].states[&1].active,
                case["active"].as_bool().unwrap()
            );
            assert_eq!(
                snapshot.variables.get(&9101) == Some(&Value::Bool(true)),
                case["marker"].as_bool().unwrap()
            );
        }
    }
}
