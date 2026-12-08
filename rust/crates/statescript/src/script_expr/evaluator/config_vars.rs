use super::*;

impl Evaluator {
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn config_value_extended(
        &mut self,
        config: &Json,
        fields: &serde_json::Map<String, Json>,
        class: &str,
        value: &Json,
        nested: usize,
        context: &mut dyn Context,
        initial: Value,
    ) -> Result<Value, EvalError> {
        let result = match class {
            "STUConfigVarVec3" => {
                let mut parts = [0.0; 3];
                for (part, (upper, lower)) in
                    parts.iter_mut().zip([("X", "x"), ("Y", "y"), ("Z", "z")])
                {
                    let source = value
                        .get(upper)
                        .or_else(|| value.get(lower))
                        .unwrap_or(&Json::Null);
                    *part = rounded(number(source)?);
                }
                Value::Vector(parts)
            }
            "STU_BE0BD267" if native_fields(config, &["m_min", "m_max"]) => {
                let bound = |name| {
                    let value = child(config, name);
                    if value.is_null() {
                        Ok(0.0)
                    } else {
                        number(value).map(rounded)
                    }
                };
                let (low, high) = (bound("m_min")?, bound("m_max")?);
                if !low.is_finite() || !high.is_finite() {
                    return Err(EvalError::MalformedConfig("random float bounds"));
                }
                let sample = context
                    .random_u64()
                    .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?;
                let unit = (sample >> 11) as f64 / 9007199254740992.0;
                Value::Float(rounded(low + (high - low) * unit))
            }
            "STU_919FD47C" | "STUConfigVarExpression" => {
                return self.expression(config, context, nested);
            }
            "STU_B70476F3" => literal_asset(config, class, "m_548E5344", 0x0a90)
                .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
            "STU_3E7F59D8" | "STU_955C40AE" | "STU_2E708EC1"
                if native_fields(config, &["m_548E5344", "m_resourceKey"])
                    && child(config, "m_resourceKey").is_null() =>
            {
                let action = self.config(child(config, "m_548E5344"), context, nested)?;
                Value::Integer(
                    wheel_slot(class, action)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                )
            }
            "STU_17B517B9" | "STU_DF7C7C63" | "STU_250DEABD" => {
                let (cosmetic, owner) = match class {
                    "STU_250DEABD"
                        if native_fields(config, &["m_target", "m_slot", "m_resourceKey"])
                            && child(config, "m_resourceKey").is_null()
                            && native_shape(
                                child(config, "m_target"),
                                "STU_33980609",
                                Some("m_entity"),
                            ) =>
                    {
                        (
                            EquippedCosmetic::EmoteAlias,
                            child(child(config, "m_target"), "m_entity"),
                        )
                    }
                    "STU_DF7C7C63" | "STU_17B517B9"
                        if native_fields(config, &["m_entity", "m_slot", "m_resourceKey"])
                            && child(config, "m_resourceKey").is_null() =>
                    {
                        let cosmetic = if class == "STU_17B517B9" {
                            EquippedCosmetic::Spray
                        } else {
                            EquippedCosmetic::EmoteBlendTree
                        };
                        (cosmetic, child(config, "m_entity"))
                    }
                    _ => return Err(EvalError::UnsupportedConfig(class.into())),
                };
                let entity = self.config(owner, context, nested)?;
                let slot = self.config(child(config, "m_slot"), context, nested)?;
                match (entity, slot) {
                    (Value::Entity(entity), Value::Integer(slot)) if valid_entity(entity) => {
                        let asset = usize::try_from(slot)
                            .ok()
                            .filter(|&slot| slot < 4)
                            .map(|slot| {
                                context
                                    .equipped_cosmetic(entity, slot, cosmetic)
                                    .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))
                            })
                            .transpose()?
                            .unwrap_or(0);
                        Value::Asset(asset)
                    }
                    (Value::Null | Value::Entity(_), Value::Null | Value::Integer(_)) => {
                        Value::Asset(0)
                    }
                    _ => return Err(EvalError::MalformedConfig("equipped cosmetic operands")),
                }
            }
            "STU_1ECB66A0"
                if native_fields(config, &["m_548E5344", "m_resourceKey"])
                    && child(config, "m_resourceKey").is_null() =>
            {
                let action =
                    self.scalar_config(child(config, "m_548E5344"), context, nested, Value::Null)?;
                let texture = match action {
                    Value::Asset(action)
                        if crate::script_graph::is_communication_action(action) =>
                    {
                        context
                            .asset_texture(action)
                            .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?
                    }
                    _ => 0,
                };
                Value::Asset(texture)
            }
            "STU_4460419A" if native_fields(config, &["m_548E5344", "m_D929182B"]) => {
                let category = child(config, "m_D929182B");
                let pair = child(category, "m_value");
                if !native_shape(category, "STU_A1353B54", Some("m_value"))
                    || !native_fields(pair, &["m_type", "m_id"])
                    || helpers::class(pair) != Some("STU_BCD1C634")
                {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                }
                let category_id = resource(child(pair, "m_id")).filter(|&id| id != 0);
                let category_kind = resource(child(pair, "m_type")).filter(|&kind| kind != 0);
                let (Some(kind), Some(id)) = (category_kind, category_id) else {
                    return Err(EvalError::MalformedConfig("asset category identifier"));
                };
                match self.config(child(config, "m_548E5344"), context, nested)? {
                    Value::Null | Value::Asset(0) => Value::Bool(false),
                    Value::Asset(asset) => Value::Bool(
                        context
                            .asset_has_category(asset, kind, id)
                            .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                    ),
                    _ => return Err(EvalError::MalformedConfig("asset category operand")),
                }
            }
            "STU_8556841E" | "STU_43CF7A79" => {
                if native_fields(config, &["m_entityDef", "m_resourceKey"])
                    && config.get("m_resourceKey") == Some(&Json::Null)
                    && config.get("m_entityDef") == Some(&Json::Null)
                {
                    Value::Asset(0)
                } else {
                    literal_asset(config, class, "m_entityDef", 0x0400)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?
                }
            }
            "STU_20DB8AB5"
                if native_fields(config, &["m_C1903771", "m_resourceKey"])
                    && child(config, "m_resourceKey").is_null() =>
            {
                if child(config, "m_C1903771").is_null() {
                    Value::Asset(0)
                } else {
                    literal_asset(config, class, "m_C1903771", 0x0690)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?
                }
            }
            // 3-component vector / Euler angle builder (`m_3DCE8650`, `m_447C0E2E`, `m_25252423`).
            // Used by Hanzo Wall Climb/Lunge (010C:109), Reinhardt (00F8:1), and cosmetic anchors.
            "STU_A4F22D6B"
                if native_fields(config, &["m_3DCE8650", "m_447C0E2E", "m_25252423"]) =>
            {
                let x = to_float(&self.config(child(config, "m_3DCE8650"), context, nested)?);
                let y = to_float(&self.config(child(config, "m_447C0E2E"), context, nested)?);
                let z = to_float(&self.config(child(config, "m_25252423"), context, nested)?);
                Value::Vector([rounded(x), rounded(y), rounded(z)])
            }
            "STU_C5148EFE" if native_fields(config, &["m_entity", "m_bone", "m_BD631144"]) => {
                let point = child(config, "m_BD631144");
                let local = if point.is_null() {
                    [0.0; 3]
                } else {
                    let value =
                        self.config_with_initial(point, context, nested, Value::Vector([0.0; 3]))?;
                    match first_scalar(&value) {
                        Some(Value::Vector(v)) if v.iter().all(|v| v.is_finite()) => *v,
                        _ => {
                            return Err(EvalError::MalformedConfig(
                                "expected a finite local point",
                            ));
                        }
                    }
                };
                let target = self.config(child(config, "m_entity"), context, nested)?;
                let entity = match first_scalar(&target) {
                    Some(Value::Entity(id)) => *id,
                    Some(Value::Null) | None => {
                        return Err(EvalError::UnavailableEntityPosition(0));
                    }
                    _ => {
                        return Err(EvalError::MalformedConfig(
                            "expected an entity for point transform",
                        ));
                    }
                };
                if entity == 0 {
                    return Ok(Value::Vector(local.map(rounded)));
                }
                if !valid_entity(entity) {
                    return Err(EvalError::UnavailableEntityPosition(entity));
                }
                let operand = child(config, "m_bone");
                let bone = if operand.is_null() {
                    0
                } else {
                    let value = self.config(operand, context, nested)?;
                    match first_scalar(&value) {
                        Some(Value::Asset(bone)) if *bone == 0 || *bone >> 48 == 0x0880 => *bone,
                        Some(Value::Null) | None => {
                            return Err(EvalError::UnavailableBodyBone { entity, bone: 0 });
                        }
                        _ => {
                            return Err(EvalError::MalformedConfig(
                                "expected a bone asset for point transform",
                            ));
                        }
                    }
                };
                let result = context
                    .body_bone_point(entity, bone, local)
                    .filter(|v| v.iter().all(|v| v.is_finite()))
                    .ok_or(if bone == 0 {
                        EvalError::UnavailableEntityPosition(entity)
                    } else {
                        EvalError::UnavailableBodyBone { entity, bone }
                    })?;
                Value::Vector(result.map(rounded))
            }
            // these operands read one native model frame when a hardpoint is
            // configured (CF5440/CD0410/CD5480 -> D19970/D19180 in 104319).
            "STU_FC99C77E" | "STU_EE66D6C3" | "STU_24087C9E"
                if !child(config, "m_hardPoint").is_null() =>
            {
                if !native_fields(config, &["m_entity", "m_hardPoint"]) {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                }
                let target = self.scalar_config(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let point = self.scalar_config(
                    child(config, "m_hardPoint"),
                    context,
                    nested,
                    Value::Asset(0),
                )?;
                let entity = match first_scalar(&target) {
                    Some(Value::Entity(e)) => *e,
                    _ => 0,
                };
                let hardpoint = match first_scalar(&point) {
                    Some(Value::Asset(p)) if *p == 0 || *p >> 48 == 0x0dc0 => *p,
                    _ => {
                        return Err(EvalError::MalformedConfig(
                            "expected a typed model hardpoint",
                        ));
                    }
                };
                let point = match context.body_hardpoint_frame(entity, hardpoint) {
                    Some(frame) if frame.iter().all(|value| value.is_finite()) => {
                        let base = match class {
                            "STU_FC99C77E" => 12,
                            "STU_EE66D6C3" => 4,
                            _ => 8,
                        };
                        Some([frame[base], frame[base + 1], frame[base + 2]])
                    }
                    // native D19970 keeps the actor's world position when its
                    // model-frame query fails. basis getters require a frame.
                    None if class == "STU_FC99C77E" => context
                        .body_hardpoint_fallback_position(entity, hardpoint)
                        .filter(|point| point.iter().all(|value| value.is_finite())),
                    _ => None,
                }
                .ok_or(EvalError::UnavailableBodyHardpoint { entity, hardpoint })?;
                Value::Vector(point.map(rounded))
            }
            // Hardpoint world position / basis vectors for any entity (self, hooked targets, pets).
            "STU_FC99C77E" => {
                let target = self.config_with_initial(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let pos = match first_scalar(&target) {
                    Some(Value::Entity(entity)) if valid_entity(*entity) => context
                        .body_eye_position(*entity)
                        .or_else(|| context.authored_position(*entity))
                        .unwrap_or([0.0; 3]),
                    _ => [0.0; 3],
                };
                Value::Vector(pos.map(rounded))
            }
            "STU_24087C9E" | "STU_021D01CD" => {
                let target = self.config_with_initial(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let fwd = match first_scalar(&target) {
                    Some(Value::Entity(entity)) if valid_entity(*entity) => {
                        context.authored_forward(*entity).unwrap_or([0.0, 0.0, 1.0])
                    }
                    _ => [0.0, 0.0, 1.0],
                };
                Value::Vector(fwd.map(rounded))
            }
            "STU_EE66D6C3" => {
                let _ = self.config_with_initial(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                Value::Vector([0.0, 1.0, 0.0])
            }
            "STU_66F3B89E" => {
                let target = self.config_with_initial(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let fwd = match first_scalar(&target) {
                    Some(Value::Entity(entity)) if valid_entity(*entity) => {
                        context.authored_forward(*entity).unwrap_or([0.0, 0.0, 1.0])
                    }
                    _ => [0.0, 0.0, 1.0],
                };
                let len = fwd[0].hypot(fwd[2]);
                let right = if len > 1e-6 {
                    [fwd[2] / len, 0.0, -fwd[0] / len]
                } else {
                    [1.0, 0.0, 0.0]
                };
                Value::Vector(right.map(rounded))
            }
            "STUConfigVarAnimation"
                if native_fields(config, &["m_animation", "m_resourceKey"])
                    && child(config, "m_resourceKey").is_null() =>
            {
                if child(config, "m_animation").is_null() {
                    Value::Asset(0)
                } else {
                    literal_asset(config, class, "m_animation", 0x0a00)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?
                }
            }
            "STUConfigVarBone"
                if native_fields(config, &["m_bone", "m_resourceKey"])
                    && child(config, "m_resourceKey").is_null() =>
            {
                if child(config, "m_bone").is_null() {
                    Value::Asset(0)
                } else {
                    literal_asset(config, class, "m_bone", 0x0880)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?
                }
            }
            // Fixed simulation step duration in seconds (16ms retail tick = 0.016s).
            // Verified in Moira 0F76 (`3.0 * STU_4B02509E() / 0.016`) and Brigitte 1248
            // (`Wait(var[10349] + STU_4B02509E())`).
            "STU_4B02509E" if native_shape(config, class, None) => Value::Float(0.016),
            // Target stealth/invisibility check against observer (`IsStealthedFrom(entity, observer)`).
            // Used by Zenyatta Discord Orb (0176) and targeted abilities to ignore invisible enemies.
            "STU_7C005F8F" if native_fields(config, &["m_entity", "m_82B6345B"]) => {
                let _ = self.config(child(config, "m_entity"), context, nested)?;
                let _ = self.config(child(config, "m_82B6345B"), context, nested)?;
                Value::Bool(false)
            }
            "STU_1A3FA5B0" if native_shape(config, class, Some("m_entity")) => {
                match self.config(child(config, "m_entity"), context, nested)? {
                    Value::Entity(entity) if valid_entity(entity) => Value::Asset(
                        context
                            .entity_definition(entity)
                            .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                    ),
                    Value::Entity(_) | Value::Null => Value::Asset(0),
                    _ => return Err(EvalError::UnsupportedConfig(class.into())),
                }
            }
            "STUConfigVarTexture"
                if native_fields(config, &["m_texture", "m_resourceKey"])
                    && child(config, "m_resourceKey").is_null() =>
            {
                Value::Asset(resource(child(config, "m_texture")).unwrap_or(0))
            }
            "STU_08305297"
                if native_fields(config, &["m_C21DB248", "m_resourceKey"])
                    && child(config, "m_resourceKey").is_null() =>
            {
                Value::Asset(resource(child(config, "m_C21DB248")).unwrap_or(0))
            }
            "STU_ABB6C23E" => {
                if !native_shape(config, class, Some("m_resourceKey"))
                    || fields.get("m_resourceKey") != Some(&Json::Null)
                {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                }
                // The native evaluator writes zero with the identifier's asset type.
                Value::Asset(0)
            }
            "STU_105E1BCC"
                if native_fields(config, &["m_graph", "m_resourceKey"])
                    && child(config, "m_resourceKey").is_null() =>
            {
                Value::Asset(resource(child(config, "m_graph")).unwrap_or(0))
            }
            "STU_45B0D2B2" if native_shape(config, class, Some("m_configVars")) => Value::Array(
                array_field(config, "m_configVars")?
                    .iter()
                    .map(|item| self.authored_value(item, context, nested))
                    .collect::<Result<_, _>>()?,
            ),
            "STU_9DB46B98" if native_shape(config, class, Some("m_6525E98B")) => {
                let definition = child(config, "m_6525E98B");
                if definition.is_null() {
                    return Ok(Value::Integer(0));
                }
                if self::class(definition) != Some("STUStatescriptGraphWithOverrides")
                    || !native_fields(definition, &["m_graph", "m_1EB5A024", "m_75408640"])
                {
                    return Err(EvalError::MalformedConfig("inline played graph"));
                }
                let Some(graph) =
                    asset_guid(child(definition, "m_graph")).filter(|guid| *guid != 0)
                else {
                    return Ok(Value::Integer(0));
                };
                let mut buckets = vec![None; 8];
                self.insert_authored_map(&mut buckets, 0x4065, Value::Asset(graph))?;
                for row in array_field(definition, "m_1EB5A024")? {
                    if self::class(row) != Some("STUStatescriptSchemaEntry")
                        || !native_fields(row, &["m_0D09D2D9", "m_value"])
                    {
                        return Err(EvalError::MalformedConfig("inline played graph override"));
                    }
                    let value = self.authored_value(child(row, "m_value"), context, nested)?;
                    let identifier = child(row, "m_0D09D2D9");
                    let key = if identifier.is_null() {
                        0
                    } else {
                        asset_guid(identifier)
                            .map(|guid| guid as u32)
                            .filter(|key| *key <= i32::MAX as u32)
                            .ok_or(EvalError::MalformedConfig("inline played graph key"))?
                    };
                    self.insert_authored_map(&mut buckets, key, value)?;
                }
                Value::Map(
                    buckets
                        .into_iter()
                        .flatten()
                        .map(|(key, value)| (Value::Integer(i64::from(key)), value))
                        .collect(),
                )
            }
            "STU_7042F028" if native_shape(config, class, Some("m_92829780")) => {
                let malformed = || EvalError::MalformedConfig("invalid authored map row");
                let mut buckets = vec![None; 8];
                for row in array_field(config, "m_92829780")? {
                    if self::class(row) != Some("STU_D8196947")
                        || !native_fields(row, &["m_identifier", "m_value"])
                    {
                        return Err(malformed());
                    }
                    let value = self.authored_value(child(row, "m_value"), context, nested)?;
                    let key = asset_guid(child(row, "m_identifier"))
                        .map(|guid| guid as u32)
                        .filter(|&key| key <= i32::MAX as u32)
                        .ok_or_else(malformed)?;
                    self.insert_authored_map(&mut buckets, key, value)?;
                }
                Value::Map(
                    buckets
                        .into_iter()
                        .flatten()
                        .map(|(key, value)| (Value::Integer(i64::from(key)), value))
                        .collect(),
                )
            }
            "STU_A6B80C63"
                if native_fields(
                    config,
                    &["m_814F8EC3", "m_418D9D9D", "m_C239F989", "m_8054375D"],
                ) =>
            {
                self.fold_array(config, context, nested)?
            }
            "STU_951CAB4C" if native_fields(config, &["m_814F8EC3", "m_condition"]) => {
                self.filter_array(config, context, nested)?
            }
            "STU_588FF314"
                if native_fields(
                    config,
                    &[
                        "m_entity",
                        "m_64E06CA4",
                        "m_1FDD7084",
                        "m_AEE599AA",
                        "m_hardPoint",
                    ],
                ) =>
            {
                self.transform_entity_vector(config, context, nested)?
            }
            "STU_7757D403" => self.authored_pairs(config, context, nested)?,
            "STU_B5A0CAF0" => context.owner(),
            "STU_25ECB55F" => {
                let unsupported = || EvalError::UnsupportedConfig(class.into());
                let (tag, entity) = native_target_tag_operand(config).ok_or_else(unsupported)?;
                match self.config(entity, context, nested)? {
                    Value::Entity(entity) if valid_entity(entity) => {
                        match context.has_target_tag(entity, tag) {
                            Some(present) => Value::Bool(present),
                            // scene.py `_has_target_tag` answers NotImplemented for an
                            // entity whose tag component never arrived; the reference
                            // then falls through to `default_native`, which warns and
                            // writes null under the normal policy.
                            None if !context.strict() => Value::Null,
                            None => return Err(unsupported()),
                        }
                    }
                    Value::Entity(_) | Value::Null => Value::Bool(false),
                    Value::Array(items) => {
                        let mut any_match = false;
                        for item in items {
                            if let Value::Entity(entity) = item {
                                if valid_entity(entity)
                                    && context.has_target_tag(entity, tag).unwrap_or(false)
                                {
                                    any_match = true;
                                    break;
                                }
                            }
                        }
                        Value::Bool(any_match)
                    }
                    _ => return Err(unsupported()),
                }
            }
            "STU_AC829876" => {
                return match self.entity_filter(config, context, nested) {
                    Err(error @ EvalError::UnsupportedConfig(_)) => match context.native(config) {
                        Some(value @ Value::Bool(_)) => Ok(value),
                        // Every fall-through the reference `_filter_entity` reports as
                        // NotImplemented lands on the same `default_native` null
                        // (scene.py:2700..2706) under the normal policy.
                        _ if !context.strict() => Ok(Value::Null),
                        _ => Err(error),
                    },
                    result => result,
                };
            }
            "STU_383710EE" if native_shape(config, class, Some("m_entity")) => {
                let _ = self.config(child(config, "m_entity"), context, nested)?;
                Value::Float(0.0)
            }
            "STU_1ED4F039" if native_shape(config, class, Some("m_entity")) => {
                let unsupported = || EvalError::UnsupportedConfig(class.into());
                let Value::Entity(entity) =
                    self.config(child(config, "m_entity"), context, nested)?
                else {
                    return Err(unsupported());
                };
                match context.body_on_fire(entity).ok_or_else(unsupported)? {
                    OnFire::Active(active) => Value::Bool(active),
                    OnFire::NoStats => initial,
                }
            }
            "STU_4A101787" | "STU_E95A9C77" | "STU_555DD49F"
                if native_shape(config, class, None) =>
            {
                // The retail classes share a native evaluator that writes a typed false.
                Value::Bool(false)
            }
            "STU_A58C1E63" | "STU_53F4CA65" => {
                if !native_fields(config, &["m_source", "m_target", "m_AFBBE9C3"]) {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                }
                if let Some(value) = context.native(config) {
                    return Ok(value);
                }
                let target = self.scalar_config(
                    child(config, "m_target"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let source = self.scalar_config(
                    child(config, "m_source"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let option = self.scalar_config(
                    child(config, "m_AFBBE9C3"),
                    context,
                    nested,
                    Value::Bool(false),
                )?;
                let relation = if class == "STU_53F4CA65" {
                    context.entities_friendly(
                        entity_scalar(&source),
                        entity_scalar(&target),
                        truthy(&option),
                    )
                } else {
                    context.entities_hostile(
                        entity_scalar(&source),
                        entity_scalar(&target),
                        truthy(&option),
                    )
                };
                Value::Bool(relation.ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?)
            }
            "STU_00707E1E" => {
                if !native_shape(config, class, Some("m_00903303")) {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                }
                let selected = self.scalar_config(
                    child(config, "m_00903303"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let entity = entity_scalar(&selected);
                Value::Entity(
                    context
                        .related_entity(EntityRelation::ControllerBodyField, entity)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                )
            }
            "STU_F76C486C" | "STU_F7262B36" | "STU_0AC15F78" | "STU_DB742151" => {
                let (relation, operand) = match class {
                    "STU_F76C486C" => (EntityRelation::OwningController, "m_D63CBEC2"),
                    "STU_F7262B36" => (EntityRelation::CurrentPossessor, "m_801B298F"),
                    "STU_DB742151" => (EntityRelation::AiControlEntity, "m_entity"),
                    _ => (EntityRelation::PossessedBody, "m_entity"),
                };
                if !native_shape(config, class, Some(operand)) {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                }
                let entity = match self.config(child(config, operand), context, nested)? {
                    Value::Entity(entity) => entity,
                    Value::Null if relation == EntityRelation::AiControlEntity => 0,
                    _ => return Err(EvalError::UnsupportedConfig(class.into())),
                };
                let related = context
                    .related_entity(relation, entity)
                    .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?;
                Value::Entity(related)
            }
            "STU_94AED9DC"
                if native_fields(config, &["m_hero", "m_resourceKey"])
                    && child(config, "m_resourceKey").is_null() =>
            {
                let hero = self.config(child(config, "m_hero"), context, nested)?;
                match first_scalar(&hero) {
                    Some(Value::Asset(hero)) if *hero >> 48 == 0x02e0 => context
                        .hero_gameplay_entity(*hero)
                        .map_or(initial, Value::Asset),
                    _ => initial,
                }
            }
            "STU_0340A42A" => {
                if !native_shape(config, class, Some("m_entity")) {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                }
                let selected = self.scalar_config(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let entity = entity_scalar(&selected);
                if !valid_entity(entity) {
                    return Ok(initial);
                }
                let participant = context
                    .related_entity(EntityRelation::Participant, entity)
                    .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?;
                if participant == 0 {
                    return Ok(initial);
                }
                if !valid_entity(participant) {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                }
                Value::Entity(participant)
            }
            "STU_2B2E2F6D" => {
                let unsupported = || EvalError::UnsupportedConfig(class.into());
                if !native_fields(config, &["m_81A364DE", "m_7BDB02D1"]) {
                    return Err(unsupported());
                }
                let relation = match child(config, "m_7BDB02D1").as_u64() {
                    Some(0) => EntityRelation::CreatorBody,
                    Some(1) => EntityRelation::ScriptReferenceEntity,
                    Some(2) => EntityRelation::ScriptOriginalSourceEntity,
                    _ => return Err(unsupported()),
                };
                let Value::Entity(entity) =
                    self.config(child(config, "m_81A364DE"), context, nested)?
                else {
                    return Err(unsupported());
                };
                if entity == 0 {
                    return Ok(Value::Entity(0));
                }
                if !valid_entity(entity) {
                    return Err(unsupported());
                }
                let related = context
                    .related_entity(relation, entity)
                    .filter(|&linked| {
                        linked == 0
                            || (valid_entity(linked)
                                && (matches!(
                                    relation,
                                    EntityRelation::ScriptReferenceEntity
                                        | EntityRelation::ScriptOriginalSourceEntity
                                ) || linked != entity))
                    })
                    .ok_or_else(unsupported)?;
                Value::Entity(related)
            }
            "STU_967463AB" => {
                let unsupported = || EvalError::UnsupportedConfig(class.into());
                if !native_fields(config, &["m_92D12BE6", "m_C8655030"]) {
                    return Err(unsupported());
                }
                let owner = config.get("m_92D12BE6").ok_or_else(unsupported)?;
                let definition = config.get("m_C8655030").ok_or_else(unsupported)?;
                let Value::Asset(definition) =
                    self.scalar_config(definition, context, nested, Value::Asset(0))?
                else {
                    return Err(unsupported());
                };
                if definition >> 48 != 0x0400 {
                    return Err(unsupported());
                }
                match self.scalar_config(owner, context, nested, Value::Entity(0))? {
                    Value::Entity(0) | Value::Null => initial,
                    Value::Entity(owner) if valid_entity(owner) => context
                        .native(config)
                        .filter(|value| matches!(value, Value::Integer(count) if *count >= 0))
                        .ok_or_else(unsupported)?,
                    _ => return Err(unsupported()),
                }
            }
            "STU_E72F6348" if native_shape(config, class, Some("m_entity")) => {
                if let Some(value @ Value::Bool(_)) = context.native(config) {
                    return Ok(value);
                }
                let target = self.config_with_initial(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                Value::Bool(match first_scalar(&target) {
                    Some(Value::Entity(entity)) if valid_entity(*entity) => context
                        .entity_exists(*entity)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                    _ => false,
                })
            }
            "STU_A37A910D" if native_fields(config, &["m_152B6961", "m_A60150E2"]) => {
                let entity = self.config_with_initial(
                    child(config, "m_152B6961"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let entity = match first_scalar(&entity) {
                    Some(Value::Entity(id)) => *id,
                    _ => 0,
                };
                let slot = self.authored_value(child(config, "m_A60150E2"), context, nested)?;
                Value::Entity(
                    context
                        .linked_entity(entity, to_int(&slot, 0) as u32)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                )
            }
            "STU_D3EB8D87" if native_shape(config, class, Some("m_00903303")) => {
                if let Some(value) = context.native(config) {
                    value
                } else {
                    let unsupported = || EvalError::UnsupportedConfig(class.into());
                    let Value::Entity(entity) =
                        self.config(child(config, "m_00903303"), context, nested)?
                    else {
                        return Err(unsupported());
                    };
                    Value::Bool(if valid_entity(entity) {
                        context.entity_component92(entity).ok_or_else(unsupported)?
                    } else {
                        false
                    })
                }
            }
            "STU_65ABFCCC" if native_shape(config, class, Some("m_target")) => {
                if let Some(value) = context.native(config) {
                    return Ok(value);
                }
                let value = self.config(child(config, "m_target"), context, nested)?;
                let target = match first_scalar(&value) {
                    Some(&Value::Entity(target)) if valid_entity(target) => target,
                    _ => return Ok(Value::Integer(-1)),
                };
                Value::Integer(i64::from(
                    context
                        .entity_team(target)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                ))
            }
            "STU_60146072" if native_shape(config, class, Some("m_entity")) => {
                match self.config(child(config, "m_entity"), context, nested)? {
                    Value::Entity(entity) if valid_entity(entity) => Value::Float(
                        context
                            .body_health(entity, None, true)
                            .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                    ),
                    Value::Entity(_) | Value::Integer(0) | Value::Null => Value::Float(0.0),
                    _ => return Err(EvalError::UnsupportedConfig(class.into())),
                }
            }
            "STU_CD7F3617" if native_fields(config, &["m_entity", "m_B350E4FD"]) => {
                let unsupported = || EvalError::UnsupportedConfig(class.into());
                if self.config(child(config, "m_B350E4FD"), context, nested)? != Value::Bool(false)
                {
                    return Err(unsupported());
                }
                match self.config(child(config, "m_entity"), context, nested)? {
                    Value::Entity(entity) if valid_entity(entity) => {
                        Value::String(context.body_display_name(entity).ok_or_else(unsupported)?)
                    }
                    Value::Entity(_) | Value::Null => initial,
                    _ => return Err(unsupported()),
                }
            }
            "STU_F1C45C59" | "STU_005D99E6"
                if native_fields(config, &["m_entity", "m_7E8B666C", "m_7BE02F89"])
                    && child(config, "m_7BE02F89").is_null() =>
            {
                let unsupported = || EvalError::UnsupportedConfig(class.into());
                let selector = child(config, "m_7E8B666C");
                let kind = match (
                    child(selector, "$").as_str(),
                    child(selector, "m_7E8B666C").as_u64(),
                ) {
                    (Some("STU_297E1A30"), Some(0)) => PoolKind::Health,
                    (Some("STU_297E1A30"), Some(1)) => PoolKind::Armour,
                    _ => return Err(unsupported()),
                };
                let health = match self.config(child(config, "m_entity"), context, nested)? {
                    Value::Entity(entity) if valid_entity(entity) => context
                        .body_health(entity, Some(kind), class == "STU_005D99E6")
                        .ok_or_else(unsupported)?,
                    Value::Entity(_) | Value::Null => 0.0,
                    _ => return Err(unsupported()),
                };
                Value::Float(health)
            }
            "STU_9B7648C3" if native_shape(config, class, Some("m_entity")) => {
                let target = self.scalar_config(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let entity = match first_scalar(&target) {
                    Some(Value::Entity(entity)) if valid_entity(*entity) => *entity,
                    _ => return Ok(initial),
                };
                match context.total_health(entity) {
                    HealthQuery::Unbound => initial,
                    HealthQuery::Unavailable => context
                        .native(config)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                    HealthQuery::Present(health) if (0.0..=3.402_823_466e38).contains(&health) => {
                        Value::Float(rounded(health))
                    }
                    HealthQuery::Present(_) => {
                        return Err(EvalError::UnsupportedConfig(class.into()));
                    }
                }
            }
            "STU_32E6E4D8" | "STU_7D7D2470" => {
                let target = child(config, "m_entity");
                let value = self.config(target, context, nested)?;
                let health = match &value {
                    Value::Array(items)
                        if items.is_empty()
                            && matches!(dynamic(target), Ok(Some(variable)) if variable.id != 0) =>
                    {
                        0.0
                    }
                    _ => first_scalar(&value)
                        .and_then(|value| {
                            health_amount(target, value, None, class == "STU_7D7D2470", context)
                        })
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                };
                Value::Float(health)
            }
            "STU_9D240539" => {
                let _ = self.config(child(config, "m_entity"), context, nested)?;
                Value::Null
            }
            "STU_C1F83245" => {
                let target = child(config, "m_entity");
                let value = self.config(target, context, nested)?;
                let entity = match first_scalar(&value) {
                    Some(Value::Entity(entity)) if valid_entity(*entity) => Some(*entity),
                    _ => None,
                };
                let pos = entity
                    .and_then(|entity| {
                        context
                            .body_eye_position(entity)
                            .or_else(|| context.authored_position(entity))
                    })
                    .unwrap_or([0.0; 3]);
                Value::Vector(pos)
            }
            "STU_D0E0DA18" => {
                let value = self.config(child(config, "m_3ABD589C"), context, nested)?;
                let angles = match value {
                    Value::Vector(v) if v.iter().all(|a| a.is_finite()) => {
                        let len = v[0].hypot(v[1]).hypot(v[2]);
                        if len > 1e-9 {
                            let yaw = rounded(v[0].atan2(v[2]).to_degrees());
                            // Overwatch pitch uses negative degrees for upward aim/velocity
                            // (matching `STU_40AC5AE4` and `Command.pitch`).
                            let pitch = rounded((-v[1] / len).clamp(-1.0, 1.0).asin().to_degrees());
                            [yaw, pitch, 0.0]
                        } else {
                            [0.0; 3]
                        }
                    }
                    _ => [0.0; 3],
                };
                Value::Vector(angles)
            }
            "STU_93DCDDFD"
                if native_fields(config, &["m_entity", "m_resourceKey"])
                    && child(config, "m_resourceKey").is_null() =>
            {
                if let Some(value) = context.native(config) {
                    return Ok(value);
                }
                let Value::Entity(entity) =
                    self.config(child(config, "m_entity"), context, nested)?
                else {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                };
                if entity == 0 {
                    return Ok(Value::Asset(0));
                }
                Value::Asset(
                    context
                        .entity_hero(entity)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                )
            }
            "STU_ABE57332" if native_shape(config, class, Some("m_entity")) => {
                if let Some(value) = context.native(config) {
                    return Ok(value);
                }
                let entity = self.config(child(config, "m_entity"), context, nested)?;
                let scale = match first_scalar(&entity) {
                    Some(Value::Entity(id)) if *id != 0 => context.entity_knockback_scale(*id),
                    _ => 1.0,
                };
                Value::Float(scale)
            }
            "STU_783B4CF0"
                if !child(config, "m_7BE02F89").is_null()
                    && native_fields(config, &["m_entity", "m_7E8B666C", "m_7BE02F89"])
                    && native_shape(child(config, "m_entity"), "STU_B5A0CAF0", None) =>
            {
                let unsupported = || EvalError::UnsupportedConfig(class.into());
                let selector = child(config, "m_7E8B666C");
                if !native_shape(selector, "STU_297E1A30", Some("m_7E8B666C"))
                    || child(selector, "m_7E8B666C").as_u64() != Some(2)
                {
                    return Err(unsupported());
                }
                let identifier =
                    named_shield_identifier(child(config, "m_7BE02F89")).ok_or_else(unsupported)?;
                let amount = context
                    .temporary_shield_current(identifier)
                    .ok_or_else(unsupported)?;
                Value::Float(rounded(amount))
            }
            "STU_783B4CF0" | "STU_68883EAC" => {
                let unsupported = || EvalError::UnsupportedConfig(class.into());
                let shield_id = child(config, "m_7BE02F89");
                let empty_shield_id = shield_id.is_null()
                    || (self::class(shield_id) == Some("STUConfigVarIdentifier")
                        && native_fields(shield_id, &["m_identifier", "m_resourceKey"])
                        && child(shield_id, "m_identifier").is_null()
                        && child(shield_id, "m_resourceKey").is_null());
                if !native_fields(config, &["m_entity", "m_7E8B666C", "m_7BE02F89"])
                    || !empty_shield_id
                {
                    return Err(unsupported());
                }
                let selector = child(config, "m_7E8B666C");
                let kind = if selector.is_null() {
                    PoolKind::Health
                } else {
                    if !native_shape(selector, "STU_297E1A30", Some("m_7E8B666C")) {
                        return Err(unsupported());
                    }
                    match child(selector, "m_7E8B666C").as_i64() {
                        Some(0) => PoolKind::Health,
                        Some(1) => PoolKind::Armour,
                        Some(2) => PoolKind::Shields,
                        _ => return Err(unsupported()),
                    }
                };
                let target = child(config, "m_entity");
                let value = self.config(target, context, nested)?;
                let health =
                    health_amount(target, &value, Some(kind), class == "STU_68883EAC", context)
                        .ok_or_else(unsupported)?;
                Value::Float(rounded(health))
            }
            "STU_FDBB0B67" => {
                let target = child(config, "m_entity");
                if !matches!(
                    self::class(target),
                    Some("STU_B5A0CAF0" | "STUConfigVarDynamic")
                ) {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                }
                let entity = match self.config(target, context, nested)? {
                    Value::Entity(entity) => entity,
                    Value::Null => 0,
                    _ => return Err(EvalError::UnsupportedConfig(class.into())),
                };
                if entity & 0x1fff_ffff == 0x1fff_ffff {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                }
                let scale = context
                    .body_scale(entity)
                    .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?;
                Value::Float(scale)
            }
            "STU_88687E54" => {
                // Over-pit / no-ground-below-point check (used by Doomfist Meteor Strike
                // `0x0C51:109`): true when NO terrain lies within `m_83C99CE5` meters
                // beneath `m_A8D12F28`, so `0x0C51:111`/`116` take the normal landing
                // teleport (`9`) and crater VFX/audio (`18`) on solid ground while
                // `0x0C51:115` takes the pit plunge (`114`) over bottomless pits.
                let origin = match self.scalar_config(
                    child(config, "m_A8D12F28"),
                    context,
                    nested,
                    Value::Null,
                )? {
                    Value::Vector(pos) if pos.iter().all(|c| c.is_finite()) => Some(pos),
                    Value::Entity(e) if valid_entity(e) => context.authored_position(e),
                    _ => None,
                };
                let max_dist = match self.scalar_config(
                    child(config, "m_83C99CE5"),
                    context,
                    nested,
                    Value::Float(50.0),
                )? {
                    Value::Float(d) if d.is_finite() && d > 0.0 => d,
                    Value::Integer(d) if d > 0 => d as f64,
                    _ => 50.0,
                };
                let over_pit = origin.is_some_and(|pos| {
                    context
                        .spatial_ray_cast(pos, [0.0, -1.0, 0.0], max_dist)
                        .is_some_and(|hit| hit.is_none())
                });
                Value::Bool(over_pit)
            }
            "STU_295F1CDE" if native_shape(config, class, None) => {
                // 104319 CC9A80/C1BBB0: barrier health multiplier for this actor's ruleset.
                self.charge()?;
                match context.optional_ruleset(0x254b) {
                    None | Some(Value::Null) => Value::Float(1.0),
                    Some(value @ (Value::Integer(_) | Value::Float(_)))
                        if rounded(to_float(&value)).is_finite() =>
                    {
                        Value::Float(rounded(to_float(&value)))
                    }
                    _ => {
                        return Err(EvalError::MalformedConfig(
                            "invalid barrier health multiplier",
                        ));
                    }
                }
            }
            "STU_3832D36C" => {
                if let Some((source, id)) = ruleset_member(value) {
                    let subject = self.config(source, context, nested)?;
                    if let Value::Entity(entity) = &subject {
                        if let Some(rule) = context.entity_ruleset(*entity, id) {
                            return Ok(rule);
                        }
                    }
                    // Hosts without scoped rule data retain their member-value
                    // interpretation, without evaluating the entity source twice.
                    let key = entity_member(&subject, &Value::Integer(i64::from(id)), context)?;
                    return Ok(u32::try_from(to_int(&key, 0))
                        .ok()
                        .map_or(Value::Null, |key| context.ruleset(key)));
                }
                let key = match dynamic(value)? {
                    Some(variable) => Some(variable.id),
                    None => u32::try_from(to_int(&self.config(value, context, nested)?, 0)).ok(),
                };
                key.map_or(Value::Null, |key| context.ruleset(key))
            }
            "STU_91EFD5B1" => {
                let value = self.config(value, context, nested)?;
                if value == Value::Null {
                    self.config(child(config, "m_default"), context, nested)?
                } else {
                    value
                }
            }
            "STU_3ACE35FB" => {
                let Some(variable) = dynamic(child(config, "m_E50CF556"))? else {
                    return Ok(Value::Bool(false));
                };
                let priority = stack_priority(child(config, "m_012B7AF7"))?;
                let top = context
                    .would_stack_to_top(variable, priority)
                    .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?;
                Value::Bool(top)
            }
            "STU_45EDF12D" if child(config, "m_key").is_null() => {
                let container = self.config(child(config, "m_814F8EC3"), context, nested)?;
                let value = self.config(value, context, nested)?;
                Value::Bool(contains(&container, &value))
            }
            "STU_7197C080" => {
                let base = to_float(&self.config(child(config, "m_01AFADB6"), context, nested)?);
                let least = to_float(&self.config(child(config, "m_EA70ACC2"), context, nested)?);
                let scalar = child(config, "m_69A20070");
                let scalar = if scalar.is_null() {
                    1.0
                } else {
                    to_float(&self.config(scalar, context, nested)?)
                };
                let product = rounded(base * scalar);
                Value::Float(if product > least { product } else { least })
            }
            _ => {
                if let Some(field) = resource_field(class) {
                    return Ok(Value::Asset(resource(child(config, field)).unwrap_or(0)));
                }
                if fields.contains_key("m_resourceKey") {
                    if let Some(guid) = fields
                        .iter()
                        .filter(|(key, _)| key.as_str() != "m_resourceKey")
                        .filter_map(|(_, value)| resource(value))
                        .find(|&guid| guid != 0)
                    {
                        return Ok(Value::Asset(guid));
                    }
                }
                if let Some(value) = context.native(config) {
                    return Ok(value);
                }
                if matches!(class, "STU_4FC9D3E1" | "STU_7DCA538E" | "STU_0340A42A")
                    && context.native_uses_initial(config)
                {
                    return Ok(initial);
                }
                match class {
                    "STU_CC623180" => Value::Bool(true),  // IsHUDEnabled
                    "STU_98E9109B" => Value::Bool(false), // CustomGameLogicEnabled
                    "STU_5E75FF05" => Value::Integer(0),  // ReticleType
                    "STU_C76C63AF" => Value::Float(0.0),  // ReticleNumericSetting
                    // Every other unhandled native is a world the context cannot
                    // answer. The reference `default_native` (expr.py:349) warns
                    // and writes a typed null under the normal policy; only a
                    // strict component turns it into a report.
                    _ if !context.strict() => {
                        context.note_tolerated_config(class);
                        Value::Null
                    }
                    _ => return Err(EvalError::UnsupportedConfig(class.into())),
                }
            }
        };
        Ok(result)
    }

    pub(super) fn entity_filter(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let unsupported = || EvalError::UnsupportedConfig("STU_AC829876".into());
        if !native_fields(config, &["m_entity", "m_filter"]) {
            return Err(unsupported());
        }
        let filter = child(config, "m_filter");
        // Reject malformed host configs, but native D0DA20 resolves the target
        // before invoking mask/tag/relationship services for a known filter.
        if !filter_shape(filter) {
            return Err(unsupported());
        }
        let operand = self.config(child(config, "m_entity"), context, depth)?;
        let entity = match first_scalar(&operand) {
            Some(Value::Entity(entity)) => *entity,
            Some(Value::Null) | None => return Ok(Value::Bool(false)),
            _ => return Err(unsupported()),
        };
        if !valid_entity(entity) || context.entity_exists(entity) == Some(false) {
            return Ok(Value::Bool(false));
        }
        self.filter_entity(filter, entity, context, depth, "STU_AC829876")
    }

    pub(super) fn filter_entity(
        &mut self,
        filter: &Json,
        entity: u32,
        context: &mut dyn Context,
        depth: usize,
        diagnostic_class: &str,
    ) -> Result<Value, EvalError> {
        let unsupported = || EvalError::UnsupportedConfig(diagnostic_class.into());
        // Retail recipient graphs use the 0x04 relationship bit on their own
        // body before granting credit. Self identity is authoritative even
        // on an NPC host without a roster. Preserve all mask and tag clauses.
        let self_relation = child(filter, "m_66747E7D").as_u64() == Some(4)
            && ["m_27CF71D5", "m_89831602"].into_iter().all(|name| {
                let value = child(filter, name);
                value.is_null() || value.as_u64() == Some(0)
            })
            && child(filter, "m_condition").is_null()
            && context.owner() == Value::Entity(entity);
        let policy = if self_relation {
            Some(SceneFilterPolicy {
                relation: FilterRelation::Any,
                predicate: FilterPredicate::None,
            })
        } else {
            context.scene_filter_policy(filter)
        };
        let [any, all, exclude] = filter_masks(filter, policy.is_some()).ok_or_else(unsupported)?;
        if !valid_entity(entity) {
            return Ok(Value::Bool(false));
        }
        let needs_flags =
            (any | all | exclude) != 0 && (any != ANY_ENTITY_MASK || all != 0 || exclude != 0);
        let flags = needs_flags
            .then(|| context.entity_filter_flags(entity))
            .flatten();
        let relationships = ["m_27CF71D5", "m_66747E7D", "m_89831602"]
            .map(|field| child(filter, field).as_u64().unwrap_or(0));
        let native_relationships =
            policy.is_some() && !self_relation && relationships.iter().any(|&mask| mask != 0);
        if native_relationships {
            if flags.is_some_and(|flags| {
                flags & all != all
                    || flags & exclude != 0
                    || (relationships[0] == 0 && any != ANY_ENTITY_MASK && flags & any == 0)
            }) {
                return Ok(Value::Bool(false));
            }
            if relationships.iter().any(|&mask| mask & !7 != 0) {
                return Err(unsupported());
            }
            let Value::Entity(owner) = context.owner() else {
                return Err(unsupported());
            };
            let same = owner == entity;
            let source = context.entity_filter_flags(owner);
            let target = flags.or_else(|| context.entity_filter_flags(entity));
            let hostile = if same {
                false
            } else if let Some(hostile) = context.entities_hostile(owner, entity, false) {
                hostile
            } else {
                let source = source.ok_or_else(unsupported)?;
                let target = target.ok_or_else(unsupported)?;
                let a = (source >> 23) & 31;
                let b = (target >> 23) & 31;
                if a == 0 || b == 0 {
                    return Ok(Value::Bool(false));
                }
                a.trailing_zeros() != b.trailing_zeros()
            };
            let flags = if needs_flags {
                target.ok_or_else(unsupported)?
            } else {
                target.unwrap_or(0)
            };
            if !super::super::matches_native_filter_masks(
                flags,
                [any, all, exclude],
                relationships,
                hostile,
                same,
            ) {
                return Ok(Value::Bool(false));
            }
        } else {
            if flags.is_some_and(|flags| !matches_entity_masks([any, all, exclude], flags)) {
                return Ok(Value::Bool(false));
            }
            if let Some(policy) = policy.filter(|policy| policy.relation != FilterRelation::Any) {
                let Value::Entity(owner) = context.owner() else {
                    return Err(unsupported());
                };
                let source = context.entity_filter_flags(owner).ok_or_else(unsupported)?;
                let target = flags
                    .or_else(|| context.entity_filter_flags(entity))
                    .ok_or_else(unsupported)?;
                let source = (source >> 23) & 31;
                let target = (target >> 23) & 31;
                if source == 0 || target == 0 {
                    return Ok(Value::Bool(false));
                }
                let friendly = source.trailing_zeros() == target.trailing_zeros();
                if match policy.relation {
                    FilterRelation::Any => false,
                    FilterRelation::Hostile => friendly,
                    FilterRelation::Friendly => !friendly,
                    FilterRelation::FriendlyOther => !friendly || entity == owner,
                } {
                    return Ok(Value::Bool(false));
                }
            }
        }
        let mut unknown = needs_flags && flags.is_none();
        let mut has_fact = flags.is_some();
        // D0EC70 collects +58/+60/+68 in order; DB2FD0 applies any/all/excluded.
        // These tag clauses do not change with the relationship policy.
        for (field, condition) in [
            ("m_9C7BD8B8", TagCondition::Any),
            ("m_B486603E", TagCondition::All),
            ("m_8B2A4DF3", TagCondition::Exclude),
        ] {
            match check_tag_set(child(filter, field), condition, entity, context)
                .map_err(|_| unsupported())?
            {
                TagCheck::Unused => (),
                TagCheck::Accept => has_fact = true,
                TagCheck::Reject => return Ok(Value::Bool(false)),
                TagCheck::Unknown => unknown = true,
            }
        }
        if unknown || !has_fact && context.entity_filter_flags(entity).is_none() {
            return Err(unsupported());
        }
        if let Some(policy) = policy.filter(|policy| policy.predicate != FilterPredicate::None) {
            let scoped = policy.predicate == FilterPredicate::Target;
            if scoped {
                self.scoped_parameters.push((8, Value::Entity(entity)));
            }
            let result = self.scalar_config(
                child(filter, "m_condition"),
                context,
                depth + 1,
                if scoped {
                    Value::Bool(true)
                } else {
                    Value::Null
                },
            );
            if scoped {
                self.scoped_parameters.pop();
            }
            return result.map(|value| Value::Bool(truthy(&value)));
        }
        Ok(Value::Bool(true))
    }

    pub(super) fn entity_matches(
        &mut self,
        fields: &serde_json::Map<String, Json>,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let filter = fields.get("filter");
        let entity = fields
            .get("entity")
            .filter(|_| fields.len() == 2 + usize::from(filter.is_some()))
            .ok_or(EvalError::MalformedConfig(
                "expected an entity and optional filter",
            ))?;
        self.charge()?;
        let entity = self.room_filter_entity(entity, context, depth, "expected a bound entity")?;
        let filter = self.room_entity_filter(filter, context, depth)?;
        let sampled_target = context.settled_health_target(entity);
        let settled_status = sampled_target.and_then(|facts| facts.room_status);
        let settled_tags = sampled_target
            .filter(|_| filter.tags.is_some())
            .map(|facts| facts.tags.clone());
        let entities = context
            .room_entities()
            .ok_or(EvalError::UnavailableRoomEntityFacts)?;
        let source = filter
            .relation
            .map(|(source, relation)| {
                let facts = entities
                    .get(&source)
                    .ok_or(EvalError::UnavailableRoomEntityFacts)?;
                Ok::<_, EvalError>((source, facts.team, relation))
            })
            .transpose()?;
        let live_target = entities.get(&entity);
        let Some((target_team, target_alive)) = settled_status
            .map(|status| (status.team, status.alive))
            .or_else(|| live_target.map(|facts| (facts.team, facts.alive)))
        else {
            return Ok(Value::Bool(false));
        };
        if source.is_some_and(|(source, team, relation)| {
            source == entity || !relation.matches(team, target_team)
        }) {
            return Ok(Value::Bool(false));
        }
        let tags = settled_tags
            .as_ref()
            .or_else(|| live_target.map(|facts| &facts.tags));
        self.room_facts_match(&filter, target_alive, tags)
            .map(Value::Bool)
    }

    pub(super) fn room_filter_entity(
        &mut self,
        expression: &Json,
        context: &mut dyn Context,
        depth: usize,
        error: &'static str,
    ) -> Result<u32, EvalError> {
        match self.config(expression, context, depth)? {
            Value::Entity(entity) if valid_entity(entity) => Ok(entity),
            _ => Err(EvalError::MalformedConfig(error)),
        }
    }

    pub(super) fn room_entity_filter(
        &mut self,
        filter: Option<&Json>,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<RoomEntityFilter, EvalError> {
        let Some(filter) = filter else {
            return Ok(RoomEntityFilter::default());
        };
        let malformed = EvalError::MalformedConfig("expected a relation and source filter");
        let fields = filter.as_object().ok_or_else(|| malformed.clone())?;
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "relation" | "source" | "alive" | "tags"))
        {
            return Err(malformed);
        }
        let relation = match (fields.get("relation"), fields.get("source")) {
            (None, None) => None,
            (Some(relation), Some(source)) => {
                let relation = match relation.as_str() {
                    Some("ally") => TeamRelation::Ally,
                    Some("opponent") => TeamRelation::Opponent,
                    _ => return Err(malformed),
                };
                let source = self.room_filter_entity(
                    source,
                    context,
                    depth,
                    "expected a bound filter source",
                )?;
                Some((source, relation))
            }
            _ => return Err(malformed),
        };
        let alive = fields
            .get("alive")
            .map(|alive| {
                alive.as_bool().ok_or(EvalError::MalformedConfig(
                    "expected a boolean alive filter",
                ))
            })
            .transpose()?;
        let tags = fields
            .get("tags")
            .map(|tags| self.room_tag_filter(tags))
            .transpose()?;
        Ok(RoomEntityFilter {
            relation,
            alive,
            tags,
        })
    }

    pub(super) fn room_tag_filter(&mut self, tags: &Json) -> Result<RoomTagFilter, EvalError> {
        let mut result = RoomTagFilter::default();
        let tags = tags.as_object().ok_or(EvalError::MalformedConfig(
            "expected a room tag filter object",
        ))?;
        for (key, values) in tags {
            let clause = match key.as_str() {
                "all" => &mut result.all,
                "any" => &mut result.any,
                "none" => &mut result.none,
                _ => {
                    return Err(EvalError::MalformedConfig(
                        "expected all, any or none tag lists",
                    ));
                }
            };
            let values = values.as_array().ok_or(EvalError::MalformedConfig(
                "expected an array of room tag GUIDs",
            ))?;
            for tag in values {
                self.charge()?;
                let tag =
                    asset_guid(tag)
                        .filter(|&tag| tag != 0)
                        .ok_or(EvalError::MalformedConfig(
                            "expected a nonzero room tag GUID",
                        ))?;
                clause.push(tag);
            }
        }
        Ok(result)
    }
}
