//! 尾调用转化为循环
//!
//! 该模块实现了将尾递归调用转换为迭代循环的优化，减少栈帧开销并避免栈溢出

use crate::prelude::*;
use crate::ssa::ctx::{CoreContext, FuncContext};
use crate::ssa::cursor::{Cursor, FuncCursor};
use crate::ssa::inst_builder::InstBuilderBase;
use crate::ssa::ir::*;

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

    // 1. 创建一个新的入口块，并用它替换旧的入口块
    let original_entry = func_ctx.func.entry;
    let loop_header = original_entry; // 旧的入口块现在变成了循环头

    let new_entry = func_ctx.func.dfg.make_block();
    func_ctx.func.entry = new_entry; // 设置新的函数入口
    func_ctx.func.layout.insert_block(new_entry, loop_header); // 在循环头前插入新入口

    // 2. 为新入口块创建参数，并跳转到循环头
    {
        let mut cursor = FuncCursor::new(&mut func_ctx.func, core_ctx);
        cursor.goto_bottom(new_entry);

        let sig_params = cursor.func.signature.params.clone();
        let mut new_entry_params = Vec::new();
        for ty in sig_params {
            let param = cursor.func.dfg.append_block_param(new_entry, ty);
            new_entry_params.push(param);
        }

        // 跳转到循环头（旧入口），传递参数
        let block_call = cursor.func.dfg.block_call(loop_header, &new_entry_params);
        let jump_data = InstructionData::Jump { target: block_call };
        let (_, _) = cursor.ins().build(jump_data);
    }

    // 3. 将每个尾递归调用转换为跳转到循环头
    for (_block, inst, args) in tail_calls {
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

/// 向核心上下文注册优化通道
pub fn register_tail_elim_pass(ctx: &mut CoreContext) {
    // 可以在这里注册优化通道，如果系统支持
}
