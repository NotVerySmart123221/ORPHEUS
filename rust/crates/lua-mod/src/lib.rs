//! Bounded, sandboxed Lua 5.4 host for ORPHEUS Workshop / Mod scripts.
//!
//! Mod scripts run in isolated per-room Lua 5.4 VMs (512 KiB memory cap,
//! bounded instruction hooks, zero filesystem/OS/network/debug access) and
//! support both ABI v1 (legacy) and ABI v2 (full Workshop API: emotes/dance,
//! voicelines, sprays, hero switching, status effects, ult/cooldown control,
//! slow-motion time scale, bot spawning/AI, custom projectiles, and live
//! read-only world raycast & radius queries).

#![forbid(unsafe_code)]

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
};

use mlua::{ChunkMode, Function, HookTriggers, Lua, LuaOptions, MultiValue, StdLib, Table, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Latest version of the bounded Lua Super-Mod ABI (v3 adds custom skin/weapon
/// skin overrides, one-key ultimate/ability triggers, and multi-mod stacking).
pub const MOD_ABI_VERSION: u32 = 3;

/// Minimum supported Lua Mod ABI version (ABI v1 scripts remain fully compatible).
pub const MOD_MIN_ABI_VERSION: u32 = 1;

/// Bounds per-room Lua VM heap to 512 KiB so faulty mods cannot exhaust worker memory.
pub const MOD_MEMORY_LIMIT_BYTES: usize = 512 * 1024;

/// Samples the Lua instruction hook every 64 VM instructions to bound overshoot with low overhead.
pub const MOD_INSTRUCTION_HOOK_INTERVAL: u32 = 64;

/// Caps chunk initialization at 256 * 64 = 16,384 instructions.
pub const MOD_INIT_HOOK_BUDGET: u32 = 256;

/// Caps each mod event hook invocation at 256 * 64 = 16,384 instructions.
pub const MOD_HOOK_BUDGET: u32 = 256;

/// Caps mod script source text at 128 KiB.
pub const MOD_MAX_SOURCE_BYTES: usize = 128 * 1024;

/// Caps actions returned by a single mod hook call.
pub const MOD_MAX_ACTIONS_PER_EVENT: usize = 64;

/// Caps chat broadcast length emitted by a mod hook.
pub const MOD_MAX_CHAT_LEN: usize = 240;

/// Caps `string.rep` output bytes in the Lua sandbox.
const MOD_MAX_STRING_REP_BYTES: usize = 4096;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModInfo {
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
}

impl Default for ModInfo {
    fn default() -> Self {
        Self {
            name: String::from("Unnamed Mod"),
            version: String::from("0.1.0"),
            author: String::from("Unknown"),
            description: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModRules {
    pub damage_scale: f64,
    pub healing_scale: f64,
    pub gravity_scale: f64,
    pub speed_scale: f64,
    pub ult_charge_scale: f64,
    pub cooldown_scale: f64,
    pub time_scale: f64,
    pub friendly_fire: bool,
}

impl Default for ModRules {
    fn default() -> Self {
        Self {
            damage_scale: 1.0,
            healing_scale: 1.0,
            gravity_scale: 1.0,
            speed_scale: 1.0,
            ult_charge_scale: 1.0,
            cooldown_scale: 1.0,
            time_scale: 1.0,
            friendly_fire: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModPlayerSnapshot {
    pub entity: u32,
    pub name: String,
    pub team: u8,
    pub hero_guid: u64,
    pub hero_name: String,
    pub health: f64,
    pub max_health: f64,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub yaw: f64,
    pub pitch: f64,
    pub facing: [f64; 3],
    pub ult_charge: f64,
    pub alive: bool,
    pub crouching: bool,
    pub grounded: bool,
    pub emoting: bool,
    pub is_bot: bool,
}

impl Default for ModPlayerSnapshot {
    fn default() -> Self {
        Self {
            entity: 0,
            name: String::new(),
            team: 0,
            hero_guid: 0,
            hero_name: String::new(),
            health: 0.0,
            max_health: 0.0,
            position: [0.0; 3],
            velocity: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            facing: [0.0, 0.0, 1.0],
            ult_charge: 0.0,
            alive: false,
            crouching: false,
            grounded: true,
            emoting: false,
            is_bot: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModRoomContext {
    pub tick: u32,
    pub elapsed_secs: f64,
    pub map_guid: u64,
    pub mode_guid: u64,
    pub player_count: usize,
    pub time_scale: f64,
    pub rules: ModRules,
    pub sender_entity: Option<u32>,
    pub players: Vec<ModPlayerSnapshot>,
    pub bots: Vec<ModPlayerSnapshot>,
}

impl Default for ModRoomContext {
    fn default() -> Self {
        Self {
            tick: 0,
            elapsed_secs: 0.0,
            map_guid: 0,
            mode_guid: 0,
            player_count: 0,
            time_scale: 1.0,
            rules: ModRules::default(),
            sender_entity: None,
            players: Vec::new(),
            bots: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModDamageEvent {
    pub attacker: u32,
    pub victim: u32,
    pub damage: f64,
    pub headshot: bool,
    pub melee: bool,
    pub ability_slot: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModDamageOutcome {
    pub damage: f64,
    pub actions: Vec<ModAction>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModHealEvent {
    pub healer: u32,
    pub target: u32,
    pub amount: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModKillEvent {
    pub killer: u32,
    pub victim: u32,
    pub headshot: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModRaycastHit {
    pub distance: f64,
    pub point: [f64; 3],
    pub normal: [f64; 3],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModHeroInfo {
    pub guid: u64,
    pub name: String,
    pub role: String,
}

/// Read-only world query interface exposed to Lua Workshop hooks as the `world` parameter.
pub trait ModWorldView {
    fn raycast(
        &self,
        _origin: [f64; 3],
        _direction: [f64; 3],
        _max_distance: f64,
    ) -> Option<ModRaycastHit> {
        None
    }

    fn players_in_radius(
        &self,
        _center: [f64; 3],
        _radius: f64,
        _team: Option<u8>,
    ) -> Vec<ModPlayerSnapshot> {
        Vec::new()
    }

    fn get_entity(&self, _entity: u32) -> Option<ModPlayerSnapshot> {
        None
    }

    fn find_hero(&self, _query: &str) -> Option<ModHeroInfo> {
        None
    }

    fn heroes(&self) -> Vec<ModHeroInfo> {
        Vec::new()
    }
}

/// Default empty world query view used when no live room geometry/catalog is attached.
#[derive(Clone, Copy, Debug, Default)]
pub struct EmptyModWorldView;

impl ModWorldView for EmptyModWorldView {}

/// Skin target accepted by `ModAction::SetSkin` (either a numeric/hex skin GUID or a skin name query).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModSkinTarget {
    Guid(u64),
    Name(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ModAction {
    // --- Health & Vitals ---
    SetHealth {
        entity: u32,
        health: f64,
    },
    Damage {
        entity: u32,
        amount: f64,
    },
    Heal {
        entity: u32,
        amount: f64,
    },
    Kill {
        entity: u32,
    },
    Respawn {
        entity: u32,
    },
    AddHealthPool {
        entity: u32,
        kind: String,
        amount: f64,
    },
    // --- Kinematics & Facing ---
    ApplyImpulse {
        entity: u32,
        velocity: [f64; 3],
    },
    SetVelocity {
        entity: u32,
        velocity: [f64; 3],
    },
    Teleport {
        entity: u32,
        position: [f64; 3],
    },
    SetFacing {
        entity: u32,
        yaw: f64,
        pitch: f64,
    },
    SetSpeedScale {
        entity: u32,
        scale: f64,
    },
    SetGravityScale {
        entity: u32,
        scale: f64,
    },
    // --- Per-Actor Combat Modifiers ---
    SetDamageScale {
        entity: u32,
        scale: f64,
    },
    SetDamageTakenScale {
        entity: u32,
        scale: f64,
    },
    SetHealingScale {
        entity: u32,
        scale: f64,
    },
    // --- Emotes / Dance / Voicelines / Sprays / Comms / Voice Cues ---
    PlayEmote {
        entity: u32,
        slot: u8,
    },
    PlayVoiceline {
        entity: u32,
        slot: u8,
    },
    PlaceSpray {
        entity: u32,
        slot: u8,
    },
    Communication {
        entity: u32,
        kind: String,
    },
    PlayVoiceCue {
        entity: u32,
        stimulus: u64,
    },
    // --- Hero, Status Effects, Ultimate & Cooldowns ---
    SetHero {
        entity: u32,
        hero: String,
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
    SetUltCharge {
        entity: u32,
        percent: f64,
    },
    AddUltCharge {
        entity: u32,
        amount: f64,
    },
    ResetCooldowns {
        entity: u32,
    },
    // --- Layer 3 Super-Mod ABI v3: Custom Skins & Instant Ultimate/Ability ---
    SetSkin {
        entity: u32,
        skin: ModSkinTarget,
    },
    SetWeaponSkin {
        entity: u32,
        golden: bool,
    },
    ClearSkinOverride {
        entity: u32,
    },
    TriggerUltimate {
        entity: u32,
    },
    TriggerAbility {
        entity: u32,
        slot: String,
    },
    // --- Bots & Custom Projectiles ---
    SpawnBot {
        hero: String,
        team: u8,
        position: [f64; 3],
        name: Option<String>,
    },
    DespawnBot {
        entity: u32,
    },
    SetBotAi {
        entity: u32,
        mode: String,
    },
    SpawnProjectile {
        source: u32,
        origin: [f64; 3],
        direction: [f64; 3],
        speed: f64,
        damage: f64,
        radius: f64,
        gravity: f64,
    },
    // --- Room Rules, Time Scale, Props & Chat ---
    SetTimeScale {
        scale: f64,
    },
    ResetInteractiveProp {
        prop_id: u32,
    },
    ApplyPropImpulse {
        prop_id: u32,
        velocity: [f64; 3],
    },
    SetRoomRule {
        key: String,
        value: f64,
    },
    BroadcastChat {
        text: String,
    },
    SendChat {
        entity: u32,
        text: String,
    },
    Announce {
        text: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModStatus {
    pub name: String,
    pub version: String,
    pub author: String,
    pub abi_version: u32,
    pub generation: u64,
    pub digest: String,
    pub changed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModExecutionPhase {
    Init,
    Hook,
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum ModScriptError {
    #[error("mod script syntax error: {0}")]
    Syntax(String),
    #[error("mod script source exceeded size limit ({bytes} > {max} bytes)")]
    SourceTooLarge { bytes: usize, max: usize },
    #[error("mod script exceeded memory limit ({MOD_MEMORY_LIMIT_BYTES} bytes)")]
    MemoryLimitExceeded,
    #[error("mod script exceeded {phase:?} instruction budget")]
    InstructionBudgetExceeded { phase: ModExecutionPhase },
    #[error(
        "mod script ABI version {found} is unsupported (expected {MOD_MIN_ABI_VERSION}..={expected})"
    )]
    UnsupportedAbi { found: i64, expected: u32 },
    #[error("invalid mod script ABI: {0}")]
    InvalidAbi(String),
    #[error("mod script returned too many actions ({count} > {max})")]
    ActionBudgetExceeded { count: usize, max: usize },
    #[error("invalid mod action: {0}")]
    InvalidAction(String),
    #[error("mod script runtime error: {0}")]
    Runtime(String),
}

impl From<ModScriptError> for io::Error {
    fn from(error: ModScriptError) -> Self {
        Self::new(io::ErrorKind::InvalidData, error)
    }
}

pub fn validate_mod_source_bounds(source: &str) -> Result<(), ModScriptError> {
    if source.len() > MOD_MAX_SOURCE_BYTES {
        return Err(ModScriptError::SourceTooLarge {
            bytes: source.len(),
            max: MOD_MAX_SOURCE_BYTES,
        });
    }
    if source.trim().is_empty() {
        return Err(ModScriptError::InvalidAbi(String::from(
            "mod script source must not be empty",
        )));
    }
    Ok(())
}

pub struct ModScript {
    lua: Lua,
    abi_version: u32,
    info: ModInfo,
    rules: ModRules,
    on_room_start: Option<Function>,
    on_player_join: Option<Function>,
    on_player_leave: Option<Function>,
    on_player_spawn: Option<Function>,
    on_hero_switch: Option<Function>,
    on_damage: Option<Function>,
    on_heal: Option<Function>,
    on_kill: Option<Function>,
    on_button: Option<Function>,
    on_emote: Option<Function>,
    on_chat: Option<Function>,
    on_tick: Option<Function>,
    remaining_hooks: Arc<AtomicU32>,
    budget_exhausted: Arc<AtomicBool>,
}

impl ModScript {
    pub fn from_source(chunk_name: &str, source: &str) -> Result<Self, ModScriptError> {
        validate_mod_source_bounds(source)?;
        // Load ONLY pure table/string/math/utf8 libraries into the VM (never os, io, package, debug).
        // Even from these, build_sandbox_env selectively whitelists safe entries into an isolated _ENV.
        let lua = Lua::new_with(
            StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8,
            LuaOptions::default(),
        )
        .map_err(map_mlua_error)?;
        lua.set_memory_limit(MOD_MEMORY_LIMIT_BYTES)
            .map_err(map_mlua_error)?;

        let remaining_hooks = Arc::new(AtomicU32::new(MOD_INIT_HOOK_BUDGET));
        let budget_exhausted = Arc::new(AtomicBool::new(false));
        let hooks = Arc::clone(&remaining_hooks);
        let exhausted = Arc::clone(&budget_exhausted);
        lua.set_hook(
            HookTriggers::new().every_nth_instruction(MOD_INSTRUCTION_HOOK_INTERVAL),
            move |_, _| {
                let prev = hooks.load(Ordering::Relaxed);
                let left = prev.saturating_sub(1);
                hooks.store(left, Ordering::Relaxed);
                if left == 0 {
                    exhausted.store(true, Ordering::Relaxed);
                    return Err(mlua::Error::runtime("mod instruction budget exhausted"));
                }
                Ok(mlua::VmState::Continue)
            },
        )
        .map_err(map_mlua_error)?;

        let env =
            build_sandbox_env(&lua, sha256_seed(source.as_bytes())).map_err(map_mlua_error)?;
        let module = match lua
            .load(source)
            .set_name(chunk_name)
            .set_mode(ChunkMode::Text)
            .set_environment(env)
            .call::<Value>(())
        {
            Ok(value) => value,
            Err(error) => {
                if budget_exhausted.load(Ordering::Relaxed) {
                    return Err(ModScriptError::InstructionBudgetExceeded {
                        phase: ModExecutionPhase::Init,
                    });
                }
                return Err(map_mlua_error(error));
            }
        };

        let Value::Table(table) = module else {
            return Err(ModScriptError::InvalidAbi(String::from(
                "mod script must return a table { abi = 1|2, ... }",
            )));
        };

        let abi = table.raw_get::<Value>("abi").map_err(map_mlua_error)?;
        let Value::Integer(version) = abi else {
            return Err(ModScriptError::InvalidAbi(String::from(
                "mod script table must contain integer field `abi`",
            )));
        };
        if version < i64::from(MOD_MIN_ABI_VERSION) || version > i64::from(MOD_ABI_VERSION) {
            return Err(ModScriptError::UnsupportedAbi {
                found: version,
                expected: MOD_ABI_VERSION,
            });
        }
        let abi_version = version as u32;

        let info = parse_info(&table)?;
        let rules = parse_rules(&table)?;

        Ok(Self {
            abi_version,
            on_room_start: optional_fn(&table, "on_room_start")?,
            on_player_join: optional_fn(&table, "on_player_join")?,
            on_player_leave: optional_fn(&table, "on_player_leave")?,
            on_player_spawn: optional_fn(&table, "on_player_spawn")?,
            on_hero_switch: optional_fn(&table, "on_hero_switch")?,
            on_damage: optional_fn(&table, "on_damage")?,
            on_heal: optional_fn(&table, "on_heal")?,
            on_kill: optional_fn(&table, "on_kill")?,
            on_button: optional_fn(&table, "on_button")?,
            on_emote: optional_fn(&table, "on_emote")?,
            on_chat: optional_fn(&table, "on_chat")?,
            on_tick: optional_fn(&table, "on_tick")?,
            lua,
            info,
            rules,
            remaining_hooks,
            budget_exhausted,
        })
    }

    pub fn abi_version(&self) -> u32 {
        self.abi_version
    }

    pub fn info(&self) -> &ModInfo {
        &self.info
    }

    pub fn rules(&self) -> ModRules {
        self.rules
    }

    pub fn has_on_tick(&self) -> bool {
        self.on_tick.is_some()
    }

    pub fn has_on_damage(&self) -> bool {
        self.on_damage.is_some()
    }

    pub fn has_on_heal(&self) -> bool {
        self.on_heal.is_some()
    }

    pub fn on_room_start(&self, ctx: &ModRoomContext) -> Result<Vec<ModAction>, ModScriptError> {
        self.on_room_start_with_world(ctx, &EmptyModWorldView)
    }

    pub fn on_room_start_with_world(
        &self,
        ctx: &ModRoomContext,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_room_start else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Table(world_tbl),
            ]))
        })
    }

    pub fn on_player_join_with_world(
        &self,
        ctx: &ModRoomContext,
        player: &ModPlayerSnapshot,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_player_join else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            let player_tbl = marshal_player(lua, player)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Table(player_tbl),
                Value::Table(world_tbl),
            ]))
        })
    }

    pub fn on_player_leave_with_world(
        &self,
        ctx: &ModRoomContext,
        player: &ModPlayerSnapshot,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_player_leave else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            let player_tbl = marshal_player(lua, player)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Table(player_tbl),
                Value::Table(world_tbl),
            ]))
        })
    }

    pub fn on_player_spawn(
        &self,
        ctx: &ModRoomContext,
        player: &ModPlayerSnapshot,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        self.on_player_spawn_with_world(ctx, player, &EmptyModWorldView)
    }

    pub fn on_player_spawn_with_world(
        &self,
        ctx: &ModRoomContext,
        player: &ModPlayerSnapshot,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_player_spawn else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            let player_tbl = marshal_player(lua, player)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Table(player_tbl),
                Value::Table(world_tbl),
            ]))
        })
    }

    pub fn on_hero_switch_with_world(
        &self,
        ctx: &ModRoomContext,
        player: &ModPlayerSnapshot,
        old_hero_guid: u64,
        new_hero_guid: u64,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_hero_switch else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            let player_tbl = marshal_player(lua, player)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Table(player_tbl),
                Value::Integer(old_hero_guid as i64),
                Value::Integer(new_hero_guid as i64),
                Value::Table(world_tbl),
            ]))
        })
    }

    pub fn on_damage(
        &self,
        ctx: &ModRoomContext,
        event: &ModDamageEvent,
    ) -> Result<ModDamageOutcome, ModScriptError> {
        self.on_damage_with_world(ctx, event, &EmptyModWorldView)
    }

    pub fn on_damage_with_world(
        &self,
        ctx: &ModRoomContext,
        event: &ModDamageEvent,
        world: &dyn ModWorldView,
    ) -> Result<ModDamageOutcome, ModScriptError> {
        let Some(hook) = &self.on_damage else {
            return Ok(ModDamageOutcome {
                damage: event.damage,
                actions: Vec::new(),
            });
        };
        let value = self.call_scoped_value(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            let ev_tbl = lua.create_table()?;
            ev_tbl.raw_set("attacker", i64::from(event.attacker))?;
            ev_tbl.raw_set("victim", i64::from(event.victim))?;
            ev_tbl.raw_set("damage", event.damage)?;
            ev_tbl.raw_set("headshot", event.headshot)?;
            ev_tbl.raw_set("melee", event.melee)?;
            ev_tbl.raw_set("ability_slot", i64::from(event.ability_slot))?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Table(ev_tbl),
                Value::Table(world_tbl),
            ]))
        })?;
        match value {
            Value::Nil => Ok(ModDamageOutcome {
                damage: event.damage,
                actions: Vec::new(),
            }),
            Value::Number(damage) => {
                if !damage.is_finite() || damage < 0.0 {
                    return Err(ModScriptError::InvalidAction(format!(
                        "on_damage returned invalid damage {damage}"
                    )));
                }
                Ok(ModDamageOutcome {
                    damage,
                    actions: Vec::new(),
                })
            }
            Value::Integer(damage) => {
                if damage < 0 {
                    return Err(ModScriptError::InvalidAction(format!(
                        "on_damage returned negative damage {damage}"
                    )));
                }
                Ok(ModDamageOutcome {
                    damage: damage as f64,
                    actions: Vec::new(),
                })
            }
            Value::Table(tbl) => {
                let damage_val = tbl.raw_get::<Value>("damage").map_err(map_mlua_error)?;
                let damage = match damage_val {
                    Value::Nil => event.damage,
                    _ => parse_non_negative_f64_value(damage_val, "damage")?,
                };
                let actions_val = tbl.raw_get::<Value>("actions").map_err(map_mlua_error)?;
                let actions = parse_actions_or_nil(actions_val)?;
                Ok(ModDamageOutcome { damage, actions })
            }
            _ => Err(ModScriptError::InvalidAction(String::from(
                "on_damage must return nil, number, or { damage, actions }",
            ))),
        }
    }

    pub fn on_heal_with_world(
        &self,
        ctx: &ModRoomContext,
        event: &ModHealEvent,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_heal else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            let ev_tbl = lua.create_table()?;
            ev_tbl.raw_set("healer", i64::from(event.healer))?;
            ev_tbl.raw_set("target", i64::from(event.target))?;
            ev_tbl.raw_set("amount", event.amount)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Table(ev_tbl),
                Value::Table(world_tbl),
            ]))
        })
    }

    pub fn on_kill(
        &self,
        ctx: &ModRoomContext,
        event: &ModKillEvent,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        self.on_kill_with_world(ctx, event, &EmptyModWorldView)
    }

    pub fn on_kill_with_world(
        &self,
        ctx: &ModRoomContext,
        event: &ModKillEvent,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_kill else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            let ev_tbl = lua.create_table()?;
            ev_tbl.raw_set("killer", i64::from(event.killer))?;
            ev_tbl.raw_set("victim", i64::from(event.victim))?;
            ev_tbl.raw_set("headshot", event.headshot)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Table(ev_tbl),
                Value::Table(world_tbl),
            ]))
        })
    }

    pub fn on_button(
        &self,
        ctx: &ModRoomContext,
        player: &ModPlayerSnapshot,
        button: &str,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        self.on_button_edge_with_world(ctx, player, button, true, &EmptyModWorldView)
    }

    pub fn on_button_edge_with_world(
        &self,
        ctx: &ModRoomContext,
        player: &ModPlayerSnapshot,
        button: &str,
        pressed: bool,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_button else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            let player_tbl = marshal_player(lua, player)?;
            let btn_str = lua.create_string(button)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Table(player_tbl),
                Value::String(btn_str),
                Value::Boolean(pressed),
                Value::Table(world_tbl),
            ]))
        })
    }

    pub fn on_emote_with_world(
        &self,
        ctx: &ModRoomContext,
        player: &ModPlayerSnapshot,
        slot: u8,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_emote else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            let player_tbl = marshal_player(lua, player)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Table(player_tbl),
                Value::Integer(i64::from(slot)),
                Value::Table(world_tbl),
            ]))
        })
    }

    pub fn on_chat(
        &self,
        ctx: &ModRoomContext,
        sender: &str,
        text: &str,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        self.on_chat_with_world(ctx, sender, text, &EmptyModWorldView)
    }

    pub fn on_chat_with_world(
        &self,
        ctx: &ModRoomContext,
        sender: &str,
        text: &str,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_chat else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            let sender_str = lua.create_string(sender)?;
            let text_str = lua.create_string(text)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::String(sender_str),
                Value::String(text_str),
                Value::Table(world_tbl),
            ]))
        })
    }

    pub fn on_tick(
        &self,
        ctx: &ModRoomContext,
        dt_secs: f64,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        self.on_tick_with_world(ctx, dt_secs, &EmptyModWorldView)
    }

    pub fn on_tick_with_world(
        &self,
        ctx: &ModRoomContext,
        dt_secs: f64,
        world: &dyn ModWorldView,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let Some(hook) = &self.on_tick else {
            return Ok(Vec::new());
        };
        self.call_scoped_actions(hook, world, |lua, world_tbl| {
            let ctx_tbl = marshal_context(lua, ctx)?;
            Ok(MultiValue::from_vec(vec![
                Value::Table(ctx_tbl),
                Value::Number(dt_secs),
                Value::Table(world_tbl),
            ]))
        })
    }

    fn call_scoped_actions(
        &self,
        hook: &Function,
        world: &dyn ModWorldView,
        build_args: impl FnOnce(&Lua, Table) -> mlua::Result<MultiValue>,
    ) -> Result<Vec<ModAction>, ModScriptError> {
        let value = self.call_scoped_value(hook, world, build_args)?;
        parse_actions_or_nil(value)
    }

    fn call_scoped_value(
        &self,
        hook: &Function,
        world: &dyn ModWorldView,
        build_args: impl FnOnce(&Lua, Table) -> mlua::Result<MultiValue>,
    ) -> Result<Value, ModScriptError> {
        self.remaining_hooks
            .store(MOD_HOOK_BUDGET, Ordering::Relaxed);
        self.budget_exhausted.store(false, Ordering::Relaxed);
        let result = self.lua.scope(|scope| {
            let world_tbl = build_world_query_table(&self.lua, scope, world)?;
            let args = build_args(&self.lua, world_tbl)?;
            hook.call::<Value>(args)
        });
        match result {
            Ok(value) => Ok(value),
            Err(error) => {
                if self.budget_exhausted.load(Ordering::Relaxed) {
                    return Err(ModScriptError::InstructionBudgetExceeded {
                        phase: ModExecutionPhase::Hook,
                    });
                }
                Err(map_mlua_error(error))
            }
        }
    }
}

mod host;
pub use self::host::ModHost;
use self::host::*;
#[cfg(test)]
mod tests;
