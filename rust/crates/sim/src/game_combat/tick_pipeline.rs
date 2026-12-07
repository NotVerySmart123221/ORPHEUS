use super::*;

impl RoomSimulation {
    #[cfg(any(test, feature = "test-support"))]
    pub fn invalidate_bot_component(&mut self) -> bool {
        let Some(&entity) = self.actors_index().by_wire.values().next() else {
            return false;
        };
        let Ok(mut entity) = self.world.get_entity_mut(entity) else {
            return false;
        };
        entity.take::<BotState>().is_some()
    }

    #[cfg(test)]
    pub fn reset_test_bodies(&mut self) {
        let bot_entities: Vec<Entity> = self
            .actors_index_mut()
            .by_wire
            .drain(..)
            .map(|(_, entity)| entity)
            .collect();
        for entity in bot_entities {
            let _ = self.world.despawn(entity);
        }
        self.clear_players();
        self.clear_projectiles();
        let enemy_proj: Vec<Entity> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                e.get::<crate::script_enemy::EnemyProjectile>()
                    .map(|_| e.id())
            })
            .collect();
        for entity in enemy_proj {
            let _ = self.world.despawn(entity);
        }
        let misc_entities: Vec<Entity> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                (e.get::<SoulAnchorComponent>().is_some()
                    || e.get::<SelfDestructBombComponent>().is_some()
                    || e.get::<PendingDuplicateRevertComponent>().is_some()
                    || e.get::<WitchStaffLinkComponent>().is_some())
                .then_some(e.id())
            })
            .collect();
        for entity in misc_entities {
            let _ = self.world.despawn(entity);
        }
        self.clear_all_status_scripts_ecs();
        {
            let idx = self.actors_index_mut();
            idx.player_generations.clear();
            idx.latest_wire_generations.clear();
            idx.next_bot = BOT_ENTITY;
            idx.retired_entity_ids = Arc::default();
        }
        {
            let cfg = self.config_mut();
            cfg.combat_active = false;
            cfg.player_targets_active = false;
            cfg.protected_hero = None;
        }
        {
            let ev = self.events_mut();
            ev.created.clear();
            ev.player_events.clear();
            ev.player_deaths.clear();
            ev.observer_player_health.clear();
            ev.scene_messages.clear();
            ev.external_targets = None;
            ev.external_enemy_damage.clear();
            ev.scripted_health.clear();
            ev.retired_enemies.clear();
            ev.defender_messages.clear();
            ev.mode_voice_requests.clear();
            ev.player_cues.clear();
            ev.completed_career_records.clear();
        }
        {
            let sp = self.spatial_mut();
            sp.spatial_frame = None;
            #[cfg(any(test, feature = "inspector", feature = "test-support"))]
            {
                sp.debug_rays.clear();
            }
        }
        {
            let svc = self.services_mut();
            svc.projectile_reports = Default::default();
            svc.interactive_props = Default::default();
            svc.interactive_prop_floor_y = 0.0;
            svc.pvp_objective = None;
            svc.payload_contacts = None;
            svc.pvp_completion_emitted = false;
            svc.pending_match_winner = None;
            svc.last_pvp_payload_pos = None;
            svc.last_pvp_hud_key = None;
            svc.last_mode_clock_second = None;
            svc.workshop_state = workshop_bridge::RoomWorkshopState::default();
            #[cfg(feature = "lua-mods")]
            {
                svc.mod_host = None;
                svc.mod_state = mod_bridge::RoomModState::default();
            }
        }
        self.debug_assert_encounter_invariants();
    }
}
