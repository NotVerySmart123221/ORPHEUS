//! Layer 2 Native Overwatch 1 Workshop Engine (`orpheus-workshop`).
//!
//! Parses authentic OW1 Workshop rule text (`settings`, `variables`, `rule`)
//! and executes them deterministically on 16ms integer command ticks strictly
//! after Layer 1 ECS/StateScript and strictly before Layer 3 Lua Super-Mods.

#![forbid(unsafe_code)]

pub mod ast;
pub mod parser;
pub mod vm;

#[cfg(test)]
mod tests;

pub use ast::{
    WorkshopAction, WorkshopBinOp, WorkshopEventKind, WorkshopExpr, WorkshopModifyOp,
    WorkshopProgram, WorkshopRule, WorkshopTeamFilter, WorkshopUnaryOp, WorkshopWaitBehavior,
};
pub use parser::{WorkshopParseError, parse_workshop};
pub use vm::{
    WorkshopEffect, WorkshopEvent, WorkshopHudText, WorkshopPlayerState, WorkshopStatus,
    WorkshopValue, WorkshopVm, WorkshopWorldSnapshot, workshop_button_mask,
};
