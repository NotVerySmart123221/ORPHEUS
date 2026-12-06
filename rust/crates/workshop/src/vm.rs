//! Deterministic Layer 2 Overwatch 1 Workshop VM (`orpheus-workshop`).
//!
//! Executes parsed `WorkshopProgram` rules on integer 16ms command ticks (`62.5 Hz`)
//! strictly after Layer 1 ECS/StateScript and strictly before Layer 3 Lua Super-Mods.
//! Emits pure-data `WorkshopEffect` commands so room simulation remains decoupled.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::ast::{
    WorkshopAction, WorkshopBinOp, WorkshopEventKind, WorkshopExpr, WorkshopModifyOp,
    WorkshopProgram, WorkshopRule, WorkshopTeamFilter, WorkshopUnaryOp, WorkshopWaitBehavior,
};

const TICKS_PER_SECOND: f64 = 62.5;
const MAX_ACTIONS_PER_STEP: usize = 256;
const MAX_ARRAY_LEN: usize = 256;
const MAX_HUD_TEXTS: usize = 128;

/// Runtime value stored in OW1 Workshop global/player variables and expression stacks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WorkshopValue {
    Null,
    Bool(bool),
    Number(f64),
    Vector([f64; 3]),
    Entity(u32),
    String(String),
    Array(Vec<WorkshopValue>),
}

impl WorkshopValue {
    pub fn as_bool(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Number(n) => n.is_finite() && *n != 0.0,
            Self::Vector(v) => v[0] != 0.0 || v[1] != 0.0 || v[2] != 0.0,
            Self::Entity(e) => *e != 0,
            Self::String(s) => !s.is_empty(),
            Self::Array(items) => !items.is_empty(),
        }
    }

    pub fn as_f64(&self) -> f64 {
        match self {
            Self::Number(n) if n.is_finite() => *n,
            Self::Bool(true) => 1.0,
            _ => 0.0,
        }
    }

    pub fn as_vec3(&self) -> [f64; 3] {
        match self {
            Self::Vector(v) => *v,
            _ => [0.0; 3],
        }
    }

    pub fn as_entity(&self) -> Option<u32> {
        match self {
            Self::Entity(e) if *e != 0 => Some(*e),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Vec<WorkshopValue> {
        match self {
            Self::Array(items) => items.clone(),
            Self::Null => Vec::new(),
            other => vec![other.clone()],
        }
    }

    pub fn as_display_string(&self) -> String {
        match self {
            Self::Null => String::from("Null"),
            Self::Bool(b) => b.to_string(),
            Self::Number(n) => {
                if (n - n.round()).abs() < 1e-6 {
                    format!("{}", n.round() as i64)
                } else {
                    format!("{n:.2}")
                }
            }
            Self::Vector(v) => format!("({:.2}, {:.2}, {:.2})", v[0], v[1], v[2]),
            Self::Entity(e) => format!("Entity(0x{e:08X})"),
            Self::String(s) => s.clone(),
            Self::Array(items) => {
                let rendered: Vec<String> =
                    items.iter().map(WorkshopValue::as_display_string).collect();
                format!("[{}]", rendered.join(", "))
            }
        }
    }
}

/// Read-only snapshot of a player passed into the Workshop VM on each tick/event.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkshopPlayerState {
    pub entity: u32,
    pub team: u8,
    pub hero_name: String,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub health: f64,
    pub max_health: f64,
    pub ult_charge: f64,
    pub alive: bool,
    pub grounded: bool,
    pub crouching: bool,
    pub held_buttons: u32,
    pub statuses: Vec<String>,
}

/// Snapshot of room state passed into the Workshop VM.
#[derive(Clone, Debug, Default)]
pub struct WorkshopWorldSnapshot {
    pub tick: u32,
    pub players: Vec<WorkshopPlayerState>,
}

impl WorkshopWorldSnapshot {
    fn player(&self, entity: u32) -> Option<&WorkshopPlayerState> {
        self.players.iter().find(|p| p.entity == entity)
    }
}

/// Event payload for discrete OW1 Workshop triggers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorkshopEvent {
    pub kind: WorkshopEventKind,
    pub event_player: Option<u32>,
    pub attacker: Option<u32>,
    pub victim: Option<u32>,
    pub healer: Option<u32>,
    pub damage: f64,
}

/// Pure-data effect emitted by the Workshop VM for `RoomSimulation` (Layer 2) to apply.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkshopEffect {
    Teleport {
        entity: u32,
        position: [f64; 3],
    },
    ApplyImpulse {
        entity: u32,
        velocity: [f64; 3],
    },
    SetGravityPercent {
        entity: u32,
        percent: f64,
    },
    SetMoveSpeedPercent {
        entity: u32,
        percent: f64,
    },
    Damage {
        target: u32,
        attacker: Option<u32>,
        amount: f64,
    },
    Heal {
        target: u32,
        healer: Option<u32>,
        amount: f64,
    },
    Kill {
        target: u32,
        killer: Option<u32>,
    },
    Respawn {
        entity: u32,
    },
    SetStatus {
        entity: u32,
        status: String,
        duration: f64,
    },
    ClearStatus {
        entity: u32,
        status: String,
    },
    SetUltimateCharge {
        entity: u32,
        percent: f64,
    },
    SmallMessage {
        audience: Option<u32>,
        text: String,
    },
    BigMessage {
        audience: Option<u32>,
        text: String,
    },
    CreateHudText {
        hud: WorkshopHudText,
    },
    DestroyHudText {
        id: u32,
    },
    DestroyAllHudText,
}

/// Active Workshop HUD Text entry created via `Create HUD Text`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkshopHudText {
    pub id: u32,
    pub audience: Option<u32>,
    pub header: String,
    pub subheader: String,
    pub text: String,
    pub location: String,
    pub sort_order: f64,
}

#[derive(Clone, Debug)]
struct ActiveChase {
    destination: f64,
    rate_per_sec: f64,
}

#[derive(Clone, Debug)]
struct SuspendedRule {
    rule_index: usize,
    event_player: Option<u32>,
    attacker: Option<u32>,
    victim: Option<u32>,
    healer: Option<u32>,
    damage: f64,
    next_action: usize,
    resume_tick: u32,
    behavior: WorkshopWaitBehavior,
}

/// Diagnostic summary of the active Layer 2 OW1 Workshop VM (for Web 3D Inspector).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkshopStatus {
    pub rule_count: usize,
    pub active_rules: usize,
    pub global_variables: BTreeMap<String, String>,
    pub pending_waits: usize,
    pub active_hud_texts: usize,
    pub active_chases: usize,
}

/// Per-room deterministic Layer 2 OW1 Workshop virtual machine.
#[derive(Clone, Debug)]
pub struct WorkshopVm {
    program: WorkshopProgram,
    global_vars: BTreeMap<String, WorkshopValue>,
    player_vars: HashMap<u32, BTreeMap<String, WorkshopValue>>,
    /// Edge-triggered condition memory for `Ongoing - Global` / `Ongoing - Each Player` rules.
    ongoing_latched: HashMap<(usize, u32), bool>,
    suspended: Vec<SuspendedRule>,
    hud_texts: BTreeMap<u32, WorkshopHudText>,
    next_hud_id: u32,
    last_text_id: u32,
    global_chases: BTreeMap<String, ActiveChase>,
    player_chases: HashMap<(u32, String), ActiveChase>,
}

impl WorkshopVm {
    pub fn new(program: WorkshopProgram) -> Self {
        Self {
            program,
            global_vars: BTreeMap::new(),
            player_vars: HashMap::new(),
            ongoing_latched: HashMap::new(),
            suspended: Vec::new(),
            hud_texts: BTreeMap::new(),
            next_hud_id: 1,
            last_text_id: 0,
            global_chases: BTreeMap::new(),
            player_chases: HashMap::new(),
        }
    }

    pub fn program(&self) -> &WorkshopProgram {
        &self.program
    }

    pub fn global_var(&self, name: &str) -> Option<&WorkshopValue> {
        self.global_vars.get(&name.to_ascii_lowercase())
    }

    pub fn player_var(&self, entity: u32, name: &str) -> Option<&WorkshopValue> {
        self.player_vars
            .get(&entity)
            .and_then(|map| map.get(&name.to_ascii_lowercase()))
    }

    pub fn hud_texts(&self) -> &BTreeMap<u32, WorkshopHudText> {
        &self.hud_texts
    }

    pub fn last_text_id(&self) -> u32 {
        self.last_text_id
    }

    pub fn status(&self) -> WorkshopStatus {
        WorkshopStatus {
            rule_count: self.program.rules.len(),
            active_rules: self.program.rules.iter().filter(|r| !r.disabled).count(),
            global_variables: self
                .global_vars
                .iter()
                .map(|(k, v)| (k.clone(), v.as_display_string()))
                .collect(),
            pending_waits: self.suspended.len(),
            active_hud_texts: self.hud_texts.len(),
            active_chases: self.global_chases.len() + self.player_chases.len(),
        }
    }

    fn advance_chases(&mut self) {
        let dt = 1.0 / TICKS_PER_SECOND;
        let mut finished_globals = Vec::new();
        for (name, chase) in &self.global_chases {
            let cur = self
                .global_vars
                .get(name)
                .map(WorkshopValue::as_f64)
                .unwrap_or(0.0);
            let next = step_chase(cur, chase.destination, chase.rate_per_sec * dt);
            self.global_vars
                .insert(name.clone(), WorkshopValue::Number(next));
            if (next - chase.destination).abs() < 1e-6 {
                finished_globals.push(name.clone());
            }
        }
        for name in finished_globals {
            self.global_chases.remove(&name);
        }

        let mut finished_players = Vec::new();
        for ((entity, name), chase) in &self.player_chases {
            let cur = self
                .player_vars
                .get(entity)
                .and_then(|m| m.get(name))
                .map(WorkshopValue::as_f64)
                .unwrap_or(0.0);
            let next = step_chase(cur, chase.destination, chase.rate_per_sec * dt);
            self.player_vars
                .entry(*entity)
                .or_default()
                .insert(name.clone(), WorkshopValue::Number(next));
            if (next - chase.destination).abs() < 1e-6 {
                finished_players.push((*entity, name.clone()));
            }
        }
        for key in finished_players {
            self.player_chases.remove(&key);
        }
    }

    /// Advance chases, `Wait` timers, and evaluate `Ongoing - Global` & `Ongoing - Each Player` rules.
    pub fn step_tick(&mut self, world: &WorkshopWorldSnapshot) -> Vec<WorkshopEffect> {
        self.advance_chases();
        let mut effects = Vec::new();
        let mut remaining_budget = MAX_ACTIONS_PER_STEP;

        // 1. Resume suspended Wait() rules whose resume_tick has arrived.
        let mut still_waiting = Vec::new();
        let suspended = std::mem::take(&mut self.suspended);
        for task in suspended {
            let Some(rule) = self.program.rules.get(task.rule_index).cloned() else {
                continue;
            };
            let ctx = EvalContext {
                world,
                event_player: task.event_player,
                attacker: task.attacker,
                victim: task.victim,
                healer: task.healer,
                damage: task.damage,
                current_array_element: None,
                current_array_index: None,
            };
            if task.behavior == WorkshopWaitBehavior::AbortWhenFalse
                && !self.conditions_met(&rule, &ctx)
            {
                continue;
            }
            if world.tick < task.resume_tick {
                still_waiting.push(task);
                continue;
            }
            self.execute_actions(
                task.rule_index,
                &rule,
                task.next_action,
                &ctx,
                &mut effects,
                &mut remaining_budget,
                &mut still_waiting,
            );
        }
        self.suspended = still_waiting;

        // 2. Evaluate Ongoing - Global & Ongoing - Each Player rules.
        let rules = self.program.rules.clone();
        for (rule_index, rule) in rules.iter().enumerate() {
            if rule.disabled || remaining_budget == 0 {
                continue;
            }
            match rule.event {
                WorkshopEventKind::OngoingGlobal => {
                    let ctx = EvalContext {
                        world,
                        event_player: None,
                        attacker: None,
                        victim: None,
                        healer: None,
                        damage: 0.0,
                        current_array_element: None,
                        current_array_index: None,
                    };
                    let met = self.conditions_met(rule, &ctx);
                    let prev = self
                        .ongoing_latched
                        .insert((rule_index, 0), met)
                        .unwrap_or(false);
                    if met && !prev {
                        let mut new_waits = Vec::new();
                        self.execute_actions(
                            rule_index,
                            rule,
                            0,
                            &ctx,
                            &mut effects,
                            &mut remaining_budget,
                            &mut new_waits,
                        );
                        self.suspended.extend(new_waits);
                    }
                }
                WorkshopEventKind::OngoingEachPlayer => {
                    for player in &world.players {
                        if !player_matches_filter(player, rule) {
                            continue;
                        }
                        let ctx = EvalContext {
                            world,
                            event_player: Some(player.entity),
                            attacker: None,
                            victim: None,
                            healer: None,
                            damage: 0.0,
                            current_array_element: None,
                            current_array_index: None,
                        };
                        let met = self.conditions_met(rule, &ctx);
                        let prev = self
                            .ongoing_latched
                            .insert((rule_index, player.entity), met)
                            .unwrap_or(false);
                        if met && !prev {
                            let mut new_waits = Vec::new();
                            self.execute_actions(
                                rule_index,
                                rule,
                                0,
                                &ctx,
                                &mut effects,
                                &mut remaining_budget,
                                &mut new_waits,
                            );
                            self.suspended.extend(new_waits);
                        }
                    }
                }
                _ => {}
            }
        }
        effects
    }

    /// Dispatch a discrete OW1 Workshop event (`Player Dealt Damage`, `Player Joined Match`, etc.).
    pub fn dispatch_event(
        &mut self,
        world: &WorkshopWorldSnapshot,
        event: WorkshopEvent,
    ) -> Vec<WorkshopEffect> {
        let mut effects = Vec::new();
        let mut remaining_budget = MAX_ACTIONS_PER_STEP;
        let rules = self.program.rules.clone();
        for (rule_index, rule) in rules.iter().enumerate() {
            if rule.disabled || rule.event != event.kind || remaining_budget == 0 {
                continue;
            }
            if let Some(ep) = event.event_player {
                if let Some(player) = world.player(ep) {
                    if !player_matches_filter(player, rule) {
                        continue;
                    }
                }
            }
            let ctx = EvalContext {
                world,
                event_player: event.event_player,
                attacker: event.attacker,
                victim: event.victim,
                healer: event.healer,
                damage: event.damage,
                current_array_element: None,
                current_array_index: None,
            };
            if self.conditions_met(rule, &ctx) {
                let mut new_waits = Vec::new();
                self.execute_actions(
                    rule_index,
                    rule,
                    0,
                    &ctx,
                    &mut effects,
                    &mut remaining_budget,
                    &mut new_waits,
                );
                self.suspended.extend(new_waits);
            }
        }
        effects
    }

    fn conditions_met(&self, rule: &WorkshopRule, ctx: &EvalContext<'_>) -> bool {
        rule.conditions
            .iter()
            .all(|cond| self.eval_expr(cond, ctx).as_bool())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_actions(
        &mut self,
        rule_index: usize,
        rule: &WorkshopRule,
        start_action: usize,
        ctx: &EvalContext<'_>,
        effects: &mut Vec<WorkshopEffect>,
        remaining_budget: &mut usize,
        waits_out: &mut Vec<SuspendedRule>,
    ) {
        for (offset, action) in rule.actions.iter().enumerate().skip(start_action) {
            if *remaining_budget == 0 {
                break;
            }
            *remaining_budget -= 1;
            match action {
                WorkshopAction::SetGlobalVariable { name, value } => {
                    let val = self.eval_expr(value, ctx);
                    self.global_vars.insert(name.to_ascii_lowercase(), val);
                }
                WorkshopAction::ModifyGlobalVariable { name, op, value } => {
                    let key = name.to_ascii_lowercase();
                    let cur = self
                        .global_vars
                        .get(&key)
                        .cloned()
                        .unwrap_or(WorkshopValue::Number(0.0));
                    let rhs = self.eval_expr(value, ctx);
                    let next = apply_modify_op(&cur, *op, &rhs);
                    self.global_vars.insert(key, next);
                }
                WorkshopAction::SetPlayerVariable {
                    target,
                    name,
                    value,
                } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        let val = self.eval_expr(value, ctx);
                        self.player_vars
                            .entry(entity)
                            .or_default()
                            .insert(name.to_ascii_lowercase(), val);
                    }
                }
                WorkshopAction::ModifyPlayerVariable {
                    target,
                    name,
                    op,
                    value,
                } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        let key = name.to_ascii_lowercase();
                        let cur = self
                            .player_vars
                            .get(&entity)
                            .and_then(|m| m.get(&key))
                            .cloned()
                            .unwrap_or(WorkshopValue::Number(0.0));
                        let rhs = self.eval_expr(value, ctx);
                        let next = apply_modify_op(&cur, *op, &rhs);
                        self.player_vars
                            .entry(entity)
                            .or_default()
                            .insert(key, next);
                    }
                }
                WorkshopAction::Teleport { target, position } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        let pos = self.eval_expr(position, ctx).as_vec3();
                        effects.push(WorkshopEffect::Teleport {
                            entity,
                            position: pos,
                        });
                    }
                }
                WorkshopAction::ApplyImpulse {
                    target,
                    direction,
                    speed,
                } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        let dir = self.eval_expr(direction, ctx).as_vec3();
                        let spd = self.eval_expr(speed, ctx).as_f64();
                        let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
                        let vel = if len > 1e-6 {
                            [dir[0] / len * spd, dir[1] / len * spd, dir[2] / len * spd]
                        } else {
                            [0.0, spd, 0.0]
                        };
                        effects.push(WorkshopEffect::ApplyImpulse {
                            entity,
                            velocity: vel,
                        });
                    }
                }
                WorkshopAction::SetGravity { target, percent } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        effects.push(WorkshopEffect::SetGravityPercent {
                            entity,
                            percent: self.eval_expr(percent, ctx).as_f64(),
                        });
                    }
                }
                WorkshopAction::SetMoveSpeed { target, percent } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        effects.push(WorkshopEffect::SetMoveSpeedPercent {
                            entity,
                            percent: self.eval_expr(percent, ctx).as_f64(),
                        });
                    }
                }
                WorkshopAction::Damage {
                    target,
                    damager,
                    amount,
                } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        let attacker = damager
                            .as_ref()
                            .and_then(|e| self.eval_expr(e, ctx).as_entity());
                        effects.push(WorkshopEffect::Damage {
                            target: entity,
                            attacker,
                            amount: self.eval_expr(amount, ctx).as_f64().max(0.0),
                        });
                    }
                }
                WorkshopAction::Heal {
                    target,
                    healer,
                    amount,
                } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        let source = healer
                            .as_ref()
                            .and_then(|e| self.eval_expr(e, ctx).as_entity());
                        effects.push(WorkshopEffect::Heal {
                            target: entity,
                            healer: source,
                            amount: self.eval_expr(amount, ctx).as_f64().max(0.0),
                        });
                    }
                }
                WorkshopAction::Kill { target, killer } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        let source = killer
                            .as_ref()
                            .and_then(|e| self.eval_expr(e, ctx).as_entity());
                        effects.push(WorkshopEffect::Kill {
                            target: entity,
                            killer: source,
                        });
                    }
                }
                WorkshopAction::Respawn { target } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        effects.push(WorkshopEffect::Respawn { entity });
                    }
                }
                WorkshopAction::SetStatus {
                    target,
                    status,
                    duration,
                } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        effects.push(WorkshopEffect::SetStatus {
                            entity,
                            status: status.to_ascii_lowercase(),
                            duration: self.eval_expr(duration, ctx).as_f64().max(0.0),
                        });
                    }
                }
                WorkshopAction::ClearStatus { target, status } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        effects.push(WorkshopEffect::ClearStatus {
                            entity,
                            status: status.to_ascii_lowercase(),
                        });
                    }
                }
                WorkshopAction::SetUltimateCharge { target, percent } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        effects.push(WorkshopEffect::SetUltimateCharge {
                            entity,
                            percent: self.eval_expr(percent, ctx).as_f64().clamp(0.0, 100.0),
                        });
                    }
                }
                WorkshopAction::SmallMessage { audience, text } => {
                    effects.push(WorkshopEffect::SmallMessage {
                        audience: self.eval_expr(audience, ctx).as_entity(),
                        text: self.eval_expr(text, ctx).as_display_string(),
                    });
                }
                WorkshopAction::BigMessage { audience, text } => {
                    effects.push(WorkshopEffect::BigMessage {
                        audience: self.eval_expr(audience, ctx).as_entity(),
                        text: self.eval_expr(text, ctx).as_display_string(),
                    });
                }
                WorkshopAction::AbortIf { condition } => {
                    if self.eval_expr(condition, ctx).as_bool() {
                        break;
                    }
                }
                WorkshopAction::Wait { seconds, behavior } => {
                    let secs = self.eval_expr(seconds, ctx).as_f64().max(0.016);
                    let wait_ticks = (secs * TICKS_PER_SECOND).round().max(1.0) as u32;
                    waits_out.push(SuspendedRule {
                        rule_index,
                        event_player: ctx.event_player,
                        attacker: ctx.attacker,
                        victim: ctx.victim,
                        healer: ctx.healer,
                        damage: ctx.damage,
                        next_action: offset + 1,
                        resume_tick: ctx.world.tick.wrapping_add(wait_ticks),
                        behavior: *behavior,
                    });
                    break;
                }
                WorkshopAction::CreateHudText {
                    visible_to,
                    header,
                    subheader,
                    text,
                    location,
                    sort_order,
                } => {
                    if self.hud_texts.len() < MAX_HUD_TEXTS {
                        let id = self.next_hud_id;
                        self.next_hud_id = self.next_hud_id.saturating_add(1);
                        self.last_text_id = id;
                        let hud = WorkshopHudText {
                            id,
                            audience: self.eval_expr(visible_to, ctx).as_entity(),
                            header: self.eval_expr(header, ctx).as_display_string(),
                            subheader: self.eval_expr(subheader, ctx).as_display_string(),
                            text: self.eval_expr(text, ctx).as_display_string(),
                            location: location.clone(),
                            sort_order: self.eval_expr(sort_order, ctx).as_f64(),
                        };
                        self.hud_texts.insert(id, hud.clone());
                        effects.push(WorkshopEffect::CreateHudText { hud });
                    }
                }
                WorkshopAction::DestroyHudText { id } => {
                    let target_id = self.eval_expr(id, ctx).as_f64().round().max(0.0) as u32;
                    if self.hud_texts.remove(&target_id).is_some() {
                        effects.push(WorkshopEffect::DestroyHudText { id: target_id });
                    }
                }
                WorkshopAction::DestroyAllHudText => {
                    self.hud_texts.clear();
                    effects.push(WorkshopEffect::DestroyAllHudText);
                }
                WorkshopAction::ChaseGlobalVariable {
                    name,
                    destination,
                    rate_or_duration,
                    over_time,
                } => {
                    let key = name.to_ascii_lowercase();
                    let cur = self
                        .global_vars
                        .get(&key)
                        .map(WorkshopValue::as_f64)
                        .unwrap_or(0.0);
                    let dest = self.eval_expr(destination, ctx).as_f64();
                    let param = self.eval_expr(rate_or_duration, ctx).as_f64().abs();
                    if let Some(chase) = make_chase(cur, dest, param, *over_time) {
                        self.global_chases.insert(key, chase);
                    } else {
                        self.global_chases.remove(&key);
                        self.global_vars.insert(key, WorkshopValue::Number(dest));
                    }
                }
                WorkshopAction::StopChasingGlobalVariable { name } => {
                    self.global_chases.remove(&name.to_ascii_lowercase());
                }
                WorkshopAction::ChasePlayerVariable {
                    target,
                    name,
                    destination,
                    rate_or_duration,
                    over_time,
                } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        let key = name.to_ascii_lowercase();
                        let cur = self
                            .player_vars
                            .get(&entity)
                            .and_then(|m| m.get(&key))
                            .map(WorkshopValue::as_f64)
                            .unwrap_or(0.0);
                        let dest = self.eval_expr(destination, ctx).as_f64();
                        let param = self.eval_expr(rate_or_duration, ctx).as_f64().abs();
                        if let Some(chase) = make_chase(cur, dest, param, *over_time) {
                            self.player_chases.insert((entity, key), chase);
                        } else {
                            self.player_chases.remove(&(entity, key.clone()));
                            self.player_vars
                                .entry(entity)
                                .or_default()
                                .insert(key, WorkshopValue::Number(dest));
                        }
                    }
                }
                WorkshopAction::StopChasingPlayerVariable { target, name } => {
                    if let Some(entity) = self.eval_expr(target, ctx).as_entity() {
                        self.player_chases
                            .remove(&(entity, name.to_ascii_lowercase()));
                    }
                }
            }
        }
    }

    fn eval_expr(&self, expr: &WorkshopExpr, ctx: &EvalContext<'_>) -> WorkshopValue {
        match expr {
            WorkshopExpr::Number(n) => WorkshopValue::Number(*n),
            WorkshopExpr::Bool(b) => WorkshopValue::Bool(*b),
            WorkshopExpr::String(s) | WorkshopExpr::Button(s) | WorkshopExpr::Hero(s) => {
                WorkshopValue::String(s.clone())
            }
            WorkshopExpr::Null => WorkshopValue::Null,
            WorkshopExpr::EventPlayer => ctx
                .event_player
                .map_or(WorkshopValue::Null, WorkshopValue::Entity),
            WorkshopExpr::Attacker => ctx
                .attacker
                .map_or(WorkshopValue::Null, WorkshopValue::Entity),
            WorkshopExpr::Victim => ctx
                .victim
                .map_or(WorkshopValue::Null, WorkshopValue::Entity),
            WorkshopExpr::Healer => ctx
                .healer
                .map_or(WorkshopValue::Null, WorkshopValue::Entity),
            WorkshopExpr::EventDamage => WorkshopValue::Number(ctx.damage),
            WorkshopExpr::EmptyArray => WorkshopValue::Array(Vec::new()),
            WorkshopExpr::CurrentArrayElement => ctx
                .current_array_element
                .cloned()
                .unwrap_or(WorkshopValue::Null),
            WorkshopExpr::CurrentArrayIndex => {
                WorkshopValue::Number(ctx.current_array_index.unwrap_or(0) as f64)
            }
            WorkshopExpr::LastTextId => WorkshopValue::Number(f64::from(self.last_text_id)),
            WorkshopExpr::GlobalVar(name) => self
                .global_vars
                .get(&name.to_ascii_lowercase())
                .cloned()
                .unwrap_or(WorkshopValue::Number(0.0)),
            WorkshopExpr::PlayerVar { target, name } => {
                let Some(entity) = self.eval_expr(target, ctx).as_entity() else {
                    return WorkshopValue::Null;
                };
                self.player_vars
                    .get(&entity)
                    .and_then(|map| map.get(&name.to_ascii_lowercase()))
                    .cloned()
                    .unwrap_or(WorkshopValue::Number(0.0))
            }
            WorkshopExpr::Vector { x, y, z } => WorkshopValue::Vector([
                self.eval_expr(x, ctx).as_f64(),
                self.eval_expr(y, ctx).as_f64(),
                self.eval_expr(z, ctx).as_f64(),
            ]),
            WorkshopExpr::Unary { op, expr } => {
                let v = self.eval_expr(expr, ctx);
                match op {
                    WorkshopUnaryOp::Neg => WorkshopValue::Number(-v.as_f64()),
                    WorkshopUnaryOp::Not => WorkshopValue::Bool(!v.as_bool()),
                }
            }
            WorkshopExpr::Binary { op, left, right } => {
                let l = self.eval_expr(left, ctx);
                let r = self.eval_expr(right, ctx);
                match op {
                    WorkshopBinOp::Add => WorkshopValue::Number(l.as_f64() + r.as_f64()),
                    WorkshopBinOp::Sub => WorkshopValue::Number(l.as_f64() - r.as_f64()),
                    WorkshopBinOp::Mul => WorkshopValue::Number(l.as_f64() * r.as_f64()),
                    WorkshopBinOp::Div => {
                        let denom = r.as_f64();
                        WorkshopValue::Number(if denom.abs() > 1e-12 {
                            l.as_f64() / denom
                        } else {
                            0.0
                        })
                    }
                    WorkshopBinOp::Mod => {
                        let denom = r.as_f64();
                        WorkshopValue::Number(if denom.abs() > 1e-12 {
                            l.as_f64() % denom
                        } else {
                            0.0
                        })
                    }
                    WorkshopBinOp::Eq => WorkshopValue::Bool(values_equal(&l, &r)),
                    WorkshopBinOp::Ne => WorkshopValue::Bool(!values_equal(&l, &r)),
                    WorkshopBinOp::Lt => WorkshopValue::Bool(l.as_f64() < r.as_f64()),
                    WorkshopBinOp::Le => WorkshopValue::Bool(l.as_f64() <= r.as_f64()),
                    WorkshopBinOp::Gt => WorkshopValue::Bool(l.as_f64() > r.as_f64()),
                    WorkshopBinOp::Ge => WorkshopValue::Bool(l.as_f64() >= r.as_f64()),
                    WorkshopBinOp::And => WorkshopValue::Bool(l.as_bool() && r.as_bool()),
                    WorkshopBinOp::Or => WorkshopValue::Bool(l.as_bool() || r.as_bool()),
                }
            }
            WorkshopExpr::Call { name, args } => self.eval_call(name, args, ctx),
        }
    }

    fn eval_call(&self, name: &str, args: &[WorkshopExpr], ctx: &EvalContext<'_>) -> WorkshopValue {
        match name {
            "position of" => args
                .first()
                .and_then(|e| self.eval_expr(e, ctx).as_entity())
                .and_then(|id| ctx.world.player(id))
                .map_or(WorkshopValue::Vector([0.0; 3]), |p| {
                    WorkshopValue::Vector(p.position)
                }),
            "velocity of" => args
                .first()
                .and_then(|e| self.eval_expr(e, ctx).as_entity())
                .and_then(|id| ctx.world.player(id))
                .map_or(WorkshopValue::Vector([0.0; 3]), |p| {
                    WorkshopValue::Vector(p.velocity)
                }),
            "health" => args
                .first()
                .and_then(|e| self.eval_expr(e, ctx).as_entity())
                .and_then(|id| ctx.world.player(id))
                .map_or(WorkshopValue::Number(0.0), |p| {
                    WorkshopValue::Number(p.health)
                }),
            "max health" => args
                .first()
                .and_then(|e| self.eval_expr(e, ctx).as_entity())
                .and_then(|id| ctx.world.player(id))
                .map_or(WorkshopValue::Number(0.0), |p| {
                    WorkshopValue::Number(p.max_health)
                }),
            "ultimate charge percent" => args
                .first()
                .and_then(|e| self.eval_expr(e, ctx).as_entity())
                .and_then(|id| ctx.world.player(id))
                .map_or(WorkshopValue::Number(0.0), |p| {
                    WorkshopValue::Number(p.ult_charge)
                }),
            "is alive" => args
                .first()
                .and_then(|e| self.eval_expr(e, ctx).as_entity())
                .and_then(|id| ctx.world.player(id))
                .map_or(WorkshopValue::Bool(false), |p| WorkshopValue::Bool(p.alive)),
            "is on ground" => args
                .first()
                .and_then(|e| self.eval_expr(e, ctx).as_entity())
                .and_then(|id| ctx.world.player(id))
                .map_or(WorkshopValue::Bool(false), |p| {
                    WorkshopValue::Bool(p.grounded)
                }),
            "is crouching" => args
                .first()
                .and_then(|e| self.eval_expr(e, ctx).as_entity())
                .and_then(|id| ctx.world.player(id))
                .map_or(WorkshopValue::Bool(false), |p| {
                    WorkshopValue::Bool(p.crouching)
                }),
            "is button held" => {
                let entity = args
                    .first()
                    .and_then(|e| self.eval_expr(e, ctx).as_entity());
                let btn = args
                    .get(1)
                    .map(|e| self.eval_expr(e, ctx).as_display_string())
                    .unwrap_or_default();
                let mask = workshop_button_mask(&btn);
                let held = entity
                    .and_then(|id| ctx.world.player(id))
                    .is_some_and(|p| (p.held_buttons & mask) != 0);
                WorkshopValue::Bool(held)
            }
            "has status" => {
                let entity = args
                    .first()
                    .and_then(|e| self.eval_expr(e, ctx).as_entity());
                let status = args
                    .get(1)
                    .map(|e| {
                        self.eval_expr(e, ctx)
                            .as_display_string()
                            .to_ascii_lowercase()
                    })
                    .unwrap_or_default();
                let has = entity
                    .and_then(|id| ctx.world.player(id))
                    .is_some_and(|p| p.statuses.iter().any(|s| s.eq_ignore_ascii_case(&status)));
                WorkshopValue::Bool(has)
            }
            "distance between" => {
                if args.len() < 2 {
                    return WorkshopValue::Number(0.0);
                }
                let a = self.resolve_point(&args[0], ctx);
                let b = self.resolve_point(&args[1], ctx);
                let dx = a[0] - b[0];
                let dy = a[1] - b[1];
                let dz = a[2] - b[2];
                WorkshopValue::Number((dx * dx + dy * dy + dz * dz).sqrt())
            }
            "up" => WorkshopValue::Vector([0.0, 1.0, 0.0]),
            "down" => WorkshopValue::Vector([0.0, -1.0, 0.0]),
            "forward" => WorkshopValue::Vector([0.0, 0.0, 1.0]),
            "backward" => WorkshopValue::Vector([0.0, 0.0, -1.0]),
            "left" => WorkshopValue::Vector([1.0, 0.0, 0.0]),
            "right" => WorkshopValue::Vector([-1.0, 0.0, 0.0]),
            "empty array" => WorkshopValue::Array(Vec::new()),
            "array" => WorkshopValue::Array(
                args.iter()
                    .take(MAX_ARRAY_LEN)
                    .map(|e| self.eval_expr(e, ctx))
                    .collect(),
            ),
            "append to array" => {
                let mut arr = args
                    .first()
                    .map(|e| self.eval_expr(e, ctx).as_array())
                    .unwrap_or_default();
                if let Some(val_expr) = args.get(1) {
                    if arr.len() < MAX_ARRAY_LEN {
                        arr.push(self.eval_expr(val_expr, ctx));
                    }
                }
                WorkshopValue::Array(arr)
            }
            "remove from array" => {
                let mut arr = args
                    .first()
                    .map(|e| self.eval_expr(e, ctx).as_array())
                    .unwrap_or_default();
                if let Some(val_expr) = args.get(1) {
                    let needle = self.eval_expr(val_expr, ctx);
                    arr.retain(|item| !values_equal(item, &needle));
                }
                WorkshopValue::Array(arr)
            }
            "filtered array" => {
                let arr = args
                    .first()
                    .map(|e| self.eval_expr(e, ctx).as_array())
                    .unwrap_or_default();
                let Some(cond_expr) = args.get(1) else {
                    return WorkshopValue::Array(arr);
                };
                let mut filtered = Vec::new();
                for (index, item) in arr.into_iter().enumerate() {
                    let elem_ctx = EvalContext {
                        current_array_element: Some(&item),
                        current_array_index: Some(index),
                        ..*ctx
                    };
                    if self.eval_expr(cond_expr, &elem_ctx).as_bool() {
                        filtered.push(item);
                    }
                }
                WorkshopValue::Array(filtered)
            }
            "count of" => {
                let len = args
                    .first()
                    .map(|e| self.eval_expr(e, ctx).as_array().len())
                    .unwrap_or(0);
                WorkshopValue::Number(len as f64)
            }
            "value in array" => {
                let arr = args
                    .first()
                    .map(|e| self.eval_expr(e, ctx).as_array())
                    .unwrap_or_default();
                let idx = args
                    .get(1)
                    .map(|e| self.eval_expr(e, ctx).as_f64().floor())
                    .unwrap_or(-1.0);
                if idx >= 0.0 && (idx as usize) < arr.len() {
                    arr[idx as usize].clone()
                } else {
                    WorkshopValue::Null
                }
            }
            "first of" => args
                .first()
                .map(|e| self.eval_expr(e, ctx).as_array())
                .and_then(|arr| arr.into_iter().next())
                .unwrap_or(WorkshopValue::Null),
            "last of" => args
                .first()
                .map(|e| self.eval_expr(e, ctx).as_array())
                .and_then(|arr| arr.into_iter().last())
                .unwrap_or(WorkshopValue::Null),
            "array contains" => {
                let arr = args
                    .first()
                    .map(|e| self.eval_expr(e, ctx).as_array())
                    .unwrap_or_default();
                let found = args.get(1).is_some_and(|e| {
                    let needle = self.eval_expr(e, ctx);
                    arr.iter().any(|item| values_equal(item, &needle))
                });
                WorkshopValue::Bool(found)
            }
            _ => WorkshopValue::Null,
        }
    }

    fn resolve_point(&self, expr: &WorkshopExpr, ctx: &EvalContext<'_>) -> [f64; 3] {
        match self.eval_expr(expr, ctx) {
            WorkshopValue::Vector(v) => v,
            WorkshopValue::Entity(id) => ctx.world.player(id).map_or([0.0; 3], |p| p.position),
            _ => [0.0; 3],
        }
    }
}

struct EvalContext<'a> {
    world: &'a WorkshopWorldSnapshot,
    event_player: Option<u32>,
    attacker: Option<u32>,
    victim: Option<u32>,
    healer: Option<u32>,
    damage: f64,
    current_array_element: Option<&'a WorkshopValue>,
    current_array_index: Option<usize>,
}

fn make_chase(cur: f64, dest: f64, param: f64, over_time: bool) -> Option<ActiveChase> {
    if !cur.is_finite() || !dest.is_finite() || !param.is_finite() {
        return None;
    }
    let rate_per_sec = if over_time {
        if param <= 1e-6 {
            return None;
        }
        (dest - cur).abs() / param
    } else {
        param
    };
    Some(ActiveChase {
        destination: dest,
        rate_per_sec,
    })
}

fn step_chase(cur: f64, dest: f64, max_step: f64) -> f64 {
    let diff = dest - cur;
    if diff.abs() <= max_step {
        dest
    } else {
        cur + diff.signum() * max_step
    }
}

fn player_matches_filter(player: &WorkshopPlayerState, rule: &WorkshopRule) -> bool {
    match rule.team_filter {
        WorkshopTeamFilter::All => {}
        WorkshopTeamFilter::Team1 if player.team != 0 => return false,
        WorkshopTeamFilter::Team2 if player.team != 1 => return false,
        _ => {}
    }
    if let Some(hero) = &rule.hero_filter {
        if !player.hero_name.eq_ignore_ascii_case(hero) {
            return false;
        }
    }
    true
}

fn values_equal(a: &WorkshopValue, b: &WorkshopValue) -> bool {
    match (a, b) {
        (WorkshopValue::Number(x), WorkshopValue::Number(y)) => (x - y).abs() < 1e-6,
        (WorkshopValue::Bool(x), WorkshopValue::Bool(y)) => x == y,
        (WorkshopValue::Entity(x), WorkshopValue::Entity(y)) => x == y,
        (WorkshopValue::String(x), WorkshopValue::String(y)) => x.eq_ignore_ascii_case(y),
        (WorkshopValue::Null, WorkshopValue::Null) => true,
        _ => a == b,
    }
}

fn apply_modify_op(
    cur: &WorkshopValue,
    op: WorkshopModifyOp,
    rhs: &WorkshopValue,
) -> WorkshopValue {
    match op {
        WorkshopModifyOp::AppendToArray => {
            let mut arr = cur.as_array();
            if arr.len() < MAX_ARRAY_LEN {
                arr.push(rhs.clone());
            }
            return WorkshopValue::Array(arr);
        }
        WorkshopModifyOp::RemoveFromArrayByValue => {
            let mut arr = cur.as_array();
            arr.retain(|item| !values_equal(item, rhs));
            return WorkshopValue::Array(arr);
        }
        WorkshopModifyOp::RemoveFromArrayByIndex => {
            let mut arr = cur.as_array();
            let idx = rhs.as_f64().floor();
            if idx >= 0.0 && (idx as usize) < arr.len() {
                arr.remove(idx as usize);
            }
            return WorkshopValue::Array(arr);
        }
        _ => {}
    }
    let a = cur.as_f64();
    let b = rhs.as_f64();
    let res = match op {
        WorkshopModifyOp::Add => a + b,
        WorkshopModifyOp::Subtract => a - b,
        WorkshopModifyOp::Multiply => a * b,
        WorkshopModifyOp::Divide => {
            if b.abs() > 1e-12 {
                a / b
            } else {
                0.0
            }
        }
        WorkshopModifyOp::Min => a.min(b),
        WorkshopModifyOp::Max => a.max(b),
        WorkshopModifyOp::AppendToArray
        | WorkshopModifyOp::RemoveFromArrayByValue
        | WorkshopModifyOp::RemoveFromArrayByIndex => unreachable!(),
    };
    WorkshopValue::Number(res)
}

/// Map OW1 Workshop `Button(...)` names onto verified OW 1.74 wire input button masks.
pub fn workshop_button_mask(name: &str) -> u32 {
    match name.trim().to_ascii_lowercase().as_str() {
        "primary fire" | "primary" => 0x0001,
        "secondary fire" | "secondary" => 0x0002,
        "ability 1" | "ability1" => 0x0008,
        "ability 2" | "ability2" => 0x0010,
        "ultimate" => 0x0020,
        "jump" => 0x0040,
        "crouch" => 0x0080,
        "reload" => 0x0400,
        "melee" => 0x0800,
        "interact" => 0x1000,
        _ => 0,
    }
}
