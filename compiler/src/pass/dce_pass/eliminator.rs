use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashSet, VecDeque};

/// 死代码消除 (Dead Code Elimination, DCE) Pass。
///
/// 此 Pass 负责移除所有不产生任何可观察副作用且其结果未被使用的指令。
/// 它通常在其他优化 Pass 之后运行，以清理它们可能留下的无用代码。
#[derive(Debug, derive_new::new)]
pub struct DcePass;

impl CompilerPass for DcePass {
    fn name(&self) -> &'static str {
        "dead-code-elimination"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        compiler_log!(
            info,
            self.stage(),
            "--- Running Dead Code Elimination Pass ---"
        );
        let ssa_ctx = ctx
            .ssa_context
            .as_mut()
            .ok_or_else(|| CompilerError::ssa_gen_error("SSA context not found for DCE pass."))?;

        let func_refs: Vec<FnRef> = ssa_ctx.functions.keys().collect();
        for func_ref in func_refs {
            if ssa_ctx.functions[func_ref].blocks.is_empty() {
                continue;
            }
            compiler_log!(
                info,
                self.stage(),
                "Running DCE for function: '{}'",
                ssa_ctx.functions[func_ref].name
            );
            let mut eliminator = DceEliminator::new(&mut ssa_ctx.functions[func_ref]);
            eliminator.run();
        }

        compiler_log!(
            info,
            self.stage(),
            "--- Finished Dead Code Elimination Pass ---"
        );
        Ok(())
    }

    fn write_output(
        &self,
        _ctx: &CompilerContext,
        _writer: &mut dyn std::io::Write,
    ) -> CEResult<()> {
        // 此 Pass 修改现有 IR，通常在 ssa-opt 的最后统一写入
        Ok(())
    }
}

/// 封装了在单个函数上执行 DCE 的核心逻辑和状态。
struct DceEliminator<'a> {
    func: &'a mut Function,
    live_insts: HashSet<InstRef>,
    worklist: VecDeque<InstRef>,
}

impl<'a> DceEliminator<'a> {
    fn new(func: &'a mut Function) -> Self {
        Self {
            func,
            live_insts: HashSet::new(),
            worklist: VecDeque::new(),
        }
    }

    /// 运行完整的 DCE 流程：标记 -> 传播 -> 清除。
    fn run(&mut self) {
        compiler_log!(info, CompilerStage::SSAOpt, "  DCE: Starting analysis...");
        self.mark_essential_instructions();
        self.propagate_liveness();
        self.sweep();
        compiler_log!(info, CompilerStage::SSAOpt, "  DCE: Analysis finished.");
    }

    /// **标记阶段**: 找到所有具有副作用的指令，将它们作为“存活”分析的起点。
    fn mark_essential_instructions(&mut self) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "    Phase 1: Marking essential instructions (roots of liveness)..."
        );
        let mut essential_insts = Vec::new();
        let mut terminators = Vec::new();

        for (block_ref, block) in &self.func.blocks {
            if let Some(bb) = block.as_basic() {
                if let Some(term) = &bb.term {
                    terminators.push(term.clone());
                }

                for &inst_ref in &bb.inst {
                    let inst = &self.func.instructions[inst_ref];
                    if self.is_essential(inst) {
                        compiler_log!(
                            info,
                            CompilerStage::SSAOpt,
                            "      - Found essential instruction in {:?}: {:?}",
                            block_ref,
                            inst_ref
                        );
                        essential_insts.push(inst_ref);
                    }
                }
            }
        }

        for term in terminators {
            self.mark_uses_in_control(&term);
        }
        for inst_ref in essential_insts {
            self.add_to_worklist(inst_ref);
        }
    }

    /// **传播阶段**: 使用工作列表，从必要的指令开始，反向追溯所有为其提供输入的指令。
    fn propagate_liveness(&mut self) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "    Phase 2: Propagating liveness backwards..."
        );
        while let Some(inst_ref) = self.worklist.pop_front() {
            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "      - Propagating from live instruction: {:?}",
                inst_ref
            );
            let inst = self.func.instructions[inst_ref].clone();
            self.mark_uses_in_inst(&inst);
        }
    }

    /// **清除阶段**: 遍历所有基本块，移除所有未被标记为“存活”的指令。
    fn sweep(&mut self) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "    Phase 3: Sweeping dead instructions..."
        );
        let mut removed_count = 0;
        for (block_ref, block) in self.func.blocks.iter_mut() {
            if let Some(bb) = block.as_basic_mut() {
                bb.inst.retain(|inst_ref| {
                    let is_live = self.live_insts.contains(inst_ref);
                    if !is_live {
                        compiler_log!(
                            info,
                            CompilerStage::SSAOpt,
                            "      - Removing dead instruction {:?} from block {:?}",
                            inst_ref,
                            block_ref
                        );
                        removed_count += 1;
                    }
                    is_live
                });
            }
        }
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "    Finished sweeping. Removed {} dead instructions.",
            removed_count
        );
    }

    /// 将一个指令标记为存活，如果它是第一次被标记，则将其加入工作列表。
    fn add_to_worklist(&mut self, inst_ref: InstRef) {
        if self.live_insts.insert(inst_ref) {
            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "        - Marking {:?} as live.",
                inst_ref
            );
            self.worklist.push_back(inst_ref);
        }
    }

    /// 标记一个 SSA 值。如果该值来自另一条指令，则将那条指令标记为存活。
    fn mark_value(&mut self, val: &Value) {
        if let Value::InstValue(inst_ref) = val {
            self.add_to_worklist(*inst_ref);
        }
    }

    /// 标记一个值列表中的所有值。
    fn mark_values(&mut self, vals: &Values) {
        for v in &vals.0 {
            self.mark_value(v);
        }
    }

    /// 判断一条指令是否具有不可消除的副作用。
    fn is_essential(&self, inst: &Instruction) -> bool {
        match inst {
            // 任何修改内存或有外部副作用的调用都是必要的。
            Instruction::Store { .. }
            | Instruction::CallDirect { .. }
            | Instruction::CallClosure { .. }
            | Instruction::CallExtern { .. } => true,
            // 修复：任何被标记为 volatile 的内存访问都不能被消除。
            // Instruction::Load { flags, .. } => flags.contains(LoadFlags::VOLATILE),
            // Instruction::Store { flags, .. } => flags.contains(StoreFlags::VOLATILE),
            _ => false,
        }
    }

    /// 标记一条指令的所有输入操作数。
    fn mark_uses_in_inst(&mut self, inst: &Instruction) {
        match inst {
            Instruction::Op { vals, .. } => self.mark_values(vals),
            Instruction::CallDirect { args, .. } => self.mark_values(args),
            Instruction::CallClosure { func, args, .. } => {
                self.mark_value(func);
                self.mark_values(args);
            }
            Instruction::CallExtern { args, .. } => self.mark_values(args),
            Instruction::GetElemPtr { base, path, .. } => {
                self.mark_value(base);
                for step in path {
                    if let GepStep::Index { idx, .. } = step {
                        self.mark_value(idx);
                    }
                }
            }
            Instruction::Load { ptr, .. } => self.mark_value(ptr),
            Instruction::Store { ptr, val, .. } => {
                self.mark_value(ptr);
                self.mark_value(val);
            }
            _ => {}
        }
    }

    /// 标记一条终结符指令的所有输入操作数。
    fn mark_uses_in_control(&mut self, term: &Control) {
        match term {
            Control::Jump { args, .. } => self.mark_values(args),
            Control::Branch {
                cond,
                then_args,
                else_args,
                ..
            } => {
                self.mark_value(cond);
                self.mark_values(then_args);
                self.mark_values(else_args);
            }
            Control::Return { val } => {
                if let Some(v) = val {
                    self.mark_value(v);
                }
            }
            _ => {}
        }
    }
}
