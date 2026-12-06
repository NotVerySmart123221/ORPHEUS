//! Recursive-descent parser for authentic Overwatch 1 Workshop script text.

use thiserror::Error;

use crate::ast::{
    WorkshopAction, WorkshopBinOp, WorkshopEventKind, WorkshopExpr, WorkshopModifyOp,
    WorkshopProgram, WorkshopRule, WorkshopTeamFilter, WorkshopUnaryOp, WorkshopWaitBehavior,
};

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum WorkshopParseError {
    #[error("workshop parse error at byte {offset}: {message}")]
    Syntax { offset: usize, message: String },
}

fn err(offset: usize, message: impl Into<String>) -> WorkshopParseError {
    WorkshopParseError::Syntax {
        offset,
        message: message.into(),
    }
}

/// Parse an Overwatch 1 Workshop script source string into a `WorkshopProgram`.
pub fn parse_workshop(source: &str) -> Result<WorkshopProgram, WorkshopParseError> {
    let mut parser = Parser::new(source);
    parser.parse_program()
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn skip_ws(&mut self) {
        loop {
            let rest = self.rest();
            if let Some(ch) = rest.chars().next() {
                if ch.is_whitespace() {
                    self.pos += ch.len_utf8();
                    continue;
                }
            }
            if rest.starts_with("//") {
                if let Some(nl) = rest.find('\n') {
                    self.pos += nl + 1;
                } else {
                    self.pos = self.src.len();
                }
                continue;
            }
            if let Some(stripped) = rest.strip_prefix("/*") {
                if let Some(end) = stripped.find("*/") {
                    self.pos += 2 + end + 2;
                } else {
                    self.pos = self.src.len();
                }
                continue;
            }
            break;
        }
    }

    fn peek_char(&mut self) -> Option<char> {
        self.skip_ws();
        self.rest().chars().next()
    }

    fn consume_char(&mut self, expected: char) -> Result<(), WorkshopParseError> {
        self.skip_ws();
        if self.rest().starts_with(expected) {
            self.pos += expected.len_utf8();
            Ok(())
        } else {
            Err(err(self.pos, format!("expected '{expected}'")))
        }
    }

    fn try_consume_str(&mut self, lit: &str) -> bool {
        self.skip_ws();
        if self.rest().starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn try_consume_keyword(&mut self, kw: &str) -> bool {
        self.skip_ws();
        let rest = self.rest();
        if rest.len() >= kw.len() && rest[..kw.len()].eq_ignore_ascii_case(kw) {
            let next = rest[kw.len()..].chars().next();
            if next.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_') {
                self.pos += kw.len();
                return true;
            }
        }
        false
    }

    fn parse_string(&mut self) -> Result<String, WorkshopParseError> {
        self.skip_ws();
        let start = self.pos;
        if !self.rest().starts_with('"') {
            return Err(err(start, "expected string literal"));
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(ch) = self.rest().chars().next() {
            self.pos += ch.len_utf8();
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let Some(esc) = self.rest().chars().next() else {
                        return Err(err(start, "unterminated string escape"));
                    };
                    self.pos += esc.len_utf8();
                    match esc {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
        Err(err(start, "unterminated string literal"))
    }

    fn parse_ident(&mut self) -> Result<String, WorkshopParseError> {
        self.skip_ws();
        let start = self.pos;
        let mut end = start;
        for ch in self.rest().chars() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                end += ch.len_utf8();
            } else {
                break;
            }
        }
        if end == start {
            return Err(err(start, "expected identifier"));
        }
        self.pos = end;
        Ok(self.src[start..end].to_owned())
    }

    fn parse_number(&mut self) -> Result<f64, WorkshopParseError> {
        self.skip_ws();
        let start = self.pos;
        let mut end = start;
        let mut seen_dot = false;
        for (idx, ch) in self.rest().char_indices() {
            if idx == 0 && ch == '-' {
                end += 1;
                continue;
            }
            if ch.is_ascii_digit() {
                end += ch.len_utf8();
            } else if ch == '.' && !seen_dot {
                seen_dot = true;
                end += 1;
            } else {
                break;
            }
        }
        let text = &self.src[start..end];
        let value = text
            .parse::<f64>()
            .map_err(|_| err(start, format!("invalid number '{text}'")))?;
        self.pos = end;
        Ok(value)
    }

    fn read_balanced_block(&mut self) -> Result<String, WorkshopParseError> {
        self.consume_char('{')?;
        let start = self.pos;
        let mut depth = 1usize;
        let mut in_string = false;
        while depth > 0 {
            let Some(ch) = self.rest().chars().next() else {
                break;
            };
            self.pos += ch.len_utf8();
            if in_string {
                if ch == '\\' {
                    if let Some(next) = self.rest().chars().next() {
                        self.pos += next.len_utf8();
                    }
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
        }
        if depth != 0 {
            return Err(err(start, "unterminated '{' block"));
        }
        Ok(self.src[start..self.pos - 1].to_owned())
    }

    fn parse_program(&mut self) -> Result<WorkshopProgram, WorkshopParseError> {
        let mut program = WorkshopProgram::default();
        loop {
            self.skip_ws();
            if self.eof() {
                break;
            }
            if self.try_consume_keyword("settings") {
                let raw = self.read_balanced_block()?;
                for line in raw.lines() {
                    let trimmed = line.trim();
                    if let Some((k, v)) = trimmed.split_once(':') {
                        program
                            .settings
                            .push((k.trim().to_owned(), v.trim().to_owned()));
                    }
                }
                continue;
            }
            if self.try_consume_keyword("variables") {
                let raw = self.read_balanced_block()?;
                parse_variables_block(&raw, &mut program);
                continue;
            }
            let disabled = self.try_consume_keyword("disabled");
            if self.try_consume_keyword("rule") {
                program.rules.push(self.parse_rule(disabled)?);
                continue;
            }
            return Err(err(
                self.pos,
                format!(
                    "unexpected top-level token near '{}'",
                    self.rest().chars().take(24).collect::<String>()
                ),
            ));
        }
        Ok(program)
    }

    fn parse_rule(&mut self, disabled: bool) -> Result<WorkshopRule, WorkshopParseError> {
        self.consume_char('(')?;
        let name = self.parse_string()?;
        self.consume_char(')')?;
        self.consume_char('{')?;

        let mut event = WorkshopEventKind::OngoingGlobal;
        let mut team_filter = WorkshopTeamFilter::All;
        let mut hero_filter = None;
        let mut conditions = Vec::new();
        let mut actions = Vec::new();

        loop {
            self.skip_ws();
            if self.try_consume_str("}") {
                break;
            }
            if self.try_consume_keyword("event") {
                let raw = self.read_balanced_block()?;
                let (ev, team, hero) = parse_event_block(&raw, self.pos)?;
                event = ev;
                team_filter = team;
                hero_filter = hero;
            } else if self.try_consume_keyword("conditions") {
                let raw = self.read_balanced_block()?;
                conditions = parse_conditions_block(&raw)?;
            } else if self.try_consume_keyword("actions") {
                let raw = self.read_balanced_block()?;
                actions = parse_actions_block(&raw)?;
            } else {
                return Err(err(
                    self.pos,
                    "expected 'event', 'conditions', or 'actions'",
                ));
            }
        }

        Ok(WorkshopRule {
            name,
            disabled,
            event,
            team_filter,
            hero_filter,
            conditions,
            actions,
        })
    }

    fn parse_expr(&mut self) -> Result<WorkshopExpr, WorkshopParseError> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<WorkshopExpr, WorkshopParseError> {
        let mut left = self.parse_and()?;
        while self.try_consume_str("||") {
            let right = self.parse_and()?;
            left = WorkshopExpr::Binary {
                op: WorkshopBinOp::Or,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<WorkshopExpr, WorkshopParseError> {
        let mut left = self.parse_cmp()?;
        while self.try_consume_str("&&") {
            let right = self.parse_cmp()?;
            left = WorkshopExpr::Binary {
                op: WorkshopBinOp::And,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_cmp(&mut self) -> Result<WorkshopExpr, WorkshopParseError> {
        let mut left = self.parse_add()?;
        loop {
            let op = if self.try_consume_str("==") {
                WorkshopBinOp::Eq
            } else if self.try_consume_str("!=") {
                WorkshopBinOp::Ne
            } else if self.try_consume_str("<=") {
                WorkshopBinOp::Le
            } else if self.try_consume_str(">=") {
                WorkshopBinOp::Ge
            } else if self.try_consume_str("<") {
                WorkshopBinOp::Lt
            } else if self.try_consume_str(">") {
                WorkshopBinOp::Gt
            } else {
                break;
            };
            let right = self.parse_add()?;
            left = WorkshopExpr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_add(&mut self) -> Result<WorkshopExpr, WorkshopParseError> {
        let mut left = self.parse_mul()?;
        loop {
            let op = if self.try_consume_str("+") {
                WorkshopBinOp::Add
            } else if self.try_consume_str("-") {
                WorkshopBinOp::Sub
            } else {
                break;
            };
            let right = self.parse_mul()?;
            left = WorkshopExpr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_mul(&mut self) -> Result<WorkshopExpr, WorkshopParseError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = if self.try_consume_str("*") {
                WorkshopBinOp::Mul
            } else if self.try_consume_str("/") {
                WorkshopBinOp::Div
            } else if self.try_consume_str("%") {
                WorkshopBinOp::Mod
            } else {
                break;
            };
            let right = self.parse_unary()?;
            left = WorkshopExpr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<WorkshopExpr, WorkshopParseError> {
        if self.try_consume_str("!") {
            let expr = self.parse_unary()?;
            return Ok(WorkshopExpr::Unary {
                op: WorkshopUnaryOp::Not,
                expr: Box::new(expr),
            });
        }
        if self.try_consume_str("-") {
            let expr = self.parse_unary()?;
            return Ok(WorkshopExpr::Unary {
                op: WorkshopUnaryOp::Neg,
                expr: Box::new(expr),
            });
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<WorkshopExpr, WorkshopParseError> {
        let mut expr = self.parse_primary()?;
        while self.try_consume_str(".") {
            let field = self.parse_ident()?;
            expr = WorkshopExpr::PlayerVar {
                target: Box::new(expr),
                name: field,
            };
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<WorkshopExpr, WorkshopParseError> {
        let Some(ch) = self.peek_char() else {
            return Err(err(self.pos, "unexpected end of expression"));
        };
        if ch == '(' {
            self.consume_char('(')?;
            let inner = self.parse_expr()?;
            self.consume_char(')')?;
            return Ok(inner);
        }
        if ch == '"' {
            return Ok(WorkshopExpr::String(self.parse_string()?));
        }
        if ch.is_ascii_digit() {
            return Ok(WorkshopExpr::Number(self.parse_number()?));
        }

        // Read multi-word OW1 Workshop identifier / function name (e.g. "Event Player",
        // "Is Button Held", "Distance Between", "Global.A").
        let name = self.parse_workshop_name()?;
        let lower = name.to_ascii_lowercase();

        if lower == "global" && self.try_consume_str(".") {
            let var = self.parse_ident()?;
            return Ok(WorkshopExpr::GlobalVar(var));
        }

        if self.try_consume_str("(") {
            let args = self.parse_arg_list()?;
            return match lower.as_str() {
                "vector" => {
                    if args.len() != 3 {
                        return Err(err(self.pos, "Vector expects 3 arguments"));
                    }
                    let mut it = args.into_iter();
                    Ok(WorkshopExpr::Vector {
                        x: Box::new(next_arg(&mut it, self.pos)?),
                        y: Box::new(next_arg(&mut it, self.pos)?),
                        z: Box::new(next_arg(&mut it, self.pos)?),
                    })
                }
                "button" => {
                    let arg = args
                        .into_iter()
                        .next()
                        .ok_or_else(|| err(self.pos, "Button expects 1 argument"))?;
                    Ok(WorkshopExpr::Button(expr_as_label(&arg)))
                }
                "hero" => {
                    let arg = args
                        .into_iter()
                        .next()
                        .ok_or_else(|| err(self.pos, "Hero expects 1 argument"))?;
                    Ok(WorkshopExpr::Hero(expr_as_label(&arg)))
                }
                "global variable" => {
                    let arg = args
                        .into_iter()
                        .next()
                        .ok_or_else(|| err(self.pos, "Global Variable expects 1 argument"))?;
                    Ok(WorkshopExpr::GlobalVar(expr_as_label(&arg)))
                }
                "player variable" => {
                    if args.len() != 2 {
                        return Err(err(self.pos, "Player Variable expects 2 arguments"));
                    }
                    let mut it = args.into_iter();
                    let target = next_arg(&mut it, self.pos)?;
                    let var = next_arg(&mut it, self.pos)?;
                    Ok(WorkshopExpr::PlayerVar {
                        target: Box::new(target),
                        name: expr_as_label(&var),
                    })
                }
                "and" if args.len() == 2 => {
                    let mut it = args.into_iter();
                    Ok(WorkshopExpr::Binary {
                        op: WorkshopBinOp::And,
                        left: Box::new(next_arg(&mut it, self.pos)?),
                        right: Box::new(next_arg(&mut it, self.pos)?),
                    })
                }
                "or" if args.len() == 2 => {
                    let mut it = args.into_iter();
                    Ok(WorkshopExpr::Binary {
                        op: WorkshopBinOp::Or,
                        left: Box::new(next_arg(&mut it, self.pos)?),
                        right: Box::new(next_arg(&mut it, self.pos)?),
                    })
                }
                "not" if args.len() == 1 => {
                    let mut it = args.into_iter();
                    Ok(WorkshopExpr::Unary {
                        op: WorkshopUnaryOp::Not,
                        expr: Box::new(next_arg(&mut it, self.pos)?),
                    })
                }
                "custom string" | "string" => {
                    let first = args.into_iter().next().unwrap_or(WorkshopExpr::Null);
                    Ok(first)
                }
                _ => Ok(WorkshopExpr::Call { name: lower, args }),
            };
        }

        match lower.as_str() {
            "true" => Ok(WorkshopExpr::Bool(true)),
            "false" => Ok(WorkshopExpr::Bool(false)),
            "null" => Ok(WorkshopExpr::Null),
            "event player" => Ok(WorkshopExpr::EventPlayer),
            "attacker" => Ok(WorkshopExpr::Attacker),
            "victim" => Ok(WorkshopExpr::Victim),
            "healer" => Ok(WorkshopExpr::Healer),
            "event damage" => Ok(WorkshopExpr::EventDamage),
            "empty array" => Ok(WorkshopExpr::EmptyArray),
            "current array element" => Ok(WorkshopExpr::CurrentArrayElement),
            "current array index" => Ok(WorkshopExpr::CurrentArrayIndex),
            "last text id" => Ok(WorkshopExpr::LastTextId),
            _ => Ok(WorkshopExpr::String(name)),
        }
    }

    fn parse_workshop_name(&mut self) -> Result<String, WorkshopParseError> {
        self.skip_ws();
        let start = self.pos;
        let first = self.parse_ident()?;
        let mut parts = vec![first];
        loop {
            let saved = self.pos;
            self.skip_ws();
            let Some(next_ch) = self.rest().chars().next() else {
                self.pos = saved;
                break;
            };
            if !next_ch.is_ascii_alphabetic() {
                self.pos = saved;
                break;
            }
            let word = self.parse_ident()?;
            parts.push(word);
        }
        if parts.is_empty() {
            return Err(err(start, "expected workshop identifier"));
        }
        Ok(parts.join(" "))
    }

    fn parse_arg_list(&mut self) -> Result<Vec<WorkshopExpr>, WorkshopParseError> {
        let mut args = Vec::new();
        if self.try_consume_str(")") {
            return Ok(args);
        }
        loop {
            args.push(self.parse_expr()?);
            if self.try_consume_str(",") {
                continue;
            }
            self.consume_char(')')?;
            break;
        }
        Ok(args)
    }
}

fn expr_as_label(expr: &WorkshopExpr) -> String {
    match expr {
        WorkshopExpr::String(s) | WorkshopExpr::Button(s) | WorkshopExpr::Hero(s) => s.clone(),
        WorkshopExpr::GlobalVar(v) => v.clone(),
        WorkshopExpr::Number(n) => n.to_string(),
        other => format!("{other:?}"),
    }
}

fn parse_variables_block(raw: &str, program: &mut WorkshopProgram) {
    let mut in_player = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("global:") {
            in_player = false;
            continue;
        }
        if trimmed.eq_ignore_ascii_case("player:") {
            in_player = true;
            continue;
        }
        if let Some((idx_str, name_str)) = trimmed.split_once(':') {
            if let Ok(idx) = idx_str.trim().parse::<u16>() {
                let name = name_str.trim().trim_end_matches(';').to_owned();
                if in_player {
                    program.player_vars.push((idx, name));
                } else {
                    program.global_vars.push((idx, name));
                }
            }
        }
    }
}

fn parse_event_block(
    raw: &str,
    offset: usize,
) -> Result<(WorkshopEventKind, WorkshopTeamFilter, Option<String>), WorkshopParseError> {
    let lines: Vec<String> = raw
        .lines()
        .map(|l| {
            l.split("//")
                .next()
                .unwrap_or("")
                .trim()
                .trim_end_matches(';')
                .to_owned()
        })
        .filter(|l| !l.is_empty())
        .collect();
    let first = lines
        .first()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let kind = match first.as_str() {
        "ongoing - global" => WorkshopEventKind::OngoingGlobal,
        "ongoing - each player" => WorkshopEventKind::OngoingEachPlayer,
        "player dealt damage" => WorkshopEventKind::PlayerDealtDamage,
        "player took damage" => WorkshopEventKind::PlayerTookDamage,
        "player earned elimination" => WorkshopEventKind::PlayerEarnedElimination,
        "player joined match" => WorkshopEventKind::PlayerJoinedMatch,
        "player died" => WorkshopEventKind::PlayerDied,
        other => {
            return Err(err(offset, format!("unsupported workshop event '{other}'")));
        }
    };
    let team = match lines.get(1).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("team 1") => WorkshopTeamFilter::Team1,
        Some("team 2") => WorkshopTeamFilter::Team2,
        _ => WorkshopTeamFilter::All,
    };
    let hero = lines.get(2).and_then(|h| {
        if h.eq_ignore_ascii_case("all") {
            None
        } else {
            Some(h.clone())
        }
    });
    Ok((kind, team, hero))
}

fn split_statements(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_string = false;
    let mut paren_depth = 0usize;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if !in_string && ch == '/' && chars.peek() == Some(&'/') {
            for c in chars.by_ref() {
                if c == '\n' {
                    break;
                }
            }
            continue;
        }
        if ch == '"' {
            in_string = !in_string;
            current.push(ch);
            continue;
        }
        if !in_string {
            match ch {
                '(' => paren_depth += 1,
                ')' => paren_depth = paren_depth.saturating_sub(1),
                ';' if paren_depth == 0 => {
                    let trimmed = current.trim();
                    if !trimmed.is_empty() {
                        out.push(trimmed.to_owned());
                    }
                    current.clear();
                    continue;
                }
                _ => {}
            }
        }
        current.push(ch);
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_owned());
    }
    out
}

fn parse_conditions_block(raw: &str) -> Result<Vec<WorkshopExpr>, WorkshopParseError> {
    let mut conditions = Vec::new();
    for stmt in split_statements(raw) {
        let mut parser = Parser::new(&stmt);
        conditions.push(parser.parse_expr()?);
    }
    Ok(conditions)
}

fn parse_actions_block(raw: &str) -> Result<Vec<WorkshopAction>, WorkshopParseError> {
    let mut actions = Vec::new();
    for stmt in split_statements(raw) {
        actions.push(parse_action_stmt(&stmt)?);
    }
    Ok(actions)
}

fn parse_action_stmt(stmt: &str) -> Result<WorkshopAction, WorkshopParseError> {
    // Support assignment shorthand: `Global.X = expr`, `Global.X += expr`, `Event Player.X = expr`.
    if let Some(action) = try_parse_assignment(stmt)? {
        return Ok(action);
    }

    let mut parser = Parser::new(stmt);
    let name = parser.parse_workshop_name()?;
    parser.consume_char('(')?;
    let args = parser.parse_arg_list()?;
    let lower = name.to_ascii_lowercase();

    match lower.as_str() {
        "set global variable" => {
            if args.len() != 2 {
                return Err(err(0, "Set Global Variable expects 2 arguments"));
            }
            let mut it = args.into_iter();
            Ok(WorkshopAction::SetGlobalVariable {
                name: expr_as_label(&next_arg(&mut it, 0)?),
                value: next_arg(&mut it, 0)?,
            })
        }
        "modify global variable" => {
            if args.len() != 3 {
                return Err(err(0, "Modify Global Variable expects 3 arguments"));
            }
            let mut it = args.into_iter();
            let var_name = expr_as_label(&next_arg(&mut it, 0)?);
            let op = parse_modify_op(&expr_as_label(&next_arg(&mut it, 0)?))?;
            let value = next_arg(&mut it, 0)?;
            Ok(WorkshopAction::ModifyGlobalVariable {
                name: var_name,
                op,
                value,
            })
        }
        "set player variable" => {
            if args.len() != 3 {
                return Err(err(0, "Set Player Variable expects 3 arguments"));
            }
            let mut it = args.into_iter();
            Ok(WorkshopAction::SetPlayerVariable {
                target: next_arg(&mut it, 0)?,
                name: expr_as_label(&next_arg(&mut it, 0)?),
                value: next_arg(&mut it, 0)?,
            })
        }
        "modify player variable" => {
            if args.len() != 4 {
                return Err(err(0, "Modify Player Variable expects 4 arguments"));
            }
            let mut it = args.into_iter();
            let target = next_arg(&mut it, 0)?;
            let var_name = expr_as_label(&next_arg(&mut it, 0)?);
            let op = parse_modify_op(&expr_as_label(&next_arg(&mut it, 0)?))?;
            let value = next_arg(&mut it, 0)?;
            Ok(WorkshopAction::ModifyPlayerVariable {
                target,
                name: var_name,
                op,
                value,
            })
        }
        "teleport" => {
            if args.len() != 2 {
                return Err(err(0, "Teleport expects 2 arguments"));
            }
            let mut it = args.into_iter();
            Ok(WorkshopAction::Teleport {
                target: next_arg(&mut it, 0)?,
                position: next_arg(&mut it, 0)?,
            })
        }
        "apply impulse" => {
            if args.len() < 3 {
                return Err(err(0, "Apply Impulse expects at least 3 arguments"));
            }
            let mut it = args.into_iter();
            Ok(WorkshopAction::ApplyImpulse {
                target: next_arg(&mut it, 0)?,
                direction: next_arg(&mut it, 0)?,
                speed: next_arg(&mut it, 0)?,
            })
        }
        "set gravity" => {
            if args.len() != 2 {
                return Err(err(0, "Set Gravity expects 2 arguments"));
            }
            let mut it = args.into_iter();
            Ok(WorkshopAction::SetGravity {
                target: next_arg(&mut it, 0)?,
                percent: next_arg(&mut it, 0)?,
            })
        }
        "set move speed" => {
            if args.len() != 2 {
                return Err(err(0, "Set Move Speed expects 2 arguments"));
            }
            let mut it = args.into_iter();
            Ok(WorkshopAction::SetMoveSpeed {
                target: next_arg(&mut it, 0)?,
                percent: next_arg(&mut it, 0)?,
            })
        }
        "damage" => {
            if args.len() != 3 {
                return Err(err(0, "Damage expects 3 arguments"));
            }
            let mut it = args.into_iter();
            let target = next_arg(&mut it, 0)?;
            let damager = next_arg(&mut it, 0)?;
            let amount = next_arg(&mut it, 0)?;
            Ok(WorkshopAction::Damage {
                target,
                damager: (!matches!(damager, WorkshopExpr::Null)).then_some(damager),
                amount,
            })
        }
        "heal" => {
            if args.len() != 3 {
                return Err(err(0, "Heal expects 3 arguments"));
            }
            let mut it = args.into_iter();
            let target = next_arg(&mut it, 0)?;
            let healer = next_arg(&mut it, 0)?;
            let amount = next_arg(&mut it, 0)?;
            Ok(WorkshopAction::Heal {
                target,
                healer: (!matches!(healer, WorkshopExpr::Null)).then_some(healer),
                amount,
            })
        }
        "kill" => {
            if args.is_empty() {
                return Err(err(0, "Kill expects 1 or 2 arguments"));
            }
            let mut it = args.into_iter();
            let target = next_arg(&mut it, 0)?;
            let killer = it.next().filter(|expr| !matches!(expr, WorkshopExpr::Null));
            Ok(WorkshopAction::Kill { target, killer })
        }
        "respawn" => {
            let target = args
                .into_iter()
                .next()
                .ok_or_else(|| err(0, "Respawn expects 1 argument"))?;
            Ok(WorkshopAction::Respawn { target })
        }
        "set status" => {
            if args.len() < 4 {
                return Err(err(0, "Set Status expects 4 arguments"));
            }
            let mut it = args.into_iter();
            let target = next_arg(&mut it, 0)?;
            let _assister = next_arg(&mut it, 0)?;
            let status = expr_as_label(&next_arg(&mut it, 0)?);
            let duration = next_arg(&mut it, 0)?;
            Ok(WorkshopAction::SetStatus {
                target,
                status,
                duration,
            })
        }
        "clear status" => {
            if args.len() != 2 {
                return Err(err(0, "Clear Status expects 2 arguments"));
            }
            let mut it = args.into_iter();
            Ok(WorkshopAction::ClearStatus {
                target: next_arg(&mut it, 0)?,
                status: expr_as_label(&next_arg(&mut it, 0)?),
            })
        }
        "set ultimate charge" => {
            if args.len() != 2 {
                return Err(err(0, "Set Ultimate Charge expects 2 arguments"));
            }
            let mut it = args.into_iter();
            Ok(WorkshopAction::SetUltimateCharge {
                target: next_arg(&mut it, 0)?,
                percent: next_arg(&mut it, 0)?,
            })
        }
        "small message" => {
            if args.len() != 2 {
                return Err(err(0, "Small Message expects 2 arguments"));
            }
            let mut it = args.into_iter();
            Ok(WorkshopAction::SmallMessage {
                audience: next_arg(&mut it, 0)?,
                text: next_arg(&mut it, 0)?,
            })
        }
        "big message" => {
            if args.len() != 2 {
                return Err(err(0, "Big Message expects 2 arguments"));
            }
            let mut it = args.into_iter();
            Ok(WorkshopAction::BigMessage {
                audience: next_arg(&mut it, 0)?,
                text: next_arg(&mut it, 0)?,
            })
        }
        "abort if" => {
            let condition = args
                .into_iter()
                .next()
                .ok_or_else(|| err(0, "Abort If expects 1 argument"))?;
            Ok(WorkshopAction::AbortIf { condition })
        }
        "wait" => {
            if args.is_empty() {
                return Err(err(0, "Wait expects 1 or 2 arguments"));
            }
            let mut it = args.into_iter();
            let seconds = next_arg(&mut it, 0)?;
            let behavior = match it
                .next()
                .map(|e| expr_as_label(&e).to_ascii_lowercase())
                .as_deref()
            {
                Some("abort when false") => WorkshopWaitBehavior::AbortWhenFalse,
                Some("restart when true") => WorkshopWaitBehavior::RestartWhenTrue,
                _ => WorkshopWaitBehavior::IgnoreCondition,
            };
            Ok(WorkshopAction::Wait { seconds, behavior })
        }
        "create hud text" => {
            if args.len() < 4 {
                return Err(err(0, "Create HUD Text expects at least 4 arguments"));
            }
            let mut it = args.into_iter();
            let visible_to = next_arg(&mut it, 0)?;
            let header = next_arg(&mut it, 0)?;
            let subheader = next_arg(&mut it, 0)?;
            let text = next_arg(&mut it, 0)?;
            let location = it
                .next()
                .map(|e| expr_as_label(&e))
                .unwrap_or_else(|| "Left".into());
            let sort_order = it.next().unwrap_or(WorkshopExpr::Number(0.0));
            Ok(WorkshopAction::CreateHudText {
                visible_to,
                header,
                subheader,
                text,
                location,
                sort_order,
            })
        }
        "destroy hud text" => {
            let id = args
                .into_iter()
                .next()
                .ok_or_else(|| err(0, "Destroy HUD Text expects 1 argument"))?;
            Ok(WorkshopAction::DestroyHudText { id })
        }
        "destroy all hud text" => Ok(WorkshopAction::DestroyAllHudText),
        "chase global variable over time" | "chase global variable at rate" => {
            if args.len() < 3 {
                return Err(err(0, "Chase Global Variable expects at least 3 arguments"));
            }
            let mut it = args.into_iter();
            let name = expr_as_label(&next_arg(&mut it, 0)?);
            let destination = next_arg(&mut it, 0)?;
            let rate_or_duration = next_arg(&mut it, 0)?;
            Ok(WorkshopAction::ChaseGlobalVariable {
                name,
                destination,
                rate_or_duration,
                over_time: lower.ends_with("over time"),
            })
        }
        "stop chasing global variable" => {
            let name = args
                .into_iter()
                .next()
                .ok_or_else(|| err(0, "Stop Chasing Global Variable expects 1 argument"))?;
            Ok(WorkshopAction::StopChasingGlobalVariable {
                name: expr_as_label(&name),
            })
        }
        "chase player variable over time" | "chase player variable at rate" => {
            if args.len() < 4 {
                return Err(err(0, "Chase Player Variable expects at least 4 arguments"));
            }
            let mut it = args.into_iter();
            let target = next_arg(&mut it, 0)?;
            let name = expr_as_label(&next_arg(&mut it, 0)?);
            let destination = next_arg(&mut it, 0)?;
            let rate_or_duration = next_arg(&mut it, 0)?;
            Ok(WorkshopAction::ChasePlayerVariable {
                target,
                name,
                destination,
                rate_or_duration,
                over_time: lower.ends_with("over time"),
            })
        }
        "stop chasing player variable" => {
            if args.len() != 2 {
                return Err(err(0, "Stop Chasing Player Variable expects 2 arguments"));
            }
            let mut it = args.into_iter();
            let target = next_arg(&mut it, 0)?;
            let name = expr_as_label(&next_arg(&mut it, 0)?);
            Ok(WorkshopAction::StopChasingPlayerVariable { target, name })
        }
        other => Err(err(0, format!("unsupported workshop action '{other}'"))),
    }
}

fn next_arg(
    it: &mut std::vec::IntoIter<WorkshopExpr>,
    pos: usize,
) -> Result<WorkshopExpr, WorkshopParseError> {
    it.next()
        .ok_or_else(|| err(pos, "missing workshop argument"))
}

fn try_parse_assignment(stmt: &str) -> Result<Option<WorkshopAction>, WorkshopParseError> {
    let mut in_string = false;
    let mut paren_depth = 0usize;
    let bytes = stmt.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            in_string = !in_string;
            i += 1;
            continue;
        }
        if !in_string {
            match b {
                b'(' => paren_depth += 1,
                b')' => paren_depth = paren_depth.saturating_sub(1),
                b'+' | b'-' | b'*' | b'/'
                    if paren_depth == 0 && bytes.get(i + 1) == Some(&b'=') =>
                {
                    let lhs = stmt[..i].trim();
                    let rhs = stmt[i + 2..].trim();
                    let op = match b {
                        b'+' => WorkshopModifyOp::Add,
                        b'-' => WorkshopModifyOp::Subtract,
                        b'*' => WorkshopModifyOp::Multiply,
                        _ => WorkshopModifyOp::Divide,
                    };
                    let mut rhs_parser = Parser::new(rhs);
                    let value = rhs_parser.parse_expr()?;
                    let mut lhs_parser = Parser::new(lhs);
                    let target_expr = lhs_parser.parse_expr()?;
                    return match target_expr {
                        WorkshopExpr::GlobalVar(name) => {
                            Ok(Some(WorkshopAction::ModifyGlobalVariable {
                                name,
                                op,
                                value,
                            }))
                        }
                        WorkshopExpr::PlayerVar { target, name } => {
                            Ok(Some(WorkshopAction::ModifyPlayerVariable {
                                target: *target,
                                name,
                                op,
                                value,
                            }))
                        }
                        _ => Err(err(i, "invalid assignment target")),
                    };
                }
                b'=' if paren_depth == 0
                    && bytes.get(i + 1) != Some(&b'=')
                    && (i == 0 || !matches!(bytes[i - 1], b'!' | b'<' | b'>' | b'=')) =>
                {
                    let lhs = stmt[..i].trim();
                    let rhs = stmt[i + 1..].trim();
                    let mut rhs_parser = Parser::new(rhs);
                    let value = rhs_parser.parse_expr()?;
                    let mut lhs_parser = Parser::new(lhs);
                    let target_expr = lhs_parser.parse_expr()?;
                    return match target_expr {
                        WorkshopExpr::GlobalVar(name) => {
                            Ok(Some(WorkshopAction::SetGlobalVariable { name, value }))
                        }
                        WorkshopExpr::PlayerVar { target, name } => {
                            Ok(Some(WorkshopAction::SetPlayerVariable {
                                target: *target,
                                name,
                                value,
                            }))
                        }
                        _ => Err(err(i, "invalid assignment target")),
                    };
                }
                _ => {}
            }
        }
        i += 1;
    }
    Ok(None)
}

fn parse_modify_op(label: &str) -> Result<WorkshopModifyOp, WorkshopParseError> {
    match label.to_ascii_lowercase().as_str() {
        "add" => Ok(WorkshopModifyOp::Add),
        "subtract" => Ok(WorkshopModifyOp::Subtract),
        "multiply" => Ok(WorkshopModifyOp::Multiply),
        "divide" => Ok(WorkshopModifyOp::Divide),
        "min" => Ok(WorkshopModifyOp::Min),
        "max" => Ok(WorkshopModifyOp::Max),
        "append to array" => Ok(WorkshopModifyOp::AppendToArray),
        "remove from array by value" => Ok(WorkshopModifyOp::RemoveFromArrayByValue),
        "remove from array by index" => Ok(WorkshopModifyOp::RemoveFromArrayByIndex),
        other => Err(err(0, format!("unsupported modify operation '{other}'"))),
    }
}
