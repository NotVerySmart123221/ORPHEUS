use super::*;

const INSTANCE: u16 = 1;
const GRAPH: u32 = 931;
const POINT: u32 = 55;
const VALID: u32 = 56;
const BRANCH: u32 = 47;
const PROBE: u32 = 57;
const MARK: u32 = 48;

struct PlacementWorld {
    landing: LandingSelection,
}

impl World for PlacementWorld {
    fn position(&mut self, _: u32) -> Option<[f64; 3]> {
        Some([1.0, 0.0, 4.0])
    }

    fn entity_variable(&mut self, _: u32, _: u32) -> Option<Value> {
        None
    }

    fn admits_generic_player_runtime(&self, _: Site) -> bool {
        true
    }

    fn select_landing(&mut self, _: Site) -> LandingSelection {
        self.landing
    }
}

fn fixture() -> GraphStore {
    let nodes = vec![
        node(
            0,
            "STU_4C96470A",
            Some(0),
            json!({
                "m_B02B1FD7": null,
                "m_A6BB0869": null,
                "m_30710B76": var(POINT, false),
                "m_C3240FFC": var(VALID, false),
                "m_F6955E81": plug(&[(1, "m_inPlug")], &[]),
                "m_425337C6": plug(&[(2, "m_inPlug")], &[]),
            }),
        ),
        node(
            1,
            "STUStatescriptActionSetVar",
            None,
            json!({"m_out_Var": var(BRANCH, false), "m_value": 1}),
        ),
        node(
            2,
            "STUStatescriptActionSetVar",
            None,
            json!({"m_out_Var": var(BRANCH, false), "m_value": 2}),
        ),
        node(
            3,
            "STUStatescriptStateBooleanSwitch",
            Some(1),
            json!({
                "m_condition": {"$": "STUConfigVarBool", "m_EE729DCB": 0, "m_value": true},
                "m_onTruePlug": plug(&[(4, "m_inPlug")], &[]),
            }),
        ),
        node(
            4,
            "STUStatescriptActionSetVar",
            None,
            json!({
                "m_out_Var": var(MARK, false),
                "m_value": 0,
                "m_outPlug": plug(&[(0, "m_6647ED22")], &[]),
            }),
        ),
        node(
            5,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage": {"m_gameMessage": "0x0240000000000BFE"},
                "m_outPlug": plug(&[(6, "m_inPlug")], &[]),
            }),
        ),
        node(
            6,
            "STUStatescriptActionSetVar",
            None,
            json!({"m_out_Var": var(PROBE, false), "m_value": true}),
        ),
    ];
    store(vec![graph(GRAPH, nodes, json!([0, 3]), json!([5]))])
}

fn confirm_with(landing: LandingSelection) -> crate::script_init::Snapshot {
    let graphs = Arc::new(fixture());
    let mut world = PlacementWorld { landing };
    let mut component = Component::start(
        Arc::clone(&graphs),
        4242,
        Variables::new(),
        vec![Root::listener(INSTANCE, GRAPH, None)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    component.begin_state(INSTANCE, 0, &mut world).unwrap();
    component.begin_state(INSTANCE, 1, &mut world).unwrap();
    // The queued probe message is delivered by an event pump run; the
    // already-confirmed selector ignores a second confirm input.
    component.run_now(&mut world).unwrap();
    component.snapshot().unwrap().clone()
}

#[test]
fn placement_confirm_input_routes_the_valid_branch_and_reports_the_probe_message() {
    let snapshot = confirm_with(LandingSelection::Point([9.0, 0.5, 7.0]));
    assert!(
        snapshot.diagnostics.is_empty(),
        "{:?}",
        snapshot.diagnostics
    );
    let instance = &snapshot.instances[&INSTANCE];
    assert!(matches!(
        instance.states[&0].kind,
        StateKind::PlacementSelector {
            confirmed: true,
            ..
        }
    ));
    assert_eq!(instance.variables.get(&BRANCH), Some(&Value::Integer(1)));
    assert_eq!(
        instance.variables.get(&POINT),
        Some(&Value::Vector([9.0, 0.5, 7.0]))
    );
    assert_eq!(instance.variables.get(&VALID), Some(&Value::Bool(true)));
    assert_eq!(instance.variables.get(&PROBE), Some(&Value::Bool(true)));
}

#[test]
fn placement_confirm_input_routes_the_invalid_branch_for_an_unavailable_landing() {
    let snapshot = confirm_with(LandingSelection::Invalid);
    assert!(
        snapshot.diagnostics.is_empty(),
        "{:?}",
        snapshot.diagnostics
    );
    let instance = &snapshot.instances[&INSTANCE];
    assert!(matches!(
        instance.states[&0].kind,
        StateKind::PlacementSelector {
            confirmed: false,
            ..
        }
    ));
    assert_eq!(instance.variables.get(&BRANCH), Some(&Value::Integer(2)));
    assert_eq!(instance.variables.get(&VALID), Some(&Value::Bool(false)));
    assert!(instance.variables.get(&PROBE).is_none());
}
