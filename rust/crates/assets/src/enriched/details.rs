use super::*;

pub(super) fn extract_engine_hurt_capsules_from_model(
    install: &Install,
    model_guid: u64,
    blend_tree_set_guid: u64,
) -> (Option<Vec<EngineCapsule>>, u64) {
    let Ok(bytes) = install.game().read(model_guid) else {
        return (None, 0);
    };
    let Some(chunk_map) = chunks(&bytes) else {
        return (None, 0);
    };
    let skel = chunk_map.get(b"mskl").and_then(|c| Skeleton::parse(c));
    let mstu = chunk_map.get(b"MSTU").and_then(|c| parse_model_stu(c));
    let Some(mstu_asset) = mstu else {
        return (None, 0);
    };
    let Some(stu_model) = mstu_asset.instance(STU_MODEL) else {
        return (None, 0);
    };
    let alt_model = stu_model.guid("m_37ED05D0");
    let Some(skel) = skel else {
        return (None, alt_model);
    };
    let Some(Value::Array(shapes)) = stu_model.get("m_CB4D298D") else {
        return (None, alt_model);
    };

    let bind_world = &skel.world;
    let mut bone_by_id = HashMap::new();
    for (i, &id) in skel.ids.iter().enumerate() {
        bone_by_id.insert(id, i);
    }
    let idle_world = try_compute_idle_bone_world(install, blend_tree_set_guid, &skel, bind_world);

    let extract_with = |mats: &[Mat4]| -> Vec<EngineCapsule> {
        let mut out_list = Vec::new();
        for item in shapes {
            let Some(shape) = mstu_asset.resolve(item) else {
                continue;
            };
            let Some(holder) = shape.get("m_9B0424EB").and_then(|v| mstu_asset.resolve(v)) else {
                continue;
            };
            if holder.class != STU_HURT_HOLDER {
                continue;
            }
            let region = holder.guid("m_EE483487");
            if region == 0x0DA0_0000_0000_0015 {
                continue;
            }
            let critical = region == 0x0DA0_0000_0000_000D;
            let bid = shape.i64("m_30F925F4").unwrap_or(0) as u32;
            let m = bone_by_id
                .get(&bid)
                .and_then(|&idx| mats.get(idx))
                .copied()
                .unwrap_or(Mat4::IDENTITY);

            let Some(geom) = shape.get("m_B7C8314A").and_then(|v| mstu_asset.resolve(v)) else {
                continue;
            };
            if geom.class == STU_SHAPE_SPHERE {
                let rad = geom.f32("m_radius").unwrap_or(0.0);
                if rad > 0.01 && rad.is_finite() {
                    let center = geom.vec3("m_A8D12F28").unwrap_or([0.0, 0.0, 0.0]);
                    let c = m.transform_coord(center);
                    if valid_vec(c) {
                        let p = [
                            r3(f64::from(c[0])),
                            r3(f64::from(c[1]).max(0.02)),
                            r3(f64::from(c[2])),
                        ];
                        out_list.push(EngineCapsule {
                            a: p,
                            b: p,
                            radius: r3(f64::from(rad)),
                            critical,
                        });
                    }
                }
            } else if geom.class == STU_SHAPE_CAPSULE {
                let rad = geom.f32("m_radius").unwrap_or(0.0);
                if rad > 0.01 && rad.is_finite() {
                    let pa = geom.vec3("m_10EFDE90").unwrap_or([0.0, 0.0, 0.0]);
                    let pb = geom.vec3("m_C320C90B").unwrap_or([0.0, 0.0, 0.0]);
                    let a = m.transform_coord(pa);
                    let b = m.transform_coord(pb);
                    if valid_vec(a) && valid_vec(b) {
                        out_list.push(EngineCapsule {
                            a: [
                                r3(f64::from(a[0])),
                                r3(f64::from(a[1]).max(0.02)),
                                r3(f64::from(a[2])),
                            ],
                            b: [
                                r3(f64::from(b[0])),
                                r3(f64::from(b[1]).max(0.02)),
                                r3(f64::from(b[2])),
                            ],
                            radius: r3(f64::from(rad)),
                            critical,
                        });
                    }
                }
            } else if geom.class == STU_SHAPE_TAPERED_CAPSULE {
                let r1 = geom.f32("m_3B0F697B").unwrap_or(0.0);
                let r2 = geom.f32("m_E0F24251").unwrap_or(0.0);
                let rad = r1.max(r2);
                if rad > 0.01 && rad.is_finite() {
                    let pa = geom.vec3("m_10EFDE90").unwrap_or([0.0, 0.0, 0.0]);
                    let pb = geom.vec3("m_C320C90B").unwrap_or([0.0, 0.0, 0.0]);
                    let a = m.transform_coord(pa);
                    let b = m.transform_coord(pb);
                    if valid_vec(a) && valid_vec(b) {
                        out_list.push(EngineCapsule {
                            a: [
                                r3(f64::from(a[0])),
                                r3(f64::from(a[1]).max(0.02)),
                                r3(f64::from(a[2])),
                            ],
                            b: [
                                r3(f64::from(b[0])),
                                r3(f64::from(b[1]).max(0.02)),
                                r3(f64::from(b[2])),
                            ],
                            radius: r3(f64::from(rad)),
                            critical,
                        });
                    }
                }
            }
        }
        out_list
    };

    let bind_caps = extract_with(bind_world);
    if let Some(idle_mats) = &idle_world {
        let idle_caps = extract_with(idle_mats);
        if idle_caps.len() >= bind_caps.len() && !idle_caps.is_empty() {
            let idle_max_y = idle_caps
                .iter()
                .map(|c| c.a[1].max(c.b[1]) + c.radius)
                .fold(f64::NEG_INFINITY, f64::max);
            let idle_min_y = idle_caps
                .iter()
                .map(|c| c.a[1].min(c.b[1]) - c.radius)
                .fold(f64::INFINITY, f64::min);
            if (0.8..=3.8).contains(&idle_max_y) && idle_min_y >= -0.45 {
                return (Some(idle_caps), alt_model);
            }
        }
    }
    (Some(bind_caps), alt_model)
}

pub(super) fn extract_engine_hurt_capsules(
    install: &Install,
    body_guid: u64,
) -> Option<Vec<EngineCapsule>> {
    let asset = install.stu(body_guid).ok()?;
    let ent = asset.instance(STU_ENTITY_DEF)?;
    let mc = match ent.get("m_componentMap") {
        Some(Value::Map(entries)) => entries.iter().find_map(|&(_, idx_opt)| {
            let obj = asset.instances.get(idx_opt?)?.as_ref()?;
            obj.is_a(STU_MODEL_COMPONENT).then_some(obj)
        }),
        _ => None,
    }?;
    let model_guid = mc.guid("m_model");
    if model_guid == 0 {
        return None;
    }
    let blend_set = find_blend_tree_set_guid(&asset, ent, mc);
    let (primary, alt_model) =
        extract_engine_hurt_capsules_from_model(install, model_guid, blend_set);
    if let Some(caps) = &primary {
        if !caps.is_empty() {
            return primary;
        }
    }
    if alt_model != 0 {
        let (alt, _) = extract_engine_hurt_capsules_from_model(install, alt_model, blend_set);
        if let Some(caps) = &alt {
            if !caps.is_empty() {
                return alt;
            }
        }
    }
    primary
}

pub(super) fn summarize_legacy_capsule(caps: &[&EngineCapsule], is_head: bool) -> LegacyCapsule {
    if is_head {
        let min_y = caps
            .iter()
            .map(|c| c.a[1].min(c.b[1]))
            .fold(f64::INFINITY, f64::min);
        let max_y = caps
            .iter()
            .map(|c| c.a[1].max(c.b[1]))
            .fold(f64::NEG_INFINITY, f64::max);
        let avg_z = caps.iter().map(|c| (c.a[2] + c.b[2]) * 0.5).sum::<f64>() / (caps.len() as f64);
        let max_r = caps
            .iter()
            .map(|c| c.radius)
            .fold(f64::NEG_INFINITY, f64::max);
        return LegacyCapsule {
            lower: r3(min_y),
            upper: r3(max_y),
            radius: r3(max_r.max(0.12)),
            forward_offset: r3(avg_z),
        };
    }
    let min_y = caps
        .iter()
        .map(|c| c.a[1].min(c.b[1]))
        .fold(f64::INFINITY, f64::min);
    let max_y = caps
        .iter()
        .map(|c| c.a[1].max(c.b[1]))
        .fold(f64::NEG_INFINITY, f64::max);
    let core: Vec<&&EngineCapsule> = caps
        .iter()
        .filter(|c| ((c.a[0] + c.b[0]) * 0.5).abs() < 0.25)
        .collect();
    let rad = if !core.is_empty() {
        core.iter()
            .map(|c| c.radius)
            .fold(f64::NEG_INFINITY, f64::max)
    } else {
        caps.iter()
            .map(|c| c.radius)
            .fold(f64::NEG_INFINITY, f64::max)
    };
    LegacyCapsule {
        lower: r3(min_y.max(0.15)),
        upper: r3(max_y.max(min_y + 0.05)),
        radius: r3(rad.clamp(0.20, 0.95)),
        forward_offset: 0.0,
    }
}

pub(super) fn make_crouched_capsule(c: &EngineCapsule, ratio: f64) -> EngineCapsule {
    let scale_pt = |p: [f64; 3]| -> [f64; 3] {
        let y = p[1] * ratio;
        let z = p[2]
            + if p[1] > 0.7 {
                0.08 * ((p[1] - 0.7) / 1.0)
            } else {
                0.0
            };
        [r3(p[0]), r3(y.max(0.05)), r3(z)]
    };
    EngineCapsule {
        a: scale_pt(c.a),
        b: scale_pt(c.b),
        radius: c.radius,
        critical: c.critical,
    }
}

pub(super) fn legacy_capsule_json(c: &LegacyCapsule) -> JsonValue {
    let mut obj = JsonMap::new();
    obj.insert("lower".into(), json!(c.lower));
    obj.insert("upper".into(), json!(c.upper));
    obj.insert("radius".into(), json!(c.radius));
    if c.forward_offset.abs() > 0.004 {
        obj.insert("forward_offset".into(), json!(c.forward_offset));
    }
    JsonValue::Object(obj)
}

pub(super) fn engine_capsules_json(caps: &[EngineCapsule]) -> JsonValue {
    JsonValue::Array(
        caps.iter()
            .map(|c| {
                let mut o = JsonMap::new();
                o.insert("a".into(), json!([c.a[0], c.a[1], c.a[2]]));
                o.insert("b".into(), json!([c.b[0], c.b[1], c.b[2]]));
                o.insert("radius".into(), json!(c.radius));
                if c.critical {
                    o.insert("critical".into(), json!(true));
                }
                JsonValue::Object(o)
            })
            .collect(),
    )
}

pub(super) fn fallback_mover_profile(m: MoverDims) -> JsonValue {
    let br = r3((m.stand_r * 0.88).max(0.28));
    let b_low = r3(br.min(m.stand_h * 0.25));
    let b_up = r3((m.stand_h * 0.74 - br * 0.25).max(b_low + 0.15));
    let h_y = r3((m.stand_h - 0.11).min(m.stand_h * 0.88));

    let cbr = r3((m.crouch_r * 0.88).max(0.28));
    let cb_low = r3(cbr.min(m.crouch_h * 0.25));
    let cb_up = r3((m.crouch_h * 0.74 - cbr * 0.2).max(cb_low + 0.10));
    let ch_y = r3((m.crouch_h - 0.09).min(m.crouch_h * 0.88));

    json!({
        "body": { "lower": b_low, "upper": b_up, "radius": br },
        "head": { "lower": h_y, "upper": h_y, "radius": 0.24 },
        "crouched": {
            "body": { "lower": cb_low, "upper": cb_up, "radius": cbr },
            "head": { "lower": ch_y, "upper": ch_y, "radius": 0.24 }
        }
    })
}

pub(super) fn derive_combat_hurt_volumes(install: &Install, out: &Path) -> Result<Output> {
    let mut all_bodies: BTreeSet<u64> = PRACTICE_BOT_BODIES.into_iter().collect();
    all_bodies.insert(DVA_MEKA_BODY);

    let mut playable_bodies = BTreeSet::new();
    let mut bastion_body = 0x0400_0000_0000_01FDu64;
    let mut wrecking_ball_body = 0x0400_0000_0000_200Bu64;

    let hero_guids = install.guids(HERO_TYPE);
    for (h_guid, result) in install.stu_all(&hero_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(hero) = asset.instance(STU_HERO) else {
            continue;
        };
        let ent = hero.guid("m_gameplayEntity");
        if ent == 0 {
            continue;
        }
        all_bodies.insert(ent);
        if hero.u64("m_62746D34").unwrap_or(0) > 0 {
            playable_bodies.insert(ent);
        }
        if h_guid == 0x02E0_0000_0000_01CA {
            wrecking_ball_body = ent;
        }
        if h_guid == 0x02E0_0000_0000_0015 {
            bastion_body = ent;
        }
    }

    let movers = load_mover_dims(install, out, &playable_bodies);
    all_bodies.extend(movers.keys().copied());

    let mut out_bodies = JsonMap::new();
    for body_guid in all_bodies {
        let key = guid_hex(body_guid);
        let crouch_ratio = movers
            .get(&body_guid)
            .map(|md| (md.crouch_h / md.stand_h).clamp(0.45, 0.90))
            .unwrap_or(0.64);
        if let Some(shapes) = extract_engine_hurt_capsules(install, body_guid) {
            if !shapes.is_empty() {
                let head_caps: Vec<&EngineCapsule> = shapes.iter().filter(|c| c.critical).collect();
                let mut body_caps: Vec<&EngineCapsule> =
                    shapes.iter().filter(|c| !c.critical).collect();
                if body_caps.is_empty() {
                    body_caps = shapes.iter().collect();
                }

                let body_summary = summarize_legacy_capsule(&body_caps, false);
                let head_summary =
                    (!head_caps.is_empty()).then(|| summarize_legacy_capsule(&head_caps, true));

                let crouched_shapes: Vec<EngineCapsule> = shapes
                    .iter()
                    .map(|c| make_crouched_capsule(c, crouch_ratio))
                    .collect();
                let crouched_head_caps: Vec<&EngineCapsule> =
                    crouched_shapes.iter().filter(|c| c.critical).collect();
                let mut crouched_body_caps: Vec<&EngineCapsule> =
                    crouched_shapes.iter().filter(|c| !c.critical).collect();
                if crouched_body_caps.is_empty() {
                    crouched_body_caps = crouched_shapes.iter().collect();
                }

                let mut entry = JsonMap::new();
                entry.insert("body".into(), legacy_capsule_json(&body_summary));
                entry.insert(
                    "head".into(),
                    head_summary
                        .as_ref()
                        .map(legacy_capsule_json)
                        .unwrap_or(JsonValue::Null),
                );
                entry.insert("capsules".into(), engine_capsules_json(&shapes));
                entry.insert(
                    "crouched".into(),
                    json!({
                        "body": legacy_capsule_json(&summarize_legacy_capsule(&crouched_body_caps, false)),
                        "head": if !crouched_head_caps.is_empty() {
                            legacy_capsule_json(&summarize_legacy_capsule(&crouched_head_caps, true))
                        } else {
                            JsonValue::Null
                        },
                        "capsules": engine_capsules_json(&crouched_shapes),
                    }),
                );

                if body_guid == bastion_body {
                    let sentry_caps = vec![
                        EngineCapsule {
                            a: [0.0, 0.38, 0.0],
                            b: [0.0, 1.05, 0.05],
                            radius: 0.56,
                            critical: false,
                        },
                        EngineCapsule {
                            a: [-0.35, 0.72, 0.15],
                            b: [0.35, 0.72, 0.15],
                            radius: 0.34,
                            critical: false,
                        },
                        EngineCapsule {
                            a: [0.0, 0.92, -0.44],
                            b: [0.0, 0.96, -0.52],
                            radius: 0.22,
                            critical: true,
                        },
                    ];
                    entry.insert(
                        "sentry".into(),
                        json!({
                            "body": { "lower": 0.38, "upper": 1.05, "radius": 0.56 },
                            "head": { "lower": 0.92, "upper": 0.96, "radius": 0.22, "forward_offset": -0.48 },
                            "capsules": engine_capsules_json(&sentry_caps),
                        }),
                    );
                }

                if body_guid == wrecking_ball_body {
                    let ball_caps = vec![EngineCapsule {
                        a: [0.0, 0.78, 0.0],
                        b: [0.0, 0.78, 0.0],
                        radius: 0.78,
                        critical: false,
                    }];
                    entry.insert(
                        "ball".into(),
                        json!({
                            "body": { "lower": 0.78, "upper": 0.78, "radius": 0.78 },
                            "head": JsonValue::Null,
                            "capsules": engine_capsules_json(&ball_caps),
                        }),
                    );
                }

                out_bodies.insert(key, JsonValue::Object(entry));
                continue;
            }
        }
        if let Some(&fallback) = movers.get(&body_guid) {
            if fallback.stand_h >= 0.8 && fallback.stand_r >= 0.2 {
                out_bodies.insert(key, fallback_mover_profile(fallback));
            }
        }
    }

    Ok(Output::json(
        COMBAT_HURT_VOLUMES,
        &json!({ "version": 1, "bodies": out_bodies }),
    ))
}

// ==================== 3. COMBAT VOICE (MULTIKILL + HURT/DEATH) ====================

pub(super) fn make_cue(stimulus: u64, lines: &[String]) -> JsonValue {
    json!({
        "stimulus": guid_hex(stimulus),
        "lines": lines,
    })
}

pub(super) fn derive_combat_voice(install: &Install) -> Result<Output> {
    let mut target_stims: HashSet<u64> = MULTIKILL_STIMULI.into_iter().collect();
    target_stims.insert(STIMULUS_MINOR_HURT);
    target_stims.insert(STIMULUS_SEVERE_HURT);
    target_stims.insert(STIMULUS_DEATH);

    let mut multikill_lines: HashMap<u64, Vec<String>> = HashMap::new();
    let mut lines_by_set: BTreeMap<u64, HashMap<u64, Vec<String>>> = BTreeMap::new();
    let mut effort_by_set: BTreeMap<u64, HashMap<u64, Vec<String>>> = BTreeMap::new();

    let set_guids = install.guids(VOICE_SET_TYPE);
    for (set_key, result) in install.stu_all(&set_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(set) = asset.instance(STU_VOICE_SET) else {
            continue;
        };
        let Some(Value::Array(rows)) = set.get("m_voiceLineInstances") else {
            continue;
        };
        if rows.is_empty() {
            continue;
        }
        let Some(Value::Array(line_guids)) = set.get("m_voiceLineGuids") else {
            continue;
        };
        if line_guids.len() != rows.len() {
            continue;
        }

        let mut uncond_found: HashMap<u64, Vec<String>> = HashMap::new();
        let mut effort_found: HashMap<u64, Vec<String>> = HashMap::new();

        for (row_val, key_val) in rows.iter().zip(line_guids.iter()) {
            let Some(row_inst) = asset.resolve(row_val) else {
                continue;
            };
            let Some(rt) = row_inst
                .get("m_voiceLineRuntime")
                .and_then(|v| asset.resolve(v))
            else {
                continue;
            };
            let active = rt.u64("m_active").unwrap_or(0);
            let weight = rt.f32("m_weight").unwrap_or(0.0);
            if active == 0 || !weight.is_finite() || weight <= 0.0 {
                continue;
            }
            let stim = rt.guid("m_stimulus");
            if !target_stims.contains(&stim) {
                continue;
            }
            let line_guid = match *key_val {
                Value::UInt(u) | Value::Guid(u) => u,
                _ => continue,
            };
            if guid_type(line_guid) != VOICE_LINE_TYPE {
                continue;
            }

            let mut is_unconditional = false;
            let mut is_effort = false;
            match rt.get("m_criteria") {
                None | Some(Value::Null) => is_unconditional = true,
                Some(crit_val) => {
                    if let Some(wrapper) = asset.resolve(crit_val) {
                        if wrapper.class == STU_CRITERIA_WRAPPER {
                            match wrapper.get("m_criteria") {
                                None | Some(Value::Null) => is_unconditional = true,
                                Some(inner_val) => {
                                    if let Some(pred) = asset.resolve(inner_val) {
                                        if pred.is_a(STU_CRITERIA_STATESCRIPT)
                                            && pred.guid("m_identifier") == EFFORT_CRITERION
                                        {
                                            is_effort = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let hex = guid_hex(line_guid);
            if is_effort {
                let list = effort_found.entry(stim).or_default();
                if !list.contains(&hex) {
                    list.push(hex);
                }
            } else if is_unconditional {
                let list = uncond_found.entry(stim).or_default();
                if !list.contains(&hex) {
                    list.push(hex);
                }
            }
        }

        if !effort_found.is_empty() {
            effort_by_set.insert(set_key, effort_found);
        }
        if uncond_found.is_empty() {
            continue;
        }
        if multikill_lines.len() < MULTIKILL_STIMULI.len()
            && MULTIKILL_STIMULI
                .iter()
                .all(|s| uncond_found.get(s).is_some_and(|l| !l.is_empty()))
        {
            multikill_lines.clear();
            for s in MULTIKILL_STIMULI {
                multikill_lines.insert(s, uncond_found[&s].clone());
            }
        }
        lines_by_set.insert(set_key, uncond_found);
    }

    if multikill_lines.is_empty() {
        for found in lines_by_set.values() {
            for s in MULTIKILL_STIMULI {
                if let std::collections::hash_map::Entry::Vacant(entry) = multikill_lines.entry(s) {
                    if let Some(l) = found.get(&s) {
                        if !l.is_empty() {
                            entry.insert(l.clone());
                        }
                    }
                }
            }
        }
    }

    let mut multikills_obj = JsonMap::new();
    for (i, stim) in MULTIKILL_STIMULI.iter().enumerate() {
        if let Some(lines) = multikill_lines.get(stim) {
            if !lines.is_empty() {
                multikills_obj.insert((i + 2).to_string(), make_cue(*stim, lines));
            }
        }
    }

    let bot_body_set: HashSet<u64> = PRACTICE_BOT_BODIES.into_iter().collect();
    let mut bodies_to_check: BTreeSet<u64> = PRACTICE_BOT_BODIES.into_iter().collect();
    bodies_to_check.insert(DVA_MEKA_BODY);
    let hero_guids = install.guids(HERO_TYPE);
    for (_h_guid, result) in install.stu_all(&hero_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(hero) = asset.instance(STU_HERO) else {
            continue;
        };
        let ent = hero.guid("m_gameplayEntity");
        if ent != 0 {
            bodies_to_check.insert(ent);
        }
    }

    let body_list: Vec<u64> = bodies_to_check.iter().copied().collect();
    let body_voice_sets: HashMap<u64, u64> = install
        .stu_all(&body_list)
        .into_iter()
        .filter_map(|(body, result)| {
            let asset = result.ok()?;
            let comp = asset.instance(STU_VOICE_SET_COMPONENT)?;
            let vs = comp.guid("m_voiceDefinition");
            (vs != 0).then_some((body, vs))
        })
        .collect();

    let mut hurt_by_body = JsonMap::new();
    for body_guid in bodies_to_check {
        let Some(&voice_set) = body_voice_sets.get(&body_guid) else {
            continue;
        };
        let effort = effort_by_set.get(&voice_set);
        let uncond = lines_by_set.get(&voice_set);
        if effort.is_none() && uncond.is_none() {
            continue;
        }
        let pick = |stim: u64| -> Option<&Vec<String>> {
            if let Some(list) = effort.and_then(|m| m.get(&stim)) {
                if !list.is_empty() {
                    return Some(list);
                }
            }
            if let Some(list) = uncond.and_then(|m| m.get(&stim)) {
                if !list.is_empty() {
                    return Some(list);
                }
            }
            None
        };
        let is_bot = bot_body_set.contains(&body_guid);
        let mut table = JsonMap::new();
        if let Some(minor) = pick(STIMULUS_MINOR_HURT) {
            table.insert("minor".into(), make_cue(STIMULUS_MINOR_HURT, minor));
        }
        if let Some(severe) = pick(STIMULUS_SEVERE_HURT) {
            table.insert("severe".into(), make_cue(STIMULUS_SEVERE_HURT, severe));
        }
        if let Some(death) = pick(STIMULUS_DEATH) {
            table.insert(
                if is_bot { "bot_death" } else { "death" }.into(),
                make_cue(STIMULUS_DEATH, death),
            );
        }
        if !table.is_empty() {
            hurt_by_body.insert(guid_hex(body_guid), JsonValue::Object(table));
        }
    }

    let mut root = JsonMap::new();
    root.insert("multikill_window_ticks".into(), json!(125));
    root.insert("multikills".into(), JsonValue::Object(multikills_obj));
    root.insert("hurt_cooldown_ticks".into(), json!(45));
    if !hurt_by_body.is_empty() {
        root.insert("hurt_by_body".into(), JsonValue::Object(hurt_by_body));
    }

    Ok(Output::json(COMBAT_VOICE, &JsonValue::Object(root)))
}

// ==================== 4. MAP ENVIRONMENT ====================

pub(super) struct MapHeaderInfo {
    map_guid: u64,
    base_map: u64,
    map_name: Option<String>,
}

pub(super) fn entity_placeables_raw(data: &[u8]) -> Vec<(u64, [f32; 3])> {
    if data.len() < 12 {
        return Vec::new();
    }
    let count = u32::from_le_bytes(data[0..4].try_into().expect("four bytes")) as usize;
    let offset = u32::from_le_bytes(data[8..12].try_into().expect("four bytes")) as usize;
    let mut out = Vec::with_capacity(count);
    let mut pos = offset;
    for _ in 0..count {
        if pos + 24 + 36 > data.len() {
            break;
        }
        let size =
            u32::from_le_bytes(data[pos + 20..pos + 24].try_into().expect("four bytes")) as usize;
        let body = pos + 24;
        let dguid = u64::from_le_bytes(data[body..body + 8].try_into().expect("eight bytes"));
        let x = f32::from_le_bytes(data[body + 24..body + 28].try_into().expect("four bytes"));
        let y = f32::from_le_bytes(data[body + 28..body + 32].try_into().expect("four bytes"));
        let z = f32::from_le_bytes(data[body + 32..body + 36].try_into().expect("four bytes"));
        out.push((dguid, [x, y, z]));
        if size == 0 {
            break;
        }
        pos = match pos.checked_add(size) {
            Some(next) => next,
            None => break,
        };
    }
    out
}

pub(super) fn read_map_entity_placeables(install: &Install, map_guid: u64) -> Vec<(u64, [f32; 3])> {
    let chunk_guid = guid_from_parts(MAP_CHUNK_TYPE, (0x0Bu64 << 32) | (map_guid & 0xFFFF_FFFF));
    let Ok(bytes) = install.game().read(chunk_guid) else {
        return Vec::new();
    };
    entity_placeables_raw(&bytes)
}

pub(super) fn derive_map_environment(install: &Install) -> Result<Output> {
    let mut existing_root: JsonValue = serde_json::from_str(MAP_ENVIRONMENT_DEFAULTS)
        .map_err(|e| asset_error(format!("map_environment_defaults.json: {e}")))?;

    let mut headers_by_map: HashMap<u64, MapHeaderInfo> = HashMap::new();
    let header_guids = install.guids(MAP_HEADER_TYPE);
    for (_h_guid, result) in install.stu_all(&header_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(header) = asset.instance(STU_MAP_HEADER) else {
            continue;
        };
        let map_guid = header.guid("m_map");
        if map_guid != 0 && !headers_by_map.contains_key(&map_guid) {
            headers_by_map.insert(
                map_guid,
                MapHeaderInfo {
                    map_guid,
                    base_map: header.guid("m_baseMap"),
                    map_name: header.str("m_mapName").map(str::to_owned),
                },
            );
        }
    }

    let mut def_graph_cache: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut moving_platform_graph_cache: HashMap<u64, bool> = HashMap::new();
    let mut model_half_extents_cache: HashMap<u64, [f64; 3]> = HashMap::new();

    let Some(existing_maps) = existing_root
        .get_mut("maps")
        .and_then(JsonValue::as_object_mut)
    else {
        return Err(asset_error("map_environment_defaults.json missing maps"));
    };

    for (map_key, map_val) in existing_maps.iter_mut() {
        let Some(map_guid) = parse_hex_guid(map_key) else {
            continue;
        };
        let Some(header) = headers_by_map.get(&map_guid) else {
            continue;
        };
        let Some(map_obj) = map_val.as_object_mut() else {
            continue;
        };
        let map_name = header.map_name.as_deref().unwrap_or(map_key.as_str());

        let mut placeables = read_map_entity_placeables(install, header.map_guid);
        if placeables.is_empty() && header.base_map != 0 {
            if let Some(base_header) = headers_by_map.get(&header.base_map) {
                placeables = read_map_entity_placeables(install, base_header.map_guid);
            }
        }
        if placeables.is_empty() {
            continue;
        }

        let mut packs: Vec<JsonValue> = Vec::new();
        let mut pads: Vec<JsonValue> = Vec::new();
        let mut seen_pack_pos: HashSet<String> = HashSet::new();
        let mut platform_raw: Vec<([f32; 3], [f64; 3])> = Vec::new();

        for (dguid, pos) in placeables {
            if dguid == 0x0400_0000_0000_0FC2 || dguid == 0x0400_0000_0000_0FC3 {
                let px = r3(f64::from(pos[0]));
                let py = r3(f64::from(pos[1]));
                let pz = r3(f64::from(pos[2]));
                let pk = format!("{px:.2},{py:.2},{pz:.2}");
                if seen_pack_pos.insert(pk) {
                    packs.push(json!({
                        "position": [px, py, pz],
                        "mega": dguid == 0x0400_0000_0000_0FC2,
                    }));
                }
                continue;
            }
            if dguid == 0x0400_0000_0000_01FC {
                pads.push(json!({
                    "position": [r3(f64::from(pos[0])), r3(f64::from(pos[1])), r3(f64::from(pos[2]))],
                    "radius": 1.8,
                    "velocity": [0.0, 19.5, 0.0],
                }));
                continue;
            }

            let graphs = def_graph_cache.entry(dguid).or_insert_with(|| {
                let mut list = Vec::new();
                if let Ok(asset) = install.stu(dguid) {
                    if let Some(ent) = asset.instance(STU_ENTITY_DEF) {
                        if let Some(Value::Map(entries)) = ent.get("m_componentMap") {
                            for &(_, idx_opt) in entries {
                                let Some(idx) = idx_opt else {
                                    continue;
                                };
                                let Some(comp) = asset.instances.get(idx).and_then(Option::as_ref)
                                else {
                                    continue;
                                };
                                if !comp.is_a(STU_STATESCRIPT_COMPONENT) {
                                    continue;
                                }
                                if let Some(Value::Array(items)) = comp.get("m_B634821A") {
                                    for item in items {
                                        if let Some(g_obj) = asset.resolve(item) {
                                            let g = g_obj.guid("m_graph");
                                            if g != 0 && !list.contains(&g) {
                                                list.push(g);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                list
            });

            let is_moving_platform = graphs.iter().any(|&g| {
                *moving_platform_graph_cache
                    .entry(g)
                    .or_insert_with(|| is_moving_platform_graph(install, g))
            });
            if is_moving_platform {
                let he = *model_half_extents_cache.entry(dguid).or_insert_with(|| {
                    let fallback = [2.4, 0.35, 2.4];
                    let Ok(asset) = install.stu(dguid) else {
                        return fallback;
                    };
                    let Some(ent) = asset.instance(STU_ENTITY_DEF) else {
                        return fallback;
                    };
                    let mc = match ent.get("m_componentMap") {
                        Some(Value::Map(entries)) => entries.iter().find_map(|&(_, idx_opt)| {
                            let obj = asset.instances.get(idx_opt?)?.as_ref()?;
                            obj.is_a(STU_MODEL_COMPONENT).then_some(obj)
                        }),
                        _ => None,
                    };
                    let Some(mc) = mc else {
                        return fallback;
                    };
                    let model_guid = mc.guid("m_model");
                    if model_guid == 0 {
                        return fallback;
                    }
                    let Ok(bytes) = install.game().read(model_guid) else {
                        return fallback;
                    };
                    let Some(chunk_map) = chunks(&bytes) else {
                        return fallback;
                    };
                    let Some(bb) = chunk_map.get(b"MDLC").and_then(|c| parse_model_bounds(c))
                    else {
                        return fallback;
                    };
                    let hx = (f64::from(bb[4] - bb[0]).abs() * 0.5).max(0.5);
                    let hy = (f64::from(bb[5] - bb[1]).abs() * 0.5).max(0.2);
                    let hz = (f64::from(bb[6] - bb[2]).abs() * 0.5).max(0.5);
                    [r3(hx), r3(hy), r3(hz)]
                });
                platform_raw.push((pos, he));
            }
        }

        if !packs.is_empty() {
            map_obj.insert("health_packs".into(), JsonValue::Array(packs.clone()));
        }
        if !pads.is_empty() {
            map_obj.insert("jump_pads".into(), JsonValue::Array(pads));
        }
        if !platform_raw.is_empty() {
            let is_vertical = map_name.to_ascii_lowercase().contains("hollywood");
            let platforms: Vec<JsonValue> = platform_raw
                .into_iter()
                .map(|(ppos, he)| {
                    let end = if is_vertical {
                        [
                            r3(f64::from(ppos[0])),
                            r3(f64::from(ppos[1]) + 6.5),
                            r3(f64::from(ppos[2])),
                        ]
                    } else {
                        [
                            r3(f64::from(ppos[0]) + 12.0),
                            r3(f64::from(ppos[1])),
                            r3(f64::from(ppos[2])),
                        ]
                    };
                    json!({
                        "start": [r3(f64::from(ppos[0])), r3(f64::from(ppos[1])), r3(f64::from(ppos[2]))],
                        "end": end,
                        "half_extents": he,
                        "period_secs": if is_vertical { 10.0 } else { 16.0 },
                    })
                })
                .collect();
            map_obj.insert("moving_platforms".into(), JsonValue::Array(platforms));
        }

        if map_name.to_ascii_lowercase().contains("rialto") && !packs.is_empty() {
            if let Some(lethal_arr) = map_obj
                .get_mut("lethal_volumes")
                .and_then(JsonValue::as_array_mut)
            {
                lethal_arr
                    .retain(|item| !item.as_object().is_some_and(|o| o.contains_key("center")));
                let min_pack_y = packs
                    .iter()
                    .filter_map(|p| p.get("position")?.get(1)?.as_f64())
                    .fold(f64::INFINITY, f64::min);
                let water_top = (min_pack_y - 5.0).min(3.5);
                let water_bottom = water_top - 16.0;
                lethal_arr.push(json!({
                    "center": [0.0, r3((water_top + water_bottom) * 0.5), 0.0],
                    "half_extents": [220.0, r3((water_top - water_bottom) * 0.5), 220.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                }));
            }
        }
    }

    Ok(Output::json(MAP_ENVIRONMENT, &existing_root))
}

// ==================== 5. COMMUNICATION WHEEL CATEGORIES & TEXTURES ====================

#[derive(Serialize)]
pub(super) struct WheelCategoryPair {
    #[serde(rename = "type")]
    kind: String,
    id: String,
}

#[derive(Serialize)]
pub(super) struct WheelCatalogDoc<T: Serialize> {
    version: u32,
    build: u32,
    assets: T,
}

/// Derive `asset_categories_174.json` and `asset_textures_174.json` for the
/// communication wheel metadata embedded into `game_graphs_174.json.gz`.
pub fn derive_wheel_assets(install: &Install) -> Result<Vec<Output>> {
    let comm_action_type = guid_type(0x0A90_0000_0000_0001);
    let mut categories: BTreeMap<String, Vec<WheelCategoryPair>> = BTreeMap::new();
    let comm_guids = install.guids(comm_action_type);
    for (guid, result) in install.stu_all(&comm_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(action) = asset.instance(STU_COMM_ACTION) else {
            continue;
        };
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        if let Some(Value::Array(items)) = action.get("m_categories") {
            for item in items {
                let Some(cat) = asset.resolve(item) else {
                    continue;
                };
                let Some(val) = cat.get("m_value").and_then(|v| asset.resolve(v)) else {
                    continue;
                };
                let type_id = val.guid("m_type");
                let cat_id = val.guid("m_id");
                if type_id == 0 || cat_id == 0 {
                    continue;
                }
                if seen.insert((type_id, cat_id)) {
                    rows.push(WheelCategoryPair {
                        kind: guid_hex(type_id),
                        id: guid_hex(cat_id),
                    });
                }
            }
        }
        categories.insert(guid_hex(guid), rows);
    }

    let mut textures: BTreeMap<String, String> = BTreeMap::new();
    let settings_guids = install.guids(GENERIC_SETTINGS_TYPE);
    for (_guid, result) in install.stu_all(&settings_guids) {
        let Ok(asset) = result else {
            continue;
        };
        let Some(settings) = asset.instance(STU_COMM_TEXTURES) else {
            continue;
        };
        let Some(Value::Array(entries)) = settings.get("m_35CA5DCD") else {
            continue;
        };
        for item in entries {
            let Some(entry) = asset.resolve(item) else {
                continue;
            };
            let action_id = entry.guid("m_1D286093");
            let texture_id = entry.guid("m_40E0AC9D");
            if (action_id >> 32) != 0x0A90_0000 || (action_id & 0xFFFF_FFFF) == 0 {
                continue;
            }
            if (texture_id >> 48) != 0x0C00 || texture_id == 0x0C00_0000_0000_0000 {
                continue;
            }
            textures.insert(guid_hex(action_id), guid_hex(texture_id));
        }
    }

    let cat_doc = WheelCatalogDoc {
        version: 1,
        build: TARGET_BUILD,
        assets: categories,
    };
    let tex_doc = WheelCatalogDoc {
        version: 1,
        build: TARGET_BUILD,
        assets: textures,
    };
    Ok(vec![
        Output::json_compact("asset_categories_174.json", &cat_doc),
        Output::json_compact("asset_textures_174.json", &tex_doc),
    ])
}

pub(super) fn parse_hex_guid(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))?;
    u64::from_str_radix(hex, 16).ok()
}

pub(super) fn read_f64(obj: &JsonValue, primary: &str, secondary: &str, fallback: f64) -> f64 {
    if let Some(v) = obj.get(primary).and_then(JsonValue::as_f64) {
        return v;
    }
    if let Some(v) = obj.get(secondary).and_then(JsonValue::as_f64) {
        return v;
    }
    fallback
}

/// Detect moving-platform rail StateScript graphs structurally by their STU
/// rail/spline state classes and public schema variables instead of hardcoding graph GUIDs.
fn is_moving_platform_graph(install: &Install, graph_guid: u64) -> bool {
    const STU_RAIL_STATE: u32 = 0x7C37_840C;
    const STU_SPLINE_PROGRESS_STATE: u32 = 0x23A6_61BD;
    const STU_PLATFORM_DRIVER_STATE: u32 = 0x76F0_CF47;
    const STU_SCHEMA_ENTRY: u32 = 0x5866_C45E;
    const VAR_RAIL_SPEED: u64 = 0x0D80_0000_0000_089C;
    const VAR_RAIL_PAUSE: u64 = 0x0D80_0000_0000_09AC;
    let Ok(asset) = install.stu(graph_guid) else {
        return false;
    };
    let (mut has_rail, mut has_spline, mut has_driver, mut has_speed, mut has_pause) =
        (false, false, false, false, false);
    for inst in asset.instances.iter().flatten() {
        match inst.class {
            STU_RAIL_STATE => has_rail = true,
            STU_SPLINE_PROGRESS_STATE => has_spline = true,
            STU_PLATFORM_DRIVER_STATE => has_driver = true,
            STU_SCHEMA_ENTRY => match inst.guid("m_0D09D2D9") {
                VAR_RAIL_SPEED => has_speed = true,
                VAR_RAIL_PAUSE => has_pause = true,
                _ => {}
            },
            _ => {}
        }
        if has_rail && has_spline && has_driver && has_speed && has_pause {
            return true;
        }
    }
    false
}
