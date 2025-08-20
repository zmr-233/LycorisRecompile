//! 尾调用转化为循环
//!
//! 该模块实现了将尾递归调用转换为迭代循环的优化，减少栈帧开销并避免栈溢出

use crate::prelude::*;
use crate::ssa::ctx::{CoreContext, FuncContext};
use crate::ssa::cursor::{Cursor, FuncCursor};
use crate::ssa::inst_builder::InstBuilder; // 导入 InstBuilder trait
use crate::ssa::ir::*;

/// 执行尾递归消除优化
pub fn tail_elim(func_ctx: &mut FuncContext, core_ctx: &mut CoreContext) -> CEResult<bool> {
    let func_ref = core_ctx.name_ref(&func_ctx.func.name);
    let mut changed = false;

    // **修复**: 查找所有尾调用，并区分为递归调用和通用调用
    let mut tail_recursive_calls = Vec::new();
    let mut general_tail_calls = Vec::new();

    for block in func_ctx.func.layout.blocks() {
        if let Some(inst) = func_ctx.func.layout.last_inst(block) {
            if let Some(InstructionData::ReturnCall {
                func: callee_ref,
                args,
            }) = func_ctx.func.dfg.insts.get(inst)
            {
                if *callee_ref == func_ref {
                    // Case 1: 尾递归调用
                    tail_recursive_calls.push((inst, *args));
                } else {
                    // Case 2: 通用尾调用
                    // 检查返回签名是否兼容
                    if let Some(callee_ext_func) = core_ctx.ext_funcs.get(*callee_ref) {
                        if func_ctx.func.signature.returns == callee_ext_func.signature.returns {
                            general_tail_calls.push((inst, *callee_ref, *args));
                        }
                    }
                }
            }
        }
    }

    // --- 处理通用尾调用 ---
    // 必须在处理尾递归之前进行，因为它会改变块的布局
    if !general_tail_calls.is_empty() {
        changed = true;
        for (inst, callee_ref, args) in general_tail_calls {
                 let mut cursor = FuncCursor::new(&mut func_ctx.func, core_ctx).at_inst(inst);
            let args_vec = cursor.func.dfg.valuevec(args).to_vec();

            // 1. 插入一个新的 `call` 指令
            let call_inst = cursor.ins().call(callee_ref, &args_vec);
            let call_results = cursor.func.dfg.inst_results(call_inst).to_vec();

            // 2. 插入一个新的 `return` 指令
            cursor.ins().return_(&call_results);

            // 3. 移除旧的 `return_call` 指令
            cursor.goto_inst(inst);
            cursor.remove_inst();
        }
    }

    // --- 处理尾递归调用 ---
    if tail_recursive_calls.is_empty() {
        return Ok(changed);
    }

    // 1. 创建一个新的入口块 (如果需要)
    let original_entry = func_ctx.func.entry;
    let loop_header = original_entry;

    let new_entry = func_ctx.func.dfg.make_block();
    func_ctx.func.entry = new_entry;
    func_ctx.func.layout.insert_block(new_entry, loop_header);

    // 2. 为新入口块创建参数并跳转到循环头
    {
        let mut cursor = FuncCursor::new(&mut func_ctx.func, core_ctx);
        cursor.goto_bottom(new_entry);

        let sig_params = cursor.func.signature.params.clone();
        let mut new_entry_params = Vec::new();
        for ty in sig_params {
            let param = cursor.func.dfg.append_block_param(new_entry, ty);
            new_entry_params.push(param);
        }

        cursor.ins().jump(loop_header, &new_entry_params);
    }

    // 3. 将每个尾递归调用转换为跳转到循环头
    for (inst, args) in tail_recursive_calls {
        convert_tailcall_to_jump(func_ctx, inst, loop_header, args);
        changed = true;
    }

    // 4. 更新过程内分析
    func_ctx.intraproc_analyses(core_ctx)?;

    Ok(changed)
}

/// 将尾调用转换为循环跳转
fn convert_tailcall_to_jump(
    func_ctx: &mut FuncContext,
    tail_call_inst: Inst,
    loop_header: Block,
    args: ValueVec,
) {
    // 获取参数列表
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

    // 直接替换指令数据，保持指令在布局中的位置不变
    func_ctx.func.dfg.replace_inst(tail_call_inst, jump_data);
}
