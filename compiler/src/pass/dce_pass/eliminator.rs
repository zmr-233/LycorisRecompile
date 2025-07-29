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
            // FIX: 检查 block_list 而不是 blocks
            if ssa_ctx.functions[func_ref].block_list.is_empty() {
                continue;
            }
            compiler_log!(
                info,
                self.stage(),
                "Running DCE for function: '{}'",
                ssa_ctx.functions[func_ref].name
            );
            // FIX: 传递整个上下文和函数引用
            let mut eliminator = DceEliminator::new(ssa_ctx, func_ref);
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
    // FIX: 存储对整个上下文的可变引用和当前函数的引用
    ssa_ctx: &'a mut SSAContext,
    func_ref: FnRef,
    live_insts: HashSet<InstRef>,
    worklist: VecDeque<InstRef>,
}

impl<'a> DceEliminator<'a> {
    // FIX: 更新构造函数签名
    fn new(ssa_ctx: &'a mut SSAContext, func_ref: FnRef) -> Self {
        Self {
            ssa_ctx,
            func_ref,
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
        // 优化：避免克隆终结符，直接收集使用的值
        let mut terminator_uses = Vec::new();

        // FIX: 从上下文中不可变地获取函数，并遍历其 block_list
        let func = &self.ssa_ctx.functions[self.func_ref];
        for &block_ref in &func.block_list {
            // FIX: 从全局上下文中获取块数据
            if let Some(bb) = self.ssa_ctx.blocks[block_ref].as_basic() {
                if let Some(term) = &bb.term {
                    // 直接收集使用的值，而不是克隆整个终结符
                    terminator_uses.extend(get_control_uses(term));
                }

                for &inst_ref in &bb.inst {
                    let inst = &func.instructions[inst_ref];
                    if self.is_essential(inst) {
                        compiler_log!(
                            trace,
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

        // 现在标记所有从终结符收集到的值
        for val in terminator_uses {
            self.mark_value(&val);
        }
        // 标记所有必要指令
        for inst_ref in essential_insts {
            self.add_to_worklist(inst_ref);
        }
    }

    /// **传播阶段**: 使用工作列表，从必要的指令开始，反向追溯所有为其提供输入的指令。
    fn propagate_liveness(&mut self) {
        compiler_log!(
            trace,
            CompilerStage::SSAOpt,
            "    Phase 2: Propagating liveness backwards..."
        );
        while let Some(inst_ref) = self.worklist.pop_front() {
            compiler_log!(
                trace,
                CompilerStage::SSAOpt,
                "      - Propagating from live instruction: {:?}",
                inst_ref
            );

            // 优化：避免在循环中克隆指令。
            // 1. 在一个独立的、受限的作用域中，不可变地借用 `self.func` 来获取指令的用例。
            let used_values = {
                // FIX: 从上下文中获取函数
                let func = &self.ssa_ctx.functions[self.func_ref];
                let inst = &func.instructions[inst_ref];
                get_inst_uses(inst)
            };

            // 2. 不可变借用已经释放，现在可以安全地修改工作列表。
            for val in used_values {
                self.mark_value(&val);
            }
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
        // FIX: 从函数中获取块列表，以避免借用冲突
        let block_list = self.ssa_ctx.functions[self.func_ref].block_list.clone();
        for block_ref in block_list {
            // FIX: 从全局上下文中获取可变的块
            if let Some(bb) = self
                .ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
            {
                bb.inst.retain(|inst_ref| {
                    let is_live = self.live_insts.contains(inst_ref);
                    if !is_live {
                        compiler_log!(
                            trace,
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
            trace,
            CompilerStage::SSAOpt,
            "    Finished sweeping. Removed {} dead instructions.",
            removed_count
        );
    }

    /// 将一个指令标记为存活，如果它是第一次被标记，则将其加入工作列表。
    fn add_to_worklist(&mut self, inst_ref: InstRef) {
        if self.live_insts.insert(inst_ref) {
            compiler_log!(
                trace,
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

    /// 判断一条指令是否具有不可消除的副作用。
    fn is_essential(&self, inst: &Instruction) -> bool {
        match inst {
            // 任何修改内存或有外部副作用的调用都是必要的。
            Instruction::Store { .. }
            | Instruction::CallDirect { .. }
            | Instruction::CallClosure { .. }
            | Instruction::CallExtern { .. } => true,
            _ => false,
        }
    }
}

/// 辅助函数：从指令中提取所有使用的 `Value`。
fn get_inst_uses(inst: &Instruction) -> Vec<Value> {
    let mut uses = Vec::new();
    match inst {
        Instruction::Op { vals, .. } => uses.extend_from_slice(&vals.0),
        Instruction::CallDirect { args, .. } => uses.extend_from_slice(&args.0),
        Instruction::CallClosure { func, args, .. } => {
            uses.push(func.clone());
            uses.extend_from_slice(&args.0);
        }
        Instruction::CallExtern { args, .. } => uses.extend_from_slice(&args.0),
        Instruction::GetElemPtr { base, path, .. } => {
            uses.push(base.clone());
            for step in path {
                if let GepStep::Index { idx, .. } = step {
                    uses.push(idx.clone());
                }
            }
        }
        Instruction::Load { ptr, .. } => uses.push(ptr.clone()),
        Instruction::Store { ptr, val, .. } => {
            uses.push(ptr.clone());
            uses.push(val.clone());
        }
        _ => {}
    }
    uses
}

/// 辅助函数：从终结符中提取所有使用的 `Value`。
fn get_control_uses(term: &Control) -> Vec<Value> {
    let mut uses = Vec::new();
    match term {
        Control::Jump { args, .. } => uses.extend_from_slice(&args.0),
        Control::Branch {
            cond,
            then_args,
            else_args,
            ..
        } => {
            uses.push(cond.clone());
            uses.extend_from_slice(&then_args.0);
            uses.extend_from_slice(&else_args.0);
        }
        Control::Return { val } => {
            if let Some(v) = val {
                uses.push(v.clone());
            }
        }
        _ => {}
    }
    uses
}
