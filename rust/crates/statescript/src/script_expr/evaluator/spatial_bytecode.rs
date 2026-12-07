use super::*;

impl Evaluator {
    pub(super) fn room_facts_match(
        &mut self,
        filter: &RoomEntityFilter,
        entity_alive: bool,
        entity_tags: Option<&crate::script_init::TargetTagSnapshot>,
    ) -> Result<bool, EvalError> {
        if filter.alive.is_some_and(|alive| alive != entity_alive) {
            return Ok(false);
        }
        let Some(tags) = &filter.tags else {
            return Ok(true);
        };
        let entity_tags = entity_tags.ok_or(EvalError::UnavailableRoomEntityFacts)?;
        let mut unresolved = false;
        for (clause, tags) in [
            (RoomTagClause::All, &tags.all),
            (RoomTagClause::Any, &tags.any),
            (RoomTagClause::None, &tags.none),
        ] {
            match self.room_tag_clause(clause, tags, entity_tags)? {
                Some(false) => return Ok(false),
                None => unresolved = true,
                Some(true) => (),
            }
        }
        if unresolved {
            Err(EvalError::UnavailableRoomEntityFacts)
        } else {
            Ok(true)
        }
    }

    pub(super) fn room_tag_clause(
        &mut self,
        clause: RoomTagClause,
        tags: &[u64],
        facts: &crate::script_init::TargetTagSnapshot,
    ) -> Result<Option<bool>, EvalError> {
        if tags.is_empty() {
            return Ok(Some(true));
        }
        let mut unresolved = false;
        for &tag in tags {
            self.charge()?;
            match (clause, facts.presence(tag)) {
                (RoomTagClause::All, Some(false)) | (RoomTagClause::None, Some(true)) => {
                    return Ok(Some(false));
                }
                (RoomTagClause::Any, Some(true)) => return Ok(Some(true)),
                (_, None) => unresolved = true,
                _ => (),
            }
        }
        Ok((!unresolved).then_some(!matches!(clause, RoomTagClause::Any)))
    }

    pub(super) fn entities_in_radius(
        &mut self,
        fields: &serde_json::Map<String, Json>,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        self.select_in_radius(fields, context, depth, false, |entity, _, _| {
            Value::Entity(entity)
        })
        .map(Value::Array)
    }

    pub(super) fn segment_clear(
        &mut self,
        fields: &serde_json::Map<String, Json>,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let Some((origin, target)) = fields
            .get("origin")
            .zip(fields.get("target"))
            .filter(|_| fields.len() == 3)
        else {
            return Err(EvalError::MalformedConfig(
                "expected SegmentClear origin and target",
            ));
        };
        let origin = self.segment_endpoint(origin, context, depth)?;
        let target = self.segment_endpoint(target, context, depth)?;
        self.spatial_line_clear(context, origin, target)
            .map(Value::Bool)
    }

    pub(super) fn clamp_direction(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let mut angles = [[0.0; 2]; 2];
        for (field, limit_basis) in ["m_32B00625", "m_3661BC45"].into_iter().zip(&mut angles) {
            let Value::Vector([x, y, z]) = self.config(child(config, field), context, depth)?
            else {
                return Ok(Value::Null);
            };
            let norm_squared = x * x + y * y + z * z;
            if ![x, y, z].into_iter().all(f64::is_finite)
                || norm_squared <= 100.0 * f64::from(f32::MIN_POSITIVE)
            {
                return Ok(Value::Null);
            }
            // Match the Python reference's near-unit normalization threshold.
            let y = if (norm_squared - 1.0).abs() > 0.008 {
                rounded(y / norm_squared.sqrt())
            } else {
                y
            };
            *limit_basis = [rounded(x.atan2(z)), rounded((-y).clamp(-1.0, 1.0).asin())];
        }

        let limits = [
            self.scalar_config(
                child(config, "m_5023B9B0"),
                context,
                depth,
                Value::Float(0.0),
            )?,
            self.scalar_config(
                child(config, "m_E26E5E09"),
                context,
                depth,
                Value::Float(0.0),
            )?,
        ];
        let [mut direction, reference] = angles;
        for ((angle, center), limit) in direction.iter_mut().zip(reference).zip(limits) {
            let degrees = match limit {
                Value::Integer(value @ 0..) => value as f64,
                Value::Float(value) if value.is_finite() && value >= 0.0 => value,
                _ => return Ok(Value::Null),
            };
            let limit = degrees.to_radians();
            let delta = *angle - center;
            let turn = std::f64::consts::TAU;
            let shortest = delta - turn * (delta / turn).round_ties_even();
            if shortest.abs() > limit {
                *angle = rounded(center + limit.copysign(shortest));
            }
        }

        let [yaw, pitch] = direction;
        let horizontal = pitch.cos();
        Ok(Value::Vector([
            rounded(yaw.sin() * horizontal),
            rounded(-pitch.sin()),
            rounded(yaw.cos() * horizontal),
        ]))
    }

    pub(super) fn ray_cast(
        &mut self,
        fields: &serde_json::Map<String, Json>,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let Some(((origin, direction), max_distance)) = fields
            .get("origin")
            .zip(fields.get("direction"))
            .zip(fields.get("max_distance"))
            .filter(|_| fields.len() == 4)
        else {
            return Err(EvalError::MalformedConfig(
                "expected RayCast origin, direction, and max_distance",
            ));
        };
        let SpatialRay {
            origin,
            direction,
            max_distance,
        } = self.ray_parameters(origin, direction, max_distance, context, depth)?;
        self.charge()?;
        let hit = context
            .spatial_ray_cast(origin, direction, max_distance)
            .ok_or(EvalError::UnavailableSpatialRayCast)?;
        let Some(hit) = hit else {
            return Ok(Value::Array(Vec::new()));
        };
        if !hit.distance.is_finite()
            || hit.distance <= 0.0
            || hit.distance > max_distance
            || !hit.point.iter().all(|axis| axis.is_finite())
            || SpatialCone::scale_direction(hit.normal).is_none()
        {
            return Err(EvalError::UnavailableSpatialRayCast);
        }
        Ok(Value::Array(vec![
            Value::Float(hit.distance),
            Value::Vector(hit.point),
            Value::Vector(hit.normal),
        ]))
    }

    pub(super) fn ray_parameters(
        &mut self,
        origin: &Json,
        direction: &Json,
        max_distance: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<SpatialRay, EvalError> {
        let origin = self.segment_endpoint(origin, context, depth)?;
        let direction_error = EvalError::MalformedConfig("expected a finite nonzero ray direction");
        let Value::Vector(direction) = self.config(direction, context, depth)? else {
            return Err(direction_error);
        };
        let scaled = SpatialCone::scale_direction(direction).ok_or(direction_error)?;
        let magnitude = scaled.iter().map(|axis| axis * axis).sum::<f64>().sqrt();
        let direction = scaled.map(|axis| axis / magnitude);
        let max_distance = match self.config(max_distance, context, depth)? {
            Value::Float(value) => value,
            Value::Integer(value) => value as f64,
            _ => {
                return Err(EvalError::MalformedConfig(
                    "expected a finite positive ray distance",
                ));
            }
        };
        if !max_distance.is_finite() || max_distance <= 0.0 {
            return Err(EvalError::MalformedConfig(
                "expected a finite positive ray distance",
            ));
        }
        Ok(SpatialRay {
            origin,
            direction,
            max_distance,
        })
    }

    pub(super) fn entity_ray_cast(
        &mut self,
        fields: &serde_json::Map<String, Json>,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let filter = fields.get("filter");
        let Some(((origin, direction), max_distance)) = fields
            .get("origin")
            .zip(fields.get("direction"))
            .zip(fields.get("max_distance"))
            .filter(|_| fields.len() == 4 + usize::from(filter.is_some()))
        else {
            return Err(EvalError::MalformedConfig(
                "expected EntityRayCast origin, direction, max_distance, and optional filter",
            ));
        };
        let SpatialRay {
            origin,
            direction,
            max_distance,
        } = self.ray_parameters(origin, direction, max_distance, context, depth)?;
        let filter = self.room_entity_filter(filter, context, depth)?;
        let mut candidates = self.select_room_candidates(&filter, context, |_| Some(()))?;
        candidates.sort_unstable_by_key(|(candidate, _)| candidate.entity);
        for group in candidates.chunk_by(|a, b| a.0.entity == b.0.entity) {
            let candidate = group[0].0;
            if group
                .iter()
                .any(|(row, _)| row.position != candidate.position || row.team != candidate.team)
            {
                return Err(EvalError::UnavailableSpatialCandidates);
            }
        }
        candidates.dedup_by_key(|(candidate, _)| candidate.entity);
        let targets = candidates
            .into_iter()
            .map(|(candidate, _)| candidate.entity)
            .collect::<Vec<_>>();
        for _ in &targets {
            self.charge()?;
        }
        self.charge()?;
        let hit = context
            .spatial_actor_ray_cast(origin, direction, max_distance, &targets)
            .ok_or(EvalError::UnavailableSpatialRayCast)?;
        let Some(hit) = hit else {
            return Ok(Value::Array(Vec::new()));
        };
        if !hit.distance.is_finite()
            || hit.distance < 0.0
            || hit.distance > max_distance
            || targets.binary_search(&hit.entity).is_err()
        {
            return Err(EvalError::UnavailableSpatialRayCast);
        }
        let point = std::array::from_fn(|axis| origin[axis] + direction[axis] * hit.distance);
        if !point.iter().all(|part| part.is_finite()) {
            return Err(EvalError::UnavailableSpatialRayCast);
        }
        Ok(Value::Array(vec![
            Value::Entity(hit.entity),
            Value::Float(hit.distance),
            Value::Vector(point),
        ]))
    }

    pub(super) fn segment_endpoint(
        &mut self,
        operand: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<[f64; 3], EvalError> {
        match self.config(operand, context, depth)? {
            Value::Vector(endpoint) if endpoint.iter().all(|axis| axis.is_finite()) => Ok(endpoint),
            _ => Err(EvalError::MalformedConfig(
                "expected a finite segment endpoint",
            )),
        }
    }

    pub(super) fn spatial_line_clear(
        &mut self,
        context: &mut dyn Context,
        origin: [f64; 3],
        target: [f64; 3],
    ) -> Result<bool, EvalError> {
        self.charge()?;
        context
            .spatial_line_clear(origin, target)
            .ok_or(EvalError::UnavailableSpatialVisibility)
    }

    pub(in crate::script_expr) fn radial_health_changes(
        &mut self,
        area: &Json,
        delta: &Json,
        edge_scale: Option<&Json>,
        context: &mut dyn Context,
    ) -> Result<Vec<(u32, f64)>, EvalError> {
        let area = area
            .as_object()
            .filter(|fields| fields.get("$").and_then(Json::as_str) == Some("EntitiesInRadius"))
            .ok_or(EvalError::MalformedConfig(
                "expected an EntitiesInRadius area",
            ))?;
        let delta = self
            .finite_operand(delta, context)?
            .filter(|delta| *delta != 0.0)
            .ok_or(EvalError::MalformedConfig(
                "expected a finite nonzero radial health delta",
            ))?;
        let edge_scale = match edge_scale {
            Some(operand) => self
                .finite_operand(operand, context)?
                .filter(|edge| (0.0..=1.0).contains(edge))
                .ok_or(EvalError::MalformedConfig(
                    "expected a radial health edge scale from zero to one",
                ))?,
            None => 1.0,
        };
        let mut changes =
            self.select_in_radius(area, context, 1, true, |entity, distance, radius| {
                let scale = if radius == 0.0 {
                    1.0
                } else {
                    let fraction = distance / radius;
                    (1.0 - fraction) + fraction * edge_scale
                };
                (entity, delta * scale)
            })?;
        changes.retain(|&(_, change)| change != 0.0);
        Ok(changes)
    }

    pub(super) fn finite_operand(
        &mut self,
        operand: &Json,
        context: &mut dyn Context,
    ) -> Result<Option<f64>, EvalError> {
        Ok(match self.config(operand, context, 0)? {
            Value::Integer(value) => Some(value as f64),
            Value::Float(value) if value.is_finite() => Some(value),
            _ => None,
        })
    }

    pub(super) fn select_in_radius<T>(
        &mut self,
        fields: &serde_json::Map<String, Json>,
        context: &mut dyn Context,
        depth: usize,
        require_consistent_distance: bool,
        mut project: impl FnMut(u32, f64, f64) -> T,
    ) -> Result<Vec<T>, EvalError> {
        let filter = fields.get("filter");
        let cone = fields.get("cone");
        let visibility = fields.get("line_of_sight");
        let expected_fields = 3
            + usize::from(filter.is_some())
            + usize::from(cone.is_some())
            + usize::from(visibility.is_some());
        let Some((center, radius)) = fields
            .get("center")
            .zip(fields.get("radius"))
            .filter(|_| fields.len() == expected_fields)
        else {
            return Err(EvalError::MalformedConfig("expected a center and radius"));
        };
        let line_of_sight = match visibility {
            None => false,
            Some(Json::Bool(required)) => *required,
            _ => {
                return Err(EvalError::MalformedConfig(
                    "expected a boolean line_of_sight",
                ));
            }
        };
        self.charge()?;
        let center = match self.config(center, context, depth)? {
            Value::Vector(center) if center.iter().all(|axis| axis.is_finite()) => center,
            _ => {
                return Err(EvalError::MalformedConfig(
                    "expected a finite center vector",
                ));
            }
        };
        let radius = match self.config(radius, context, depth)? {
            Value::Integer(value) if value >= 0 => value as f64,
            Value::Float(value) if value.is_finite() && value >= 0.0 => value,
            _ => {
                return Err(EvalError::MalformedConfig(
                    "expected a finite nonnegative radius",
                ));
            }
        };
        let filter = self.room_entity_filter(filter, context, depth)?;

        let cone = cone
            .map(|cone| self.spatial_cone(cone, context, depth))
            .transpose()?;
        let mut matches = self.select_room_candidates(&filter, context, |candidate| {
            let offset = std::array::from_fn(|axis| candidate.position[axis] - center[axis]);
            let [dx, dy, dz] = offset;
            let distance = dx.hypot(dy).hypot(dz);
            (distance <= radius && cone.as_ref().is_none_or(|cone| cone.contains(offset)))
                .then_some(distance)
        })?;
        matches.sort_unstable_by_key(|(candidate, _)| candidate.entity);
        if !line_of_sight {
            if require_consistent_distance {
                for group in matches.chunk_by(|a, b| a.0.entity == b.0.entity) {
                    let distance = group[0].1;
                    if group.iter().any(|(_, other)| *other != distance) {
                        return Err(EvalError::UnavailableSpatialCandidates);
                    }
                }
            }
            matches.dedup_by_key(|(candidate, _)| candidate.entity);
            return Ok(matches
                .into_iter()
                .map(|(candidate, distance)| project(candidate.entity, distance, radius))
                .collect());
        }

        // Own only the surviving segments before calling into the host again.
        let mut segments = Vec::new();
        for group in matches.chunk_by(|a, b| a.0.entity == b.0.entity) {
            let (candidate, distance) = group[0];
            if group
                .iter()
                .any(|(row, _)| row.position != candidate.position)
            {
                return Err(EvalError::UnavailableSpatialVisibility);
            }
            segments.push((candidate.entity, candidate.position, distance));
        }
        let mut hits = Vec::new();
        for (entity, position, distance) in segments {
            if self.spatial_line_clear(context, center, position)? {
                hits.push(project(entity, distance, radius));
            }
        }
        Ok(hits)
    }

    pub(super) fn select_room_candidates<T>(
        &mut self,
        filter: &RoomEntityFilter,
        context: &mut dyn Context,
        mut select: impl FnMut(SpatialCandidate) -> Option<T>,
    ) -> Result<Vec<(SpatialCandidate, T)>, EvalError> {
        let candidates = context
            .spatial_candidates()
            .ok_or(EvalError::UnavailableSpatialCandidates)?;
        let mut source_team: Option<Option<u8>> = None;
        let mut matches = Vec::new();
        for &candidate in candidates {
            let SpatialCandidate {
                entity,
                position,
                team,
            } = candidate;
            self.charge()?;
            if !valid_entity(entity) || !position.iter().all(|axis| axis.is_finite()) {
                return Err(EvalError::UnavailableSpatialCandidates);
            }
            if filter.relation.is_some_and(|(source, _)| entity == source) {
                if source_team
                    .replace(team)
                    .is_some_and(|previous| previous != team)
                {
                    return Err(EvalError::UnavailableSpatialCandidates);
                }
                continue;
            }
            if let Some(sample) = select(candidate) {
                matches.push((candidate, sample));
            }
        }
        if let Some((_, relation)) = filter.relation {
            let source_team = source_team.ok_or(EvalError::UnavailableSpatialCandidates)?;
            matches.retain(|(candidate, _)| relation.matches(source_team, candidate.team));
        }
        if filter.needs_facts() {
            let entities = context
                .room_entities()
                .ok_or(EvalError::UnavailableRoomEntityFacts)?;
            if filter
                .relation
                .is_some_and(|(source, _)| !entities.get(&source).is_some_and(|facts| facts.alive))
            {
                return Err(EvalError::UnavailableRoomEntityFacts);
            }
            let mut filtered = Vec::with_capacity(matches.len());
            for (candidate, sample) in matches {
                let facts = entities
                    .get(&candidate.entity)
                    .ok_or(EvalError::UnavailableRoomEntityFacts)?;
                if facts.alive && self.room_facts_match(filter, facts.alive, Some(&facts.tags))? {
                    filtered.push((candidate, sample));
                }
            }
            matches = filtered;
        }
        Ok(matches)
    }

    pub(super) fn spatial_cone(
        &mut self,
        cone: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<SpatialCone, EvalError> {
        let Some((direction, half_angle)) = cone
            .as_object()
            .filter(|cone| cone.len() == 2)
            .and_then(|cone| cone.get("direction").zip(cone.get("half_angle_degrees")))
        else {
            return Err(EvalError::MalformedConfig(
                "expected a cone direction and half angle",
            ));
        };
        let direction = match self.config(direction, context, depth)? {
            Value::Vector(vector) => SpatialCone::scale_direction(vector),
            _ => None,
        }
        .ok_or(EvalError::MalformedConfig(
            "expected a finite nonzero cone direction",
        ))?;
        let invalid_angle =
            EvalError::MalformedConfig("expected a cone half angle from 0 to 180 degrees");
        let degrees = match self.config(half_angle, context, depth)? {
            Value::Integer(value) => value as f64,
            Value::Float(value) => value,
            _ => return Err(invalid_angle),
        };
        if !(0.0..=180.0).contains(&degrees) {
            return Err(invalid_angle);
        }
        let angle = degrees.to_radians();
        // Allow a relative rounding margin at an inclusive boundary.
        let angle_limit = angle + angle * (4.0 * f64::EPSILON);
        Ok(SpatialCone {
            direction,
            angle_limit,
        })
    }

    pub(super) fn expression(
        &mut self,
        config: &Json,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let Expression {
            code,
            dynamics,
            floats,
            configs,
        } = Expression::read(config)?;
        let mut pc = 0;
        let mut stack = Vec::new();
        while pc < code.len() {
            if self.steps >= self.limit {
                return Err(EvalError::BudgetExceeded {
                    offset: pc,
                    limit: self.limit,
                });
            }
            self.steps += 1;
            let opcode = byte(&code[pc], pc)?;
            let width = operand_count(opcode);
            let next = pc + 1 + width;
            let operands = code
                .get(pc + 1..next)
                .ok_or_else(|| malformed(pc, "truncated opcode"))?;
            let mut args = [0; 2];
            for (index, (arg, value)) in args.iter_mut().zip(operands).enumerate() {
                *arg = byte(value, pc + 1 + index)?;
            }
            let arg = args[0];
            let value = match opcode {
                0 => break,
                1 => {
                    pc = jump(pc, arg, code.len())?;
                    continue;
                }
                2 | 3 => {
                    let top = stack
                        .last()
                        .ok_or_else(|| malformed(pc, "expression stack underflow"))?;
                    if truthy(top) != (opcode == 2) {
                        pc = jump(pc, arg, code.len())?;
                    } else {
                        stack.pop();
                        pc = next;
                    }
                    continue;
                }
                4 | 5 => {
                    let flag = truthy(&pop(&mut stack, pc)?);
                    pc = if flag == (opcode == 5) {
                        jump(pc, arg, code.len())?
                    } else {
                        next
                    };
                    continue;
                }
                6 => {
                    let value = table(floats, arg, pc)?;
                    if value.is_null() {
                        return Err(malformed(pc, "expected a float constant"));
                    }
                    Value::Float(rounded(number(value)?))
                }
                7 => Value::Integer(i64::from(identifier(table(dynamics, arg, pc)?)?)),
                8 | 9 => context.variable(stack_var(dynamics, arg, pc)?),
                10 => context.parent_variable(arg, stack_var(dynamics, args[1], pc)?),
                11 | 12 => {
                    let scope = if opcode == 11 {
                        Scope::Instance
                    } else {
                        Scope::Entity
                    };
                    lookup(&pop(&mut stack, pc)?, scope).map_or(Value::Null, |variable| {
                        context.parent_variable(arg, variable)
                    })
                }
                13 => self.parameter(context, identifier(table(dynamics, arg, pc)?)?),
                14 => {
                    let value = configs.get(usize::from(arg)).unwrap_or(&Json::Null);
                    self.config(value, context, depth)?
                }
                15 | 16 => {
                    let (object, key) = pair(&mut stack, pc)?;
                    entity_member(&object, &key, context)?
                }
                17 => {
                    let (object, key) = pair(&mut stack, pc)?;
                    index(object, &key)
                }
                18 => {
                    let length = match pop(&mut stack, pc)? {
                        Value::Array(items) => items.len() as i64,
                        _ => 0,
                    };
                    Value::Integer(length)
                }
                19 => {
                    let start = stack
                        .len()
                        .checked_sub(usize::from(arg) * 2)
                        .ok_or_else(|| malformed(pc, "expression stack underflow"))?;
                    let mut items = stack.split_off(start).into_iter();
                    let pairs = std::iter::from_fn(|| {
                        let key = Value::Integer(to_int(&items.next()?, 0));
                        Some((key, items.next()?))
                    });
                    Value::Map(pairs.collect())
                }
                20 => {
                    let start = stack
                        .len()
                        .checked_sub(usize::from(arg))
                        .ok_or_else(|| malformed(pc, "expression stack underflow"))?;
                    Value::Array(stack.split_off(start))
                }
                21 => context.parent_entity(arg),
                22 => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let mut items = into_array(a);
                    items.extend(into_array(b));
                    Value::Array(items)
                }
                23..=28 => {
                    let (a, b) = pair(&mut stack, pc)?;
                    arithmetic(opcode, &a, &b, context)?
                }
                29 => {
                    let operand = pop(&mut stack, pc)?;
                    match super::first_scalar(&operand) {
                        Some(Value::Vector(parts)) => Value::Vector(parts.map(|part| -part)),
                        _ => Value::Float(rounded(-to_float(&operand))),
                    }
                }
                30 => Value::Bool(!truthy(&pop(&mut stack, pc)?)),
                31 | 32 => {
                    let scope = if opcode == 31 {
                        Scope::Instance
                    } else {
                        Scope::Entity
                    };
                    lookup(&pop(&mut stack, pc)?, scope)
                        .map_or(Value::Null, |variable| context.variable(variable))
                }
                33..=36 => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let (a, b) = (to_float(&a), to_float(&b));
                    Value::Bool(match opcode {
                        33 => a - EPSILON <= b,
                        34 => a < b - EPSILON,
                        35 => a + EPSILON >= b,
                        36 => a > b + EPSILON,
                        _ => unreachable!(),
                    })
                }
                37 | 38 => {
                    let (a, b) = pair(&mut stack, pc)?;
                    Value::Bool(equal(&a, &b) == (opcode == 37))
                }
                39 => {
                    let value = to_float(&pop(&mut stack, pc)?);
                    Value::Float(if value > 0.0 {
                        rounded(value.sqrt())
                    } else {
                        0.0
                    })
                }
                42 | 43 => {
                    let radians = rounded(to_float(&pop(&mut stack, pc)?));
                    Value::Float(rounded(if opcode == 42 {
                        radians.sin()
                    } else {
                        radians.cos()
                    }))
                }
                46..=48 => {
                    // The degree operators round the result after applying trig.
                    let degrees = to_float(&pop(&mut stack, pc)?);
                    if degrees.is_infinite() {
                        return Err(malformed(pc, "infinite degree operand"));
                    }
                    let radians = degrees.to_radians();
                    let value = match opcode {
                        46 => radians.sin(),
                        47 => radians.cos(),
                        48 => radians.tan(),
                        _ => unreachable!(),
                    };
                    Value::Float(rounded(value))
                }
                49 => {
                    let (y, x) = pair(&mut stack, pc)?;
                    Value::Float(rounded(to_float(&y).atan2(to_float(&x)).to_degrees()))
                }
                50 | 51 => {
                    let value = pop(&mut stack, pc)?;
                    Value::Float(
                        vector_position(&value, context)?
                            .map_or_else(|| rounded(to_float(&value).abs()), magnitude),
                    )
                }
                52 => {
                    let [x, _, z] = vector(&pop(&mut stack, pc)?);
                    Value::Float(rounded(x.hypot(z)))
                }
                53 | 54 => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let a = vector_position(&a, context)?.unwrap_or([0.0; 3]);
                    let b = vector_position(&b, context)?.unwrap_or([0.0; 3]);
                    let delta = vector_op(a, b, |a, b| a - b);
                    Value::Float(if opcode == 53 {
                        magnitude(delta)
                    } else {
                        rounded(delta[0].hypot(delta[2]))
                    })
                }
                55 | 56 => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let [ax, ay, az] = vector(&a);
                    let [bx, by, bz] = vector(&b);
                    if opcode == 55 {
                        Value::Float(rounded(ax * bx + ay * by + az * bz))
                    } else {
                        Value::Vector([
                            rounded(ay * bz - az * by),
                            rounded(az * bx - ax * bz),
                            rounded(ax * by - ay * bx),
                        ])
                    }
                }
                57 => {
                    let parts = vector(&pop(&mut stack, pc)?);
                    let length = magnitude(parts);
                    Value::Vector(if length == 0.0 {
                        [0.0; 3]
                    } else {
                        parts.map(|part| rounded(part / length))
                    })
                }
                58 => {
                    let z = to_float(&pop(&mut stack, pc)?);
                    let (x, y) = pair(&mut stack, pc)?;
                    Value::Vector([to_float(&x), to_float(&y), z])
                }
                60..=62 => Value::Float(vector(&pop(&mut stack, pc)?)[usize::from(opcode - 60)]),
                63 | 64 => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let (a, b) = (to_float(&a), to_float(&b));
                    Value::Float(if opcode == 63 {
                        minimum(a, b)
                    } else {
                        maximum(a, b)
                    })
                }
                65 => {
                    let hi = to_float(&pop(&mut stack, pc)?);
                    let (value, lo) = pair(&mut stack, pc)?;
                    let (value, lo) = (to_float(&value), to_float(&lo));
                    Value::Float(maximum(minimum(value, maximum(lo, hi)), minimum(lo, hi)))
                }
                66 => Value::Float(rounded(to_float(&pop(&mut stack, pc)?).floor())),
                67 => Value::Float(rounded(to_float(&pop(&mut stack, pc)?).ceil())),
                68 => Value::Integer(i64::from(round_half_away(to_float(&pop(&mut stack, pc)?)))),
                69 | 70 => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let mut sample = context
                        .random_u64()
                        .ok_or(EvalError::UnsupportedOpcode { opcode, offset: pc })?;
                    if opcode == 70
                        || matches!(
                            (&a, &b),
                            (Value::Integer(_), Value::Integer(_) | Value::Bool(_))
                        )
                    {
                        let (a, b) = (to_int(&a, 0), to_int(&b, 0));
                        let low = i128::from(a.min(b));
                        let count = (i128::from(a.max(b)) - low + 1) as u128;
                        // Discard the incomplete residue range to keep inclusive integer rolls uniform.
                        let reject_below = (1_u128 << 64) % count;
                        while u128::from(sample) < reject_below {
                            if self.steps >= self.limit {
                                return Err(EvalError::BudgetExceeded {
                                    offset: pc,
                                    limit: self.limit,
                                });
                            }
                            self.steps += 1;
                            sample = context
                                .random_u64()
                                .ok_or(EvalError::UnsupportedOpcode { opcode, offset: pc })?;
                        }
                        Value::Integer((low + (u128::from(sample) % count) as i128) as i64)
                    } else {
                        let (a, b) = (to_float(&a), to_float(&b));
                        let unit = (sample >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0);
                        Value::Float(rounded(a + (b - a) * unit))
                    }
                }
                71 => {
                    let t = to_float(&pop(&mut stack, pc)?);
                    let (a, b) = pair(&mut stack, pc)?;
                    let (a, b) = (to_float(&a), to_float(&b));
                    Value::Float(rounded(a + (b - a) * t))
                }
                _ => return Err(EvalError::UnsupportedOpcode { opcode, offset: pc }),
            };
            stack.push(value);
            pc = next;
        }
        Ok(stack.pop().unwrap_or(Value::Null))
    }
}
