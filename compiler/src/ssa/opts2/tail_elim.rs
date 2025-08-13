//! 尾调用转化为循环
//!
//! 该模块实现了将尾递归调用转换为迭代循环的优化，减少栈帧开销并避免栈溢出

use crate::prelude::*;
use crate::ssa::ctx::{CoreContext, FuncContext};
use crate::ssa::ir::*;
use crate::ssa::ir_impl::InstructionMapper;
use std::collections::HashMap;

/// 执行尾递归消除优化
pub fn tail_elim(func_ctx: &mut FuncContext, core_ctx: &mut CoreContext) -> CEResult<bool> {
    // 获取函数引用
    let func_ref = core_ctx.name_ref(&func_ctx.func.name);
    let mut changed = false;

    // 查找所有尾递归调用
    let mut tail_calls = Vec::new();
    for block in func_ctx.func.layout.blocks() {
        if let Some(inst) = func_ctx.func.layout.last_inst(block) {
            if let Some(InstructionData::ReturnCall { func, args }) =
                func_ctx.func.dfg.insts.get(inst)
            {
                if *func == func_ref {
                    tail_calls.push((block, inst, *args));
                }
            }
        }
    }

    // 如果没有尾递归调用，直接返回
    if tail_calls.is_empty() {
        return Ok(false);
    }

    // 1. 确定循环头。在最优实现中，循环头就是原始的函数入口块。
    let loop_header = func_ctx.func.entry;

    // 2. 将所有尾递归调用转换为到循环头的跳转。
    //    这一步必须在值替换之前完成，因为我们需要原始的指令来找到替换目标。
    for (_block, inst, args) in &tail_calls {
        convert_tailcall_to_jump(func_ctx, *inst, loop_header, *args);
        changed = true;
    }

    // 3. 更新过程内分析。
    //    在进行任何可能影响CFG的更改后，立即更新分析结果，以确保后续操作的正确性。
    func_ctx.intraproc_analyses(core_ctx)?;

    Ok(changed)
}

/// 将尾调用指令 `ReturnCall` 替换为 `Jump` 指令。
fn convert_tailcall_to_jump(
    func_ctx: &mut FuncContext,
    tail_call_inst: Inst,
    loop_header: Block,
    args: ValueVec,
) {
    // 获取参数列表。这里我们直接复用尾调用传递的参数值列表。
    let args_vec = {
        let args_slice = func_ctx.func.dfg.valuevec(args);
        args_slice.to_vec()
    };

    // 创建到循环头的跳转指令数据
    let block_call = BlockCall::new(
        loop_header,
        args_vec.into_iter(),
        &mut func_ctx.func.dfg.value_vecs,
    );
    let jump_data = InstructionData::Jump { target: block_call };

    // 直接替换指令数据，保持指令在布局中的位置不变。
    // 这是最关键的操作，将递归调用变成了循环跳转。
    func_ctx.func.dfg.replace_inst(tail_call_inst, jump_data);
}

/// 向核心上下文注册优化通道
pub fn register_tail_elim_pass(ctx: &mut CoreContext) {
    // 可以在这里注册优化通道，如果系统支持
}
