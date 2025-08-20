//! 尾调用格式化优化
//!
//! 将形如 `call @func(...); return <call_result>;` 的模式转换为 `return_call @func(...);`
//! 这种优化不仅使代码更简洁，还可以使后端生成更高效的代码（避免函数调用帧的创建和销毁）

use crate::ssa::ctx::{CoreContext, FuncContext};
use crate::ssa::cursor::FuncCursor;
use crate::ssa::dfg::DataFlowGraph;
use crate::ssa::inst_builder::InstBuilderBase;
use crate::ssa::{Cursor, ir::*};
use crate::{prelude::*, ssa_log}; // 添加这一行导入InstBuilderBase

/// 尾调用格式化优化入口函数
pub fn tail_call_formatter(func_ctx: &mut FuncContext, core_ctx: &mut CoreContext) -> bool {
    // 记录是否进行了任何变更
    let mut changed = false;

    // 获取函数中所有可能进行尾调用优化的块
    let blocks_to_process: Vec<Block> = func_ctx.func.layout.blocks().collect();

    // 遍历每个块进行检查和优化
    for block in blocks_to_process {
        // 检查块是否符合尾调用模式
        if let Some((call_inst, return_inst)) = find_tail_call_pattern(func_ctx, block) {
            // 进行尾调用优化转换
            rewrite_as_tail_call(func_ctx, core_ctx, call_inst, return_inst);
            changed = true;

            ssa_log!(
                trace,
                "Tail Call Format: Transformed call + return in block {:?} to return_call",
                block
            );
        }
    }

    changed
}

/// 查找块中的尾调用模式：call 指令后紧跟 return 指令，且 return 返回的正是 call 的结果
fn find_tail_call_pattern(func_ctx: &FuncContext, block: Block) -> Option<(Inst, Inst)> {
    // 获取块的最后一条指令
    let last_inst = func_ctx.func.layout.last_inst(block)?;

    // 检查最后一条指令是否为 return
    if !is_return_inst(&func_ctx.func.dfg, last_inst) {
        return None;
    }

    // 获取 return 前面的指令（可能的 call）
    let prev_inst = func_ctx.func.layout.prev_inst(last_inst)?;

    // 检查前一条指令是否为 call
    if !is_call_inst(&func_ctx.func.dfg, prev_inst) {
        return None;
    }

    // 检查 return 是否返回的是 call 的结果
    if !is_returning_call_result(&func_ctx.func.dfg, last_inst, prev_inst) {
        return None;
    }

    Some((prev_inst, last_inst))
}

/// 将尾调用模式重写为单个 return_call 指令
fn rewrite_as_tail_call(
    func_ctx: &mut FuncContext,
    core_ctx: &mut CoreContext,
    call_inst: Inst,
    return_inst: Inst,
) {
    // 提取 call 指令的函数引用和参数
    let (func, args) = {
        match func_ctx.func.dfg.insts[call_inst] {
            InstructionData::Call { func, args } => (func, args),
            _ => unreachable!("Expected Call instruction"),
        }
    };

    // 创建 ReturnCall 指令数据
    let return_call_data = InstructionData::ReturnCall { func, args };

    // 直接替换指令数据，不改变布局
    func_ctx.func.dfg.replace_inst(call_inst, return_call_data);

    // 创建一个 FuncCursor 来操作指令
    let mut cursor = FuncCursor::new(&mut func_ctx.func, core_ctx);

    // 移除 return 指令，因为已经被 return_call 替代
    cursor.goto_inst(return_inst);
    cursor.remove_inst();
}

/// 检查指令是否为 return 指令
fn is_return_inst(dfg: &DataFlowGraph, inst: Inst) -> bool {
    matches!(dfg.insts[inst], InstructionData::Return { .. })
}

/// 检查指令是否为 call 指令
fn is_call_inst(dfg: &DataFlowGraph, inst: Inst) -> bool {
    matches!(dfg.insts[inst], InstructionData::Call { .. })
}

/// 检查 return 指令是否返回的是指定 call 指令的结果
fn is_returning_call_result(dfg: &DataFlowGraph, return_inst: Inst, call_inst: Inst) -> bool {
    if let InstructionData::Return { returns } = dfg.insts[return_inst] {
        // 获取 return 的参数值
        let return_values = dfg.valuevec(returns);

        // 只处理返回单个值的情况
        if return_values.len() != 1 {
            return false;
        }

        // 获取 call 指令的结果
        let call_results = dfg.inst_results(call_inst);

        // 对返回值进行别名解析，确保它实际上是 call 的结果
        let resolved_return = dfg.resolve_aliases(return_values[0]);

        // 检查 return 参数是否为 call 的第一个结果
        !call_results.is_empty() && dfg.resolve_aliases(call_results[0]) == resolved_return
    } else {
        false
    }
}
