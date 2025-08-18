//! 死存储/死代码消除 (DSE/DCE) - 过程间增强版
//!
//! 该优化会移除所有对程序最终结果没有贡献的指令和全局变量。
//!
//! 算法:
//! 采用一个三阶段的过程间不动点算法：
//! 1. **全局存活分析**: 扫描所有函数，构建一个被实际使用的全局变量集合。
//! 2. **过程内消除**: 对每个函数运行 "标记-清除" 算法。一个对全局变量的写操作，
//!    只有当该全局变量在存活集合中时，才被视为有副作用的 "活" 代码根。
//! 3. **全局变量剪枝**: 在所有函数清理完毕后，移除从未被使用的全局变量的声明。
//!
//! 整个过程会重复进行，直到程序达到不动点，确保所有死代码都被彻底清除。

use crate::prelude::*;
use crate::ssa::dfg::DataFlowGraph;
use crate::ssa::{
    ctx::{CoreContext, FuncContexts},
    function::Function,
    ir::*,
};
use std::collections::HashSet;

/// DSE/DCE 优化的主入口函数。它需要对所有函数进行分析。
pub fn run_dse(func_ctxs: &mut FuncContexts, core_ctx: &mut CoreContext) -> CEResult<bool> {
    let mut total_changed = false;
    loop {
        let mut changed_this_iteration = false;

        // --- 阶段 1: 全局存活分析 ---
        let live_globals = collect_live_globals(func_ctxs);

        // --- 阶段 2: 过程内消除 ---
        for func_ctx in func_ctxs.iter_mut() {
            let mut eliminator = IntraproceduralDce::new(&mut func_ctx.func, &live_globals);
            if eliminator.run()? {
                changed_this_iteration = true;
            }
        }

        // --- 阶段 3: 全局变量剪枝 ---
        // **修复**: `RefSparseMap` 没有 `retain` 方法。手动实现等价逻辑。
        // 1. 收集所有不再 "live" 的全局变量的 key。
        let dead_globals: Vec<Global> = core_ctx
            .globals
            .keys()
            .filter(|global_ref| !live_globals.contains(global_ref))
            .collect();

        // 2. 如果有需要移除的，就逐个移除它们。
        if !dead_globals.is_empty() {
            changed_this_iteration = true;
            for global_ref in dead_globals {
                core_ctx.globals.remove(global_ref);
            }
        }

        if changed_this_iteration {
            total_changed = true;
        } else {
            break; // 达到不动点
        }
    }
    Ok(total_changed)
}

/// 扫描所有函数，构建一个被实际使用的全局变量集合。
fn collect_live_globals(func_ctxs: &FuncContexts) -> HashSet<Global> {
    let mut live_globals = HashSet::new();
    for func_ctx in func_ctxs.iter() {
        for block in func_ctx.func.layout.blocks() {
            for inst in func_ctx.func.layout.block_insts(block) {
                let inst_data = &func_ctx.func.dfg.insts[inst];

                // 规则 1: 直接通过 `Global` 句柄引用的指令 (如 `global.addr`)
                if let InstructionData::GlobalAddr { global, .. } = inst_data {
                    live_globals.insert(*global);
                }

                // 定义一个辅助闭包，用于检查一个 Value 是否是全局符号，并将其标记为存活
                let mut mark_if_global = |val: Value| {
                    let resolved_arg = func_ctx.func.dfg.resolve_aliases(val);
                    if let ValueData::GlobalSymbol { sym, .. } =
                        func_ctx.func.dfg.valuedata(resolved_arg)
                    {
                        live_globals.insert(*sym);
                    }
                };

                // 规则 2: 通过 `Value` 作为指令的直接计算操作数 (如 `call`, `array.put` 等)
                for arg in inst_data.arguments(&func_ctx.func.dfg.value_vecs) {
                    mark_if_global(arg);
                }

                // **修复**: 规则 3: 通过 `Value` 作为传递给后继块的控制流参数
                // 这是修复问题的关键，因为它涵盖了 `jump bb_dest(@my_global_array, ...)` 这种情况。
                for dest in inst_data.branch_destination(&func_ctx.func.dfg.jump_tables) {
                    for &arg in dest.args(&func_ctx.func.dfg.value_vecs) {
                        mark_if_global(arg);
                    }
                }
            }
        }
    }
    live_globals
}

/// 单个函数内的死代码消除器
struct IntraproceduralDce<'a> {
    func: &'a mut Function,
    live_globals: &'a HashSet<Global>,
    live_insts: HashSet<Inst>,
    worklist: Vec<Inst>,
}

impl<'a> IntraproceduralDce<'a> {
    fn new(func: &'a mut Function, live_globals: &'a HashSet<Global>) -> Self {
        Self {
            func,
            live_globals,
            live_insts: HashSet::new(),
            worklist: Vec::new(),
        }
    }

    /// 在单个函数上运行优化，直到达到不动点
    fn run(&mut self) -> CEResult<bool> {
        let mut total_changed = false;
        loop {
            let changed_this_iteration = self.run_pass()?;
            if changed_this_iteration {
                total_changed = true;
            } else {
                break;
            }
        }
        Ok(total_changed)
    }

    /// 运行单次 "标记-清除" 过程
    fn run_pass(&mut self) -> CEResult<bool> {
        self.live_insts.clear();
        self.worklist.clear();
        self.find_live_root_set();
        self.propagate_liveness();
        self.sweep_dead_insts()
    }

    /// 查找所有具有副作用的指令作为 "活" 指令的根集合
    fn find_live_root_set(&mut self) {
        let mut root_insts = Vec::new();
        for block in self.func.layout.blocks() {
            for inst in self.func.layout.block_insts(block) {
                let inst_data = &self.func.dfg.insts[inst];
                if inst_has_side_effects(inst_data, &self.func.dfg, self.live_globals) {
                    root_insts.push(inst);
                }
            }
        }
        for inst in root_insts {
            self.mark_live(inst);
        }
    }

    /// 从根集合开始，通过数据流依赖关系传播 "活" 状态
    fn propagate_liveness(&mut self) {
        while let Some(inst) = self.worklist.pop() {
            let operands: Vec<Value> = {
                let inst_data = &self.func.dfg.insts[inst];
                let mut args = inst_data.arguments(&self.func.dfg.value_vecs);
                for dest in inst_data.branch_destination(&self.func.dfg.jump_tables) {
                    args.extend_from_slice(dest.args(&self.func.dfg.value_vecs));
                }
                args
            };
            for arg in operands {
                self.mark_value_live(arg);
            }
        }
    }

    /// 清除所有未被标记为 "活" 的指令
    fn sweep_dead_insts(&mut self) -> CEResult<bool> {
        let to_remove: Vec<Inst> = self
            .func
            .layout
            .blocks()
            .flat_map(|block| self.func.layout.block_insts(block))
            .filter(|inst| !self.live_insts.contains(inst))
            .collect();

        if to_remove.is_empty() {
            return Ok(false);
        }

        for inst in to_remove {
            self.func.dfg.detach_inst_results(inst);
            self.func.layout.remove_inst(inst);
        }
        Ok(true)
    }

    fn mark_live(&mut self, inst: Inst) {
        if self.live_insts.insert(inst) {
            self.worklist.push(inst);
        }
    }

    fn mark_value_live(&mut self, val: Value) {
        let defining_inst = {
            let resolved_val = self.func.dfg.resolve_aliases(val);
            if let ValueData::Inst { inst, .. } = self.func.dfg.valuedata(resolved_val) {
                Some(*inst)
            } else {
                None
            }
        };
        if let Some(inst) = defining_inst {
            self.mark_live(inst);
        }
    }
}

/// 检查指令是否具有副作用
fn inst_has_side_effects(
    inst_data: &InstructionData,
    dfg: &DataFlowGraph,
    live_globals: &HashSet<Global>,
) -> bool {
    match inst_data {
        // 纯计算指令，没有副作用
        InstructionData::Binary { .. }
        | InstructionData::Unary { .. }
        | InstructionData::Cast { .. }
        | InstructionData::Load { .. }
        | InstructionData::ArrayGet { .. }
        | InstructionData::GlobalScalarGet { .. }
        | InstructionData::StackAddr { .. }
        | InstructionData::GlobalAddr { .. }
        | InstructionData::ArraySlice { .. } => false,

        // 总是具有副作用的指令 (控制流, 外部调用, 栈分配)
        InstructionData::Call { .. }
        | InstructionData::ReturnCall { .. }
        | InstructionData::Jump { .. }
        | InstructionData::Brif { .. }
        | InstructionData::BranchTable { .. }
        | InstructionData::Return { .. }
        | InstructionData::Unreachable
        | InstructionData::ArrayAlloc { .. } => true,

        // 条件性具有副作用的存储指令
        InstructionData::Store { .. } => {
            // 对未知地址的存储过于复杂，保守地认为总是有副作用
            true
        }
        InstructionData::GlobalScalarSet { global, .. } => {
            let resolved = dfg.resolve_aliases(*global);
            if let ValueData::GlobalSymbol { sym, .. } = dfg.valuedata(resolved) {
                live_globals.contains(sym) // 只有当全局变量是 "活" 的，写操作才有意义
            } else {
                true // 对非全局符号的写入？保守处理
            }
        }
        InstructionData::ArrayPut { ptr, .. } => {
            let resolved = dfg.resolve_aliases(*ptr);
            if let ValueData::GlobalSymbol { sym, .. } = dfg.valuedata(resolved) {
                live_globals.contains(sym) // 对全局数组的写操作
            } else {
                true // 对局部数组或未知指针的写操作，在函数内是副作用
            }
        }
    }
}
