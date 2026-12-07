//! AI overrides, display names, witch-staff tracking, and gate team assignment
//! for [`super::ecs_host::EcsScriptWorld`].

use super::ecs_host::EcsScriptWorld;
use crate::script_init::*;

impl EcsScriptWorld<'_> {
    pub(super) fn ecs_assign_team(&mut self, site: Site, entity: u32, team: i8) -> bool {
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
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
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
        _site: Site,
        _record: AiBehaviorRequest,
        _active: bool,
    ) -> Option<bool> {
        None
    }

    pub(super) fn ecs_selects_ai_behavior(&self, _site: Site) -> Option<bool> {
        None
    }

    pub(super) fn ecs_set_ai_control_setting(
        &mut self,
        _site: Site,
        _scalar: f32,
        _flag: bool,
    ) -> bool {
        false
    }

    pub(super) fn ecs_set_encounter_model_enabled(&mut self, _site: Site, _enabled: bool) -> bool {
        false
    }

    pub(super) fn ecs_summoner_beam_damage(
        &mut self,
        _site: Site,
        _target: u32,
        _amount: f64,
    ) -> bool {
        false
    }

    pub(super) fn ecs_witch_staff_targets(&self, _site: Site, _radius: f64) -> Option<Vec<u32>> {
        None
    }

    pub(super) fn ecs_set_witch_staff_effect(
        &mut self,
        _site: Site,
        _effect: Option<(u32, f64)>,
    ) -> bool {
        false
    }

    pub(super) fn ecs_heal_from_witch_staff(
        &mut self,
        _site: Site,
        _source: u32,
        _amount: f64,
    ) -> bool {
        false
    }

    pub(super) fn ecs_objective_route_active(&self, site: Site) -> Option<bool> {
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
        _phase_exit: bool,
    ) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || entity != sub.entity {
            return false;
        }
        let Some(ai) = self.ai_control_mut() else {
            return false;
        };
        ai.retirement_requested = true;
        true
    }
}
