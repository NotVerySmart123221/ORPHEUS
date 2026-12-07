use super::*;

impl RoomSimulation {
    #[cfg(any(test, feature = "test-support"))]
    pub fn invalidate_bot_component(&mut self) -> bool {
        let Some(&entity) = self.by_wire.values().next() else {
            return false;
        };
        let Ok(mut entity) = self.world.get_entity_mut(entity) else {
            return false;
        };
        entity.take::<BotState>().is_some()
    }

    #[cfg(test)]
    pub fn reset_test_bodies(&mut self) {
        for entity in self.by_wire.drain(..).map(|(_, entity)| entity) {
            self.world.despawn(entity);
        }
        self.clear_players();
        self.clear_projectiles();
        for entity in self.enemy_projectiles.drain(..) {
            self.world.despawn(entity);
        }
        self.projectile_reports = Default::default();
        self.player_generations.clear();
        self.latest_wire_generations.clear();
        self.next_bot = BOT_ENTITY;
        self.combat_active = false;
        self.player_targets_active = false;
        self.protected_hero = None;
        self.created.clear();
        self.player_events.clear();
        self.player_deaths.clear();
        self.observer_player_health.clear();
        self.scene_messages.clear();
        self.external_targets = None;
        self.external_enemy_damage.clear();
        self.scripted_health.clear();
        self.retired_enemies.clear();
        self.retired_entity_ids = Arc::default();
        self.spatial_frame = None;
        self.defender_messages.clear();
        self.mode_voice_requests.clear();
        self.player_cues.clear();
        self.witch_staff_links.clear();
        self.interactive_props = Default::default();
        self.interactive_prop_floor_y = 0.0;
        self.pvp_objective = None;
        self.payload_contacts = None;
        self.pvp_completion_emitted = false;
        self.pending_match_winner = None;
        self.last_pvp_payload_pos = None;
        self.last_pvp_hud_key = None;
        self.last_mode_clock_second = None;
        self.completed_career_records.clear();
        self.soul_anchors.clear();
        self.active_duplicates.clear();
        self.pending_duplicate_reverts.clear();
        self.self_destruct_bombs.clear();
        self.workshop_state = workshop_bridge::RoomWorkshopState::default();
        #[cfg(feature = "lua-mods")]
        {
            self.mod_host = None;
            self.mod_state = mod_bridge::RoomModState::default();
        }
        #[cfg(any(test, feature = "inspector", feature = "test-support"))]
        {
            self.debug_rays.clear();
        }
        self.debug_assert_encounter_invariants();
    }
}
