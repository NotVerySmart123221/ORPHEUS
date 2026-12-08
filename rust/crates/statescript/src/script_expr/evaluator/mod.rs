use std::sync::OnceLock;

use super::{helpers::*, *};

/// Read the reference in GetGameRulesetValue(entity.member(identifier)).
/// The same bytecode outside a rule lookup still reads an ordinary entity variable.
fn ruleset_member(operand: &Json) -> Option<(&Json, u32)> {
    if !is_expression(class(operand)) {
        return None;
    }
    let expression = Expression::read(operand).ok()?;
    let [load, source, identifier_op, key, member, end] = expression.code else {
        return None;
    };
    if (
        load.as_u64(),
        identifier_op.as_u64(),
        member.as_u64(),
        end.as_u64(),
    ) != (Some(14), Some(7), Some(15), Some(0))
    {
        return None;
    }
    let entity = expression.configs.get(usize::from(byte(source, 1).ok()?))?;
    let id = identifier(expression.dynamics.get(usize::from(byte(key, 3).ok()?))?).ok()?;
    Some((entity, id))
}

#[derive(serde::Deserialize)]
struct WheelSlots {
    emote: [String; 4],
    voice: [String; 4],
    spray: [String; 4],
}

fn wheel_slot(class: &str, action: Value) -> Option<i64> {
    static SLOTS: OnceLock<Option<WheelSlots>> = OnceLock::new();
    let slots = SLOTS
        .get_or_init(|| serde_json::from_str(include_str!("../wheel_slots.json")).ok())
        .as_ref()?;
    let actions = match class {
        "STU_3E7F59D8" => &slots.emote,
        "STU_955C40AE" => &slots.voice,
        "STU_2E708EC1" => &slots.spray,
        _ => return None,
    };
    let action = match &action {
        Value::Asset(action) => *action,
        Value::Array(items) => match items.as_slice() {
            [Value::Asset(action)] => *action,
            _ => return Some(-1),
        },
        _ => return Some(-1),
    };
    Some(
        actions
            .iter()
            .position(|guid| orpheus_runtime::format::parse_guid(guid) == Some(action))
            .map_or(-1, |slot| slot as i64),
    )
}

pub(super) struct Fold {
    count: usize,
    index: usize,
    value: Value,
    item: Option<Value>,
}

struct SpatialRay {
    origin: [f64; 3],
    direction: [f64; 3],
    max_distance: f64,
}

struct SpatialCone {
    direction: [f64; 3],
    angle_limit: f64,
}

impl SpatialCone {
    pub(super) fn scale_direction(vector: [f64; 3]) -> Option<[f64; 3]> {
        if !vector.iter().all(|part| part.is_finite()) {
            return None;
        }
        let largest = vector.into_iter().map(f64::abs).fold(0.0, f64::max);
        (largest > 0.0).then(|| vector.map(|part| part / largest))
    }

    pub(super) fn contains(&self, offset: [f64; 3]) -> bool {
        let Some([x, y, z]) = Self::scale_direction(offset) else {
            return false;
        };
        let [a, b, c] = self.direction;
        // Scaling each vector keeps the cross and dot finite without changing
        // the angle. atan2 distinguishes narrow cones and exact right angles.
        let cross = (b * z - c * y).hypot(c * x - a * z).hypot(a * y - b * x);
        let dot = a * x + b * y + c * z;
        cross.atan2(dot) <= self.angle_limit
    }
}

#[derive(Clone, Copy)]
enum TeamRelation {
    Ally,
    Opponent,
}

impl TeamRelation {
    pub(super) fn matches(self, source: Option<u8>, target: Option<u8>) -> bool {
        let same_team = source.is_some() && source == target;
        match self {
            Self::Ally => same_team,
            Self::Opponent => !same_team,
        }
    }
}

#[derive(Default)]
pub(super) struct RoomEntityFilter {
    relation: Option<(u32, TeamRelation)>,
    alive: Option<bool>,
    tags: Option<RoomTagFilter>,
}

impl RoomEntityFilter {
    pub(super) fn needs_facts(&self) -> bool {
        self.alive.is_some() || self.tags.is_some()
    }
}

#[derive(Default)]
pub(super) struct RoomTagFilter {
    all: Vec<u64>,
    any: Vec<u64>,
    none: Vec<u64>,
}

#[derive(Clone, Copy)]
enum RoomTagClause {
    All,
    Any,
    None,
}

fn health_amount(
    target: &Json,
    value: &Value,
    kind: Option<PoolKind>,
    maximum: bool,
    context: &mut dyn Context,
) -> Option<f64> {
    match value {
        Value::Entity(0) => Some(0.0),
        Value::Entity(entity) if valid_entity(*entity) => {
            context.body_health(*entity, kind, maximum)
        }
        // A target slot can be reset before it has been bound to an entity.
        Value::Null | Value::Integer(0) if matches!(dynamic(target), Ok(Some(variable)) if variable.id != 0) => {
            Some(0.0)
        }
        _ => None,
    }
}

pub(super) struct Evaluator {
    pub(super) limit: usize,
    pub(super) steps: usize,
    pub(super) folds: Vec<Fold>,
    pub(super) scoped_parameters: Vec<(u32, Value)>,
    /// Inside a native's operands, which the reference does not watch.
    pub(super) in_native: bool,
}

mod config_vars;
mod entity_filter;
mod spatial_bytecode;

impl Evaluator {
    pub(super) fn new(limit: usize, context: &dyn Context) -> Self {
        Self {
            limit,
            steps: 0,
            folds: Vec::new(),
            scoped_parameters: Vec::new(),
            // An unwatched evaluation has no use for the record.
            in_native: !context.watches_natives(),
        }
    }

    pub(super) fn collect_group(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
        out: &mut Vec<Value>,
    ) -> Result<(), EvalError> {
        if depth >= MAX_CONFIG_DEPTH {
            return Err(EvalError::NestingExceeded);
        }
        if self.steps >= self.limit {
            return Err(EvalError::BudgetExceeded {
                offset: 0,
                limit: self.limit,
            });
        }
        self.steps += 1;
        if native_shape(config, "STU_06610EBC", Some("m_configVars")) {
            if let Some(children) = child(config, "m_configVars").as_array() {
                for config in children {
                    self.collect_group(config, context, depth + 1, out)?;
                }
            }
        } else {
            let value = self.config(config, context, depth + 1)?;
            if value != Value::Null {
                self.flatten_group_value(value, depth + 1, out)?;
            }
        }
        Ok(())
    }

    pub(super) fn flatten_group_value(
        &mut self,
        value: Value,
        depth: usize,
        out: &mut Vec<Value>,
    ) -> Result<(), EvalError> {
        if depth >= MAX_CONFIG_DEPTH {
            return Err(EvalError::NestingExceeded);
        }
        if self.steps >= self.limit {
            return Err(EvalError::BudgetExceeded {
                offset: 0,
                limit: self.limit,
            });
        }
        self.steps += 1;
        if let Value::Array(items) = value {
            for value in items {
                self.flatten_group_value(value, depth + 1, out)?;
            }
        } else {
            out.push(value);
        }
        Ok(())
    }
    pub(super) fn charge(&mut self) -> Result<(), EvalError> {
        if self.steps >= self.limit {
            return Err(EvalError::BudgetExceeded {
                offset: 0,
                limit: self.limit,
            });
        }
        self.steps += 1;
        Ok(())
    }

    pub(super) fn insert_authored_map(
        &mut self,
        buckets: &mut Vec<Option<(u32, Value)>>,
        key: u32,
        value: Value,
    ) -> Result<(), EvalError> {
        if key == 0 {
            return Ok(());
        }
        let width = buckets.len();
        for offset in 0..width {
            self.charge()?;
            let slot = (key as usize + offset) % width;
            if buckets[slot]
                .as_ref()
                .is_none_or(|(existing, _)| *existing == key)
            {
                buckets[slot] = Some((key, value));
                return Ok(());
            }
        }
        // Growth replays the old physical bucket order in the target runtime.
        for (key, value) in std::mem::replace(buckets, vec![None; width * 2])
            .into_iter()
            .flatten()
        {
            self.insert_authored_map(buckets, key, value)?;
        }
        self.insert_authored_map(buckets, key, value)
    }

    pub(super) fn filter_array(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let mut items = Vec::new();
        self.collect_group(child(config, "m_814F8EC3"), context, depth, &mut items)?;
        let condition = child(config, "m_condition");
        let mut filtered = Vec::with_capacity(items.len());
        for item in items {
            self.charge()?;
            if condition.is_null() {
                filtered.push(item);
                continue;
            }
            self.scoped_parameters.push((142, item.clone()));
            let result = self.scalar_config(condition, context, depth + 1, Value::Bool(false));
            self.scoped_parameters.pop();
            if truthy(&result?) {
                filtered.push(item);
            }
        }
        Ok(Value::Array(filtered))
    }

    pub(super) fn transform_entity_vector(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let entity =
            self.scalar_config(child(config, "m_entity"), context, depth, Value::Entity(0))?;
        let vector = match self.scalar_config(
            child(config, "m_64E06CA4"),
            context,
            depth,
            Value::Vector([0.0; 3]),
        )? {
            Value::Vector(v) => v,
            Value::Null => [0.0; 3],
            _ => return Err(EvalError::MalformedConfig("STU_588FF314 vector operand")),
        };
        let to_world = truthy(&self.scalar_config(
            child(config, "m_1FDD7084"),
            context,
            depth,
            Value::Bool(false),
        )?);
        let include_position = child(config, "m_AEE599AA").as_u64() == Some(1);
        let forward_raw = match entity {
            Value::Entity(id) if valid_entity(id) => context.authored_forward(id),
            _ => None,
        }
        .unwrap_or([0.0, 0.0, 1.0]);
        let horiz_len = forward_raw[0].hypot(forward_raw[2]);
        let (fx, fz) = if horiz_len > 1e-6 {
            (forward_raw[0] / horiz_len, forward_raw[2] / horiz_len)
        } else {
            (0.0, 1.0)
        };
        // Orthonormal yaw basis matching STU_021D01CD (forward=[sin,0,cos]) and STU_66F3B89E (right=[cos,0,-sin]).
        let right = [fz, 0.0, -fx];
        let forward = [fx, 0.0, fz];
        let transformed = if to_world {
            let mut out = [
                vector[0] * right[0] + vector[2] * forward[0],
                vector[1],
                vector[0] * right[2] + vector[2] * forward[2],
            ];
            if include_position {
                if let Value::Entity(id) = entity {
                    if valid_entity(id) {
                        if let Some(pos) = context.authored_position(id) {
                            for axis in 0..3 {
                                out[axis] += pos[axis];
                            }
                        }
                    }
                }
            }
            out
        } else {
            let mut rel = vector;
            if include_position {
                if let Value::Entity(id) = entity {
                    if valid_entity(id) {
                        if let Some(pos) = context.authored_position(id) {
                            for axis in 0..3 {
                                rel[axis] -= pos[axis];
                            }
                        }
                    }
                }
            }
            [
                rel[0] * right[0] + rel[2] * right[2],
                rel[1],
                rel[0] * forward[0] + rel[2] * forward[2],
            ]
        };
        Ok(Value::Vector(transformed.map(|c| f64::from(c as f32))))
    }

    pub(super) fn fold_array(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let mut items = Vec::new();
        self.collect_group(child(config, "m_814F8EC3"), context, depth, &mut items)?;
        let count = items.len();
        self.folds.push(Fold {
            count,
            index: 0,
            value: Value::Null,
            item: items.first().cloned(),
        });
        let result = (|| {
            if count != 0 {
                let value = self.config(child(config, "m_418D9D9D"), context, depth)?;
                self.folds.last_mut().expect("active fold").value = value;
            }
            for (index, item) in items.into_iter().enumerate() {
                self.charge()?;
                let fold = self.folds.last_mut().expect("active fold");
                fold.index = index;
                fold.item = Some(item);
                let initial = fold.value.clone();
                let value =
                    self.config_with_initial(child(config, "m_C239F989"), context, depth, initial)?;
                self.folds.last_mut().expect("active fold").value = value;
            }
            let fold = self.folds.last_mut().expect("active fold");
            fold.index = count;
            fold.item = None;
            let result = child(config, "m_8054375D");
            if result.is_null() {
                Ok(std::mem::replace(&mut fold.value, Value::Null))
            } else {
                self.config(result, context, depth)
            }
        })();
        self.folds.pop();
        result
    }

    pub(super) fn parameter(&self, context: &mut dyn Context, id: u32) -> Value {
        if let Some((_, value)) = self
            .scoped_parameters
            .iter()
            .rev()
            .find(|(key, _)| *key == id)
        {
            return value.clone();
        }
        for fold in self.folds.iter().rev() {
            match id {
                12 => return Value::Integer(fold.index as i64),
                1050 => return Value::Integer(fold.count as i64),
                1293 => return fold.value.clone(),
                1294 => {
                    if let Some(item) = &fold.item {
                        return item.clone();
                    }
                }
                _ => {}
            }
        }
        context.parameter(id)
    }

    pub(super) fn authored_value(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        self.charge()?;
        if config.is_null() {
            return Ok(Value::Integer(0));
        }
        self.config_with_initial(config, context, depth, Value::Integer(0))
    }

    pub(super) fn authored_pairs(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let unsupported = || EvalError::UnsupportedConfig("STU_7757D403".into());
        if !native_fields(config, &["m_configVars"]) {
            return Err(unsupported());
        }
        let mut pairs = Vec::new();
        for row in array_field(config, "m_configVars")? {
            self.charge()?;
            if class(row) != Some("STU_98DD1872") || !native_fields(row, &["m_key", "m_value"]) {
                return Err(unsupported());
            }
            let value = self.scalar_config(child(row, "m_value"), context, depth, Value::Null)?;
            let key = self
                .scalar_config(child(row, "m_key"), context, depth, Value::Null)
                .map_err(|error| match error {
                    EvalError::UnsupportedConfig(_) => unsupported(),
                    other => other,
                })?;
            if !matches!(key, Value::Asset(guid) if guid != 0) {
                return Err(unsupported());
            }
            pairs.push((key, value));
        }
        Ok(Value::Map(pairs))
    }

    pub(super) fn config(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        self.config_with_initial(config, context, depth, Value::Null)
    }

    /// The native +20 selector path reads only the first config of a group.
    pub(super) fn scalar_config(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
        initial: Value,
    ) -> Result<Value, EvalError> {
        self.config_in_mode(config, context, depth, initial, true)
    }

    pub(super) fn config_with_initial(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
        initial: Value,
    ) -> Result<Value, EvalError> {
        self.config_in_mode(config, context, depth, initial, false)
    }

    pub(super) fn config_in_mode(
        &mut self,
        mut config: &Json,
        context: &mut dyn Context,
        mut depth: usize,
        initial: Value,
        scalar: bool,
    ) -> Result<Value, EvalError> {
        loop {
            let selected = match class(config) {
                Some("ClientOnly") => {
                    if depth >= MAX_CONFIG_DEPTH {
                        return Err(EvalError::NestingExceeded);
                    }
                    let fallback = client_only_fallback(config)?;
                    self.charge()?;
                    fallback
                }
                Some("STU_06610EBC") if scalar => {
                    if depth >= MAX_CONFIG_DEPTH {
                        return Err(EvalError::NestingExceeded);
                    }
                    if !native_shape(config, "STU_06610EBC", Some("m_configVars")) {
                        return Err(EvalError::UnsupportedConfig("STU_06610EBC".into()));
                    }
                    self.charge()?;
                    array_field(config, "m_configVars")?.first()
                }
                _ => break,
            };
            let Some(next) = selected else {
                return Ok(initial);
            };
            config = next;
            depth += 1;
        }
        if scalar {
            if depth >= MAX_CONFIG_DEPTH {
                return Err(EvalError::NestingExceeded);
            }
            if config.is_null() {
                return Ok(initial);
            }
        }
        let Some(class) = (!self.in_native)
            .then(|| reference_native_class(config))
            .flatten()
        else {
            return self.config_value(config, context, depth, initial);
        };
        context.reference_native(class);
        self.in_native = true;
        let result = self.config_value(config, context, depth, initial);
        self.in_native = false;
        result
    }

    pub(super) fn config_value(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
        initial: Value,
    ) -> Result<Value, EvalError> {
        if depth >= MAX_CONFIG_DEPTH {
            return Err(EvalError::NestingExceeded);
        }
        let fields = match config {
            Json::Null => return Ok(Value::Null),
            Json::Bool(value) => return Ok(Value::Bool(*value)),
            Json::Number(value) if value.is_i64() || value.is_u64() => {
                return Ok(Value::Integer(integer(config)?));
            }
            Json::Number(_) => return Ok(Value::Float(number(config)?)),
            Json::String(value) => return Ok(Value::String(value.clone())),
            Json::Array(_) => return Err(EvalError::UnsupportedConfig("untyped array".into())),
            Json::Object(fields) => fields,
        };
        let class = class(config).unwrap_or("?");
        let value = child(config, "m_value");
        let nested = depth + 1;
        let result = match class {
            "STU_CC53F52B" | "STU_7BE6D76D" | "STU_40AC5AE4"
                if native_shape(config, class, Some("m_entity")) =>
            {
                let target = self.scalar_config(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let entity = match first_scalar(&target) {
                    Some(Value::Entity(entity)) => *entity,
                    _ => 0,
                };
                let axis = if class == "STU_CC53F52B" {
                    BodyAngle::Yaw
                } else {
                    BodyAngle::Pitch
                };
                match context.body_angle(entity, axis) {
                    AngleQuery::Unbound => initial,
                    AngleQuery::Present(degrees) if rounded(degrees).is_finite() => {
                        Value::Float(rounded(degrees))
                    }
                    AngleQuery::Present(_) => {
                        return Err(EvalError::UnsupportedConfig(class.into()));
                    }
                    AngleQuery::Unavailable => context
                        .native(config)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                }
            }
            "STU_309B0570"
                if native_fields(config, &["m_entity", "m_5B94EDB8"])
                    && (child(config, "m_5B94EDB8").is_null()
                        || (native_shape(
                            child(config, "m_5B94EDB8"),
                            "STUConfigVarBool",
                            Some("m_value"),
                        ) && matches!(
                            child(child(config, "m_5B94EDB8"), "m_value"),
                            Json::Bool(false) | Json::Number(_) if child(child(config, "m_5B94EDB8"), "m_value").as_u64() == Some(0) || child(child(config, "m_5B94EDB8"), "m_value").as_bool() == Some(false)
                        ))) =>
            {
                let target = self.scalar_config(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let entity = match first_scalar(&target) {
                    Some(Value::Entity(entity)) => *entity,
                    _ => 0,
                };
                match context.entity_velocity(entity) {
                    VelocityQuery::Unbound => initial,
                    VelocityQuery::Present(velocity) => {
                        let rounded = velocity.map(rounded);
                        if !velocity.iter().chain(&rounded).all(|v| v.is_finite()) {
                            return Err(EvalError::UnsupportedConfig(class.into()));
                        }
                        Value::Vector(rounded)
                    }
                    VelocityQuery::Unavailable => context
                        .native(config)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                }
            }
            "STU_A753DC79" if native_shape(config, class, Some("m_74A2248F")) => {
                let hash = child(config, "m_74A2248F");
                let key = hash
                    .as_i64()
                    .map(|key| key as u32)
                    .or_else(|| hash.as_u64().map(|key| key as u32))
                    .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?;
                match context.engine_setting(key) {
                    EngineSetting::Present(value) => value,
                    EngineSetting::Missing => initial,
                    EngineSetting::Unavailable => context
                        .native(config)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                }
            }
            "STU_7BD2CA19"
                if native_shape(config, class, Some("m_resourceKey"))
                    && child(config, "m_resourceKey").is_null() =>
            {
                // An explicitly admitted host input precedes the cached base
                // evaluator's no-write result (e.g. the Arcade difficulty).
                context.native(config).unwrap_or(initial)
            }
            "STUConfigVarVoiceStimulus" => {
                if resource(child(config, "m_resourceKey")).is_some_and(|guid| guid != 0) {
                    context
                        .native(config)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?
                } else {
                    Value::Asset(resource(child(config, "m_voiceStimulus")).unwrap_or(0))
                }
            }
            "STUConfigVarDynamic" => context.variable(dynamic(config)?.expect("dynamic class")),
            "STU_4BD39CFD" if native_fields(config, &["m_index", "m_814F8EC3"]) => {
                let index = self.config(child(config, "m_index"), context, nested)?;
                let index = match index {
                    Value::Array(items) => items.into_iter().next().unwrap_or(Value::Null),
                    value => value,
                };
                let index = to_int(&index, 0);
                let container = child(config, "m_814F8EC3");
                let values = if native_shape(container, "STU_06610EBC", Some("m_configVars")) {
                    let mut values = Vec::new();
                    self.collect_group(container, context, nested, &mut values)?;
                    Value::Array(values)
                } else {
                    self.config(container, context, nested)?
                };
                match values {
                    Value::Array(values) if index >= 0 => {
                        values.get(index as usize).cloned().unwrap_or(Value::Null)
                    }
                    _ => Value::Null,
                }
            }
            "STUConfigVarBool" => Value::Bool(json_truthy(value)),
            "STUConfigVarInt" => Value::Integer(i64::from(integer(value)? as i32)),
            "STUConfigVarUInt" => Value::Integer(integer(value)?),
            "STUConfigVarFloat" => Value::Float(rounded(number(value)?)),
            "STUConfigVarHero" => Value::Asset(resource(child(config, "m_hero")).unwrap_or(0)),
            "STUConfigVarMap" => Value::Asset(resource(child(config, "m_map")).unwrap_or(0)),
            "STUConfigVarModelLook" => {
                Value::Asset(resource(child(config, "m_modelLook")).unwrap_or(0))
            }
            "STUConfigVarSkinTheme" => {
                Value::Asset(resource(child(config, "m_skinTheme")).unwrap_or(0))
            }
            "STUConfigVarStat" => Value::Asset(resource(child(config, "m_stat")).unwrap_or(0)),
            "STUConfigVarGamePadVibration" => {
                Value::Asset(resource(child(config, "m_vibration")).unwrap_or(0))
            }
            "STUConfigVarCelebration" => {
                Value::Asset(resource(child(config, "m_celebration")).unwrap_or(0))
            }
            "STUConfigVarGameRuleset" => Value::Asset(
                resource(child(config, "m_gameRuleset"))
                    .or_else(|| resource(child(config, "m_ruleset")))
                    .unwrap_or(0),
            ),
            "STUConfigVarResourceKey" => {
                Value::Asset(resource(child(config, "m_resourceKey")).unwrap_or(0))
            }
            "STUConfigVarGetLootBoxAsset" => Value::Asset(
                resource(child(config, "m_lootBox"))
                    .or_else(|| resource(child(config, "m_asset")))
                    .unwrap_or(0),
            ),
            "STUConfigVarGetGameModeName" => {
                let gm = child(config, "m_gamemode");
                if gm.is_object() {
                    self.config(gm, context, nested)?
                } else {
                    Value::Asset(resource(gm).unwrap_or(0))
                }
            }
            "STUConfigVarEntityReference" => {
                let target = child(config, "m_entity");
                if !target.is_null() {
                    self.scalar_config(target, context, nested, Value::Entity(0))?
                } else if !value.is_null() {
                    self.scalar_config(value, context, nested, Value::Entity(0))?
                } else {
                    Value::Entity(0)
                }
            }
            "STUConfigVarColor" => {
                let r = value.get("R").and_then(Json::as_f64).unwrap_or(0.0);
                let g = value.get("G").and_then(Json::as_f64).unwrap_or(0.0);
                let b = value.get("B").and_then(Json::as_f64).unwrap_or(0.0);
                Value::Vector([rounded(r), rounded(g), rounded(b)])
            }
            // Blink / teleport effect descriptor (`STUStatescriptStateBlinkEffect`):
            // holds `m_58D56DD4` (`STUConfigVarEffect`) and optional `m_3E3E203A` (owner entity).
            "STU_B8F4347B" => {
                let eff = child(config, "m_58D56DD4");
                if !eff.is_null() {
                    self.config(eff, context, nested)?
                } else {
                    Value::Asset(0)
                }
            }
            // Entity collision/capsule radius query (`STU_F7FD94F9(m_A83C2C26 | m_entity)`).
            // Used in Reinhardt Charge/Pin, Doomfist Rocket Punch (`0x0D06:17,156,157`), and melee reach math.
            "STU_F7FD94F9" => {
                let target_cfg = {
                    let primary = child(config, "m_A83C2C26");
                    if !primary.is_null() {
                        primary
                    } else {
                        child(config, "m_entity")
                    }
                };
                let entity = self.scalar_config(target_cfg, context, nested, Value::Entity(0))?;
                let valid =
                    matches!(first_scalar(&entity), Some(Value::Entity(e)) if valid_entity(*e));
                Value::Float(if valid { 0.55 } else { 0.0 })
            }
            // Entity facing/aim direction (`STU_D32169F6(m_entity)`, 39x across Doomfist/heroes).
            "STU_D32169F6" => {
                let entity = self.scalar_config(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let dir = match first_scalar(&entity) {
                    Some(Value::Entity(e)) if valid_entity(*e) => context
                        .authored_forward(*e)
                        .filter(|parts| parts.iter().all(|p| p.is_finite()))
                        .unwrap_or([0.0, 0.0, 1.0]),
                    _ => [0.0, 0.0, 1.0],
                };
                Value::Vector(dir)
            }
            // Transform world vector `m_5E57229B` into the local frame of forward vector
            // `m_794397AC` (`STU_9B5656C5`, 91x including Soldier: 76 Tactical Visor).
            "STU_9B5656C5" => {
                let vec_a = vector(&self.config(child(config, "m_5E57229B"), context, nested)?);
                let vec_b = vector(&self.config(child(config, "m_794397AC"), context, nested)?);
                let len_b = magnitude(vec_b);
                if len_b <= EPSILON {
                    Value::Vector([0.0; 3])
                } else {
                    let fwd = [vec_b[0] / len_b, vec_b[1] / len_b, vec_b[2] / len_b];
                    let ref_up = if fwd[1].abs() < 0.99 {
                        [0.0, 1.0, 0.0]
                    } else {
                        [0.0, 0.0, 1.0]
                    };
                    let rx = ref_up[1] * fwd[2] - ref_up[2] * fwd[1];
                    let ry = ref_up[2] * fwd[0] - ref_up[0] * fwd[2];
                    let rz = ref_up[0] * fwd[1] - ref_up[1] * fwd[0];
                    let rlen = rx.hypot(ry).hypot(rz).max(EPSILON);
                    let right = [rx / rlen, ry / rlen, rz / rlen];
                    let up = [
                        fwd[1] * right[2] - fwd[2] * right[1],
                        fwd[2] * right[0] - fwd[0] * right[2],
                        fwd[0] * right[1] - fwd[1] * right[0],
                    ];
                    let dot = |u: [f64; 3], v: [f64; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
                    Value::Vector([
                        rounded(dot(vec_a, right)),
                        rounded(dot(vec_a, up)),
                        rounded(dot(vec_a, fwd)),
                    ])
                }
            }
            // Rotate vector `m_CFEC5F76` by `m_ED584F48` degrees around axis `m_220789B0`
            // or cardinal axis `m_C3681302` (`STU_DADD0A1D`, Mei Ice Wall rotation).
            "STU_DADD0A1D" => {
                let v = vector(&self.config(child(config, "m_CFEC5F76"), context, nested)?);
                let angle_deg =
                    to_float(&self.config(child(config, "m_ED584F48"), context, nested)?);
                let axis_cfg = child(config, "m_220789B0");
                let raw_axis = if !axis_cfg.is_null() {
                    vector(&self.config(axis_cfg, context, nested)?)
                } else {
                    match child(config, "m_C3681302").as_u64() {
                        Some(0) => [1.0, 0.0, 0.0],
                        Some(2) => [0.0, 0.0, 1.0],
                        _ => [0.0, 1.0, 0.0],
                    }
                };
                let alen = magnitude(raw_axis);
                if alen <= EPSILON || !angle_deg.is_finite() {
                    Value::Vector(v)
                } else {
                    let k = [raw_axis[0] / alen, raw_axis[1] / alen, raw_axis[2] / alen];
                    let (s, c) = angle_deg.to_radians().sin_cos();
                    let kdotv = k[0] * v[0] + k[1] * v[1] + k[2] * v[2];
                    let cross = [
                        k[1] * v[2] - k[2] * v[1],
                        k[2] * v[0] - k[0] * v[2],
                        k[0] * v[1] - k[1] * v[0],
                    ];
                    Value::Vector([
                        rounded(v[0] * c + cross[0] * s + k[0] * kdotv * (1.0 - c)),
                        rounded(v[1] * c + cross[1] * s + k[1] * kdotv * (1.0 - c)),
                        rounded(v[2] * c + cross[2] * s + k[2] * kdotv * (1.0 - c)),
                    ])
                }
            }
            // Array IndexOf (`STU_9FA47317(m_814F8EC3, m_153EC56B)` -> index or -1).
            "STU_9FA47317" => {
                let array_val = self.config(child(config, "m_814F8EC3"), context, nested)?;
                let needle = self.config(child(config, "m_153EC56B"), context, nested)?;
                let idx = match array_val {
                    Value::Array(items) => items
                        .iter()
                        .position(|item| equal(item, &needle))
                        .map_or(-1, |i| i as i64),
                    _ => -1,
                };
                Value::Integer(idx)
            }
            "STU_BD2D717B" if native_shape(config, class, Some("m_B257A3A4")) => {
                Value::Bool(integer(child(config, "m_B257A3A4"))? != 0)
            }
            "STU_8529C204" if native_fields(config, &["m_out_Var", "m_value"]) => {
                self.config(child(config, "m_value"), context, nested)?
            }
            "STU_0762B33A"
                if native_fields(
                    config,
                    &["m_32B00625", "m_3661BC45", "m_5023B9B0", "m_E26E5E09"],
                ) =>
            {
                self.clamp_direction(config, context, nested)?
            }
            // Build 104319 selects the failed base evaluator for this class;
            // a fresh destination remains null and the operand is never read.
            "STU_B40ACFBA" if native_fields(config, &["m_52EA7AB9"]) => Value::Null,
            "STUConfigVarLogicalButton" => {
                Value::Integer(integer(child(config, "m_logicalButton"))?)
            }
            "STU_A2A35433" if native_fields(config, &["m_entity", "m_logicalButton"]) => {
                let target = self.scalar_config(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let button = self.scalar_config(
                    child(config, "m_logicalButton"),
                    context,
                    nested,
                    Value::Integer(0),
                )?;
                let Some(Value::Entity(entity)) = first_scalar(&target) else {
                    return Ok(Value::Bool(false));
                };
                if !valid_entity(*entity) {
                    return Ok(Value::Bool(false));
                }
                let Ok(button) = u8::try_from(to_int(&button, -1)) else {
                    return Ok(Value::Bool(false));
                };
                Value::Bool(
                    context
                        .button_held(*entity, button)
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                )
            }
            "STU_BD6CC023" if native_shape(config, class, Some("m_6CE7A900")) => {
                let team = child(config, "m_6CE7A900");
                Value::Integer(if team.is_null() {
                    0
                } else {
                    i64::from(integer(team)? as i32)
                })
            }
            "STU_038C32E8" if native_shape(config, class, Some("m_3CE40E49")) => {
                let variant = child(config, "m_3CE40E49");
                Value::Integer(if variant.is_null() {
                    0
                } else {
                    i64::from(integer(variant)? as i32)
                })
            }
            "STU_ED807E07" if native_shape(config, class, Some("m_entity")) => {
                let target = self.scalar_config(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                match first_scalar(&target) {
                    Some(Value::Entity(entity)) if valid_entity(*entity) => {
                        context.native(config).unwrap_or(Value::Float(1.0))
                    }
                    _ => Value::Float(0.0),
                }
            }
            "STU_082FA44E" if native_fields(config, &["m_entity", "m_DBF61E9A"]) => {
                let target = self.scalar_config(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                match first_scalar(&target) {
                    Some(Value::Entity(entity)) if valid_entity(*entity) => {
                        context.native(config).unwrap_or(Value::Float(0.0))
                    }
                    _ => Value::Float(0.0),
                }
            }
            "STU_D289FA32" if native_shape(config, class, Some("m_team")) => {
                let Value::Integer(team @ 0..=4) =
                    self.config(child(config, "m_team"), context, nested)?
                else {
                    return Err(EvalError::UnsupportedConfig(class.into()));
                };
                let count = context
                    .team_members(team as u8)
                    .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?;
                Value::Integer(i64::from(count))
            }
            // The body bindings and expression constants use this explicit null operand.
            "STU_92CA44CC"
                if fields.get("m_value") == Some(&Json::Null)
                    && !json_truthy(child(config, "m_EE729DCB")) =>
            {
                Value::Null
            }
            "STU_58AA0A3B" => {
                // The native predicate tests whether the child produced a non-null value tag.
                Value::Bool(self.config(value, context, nested)? != Value::Null)
            }
            "STU_06610EBC" if native_shape(config, class, Some("m_configVars")) => {
                let mut items = Vec::new();
                self.collect_group(config, context, nested, &mut items)?;
                Value::Array(items)
            }
            "STU_6EDA44A7" if native_fields(config, &["m_entity", "m_BD631144", "m_height"]) => {
                let target = self.scalar_config(
                    child(config, "m_entity"),
                    context,
                    nested,
                    Value::Entity(0),
                )?;
                let Some(Value::Entity(entity)) = first_scalar(&target) else {
                    return Ok(Value::Vector([0.0; 3]));
                };
                if !valid_entity(*entity) {
                    return Ok(Value::Vector([0.0; 3]));
                }
                let origin = context.authored_position(*entity).unwrap_or([0.0; 3]);
                let [fx, _, fz] = context.authored_forward(*entity).unwrap_or([0.0, 0.0, 1.0]);
                let planar = fx.hypot(fz);
                let (fx, fz) = if planar > 1e-6 {
                    (fx / planar, fz / planar)
                } else {
                    (0.0, 1.0)
                };
                let (rx, rz) = (fz, -fx);
                let offset = match self.config(child(config, "m_BD631144"), context, nested)? {
                    Value::Vector(v) => v,
                    _ => [0.0; 3],
                };
                Value::Vector([
                    rounded(origin[0] + rx * offset[0] + fx * offset[2]),
                    rounded(origin[1] + offset[1]),
                    rounded(origin[2] + rz * offset[0] + fz * offset[2]),
                ])
            }
            "STU_B3E67A36" | "STU_EB216A0B"
                if native_fields(
                    config,
                    &["m_filter", "m_9C7BD8B8", "m_B486603E", "m_8B2A4DF3"],
                ) && !child(config, "m_filter").is_null()
                    && (class == "STU_EB216A0B" || child(config, "m_B486603E").is_null())
                    && child(config, "m_8B2A4DF3").is_null()
                    && (child(child(config, "m_filter"), "m_9C7BD8B8").is_null()
                        && (target_tag_config(child(config, "m_9C7BD8B8")).is_some()
                            || (class == "STU_EB216A0B"
                                && target_tag_config(child(config, "m_B486603E")).is_some()))
                        || child(config, "m_9C7BD8B8").is_null()
                            && context
                                .scene_filter_policy(child(config, "m_filter"))
                                .is_some_and(|policy| {
                                    policy.relation == FilterRelation::FriendlyOther
                                })) =>
            {
                let unsupported = || EvalError::UnsupportedConfig(class.into());
                let mut filter = child(config, "m_filter").clone();
                // This supported scene query uses the source's literal required-tag layout.
                if !child(config, "m_9C7BD8B8").is_null()
                    && ["m_B486603E", "m_8B2A4DF3", "m_C1903771"]
                        .iter()
                        .any(|field| !child(&filter, field).is_null())
                {
                    return Err(unsupported());
                }
                if !child(config, "m_9C7BD8B8").is_null() {
                    filter["m_9C7BD8B8"] = child(config, "m_9C7BD8B8").clone();
                } else if class == "STU_EB216A0B" && !child(config, "m_B486603E").is_null() {
                    filter["m_B486603E"] = child(config, "m_B486603E").clone();
                }
                let candidates = context.combat_targets(config).ok_or_else(unsupported)?;
                let mut selected = 0;
                for entity in candidates {
                    if self.steps >= self.limit {
                        return Err(EvalError::BudgetExceeded {
                            offset: 0,
                            limit: self.limit,
                        });
                    }
                    self.steps += 1;
                    match self.filter_entity(&filter, entity, context, nested, class)? {
                        Value::Bool(true) => {
                            selected = entity;
                            break;
                        }
                        Value::Bool(false) => (),
                        _ => return Err(unsupported()),
                    }
                }
                Value::Entity(selected)
            }
            "STU_B3E67A36" | "STU_EB216A0B"
                if native_fields(
                    config,
                    &["m_filter", "m_9C7BD8B8", "m_B486603E", "m_8B2A4DF3"],
                ) && child(config, "m_filter").is_null()
                    && child(config, "m_8B2A4DF3").is_null() =>
            {
                if let Some(value) = context.native(config) {
                    return Ok(value);
                }
                let primary = child(config, "m_9C7BD8B8");
                let required = child(config, "m_B486603E");
                let operand = match (primary.is_null(), required.is_null()) {
                    (false, true) => primary,
                    (true, false) => required,
                    _ => return Err(EvalError::UnsupportedConfig(class.into())),
                };
                match self.config(operand, context, nested)? {
                    Value::Asset(tag) if tag >> 48 == 0x0d60 => {
                        let entity = context
                            .static_target(tag)
                            .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?;
                        Value::Entity(entity)
                    }
                    value if class == "STU_EB216A0B" && !primary.is_null() => value,
                    _ => return Err(EvalError::UnsupportedConfig(class.into())),
                }
            }
            "EntityPosition" | "EntityDirection" => {
                let operand = fields
                    .get("entity")
                    .filter(|_| fields.len() == 2)
                    .ok_or(EvalError::MalformedConfig("expected one entity operand"))?;
                self.charge()?;
                let Value::Entity(entity @ 1..) = self.config(operand, context, nested)? else {
                    return Err(EvalError::MalformedConfig("expected a bound entity"));
                };
                let (value, unavailable) = if class == "EntityPosition" {
                    (
                        context.authored_position(entity),
                        EvalError::UnavailableEntityPosition(entity),
                    )
                } else {
                    (
                        context.authored_forward(entity),
                        EvalError::UnavailableEntityDirection(entity),
                    )
                };
                Value::Vector(
                    value
                        .filter(|parts| parts.iter().all(|part| part.is_finite()))
                        .ok_or(unavailable)?,
                )
            }
            "STU_2200A66D" => {
                let operand = native_entity_operand(config, class).ok_or(
                    EvalError::MalformedConfig("expected one native direction entity operand"),
                )?;
                let native = context.native(config);
                if matches!(&native, Some(Value::Null)) {
                    // A host can explicitly report that this query has no target.
                    return Ok(Value::Null);
                }
                self.charge()?;
                let Value::Entity(entity) = self.config(operand, context, nested)? else {
                    return Err(EvalError::MalformedConfig("expected a bound entity"));
                };
                if !valid_entity(entity) {
                    return Err(EvalError::MalformedConfig("expected a bound entity"));
                }
                // Preserve existing host-specific numeric adapters before using
                // the room's authoritative pitched direction.
                let direction = match native {
                    Some(Value::Vector(direction)) => Some(direction),
                    Some(_) => None,
                    None => context.authored_forward(entity),
                };
                Value::Vector(
                    direction
                        .filter(|parts| parts.iter().all(|part| part.is_finite()))
                        .ok_or(EvalError::UnavailableEntityDirection(entity))?,
                )
            }
            // projectile-body anchor used by destination clearance and placed explosives.
            "STU_0F9E2904" => {
                if !native_fields(config, &["m_81A364DE"]) {
                    return Err(EvalError::MalformedConfig(
                        "expected one body anchor operand",
                    ));
                }
                self.charge()?;
                let Value::Entity(entity) =
                    self.config(child(config, "m_81A364DE"), context, nested)?
                else {
                    return Err(EvalError::MalformedConfig("expected a bound entity"));
                };
                if !valid_entity(entity) {
                    return Err(EvalError::UnavailableEntityPosition(entity));
                }
                Value::Vector(
                    context
                        .authored_position(entity)
                        .filter(|point| point.iter().all(|axis| axis.is_finite()))
                        .ok_or(EvalError::UnavailableEntityPosition(entity))?,
                )
            }
            "STU_8CBDD81C" => {
                let operand = native_entity_operand(config, class).ok_or(
                    EvalError::MalformedConfig("expected one native body position operand"),
                )?;
                self.charge()?;
                let Value::Entity(entity) = self.config(operand, context, nested)? else {
                    return Err(EvalError::MalformedConfig("expected a bound entity"));
                };
                if !valid_entity(entity) {
                    return Err(EvalError::MalformedConfig("expected a bound entity"));
                }
                Value::Vector(
                    context
                        .authored_position(entity)
                        .filter(|pos| pos.iter().all(|axis| axis.is_finite()))
                        .ok_or(EvalError::UnavailableEntityPosition(entity))?,
                )
            }
            "STU_21A13145" => {
                let operand = native_entity_operand(config, class).ok_or(
                    EvalError::MalformedConfig("expected one native eye position entity operand"),
                )?;
                self.charge()?;
                let Value::Entity(entity) = self.config(operand, context, nested)? else {
                    return Err(EvalError::MalformedConfig("expected a bound entity"));
                };
                if !valid_entity(entity) {
                    return Err(EvalError::MalformedConfig("expected a bound entity"));
                }
                Value::Vector(
                    context
                        .body_eye_position(entity)
                        .filter(|parts| parts.iter().all(|part| part.is_finite()))
                        .ok_or(EvalError::UnavailableBodyEyePosition(entity))?,
                )
            }
            "STU_719E45B8" => {
                let Some((entity, hardpoint)) = fields
                    .get("m_entity")
                    .zip(fields.get("m_hardPoint"))
                    .filter(|_| native_fields(config, &["m_entity", "m_hardPoint"]))
                else {
                    return Err(EvalError::MalformedConfig(
                        "expected hardpoint entity and resource operands",
                    ));
                };
                let Some(Value::Asset(hardpoint)) =
                    literal_asset(hardpoint, "STUConfigVarHardPoint", "m_hardPoint", 0x0dc0)
                else {
                    return Err(EvalError::MalformedConfig(
                        "expected a literal model hardpoint",
                    ));
                };
                self.charge()?;
                let entity = match self.config(entity, context, nested)? {
                    Value::Entity(entity) if valid_entity(entity) => entity,
                    _ => return Err(EvalError::MalformedConfig("expected a bound entity")),
                };
                Value::Bool(
                    context
                        .body_has_hardpoint(entity, hardpoint)
                        .ok_or(EvalError::UnavailableBodyHardpoint { entity, hardpoint })?,
                )
            }
            "BodyActive" => {
                if fields.len() != 1 {
                    return Err(EvalError::MalformedConfig("BodyActive takes no operands"));
                }
                self.charge()?;
                Value::Bool(
                    context
                        .body_active()
                        .ok_or(EvalError::UnavailableBodyActivity)?,
                )
            }
            "EntityMatches" => self.entity_matches(fields, context, nested)?,
            "EntitiesInRadius" => self.entities_in_radius(fields, context, nested)?,
            "SegmentClear" => self.segment_clear(fields, context, nested)?,
            "RayCast" => self.ray_cast(fields, context, nested)?,
            "EntityRayCast" => self.entity_ray_cast(fields, context, nested)?,
            "StackAllows" => {
                let (variable, priority) = fields
                    .get("variable")
                    .zip(fields.get("priority"))
                    .filter(|_| fields.len() == 3)
                    .ok_or(EvalError::MalformedConfig(
                        "expected StackAllows variable and priority",
                    ))?;
                let variable = authored_stack_variable(variable)?;
                let priority = authored_stack_priority(priority)?;
                self.charge()?;
                let admitted = context
                    .would_stack_to_top(variable, priority)
                    .ok_or(EvalError::UnavailableStackAdmission)?;
                Value::Bool(admitted)
            }
            "STU_71A87E92" if native_shape(config, class, Some("m_entity")) => {
                if let Some(value) = context.native(config) {
                    return Ok(value);
                }
                let value = self.config(child(config, "m_entity"), context, nested)?;
                match first_scalar(&value) {
                    None | Some(Value::Entity(0) | Value::Null) => initial,
                    Some(Value::Entity(entity)) => Value::Vector(
                        context
                            .known_position(*entity)
                            .or_else(|| context.authored_position(*entity))
                            .filter(|point| point.iter().all(|axis| axis.is_finite()))
                            .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?,
                    ),
                    Some(Value::Vector(point)) if point.iter().all(|axis| axis.is_finite()) => {
                        if *point == [0.0; 3] {
                            initial
                        } else {
                            Value::Vector(*point)
                        }
                    }
                    _ => return Err(EvalError::UnsupportedConfig(class.into())),
                }
            }
            "STU_66F3B89E" if native_shape(config, class, Some("m_entity")) => {
                let entity = self.config(child(config, "m_entity"), context, nested)?;
                let Some(Value::Entity(entity)) = first_scalar(&entity) else {
                    return Ok(Value::Null);
                };
                let [x, _, z] = context
                    .forward(*entity)
                    .ok_or(EvalError::UnavailableEntityDirection(*entity))?;
                let planar = x.hypot(z);
                if !planar.is_finite() || planar == 0.0 {
                    return Err(EvalError::UnavailableEntityDirection(*entity));
                }
                // The authored right vector uses body yaw, independent of pitch.
                Value::Vector([rounded(z / planar), 0.0, rounded(-x / planar)])
            }
            "STU_021D01CD" | "STU_C8C4C20D" | "STU_40AC5AE4"
                if native_shape(config, class, Some("m_entity")) =>
            {
                if let Some(value) = context.native(config) {
                    return Ok(value);
                }
                let value = self.config(child(config, "m_entity"), context, nested)?;
                let Some(Value::Entity(entity)) = first_scalar(&value) else {
                    // The native transform lookup has no entity for a position literal.
                    return Ok(Value::Null);
                };
                if class == "STU_40AC5AE4" {
                    // GetViewPitch, as reconstructed by the 104319 scene
                    // reference (driver 40AC5AE4): the entity's pitch in
                    // degrees, straight from its mover pose.
                    let pitch = context
                        .pitch(*entity)
                        .filter(|degrees| degrees.is_finite())
                        .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?;
                    return Ok(Value::Float(rounded(pitch)));
                }
                let forward = context
                    .forward(*entity)
                    .filter(|point| point.iter().all(|axis| axis.is_finite()))
                    .ok_or_else(|| EvalError::UnsupportedConfig(class.into()))?;
                if class == "STU_021D01CD" {
                    Value::Vector(forward)
                } else {
                    // CF3510, as reconstructed by the 104319 scene reference.
                    let [x, _, z] = forward;
                    Value::Float(if x == 0.0 && z <= 0.0 {
                        0.0
                    } else {
                        rounded(rounded(x.atan2(z)) * rounded(180.0 / std::f64::consts::PI))
                    })
                }
            }
            "STU_B113D362" if native_fields(config, &["m_7C831A8D", "m_C0EDD7EC"]) => {
                let radians = |value: &Value| {
                    rounded(to_float(value) * rounded(std::f64::consts::PI / 180.0))
                };
                let yaw = radians(&self.config(child(config, "m_7C831A8D"), context, nested)?);
                let pitch = radians(&self.config(child(config, "m_C0EDD7EC"), context, nested)?);
                let (sin_yaw, cos_yaw) = yaw.sin_cos();
                let (sin_pitch, cos_pitch) = pitch.sin_cos();
                Value::Vector([
                    rounded(rounded(sin_yaw) * rounded(cos_pitch)),
                    -rounded(sin_pitch),
                    rounded(rounded(cos_yaw) * rounded(cos_pitch)),
                ])
            }
            "STUConfigVarAnimCategory"
                if fields.get("m_category") == Some(&Json::Null)
                    && child(config, "m_resourceKey").is_null() =>
            {
                Value::Null
            }
            _ => {
                return self
                    .config_value_extended(config, fields, class, value, nested, context, initial);
            }
        };
        Ok(result)
    }
}
