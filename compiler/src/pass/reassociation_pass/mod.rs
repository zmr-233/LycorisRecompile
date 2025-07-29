use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashSet, VecDeque};

/// 检查一个操作是否是可结合的，并且可以安全地进行重关联。
/// 注意：我们不包括逻辑与/或（LogAnd, LogOr），因为它们有短路行为。
fn is_reassociative(op: ssa::Op) -> bool {
    matches!(
        op,
        ssa::Op::AddI
            | ssa::Op::MulI
            | ssa::Op::And // Bitwise AND
            | ssa::Op::Or  // Bitwise OR
            | ssa::Op::Xor
            | ssa::Op::AddF // 浮点数加法/乘法在不严格考虑精度误差时也是可结合的
            | ssa::Op::MulF
    )
}

#[derive(Debug, Default, derive_new::new)]
pub struct ReassociationPass;

impl CompilerPass for ReassociationPass {
    fn name(&self) -> &'static str {
        "reassociation"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "Running ReassociationPass...");

        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for ReassociationPass.")
        })?;

        let mut changed = false;
        let func_refs: Vec<FnRef> = ssa_ctx.functions.keys().collect();

        for func_ref in func_refs {
            if !ssa_ctx.functions[func_ref].block_list.is_empty() {
                let mut runner = ReassociationRunner::new(ssa_ctx, func_ref);
                changed |= runner.run();
            }
        }

        compiler_log!(
            info,
            stage,
            "ReassociationPass finished. IR changed: {}",
            changed
        );
        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error(
                "No SSA Context found for writing after ReassociationPass.",
            )
        })?;
        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::pipeline_error(format!(
                "Failed to write SSA IR after ReassociationPass: {}",
                e
            ))
        })
    }
}

struct ReassociationRunner<'a> {
    ssa_ctx: &'a mut ssa::SSAContext,
    func_ref: FnRef,
}

impl<'a> ReassociationRunner<'a> {
    fn new(ssa_ctx: &'a mut ssa::SSAContext, func_ref: FnRef) -> Self {
        Self { ssa_ctx, func_ref }
    }

    fn run(&mut self) -> bool {
        let mut changed = false;
        let block_list = self.ssa_ctx.functions[self.func_ref].block_list.clone();
        for block_ref in block_list {
            changed |= self.run_on_block(block_ref);
        }
        changed
    }

    fn run_on_block(&mut self, block_ref: BlockRef) -> bool {
        let mut changed = false;
        let mut final_insts = Vec::new();
        let mut rewritten_insts = HashSet::new();

        let original_insts = self.ssa_ctx.blocks[block_ref]
            .as_basic()
            .unwrap()
            .inst
            .clone();

        // 关键修复：反向迭代指令，确保先处理表达式树的根。
        for &inst_ref in original_insts.iter().rev() {
            if rewritten_insts.contains(&inst_ref) {
                continue;
            }

            let inst = self.ssa_ctx.functions[self.func_ref].instructions[inst_ref].clone();

            if let Instruction::Op { op, ty, .. } = &inst {
                if is_reassociative(*op) {
                    let mut leaves = Vec::new();
                    self.flatten_chain(&Value::InstValue(inst_ref), *op, &mut leaves);

                    if leaves.len() > 2 {
                        changed = true;
                        compiler_log!(
                            debug,
                            CompilerStage::SSAOpt,
                            "Reassociating chain at {:?} with {} leaves",
                            inst_ref,
                            leaves.len()
                        );

                        self.mark_chain_rewritten(
                            &Value::InstValue(inst_ref),
                            *op,
                            &mut rewritten_insts,
                        );

                        let mut new_chain_insts = Vec::new();
                        let new_root =
                            self.build_balanced_tree(&leaves, *op, *ty, &mut new_chain_insts);
                        self.replace_all_uses_with(inst_ref, new_root);

                        // 将新生成的指令列表前置插入，以保持正确的顺序。
                        final_insts.splice(0..0, new_chain_insts);

                        continue;
                    }
                }
            }
            // 如果指令未被重关联，则将其前置插入到新列表中。
            final_insts.insert(0, inst_ref);
        }

        if changed {
            let block = self
                .ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap();
            block.inst = final_insts;
            // 注意：旧的指令现在是死代码。需要一个后续的 DCE Pass 来清理它们。
        }

        changed
    }

    /// 递归地将一个可结合操作链扁平化为操作数叶子节点列表。
    /// FIX: 只有当一个中间指令只有一个使用者时，才将其吸收到链中。
    fn flatten_chain(&self, val: &Value, op: ssa::Op, leaves: &mut Vec<Value>) {
        if let Value::InstValue(inst_ref) = val {
            let func = &self.ssa_ctx.functions[self.func_ref];
            if let Some(Instruction::Op {
                op: inst_op, vals, ..
            }) = func.instructions.get(*inst_ref)
            {
                // 检查操作码是否匹配，并且此中间指令是否只有一个使用者。
                if *inst_op == op && self.get_use_count(val) == 1 {
                    self.flatten_chain(&vals.0[0], op, leaves);
                    self.flatten_chain(&vals.0[1], op, leaves);
                    return;
                }
            }
        }
        leaves.push(val.clone());
    }

    /// 标记整个指令链为已重写，以避免重复处理。
    fn mark_chain_rewritten(&self, val: &Value, op: ssa::Op, rewritten: &mut HashSet<InstRef>) {
        if let Value::InstValue(inst_ref) = val {
            if rewritten.contains(inst_ref) {
                return;
            }

            let func = &self.ssa_ctx.functions[self.func_ref];
            if let Some(Instruction::Op {
                op: inst_op, vals, ..
            }) = func.instructions.get(*inst_ref)
            {
                if *inst_op == op && self.get_use_count(val) == 1 {
                    rewritten.insert(*inst_ref);
                    self.mark_chain_rewritten(&vals.0[0], op, rewritten);
                    self.mark_chain_rewritten(&vals.0[1], op, rewritten);
                }
            }
        }
    }

    /// 从叶子节点列表构建一个平衡的计算树。
    fn build_balanced_tree(
        &mut self,
        leaves: &[Value],
        op: ssa::Op,
        ty: TypeRef,
        new_insts: &mut Vec<InstRef>,
    ) -> Value {
        let mut queue: VecDeque<Value> = leaves.iter().cloned().collect();
        while queue.len() > 1 {
            let lhs = queue.pop_front().unwrap();
            let rhs = queue.pop_front().unwrap();

            let new_op_inst = Instruction::Op {
                ty,
                op,
                vals: Values(vec![lhs, rhs]),
            };

            let func = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
            let new_inst_ref = func.instructions.insert(new_op_inst);
            new_insts.push(new_inst_ref);

            queue.push_back(Value::InstValue(new_inst_ref));
        }
        queue.pop_front().unwrap()
    }

    /// 计算一个值的用户数量。
    /// 注意：这是一个昂贵的操作。在更成熟的编译器中，这会由预先计算的 use-def 链提供。
    fn get_use_count(&self, val: &Value) -> usize {
        let mut count = 0;
        let func = &self.ssa_ctx.functions[self.func_ref];

        // 检查指令中的使用
        for instruction in func.instructions.values() {
            count += crate::pass::CSE_pass::cse::count_uses_in_inst(instruction, val);
        }

        // 检查所有块的终止指令中的使用
        for &block_ref in &func.block_list {
            let block = self.ssa_ctx.blocks[block_ref].as_basic().unwrap();
            if let Some(term) = &block.term {
                count += crate::pass::CSE_pass::cse::count_uses_in_control(term, val);
            }
        }
        count
    }

    /// 替换一个指令的所有使用。
    fn replace_all_uses_with(&mut self, old_inst_ref: InstRef, new_val: Value) {
        let old_val = Value::InstValue(old_inst_ref);
        let func = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
        let inst_refs: Vec<InstRef> = func.instructions.keys().collect();
        for inst_ref in inst_refs {
            if let Some(inst) = func.instructions.get_mut(inst_ref) {
                crate::pass::CSE_pass::cse::replace_uses_in_inst(inst, &old_val, &new_val);
            }
        }

        let block_list = func.block_list.clone();
        for block_ref in block_list {
            let block = self
                .ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap();
            if let Some(term) = &mut block.term {
                crate::pass::CSE_pass::cse::replace_uses_in_control(term, &old_val, &new_val);
            }
        }
    }
}
