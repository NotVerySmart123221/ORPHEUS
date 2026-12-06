//! Generic `World` host adapter for mode/encounter StateScript execution.

use std::sync::Arc;

use super::*;
use crate::{
    game_bots::BotWalk,
    game_service::player_entity,
    pve_encounter::messages::DefenderMessage,
    script_expr::{EntityRelation, native_shape},
};

pub(crate) struct EncounterWorld<'a> {
    pub(crate) graphs: &'a GraphStore,
    pub(crate) mode: u64,
    pub(crate) gate: &'a JunkensteinGate,
    pub(crate) anchors: &'a SpawnAnchors,
    pub(crate) gate_variables: &'a Variables,
    pub(crate) bodies: &'a mut RoomSimulation,
    pub(crate) creator: Option<EnemyCreator<'a>>,
    pub(crate) result_action: &'a mut Option<Site>,
    pub(crate) screens_complete: &'a mut bool,
    pub(crate) team: u8,
    pub(crate) difficulty: u64,
}

pub(crate) struct EnemyCreator<'a> {
    pub(crate) graphs: &'a Arc<GraphStore>,
    pub(crate) codecs: &'a Arc<CodecTable>,
    pub(crate) catalog: Option<&'a crate::npc_catalog::NpcCatalog>,
    pub(crate) heroes: &'a HeroCatalog,
    pub(crate) movers: &'a MoverCatalog,
    pub(crate) mode: u64,
    pub(crate) mode_variables: Arc<Variables>,
    pub(crate) tick: u32,
}

impl EncounterWorld<'_> {
    pub(in crate::game_combat) fn is_victory_voice(
        &self,
        node: &crate::script_graph::Node,
    ) -> bool {
        crate::pve_encounter::voice::victory_cue(node)
    }

    pub(in crate::game_combat) fn play_victory_voice(
        &mut self,
        site: Site,
        actor: &Value,
    ) -> Option<u64> {
        use crate::pve_encounter::voice::{VICTORY_CUE, VoiceRequest, victory_line};

        if (site.entity, site.graph, site.node) != (GAME_MODE_ENTITY, 0x0c8c, Some(221)) {
            return None;
        }
        let hero = match *actor {
            Value::Entity(entity) => self.bodies.encounter_enemy_hero(entity),
            Value::Asset(hero) => Some(hero),
            _ => None,
        };
        let (line, duration) = victory_line(hero);
        self.bodies.queue_mode_voice(VoiceRequest {
            anchor: GAME_MODE_ENTITY,
            speaker: GAME_MODE_ENTITY,
            stimulus: VICTORY_CUE,
            line,
        });
        Some(duration)
    }

    pub(in crate::game_combat) fn queue_mode_action(&mut self, site: Site) -> bool {
        if (site.entity, site.instance, site.graph)
            != (GAME_MODE_ENTITY, ENCOUNTER_INSTANCE, 0x0c8c)
        {
            return false;
        }
        self.result_action.get_or_insert(site);
        true
    }

    pub(in crate::game_combat) fn send_message(
        &mut self,
        _site: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if target != self.gate.entity {
            return false;
        }
        self.bodies
            .queue_scene_message(crate::script_enemy::SceneMessage {
                target,
                message,
                parameters: parameters.clone(),
            });
        true
    }

    pub(in crate::game_combat) fn route_game_message(
        &mut self,
        site: Site,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        use crate::pve_encounter::messages::{ENCOUNTER_RESULT, POST_MATCH_COMPLETE};

        if let Some(request) = DefenderMessage::victory_view(site, message, parameters) {
            return self.bodies.queue_defender_message(request);
        }

        if (site.entity, site.graph, site.node, message)
            == (GAME_MODE_ENTITY, 0x180a, Some(28), POST_MATCH_COMPLETE)
            && parameters.is_empty()
        {
            *self.screens_complete = true;
            return true;
        }

        if (site.entity, site.graph, site.node, message)
            == (GAME_MODE_ENTITY, 0x0c8c, Some(84), ENCOUNTER_RESULT)
        {
            if parameters.len() != 4
                || ![0x3ae, 0x3ad, 0x3b4, 0x3b5]
                    .into_iter()
                    .all(|id| parameters.contains_key(&id))
                || !self.bodies.queue_defender_message(DefenderMessage {
                    target: None,
                    source: site.entity,
                    message,
                    parameters: parameters.clone(),
                })
            {
                return false;
            }
            self.bodies
                .queue_scene_message(crate::script_enemy::SceneMessage {
                    target: self.gate.entity,
                    message,
                    parameters: parameters.clone(),
                });
            self.bodies.queue_enemy_result(parameters);
            return true;
        }
        // Defeat / gate-breach broadcast (`0x06AE`, e.g. from `0x0CDD:1`): deliver to
        // both the Castle Gate (`0x0CA7` hides the destroyed gate via `STU_33A46033`)
        // and Team 0 defenders (`0x0CA5`).
        if site.entity == GAME_MODE_ENTITY && message == 0x0240_0000_0000_06ae {
            self.bodies
                .queue_scene_message(crate::script_enemy::SceneMessage {
                    target: self.gate.entity,
                    message,
                    parameters: parameters.clone(),
                });
            let _ = self.bodies.queue_defender_message(DefenderMessage {
                target: None,
                source: site.entity,
                message,
                parameters: parameters.clone(),
            });
            return true;
        }
        site.entity == GAME_MODE_ENTITY
            && parameters.is_empty()
            && DefenderMessage::authored(site, message)
                .is_some_and(|message| self.bodies.queue_defender_message(message))
    }

    pub(in crate::game_combat) fn related_entity(
        &self,
        site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        if (site.entity, site.graph, site.node, relation)
            != (
                GAME_MODE_ENTITY,
                0x0cba,
                Some(9),
                EntityRelation::CurrentPossessor,
            )
        {
            return None;
        }
        self.bodies.encounter_possessor(entity)
    }

    pub(in crate::game_combat) fn play_script(
        &mut self,
        site: Site,
        target: u32,
        request: script_init::PlayScript,
    ) -> bool {
        self.bodies.queue_encounter_wave(site, target, request)
    }

    pub(in crate::game_combat) fn create_entity(
        &mut self,
        site: Site,
        request: &script_init::EntityCreation,
    ) -> Result<Option<u32>, String> {
        if site.entity != GAME_MODE_ENTITY {
            return Err("unsupported scene entity creation site".into());
        }
        let creator = self
            .creator
            .as_ref()
            .ok_or("missing prepared enemy creation services")?;
        let script_init::CreationKind::Hero { hero, .. } = &request.kind else {
            return Err("encounter creation requires an authored hero".into());
        };
        let definition = crate::npc_catalog::encounter_definition(
            creator.catalog,
            creator.graphs,
            creator.heroes,
            *hero,
        )
        .map_err(|error| error.to_string())?;
        let mover = creator.movers.for_body(Some(definition.body));
        self.bodies
            .create_enemy(crate::script_enemy::EnemySpawn {
                graphs: Arc::clone(creator.graphs),
                codecs: Arc::clone(creator.codecs),
                definition: &definition,
                request,
                mode: creator.mode,
                mode_variables: Arc::clone(&creator.mode_variables),
                tick: creator.tick,
                walk: BotWalk::from_mover(
                    mover.run_forward,
                    mover.accel_ground,
                    mover.decel_ground_base,
                ),
                gate: Some(crate::script_enemy::EnemyGate {
                    entity: self.gate.entity,
                    position: self.gate.position,
                }),
            })
            .map(Some)
    }

    pub(in crate::game_combat) fn creation_position(&self, entity: u32) -> Option<[f64; 3]> {
        self.anchors.position(entity)
    }

    pub(in crate::game_combat) fn entity_variable(&self, entity: u32, id: u32) -> Option<Value> {
        crate::entity_script_host::EntityScriptHost::resolve_mode_entity_variable(
            entity,
            self.gate.entity,
            self.gate_variables,
            id,
        )
    }

    pub(in crate::game_combat) fn static_target(&self, tag: u64) -> Option<u32> {
        match self.anchors.targets(tag)? {
            &[entity] => Some(entity),
            _ => None,
        }
    }

    pub(in crate::game_combat) fn position(&self, entity: u32) -> Option<[f64; 3]> {
        self.anchors.position(entity)
    }

    pub(in crate::game_combat) fn forward(&self, entity: u32) -> Option<[f64; 3]> {
        self.anchors.forward(entity)
    }

    pub(in crate::game_combat) fn team_members(&self, team: u8) -> Option<u32> {
        (team < 5).then_some(u32::from(team == self.team))
    }

    pub(in crate::game_combat) fn encounter_body_alive(&self, entity: u32) -> Option<bool> {
        Some(self.bodies.encounter_body_alive(entity))
    }

    pub(in crate::game_combat) fn has_target_tag(
        &self,
        site: Site,
        entity: u32,
        tag: u64,
    ) -> Option<bool> {
        if site.entity != GAME_MODE_ENTITY
            || !matches!(
                (site.graph, site.node, tag),
                (0x0c8c, Some(59), 0x0d60_0000_0000_011e)
                    | (0x0c8c, Some(61), 0x0d60_0000_0000_00f6)
                    | (0x0c8c, Some(58), 0x0d60_0000_0000_0120)
                    | (0x0c8c, Some(57), 0x0d60_0000_0000_00fa)
            )
        {
            return None;
        }
        self.bodies.encounter_body_has_target_tag(entity, tag)
    }

    pub(in crate::game_combat) fn participant_targets(
        &self,
        site: Site,
        filter: &serde_json::Value,
    ) -> Option<Vec<u32>> {
        let filter = filter.as_object()?;
        let player_query = (site.graph, site.node) == (0x0c8c, Some(231));
        let enemy_query = (site.graph, site.node) == (0x0cba, Some(56));
        let masks = [
            ("m_84065FD1", if player_query { 0x40000 } else { 1 }),
            (
                "m_1E14CCA8",
                if player_query { 0x800000 } else { 0x1000000 },
            ),
            ("m_4EA686DB", 0x10),
        ];
        if site.entity != GAME_MODE_ENTITY
            || !(player_query || enemy_query)
            || self.team != 0
            || filter
                .get("m_B486603E")
                .is_some_and(|value| !value.is_null())
            || !masks.iter().all(|(key, value)| {
                filter.get(*key).and_then(serde_json::Value::as_u64) == Some(*value)
            })
            || filter.iter().any(|(key, value)| {
                key != "$"
                    && !masks.iter().any(|(mask, _)| key == mask)
                    && !value.is_null()
                    && value.as_u64() != Some(0)
            })
        {
            return None;
        }
        Some(if player_query {
            let mut players: Vec<u32> = self
                .bodies
                .players_by_wire
                .iter()
                .filter_map(|(&wire, &entity)| {
                    let state = self
                        .bodies
                        .world
                        .get::<crate::game_combat::PlayerBodyState>(entity)?;
                    (state.team == 0 && state.alive()).then_some(wire)
                })
                .collect();
            if players.is_empty() {
                vec![player_entity(0)]
            } else {
                players.sort_unstable();
                players
            }
        } else {
            self.bodies
                .bodies()
                .ok()?
                .filter(|bot| bot.spawn.team == 1 && !bot.dead)
                .map(|bot| bot.entity)
                .collect()
        })
    }

    pub(in crate::game_combat) fn native(
        &self,
        site: Site,
        config: &serde_json::Value,
    ) -> Option<Value> {
        if native_shape(config, "STU_A3DEF368", None) {
            return Some(Value::Entity(GAME_MODE_ENTITY));
        }
        if site.entity == GAME_MODE_ENTITY
            && site.graph == 0x180a
            && native_shape(config, "STU_DAAE1875", None)
        {
            return Some(Value::Entity(0));
        }
        if site.entity == GAME_MODE_ENTITY
            && site.graph == 0x0cc0
            && config["$"] == "STU_B3E67A36"
            && crate::script_expr::native_fields(
                config,
                &["m_filter", "m_9C7BD8B8", "m_B486603E", "m_8B2A4DF3"],
            )
            && ["m_filter", "m_9C7BD8B8", "m_8B2A4DF3"]
                .iter()
                .all(|key| config[key].is_null())
        {
            let tag = crate::script_expr::target_tag_config(&config["m_B486603E"])?;
            if matches!(
                tag,
                0x0d60_0000_0000_00fa
                    | 0x0d60_0000_0000_00ff
                    | 0x0d60_0000_0000_011e
                    | 0x0d60_0000_0000_0120
            ) {
                let entity = self.anchors.targets(tag)?.first().copied().or_else(|| {
                    self.bodies
                        .bodies()
                        .ok()?
                        .map(|bot| bot.entity)
                        .find(|&body| {
                            self.bodies.encounter_body_has_target_tag(body, tag) == Some(true)
                        })
                });
                return Some(Value::Entity(entity.unwrap_or(0)));
            }
        }
        // Bind the queue input at the original difficulty assignment.
        (site.entity == GAME_MODE_ENTITY
            && site.graph == 0x0c8c
            && site.node == Some(263)
            && native_shape(config, "STU_7BD2CA19", Some("m_resourceKey"))
            && config
                .get("m_resourceKey")
                .is_some_and(serde_json::Value::is_null))
        .then_some(Value::Asset(self.difficulty))
    }
}
