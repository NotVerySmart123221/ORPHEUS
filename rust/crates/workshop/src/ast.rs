//! AST types for the Layer 2 native Overwatch 1 Workshop engine (`orpheus-workshop`).

use serde::{Deserialize, Serialize};

/// A parsed OW1 Workshop program consisting of optional settings/variables blocks and rules.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkshopProgram {
    pub settings: Vec<(String, String)>,
    pub global_vars: Vec<(u16, String)>,
    pub player_vars: Vec<(u16, String)>,
    pub rules: Vec<WorkshopRule>,
}

/// A single `rule("...") { event { ... } conditions { ... } actions { ... } }` block.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkshopRule {
    pub name: String,
    pub disabled: bool,
    pub event: WorkshopEventKind,
    pub team_filter: WorkshopTeamFilter,
    pub hero_filter: Option<String>,
    pub conditions: Vec<WorkshopExpr>,
    pub actions: Vec<WorkshopAction>,
}

/// Supported OW1 Workshop event triggers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum WorkshopEventKind {
    OngoingGlobal,
    OngoingEachPlayer,
    PlayerDealtDamage,
    PlayerTookDamage,
    PlayerEarnedElimination,
    PlayerJoinedMatch,
    PlayerDied,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WorkshopTeamFilter {
    All,
    Team1,
    Team2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WorkshopBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WorkshopUnaryOp {
    Neg,
    Not,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WorkshopModifyOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Min,
    Max,
    AppendToArray,
    RemoveFromArrayByValue,
    RemoveFromArrayByIndex,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WorkshopWaitBehavior {
    IgnoreCondition,
    AbortWhenFalse,
    RestartWhenTrue,
}

/// Expression AST for OW1 Workshop conditions and action arguments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WorkshopExpr {
    Number(f64),
    Bool(bool),
    String(String),
    Null,
    EventPlayer,
    Attacker,
    Victim,
    Healer,
    EventDamage,
    EmptyArray,
    CurrentArrayElement,
    CurrentArrayIndex,
    LastTextId,
    GlobalVar(String),
    PlayerVar {
        target: Box<WorkshopExpr>,
        name: String,
    },
    Vector {
        x: Box<WorkshopExpr>,
        y: Box<WorkshopExpr>,
        z: Box<WorkshopExpr>,
    },
    Button(String),
    Hero(String),
    Call {
        name: String,
        args: Vec<WorkshopExpr>,
    },
    Unary {
        op: WorkshopUnaryOp,
        expr: Box<WorkshopExpr>,
    },
    Binary {
        op: WorkshopBinOp,
        left: Box<WorkshopExpr>,
        right: Box<WorkshopExpr>,
    },
}

/// Action AST for OW1 Workshop rule bodies.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WorkshopAction {
    SetGlobalVariable {
        name: String,
        value: WorkshopExpr,
    },
    ModifyGlobalVariable {
        name: String,
        op: WorkshopModifyOp,
        value: WorkshopExpr,
    },
    SetPlayerVariable {
        target: WorkshopExpr,
        name: String,
        value: WorkshopExpr,
    },
    ModifyPlayerVariable {
        target: WorkshopExpr,
        name: String,
        op: WorkshopModifyOp,
        value: WorkshopExpr,
    },
    Teleport {
        target: WorkshopExpr,
        position: WorkshopExpr,
    },
    ApplyImpulse {
        target: WorkshopExpr,
        direction: WorkshopExpr,
        speed: WorkshopExpr,
    },
    SetGravity {
        target: WorkshopExpr,
        percent: WorkshopExpr,
    },
    SetMoveSpeed {
        target: WorkshopExpr,
        percent: WorkshopExpr,
    },
    Damage {
        target: WorkshopExpr,
        damager: Option<WorkshopExpr>,
        amount: WorkshopExpr,
    },
    Heal {
        target: WorkshopExpr,
        healer: Option<WorkshopExpr>,
        amount: WorkshopExpr,
    },
    Kill {
        target: WorkshopExpr,
        killer: Option<WorkshopExpr>,
    },
    Respawn {
        target: WorkshopExpr,
    },
    SetStatus {
        target: WorkshopExpr,
        status: String,
        duration: WorkshopExpr,
    },
    ClearStatus {
        target: WorkshopExpr,
        status: String,
    },
    SetUltimateCharge {
        target: WorkshopExpr,
        percent: WorkshopExpr,
    },
    SmallMessage {
        audience: WorkshopExpr,
        text: WorkshopExpr,
    },
    BigMessage {
        audience: WorkshopExpr,
        text: WorkshopExpr,
    },
    AbortIf {
        condition: WorkshopExpr,
    },
    Wait {
        seconds: WorkshopExpr,
        behavior: WorkshopWaitBehavior,
    },
    CreateHudText {
        visible_to: WorkshopExpr,
        header: WorkshopExpr,
        subheader: WorkshopExpr,
        text: WorkshopExpr,
        location: String,
        sort_order: WorkshopExpr,
    },
    DestroyHudText {
        id: WorkshopExpr,
    },
    DestroyAllHudText,
    ChaseGlobalVariable {
        name: String,
        destination: WorkshopExpr,
        rate_or_duration: WorkshopExpr,
        over_time: bool,
    },
    StopChasingGlobalVariable {
        name: String,
    },
    ChasePlayerVariable {
        target: WorkshopExpr,
        name: String,
        destination: WorkshopExpr,
        rate_or_duration: WorkshopExpr,
        over_time: bool,
    },
    StopChasingPlayerVariable {
        target: WorkshopExpr,
        name: String,
    },
}
