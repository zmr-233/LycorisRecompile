//! # 循環不變量外提
//!
//! ## 條件
//! 給定一個指令 I：
//! - 所有操作數都在循環外定義（或是循環不變的）
//! - 指令沒有副作用（memory write、IO、trap 等）
//! - 指令在循環內的所有執行路徑都會被執行（Dominate 所有 Exit）
use crate::Value;
use crate::ssa::{
    CoreContext, FuncContext, FuncCursor, Loop, LoopAnalysis, cursor::Cursor, dfg::DataFlowGraph,
    ir::InstructionData, ir::ValueData, layout::Layout,
};
use crate::utils::error::CEResult;
use std::collections::HashMap;

pub fn licm(fctx: &mut FuncContext, cctx: &mut CoreContext) -> CEResult<()> {
    let loop_infos = &mut fctx.loop_analysis;
    // table records if the loop is processed
    let mut table: HashMap<_, _> = loop_infos.loops().map(|lp| (lp, false)).collect();
    let loops_to_process: Vec<Loop> = table.keys().cloned().collect();
    for lp in loops_to_process {
        process_loop_if_needed(fctx, cctx, lp, &mut table);
    }
    Ok(())
}

// for each loop in the table
// if has parent, find parrent
// if not processed then process it and its inner, mark as processed
// else skip
fn process_loop_if_needed(
    fctx: &mut FuncContext,
    cctx: &mut CoreContext,
    lp: Loop,
    table: &mut HashMap<Loop, bool>,
) {
    let la = &mut fctx.loop_analysis;
    if table[&lp] {
        return;
    }

    if let Some(parent) = la.loop_parent(lp) {
        // has parent, process it.
        process_loop_if_needed(fctx, cctx, parent, table);
    }

    // process this one
    run_licm_on_loop(lp, fctx, cctx);

    // mark as processed
    table.insert(lp, true);
}

fn run_licm_on_loop(lp: Loop, fctx: &mut FuncContext, cctx: &mut CoreContext) {
    let mut cursor = FuncCursor::new(&mut fctx.func, cctx);
    let la = &mut fctx.loop_analysis;
    while let Some(block) = cursor.next_block() {
        let mut _prev_pos;
        while let Some(inst) = {
            _prev_pos = cursor.position();
            cursor.next_inst()
        } {
            if la.is_in_loop(block, lp) {
                // process
                if let Some(idata) = cursor.func.dfg.insts.get(inst) {
                    if idata.is_terminator() {
                        continue;
                    }

                    let header = la.loop_header(lp).unwrap();
                    let layout = cursor.layout_mut();
                    if let Some(first_inst) = layout.first_inst(header) {
                        layout.remove_inst(inst);
                        layout.insert_inst(inst, first_inst);
                    } else {
                        layout.remove_inst(inst);
                        layout.append_inst(inst, header);
                    }
                }
            }
        }
    }
}

fn is_inst_invariant(
    idata: &InstructionData,
    lp: Loop,
    info: &mut LoopAnalysis,
    dfg: &DataFlowGraph,
    layout: &Layout,
) -> bool {
    use InstructionData::*;
    match idata {
        ArrayPut { .. }
        | Call { .. }
        | GlobalScalarSet { .. }
        | ReturnCall { .. }
        | Return { .. }
        | Brif { .. }
        | Jump { .. }
        | BranchTable { .. }
        | Unreachable => return false,

        ArrayGet { .. } | GlobalScalarGet { .. } | ArrayAlloc { .. } | ArraySlice { .. } => {
            return false;
        }

        Binary { lhs, rhs, .. } => {
            return is_operand_invariant(*lhs, lp, info, dfg, layout)
                && is_operand_invariant(*rhs, lp, info, dfg, layout);
        }

        Unary { val, .. } | Cast { val, .. } => {
            return is_operand_invariant(*val, lp, info, dfg, layout);
        }
    }
}

fn is_operand_invariant(
    val: Value,
    lp: Loop,
    info: &LoopAnalysis,
    dfg: &DataFlowGraph,
    layout: &Layout,
) -> bool {
    let vdata = dfg.valuedata(val);
    if vdata.is_const() {
        return true;
    }
    if let Some(block) = if let ValueData::Inst {
        ty: _,
        inst,
        idx: _,
    } = *vdata
    {
        layout.inst_block(inst)
    } else {
        None
    } {
        if info.is_in_loop(block, lp) {
            return false;
        } else {
            return true;
        }
    }
    false
}
