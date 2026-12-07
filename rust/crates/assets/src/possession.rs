use std::collections::BTreeSet;

use serde_json::{Map, Value as Json};

fn dynamic_variable(value: Option<&Json>) -> Option<(bool, u64)> {
    let value = value?;
    if value.get("$")?.as_str()? != "STUConfigVarDynamic" {
        return None;
    }
    let id = value.get("m_identifier")?.as_u64().filter(|id| *id > 0)?;
    let scope = match value.get("m_60DB8F99") {
        None | Some(Json::Bool(false)) => false,
        Some(Json::Bool(true)) => true,
        Some(Json::Number(n)) if n.as_u64() == Some(0) => false,
        Some(Json::Number(n)) if n.as_u64() == Some(1) => true,
        _ => return None,
    };
    Some((scope, id))
}

fn declared_flag(flag: Option<&Json>) -> bool {
    let Some(flag) = flag
        .and_then(Json::as_object)
        .filter(|flag| !flag.is_empty())
    else {
        return false;
    };
    match flag.get("$").and_then(Json::as_str) {
        Some("STUConfigVarBool" | "STUConfigVarInt") => flag
            .get("m_value")
            .is_some_and(|v| v == &Json::Bool(true) || v.as_i64() == Some(1)),
        _ => true,
    }
}

pub(crate) fn possessable_entities<'a>(
    graphs: impl Iterator<Item = &'a Json>,
    bodies: Option<&Map<String, Json>>,
    processed: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut result: BTreeSet<String> = BTreeSet::new();
    let mut donor = BTreeSet::new();
    for graph in graphs {
        let Some(nodes) = graph.get("nodes").and_then(Json::as_array) else {
            continue;
        };
        let has_possession = nodes
            .iter()
            .any(|node| node.get("class").and_then(Json::as_str) == Some("STU_CA861E44"));
        let targets: BTreeSet<_> = nodes
            .iter()
            .filter(|node| node.get("class").and_then(Json::as_str) == Some("STU_CA861E44"))
            .filter_map(|node| {
                dynamic_variable(node.get("fields").and_then(|f| f.get("m_C98661CF")))
            })
            .collect();
        for node in nodes {
            let class = node.get("class").and_then(Json::as_str);
            if !matches!(class, Some("STU_B6E3C77D" | "STUStatescriptStatePet")) {
                continue;
            }
            let Some(fields) = node.get("fields") else {
                continue;
            };
            let Some(asset) = fields.get("m_entityDefinition") else {
                continue;
            };
            let Some(guid) = asset.get("m_entityDef").and_then(Json::as_str) else {
                continue;
            };
            if has_possession
                && class == Some("STU_B6E3C77D")
                && guid.starts_with("0x0400")
                && bodies.is_none_or(|b| !b.contains_key(guid))
                && !result.iter().any(|key| key.eq_ignore_ascii_case(guid))
                && !processed.iter().any(|key| key.eq_ignore_ascii_case(guid))
            {
                result.insert(guid.to_owned());
            }
            let declared = ["m_E5312022", "m_B36D0FDD"]
                .iter()
                .any(|key| declared_flag(fields.get(*key)));
            let linked = dynamic_variable(fields.get("m_B3019338"))
                .is_some_and(|output| targets.contains(&output));
            if !(declared || linked)
                || asset.get("$").and_then(Json::as_str) != Some("STU_8556841E")
                || guid.len() != 18
                || !guid.starts_with("0x0400")
                || !guid.as_bytes()[6..].iter().all(u8::is_ascii_hexdigit)
            {
                continue;
            }
            let normalized = format!("0x{}", guid[2..].to_ascii_uppercase());
            donor.insert(normalized);
        }
    }
    for guid in donor {
        if bodies.is_some_and(|b| b.keys().any(|key| key.eq_ignore_ascii_case(&guid)))
            || result.iter().any(|key| key.eq_ignore_ascii_case(&guid))
            || processed.iter().any(|key| key.eq_ignore_ascii_case(&guid))
        {
            continue;
        }
        result.insert(guid);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dynamic(id: u64, scope: Json) -> Json {
        json!({
            "$": "STUConfigVarDynamic",
            "m_identifier": id,
            "m_60DB8F99": scope,
        })
    }

    fn entity_def(guid: &str) -> Json {
        json!({
            "$": "STU_8556841E",
            "m_entityDef": guid,
        })
    }

    #[test]
    fn possession_flag_selects_create_and_state_pet_without_possession_state() {
        let create_guid = "0x040000000000AAAA";
        let state_pet_guid = "0x040000000000CCCC";
        let graphs = [json!({
            "index": 1,
            "nodes": [
                {
                    "class": "STU_B6E3C77D",
                    "fields": {
                        "m_entityDefinition": entity_def("0x040000000000aaaa"),
                        "m_E5312022": {"$": "STUConfigVarBool", "m_value": 1},
                    },
                },
                {
                    "class": "STU_B6E3C77D",
                    "fields": {
                        "m_entityDefinition": entity_def(create_guid),
                        "m_E5312022": {"$": "STUConfigVarBool", "m_value": true},
                    },
                },
                {
                    "class": "STU_B6E3C77D",
                    "fields": {
                        "m_entityDefinition": entity_def("0x040000000000BBBB"),
                        "m_E5312022": {"$": "STUConfigVarBool", "m_value": 0},
                    },
                },
                {
                    "class": "STUStatescriptStatePet",
                    "fields": {
                        "m_entityDefinition": entity_def(state_pet_guid),
                        "m_B36D0FDD": {"$": "STUConfigVarInt", "m_value": 1},
                    },
                },
                {
                    "class": "STUStatescriptStatePet",
                    "fields": {
                        "m_entityDefinition": entity_def("0x040000000000DDDD"),
                        "m_E5312022": {"$": "STUConfigVarBool", "m_value": false},
                    },
                },
            ],
        })];

        let mut bodies = Map::new();
        bodies.insert("0x040000000000cccc".into(), json!({}));

        let without_bodies = possessable_entities(graphs.iter(), None, &BTreeSet::new());
        assert_eq!(
            without_bodies,
            BTreeSet::from([create_guid.to_owned(), state_pet_guid.to_owned()])
        );

        let with_bodies = possessable_entities(graphs.iter(), Some(&bodies), &BTreeSet::new());
        assert_eq!(with_bodies, BTreeSet::from([create_guid.to_owned()]));
    }

    #[test]
    fn later_possession_follows_exact_creation_output_and_scope() {
        let linked_pet = "0x040000000000039C";
        let graphs = [json!({
            "index": 0x232,
            "nodes": [
                {
                    "class": "STUStatescriptStatePet",
                    "fields": {
                        "m_entityDefinition": entity_def("0x040000000000039c"),
                        "m_B3019338": dynamic(38, json!(0)),
                    },
                },
                {
                    "class": "STUStatescriptStatePet",
                    "fields": {
                        "m_entityDefinition": entity_def("0x040000000000AAAA"),
                        "m_B3019338": dynamic(39, json!(0)),
                    },
                },
                {
                    "class": "STUStatescriptStatePet",
                    "fields": {
                        "m_entityDefinition": entity_def("0x040000000000BBBB"),
                        "m_B3019338": dynamic(38, json!(1)),
                    },
                },
                {
                    "class": "STU_CA861E44",
                    "fields": {
                        "m_C98661CF": dynamic(38, json!(false)),
                    },
                },
            ],
        })];

        let found = possessable_entities(graphs.iter(), None, &BTreeSet::new());
        assert_eq!(found, BTreeSet::from([linked_pet.to_owned()]));
    }

    #[test]
    fn unresolved_expression_does_not_select_state_pet_but_legacy_create_stays_compatible() {
        let legacy_create = "0x0400000000001111";
        for target in [
            json!(null),
            json!({}),
            json!({"$": "STUConfigVarDynamic", "m_identifier": 0}),
            json!({"$": "STUConfigVarDynamic", "m_identifier": 38, "m_60DB8F99": 1.0}),
            json!({"$": "STU_919FD47C", "m_expression": {}}),
        ] {
            let graphs = [json!({
                "nodes": [
                    {
                        "class": "STUStatescriptStatePet",
                        "fields": {
                            "m_entityDefinition": entity_def("0x0400000000002222"),
                            "m_B3019338": dynamic(38, json!(0)),
                        },
                    },
                    {
                        "class": "STU_B6E3C77D",
                        "fields": {
                            "m_entityDefinition": entity_def(legacy_create),
                            "m_B3019338": dynamic(38, json!(0)),
                        },
                    },
                    {
                        "class": "STU_CA861E44",
                        "fields": {"m_C98661CF": target},
                    },
                ],
            })];

            let found = possessable_entities(graphs.iter(), None, &BTreeSet::new());
            assert_eq!(found, BTreeSet::from([legacy_create.to_owned()]));
        }
    }

    #[test]
    fn case_insensitive_dedup_skips_already_processed_entities_in_both_branches() {
        let processed = BTreeSet::from(["0x040000000000ABCD".to_owned()]);
        let graphs = [json!({
            "nodes": [
                {
                    "class": "STU_B6E3C77D",
                    "fields": {
                        "m_entityDefinition": entity_def("0x040000000000abcd"),
                        "m_E5312022": {"$": "STUConfigVarBool", "m_value": true},
                    },
                },
                {
                    "class": "STU_CA861E44",
                    "fields": {"m_C98661CF": dynamic(12, json!(true))},
                },
            ],
        })];

        let found = possessable_entities(graphs.iter(), None, &processed);
        assert!(found.is_empty());
    }
}
