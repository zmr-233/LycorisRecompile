//! 窥孔优化 - 多模式终极版
//!
//! 该模块实现了一个多模式的窥孔优化器，能够识别并转换多种低效代码模式。
//! 它结合了：
//! 1. 纯粹的单指令窥孔优化 (代数化简, 常量折叠)。
//! 2. 基于全局使用计数的、有状态的多指令模式识别 (加法链强度削减)。
//! 它采用迭代不动点算法，反复扫描直到没有更多优化可以应用。

use crate::prelude::*;
use crate::ssa::cursor::{Cursor, FuncCursor};
use crate::ssa::dfg::DataFlowGraph;
use crate::ssa::function::Function;
use crate::ssa::inst_builder::InstBuilder;
use crate::ssa::{
    ctx::{CoreContext, FuncContext},
    ir::*,
};
use std::collections::HashMap;

// --- 辅助函数 (独立) ---

fn get_const_int(dfg: &DataFlowGraph, val: Value) -> Option<i32> {
    // 尝试获取一个 Value 对应的 i32 常量值
    let resolved = dfg.resolve_aliases(val);
    if let ValueData::Const {
        c: ConstValue::Int32 { val },
        ..
    } = dfg.valuedata(resolved)
    {
        Some(*val)
    } else {
        None
    }
}

fn replace_inst_with_value(cursor: &mut FuncCursor, inst_to_replace: Inst, new_value: Value) {
    // 替换指令的结果并移除指令
    let result_val = cursor.func.dfg.first_result(inst_to_replace);
    cursor.func.dfg.change_to_alias(result_val, new_value);

    if cursor.current_inst() != Some(inst_to_replace) {
        cursor.goto_inst(inst_to_replace);
    }
    cursor.remove_inst();
}

// --- 优化模式实现 (独立) ---

/// 模式一：代数化简与恒等变换 (Algebraic Simplification & Identity Rules)
///
/// 这个函数会识别并简化那些基于数学恒等式的表达式。
/// 例如，任何数加上0都等于它本身。
fn try_algebraic_simplification(
    cursor: &mut FuncCursor,
    inst: Inst,
    inst_data: &InstructionData,
) -> CEResult<bool> {
    if let InstructionData::Binary { op, lhs, rhs } = inst_data {
        let lhs = cursor.func.dfg.resolve_aliases(*lhs);
        let rhs = cursor.func.dfg.resolve_aliases(*rhs);

        // 模式: x - x -> 0 (一个数减去自身等于零)
        if *op == BinOp::ISub && lhs == rhs {
            let zero = cursor.ins().iconst32(0);
            replace_inst_with_value(cursor, inst, zero);
            return Ok(true);
        }

        // 模式: x + 0 -> x 或 0 + x -> x (加法单位元)
        if *op == BinOp::IAdd {
            if let Some(0) = get_const_int(&cursor.func.dfg, rhs) {
                replace_inst_with_value(cursor, inst, lhs);
                return Ok(true);
            }
            if let Some(0) = get_const_int(&cursor.func.dfg, lhs) {
                replace_inst_with_value(cursor, inst, rhs);
                return Ok(true);
            }
        }

        // 模式: x * 1 -> x 或 1 * x -> x (乘法单位元)
        if *op == BinOp::IMul {
            if let Some(1) = get_const_int(&cursor.func.dfg, rhs) {
                replace_inst_with_value(cursor, inst, lhs);
                return Ok(true);
            }
            if let Some(1) = get_const_int(&cursor.func.dfg, lhs) {
                replace_inst_with_value(cursor, inst, rhs);
                return Ok(true);
            }
            // 模式: x * 0 -> 0 或 0 * x -> 0 (乘零等于零)
            if get_const_int(&cursor.func.dfg, rhs) == Some(0) {
                let zero = cursor.ins().iconst32(0);
                replace_inst_with_value(cursor, inst, zero);
                return Ok(true);
            }
            if get_const_int(&cursor.func.dfg, lhs) == Some(0) {
                let zero = cursor.ins().iconst32(0);
                replace_inst_with_value(cursor, inst, zero);
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// 模式二：常量折叠 (Constant Folding)
///
/// 这个函数会在编译时预先计算那些操作数都是常量的表达式。
/// 例如，如果代码中有 `3 + 5`，它会直接被替换为 `8`。
fn try_constant_folding(
    cursor: &mut FuncCursor,
    inst: Inst,
    inst_data: &InstructionData,
) -> CEResult<bool> {
    if let InstructionData::Binary { op, lhs, rhs } = inst_data {
        // 检查左右操作数是否都是常量
        if let (Some(l), Some(r)) = (
            get_const_int(&cursor.func.dfg, *lhs),
            get_const_int(&cursor.func.dfg, *rhs),
        ) {
            // 对两个常量操作数执行二元运算
            let result = match op {
                BinOp::IAdd => Some(l.wrapping_add(r)),
                BinOp::ISub => Some(l.wrapping_sub(r)),
                BinOp::IMul => Some(l.wrapping_mul(r)),
                BinOp::IDiv if r != 0 => Some(l.wrapping_div(r)), // 防止除零
                _ => None,
            };
            if let Some(val) = result {
                // 用计算出的新常量替换整个指令
                let new_const = cursor.ins().iconst32(val);
                replace_inst_with_value(cursor, inst, new_const);
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// 模式三：常量分支折叠 (Constant Branch Folding)
///
/// 这个函数会简化那些条件是编译时常量的分支指令。
/// 例如，`if (true) { ... } else { ... }` 会被直接替换为 `then` 分支的代码。
fn try_constant_branch_folding(
    cursor: &mut FuncCursor,
    inst: Inst,
    inst_data: &InstructionData,
) -> CEResult<bool> {
    if let InstructionData::Brif { cond, targets } = inst_data {
        let resolved_cond = cursor.func.dfg.resolve_aliases(*cond);
        if let ValueData::Const {
            c: ConstValue::Bool { val },
            ..
        } = cursor.func.dfg.valuedata(resolved_cond)
        {
            // 根据常量条件选择正确的目标块
            let target_block_call = if *val { targets[0] } else { targets[1] };
            let args_vec = cursor.func.dfg.valuevec(target_block_call.args).to_vec();

            // 移除旧的 `brif` 指令
            cursor.remove_inst();
            // 插入一个新的无条件 `jump` 指令
            cursor.ins().jump(target_block_call.block, &args_vec);
            return Ok(true);
        }
    }
    Ok(false)
}

/// 模式四：加法链强度削减 (Strength Reduction for Addition Chains)
///
/// 这个函数会识别 `x+x+...+x` 这样的长加法链，并将其替换为更高效的乘法 `x * n`。
/// 它需要预先计算值的使用计数，以确保只转换线性的、无分支的链。
fn try_strength_reduction_add_chain(
    cursor: &mut FuncCursor,
    inst: Inst,
    inst_data: &InstructionData,
    user_counts: &HashMap<Value, usize>,
) -> CEResult<bool> {
    if let InstructionData::Binary {
        op: BinOp::IAdd,
        lhs,
        rhs,
    } = inst_data
    {
        let lhs = cursor.func.dfg.resolve_aliases(*lhs);
        let rhs = cursor.func.dfg.resolve_aliases(*rhs);

        // 模式匹配：寻找 `y = x + x` 作为链的起点
        if lhs == rhs {
            if let Some((final_inst, count)) =
                find_addition_chain(cursor.func, inst, lhs, user_counts)
            {
                transform_add_chain(cursor, inst, lhs, final_inst, count)?;
                return Ok(true);
            }
        }
    }
    Ok(false)
}

//  `find_addition_chain` 辅助函数
//  将 `func: &Function` 修改为 `func: &mut Function`。
// 这是因为函数内部需要调用 `func.dfg.first_result()`，而该方法需要一个可变引用。
// 调用者 `try_strength_reduction_add_chain` 已经通过 `cursor` 拥有了可变引用，
// 我们只需将这个可变性传递进来即可。
fn find_addition_chain(
    func: &mut Function,
    start_inst: Inst,
    increment: Value,
    user_counts: &HashMap<Value, usize>,
) -> Option<(Inst, i32)> {
    let mut current_inst = start_inst;
    let mut count = 2; // `y = x + x` 相当于 `2 * x`

    loop {
        let current_result = func.dfg.first_result(current_inst);

        if user_counts.get(&current_result).copied().unwrap_or(0) != 1 {
            break;
        }

        let user_inst = find_single_user(func, current_result)?;

        if let Some(InstructionData::Binary {
            op: BinOp::IAdd,
            lhs,
            rhs,
        }) = func.dfg.insts.get(user_inst)
        {
            let lhs = func.dfg.resolve_aliases(*lhs);
            let rhs = func.dfg.resolve_aliases(*rhs);

            if (lhs == current_result && rhs == increment)
                || (rhs == current_result && lhs == increment)
            {
                current_inst = user_inst;
                count += 1;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    if count > 2 {
        Some((current_inst, count))
    } else {
        None
    }
}

//  `transform_add_chain` 辅助函数
fn transform_add_chain(
    cursor: &mut FuncCursor,
    start_inst: Inst,
    increment: Value,
    final_inst: Inst,
    count: i32,
) -> CEResult<()> {
    cursor.goto_inst(start_inst);

    let count_val = cursor.ins().iconst32(count);
    let new_result = cursor.ins().imul(increment, count_val);

    let final_result_val = cursor.func.dfg.first_result(final_inst);
    cursor
        .func
        .dfg
        .change_to_alias(final_result_val, new_result);

    let mut current = final_inst;
    loop {
        let prev_inst_val = if let Some(InstructionData::Binary { lhs, rhs, .. }) =
            cursor.func.dfg.insts.get(current)
        {
            let lhs = cursor.func.dfg.resolve_aliases(*lhs);
            let rhs = cursor.func.dfg.resolve_aliases(*rhs);
            let prev_result = if lhs == increment { rhs } else { lhs };
            if let ValueData::Inst { inst, .. } = cursor.func.dfg.valuedata(prev_result) {
                Some(*inst)
            } else {
                None
            }
        } else {
            None
        };

        cursor.goto_inst(current);
        cursor.remove_inst();

        if current == start_inst {
            break;
        }
        current = prev_inst_val.ok_or_else(|| CErr::ssa_err("Addition chain broken"))?;
    }

    Ok(())
}

//  `find_single_user` 和 `compute_user_counts`
fn find_single_user(func: &Function, val: Value) -> Option<Inst> {
    let mut user = None;
    for block in func.layout.blocks() {
        for inst in func.layout.block_insts(block) {
            if let Some(inst_data) = func.dfg.insts.get(inst) {
                for arg in inst_data.arguments(&func.dfg.value_vecs) {
                    if func.dfg.resolve_aliases(arg) == val {
                        if user.is_some() {
                            return None;
                        }
                        user = Some(inst);
                    }
                }
            }
        }
    }
    user
}

fn compute_user_counts(func: &Function) -> HashMap<Value, usize> {
    let mut user_counts = HashMap::new();
    for block in func.layout.blocks() {
        for inst in func.layout.block_insts(block) {
            if let Some(inst_data) = func.dfg.insts.get(inst) {
                for arg in inst_data.arguments(&func.dfg.value_vecs) {
                    let resolved_arg = func.dfg.resolve_aliases(arg);
                    *user_counts.entry(resolved_arg).or_insert(0) += 1;
                }
            }
        }
    }
    user_counts
}


/// 窥孔优化的主入口函数
pub fn run_peephole(func_ctx: &mut FuncContext, core_ctx: &mut CoreContext) -> CEResult<bool> {
    let mut optimizer = PeepholeOptimizer::new(func_ctx, core_ctx);
    optimizer.run()
}

/// 窥孔优化过程的结构体
struct PeepholeOptimizer<'a> {
    func_ctx: &'a mut FuncContext,
    core_ctx: &'a mut CoreContext,
}

impl<'a> PeepholeOptimizer<'a> {
    fn new(func_ctx: &'a mut FuncContext, core_ctx: &'a mut CoreContext) -> Self {
        Self { func_ctx, core_ctx }
    }

    /// 运行优化，直到达到不动点
    pub fn run(&mut self) -> CEResult<bool> {
        let mut total_changed = false;
        loop {
            let mut changed_this_iteration = false;

            
            if super::partial_eval::run_partial_eval(self.func_ctx, self.core_ctx)? {
                changed_this_iteration = true;
            }

            // 运行传统的窥孔优化
            if self.run_peephole_patterns()? {
                changed_this_iteration = true;
            }

            if changed_this_iteration {
                total_changed = true;
            } else {
                break;
            }
        }
        Ok(total_changed)
    }

    /// 运行所有基于模式匹配的窥孔优化
    fn run_peephole_patterns(&mut self) -> CEResult<bool> {
        let mut changed = false;
        let blocks: Vec<Block> = self.func_ctx.func.layout.blocks().collect();
        
        // 强度削减需要全局的用户计数
        let user_counts = compute_user_counts(&self.func_ctx.func);

        for block in blocks {
            let mut cursor = FuncCursor::new(&mut self.func_ctx.func, self.core_ctx);
            cursor.goto_top(block);

            while let Some(inst) = cursor.next_inst() {
                let inst_data = cursor.func.dfg.insts[inst];

                if try_strength_reduction_add_chain(&mut cursor, inst, &inst_data, &user_counts)? {
                    changed = true;
                    // 成功转换后，指令布局已改变，必须重新开始分析当前块
                    // 在这里我们可以跳出内层循环，让外层循环处理
                    break; 
                } else if try_algebraic_simplification(&mut cursor, inst, &inst_data)? {
                    changed = true;
                } else if try_constant_folding(&mut cursor, inst, &inst_data)? {
                    changed = true;
                } else if try_constant_branch_folding(&mut cursor, inst, &inst_data)? {
                    changed = true;
                }
            }
        }
        Ok(changed)
    }
}
