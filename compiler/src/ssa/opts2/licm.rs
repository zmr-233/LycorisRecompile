//! # 循環不變量外提
//!
//! ## 條件
//! 給定一個指令 I：
//! - 所有操作數都在循環外定義（或是循環不變的）
//! - 指令沒有副作用（memory write、IO、trap 等）
//! - 指令在循環內的所有執行路徑都會被執行（Dominate 所有 Exit）
use crate::ssa::{CoreContext, FuncContext, Loop, ir::InstructionData, ir::ValueData};
use crate::utils::error::CEResult;
use crate::{HashSet, Inst, Value};

pub fn licm(fctx: &mut FuncContext, _cctx: &mut CoreContext) -> CEResult<()> {
    eprintln!("========================LICM==========================");
    eprintln!("Running licm pass on function: `{}`", fctx.func.name);

    // Always recompute data flow information at the beginning of each iteration
    fctx.du_chain.compute(&fctx.func);
    fctx.du_chain.dump();

    let mut worklist: Vec<Loop> = fctx.loop_analysis.loops().collect();

    // Correctly sort loops from deepest to shallowest
    worklist.sort_by_key(|&lp| fctx.loop_analysis.loop_level_of_loop(lp));
    worklist.reverse();

    for lp in worklist {
        // Use bitwise OR assignment to accumulate changes from all loops
        run_licm_on_loop(lp, fctx);
        eprintln!("------------------------------------------------------");
        fctx.du_chain.compute(&fctx.func);
    }

    eprintln!("Running licm pass end");
    eprintln!("========================LICM==========================");
    Ok(())
}

pub fn run_licm_on_loop(lp: Loop, fctx: &mut FuncContext) {
    let Some(header) = fctx.loop_analysis.loop_header(lp) else {
        panic!("Header not found! Loop{lp}");
    };
    let Some(preheader) = fctx.func.layout.prev_block(header) else {
        panic!("Preheader not found! Loop{lp}, HeaderBlock: {header}");
    };

    eprintln!("======================================================");
    eprintln!("Running licm on loop{}", lp);
    eprintln!("Loop Header: bb{}", header);
    eprintln!("Loop Preheader: bb{}\n", preheader);

    // Collect all blocks that belong to this loop (ignore inner loops)
    let mut blocks_in_loop = HashSet::new();
    for block in fctx.func.layout.blocks() {
        if let Some(inner_most) = fctx.loop_analysis.innermost_loop(block) {
            if inner_most == lp {
                blocks_in_loop.insert(block);
            }
        }
    }

    // Get preheader terminator and its arguments
    let preheader_term_inst = fctx.func.layout.last_inst(preheader).unwrap();
    let preheader_term_data = fctx.func.dfg.insts.get(preheader_term_inst).unwrap();
    let preheader_args = match preheader_term_data {
        InstructionData::Jump { target } => fctx.func.dfg.value_vecs.get(target.args),
        InstructionData::Brif { targets, .. } => {
            let correct_target = if targets[0].block == header {
                &targets[0]
            } else {
                &targets[1]
            };
            fctx.func.dfg.value_vecs.get(correct_target.args)
        }
        _ => panic!("Preheader terminator is not a jump or brif instruction"),
    }
    .unwrap();

    // Initialize worklist with all instructions in the loop
    let mut worklist: Vec<Inst> = Vec::new();
    let mut in_worklist: HashSet<Inst> = HashSet::new();

    for block in &blocks_in_loop {
        let mut inst_cursor = fctx.func.layout.block_insts(*block);
        while let Some(inst) = inst_cursor.next() {
            if in_worklist.insert(inst) {
                worklist.push(inst);
            }
        }
    }

    let mut processed_insts: HashSet<Inst> = HashSet::new();

    while let Some(inst) = worklist.pop() {
        if !in_worklist.contains(&inst) {
            continue;
        }

        let idata = fctx.func.dfg.insts.get(inst).unwrap();

        if !can_move_inst(idata, lp, fctx, &processed_insts) {
            eprintln!("Inst{} can't be moved", inst);
            in_worklist.remove(&inst);
            continue;
        }

        // Build new operands
        let old_operands = fctx.func.dfg.inst_args(inst).to_vec();
        let mut new_operands = Vec::new();
        let mut can_rewrite = true;

        for operand_val in &old_operands {
            match fctx.func.dfg.valuedata(*operand_val) {
                ValueData::Const { .. } => {
                    new_operands.push(*operand_val);
                }
                ValueData::Inst { inst: src_inst, .. } => {
                    if !fctx
                        .loop_analysis
                        .is_in_loop(fctx.func.inst_block(*src_inst), lp)
                        || processed_insts.contains(src_inst)
                    {
                        new_operands.push(*operand_val);
                    } else {
                        eprintln!(
                            "Inst{} cannot be moved, operand comes from loop-variant instruction {}",
                            inst, src_inst
                        );
                        can_rewrite = false;
                        break;
                    }
                }
                ValueData::BlockParam { block, idx, .. } => {
                    if *block == header {
                        if (*idx as usize) < preheader_args.len() {
                            new_operands.push(preheader_args[*idx as usize]);
                            eprintln!(
                                "Replacing block param %bb{}.{} with value {}",
                                block, idx, preheader_args[*idx as usize]
                            );
                        } else {
                            eprintln!("Block parameter index out of bounds");
                            can_rewrite = false;
                            break;
                        }
                    } else {
                        eprintln!(
                            "Inst{} cannot be moved, operand is block param from non-header block",
                            inst
                        );
                        can_rewrite = false;
                        break;
                    }
                }
                _ => {
                    eprintln!("Inst{} cannot be moved, unsupported operand type", inst);
                    can_rewrite = false;
                    break;
                }
            }
        }

        if !can_rewrite {
            in_worklist.remove(&inst);
            continue;
        }

        // Rewrite instruction operands
        let idata_mut = fctx.func.dfg.insts.get_mut(inst).unwrap();
        match idata_mut {
            InstructionData::Binary { lhs, rhs, .. } => {
                *lhs = new_operands[0];
                *rhs = new_operands[1];
            }
            InstructionData::Unary { val, .. } => {
                *val = new_operands[0];
            }
            _ => {
                eprintln!("Unsupported instruction type for rewriting.");
                in_worklist.remove(&inst);
                continue;
            }
        }

        // Move instruction to preheader
        fctx.func.layout.remove_inst(inst);
        fctx.func.layout.insert_inst(inst, preheader_term_inst);
        processed_insts.insert(inst);

        eprintln!(
            "Moving inst{} from bb{} to bb{} (preheader)",
            inst,
            fctx.func.inst_block(inst),
            preheader
        );

        // 检查移动后指令的实际循环归属
        let new_block = fctx.func.inst_block(inst);
        let new_loop = fctx.loop_analysis.innermost_loop(new_block);
        eprintln!(
            "After move: inst{} in bb{}, loop: {:?}",
            inst, new_block, new_loop
        );

        // Add dependent instructions to worklist
        if let Some(results) = fctx.func.dfg.inst_results(inst).first() {
            if let Some(uses) = fctx.du_chain.get_du_chain(*results) {
                for use_inst in &uses.uses {
                    if in_worklist.insert(*use_inst) {
                        worklist.push(*use_inst);
                    }
                }
            }
        }

        in_worklist.remove(&inst);
        eprintln!("Inst{} moved to preheader", inst);
    }
}

fn can_move_inst(
    idata: &InstructionData,
    lp: Loop,
    fctx: &FuncContext,
    table: &HashSet<Inst>,
) -> bool {
    use InstructionData::*;

    match idata {
        Binary { lhs, rhs, .. } => {
            eprintln!("Got Binary Op");
            return is_value_static(*lhs, lp, fctx, table)
                && is_value_static(*rhs, lp, fctx, table);
        }
        Unary { val, .. } | Cast { val, .. } => {
            eprintln!("Got Unary Op or Cast");
            return is_value_static(*val, lp, fctx, table);
        }
        _ => {
            return false;
        }
    }
}

// 检查一个值是不是"好"值, 即是不是倾向于让指令外提
fn is_value_static(val: Value, lp: Loop, fctx: &FuncContext, table: &HashSet<Inst>) -> bool {
    let vdata = fctx.func.dfg.valuedata(val);

    match vdata {
        ValueData::Const { .. } => true,
        ValueData::Inst { inst, .. } => {
            if table.contains(inst) {
                // 这条指令被移动过, 那么这条指令产生的值就一定在循环外, 是好的
                eprintln!("Inst{} is moved, find a good value", inst);
                return true;
            }
            let inst_block = fctx.func.inst_block(*inst);
            let mut loop_tail = vec![];
            for bp in fctx
                .cfg
                .pred_iter(fctx.loop_analysis.loop_header(lp).unwrap())
            {
                if fctx.loop_analysis.is_in_loop(bp.block, lp) {
                    loop_tail.push(bp.block);
                }
            }

            // assert!(loop_tail.len() == 1);
            // !fctx.loop_analysis.is_in_loop(inst_block, lp)
            //     && fctx.domtree.dominates(inst_block, loop_tail[0])

            // 定义这个值的指令不在循环内, 而且支配循环尾部块
            // !fctx.loop_analysis.is_in_loop(inst_block, lp)
            //     && loop_tail
            //         .iter()
            //         .all(|tail_block| fctx.domtree.dominates(inst_block, *tail_block))

            if !fctx.loop_analysis.is_in_loop(inst_block, lp) {
                if loop_tail
                    .iter()
                    .all(|tail_block| fctx.domtree.dominates(inst_block, *tail_block))
                {
                    eprintln!("%inst{} is a good value", inst);
                    true
                } else {
                    eprintln!("%inst{} doesn't dominates tail block, bad", inst);
                    false
                }
            } else {
                eprintln!("%inst{} is in the loop, bad", inst);
                false
            }
        }

        ValueData::BlockParam { block, idx, .. } => {
            // 定义地点是块参数的value需要特殊处理
            eprintln!("Got param number {} of block{}", idx, block);

            // 获取循环头
            let Some(header) = fctx.loop_analysis.loop_header(lp) else {
                panic!("Cannot find loop header");
            };

            // 如果这个块参数不是循环头的参数，我们就不关心了，因为只有循环头的参数才会涉及到回边
            if *block != header {
                eprintln!("Not defined in header block, bad");
                return false;
            }

            // 遍历所有跳转到循环头的指令，检查对应的参数
            for pred in fctx.cfg.pred_iter(header) {
                // 获取跳转指令
                let Some(jump_inst_data) = fctx.func.dfg.insts.get(pred.inst) else {
                    eprintln!("Cannot access jump instruction data");
                    return false;
                };

                // 获取指令的参数列表
                let args = match jump_inst_data {
                    InstructionData::Jump { target } => fctx.func.dfg.value_vecs.get(target.args),
                    InstructionData::Brif { targets, .. } => {
                        // 找到正确的跳转目标
                        let correct_target = if fctx.loop_analysis.is_in_loop(targets[0].block, lp)
                        {
                            &targets[0]
                        } else {
                            &targets[1]
                        };
                        fctx.func.dfg.value_vecs.get(correct_target.args)
                    }
                    _ => continue, // 只关心跳转指令
                };

                // 如果没有参数列表或索引越界，则返回 false
                let Some(args) = args else {
                    eprintln!("The instruction has no arguments");
                    return false;
                };

                if (*idx as usize) >= args.len() {
                    eprintln!("Index out of bound, bad");
                    return false;
                }

                // 获取当前前驱块传递给块参数的那个值
                let incoming_val = args[*idx as usize];

                // 比较这个 incoming_val 是不是等于 跳转指令中相应索引处参数的 value
                // 就知道du链有没有断裂

                // 检查前驱块是否在循环内
                if fctx.loop_analysis.is_in_loop(pred.block, lp) {
                    // 这是回边情况，必须检查传入的值是否就是这个块参数本身
                    // 或者传入的值本身就是循环不变量
                    if incoming_val != val {
                        // 如果传入的值不是块参数本身
                        // 那么这个块参数就是变化的（du链断裂）
                        eprintln!("DUChain break, it is not static in this loop");
                        return false;
                    }
                } else {
                    // 这是进入循环的情况(pre-header)
                    // 我们并不关心外部的参数
                    eprintln!("Instruction not in loop{}", lp);
                    continue;
                }
            }

            // 如果所有前驱块的参数都满足上述条件，那么这个块参数就是循环不变量
            true
        }
        ValueData::Alias { original, .. } => is_value_static(*original, lp, fctx, table),
        _ => false,
    }
}
