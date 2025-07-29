use super::dominator::{DominanceFrontier, DominatorTree};
use crate::{
    compiler_log, // 导入 compiler_log 宏
    prelude::*,
    ssa::ir::{self as ssa, *},
    utils::refmap::InstRef, // 移除了未使用的 BlockParamRef
};
use std::collections::{HashMap, HashSet, VecDeque};

/// Mem2Reg 优化 Pass
///
/// 将栈上的局部变量（通过 Alloc/Load/Store 访问）提升到 SSA 虚拟寄存器中。
/// 这个过程遵循经典的 "Cytron et al." 算法，但适配了我们基于块参数的 IR。
///
/// 算法步骤:
/// 1. **寻找可提升的 Alloca**: 识别出那些只被 Load/Store 访问且地址未被获取的 Alloc 指令。
/// 2. **插入块参数 (Phi 节点)**: 使用支配边界 (Dominance Frontier) 为每个可提升的变量计算出
///    需要在哪些块的入口插入参数（等价于 Phi 节点）。
/// 3. **重命名变量**: 深度优先遍历支配树，用一个重命名栈来追踪每个变量的当前值。
///    - 将 `Load` 指令替换为栈顶的当前值。
///    - `Store` 指令将新值压入栈。
///    - 在跳转到后继块时，填充其块参数。
///    - 最终，移除无用的 Alloc, Load, Store 指令。
#[derive(Debug, Default, derive_new::new)]
pub struct Mem2RegPass;

impl CompilerPass for Mem2RegPass {
    fn name(&self) -> &'static str {
        "mem2reg"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        compiler_log!(
            info,
            self.stage(),
            "Running Mem2Reg Pass for all functions..."
        );
        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for mem2reg pass.")
        })?;

        // 对每个函数独立运行优化
        let func_refs: Vec<FnRef> = ssa_ctx.functions.keys().collect();
        for func_ref in func_refs {
            // FIX: 检查 block_list 而不是 blocks
            if !ssa_ctx.functions[func_ref].block_list.is_empty() {
                compiler_log!(
                    info,
                    self.stage(),
                    "Running Mem2Reg for function: '{}'",
                    ssa_ctx.functions[func_ref].name
                );
                let mut runner = Mem2RegRunner::new(ssa_ctx, func_ref);
                runner.run();
            }
        }
        compiler_log!(info, self.stage(), "Finished Mem2Reg Pass.");
        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error("No SSA Context found for writing after mem2reg.")
        })?;

        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::ssa_gen_error(format!("Failed to write SSA IR after mem2reg: {}", e))
        })
    }
}

/// Mem2Reg 算法的核心执行器。
struct Mem2RegRunner<'a> {
    ssa_ctx: &'a mut SSAContext,
    func_ref: FnRef,
    dom_tree: DominatorTree,
    // 映射: 可提升的 Alloc 指令 -> 其存储的值的类型
    promotable_allocs: HashMap<InstRef, TypeRef>,
    // 映射: 块 -> (映射: Alloc 指令 -> 该块为此 Alloc 插入的块参数的索引)
    block_params: HashMap<BlockRef, HashMap<InstRef, usize>>,
}

impl<'a> Mem2RegRunner<'a> {
    fn new(ssa_ctx: &'a mut SSAContext, func_ref: FnRef) -> Self {
        // FIX: DominatorTree::new 需要 ssa_ctx
        let dom_tree = DominatorTree::new(&ssa_ctx.functions[func_ref], ssa_ctx);
        Self {
            ssa_ctx,
            func_ref,
            dom_tree,
            promotable_allocs: HashMap::new(),
            block_params: HashMap::new(),
        }
    }

    // Helper to get an immutable reference to the current function
    fn func(&self) -> &Function {
        &self.ssa_ctx.functions[self.func_ref]
    }

    /// 执行完整的 mem2reg 流程。
    pub fn run(&mut self) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "Step 1: Finding promotable allocas..."
        );
        self.find_promotable_allocs();
        if self.promotable_allocs.is_empty() {
            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "No promotable variables found. Skipping rest of mem2reg for this function."
            );
            return;
        }
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "Found {} promotable variables.",
            self.promotable_allocs.len()
        );

        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "Step 2: Inserting block parameters (phi nodes)..."
        );
        self.insert_block_params();
        compiler_log!(info, CompilerStage::SSAOpt, "Step 3: Renaming variables...");
        self.rename_vars();
    }

    /// 步骤 1: 寻找所有可以安全提升到寄存器的 `Alloc` 指令。
    fn find_promotable_allocs(&mut self) {
        let mut promotable = Vec::new();
        let func = self.func();

        // FIX: 遍历函数的 block_list，然后从全局上下文中获取块数据
        for &block_ref in &func.block_list {
            let block_data = &self.ssa_ctx.blocks[block_ref];
            if let Some(bb) = block_data.as_basic() {
                for &inst_ref in &bb.inst {
                    // 只关心 Alloc 指令
                    if let Instruction::Alloc { ty: ptr_ty, .. } = &func.instructions[inst_ref] {
                        // 检查地址是否被获取。如果元数据不存在，为安全起见，假设地址被获取。
                        let is_address_taken = func
                            .alloc_meta
                            .get(inst_ref)
                            .map_or(true, |meta| meta.is_address_taken);

                        if !is_address_taken {
                            if let Ok(pointee_ty) = self.ssa_ctx.get_pointee_type(*ptr_ty) {
                                // 检查是否为标量类型 (非聚合)
                                if !matches!(self.ssa_ctx.types[pointee_ty], TypeData::Aggregate(_))
                                {
                                    promotable.push((inst_ref, pointee_ty));
                                }
                            }
                        }
                    }
                }
            }
        }

        for (inst_ref, pointee_ty) in promotable {
            self.promotable_allocs.insert(inst_ref, pointee_ty);
        }
    }

    /// 步骤 2: 为每个可提升的变量计算需要插入 Phi 节点的位置，并创建块参数。
    fn insert_block_params(&mut self) {
        // FIX: DominanceFrontier::new 需要 ssa_ctx
        let dom_frontier = DominanceFrontier::new(self.func(), &self.dom_tree, self.ssa_ctx);

        // --- 性能优化：一次性找到所有变量的定义块 ---
        let mut all_defining_blocks: HashMap<InstRef, HashSet<BlockRef>> = HashMap::new();
        let func = self.func();
        // FIX: 遍历 block_list
        for &block_ref in &func.block_list {
            let block_data = &self.ssa_ctx.blocks[block_ref];
            if let Some(bb) = block_data.as_basic() {
                for &inst_ref in &bb.inst {
                    if let Instruction::Store { ptr, .. } = &func.instructions[inst_ref] {
                        if let Some(alloc_ref) = self.get_alloc_ref_from_ptr(ptr) {
                            if self.promotable_allocs.contains_key(&alloc_ref) {
                                all_defining_blocks
                                    .entry(alloc_ref)
                                    .or_default()
                                    .insert(block_ref);
                            }
                        }
                    }
                }
            }
        }

        // --- 基于迭代支配边界的标准 Phi 插入 ---
        let promotable_allocs_clone = self.promotable_allocs.clone();
        for (&alloc_ref, &alloc_ty) in &promotable_allocs_clone {
            let defining_blocks = match all_defining_blocks.get(&alloc_ref) {
                Some(blocks) => blocks,
                None => continue,
            };

            if defining_blocks.is_empty() {
                continue;
            }

            let mut worklist: VecDeque<BlockRef> = defining_blocks.iter().copied().collect();
            let mut processed = HashSet::new();

            while let Some(b) = worklist.pop_front() {
                if let Some(frontier) = dom_frontier.frontiers.get(&b) {
                    for &f in frontier {
                        if !self
                            .block_params
                            .get(&f)
                            .map_or(false, |p| p.contains_key(&alloc_ref))
                        {
                            // FIX: 从全局 ssa_ctx.blocks 获取块进行修改
                            let block = self
                                .ssa_ctx
                                .blocks
                                .get_mut(f)
                                .unwrap()
                                .as_basic_mut()
                                .unwrap();
                            let param_index = block.params.len();
                            block.params.push(alloc_ty);

                            self.block_params
                                .entry(f)
                                .or_default()
                                .insert(alloc_ref, param_index);

                            if !processed.contains(&f) {
                                worklist.push_back(f);
                                processed.insert(f);
                            }
                        }
                    }
                }
            }
        }
    }

    /// 步骤 3: 遍历支配树，重命名所有对可提升变量的 Load/Store。
    fn rename_vars(&mut self) {
        let mut renaming_stack: HashMap<InstRef, Vec<Value>> = HashMap::new();
        for (alloc_ref, alloc_ty) in &self.promotable_allocs {
            let undef_val = self.get_undef_for_type(*alloc_ty);
            renaming_stack.insert(*alloc_ref, vec![undef_val]);
        }

        let entry_block = self.func().entry;
        self.rename_recursive(entry_block, &mut renaming_stack);
    }

    fn rename_recursive(
        &mut self,
        block_ref: BlockRef,
        renaming_stack: &mut HashMap<InstRef, Vec<Value>>,
    ) {
        let mut pushed_counts: HashMap<InstRef, usize> = HashMap::new();
        let mut dead_insts = HashSet::new();

        // 1. 处理块参数 (Phi 节点)
        if let Some(params_for_block) = self.block_params.get(&block_ref).cloned() {
            for (&alloc_ref, &param_idx) in &params_for_block {
                let new_val = Value::BlockParam(block_ref, param_idx);
                renaming_stack.get_mut(&alloc_ref).unwrap().push(new_val);
                *pushed_counts.entry(alloc_ref).or_default() += 1;
            }
        }

        // 2. 遍历指令，替换 Load/Store
        // FIX: 从全局 ssa_ctx.blocks 获取块
        let block = self.ssa_ctx.blocks[block_ref].as_basic().unwrap().clone();
        for &inst_ref in &block.inst {
            let inst = self.func().instructions[inst_ref].clone();
            let mut is_dead = false;

            match &inst {
                Instruction::Load { ptr, .. } => {
                    if let Some(alloc_ref) = self.get_alloc_ref_from_ptr(ptr) {
                        if self.promotable_allocs.contains_key(&alloc_ref) {
                            let current_val = renaming_stack[&alloc_ref].last().unwrap().clone();
                            self.replace_all_uses_with(inst_ref, current_val);
                            is_dead = true;
                        }
                    }
                }
                Instruction::Store { ptr, val, .. } => {
                    if let Some(alloc_ref) = self.get_alloc_ref_from_ptr(ptr) {
                        if self.promotable_allocs.contains_key(&alloc_ref) {
                            renaming_stack
                                .get_mut(&alloc_ref)
                                .unwrap()
                                .push(val.clone());
                            *pushed_counts.entry(alloc_ref).or_default() += 1;
                            is_dead = true;
                        }
                    }
                }
                Instruction::Alloc { .. } => {
                    if self.promotable_allocs.contains_key(&inst_ref) {
                        is_dead = true;
                    }
                }
                _ => {}
            }

            if is_dead {
                dead_insts.insert(inst_ref);
            }
        }

        // 从块的指令列表中移除死指令
        // FIX: 从全局 ssa_ctx.blocks 获取块
        let current_block = self
            .ssa_ctx
            .blocks
            .get_mut(block_ref)
            .unwrap()
            .as_basic_mut()
            .unwrap();
        current_block.inst.retain(|inst| !dead_insts.contains(inst));

        // 3. 更新后继块的块参数
        let mut updates_by_block: HashMap<BlockRef, HashMap<InstRef, usize>> = HashMap::new();
        // FIX: 从全局 ssa_ctx.blocks 获取块
        if let Some(term) = self.ssa_ctx.blocks[block_ref]
            .as_basic()
            .unwrap()
            .term
            .as_ref()
        {
            let successors = match term {
                Control::Jump { target, .. } => vec![*target],
                Control::Branch {
                    then_block,
                    else_block,
                    ..
                } => vec![*then_block, *else_block],
                _ => vec![],
            };

            for succ in successors {
                if let Some(target_params) = self.block_params.get(&succ) {
                    updates_by_block.insert(succ, target_params.clone());
                }
            }
        }

        if !updates_by_block.is_empty() {
            let mut successor_param_counts: HashMap<BlockRef, usize> = HashMap::new();
            // FIX: 从全局 ssa_ctx.blocks 获取块
            if let Some(term) = self.ssa_ctx.blocks[block_ref]
                .as_basic()
                .unwrap()
                .term
                .as_ref()
            {
                match term {
                    Control::Jump { target, .. } => {
                        if updates_by_block.contains_key(target) {
                            // FIX: 从全局 ssa_ctx.blocks 获取块
                            let count = self.ssa_ctx.blocks[*target]
                                .as_basic()
                                .unwrap()
                                .params
                                .len();
                            successor_param_counts.insert(*target, count);
                        }
                    }
                    Control::Branch {
                        then_block,
                        else_block,
                        ..
                    } => {
                        if updates_by_block.contains_key(then_block) {
                            // FIX: 从全局 ssa_ctx.blocks 获取块
                            let count = self.ssa_ctx.blocks[*then_block]
                                .as_basic()
                                .unwrap()
                                .params
                                .len();
                            successor_param_counts.insert(*then_block, count);
                        }
                        if updates_by_block.contains_key(else_block) {
                            // FIX: 从全局 ssa_ctx.blocks 获取块
                            let count = self.ssa_ctx.blocks[*else_block]
                                .as_basic()
                                .unwrap()
                                .params
                                .len();
                            successor_param_counts.insert(*else_block, count);
                        }
                    }
                    _ => {}
                }
            }

            // --- 写入阶段 ---
            // FIX: 从全局 ssa_ctx.blocks 获取块
            let term_mut = self
                .ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap()
                .term
                .as_mut()
                .unwrap();

            match term_mut {
                Control::Jump { target, args } => {
                    if let Some(target_params) = updates_by_block.get(target) {
                        let total_params = successor_param_counts[target];
                        fill_args(target_params, renaming_stack, args, total_params);
                    }
                }
                Control::Branch {
                    then_block,
                    then_args,
                    else_block,
                    else_args,
                    ..
                } => {
                    if let Some(target_params) = updates_by_block.get(then_block) {
                        let then_total_params = successor_param_counts[then_block];
                        fill_args(target_params, renaming_stack, then_args, then_total_params);
                    }
                    if let Some(target_params) = updates_by_block.get(else_block) {
                        let else_total_params = successor_param_counts[else_block];
                        fill_args(target_params, renaming_stack, else_args, else_total_params);
                    }
                }
                _ => {}
            }
        }

        // 4. 递归到支配树的子节点
        let children = self.dom_tree.children_of(block_ref).to_vec();
        for child_block in children {
            self.rename_recursive(child_block, renaming_stack);
        }

        // 5. 回溯：弹出在此块中压入的值
        for (alloc_ref, count) in pushed_counts {
            let stack = renaming_stack.get_mut(&alloc_ref).unwrap();
            for _ in 0..count {
                stack.pop();
            }
        }
    }

    // --- 辅助函数 ---

    fn get_undef_for_type(&self, ty: TypeRef) -> Value {
        let type_data = &self.ssa_ctx.types[ty];
        match type_data {
            TypeData::Int32 => Value::Int32(0),
            TypeData::UInt32 => Value::UInt32(0),
            TypeData::Float32 => Value::Float32(0.0),
            TypeData::Bool => Value::Bool(false),
            TypeData::Ptr { .. } => Value::Int32(0),
            _ => Value::Unit,
        }
    }

    fn get_alloc_ref_from_ptr(&self, ptr: &Value) -> Option<InstRef> {
        if let Value::InstValue(inst_ref) = ptr {
            if let Instruction::Alloc { .. } = &self.func().instructions[*inst_ref] {
                return Some(*inst_ref);
            }
        }
        None
    }

    fn replace_all_uses_with(&mut self, old_inst_ref: InstRef, new_val: Value) {
        let old_val = Value::InstValue(old_inst_ref);

        // FIX: 重写以避免借用冲突
        // 阶段 1: 更新所有指令中的 uses
        let func = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
        let inst_refs: Vec<InstRef> = func.instructions.keys().collect();
        for inst_ref in inst_refs {
            let inst = func.instructions.get_mut(inst_ref).unwrap();
            replace_uses_in_inst(inst, &old_val, &new_val);
        }

        // 阶段 2: 更新所有终止指令中的 uses
        let block_list = self.ssa_ctx.functions[self.func_ref].block_list.clone();
        for block_ref in block_list {
            let block = self
                .ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap();
            if let Some(term) = &mut block.term {
                replace_uses_in_control(term, &old_val, &new_val);
            }
        }
    }
}

/// 填充后继块的参数列表。
fn fill_args(
    target_params: &HashMap<InstRef, usize>,
    renaming_stack: &HashMap<InstRef, Vec<Value>>,
    args: &mut Values,
    num_total_params: usize,
) {
    let mut new_args = args.0.clone();
    new_args.resize(num_total_params, Value::Unit);

    for (&alloc_ref, &param_idx) in target_params {
        assert!(param_idx < new_args.len(), "参数索引越界！");
        let val = renaming_stack[&alloc_ref].last().unwrap().clone();
        new_args[param_idx] = val;
    }
    args.0 = new_args;
}

/// 在指令内部替换对某个旧值的所有使用。
fn replace_uses_in_inst(inst: &mut Instruction, old_val: &Value, new_val: &Value) {
    let mut replace_in_values = |vals: &mut Values| {
        for v in &mut vals.0 {
            if v == old_val {
                *v = new_val.clone();
            }
        }
    };

    match inst {
        Instruction::Op { vals, .. } => replace_in_values(vals),
        Instruction::CallDirect { args, .. } => replace_in_values(args),
        Instruction::CallClosure { func, args, .. } => {
            if func == old_val {
                *func = new_val.clone();
            }
            replace_in_values(args);
        }
        Instruction::CallExtern { args, .. } => replace_in_values(args),
        Instruction::GetElemPtr { base, path, .. } => {
            if base == old_val {
                *base = new_val.clone();
            }
            for step in path {
                if let GepStep::Index { idx, .. } | GepStep::Offset { offset: idx } = step {
                    if idx == old_val {
                        *idx = new_val.clone();
                    }
                }
            }
        }
        Instruction::Load { ptr, .. } => {
            if ptr == old_val {
                *ptr = new_val.clone();
            }
        }
        Instruction::Store { ptr, val, .. } => {
            if ptr == old_val {
                *ptr = new_val.clone();
            }
            if val == old_val {
                *val = new_val.clone();
            }
        }
        _ => {}
    }
}

/// 在终止指令内部替换对某个旧值的所有使用。
fn replace_uses_in_control(term: &mut Control, old_val: &Value, new_val: &Value) {
    let mut replace_in_values = |vals: &mut Values| {
        for v in &mut vals.0 {
            if v == old_val {
                *v = new_val.clone();
            }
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
            if cond == old_val {
                *cond = new_val.clone();
            }
            replace_in_values(then_args);
            replace_in_values(else_args);
        }
        Control::Return { val, .. } => {
            if let Some(v) = val {
                if v == old_val {
                    *v = new_val.clone();
                }
            }
        }
        Control::Select { cond, .. } => {
            if cond == old_val {
                *cond = new_val.clone();
            }
        }
        Control::Unreachable => {}
    }
}
