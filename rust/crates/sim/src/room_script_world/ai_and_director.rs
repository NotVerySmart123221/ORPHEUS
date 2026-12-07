//! AI overrides, display names, witch-staff tracking, and gate team assignment
//! for [`super::ecs_host::RoomScriptWorld`].

use super::RoomScriptWorld;
use crate::script_init::*;

impl RoomScriptWorld<'_> {
    pub(super) fn ecs_assign_team(&mut self, site: Site, entity: u32, team: i8) -> bool {
        if self.owner_input().is_some() {
            return self.is_owner_site(site) && crate::script_expr::valid_entity(entity);
        }
        let Some(gate) = self.gate_mut() else {
            return false;
        };
        if site.entity != gate.entity || entity != gate.entity {
            return false;
        }
        gate.team = Some(team);
        true
    }

    pub(super) fn ecs_set_display_name(
        &mut self,
        site: Site,
        entity: u32,
        name: u64,
        active: bool,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_set_display_name(site, entity, name, active);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || entity != sub.entity {
            return false;
        }
        let Some(tags) = self.tags_mods_mut() else {
            return false;
        };
        if active {
            tags.display_names.insert(site, name);
        } else {
            tags.display_names.remove(&site);
        }
        true
    }

    pub(super) fn ecs_body_display_name(&self, site: Site, entity: u32) -> Option<String> {
        if self.npc_pair().is_some() {
            return self.npc_body_display_name(entity);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        self.ai_control()?.body_display_names.get(&entity).cloned()
    }

    pub(super) fn ecs_ai_walk_speed(&self, site: Site) -> Option<f64> {
        let sub = self.subject_comp()?;
        (site.entity == sub.entity)
            .then(|| self.pose().map(|p| p.walk_speed))
            .flatten()
    }

    pub(super) fn ecs_ai_control_override(
        &mut self,
        site: Site,
        record: AiControlOverride,
        active: bool,
    ) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_ai_control_override(site, record, active);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        let ai = self.ai_control_mut()?;
        let key = (site.instance, site.node.unwrap_or(0));
        if active {
            ai.ai_control_overrides.insert(key, record);
        } else {
            ai.ai_control_overrides.remove(&key);
        }
        Some(true)
    }

    pub(super) fn ecs_ai_facing(
        &mut self,
        site: Site,
        record: AiFacing,
        active: bool,
    ) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_ai_facing(site, record, active);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        let ai = self.ai_control_mut()?;
        let key = (site.instance, site.node.unwrap_or(0));
        if active {
            ai.ai_facing.insert(key, record);
        } else {
            ai.ai_facing.remove(&key);
        }
        Some(true)
    }

    pub(super) fn ecs_ai_weapon_override(
        &mut self,
        site: Site,
        record: AiWeaponOverride,
        active: bool,
    ) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_ai_weapon_override(site, record, active);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        if self.owner_input().is_none() && sub.owner == 0 {
            return (record.target == sub.entity && site.node.is_some()).then_some(false);
        }
        let ai = self.ai_control_mut()?;
        let key = (site.instance, site.node.unwrap_or(0));
        if active {
            ai.ai_weapon_overrides.insert(key, record);
        } else {
            ai.ai_weapon_overrides.remove(&key);
        }
        Some(true)
    }

    pub(super) fn ecs_ai_behavior_request(
        &mut self,
        site: Site,
        record: AiBehaviorRequest,
        active: bool,
    ) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_ai_behavior_request(site, record, active);
        }
        None
    }

    pub(super) fn ecs_selects_ai_behavior(&self, site: Site) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_selects_ai_behavior(site);
        }
        let sub = self.subject_comp()?;
        (self.owner_input().is_none() && sub.owner == 0 && site.entity == sub.entity)
            .then(|| sub.placement_graphs.contains(&site.graph))
    }

    pub(super) fn ecs_set_ai_control_setting(
        &mut self,
        site: Site,
        scalar: f32,
        flag: bool,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_set_ai_control_setting(site, scalar, flag);
        }
        false
    }

    pub(super) fn ecs_set_encounter_model_enabled(&mut self, site: Site, enabled: bool) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_set_encounter_model_enabled(site, enabled);
        }
        false
    }

    pub(super) fn ecs_summoner_beam_damage(
        &mut self,
        site: Site,
        target: u32,
        amount: f64,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_summoner_beam_damage(site, target, amount);
        }
        false
    }

    pub(super) fn ecs_witch_staff_targets(&self, site: Site, radius: f64) -> Option<Vec<u32>> {
        if self.npc_pair().is_some() {
            return self.npc_witch_staff_targets(site, radius);
        }
        if self.is_owner_site(site) {
            let Some(frame) = self.spatial_frame() else {
                return Some(Vec::new());
            };
            let sub = self.subject_comp()?;
            let pos = self.pose()?.position;
            let own_team = crate::match_scene::team_from_spawn_filter(sub.body_filter);
            let max_sq = radius * radius;
            let targets = frame
                .candidates()
                .iter()
                .filter(|c| c.entity != sub.entity && own_team.is_some() && c.team == own_team)
                .filter(|c| {
                    let dx = c.position[0] - pos[0];
                    let dy = c.position[1] - pos[1];
                    let dz = c.position[2] - pos[2];
                    dx * dx + dy * dy + dz * dz <= max_sq
                })
                .map(|c| c.entity)
                .collect();
            return Some(targets);
        }
        None
    }

    pub(super) fn ecs_set_witch_staff_effect(
        &mut self,
        site: Site,
        effect: Option<(u32, f64)>,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_set_witch_staff_effect(site, effect);
        }
        if self.owner_input().is_some() {
            return self.is_owner_site(site);
        }
        false
    }

    pub(super) fn ecs_heal_from_witch_staff(
        &mut self,
        site: Site,
        source: u32,
        amount: f64,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_heal_from_witch_staff(site, source, amount);
        }
        false
    }

    pub(super) fn ecs_objective_route_active(&self, site: Site) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_objective_route_active(site);
        }
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        self.ai_control()?.objective_route_active
    }

    pub(super) fn ecs_request_corpse_retirement(
        &mut self,
        site: Site,
        entity: u32,
        phase_exit: bool,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_request_corpse_retirement(site, entity, phase_exit);
        }
        if self.owner_input().is_some() {
            return self.owner_request_corpse_retirement(site, entity);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || entity != sub.entity {
            return false;
        }
        if let Some(ai) = self.ai_control_mut() {
            ai.retirement_requested = true;
            return true;
        }
        if let Some(sub_mut) = self.subject_comp_mut() {
            sub_mut.dead = true;
            return true;
        }
        false
    }
}
