//! Enemy weapon projectile pattern extraction and message/tag accessors.

use super::*;

pub(super) type ShotConfigError = crate::script_expr::EvalError;

pub(super) fn damage_tags<'a>(
    direct: &'a Json,
    evaluate: &'a mut impl FnMut(&Json) -> Result<Value, ShotConfigError>,
) -> impl Iterator<Item = u64> + 'a {
    direct["m_modifyHealth"]["m_148F3152"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| match evaluate(&entry["m_EE3055BD"]).ok()? {
            Value::Asset(tag) => Some(tag),
            _ => None,
        })
}

pub(crate) fn projectile_pattern(
    fields: &Json,
    forward: [f64; 3],
    shot: &script_init::ShotEvent,
    position: u16,
    evaluate: &mut impl FnMut(&Json) -> Result<Value, ShotConfigError>,
) -> Option<ProjectilePattern> {
    projectile_pattern_with_critical(fields, forward, shot, position, 1.0, evaluate)
}

/// Conservative 104319 transition profile observed on a naturally expiring carrier.
/// The individual trigger meanings are not recovered. Additional non-null settings
/// remain unsupported; they must not turn another authored transition into expiry.
pub(crate) fn projectile_expiry_pattern(
    transition: &Json,
    forward: [f64; 3],
    shot: &script_init::ShotEvent,
    position: u16,
    default_critical: f64,
    evaluate: &mut impl FnMut(&Json) -> Result<Value, ShotConfigError>,
) -> Option<ProjectilePattern> {
    if !known_projectile_expiry_profile_104319(transition) {
        return None;
    }
    projectile_pattern_with_critical(
        &transition["m_volley"],
        forward,
        shot,
        position,
        default_critical,
        evaluate,
    )
}

fn known_projectile_expiry_profile_104319(transition: &Json) -> bool {
    let Some(fields) = transition.as_object() else {
        return false;
    };
    if transition["$"] != "STU_DB5FDC79" {
        return false;
    }
    let flag_literal = &transition["m_756187FA"];
    if flag_literal["$"] != "STUConfigVarBool"
        || !(flag_literal["m_value"].as_bool() == Some(true)
            || flag_literal["m_value"].as_i64() == Some(1))
    {
        return false;
    }
    for name in ["m_0E10C877", "m_774BACB7"] {
        let literal = &transition[name];
        if literal["$"] != "STUConfigVarInt" || literal["m_value"].as_i64() != Some(180) {
            return false;
        }
    }
    for name in ["m_756187FA", "m_0E10C877", "m_774BACB7"] {
        let literal = &transition[name];
        if !literal["m_EE729DCB"].is_null() && literal["m_EE729DCB"].as_i64() != Some(0) {
            return false;
        }
        if !literal.as_object().is_some_and(|members| {
            members.iter().all(|(key, value)| {
                matches!(key.as_str(), "$" | "m_value" | "m_EE729DCB") || value.is_null()
            })
        }) {
            return false;
        }
    }
    fields.iter().all(|(key, value)| {
        matches!(
            key.as_str(),
            "$" | "m_volley" | "m_756187FA" | "m_0E10C877" | "m_774BACB7"
        ) || value.is_null()
    })
}

pub(crate) fn projectile_pattern_with_critical(
    fields: &Json,
    forward: [f64; 3],
    shot: &script_init::ShotEvent,
    position: u16,
    default_critical: f64,
    evaluate: &mut impl FnMut(&Json) -> Result<Value, ShotConfigError>,
) -> Option<ProjectilePattern> {
    let ballistics =
        ProjectileBallistics::from_fields_with_critical(fields, default_critical, &mut *evaluate)
            .ok()??;
    let launch = &fields["m_5EC1EB38"];
    let directions = match launch["$"].as_str()? {
        "STU_613BDDB0" => crate::weapon_spread::authored_ring_directions(
            fields, forward, shot, position, evaluate,
        )?,
        "STU_239B571E" => vec![crate::projectile_flight::direct_projectile_direction(
            launch,
            forward,
            &mut *evaluate,
        )?],
        _ => return None,
    };
    Some(ProjectilePattern {
        forward,
        ballistics,
        gravity: authored_gravity(fields, &mut *evaluate).ok()?,
        directions,
        damage_tags: damage_tags(&fields["m_6396149F"], evaluate).collect(),
    })
}

impl EnemyScripts {
    pub(crate) fn take_defender_messages(&mut self) -> Vec<DefenderMessage> {
        std::mem::take(&mut self.control_records.defender_messages)
    }

    pub(crate) fn take_voice_requests(&mut self) -> Vec<VoiceRequest> {
        std::mem::take(&mut self.control_records.voice_requests)
    }

    pub(crate) fn take_boss_intro_starts(&mut self) -> Vec<Variables> {
        std::mem::take(&mut self.control_records.boss_intro_starts)
    }

    pub(crate) fn target_tags(
        &self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
    ) -> script_init::TargetTagSnapshot {
        self.target_tag_effects.snapshot(
            graphs
                .enemy_body(binding.pair.body)
                .and_then(|body| body.target_tags.as_ref()),
        )
    }

    pub(crate) fn body_has_target_tag(
        &self,
        graphs: &GraphStore,
        binding: &EnemyBinding,
        tag: u64,
    ) -> Option<bool> {
        body_has_target_tag(graphs, binding, &self.target_tag_effects, tag)
    }

    pub(crate) fn set_defenders(&mut self, defenders: Arc<[u32]>) {
        self.control_records.defenders = defenders;
    }

    pub(crate) fn take_sightings(&mut self) -> Vec<DefenderSighting> {
        std::mem::take(&mut self.control_records.sightings)
    }
}

pub(super) fn body_has_target_tag(
    graphs: &GraphStore,
    binding: &EnemyBinding,
    effects: &TargetTagEffects,
    tag: u64,
) -> Option<bool> {
    effects.presence(tag).or_else(|| {
        let tags = graphs.enemy_body(binding.pair.body)?.target_tags.as_ref()?;
        Some(tags.contains(&tag))
    })
}

#[cfg(test)]
pub(crate) fn fixture(
    fail_controller: bool,
) -> (
    Arc<GraphStore>,
    Arc<crate::script_codecs::CodecTable>,
    NpcDefinition,
    script_init::EntityCreation,
) {
    fixture_with_graphs(fail_controller, &[])
}

#[cfg(test)]
pub(super) fn fixture_with_graphs(
    fail_controller: bool,
    extra: &[Json],
) -> (
    Arc<GraphStore>,
    Arc<crate::script_codecs::CodecTable>,
    NpcDefinition,
    script_init::EntityCreation,
) {
    use serde_json::json;
    let graph = |index, fail| {
        json!({"index":index,"items":if fail {2}else{0},
        "nodes":if fail {json!([{"pos":0,"class":"STUStatescriptEntry","uid":0,"rid":0,"remote":-1,
            "state":null,"client_only":false,"server_only":false,"fields":{"m_outPlug":{"$":"Plug","links":[[1,"m_inPlug"]],"m_FF3DAF1E":[]}}},
            {"pos":1,"class":"UnsupportedFixtureAction","uid":1,"rid":1,"remote":-1,
            "state":null,"client_only":false,"server_only":false,"fields":{"m_ADEB6E05":true}}
            ])}else{json!([])},
        "states":[],"entries":if fail {json!([0])}else{json!([])},"remote":[],"sync_vars":[],"containers":{},
        "unknown_nodes":[],"fields":{},"header":{"m_nodesBitCount":4,"m_statesBitCount":4,
        "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4}})
    };
    let body = json!({"hero":"0x02E0000000000175","name":"Fixture","manager":null,"weapons":[],
        "graphs":[{"graph":42,"m_1EB5A024":null,"m_75408640":0}],"target_tags":[]});
    let control = json!({"hero":null,"name":"Fixture control","manager":null,"weapons":[],
        "ai_weapon_identifiers":{"0":[0x0d80_0000_0000_023au64]},
        "graphs":[{"graph":43,"m_1EB5A024":null,"m_75408640":0}],"target_tags":[]});
    let mut data = json!({"version":1,"graphs":[graph(42,false),graph(43,fail_controller)],"bodies":{},"entities":{},"missing":[],
        "junkenstein":{"pairs":{"0x02E0000000000175":{"body":"0x04000000000016BE","controller":"0x04000000000016BF"}},
        "entities":{"0x04000000000016BE":body,"0x04000000000016BF":control}}});
    data["graphs"]
        .as_array_mut()
        .unwrap()
        .extend_from_slice(extra);
    let graphs = Arc::new(GraphStore::from_json(&serde_json::to_vec(&data).unwrap()).unwrap());
    let codecs =
        Arc::new(crate::script_codecs::CodecTable::from_json(r#"{"classes":{}}"#).unwrap());
    let definition = NpcDefinition {
        hero: 0x02e0_0000_0000_0175,
        body: 0x0400_0000_0000_16be,
        name: "Fixture".into(),
        pools: crate::game_pools::HealthPools {
            health: 200.0,
            armour: 50.0,
            shields: 25.0,
        },
    };
    let request = script_init::EntityCreation {
        position: [1.0, 2.0, 3.0],
        kind: script_init::CreationKind::Hero {
            hero: definition.hero,
            team: 1,
            yaw: 90.0,
            flags: [Value::Bool(false), Value::Bool(false)],
            controller: None,
            skin: Some(0x0b20_0000_0000_0010),
        },
    };
    (graphs, codecs, definition, request)
}
