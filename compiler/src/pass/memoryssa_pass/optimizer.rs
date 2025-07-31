use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashMap, HashSet};

/// Memory SSA 优化 Pass。
///
/// 此 Pass 利用 MemorySSAAnalysis 构建的元数据来执行内存相关的优化。
/// 主要包括：
/// - 冗余加载消除 (Redundant Load Elimination, RLE)
/// - 死存储消除 (Dead Store Elimination, DSE)
#[derive(Debug, derive_new::new)]
pub struct MemorySSAOptimizer;

impl CompilerPass for MemorySSAOptimizer {
    fn name(&self) -> &'static str {
        "memory-ssa-optimizer"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        compiler_log!(
            info,
            self.stage(),
            "--- Running Memory SSA Optimizer Pass ---"
        );
        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for Memory SSA optimizer pass.")
        })?;

        let func_refs: Vec<FnRef> = ssa_ctx.functions.keys().collect();
        for func_ref in func_refs {
            if ssa_ctx.functions[func_ref].block_list.is_empty() {
                continue;
            }
            compiler_log!(
                info,
                self.stage(),
                "Running Memory SSA Optimizer for function: '{}'",
                ssa_ctx.functions[func_ref].name
            );
            let mut walker = OptimizerWalker::new(func_ref, ssa_ctx);
            walker.run();
        }

        compiler_log!(
            info,
            self.stage(),
            "--- Finished Memory SSA Optimizer Pass ---"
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

/// 封装了单次函数优化的逻辑和状态。
struct OptimizerWalker<'a> {
    func_ref: FnRef,
    ssa_ctx: &'a mut SSAContext,
    insts_to_remove: HashSet<InstRef>,
    vals_to_replace: HashMap<InstRef, Value>,
}

impl<'a> OptimizerWalker<'a> {
    fn new(func_ref: FnRef, ssa_ctx: &'a mut SSAContext) -> Self {
        Self {
            func_ref,
            ssa_ctx,
            insts_to_remove: HashSet::new(),
            vals_to_replace: HashMap::new(),
        }
    }

    /// 运行所有优化，并应用更改。
    fn run(&mut self) {
        // 移除外部的 loop 和迭代计数器
        // let mut iteration = 1;
        // loop {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "OptimizerWalker: Starting optimization pass." // 更新日志信息
        );
        let rle_changed = self.run_rle();
        let dse_changed = self.run_dse();

        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "  - Pass results: RLE changed: {}, DSE changed: {}",
            rle_changed,
            dse_changed
        );

        if rle_changed || dse_changed {
            self.apply_changes();
            // 清理是好的，但现在不是必需的，因为 walker 的生命周期很短
            self.insts_to_remove.clear();
            self.vals_to_replace.clear();
        }
        // 移除 else 块和 break
        // }
    }

    /// 执行冗余加载消除 (RLE)。
    fn run_rle(&mut self) -> bool {
        let mut changed = false;
        let func = &self.ssa_ctx.functions[self.func_ref];

        let all_insts: Vec<InstRef> = func
            .block_list
            .iter()
            .flat_map(|br| {
                self.ssa_ctx.blocks[*br]
                    .as_basic()
                    .unwrap()
                    .inst
                    .iter()
                    .copied()
            })
            .collect();

        for inst_ref in all_insts {
            if let Instruction::Load { ptr: load_ptr, .. } = &func.instructions[inst_ref] {
                if let Some(meta) = func.memory_inst_meta.get(inst_ref) {
                    if meta.uses.is_empty() {
                        continue;
                    }
                    let use_token_ref = meta.uses[0];

                    if let Some(MemoryToken::Inst(def_inst_ref)) =
                        func.memory_tokens.get(use_token_ref)
                    {
                        if let Instruction::Store {
                            ptr: store_ptr,
                            val,
                            ..
                        } = &func.instructions[*def_inst_ref]
                        {
                            if load_ptr == store_ptr {
                                compiler_log!(
                                    info,
                                    CompilerStage::SSAOpt,
                                    "RLE: Found redundant load {:?}. It will be replaced by value from store {:?}: {:?}",
                                    inst_ref,
                                    def_inst_ref,
                                    val
                                );
                                self.vals_to_replace.insert(inst_ref, val.clone());
                                self.insts_to_remove.insert(inst_ref);
                                changed = true;
                            }
                        }
                    }
                }
            }
        }
        changed
    }

    /// 执行死存储消除 (DSE)。
    fn run_dse(&mut self) -> bool {
        // TODO: 实现死存储消除逻辑。
        // 暂时返回 false 以允许优化循环正常工作。
        false
    }

    /// 将收集到的更改应用到 IR。
    fn apply_changes(&mut self) {
        if self.vals_to_replace.is_empty() && self.insts_to_remove.is_empty() {
            return;
        }
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "OptimizerWalker: Applying changes. Replacing {} values, removing {} instructions.",
            self.vals_to_replace.len(),
            self.insts_to_remove.len()
        );

        let replacements = self.vals_to_replace.clone();
        // FIX: 克隆 block_list 以避免借用冲突
        let block_list = self.ssa_ctx.functions[self.func_ref].block_list.clone();

        // 阶段 1: 替换所有值的使用
        // 1a: 指令
        let func = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
        let inst_keys: Vec<InstRef> = func.instructions.keys().collect();
        for inst_ref in inst_keys {
            if self.insts_to_remove.contains(&inst_ref) {
                continue;
            }
            let inst = func.instructions.get_mut(inst_ref).unwrap();
            Self::replace_uses_in_inst(inst, &replacements);
        }
        // 1b: 终止符
        for &block_ref in &block_list {
            let bb = self
                .ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap();
            if let Some(term) = &mut bb.term {
                Self::replace_uses_in_control(term, &replacements);
            }
        }

        // 阶段 2: 从基本块中移除死指令
        for block_ref in block_list {
            let bb = self
                .ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap();
            bb.inst
                .retain(|inst_ref| !self.insts_to_remove.contains(inst_ref));
        }
    }

    /// 递归地查找一个值的最终替换值。
    fn find_final_replacement(val: &Value, replacements: &HashMap<InstRef, Value>) -> Value {
        if let Value::InstValue(inst_ref) = val {
            if let Some(replacement) = replacements.get(inst_ref) {
                return Self::find_final_replacement(replacement, replacements);
            }
        }
        val.clone()
    }

    /// 在指令内部替换对某个旧值的所有使用。
    fn replace_uses_in_inst(inst: &mut Instruction, replacements: &HashMap<InstRef, Value>) {
        let mut replace_in_values = |vals: &mut Values| {
            for v in &mut vals.0 {
                *v = Self::find_final_replacement(v, replacements);
            }
        };

        match inst {
            Instruction::Op { vals, .. } => replace_in_values(vals),
            Instruction::CallDirect { args, .. } => replace_in_values(args),
            Instruction::CallClosure { func, args, .. } => {
                *func = Self::find_final_replacement(func, replacements);
                replace_in_values(args);
            }
            Instruction::CallExtern { args, .. } => replace_in_values(args),
            Instruction::GetElemPtr { base, path, .. } => {
                *base = Self::find_final_replacement(base, replacements);
                for step in path {
                    if let GepStep::Index { idx, .. } | GepStep::Offset { offset: idx } = step {
                        *idx = Self::find_final_replacement(idx, replacements);
                    }
                }
            }
            Instruction::Load { ptr, .. } => {
                *ptr = Self::find_final_replacement(ptr, replacements);
            }
            Instruction::Store { ptr, val, .. } => {
                *ptr = Self::find_final_replacement(ptr, replacements);
                *val = Self::find_final_replacement(val, replacements);
            }
            _ => {}
        }
    }

    /// 在终止指令内部替换对某个旧值的所有使用。
    fn replace_uses_in_control(term: &mut Control, replacements: &HashMap<InstRef, Value>) {
        let mut replace_in_values = |vals: &mut Values| {
            for v in &mut vals.0 {
                *v = Self::find_final_replacement(v, replacements);
            }
        };

        match term {
            Control::Jump { args, .. } => replace_in_values(args),
            Control::Branch {
                cond,
                then_args,
                else_args,
                ..
            } => {
                *cond = Self::find_final_replacement(cond, replacements);
                replace_in_values(then_args);
                replace_in_values(else_args);
            }
            Control::Return { val, .. } => {
                if let Some(v) = val {
                    *v = Self::find_final_replacement(v, replacements);
                }
            }
            Control::Select { cond, .. } => {
                *cond = Self::find_final_replacement(cond, replacements);
            }
            Control::Unreachable => {}
        }
    }
}
