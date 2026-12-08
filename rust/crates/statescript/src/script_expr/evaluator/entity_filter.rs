use super::*;

impl Evaluator {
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
