use super::dominator::{DominanceFrontier, DominatorTree};
use crate::{
    compiler_log, // 导入 compiler_log 宏
    prelude::*,
    ssa::ir::{self as ssa, *},
    utils::refmap::{BlockParamRef, InstRef},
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
            if !ssa_ctx.functions[func_ref].blocks.is_empty() {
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
        let dom_tree = DominatorTree::new(&ssa_ctx.functions[func_ref]);
        Self {
            ssa_ctx,
            func_ref,
            dom_tree,
            promotable_allocs: HashMap::new(),
            block_params: HashMap::new(),
        }
    }

    // Helper to get a mutable reference to the current function
    fn func_mut(&mut self) -> &mut Function {
        &mut self.ssa_ctx.functions[self.func_ref]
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

        // 修复：遍历函数中的所有块和所有指令，而不仅仅是入口块。
        for (_block_ref, block_data) in &func.blocks {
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
        let dom_frontier = DominanceFrontier::new(self.func(), &self.dom_tree);

        // --- 性能优化：一次性找到所有变量的定义块 ---
        let mut all_defining_blocks: HashMap<InstRef, HashSet<BlockRef>> = HashMap::new();
        let func = self.func();
        for (block_ref, block_data) in &func.blocks {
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

        // --- 阶段 A: 基于支配边界的标准 Phi 插入 ---
        let mut initial_phi_blocks = HashSet::new();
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
                            // 在此块为 alloc_ref 插入一个新的块参数
                            let func = self.func_mut();
                            let block = func.blocks.get_mut(f).unwrap().as_basic_mut().unwrap();
                            let param_index = block.params.len();
                            block.params.push(alloc_ty);

                            self.block_params
                                .entry(f)
                                .or_default()
                                .insert(alloc_ref, param_index);

                            initial_phi_blocks.insert(f);

                            if !processed.contains(&f) {
                                worklist.push_back(f);
                                processed.insert(f);
                            }
                        }
                    }
                }
            }
        }

        // --- 阶段 B: Phi 传播，确保数据流出循环和分支 ---
        // 这一步是修复 BUG 的关键。
        // 我们需要确保，如果一个块有 Phi，它的后继也必须有 Phi 来接收值。
        let mut propagation_worklist: VecDeque<BlockRef> = initial_phi_blocks.into_iter().collect();
        let mut visited_for_prop = HashSet::new();

        while let Some(block_ref) = propagation_worklist.pop_front() {
            if !visited_for_prop.insert(block_ref) {
                continue;
            }

            // 获取此块中所有需要 Phi 的变量
            let phis_in_block = match self.block_params.get(&block_ref) {
                Some(params) => params.clone(),
                None => continue,
            };

            // 获取此块的所有后继
            let successors = self.func().blocks[block_ref]
                .as_basic()
                .and_then(|bb| bb.term.as_ref())
                .map_or(Vec::new(), |term| term.get_successors());

            for succ_ref in successors {
                for (&alloc_ref, _) in &phis_in_block {
                    // 如果后继块还没有为这个变量设置 Phi，就给它添加一个
                    if !self
                        .block_params
                        .get(&succ_ref)
                        .map_or(false, |p| p.contains_key(&alloc_ref))
                    {
                        let alloc_ty = self.promotable_allocs[&alloc_ref];
                        let func = self.func_mut();
                        let block = func
                            .blocks
                            .get_mut(succ_ref)
                            .unwrap()
                            .as_basic_mut()
                            .unwrap();
                        let param_index = block.params.len();
                        block.params.push(alloc_ty);

                        self.block_params
                            .entry(succ_ref)
                            .or_default()
                            .insert(alloc_ref, param_index);

                        // 将这个后继块也加入工作列表，以继续传播
                        propagation_worklist.push_back(succ_ref);
                    }
                }
            }
        }
    }

    /// 步骤 3: 遍历支配树，重命名所有对可提升变量的 Load/Store。
    fn rename_vars(&mut self) {
        let mut renaming_stack: HashMap<InstRef, Vec<Value>> = HashMap::new();
        for (alloc_ref, alloc_ty) in &self.promotable_allocs {
            // 修复：使用类型化的“未定义”值（零）代替 Value::Unit。
            // 这可以防止在处理未初始化变量读取时将 Value::Unit 泄漏到 IR 中。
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
                // 修复：Value::BlockParam 现在接受一个 usize 索引。
                let new_val = Value::BlockParam(block_ref, param_idx);
                renaming_stack.get_mut(&alloc_ref).unwrap().push(new_val);
                *pushed_counts.entry(alloc_ref).or_default() += 1;
            }
        }

        // 2. 遍历指令，替换 Load/Store
        let block = self.func().blocks[block_ref].as_basic().unwrap().clone();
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
        let current_block = self
            .func_mut()
            .blocks
            .get_mut(block_ref)
            .unwrap()
            .as_basic_mut()
            .unwrap();
        current_block.inst.retain(|inst| !dead_insts.contains(inst));

        // 3. 更新后继块的块参数
        // 为了解决借用冲突，我们先收集需要更新的信息，然后再进行修改。
        // 修复：将这里的类型从 BlockParamRef 改为 usize，以匹配 self.block_params
        let mut updates_by_block: HashMap<BlockRef, HashMap<InstRef, usize>> = HashMap::new();
        if let Some(term) = self.func().blocks[block_ref]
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
            // --- 读取阶段 ---
            // 先收集所有需要的后继块参数数量，避免在持有可变借用时进行不可变借用。
            let mut successor_param_counts: HashMap<BlockRef, usize> = HashMap::new();
            if let Some(term) = self.func().blocks[block_ref]
                .as_basic()
                .unwrap()
                .term
                .as_ref()
            {
                match term {
                    Control::Jump { target, .. } => {
                        if updates_by_block.contains_key(target) {
                            let count =
                                self.func().blocks[*target].as_basic().unwrap().params.len();
                            successor_param_counts.insert(*target, count);
                        }
                    }
                    Control::Branch {
                        then_block,
                        else_block,
                        ..
                    } => {
                        if updates_by_block.contains_key(then_block) {
                            let count = self.func().blocks[*then_block]
                                .as_basic()
                                .unwrap()
                                .params
                                .len();
                            successor_param_counts.insert(*then_block, count);
                        }
                        if updates_by_block.contains_key(else_block) {
                            let count = self.func().blocks[*else_block]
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
            // 现在可以安全地获取可变借用并执行修改。
            let term_mut = self
                .func_mut()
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
        // 克隆子节点列表以避免在迭代时可变借用 self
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

    /// 为给定类型创建一个代表“未定义”的默认值（通常是零）。
    fn get_undef_for_type(&self, ty: TypeRef) -> Value {
        let type_data = &self.ssa_ctx.types[ty];
        match type_data {
            TypeData::Int32 => Value::Int32(0),
            TypeData::UInt32 => Value::UInt32(0),
            TypeData::Float32 => Value::Float32(0.0),
            TypeData::Bool => Value::Bool(false),
            // 指针类型的 "undef" 是 null，可以用整数 0 表示。
            TypeData::Ptr { .. } => Value::Int32(0),
            // 对于其他类型，我们暂时用 Unit，但这不应该发生在可提升的变量上。
            _ => Value::Unit,
        }
    }

    // 移除旧的、低效的 find_defining_blocks 函数
    // fn find_defining_blocks(&self, alloc_ref: InstRef) -> HashSet<BlockRef> { ... }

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
        let func = self.func_mut();
        for block_data in func.blocks.values_mut() {
            if let Some(bb) = block_data.as_basic_mut() {
                for &inst_ref in &bb.inst {
                    let inst = func.instructions.get_mut(inst_ref).unwrap();
                    replace_uses_in_inst(inst, &old_val, &new_val);
                }
                if let Some(term) = &mut bb.term {
                    replace_uses_in_control(term, &old_val, &new_val);
                }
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
    // 修复：不完全重写参数列表，而是保留现有参数并追加新参数。
    // 这可以防止破坏由其他 Pass（如用于短路求值的 IR 构建器）创建的参数。

    // 1. 复制现有参数。
    let mut new_args = args.0.clone();

    // 2. 将列表大小调整为新的总参数数量，用 Unit 作为临时占位符。
    //    由于 mem2reg 添加的参数索引总是在现有参数之后，所以这能保留旧参数。
    new_args.resize(num_total_params, Value::Unit);

    // 3. 在正确的位置填入 mem2reg 管理的变量值。
    for (&alloc_ref, &param_idx) in target_params {
        // 断言确保索引不会越界。
        assert!(param_idx < new_args.len(), "参数索引越界！");

        let val = renaming_stack[&alloc_ref].last().unwrap().clone();
        new_args[param_idx] = val;
    }

    // 4. 用构建好的、包含新旧所有参数的列表替换旧列表。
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
