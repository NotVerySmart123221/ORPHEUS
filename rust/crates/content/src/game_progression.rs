//! Pure career progression records shared between lobby account persistence and match simulation.

use std::collections::BTreeMap;

pub const XP_PER_LEVEL: u64 = 20_000;

/// Per-hero combat & time deltas accumulated during a match (split cleanly on hero switches).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeroCareerDelta {
    pub time_played_secs: f64,
    pub eliminations: u64,
    pub deaths: u64,
    pub hero_damage: f64,
    pub all_damage: f64,
    pub barrier_damage: f64,
    pub damage_taken: f64,
    pub healing: f64,
    pub self_healing: f64,
    pub damage_blocked: f64,
    pub objective_kills: u64,
    pub objective_time_secs: f64,
    pub final_blows: u64,
    pub solo_kills: u64,
    pub critical_hits: u64,
    pub critical_hit_kills: u64,
    pub defensive_assists: u64,
    pub offensive_assists: u64,
    pub environmental_kills: u64,
    pub melee_final_blows: u64,
    pub turrets_destroyed: u64,
    pub shots_fired: u64,
    pub shots_hit: u64,
    pub time_on_fire_secs: f64,
    pub kill_streak_best: u64,
    pub multikill_best: u64,
    pub multikills: u64,
    pub most_elims_in_life: u64,
    pub most_hero_damage_in_life: f64,
    /// Additional hero-specific retail `062` stat counters (e.g. resurrections, hooks, traps).
    pub custom_stats: BTreeMap<u64, f64>,
}

impl HeroCareerDelta {
    pub fn weapon_accuracy(&self) -> f64 {
        if self.shots_fired == 0 {
            0.0
        } else {
            (self.shots_hit as f64 / self.shots_fired as f64).clamp(0.0, 1.0)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.time_played_secs <= 0.0
            && self.eliminations == 0
            && self.deaths == 0
            && self.hero_damage <= 0.0
            && self.all_damage <= 0.0
            && self.healing <= 0.0
            && self.damage_blocked <= 0.0
            && self.damage_taken <= 0.0
            && self.shots_fired == 0
            && self.custom_stats.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatchXpBreakdown {
    pub time_played_xp: u64,
    pub match_finish_xp: u64,
    pub win_bonus_xp: u64,
    pub medal_bonus_xp: u64,
    pub consecutive_match_xp: u64,
    pub total_xp: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CareerMatchRecord {
    pub mode_name: String,
    pub mode_guid: u64,
    /// `true` when the match completed normally (awards games played/won, medals, XP);
    /// `false` on mid-match or training-room departure (persists per-hero time & combat stats only).
    pub completed: bool,
    pub won: bool,
    pub card_awarded: bool,
    pub duration_secs: f64,
    pub eliminations: u64,
    pub deaths: u64,
    pub hero_damage: u64,
    pub all_damage: u64,
    pub barrier_damage: u64,
    pub damage_taken: u64,
    pub healing: u64,
    pub self_healing: u64,
    pub damage_blocked: u64,
    pub objective_kills: u64,
    pub objective_time_secs: u64,
    pub final_blows: u64,
    pub solo_kills: u64,
    pub critical_hits: u64,
    pub critical_hit_kills: u64,
    pub defensive_assists: u64,
    pub offensive_assists: u64,
    pub environmental_kills: u64,
    pub melee_final_blows: u64,
    pub turrets_destroyed: u64,
    pub shots_fired: u64,
    pub shots_hit: u64,
    pub time_on_fire_secs: f64,
    pub kill_streak_best: u64,
    pub multikill_best: u64,
    pub multikills: u64,
    pub most_elims_in_life: u64,
    pub most_hero_damage_in_life: u64,
    pub gold_medals: u32,
    pub silver_medals: u32,
    pub bronze_medals: u32,
    pub per_hero: BTreeMap<u64, HeroCareerDelta>,
    pub xp: MatchXpBreakdown,
}
