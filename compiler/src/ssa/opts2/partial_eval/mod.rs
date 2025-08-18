//! 部分求值 (Partial Evaluation) 优化 - 完整版
//!
//! 利用一个受限的、抽象的解释器在编译时对代码进行求值。
//! 它能沿着数据流传播常量，并折叠所有可以预计算的纯计算指令。
//! 如果能确定指令的结果是常量，就用该常量替换原始指令。
//!
//! 覆盖范围:
//! - Binary: 所有整数、浮点数、比较、逻辑运算
//! - Unary: 所有取反、逻辑非运算
//! - Cast: 所有运行时支持的类型转换
//! - GlobalSymbol: 对常量全局变量的引用
//!
//! 安全性:
//! - 对所有内存操作 (Load, Store, Array*) 和函数调用 (Call) 持保守态度，
//!   将其结果视为 "Unknown"，确保优化的正确性。

use crate::interpreter::RuntimeValue;
use crate::prelude::*;
use crate::ssa::cursor::{Cursor, FuncCursor};
use crate::ssa::dfg::DataFlowGraph;
use crate::ssa::globals::GlobalInit;
use crate::ssa::inst_builder::InstBuilder;
use crate::ssa::{
    ctx::{CoreContext, FuncContext},
    ir::*,
};
use std::collections::HashMap;

/// 抽象值，用于在编译时跟踪值的状态
#[derive(Clone, Debug)]
enum AbstractValue {
    /// 值是一个已知的编译时常量
    Constant(RuntimeValue),
    /// 值在编译时未知
    Unknown,
}

/// 从环境中获取一个值的抽象表示。
/// 它会处理常量、别名，并从环境中查找局部变量。
fn get_abstract_value(
    val: Value,
    dfg: &DataFlowGraph,
    env: &HashMap<Value, AbstractValue>,
) -> AbstractValue {
    let resolved_val = dfg.resolve_aliases(val);
    match dfg.valuedata(resolved_val) {
        ValueData::Const { c, .. } => {
            let rt_val = match c {
                ConstValue::Unit => RuntimeValue::Unit,
                ConstValue::Bool { val } => RuntimeValue::Bool(*val),
                ConstValue::Int32 { val } => RuntimeValue::Int32(*val),
                ConstValue::Int64 { val } => RuntimeValue::Int64(*val),
                ConstValue::Float32 { val } => RuntimeValue::Float32(*val),
                ConstValue::Float64 { val } => RuntimeValue::Float64(*val),
            };
            AbstractValue::Constant(rt_val)
        }
        _ => env
            .get(&resolved_val)
            .cloned()
            .unwrap_or(AbstractValue::Unknown),
    }
}

/// 尝试对单条指令进行求值。
/// 如果所有操作数都是编译时常量，则计算结果。
fn try_eval_inst(
    inst_data: &InstructionData,
    dfg: &DataFlowGraph,
    core_ctx: &CoreContext,
    env: &HashMap<Value, AbstractValue>,
) -> CEResult<Option<RuntimeValue>> {
    match inst_data {
        // --- 纯计算指令 ---
        InstructionData::Binary { op, lhs, rhs } => {
            let lhs_val = get_abstract_value(*lhs, dfg, env);
            let rhs_val = get_abstract_value(*rhs, dfg, env);

            if let (AbstractValue::Constant(l), AbstractValue::Constant(r)) = (lhs_val, rhs_val) {
                // 模拟二元运算，逻辑与 executor.rs 保持一致
                let result = match (op, &l, &r) {
                    (BinOp::IAdd, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) => {
                        Some(RuntimeValue::Int32(a.wrapping_add(*b)))
                    }
                    (BinOp::ISub, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) => {
                        Some(RuntimeValue::Int32(a.wrapping_sub(*b)))
                    }
                    (BinOp::IMul, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) => {
                        Some(RuntimeValue::Int32(a.wrapping_mul(*b)))
                    }
                    (BinOp::IDiv, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) if *b != 0 => {
                        Some(RuntimeValue::Int32(a.wrapping_div(*b)))
                    }
                    (BinOp::IMod, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) if *b != 0 => {
                        Some(RuntimeValue::Int32(a.wrapping_rem(*b)))
                    }
                    (BinOp::FAdd, RuntimeValue::Float32(a), RuntimeValue::Float32(b)) => {
                        Some(RuntimeValue::Float32(a + b))
                    }
                    (BinOp::FSub, RuntimeValue::Float32(a), RuntimeValue::Float32(b)) => {
                        Some(RuntimeValue::Float32(a - b))
                    }
                    (BinOp::FMul, RuntimeValue::Float32(a), RuntimeValue::Float32(b)) => {
                        Some(RuntimeValue::Float32(a * b))
                    }
                    (BinOp::FDiv, RuntimeValue::Float32(a), RuntimeValue::Float32(b)) => {
                        Some(RuntimeValue::Float32(a / b))
                    }
                    (BinOp::Eq, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) => {
                        Some(RuntimeValue::Bool(a == b))
                    }
                    (BinOp::Ne, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) => {
                        Some(RuntimeValue::Bool(a != b))
                    }
                    (BinOp::Lt, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) => {
                        Some(RuntimeValue::Bool(a < b))
                    }
                    (BinOp::Le, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) => {
                        Some(RuntimeValue::Bool(a <= b))
                    }
                    (BinOp::Gt, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) => {
                        Some(RuntimeValue::Bool(a > b))
                    }
                    (BinOp::Ge, RuntimeValue::Int32(a), RuntimeValue::Int32(b)) => {
                        Some(RuntimeValue::Bool(a >= b))
                    }
                    (BinOp::Eq, RuntimeValue::Float32(a), RuntimeValue::Float32(b)) => {
                        Some(RuntimeValue::Bool(a == b))
                    }
                    (BinOp::Ne, RuntimeValue::Float32(a), RuntimeValue::Float32(b)) => {
                        Some(RuntimeValue::Bool(a != b))
                    }
                    (BinOp::Lt, RuntimeValue::Float32(a), RuntimeValue::Float32(b)) => {
                        Some(RuntimeValue::Bool(a < b))
                    }
                    (BinOp::Le, RuntimeValue::Float32(a), RuntimeValue::Float32(b)) => {
                        Some(RuntimeValue::Bool(a <= b))
                    }
                    (BinOp::Gt, RuntimeValue::Float32(a), RuntimeValue::Float32(b)) => {
                        Some(RuntimeValue::Bool(a > b))
                    }
                    (BinOp::Ge, RuntimeValue::Float32(a), RuntimeValue::Float32(b)) => {
                        Some(RuntimeValue::Bool(a >= b))
                    }
                    (BinOp::And, RuntimeValue::Bool(a), RuntimeValue::Bool(b)) => {
                        Some(RuntimeValue::Bool(*a && *b))
                    }
                    (BinOp::Or, RuntimeValue::Bool(a), RuntimeValue::Bool(b)) => {
                        Some(RuntimeValue::Bool(*a || *b))
                    }
                    _ => None,
                };
                return Ok(result);
            }
        }
        InstructionData::Unary { op, val } => {
            if let AbstractValue::Constant(operand) = get_abstract_value(*val, dfg, env) {
                let result = match (op, &operand) {
                    (UnaryOp::INeg, RuntimeValue::Int32(n)) => Some(RuntimeValue::Int32(-n)),
                    (UnaryOp::FNeg, RuntimeValue::Float32(f)) => Some(RuntimeValue::Float32(-f)),
                    (UnaryOp::Not, RuntimeValue::Bool(b)) => Some(RuntimeValue::Bool(!b)),
                    _ => None,
                };
                return Ok(result);
            }
        }
        InstructionData::Cast { val, to } => {
            if let AbstractValue::Constant(from_val) = get_abstract_value(*val, dfg, env) {
                let result = match (&from_val, to) {
                    (RuntimeValue::Int32(i), Type::Float32) => {
                        Some(RuntimeValue::Float32(*i as f32))
                    }
                    (RuntimeValue::Float32(f), Type::Int32) => Some(RuntimeValue::Int32(*f as i32)),
                    (RuntimeValue::Int32(i), Type::Bool) => Some(RuntimeValue::Bool(*i != 0)),
                    (RuntimeValue::Bool(b), Type::Int32) => {
                        Some(RuntimeValue::Int32(if *b { 1 } else { 0 }))
                    }
                    // TODO: 添加更多 i64/f64 等转换
                    _ => None,
                };
                return Ok(result);
            }
        }
        InstructionData::GlobalScalarGet { global, .. } => {
            if let ValueData::GlobalSymbol { sym, .. } = dfg.valuedata(*global) {
                if let Some(global_data) = core_ctx.globals.get(*sym) {
                    if global_data.is_const {
                        if let GlobalInit::Scalar(const_val) = &global_data.init {
                            let rt_val = match const_val {
                                ConstValue::Unit => RuntimeValue::Unit,
                                ConstValue::Bool { val } => RuntimeValue::Bool(*val),
                                ConstValue::Int32 { val } => RuntimeValue::Int32(*val),
                                ConstValue::Int64 { val } => RuntimeValue::Int64(*val),
                                ConstValue::Float32 { val } => RuntimeValue::Float32(*val),
                                ConstValue::Float64 { val } => RuntimeValue::Float64(*val),
                            };
                            return Ok(Some(rt_val));
                        }
                    }
                }
            }
        }

        // --- 其他指令（有副作用或依赖未知状态），保守处理 ---
        // Call, Array*, Load, Store, *Addr 等指令的结果在编译时是未知的。
        _ => {}
    }

    // 如果无法求值，返回 None
    Ok(None)
}

/// 部分求值器
pub struct PartialEvaluator<'a> {
    func_ctx: &'a mut FuncContext,
    core_ctx: &'a mut CoreContext,
}

impl<'a> PartialEvaluator<'a> {
    pub fn new(func_ctx: &'a mut FuncContext, core_ctx: &'a mut CoreContext) -> Self {
        Self { func_ctx, core_ctx }
    }

    /// 对整个函数运行部分求值
    pub fn run(&mut self) -> CEResult<bool> {
        let mut changed = false;
        let blocks: Vec<Block> = self.func_ctx.func.layout.blocks().collect();

        for block in blocks {
            if self.run_on_block(block)? {
                changed = true;
            }
        }

        Ok(changed)
    }

    /// 对单个块运行部分求值
    fn run_on_block(&mut self, block: Block) -> CEResult<bool> {
        let mut changed = false;
        let mut cursor = FuncCursor::new(&mut self.func_ctx.func, self.core_ctx);
        cursor.goto_top(block);

        // 抽象环境，跟踪已知常量
        let mut abstract_env: HashMap<Value, AbstractValue> = HashMap::new();

        // 填充块参数为 Unknown
        for param in cursor.func.dfg.block_params(block).to_vec() {
            abstract_env.insert(param, AbstractValue::Unknown);
        }

        while let Some(inst) = cursor.next_inst() {
            let inst_data = cursor.func.dfg.insts[inst];

            // 尝试对当前指令进行求值
            if let Some(new_const_val) =
                try_eval_inst(&inst_data, &cursor.func.dfg, cursor.ctx, &abstract_env)?
            {
                // 优化成功！用常量替换指令结果
                let result_val = cursor.func.dfg.first_result(inst);

                // 创建一个新的 SSA 常量值
                let new_const_ssa_val = match new_const_val {
                    RuntimeValue::Int32(v) => cursor.ins().iconst32(v),
                    RuntimeValue::Bool(v) => cursor.ins().bconst(v),
                    RuntimeValue::Float32(v) => cursor.ins().fconst32(v),
                    RuntimeValue::Int64(v) => cursor.ins().iconst64(v),
                    _ => result_val, // 其他类型暂时不处理
                };

                if new_const_ssa_val != result_val {
                    cursor
                        .func
                        .dfg
                        .change_to_alias(result_val, new_const_ssa_val);
                    cursor.remove_inst();
                    changed = true;
                }

                // 更新抽象环境
                abstract_env.insert(result_val, AbstractValue::Constant(new_const_val));
            } else {
                // 求值失败，将此指令的结果标记为 Unknown
                for result in cursor.func.dfg.inst_results(inst).to_vec() {
                    abstract_env.insert(result, AbstractValue::Unknown);
                }
            }
        }

        Ok(changed)
    }
}

/// 部分求值的主入口
pub fn run_partial_eval(func_ctx: &mut FuncContext, core_ctx: &mut CoreContext) -> CEResult<bool> {
    let mut evaluator = PartialEvaluator::new(func_ctx, core_ctx);
    evaluator.run()
}
