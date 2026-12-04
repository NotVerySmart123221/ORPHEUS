use super::*;

pub(in crate::script_init) fn is_message_recipient_set(target: &Json) -> bool {
    field(target, "$").as_str() == Some("STU_9B213168")
}

pub(in crate::script_init) fn is_projected_self_message(
    graph: &Graph,
    node: &Node,
    state: u16,
) -> bool {
    let target = field(&node.fields, "m_target");
    let notification = field(&node.fields, "m_67FD6A60");
    node.is_networked()
        && node.is_state()
        && !node.is_action()
        && node.state == Some(state)
        && usize::try_from(node.remote)
            .ok()
            .and_then(|slot| graph.remote_node(slot))
            .is_some_and(|remote| remote.pos == node.pos)
        && node.literal_game_message_id().is_some()
        && script_expr::native_shape(target, "STU_9B213168", Some("m_targets"))
        && script_expr::native_shape(field(target, "m_targets"), "STU_B5A0CAF0", None)
        && (notification.as_u64() == Some(1) || notification.as_bool() == Some(true))
        && field(&node.fields, "m_targets").is_null()
        && field(&node.fields, "m_priority").is_null()
        && !configured(node, "m_AED90719")
        && node.valid_message_parameters(usize::MAX)
}

pub(in crate::script_init) fn persistent_message(graph: u32, node: &Node) -> Option<u64> {
    let message = node
        .field("m_gameMessage.m_gameMessage")
        .and_then(asset_guid)?;
    let fields = &node.fields;
    let target = field(fields, "m_target");
    if (graph, node.pos, message) == (0x0cc7, 39, RESULT_SUMMARY)
        || (graph, node.pos, message) == (0x0cc7, 82, RESULT_SUMMARY)
    {
        return (is_message_recipient_set(target)
            && script_expr::native_shape(field(target, "m_targets"), "STU_A3DEF368", None)
            && field(fields, "m_67FD6A60").as_u64() == Some(1)
            && field(fields, "m_priority").is_null())
        .then_some(message);
    }
    if (graph, node.pos, message) == (0x0cbc, 122, 0x0240_0000_0000_0744) {
        // The self-targeted receiver at 0D24:2 is client-only.
        return (is_message_recipient_set(target)
            && script_expr::native_shape(field(target, "m_targets"), "STU_B5A0CAF0", None)
            && field(fields, "m_67FD6A60").as_u64() == Some(1)
            && field(fields, "m_params").is_null()
            && field(fields, "m_priority").is_null())
        .then_some(message);
    }
    let notify = match (graph, node.pos, message) {
        (0x0c8c, 17 | 126, 0x0240_0000_0000_0694) | (0x0c8c, 83, 0x0240_0000_0000_06a8)
            if field(fields, "m_params").is_null() =>
        {
            1
        }
        (0x0c8c, 18, POST_MATCH_PHASE) => 1,
        (0x180a, 7, POST_MATCH_SIGNAL) if field(fields, "m_params").is_null() => 1,
        (0x0ce0, 15, BOSS_PAUSE) | (0x0c8c, 76 | 92, BOSS_PAUSE)
            if field(fields, "m_params").is_null() =>
        {
            1
        }
        (0x0ced, 9, 0x0240_0000_0000_0721) if field(fields, "m_params").is_null() => 1,
        (0x0ce0, 21, BOSS_CAMERA) => {
            let [focus, bone] = array_field(fields, "m_params") else {
                return None;
            };
            if message_parameter_id(focus) != 8
                || !script_expr::native_shape(field(focus, "m_value"), "STU_B5A0CAF0", None)
                || message_parameter_id(bone) != 0x3b6
                || !matches!(script_expr::dynamic(field(bone, "m_value")), Ok(Some(variable)) if variable.id == 8695)
            {
                return None;
            }
            0
        }
        _ => return None,
    };
    (field(target, "$").as_str() == Some("STU_1D719351")
        && field(target, "m_111E4A0E").as_u64() == Some(0)
        && field(target, "m_1199BFE0").as_u64() == Some(notify)
        && field(target, "m_6A8DB059").as_u64() == Some(1)
        && field(fields, "m_67FD6A60").as_u64() == Some(notify)
        && field(fields, "m_priority").is_null())
    .then_some(message)
}

pub(in crate::script_init) fn living_body_array_shape(node: &Node) -> bool {
    let filter = field(&node.fields, "m_filter");
    filter.get("$").and_then(Json::as_str) == Some("STUConfigVarFilter")
        && filter.get("m_84065FD1").and_then(Json::as_u64) == Some(0x3fff_ffff)
        && filter.get("m_4EA686DB").and_then(Json::as_u64) == Some(0x10)
        && filter.as_object().is_some_and(|fields| {
            fields.iter().all(|(name, value)| {
                matches!(name.as_str(), "$" | "m_84065FD1" | "m_4EA686DB")
                    || value.is_null()
                    || value.as_u64() == Some(0)
            })
        })
        && !configured(node, "m_17A88AEF")
        && !configured(node, "m_C485751C")
        && is_unlinked_plug(&node.fields, "m_A70DB860", "STUStatescriptOutputPlug")
        && matches!(
            script_expr::dynamic(field(&node.fields, "m_F2805C84")),
            Ok(Some(target)) if target.id != 0
        )
}

/// Whether the field is a plug of the given class with an empty link list.
pub(in crate::script_init) fn is_unlinked_plug(fields: &Json, name: &str, class: &str) -> bool {
    field(fields, name).as_object().is_some_and(|plug| {
        plug.len() == 2
            && plug.get("$").and_then(Json::as_str) == Some(class)
            && plug
                .get("links")
                .and_then(Json::as_array)
                .is_some_and(Vec::is_empty)
    })
}

/// The authored build 104319 shape of an action without a payload: the node
/// header with no remote sync variables and two unlinked plugs. Every
/// `STU_E9694EFD` node in the target build has exactly this shape.
pub(in crate::script_init) fn is_bare_header_action(node: &Node) -> bool {
    const FIELDS: [&str; 8] = [
        "m_2BBEEAB8",
        "m_8BF03679",
        "m_A2287776",
        "m_ADEB6E05",
        "m_AED90719",
        "m_BF5B22B7",
        "m_inPlug",
        "m_outPlug",
    ];
    let header = |name, value| field(&node.fields, name).as_u64() == Some(value);
    node.state.is_none()
        && node.remote < 0
        && !node.server_only
        && node.fields.as_object().is_some_and(|fields| {
            fields.len() == FIELDS.len() && FIELDS.iter().all(|name| fields.contains_key(*name))
        })
        && header("m_2BBEEAB8", 0)
        && header("m_ADEB6E05", 1)
        && header("m_A2287776", 0)
        && header("m_AED90719", 0)
        && field(&node.fields, "m_8BF03679").is_null()
        && field(&node.fields, "m_BF5B22B7").is_null()
        && is_unlinked_plug(&node.fields, "m_inPlug", "STUStatescriptInputPlug")
        && is_unlinked_plug(&node.fields, "m_outPlug", "STUStatescriptOutputPlug")
}

pub(in crate::script_init) fn is_horizontal_velocity_clamp(node: &Node) -> bool {
    let [row] = array_field(&node.fields, "m_BC5E91CF") else {
        return false;
    };
    is_local_velocity_action(node)
        && field(row, "$").as_str() == Some("STU_20E18047")
        && script_expr::native_fields(
            row,
            &["m_A9561CA0", "m_priority", "m_8AD739CE", "m_8213EB22"],
        )
        && field(row, "m_A9561CA0").as_u64() == Some(1)
        && field(row, "m_priority").is_null()
        && !field(row, "m_8AD739CE").is_null()
        && !field(row, "m_8213EB22").is_null()
}

pub(in crate::script_init) fn is_vertical_velocity_impulse(node: &Node) -> bool {
    let [reset, impulse] = array_field(&node.fields, "m_BC5E91CF") else {
        return false;
    };
    let is_row = |row: &Json, class: &str, selector: &str, index| {
        field(row, "$").as_str() == Some(class)
            && script_expr::native_fields(row, &[selector, "m_priority", "m_9B7A63EA"])
            && field(row, selector).as_u64() == Some(index)
            && field(row, "m_priority").is_null()
            && !field(row, "m_9B7A63EA").is_null()
    };
    is_local_velocity_action(node)
        && node.runs_on_server()
        && is_row(reset, "STU_9AF0FA80", "m_A9561CA0", 2)
        && is_row(impulse, "STU_4635C5E2", "m_CFEC5F76", 1)
}

pub(in crate::script_init) fn is_local_velocity_action(node: &Node) -> bool {
    let fields = &node.fields;
    node.state.is_none()
        && node.remote == -1
        && node.is_action()
        && !node.is_state()
        && script_expr::native_fields(
            fields,
            &[
                "m_BF5B22B7",
                "m_8BF03679",
                "m_A2287776",
                "m_AED90719",
                "m_2BBEEAB8",
                "m_ADEB6E05",
                "m_BC5E91CF",
                "m_inPlug",
                "m_outPlug",
            ],
        )
        && field(fields, "m_BF5B22B7").is_null()
        && field(fields, "m_8BF03679").is_null()
        && ["m_A2287776", "m_AED90719"].iter().all(|name| {
            let value = field(fields, name);
            matches!(value, Json::Null | Json::Bool(false)) || value.as_u64() == Some(0)
        })
}

// These authored placements resolve to the PC base State.
pub(in crate::script_init) fn encounter_base_state_shape(graph: u32, node: &Node) -> Option<bool> {
    let placement = (graph, node.pos);
    let allowed = match node.class.as_str() {
        "STU_87621906" => placement == (0x0033, 30),
        "STU_0DB9E66B" => matches!(
            placement,
            (0x006b, 38) | (0x0079, 42) | (0x01c9, 65) | (0x224e, 25)
        ),
        "STU_200B27C5" => matches!(
            placement,
            (0x0aaa, 2) | (0x0bc6, 9) | (0x0cb5, 2) | (0x0cd2, 24 | 52) | (0x185d, 2 | 41 | 49)
        ),
        "STU_AF1A4047" => matches!(
            placement,
            (0x0aaa, 3) | (0x0bc6, 12) | (0x0cd2, 37) | (0x185d, 46)
        ),
        "STU_55F72184" => matches!(
            placement,
            (0x0aaa, 4) | (0x0bc6, 8) | (0x0cb5, 10) | (0x0cd2, 22 | 31) | (0x185d, 8 | 39)
        ),
        "STU_E834E718" => matches!(
            placement,
            (0x0aaa, 5) | (0x0bc6, 7) | (0x0cb5, 3) | (0x0cd2, 23 | 30) | (0x185d, 3 | 40)
        ),
        "STU_632B74B9" => matches!(
            placement,
            (0x0aaa, 10) | (0x0bc6, 6) | (0x0cb5, 16) | (0x0cd2, 18 | 53) | (0x185d, 23 | 35)
        ),
        "STU_D3CDCF04" => matches!(placement, (0x0aaa, 17 | 24) | (0x0cd2, 44 | 49)),
        "STU_D52B9026" => matches!(
            placement,
            (0x0aaa, 28) | (0x0bc6, 27) | (0x0cb5, 12) | (0x0cd2, 21) | (0x185d, 15 | 38)
        ),
        "STU_724DFBC6" => matches!(
            placement,
            (0x0aaa, 30)
                | (0x0bc6, 28)
                | (0x0cb5, 19 | 31)
                | (0x0cd2, 17 | 27 | 29 | 51)
                | (0x185d, 24 | 34)
        ),
        "STU_93088159" => matches!(
            placement,
            (0x0aaa, 33) | (0x0cba, 28) | (0x185d, 53) | (0x0ce0, 6 | 40) | (0x0d03, 8 | 10)
        ),
        "STU_E0D2F3AA" => matches!(placement, (0x0bc6, 14 | 25) | (0x0cd2, 38) | (0x185d, 31)),
        "STU_B17E88C9" => matches!(
            placement,
            (0x0cb5, 15) | (0x0cd2, 19 | 26) | (0x185d, 22 | 36)
        ),
        "STU_4531992F" => placement == (0x0cb5, 20),
        "STU_F4BBA185" => placement == (0x185d, 47),
        "STU_14611C1B" => matches!(placement, (0x0ce0, 42 | 43) | (0x0d03, 15 | 16)),
        _ => return None,
    };
    Some(!node.server_only && allowed)
}

pub(in crate::script_init) fn is_client_subgraph_controller(graph: &Graph, node: &Node) -> bool {
    // The controller is replicated, but its specialized branch starts on the client.
    const BRANCH: &str = "m_5B10D01F";
    let plug = field(&node.fields, BRANCH);
    node.is_networked()
        && field(plug, "$").as_str() == Some("STU_904BFCEC")
        && array_field(plug, "links").len() == 1
        && node
            .links(BRANCH)
            .next()
            .and_then(|(position, _)| graph.node(position?))
            .is_some_and(|target| target.client_only && !target.server_only)
}

pub(in crate::script_init) fn is_owner_movement_sampler(node: &Node) -> bool {
    node.is_networked()
        && node.remote == -1
        && [
            "m_entity",
            "m_A10CC74B",
            "m_0B1AA8CA",
            "m_4F8F2F3F",
            "m_8BF03679",
            "m_BF5B22B7",
        ]
        .iter()
        .all(|name| field(&node.fields, name).is_null())
        && MOVEMENT_BOOLEAN_OUTPUTS
            .iter()
            .all(|name| script_expr::lvalue(field(&node.fields, name)).is_ok())
}

pub(in crate::script_init) fn is_networked_for_code_synced(node: &Node) -> bool {
    node.is_networked()
        && node.remote >= 0
        && field(&node.fields, "m_DC897C87").as_u64() == Some(1)
        && field(&node.fields, "m_598E32D5").as_u64() == Some(0)
        && field(&node.fields, "m_0582B0E4").as_u64() == Some(0)
        && field(&node.fields, "m_0B1AA8CA").is_null()
        && field(&node.fields, "m_values")
            .as_array()
            .is_some_and(|values| {
                !values.is_empty()
                    && values.iter().all(|value| {
                        field(value, "$").as_str() == Some("STUStatescriptForCodeValue")
                            && field(field(value, "m_value"), "$").as_str().is_some()
                    })
            })
}

pub(in crate::script_init) fn is_base_health_pool(node: &Node) -> bool {
    let config = |name| field(&node.fields, name);
    let is_owner = |value| script_expr::native_shape(value, "STU_B5A0CAF0", None);
    let flag = |name, expected| {
        let value = config(name);
        script_expr::native_shape(value, "STUConfigVarBool", Some("m_value"))
            && match field(value, "m_value") {
                Json::Bool(flag) => *flag == expected,
                Json::Number(flag) => flag.as_u64() == Some(u64::from(expected)),
                _ => false,
            }
    };
    let source = config("m_69A20070");
    node.is_networked()
        && [
            "m_7BE02F89",
            "m_C99FAFDD",
            "m_FF79E783",
            "m_AF1104D0",
            "m_BFA825EA",
        ]
        .into_iter()
        .all(|name| config(name).is_null())
        && pool_kind(config("m_7E8B666C")).is_some()
        && is_owner(config("m_FA3ECC43"))
        && script_expr::native_shape(source, "STU_FEDD683C", Some("m_entity"))
        && is_owner(field(source, "m_entity"))
        && flag("m_4895B8B6", true)
        && flag("m_64839023", false)
        && flag("m_0E8A5C8E", false)
        && (config("m_CEAB19E8").is_null()
            || matches!(script_expr::lvalue(config("m_CEAB19E8")), Ok(Some(_))))
}

pub(in crate::script_init) fn named_temporary_shield(node: &Node, raw: u16) -> Option<u64> {
    let config = |name| field(&node.fields, name);
    let flag = |name, enabled| {
        let value = config(name);
        script_expr::native_shape(value, "STUConfigVarBool", Some("m_value"))
            && (field(value, "m_value").as_bool() == Some(enabled)
                || field(value, "m_value").as_u64() == Some(u64::from(enabled)))
    };
    let source = config("m_69A20070");
    if !node.is_networked()
        || node.state != Some(raw)
        || !node.is_state()
        || node.is_action()
        || pool_kind(config("m_7E8B666C")) != Some(PoolKind::Shields)
        || !flag("m_0E8A5C8E", true)
        || !flag("m_64839023", false)
        || !is_self_target(node, "m_FA3ECC43")
        || !script_expr::native_shape(source, "STU_FEDD683C", Some("m_entity"))
        || !script_expr::native_shape(field(source, "m_entity"), "STU_B5A0CAF0", None)
        || ![
            "m_BCFDD2E9",
            "m_4895B8B6",
            "m_FF79E783",
            "m_AF1104D0",
            "m_BFA825EA",
        ]
        .into_iter()
        .all(|name| config(name).is_null())
        || !["m_CEAB19E8", "m_C99FAFDD"].into_iter().all(|name| {
            config(name).is_null()
                || matches!(
                    script_expr::lvalue(config(name)),
                    Ok(Some(Variable {
                        scope: Scope::Instance,
                        ..
                    }))
                )
        })
        || !node.fields.as_object()?.iter().all(|(name, value)| {
            value.is_null()
                || matches!(
                    name.as_str(),
                    "m_FA3ECC43"
                        | "m_69A20070"
                        | "m_7E8B666C"
                        | "m_7BE02F89"
                        | "m_0E8A5C8E"
                        | "m_64839023"
                        | "m_amount"
                        | "m_CEAB19E8"
                        | "m_C99FAFDD"
                        | "m_A2287776"
                        | "m_AED90719"
                        | "m_2BBEEAB8"
                        | "m_ADEB6E05"
                        | "m_8BF03679"
                        | "m_BF5B22B7"
                        | "m_F198FD3A"
                        | "m_beginPlug"
                        | "m_onBeginPlug"
                        | "m_onEndPlug"
                        | "m_onAbortPlug"
                        | "m_onFinishedPlug"
                        | "m_subgraphPlug"
                )
        })
    {
        return None;
    }
    script_expr::named_shield_identifier(config("m_7BE02F89"))
}

pub(in crate::script_init) fn is_wave_health_pool(node: &Node) -> bool {
    let config = |name| field(&node.fields, name);
    let amount = config("m_amount");
    let source = field(amount, "m_814F8EC3");
    let pool_source = config("m_69A20070");
    matches!(node.pos, 1 | 4 | 5 | 26 | 43 | 113)
        && node.is_networked()
        && pool_kind(config("m_7E8B666C")) == Some(PoolKind::Health)
        && script_expr::native_shape(pool_source, "STU_FEDD683C", Some("m_entity"))
        && script_expr::native_shape(field(pool_source, "m_entity"), "STU_B5A0CAF0", None)
        && ["m_64839023", "m_0E8A5C8E"].into_iter().all(|name| {
            let value = config(name);
            script_expr::native_shape(value, "STUConfigVarBool", Some("m_value"))
                && (matches!(field(value, "m_value"), Json::Bool(false))
                    || field(value, "m_value").as_u64() == Some(0))
        })
        && [
            "m_7BE02F89",
            "m_BCFDD2E9",
            "m_4895B8B6",
            "m_CEAB19E8",
            "m_C99FAFDD",
            "m_FF79E783",
            "m_AF1104D0",
            "m_BFA825EA",
        ]
        .into_iter()
        .all(|name| config(name).is_null())
        && field(amount, "$").as_str() == Some("STU_4BD39CFD")
        && script_expr::native_fields(amount, &["m_814F8EC3", "m_index"])
        && script_expr::dynamic(field(amount, "m_index"))
            == Ok(Some(Variable {
                scope: Scope::Instance,
                id: 9948,
            }))
        && script_expr::native_shape(source, "STU_06610EBC", Some("m_configVars"))
        && array_field(source, "m_configVars").len() == 4
        && array_field(source, "m_configVars").iter().all(|value| {
            script_expr::native_shape(value, "STUConfigVarInt", Some("m_value"))
                && field(value, "m_value").as_u64().is_some()
        })
}

pub(in crate::script_init) fn pool_kind(value: &Json) -> Option<PoolKind> {
    match value.as_u64()? {
        0 => Some(PoolKind::Health),
        1 => Some(PoolKind::Armour),
        2 => Some(PoolKind::Shields),
        _ => None,
    }
}

pub(in crate::script_init) fn pool_number(value: Value) -> Option<f64> {
    match value {
        Value::Float(amount) => Some(amount),
        Value::Integer(amount) => Some(amount as f64),
        _ => None,
    }
}

pub(in crate::script_init) fn ability_is_stacked(node: &Node) -> bool {
    !field(&node.fields, "m_out_StackVar").is_null() && !field(&node.fields, "m_5E561E77").is_null()
}

pub(in crate::script_init) fn configured(node: &Node, name: &str) -> bool {
    match field(&node.fields, name) {
        Json::Null | Json::Bool(false) => false,
        Json::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        Json::String(value) => !value.is_empty(),
        Json::Array(value) => !value.is_empty(),
        Json::Object(value) => !value.is_empty(),
        Json::Bool(true) => true,
    }
}

pub(in crate::script_init) fn field<'a>(fields: &'a Json, name: &str) -> &'a Json {
    fields.get(name).unwrap_or(&Json::Null)
}

pub(in crate::script_init) fn array_field<'a>(fields: &'a Json, name: &str) -> &'a [Json] {
    field(fields, name).as_array().map_or(&[], Vec::as_slice)
}

pub(in crate::script_init) fn raw_indices(values: &[Json]) -> impl Iterator<Item = u16> + '_ {
    values
        .iter()
        .filter_map(|value| u16::try_from(value.as_u64()?).ok())
}

pub(in crate::script_init) fn case_path(case: Option<usize>) -> String {
    case.map_or_else(
        || "m_A5EF385D".into(),
        |index| format!("m_05706D1C[{index}]"),
    )
}

pub(in crate::script_init) fn branch_path(branch: bool) -> &'static str {
    if branch {
        "m_trueSubgraphPlug"
    } else {
        "m_falseSubgraphPlug"
    }
}

pub(in crate::script_init) fn array_insertion_index(mut value: &Value) -> i32 {
    while let Value::Array(items) = value {
        let Some(first) = items.first() else {
            return -1;
        };
        value = first;
    }
    match value {
        Value::Null => 0,
        Value::Bool(value) => i32::from(*value),
        Value::Integer(value) => *value as i32,
        Value::Float(value) => {
            let value = *value as f32;
            let rounded = (if value < 0.0 {
                value - 0.5
            } else {
                value + 0.5
            })
            .trunc();
            if rounded.is_finite() && (-2147483648.0..2147483648.0).contains(&f64::from(rounded)) {
                rounded as i32
            } else {
                i32::MIN
            }
        }
        _ => -1,
    }
}

pub(in crate::script_init) fn same(a: &Value, b: &Value) -> bool {
    a == b || matches!((a, b), (Value::Float(a), Value::Float(b)) if a.is_nan() && b.is_nan())
}

pub(in crate::script_init) fn source_key(instance: u16, variable: Variable) -> VarKey {
    match variable.scope {
        Scope::Instance => VarKey::Instance(instance, variable.id),
        Scope::Entity => VarKey::Entity(variable.id),
    }
}

pub(in crate::script_init) fn stored(snapshot: &Snapshot, key: VarKey) -> Value {
    match key {
        VarKey::Entity(id) => snapshot.variables.get(&id),
        VarKey::Instance(instance, id) => snapshot
            .instances
            .get(&instance)
            .and_then(|instance| instance.variables.get(&id)),
    }
    .cloned()
    .unwrap_or(Value::Null)
}

pub(in crate::script_init) fn shot_delay(ordinal: u32, rate: f64) -> u64 {
    ((f64::from(ordinal) / rate) as f32 * 1000.0).round() as u64
}

pub(in crate::script_init) fn chase_value(value: &Value) -> Value {
    match value {
        Value::Vector(_) => value.clone(),
        _ => Value::Float(script_expr::to_float(value)),
    }
}

pub(in crate::script_init) fn chase_vector(value: Value) -> [f64; 3] {
    match value {
        Value::Vector(vector) => vector,
        _ => [script_expr::to_float(&value), 0.0, 0.0],
    }
}

pub(in crate::script_init) fn chase_lerp(current: Value, destination: Value, share: f64) -> Value {
    let interpolate = |from: f64, to: f64| f64::from((from + (to - from) * share) as f32);
    if let (Value::Float(current), Value::Float(destination)) = (&current, &destination) {
        return Value::Float(interpolate(*current, *destination));
    }
    let current = chase_vector(current);
    let destination = chase_vector(destination);
    Value::Vector(std::array::from_fn(|axis| {
        interpolate(current[axis], destination[axis])
    }))
}

pub(in crate::script_init) fn chase_step(
    current: Value,
    destination: Value,
    step: f64,
) -> (Value, bool) {
    if let (Value::Float(current), Value::Float(destination)) = (&current, &destination) {
        let delta = f64::from((*destination - *current) as f32);
        return if delta.abs() <= step {
            (Value::Float(*destination), true)
        } else {
            let next = *current + if delta > 0.0 { step } else { -step };
            (Value::Float(f64::from(next as f32)), false)
        };
    }
    let current = chase_vector(current);
    let destination = chase_vector(destination);
    let delta: [f64; 3] =
        std::array::from_fn(|axis| f64::from((destination[axis] - current[axis]) as f32));
    let length = f64::from((delta.iter().map(|value| value * value).sum::<f64>().sqrt()) as f32);
    if length <= step {
        (Value::Vector(destination), true)
    } else {
        let next = std::array::from_fn(|axis| {
            f64::from((current[axis] + delta[axis] * step / length) as f32)
        });
        (Value::Vector(next), false)
    }
}

pub(in crate::script_init) fn is_parent_owned_timed_graph(node: &Node) -> bool {
    field(&node.fields, "m_ED97A97C").is_null() && is_parent_owned_graph(node)
}

pub(in crate::script_init) fn parent_owned_graph_duration(node: &Node) -> Option<&Json> {
    if node.class != "STU_54FEB21C" {
        return None;
    }
    let duration = field(&node.fields, "m_ED97A97C");
    (duration.get("$").and_then(Json::as_str) == Some("STUConfigVarFloat")
        && duration
            .get("m_value")
            .and_then(Json::as_f64)
            .is_some_and(f64::is_finite)
        && is_parent_owned_graph(node))
    .then_some(duration)
}

pub(in crate::script_init) fn is_parent_owned_graph(node: &Node) -> bool {
    let has_no_finish_operand = ["m_7C8AD485", "m_C7A42E2A", "m_F8CE386A", "m_C46403A5"]
        .iter()
        .all(|name| field(&node.fields, name).is_null());
    let alternate = field(&node.fields, "m_E5790891");
    let has_no_alternate = alternate.is_null()
        || (alternate.is_object()
            && matches!(
                alternate.get("$").and_then(Json::as_str),
                Some("Plug" | "STUStatescriptOutputPlug" | "STU_904BFCEC")
            )
            && alternate.as_object().is_some_and(|fields| {
                fields
                    .keys()
                    .all(|name| matches!(name.as_str(), "$" | "links" | "m_FF3DAF1E"))
            })
            && alternate
                .get("links")
                .is_some_and(|value| value.as_array().is_some_and(Vec::is_empty))
            && alternate.get("m_FF3DAF1E").is_none_or(|value| {
                value.is_null() || value.as_array().is_some_and(Vec::is_empty)
            }));
    has_no_finish_operand && has_no_alternate
}
