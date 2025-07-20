use crate::{
    compiler_log,
    prelude::*,
    register_alloc::{
        liveness::{self, LiveReg, LiveSet, get_inst_use_def, get_term_use_def},
        target_info::TargetInfo,
    },
    virtual_rv::ir::{VirtRvBlock, VirtRvFunc, VirtRvInst},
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

        // 初始化目标架构信息，用于获取指令的 use/def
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
        // 此 Pass 就地修改 IR，其结果将在下一个 Pass 的输出中可见。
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

            // 修复 1: 对整个函数进行一次完整的活跃性分析。
            let liveness_info = liveness::analyze(self.func, self.target);

            // 需要收集块标签以避免在迭代时持有对 func 的可变借用。
            let block_labels: Vec<_> = self.func.blocks.keys().copied().collect();

            let target = self.target;

            for label in block_labels {
                let block = self.func.blocks.get_mut(&label).unwrap();

                // 修复 2: 获取该块正确的 live-out 集合，如果不存在则为空集。
                let live_out = liveness_info
                    .live_out
                    .get(&label)
                    .cloned()
                    .unwrap_or_default();

                // 修复 3: 将正确的 live-out 集合传递给优化函数。
                if Self::eliminate_redundant_moves(block, target, live_out) {
                    changed_in_iteration = true;
                }
            }

            if !changed_in_iteration {
                break;
            }
        }
    }

    /// 在一个基本块内执行冗余移动指令消除。
    ///
    /// 此函数通过一次向后遍历来完成两件事：
    /// 1.  **消除身份移动**: 移除 `mv r, r` 这样的无用指令。
    /// 2.  **消除死移动**: 移除 `mv d, s`，如果 `d` 在被移除前从未被使用。
    ///
    /// 返回 `true` 如果代码被修改，否则返回 `false`。
    // 修复 4: 修改函数签名以接收正确的 live-out 集合。
    fn eliminate_redundant_moves(
        block: &mut VirtRvBlock,
        target: &TargetInfo,
        live_out: LiveSet,
    ) -> bool {
        let original_inst_count = block.insts.len();

        // 1. 从正确的块出口活跃集开始反向数据流分析。
        let mut live = live_out;

        // 2. 首先处理终结符，计算出在块中最后一条指令执行前的活跃集。
        let (term_uses, term_defs) = get_term_use_def(&block.term, target);
        live.retain(|r| !term_defs.contains(r));
        live.extend(term_uses);

        let mut new_insts = Vec::with_capacity(block.insts.len());

        // 3. 从后向前遍历指令。
        for inst in block.insts.iter().rev() {
            let (uses, defs) = get_inst_use_def(inst, target);
            let mut is_dead = false;

            // 检查指令是否是可消除的移动指令或死代码
            // (此处的逻辑比函数名"eliminate_redundant_moves"所暗示的更通用，
            // 它会消除任何定义了单个寄存器且该寄存器为死的指令)
            if let Some(def_reg) = defs.iter().next() {
                if defs.len() == 1 {
                    // 检查身份移动
                    if let VirtRvInst::Mv(d, s) = inst {
                        if d == s {
                            is_dead = true;
                        }
                    } else if let VirtRvInst::FmvD(d, s) = inst {
                        if d == s {
                            is_dead = true;
                        }
                    }

                    // 检查死代码：定义的寄存器是否在指令执行后活跃。
                    // 此时的 `live` 集合正是该指令的 live-out 集合。
                    if !live.contains(def_reg) {
                        is_dead = true;
                    }
                }
            }

            if !is_dead {
                // 4. 如果指令不是死的，保留它。
                new_insts.push(inst.clone());

                // 5. 更新 live 集合，为前一条指令计算 live-out。
                live.retain(|r| !defs.contains(r));
                live.extend(uses);
            }
            // 如果指令是死的，我们直接丢弃它，并且不更新 live 集合，
            // 因为它的 `use` 对之前的代码不再重要。
        }

        // 6. 反转新指令列表（因为我们是向后构建的）并替换旧的。
        new_insts.reverse();
        block.insts = new_insts;

        // 7. 比较指令数量以确定是否发生了改变。
        block.insts.len() < original_inst_count
    }
}
