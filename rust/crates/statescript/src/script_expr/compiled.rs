//! Lazy flat bytecode compiler for StateScript `STU_919FD47C` / `STUConfigVarExpression`
//! expressions. Pre-decodes opcodes, jump targets, float literals, dynamic variables, and
//! identifiers once so hot-path tick evaluation avoids repeated JSON object/array parsing.

use super::{helpers::*, *};

/// One pre-decoded flat instruction in a [`CompiledExpr`].
#[derive(Clone, Debug)]
pub(crate) struct CompiledInstr {
    pub(crate) pc: usize,
    pub(crate) op: CompiledOp,
}

#[derive(Clone, Debug)]
pub(crate) enum CompiledOp {
    Halt,
    Jump(usize),
    ShortCircuit { jump_if_truthy: bool, target: usize },
    BranchPop { jump_if_truthy: bool, target: usize },
    PushFloat(f64),
    PushId(i64),
    LoadVar(Variable),
    LoadParentVar { depth: u8, variable: Variable },
    LoadDynamicParentVar { depth: u8, scope: Scope },
    LoadParam(u32),
    EvalConfig(usize),
    EntityMember,
    Index,
    Length,
    MakeMap(usize),
    MakeArray(usize),
    ParentEntity(u8),
    ConcatArray,
    Arithmetic(u8),
    Negate,
    Not,
    LoadDynamicVar(Scope),
    Compare(u8),
    Equality { equal: bool },
    Sqrt,
    TrigRad(u8),
    TrigDeg(u8),
    Atan2Deg,
    MagnitudeOrAbs,
    HorizontalMagnitude,
    Distance { horizontal: bool },
    Dot,
    Cross,
    Normalize,
    MakeVector,
    VectorComponent(usize),
    MinMax { max: bool },
    Clamp,
    Floor,
    Ceil,
    Round,
    Random { integer_only: bool, opcode: u8 },
    Lerp,
}

/// Pre-compiled flat instruction buffer for a single StateScript bytecode expression.
#[derive(Clone, Debug)]
pub struct CompiledExpr {
    pub(crate) ops: Vec<CompiledInstr>,
    pub(crate) configs: Vec<Json>,
}

impl CompiledExpr {
    /// Attempt to pre-compile a StateScript expression JSON object into flat bytecode.
    /// Returns `None` if the stream contains malformed or unknown opcodes so the caller
    /// can fall back to the byte-by-byte interpreter and preserve exact error offsets.
    pub fn try_compile(config: &Json) -> Option<Self> {
        let Expression {
            code,
            dynamics,
            floats,
            configs,
        } = Expression::read(config).ok()?;

        // Pass 1: map every instruction's byte offset in `code` to its flat instruction index.
        let mut byte_to_inst = vec![None; code.len() + 1];
        let mut raw_steps: Vec<(usize, u8, [u8; 2])> = Vec::new();
        let mut pc = 0;
        while pc < code.len() {
            let opcode = byte(&code[pc], pc).ok()?;
            let width = operand_count(opcode);
            let next = pc + 1 + width;
            let operands = code.get(pc + 1..next)?;
            let mut args = [0u8; 2];
            for (idx, (dst, src)) in args.iter_mut().zip(operands).enumerate() {
                *dst = byte(src, pc + 1 + idx).ok()?;
            }
            byte_to_inst[pc] = Some(raw_steps.len());
            raw_steps.push((pc, opcode, args));
            pc = next;
        }
        byte_to_inst[code.len()] = Some(raw_steps.len());

        // Pass 2: decode each instruction and resolve jump byte offsets to flat indices.
        let mut ops = Vec::with_capacity(raw_steps.len());
        for (pc, opcode, args) in raw_steps {
            let arg = args[0];
            let op = match opcode {
                0 => CompiledOp::Halt,
                1 => {
                    let target_byte = jump(pc, arg, code.len()).ok()?;
                    CompiledOp::Jump(byte_to_inst[target_byte]?)
                }
                2 | 3 => {
                    let target_byte = jump(pc, arg, code.len()).ok()?;
                    CompiledOp::ShortCircuit {
                        jump_if_truthy: opcode == 3,
                        target: byte_to_inst[target_byte]?,
                    }
                }
                4 | 5 => {
                    let target_byte = jump(pc, arg, code.len()).ok()?;
                    CompiledOp::BranchPop {
                        jump_if_truthy: opcode == 5,
                        target: byte_to_inst[target_byte]?,
                    }
                }
                6 => {
                    let val = table(floats, arg, pc).ok()?;
                    if val.is_null() {
                        return None;
                    }
                    CompiledOp::PushFloat(rounded(number(val).ok()?))
                }
                7 => {
                    CompiledOp::PushId(i64::from(identifier(table(dynamics, arg, pc).ok()?).ok()?))
                }
                8 | 9 => CompiledOp::LoadVar(stack_var(dynamics, arg, pc).ok()?),
                10 => CompiledOp::LoadParentVar {
                    depth: arg,
                    variable: stack_var(dynamics, args[1], pc).ok()?,
                },
                11 | 12 => CompiledOp::LoadDynamicParentVar {
                    depth: arg,
                    scope: if opcode == 11 {
                        Scope::Instance
                    } else {
                        Scope::Entity
                    },
                },
                13 => CompiledOp::LoadParam(identifier(table(dynamics, arg, pc).ok()?).ok()?),
                14 => CompiledOp::EvalConfig(usize::from(arg)),
                15 | 16 => CompiledOp::EntityMember,
                17 => CompiledOp::Index,
                18 => CompiledOp::Length,
                19 => CompiledOp::MakeMap(usize::from(arg)),
                20 => CompiledOp::MakeArray(usize::from(arg)),
                21 => CompiledOp::ParentEntity(arg),
                22 => CompiledOp::ConcatArray,
                23..=28 => CompiledOp::Arithmetic(opcode),
                29 => CompiledOp::Negate,
                30 => CompiledOp::Not,
                31 | 32 => CompiledOp::LoadDynamicVar(if opcode == 31 {
                    Scope::Instance
                } else {
                    Scope::Entity
                }),
                33..=36 => CompiledOp::Compare(opcode),
                37 | 38 => CompiledOp::Equality {
                    equal: opcode == 37,
                },
                39 => CompiledOp::Sqrt,
                42 | 43 => CompiledOp::TrigRad(opcode),
                46..=48 => CompiledOp::TrigDeg(opcode),
                49 => CompiledOp::Atan2Deg,
                50 | 51 => CompiledOp::MagnitudeOrAbs,
                52 => CompiledOp::HorizontalMagnitude,
                53 | 54 => CompiledOp::Distance {
                    horizontal: opcode == 54,
                },
                55 => CompiledOp::Dot,
                56 => CompiledOp::Cross,
                57 => CompiledOp::Normalize,
                58 => CompiledOp::MakeVector,
                60..=62 => CompiledOp::VectorComponent(usize::from(opcode - 60)),
                63 | 64 => CompiledOp::MinMax { max: opcode == 64 },
                65 => CompiledOp::Clamp,
                66 => CompiledOp::Floor,
                67 => CompiledOp::Ceil,
                68 => CompiledOp::Round,
                69 | 70 => CompiledOp::Random {
                    integer_only: opcode == 70,
                    opcode,
                },
                71 => CompiledOp::Lerp,
                _ => return None,
            };
            ops.push(CompiledInstr { pc, op });
        }

        Some(Self {
            ops,
            configs: configs.to_vec(),
        })
    }

    /// Number of flat decoded instructions in this compiled expression.
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }
}

impl Evaluator {
    /// Execute a pre-compiled flat bytecode expression without re-parsing JSON opcodes.
    pub fn evaluate_compiled(
        &mut self,
        expr: &CompiledExpr,
        context: &mut dyn Context,
        depth: usize,
    ) -> Result<Value, EvalError> {
        let mut idx = 0usize;
        let mut stack = Vec::new();
        while idx < expr.ops.len() {
            let instr = &expr.ops[idx];
            let pc = instr.pc;
            if self.steps >= self.limit {
                return Err(EvalError::BudgetExceeded {
                    offset: pc,
                    limit: self.limit,
                });
            }
            self.steps += 1;
            let value = match instr.op {
                CompiledOp::Halt => break,
                CompiledOp::Jump(target) => {
                    idx = target;
                    continue;
                }
                CompiledOp::ShortCircuit {
                    jump_if_truthy,
                    target,
                } => {
                    let top = stack
                        .last()
                        .ok_or_else(|| malformed(pc, "expression stack underflow"))?;
                    if truthy(top) == jump_if_truthy {
                        idx = target;
                    } else {
                        stack.pop();
                        idx += 1;
                    }
                    continue;
                }
                CompiledOp::BranchPop {
                    jump_if_truthy,
                    target,
                } => {
                    let flag = truthy(&pop(&mut stack, pc)?);
                    idx = if flag == jump_if_truthy {
                        target
                    } else {
                        idx + 1
                    };
                    continue;
                }
                CompiledOp::PushFloat(v) => Value::Float(v),
                CompiledOp::PushId(v) => Value::Integer(v),
                CompiledOp::LoadVar(var) => context.variable(var),
                CompiledOp::LoadParentVar { depth, variable } => {
                    context.parent_variable(depth, variable)
                }
                CompiledOp::LoadDynamicParentVar { depth, scope } => {
                    lookup(&pop(&mut stack, pc)?, scope).map_or(Value::Null, |variable| {
                        context.parent_variable(depth, variable)
                    })
                }
                CompiledOp::LoadParam(id) => self.parameter(context, id),
                CompiledOp::EvalConfig(cfg_idx) => {
                    let cfg = expr.configs.get(cfg_idx).unwrap_or(&Json::Null);
                    self.config(cfg, context, depth)?
                }
                CompiledOp::EntityMember => {
                    let (object, key) = pair(&mut stack, pc)?;
                    entity_member(&object, &key, context)?
                }
                CompiledOp::Index => {
                    let (object, key) = pair(&mut stack, pc)?;
                    index(object, &key)
                }
                CompiledOp::Length => {
                    let length = match pop(&mut stack, pc)? {
                        Value::Array(items) => items.len() as i64,
                        _ => 0,
                    };
                    Value::Integer(length)
                }
                CompiledOp::MakeMap(count) => {
                    let start = stack
                        .len()
                        .checked_sub(count * 2)
                        .ok_or_else(|| malformed(pc, "expression stack underflow"))?;
                    let mut items = stack.split_off(start).into_iter();
                    let pairs = std::iter::from_fn(|| {
                        let key = Value::Integer(to_int(&items.next()?, 0));
                        Some((key, items.next()?))
                    });
                    Value::Map(pairs.collect())
                }
                CompiledOp::MakeArray(count) => {
                    let start = stack
                        .len()
                        .checked_sub(count)
                        .ok_or_else(|| malformed(pc, "expression stack underflow"))?;
                    Value::Array(stack.split_off(start))
                }
                CompiledOp::ParentEntity(parent_depth) => context.parent_entity(parent_depth),
                CompiledOp::ConcatArray => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let mut items = into_array(a);
                    items.extend(into_array(b));
                    Value::Array(items)
                }
                CompiledOp::Arithmetic(opcode) => {
                    let (a, b) = pair(&mut stack, pc)?;
                    arithmetic(opcode, &a, &b, context)?
                }
                CompiledOp::Negate => {
                    let operand = pop(&mut stack, pc)?;
                    match super::first_scalar(&operand) {
                        Some(Value::Vector(parts)) => Value::Vector(parts.map(|part| -part)),
                        _ => Value::Float(rounded(-to_float(&operand))),
                    }
                }
                CompiledOp::Not => Value::Bool(!truthy(&pop(&mut stack, pc)?)),
                CompiledOp::LoadDynamicVar(scope) => lookup(&pop(&mut stack, pc)?, scope)
                    .map_or(Value::Null, |variable| context.variable(variable)),
                CompiledOp::Compare(opcode) => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let (a, b) = (to_float(&a), to_float(&b));
                    Value::Bool(match opcode {
                        33 => a - EPSILON <= b,
                        34 => a < b - EPSILON,
                        35 => a + EPSILON >= b,
                        36 => a > b + EPSILON,
                        _ => unreachable!(),
                    })
                }
                CompiledOp::Equality { equal: want_eq } => {
                    let (a, b) = pair(&mut stack, pc)?;
                    Value::Bool(equal(&a, &b) == want_eq)
                }
                CompiledOp::Sqrt => {
                    let value = to_float(&pop(&mut stack, pc)?);
                    Value::Float(if value > 0.0 {
                        rounded(value.sqrt())
                    } else {
                        0.0
                    })
                }
                CompiledOp::TrigRad(opcode) => {
                    let radians = rounded(to_float(&pop(&mut stack, pc)?));
                    Value::Float(rounded(if opcode == 42 {
                        radians.sin()
                    } else {
                        radians.cos()
                    }))
                }
                CompiledOp::TrigDeg(opcode) => {
                    let degrees = to_float(&pop(&mut stack, pc)?);
                    if degrees.is_infinite() {
                        return Err(malformed(pc, "infinite degree operand"));
                    }
                    let radians = degrees.to_radians();
                    let value = match opcode {
                        46 => radians.sin(),
                        47 => radians.cos(),
                        48 => radians.tan(),
                        _ => unreachable!(),
                    };
                    Value::Float(rounded(value))
                }
                CompiledOp::Atan2Deg => {
                    let (y, x) = pair(&mut stack, pc)?;
                    Value::Float(rounded(to_float(&y).atan2(to_float(&x)).to_degrees()))
                }
                CompiledOp::MagnitudeOrAbs => {
                    let value = pop(&mut stack, pc)?;
                    Value::Float(
                        vector_position(&value, context)?
                            .map_or_else(|| rounded(to_float(&value).abs()), magnitude),
                    )
                }
                CompiledOp::HorizontalMagnitude => {
                    let [x, _, z] = vector(&pop(&mut stack, pc)?);
                    Value::Float(rounded(x.hypot(z)))
                }
                CompiledOp::Distance { horizontal } => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let a = vector_position(&a, context)?.unwrap_or([0.0; 3]);
                    let b = vector_position(&b, context)?.unwrap_or([0.0; 3]);
                    let delta = vector_op(a, b, |a, b| a - b);
                    Value::Float(if horizontal {
                        rounded(delta[0].hypot(delta[2]))
                    } else {
                        magnitude(delta)
                    })
                }
                CompiledOp::Dot => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let [ax, ay, az] = vector(&a);
                    let [bx, by, bz] = vector(&b);
                    Value::Float(rounded(ax * bx + ay * by + az * bz))
                }
                CompiledOp::Cross => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let [ax, ay, az] = vector(&a);
                    let [bx, by, bz] = vector(&b);
                    Value::Vector([
                        rounded(ay * bz - az * by),
                        rounded(az * bx - ax * bz),
                        rounded(ax * by - ay * bx),
                    ])
                }
                CompiledOp::Normalize => {
                    let parts = vector(&pop(&mut stack, pc)?);
                    let length = magnitude(parts);
                    Value::Vector(if length == 0.0 {
                        [0.0; 3]
                    } else {
                        parts.map(|part| rounded(part / length))
                    })
                }
                CompiledOp::MakeVector => {
                    let z = to_float(&pop(&mut stack, pc)?);
                    let (x, y) = pair(&mut stack, pc)?;
                    Value::Vector([to_float(&x), to_float(&y), z])
                }
                CompiledOp::VectorComponent(axis) => {
                    Value::Float(vector(&pop(&mut stack, pc)?)[axis])
                }
                CompiledOp::MinMax { max } => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let (a, b) = (to_float(&a), to_float(&b));
                    Value::Float(if max { maximum(a, b) } else { minimum(a, b) })
                }
                CompiledOp::Clamp => {
                    let hi = to_float(&pop(&mut stack, pc)?);
                    let (value, lo) = pair(&mut stack, pc)?;
                    let (value, lo) = (to_float(&value), to_float(&lo));
                    Value::Float(maximum(minimum(value, maximum(lo, hi)), minimum(lo, hi)))
                }
                CompiledOp::Floor => Value::Float(rounded(to_float(&pop(&mut stack, pc)?).floor())),
                CompiledOp::Ceil => Value::Float(rounded(to_float(&pop(&mut stack, pc)?).ceil())),
                CompiledOp::Round => {
                    Value::Integer(i64::from(round_half_away(to_float(&pop(&mut stack, pc)?))))
                }
                CompiledOp::Random {
                    integer_only,
                    opcode,
                } => {
                    let (a, b) = pair(&mut stack, pc)?;
                    let mut sample = context
                        .random_u64()
                        .ok_or(EvalError::UnsupportedOpcode { opcode, offset: pc })?;
                    if integer_only
                        || matches!(
                            (&a, &b),
                            (Value::Integer(_), Value::Integer(_) | Value::Bool(_))
                        )
                    {
                        let (a, b) = (to_int(&a, 0), to_int(&b, 0));
                        let low = i128::from(a.min(b));
                        let count = (i128::from(a.max(b)) - low + 1) as u128;
                        let reject_below = (1_u128 << 64) % count;
                        while u128::from(sample) < reject_below {
                            if self.steps >= self.limit {
                                return Err(EvalError::BudgetExceeded {
                                    offset: pc,
                                    limit: self.limit,
                                });
                            }
                            self.steps += 1;
                            sample = context
                                .random_u64()
                                .ok_or(EvalError::UnsupportedOpcode { opcode, offset: pc })?;
                        }
                        Value::Integer((low + (u128::from(sample) % count) as i128) as i64)
                    } else {
                        let (a, b) = (to_float(&a), to_float(&b));
                        let unit = (sample >> 11) as f64 * (1.0 / 9_007_199_254_740_992.0);
                        Value::Float(rounded(a + (b - a) * unit))
                    }
                }
                CompiledOp::Lerp => {
                    let t = to_float(&pop(&mut stack, pc)?);
                    let (a, b) = pair(&mut stack, pc)?;
                    let (a, b) = (to_float(&a), to_float(&b));
                    Value::Float(rounded(a + (b - a) * t))
                }
            };
            stack.push(value);
            idx += 1;
        }
        Ok(stack.pop().unwrap_or(Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script_wire::Variables;
    use serde_json::json;

    struct MapContext(Variables);

    impl Context for MapContext {
        fn variable(&mut self, variable: Variable) -> Value {
            self.0.get(&variable.id).cloned().unwrap_or(Value::Null)
        }
    }

    #[test]
    fn compiled_expr_matches_json_interpreter_and_preserves_step_count() {
        let expr_json = json!({
            "$": "STU_919FD47C",
            "m_expression": {
                "m_opcodes": [8, 0, 6, 0, 23, 6, 1, 25, 0],
                "m_dynamicVars": [{"$": "STUConfigVarDynamic", "m_identifier": 10, "m_60DB8F99": 1}],
                "m_D99EF254": [2.5, 4.0],
            }
        });
        let compiled = CompiledExpr::try_compile(&expr_json).expect("valid expr compiles");
        assert_eq!(compiled.len(), 6);

        let mut ctx_a = MapContext(Variables::from([(10, Value::Float(1.5))]));
        let mut ctx_b = MapContext(Variables::from([(10, Value::Float(1.5))]));
        let val_json = super::super::evaluate(&expr_json, &mut ctx_a).unwrap();
        let mut eval_b = Evaluator::new(100, &ctx_b);
        let val_comp = eval_b.evaluate_compiled(&compiled, &mut ctx_b, 0).unwrap();
        assert_eq!(val_json, Value::Float(16.0));
        assert_eq!(val_comp, val_json);
    }
}
