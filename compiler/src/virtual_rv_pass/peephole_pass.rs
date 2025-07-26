use crate::{
    compiler_log,
    prelude::*,
    register_alloc::{
        liveness::{
            self, LiveReg, LiveRegSet, LivenessAnalysis, get_inst_use_def, get_term_use_def,
        },
        target_info::TargetInfo,
    },
    virtual_rv::ir::{VirtRvBlock, VirtRvFunc, VirtRvInst, VirtRvTerm},
};

/// 对 Virtual RV IR 进行窥孔优化的 Pass。
///
/// 此 Pass 在 SSA IR 降低之后、寄存器分配之前运行，旨在清理
/// 降低过程中产生的局部冗余代码，例如由 Phi 节点转换而来的无用 `mv` 指令。
#[derive(derive_new::new, Debug)]
pub struct PeepholePass;

impl CompilerPass for PeepholePass {
    fn name(&self) -> &'static str {
        "peephole-optimizer"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::VirtualAsmOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "--- Running Peephole Optimizer Pass ---");

        let vr_prog = ctx.virtual_rv_prog.as_mut().ok_or_else(|| {
            CompilerError::pipeline_error("Virtual RV program not found for Peephole pass.")
        })?;

        let target = TargetInfo::new();

        for func in vr_prog.funcs.values_mut() {
            if func.blocks.is_empty() {
                continue;
            }
            let mut optimizer = FunctionPeepholeOptimizer::new(func, &target);
            optimizer.run();
        }

        compiler_log!(info, stage, "--- Finished Peephole Optimizer Pass ---");
        Ok(())
    }

    fn write_output(
        &self,
        _ctx: &CompilerContext,
        _writer: &mut dyn std::io::Write,
    ) -> CEResult<()> {
        Ok(())
    }
}

/// 封装在单个函数上执行窥孔优化的逻辑。
struct FunctionPeepholeOptimizer<'a> {
    func: &'a mut VirtRvFunc,
    target: &'a TargetInfo,
}

impl<'a> FunctionPeepholeOptimizer<'a> {
    fn new(func: &'a mut VirtRvFunc, target: &'a TargetInfo) -> Self {
        Self { func, target }
    }

    /// 运行优化，直到达到不动点（即一轮完整的优化不再产生任何改变）。
    fn run(&mut self) {
        loop {
            let mut changed_in_iteration = false;

            let liveness_info = LivenessAnalysis::compute(self.func);

            let block_labels: Vec<_> = self.func.blocks.keys().copied().collect();

            for label in block_labels {
                let block = self.func.blocks.get_mut(&label).unwrap();

                let live_out = liveness_info
                    .live_out
                    .get(&label)
                    .cloned()
                    .unwrap_or_default();

                // --- 关键修复 2：将此调用改为静态方法调用，以解决借用冲突 ---
                if Self::eliminate_redundant_moves(block, self.target, live_out) {
                    changed_in_iteration = true;
                }
            }

            if !changed_in_iteration {
                break;
            }
        }
    }

    /// --- 关键修复 1：完善副作用检查 ---
    /// 具有副作用的指令（如函数调用、内存存储）不能被当作死代码消除。
    /// 注意：`TailCall` 和 `TailCallIndirect` 是块终结符 (`VirtRvTerm`)，
    /// 而不是普通指令 (`VirtRvInst`)。此优化函数只处理 `block.insts`，
    /// 不会移除终结符，因此它们不需要在这里检查。
    fn inst_has_side_effects(inst: &VirtRvInst) -> bool {
        matches!(
            inst,
            // 所有函数调用都有副作用
            VirtRvInst::Call { .. } | VirtRvInst::CallIndirect { .. }
            // 所有内存存储都有副作用
            | VirtRvInst::Sw(..)
            | VirtRvInst::Sd(..)
            | VirtRvInst::Fsw(..)
            // 为安全起见，不移除栈分配伪指令，它对后续栈帧布局至关重要
            | VirtRvInst::StackAlloc { .. }
        )
    }

    /// 在一个基本块内执行冗余移动指令消除。
    ///
    /// 返回 `true` 如果代码被修改，否则返回 `false`。
    // --- 关键修复 2：将此方法改回静态方法（不带 &self）---
    fn eliminate_redundant_moves(
        block: &mut VirtRvBlock,
        target: &TargetInfo,
        live_out: LiveRegSet,
    ) -> bool {
        let original_inst_count = block.insts.len();

        let mut live = live_out;

        let (term_uses, term_defs) = get_term_use_def(&block.term);
        for def in term_defs {
            live.remove(def);
        }
        for r_use in term_uses {
            live.insert(r_use);
        }

        let mut new_insts = Vec::with_capacity(block.insts.len());

        for inst in block.insts.iter().rev() {
            let (uses, defs) = get_inst_use_def(inst, target);
            let mut is_dead = false;

            if defs.len() == 1 {
                let def_reg = defs[0];
                if let VirtRvInst::Mv(d, s) = inst {
                    if d == s {
                        is_dead = true;
                    }
                } else if let VirtRvInst::FmvS(d, s) = inst {
                    if d == s {
                        is_dead = true;
                    }
                }

                if !is_dead && !live.contains(def_reg) {
                    // 只有当指令没有副作用时，才能将其视为死代码。
                    if !Self::inst_has_side_effects(inst) {
                        is_dead = true;
                    }
                }
            }

            if !is_dead {
                new_insts.push(inst.clone());

                for def in defs {
                    live.remove(def);
                }
                for r_use in uses {
                    live.insert(r_use);
                }
            }
        }

        new_insts.reverse();
        block.insts = new_insts;

        block.insts.len() < original_inst_count
    }
}
