use super::*;

struct Capture {
    creator: u32,
    controller: u32,
    unavailable: bool,
    spawns: Vec<PetSpawn>,
}

impl World for Capture {
    fn position(&mut self, _: u32) -> Option<[f64; 3]> {
        None
    }
    fn entity_variable(&mut self, _: u32, _: u32) -> Option<Value> {
        None
    }
    fn admits_generic_player_runtime(&self, site: Site) -> bool {
        site.entity == self.creator
    }
    fn creation_primary_possessor(&mut self, site: Site, entity: u32) -> Option<u32> {
        (!self.unavailable && site.entity == self.creator && entity == self.creator)
            .then_some(self.controller)
    }
    fn spawn_pet(&mut self, _: Site, spawn: PetSpawn) -> Option<u32> {
        self.spawns.push(spawn);
        Some(0xa001_8102)
    }
}

#[test]
fn authored_owner_is_captured_for_action_and_state() {
    let contract: Json = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../fixtures/behavior/pet-owner-capture-synthetic-v1.json"
    )))
    .unwrap();
    let creator = 0xa001_8001;
    let foreign = 0xa001_8201;
    let controller = 0xa001_8100;
    let primary = || json!({"$":"STU_DB742151", "m_entity":{"$":"STU_B5A0CAF0"}});
    for stateful in [false, true] {
        for case in contract["cases"].as_array().unwrap() {
            let config = match case["config"].as_str().unwrap() {
                "absent" => Json::Null,
                "variable" => var(971, false),
                "primary" => primary(),
                "wrapped" => {
                    json!({"$":"STU_06610EBC", "m_configVars":[primary(), {"$":"STUConfigVarInt", "m_value":-1}]})
                }
                other => panic!("unexpected config {other}"),
            };
            let value = match case["value"].as_str().unwrap() {
                "zero" => Value::Entity(0),
                "foreign" => Value::Entity(foreign),
                "array" => Value::Array(vec![
                    Value::Array(vec![Value::Entity(foreign)]),
                    Value::Entity(controller),
                ]),
                "empty" => Value::Array(vec![]),
                "invalid" => Value::Entity(u32::MAX),
                "integer" => Value::Integer(i64::from(foreign)),
                other => panic!("unexpected value {other}"),
            };
            let mut pet = node(
                5,
                if stateful {
                    "STUStatescriptStatePet"
                } else {
                    "STU_B6E3C77D"
                },
                stateful.then_some(0),
                json!({
                    "m_entityDefinition":{"$":"STU_8556841E", "m_entityDef":"0x0400000000007101"},
                    "m_D749D7D8":config, "m_B3019338":var(972, false)
                }),
            );
            pet["fields"]["m_ADEB6E05"] = json!(!stateful);
            let mut data = graph(
                0x5a17,
                vec![
                    node(
                        0,
                        "STUStatescriptEntry",
                        None,
                        json!({"m_outPlug":plug(&[(5, if stateful {"m_beginPlug"} else {"m_inPlug"})], &[])}),
                    ),
                    pet,
                ],
                if stateful { json!([5]) } else { json!([]) },
                json!([0]),
            );
            data["items"] = json!(6);
            let mut root = Root::new(7, 0x5a17);
            root.variables.insert(971, value);
            let mut host = Capture {
                creator,
                controller,
                unavailable: case["unavailable"].as_bool().unwrap_or(false),
                spawns: Vec::new(),
            };
            let component = Component::start(
                Arc::new(store(vec![data])),
                creator,
                Variables::new(),
                vec![root],
                0,
                &mut host,
                MAX_INIT_WORK,
            )
            .unwrap();
            let expected = case["spawn"].as_bool().unwrap();
            let label = case["name"].as_str().unwrap();
            assert_eq!(
                host.spawns.len(),
                usize::from(expected),
                "{label} state={stateful}"
            );
            if expected {
                assert_eq!(
                    host.spawns[0].pet_owner,
                    case["owner"].as_u64().map(|v| v as u32),
                    "{label} state={stateful}"
                );
                assert_eq!(
                    component.snapshot().unwrap().instances[&7]
                        .variables
                        .get(&972),
                    Some(&Value::Entity(0xa001_8102))
                );
            } else {
                assert!(
                    !component.snapshot().unwrap().instances[&7]
                        .variables
                        .contains_key(&972)
                );
            }
        }
    }
}
