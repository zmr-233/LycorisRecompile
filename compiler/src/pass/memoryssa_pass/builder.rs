use crate::{
    compiler_log,
    pass::mem2reg_pass::dominator::{DominanceFrontier, DominatorTree},
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashMap, HashSet, VecDeque};

/// Memory SSA 构建器。
///
/// 负责在一个函数上构建完整的 Memory SSA 结构。它将填充 Function 结构中的
/// `memory_inst_meta`, `memory_block_meta`, 和 `memory_tokens` 字段。
pub struct MemorySSABuilder<'a> {
    // FIX: 持有对整个上下文的可变引用和当前函数的引用
    ssa_ctx: &'a mut SSAContext,
    func_ref: FnRef,
    dom_tree: &'a DominatorTree,
}

/// Memory SSA 重命名过程中的状态。
///
/// 这个结构体被独立出来，以简化 `rename_walker` 的递归调用和生命周期管理。
struct Renamer<'a> {
    // FIX: Renamer 也需要访问 ssa_ctx
    ssa_ctx: &'a mut SSAContext,
    func_ref: FnRef,
    dom_tree: &'a DominatorTree,
    /// 映射：别名集 -> 该别名集的当前内存状态栈。
    renaming_stacks: HashMap<AliasSetId, Vec<MTRef>>,
}

// --- 核心修复：将递归转换为迭代 ---
/// 用于迭代遍历支配树的动作。
enum WalkerAction {
    Enter, // 第一次访问块（前序）
    Exit,  // 第二次访问块（后序）
}

impl<'a> MemorySSABuilder<'a> {
    // FIX: 更新构造函数签名
    pub fn new(ssa_ctx: &'a mut SSAContext, func_ref: FnRef, dom_tree: &'a DominatorTree) -> Self {
        Self {
            ssa_ctx,
            func_ref,
            dom_tree,
        }
    }

    /// 运行完整的 Memory SSA 构建流程。
    pub fn run(&mut self) {
        let func = &self.ssa_ctx.functions[self.func_ref];
        if func.alias_sets.is_empty() {
            return; // 没有内存访问，无需构建
        }

        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "MemorySSABuilder: Starting for function '{}'.",
            func.name
        );

        // 1. 插入内存 Phi 节点
        self.insert_phis();

        // 2. 重命名内存状态
        self.rename();

        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "MemorySSABuilder: Finished for function '{}'.",
            self.ssa_ctx.functions[self.func_ref].name
        );
    }

    /// 步骤 1: 为每个别名集在需要的地方插入内存 Phi 节点。
    fn insert_phis(&mut self) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "  - Phase 1: Inserting PHIs..."
        );
        let func = &self.ssa_ctx.functions[self.func_ref];
        let mut inst_to_block = HashMap::new();
        // FIX: 遍历 block_list
        for &block_ref in &func.block_list {
            // FIX: 从全局 ssa_ctx.blocks 获取块
            if let Some(bb) = self.ssa_ctx.blocks[block_ref].as_basic() {
                for &inst_ref in &bb.inst {
                    inst_to_block.insert(inst_ref, block_ref);
                }
            }
        }

        // FIX: 传递 ssa_ctx
        let dom_frontier = DominanceFrontier::new(func, self.dom_tree, self.ssa_ctx);

        let alias_sets = func.alias_sets.clone();
        for (&alias_set_id, insts_in_set) in &alias_sets {
            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "    - Processing Alias Set {:?}",
                alias_set_id
            );
            let mut defining_blocks = HashSet::new();
            for &inst_ref in insts_in_set {
                let inst = &self.ssa_ctx.functions[self.func_ref].instructions[inst_ref];
                // FIX: Inlined logic to avoid method borrowing issues.
                if matches!(
                    inst,
                    Instruction::Store { .. }
                        | Instruction::CallDirect { .. }
                        | Instruction::CallClosure { .. }
                        | Instruction::CallExtern { .. }
                ) {
                    let block = *inst_to_block
                        .get(&inst_ref)
                        .expect("Instruction must be in a block");
                    defining_blocks.insert(block);
                }
            }

            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "      - Defining blocks: {:?}",
                defining_blocks
            );

            if defining_blocks.is_empty() {
                continue;
            }

            let mut phi_blocks = HashSet::new();
            let mut worklist: VecDeque<BlockRef> = defining_blocks.into_iter().collect();

            while let Some(b) = worklist.pop_front() {
                if let Some(frontier) = dom_frontier.frontiers.get(&b) {
                    for &f in frontier {
                        if phi_blocks.insert(f) {
                            worklist.push_back(f);
                        }
                    }
                }
            }

            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "      - Dominance frontier requires PHIs in blocks: {:?}",
                phi_blocks
            );

            let func = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
            for block_ref in phi_blocks {
                let temp_token = MemoryToken::BlockParam {
                    block: block_ref,
                    id: MTRef::default(),
                    uses: Vec::new(),
                };
                let mt_ref = func.memory_tokens.insert(temp_token);

                compiler_log!(
                    info,
                    CompilerStage::SSAOpt,
                    "        - Created Memory PHI {:?} in block {:?}",
                    mt_ref,
                    block_ref
                );

                if let MemoryToken::BlockParam { id, .. } = &mut func.memory_tokens[mt_ref] {
                    *id = mt_ref;
                }

                func.memory_block_meta
                    .entry(block_ref)
                    .unwrap()
                    .or_insert_with(MemoryBlockMeta::default)
                    .memory_params
                    .insert(alias_set_id, mt_ref);
            }
        }
    }

    /// 步骤 2: 遍历支配树，重命名所有内存状态。
    fn rename(&mut self) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "  - Phase 2: Renaming memory states (iterative)..."
        );
        let entry_block = self.ssa_ctx.functions[self.func_ref].entry;
        let mut renamer = Renamer::new(self.ssa_ctx, self.func_ref, self.dom_tree);

        // --- 核心修复：使用迭代式 walker ---
        renamer.rename_walker_iterative(entry_block);
    }
}

impl<'a> Renamer<'a> {
    fn new(ssa_ctx: &'a mut SSAContext, func_ref: FnRef, dom_tree: &'a DominatorTree) -> Self {
        let func = &ssa_ctx.functions[func_ref];
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "    - Initializing renamer. Creating Entry tokens for {} alias sets.",
            func.alias_sets.len()
        );
        let mut renaming_stacks = HashMap::new();
        let alias_set_keys: Vec<AliasSetId> = func.alias_sets.keys().cloned().collect();

        // Need mutable access to func here, so get it from ssa_ctx
        let func_mut = ssa_ctx.functions.get_mut(func_ref).unwrap();
        for alias_set_id in alias_set_keys {
            let entry_token = MemoryToken::Entry(func_ref);
            let mt_ref = func_mut.memory_tokens.insert(entry_token);
            renaming_stacks.insert(alias_set_id, vec![mt_ref]);
        }

        Self {
            ssa_ctx,
            func_ref,
            dom_tree,
            renaming_stacks,
        }
    }

    /// 迭代地遍历支配树并重命名内存状态，以避免栈溢出。
    fn rename_walker_iterative(&mut self, entry_block: BlockRef) {
        let mut worklist = vec![(entry_block, WalkerAction::Enter)];
        let mut all_pushed_counts: HashMap<BlockRef, HashMap<AliasSetId, usize>> = HashMap::new();

        while let Some((block_ref, action)) = worklist.pop() {
            match action {
                WalkerAction::Enter => {
                    compiler_log!(
                        info,
                        CompilerStage::SSAOpt,
                        "    - Renaming in block {:?} (Enter)",
                        block_ref
                    );
                    let mut pushed_counts: HashMap<AliasSetId, usize> = HashMap::new();

                    let memory_params = self.ssa_ctx.functions[self.func_ref]
                        .memory_block_meta
                        .get(block_ref)
                        .map(|meta| meta.memory_params.clone())
                        .unwrap_or_default();

                    for (alias_set_id, mt_ref) in memory_params {
                        self.renaming_stacks
                            .get_mut(&alias_set_id)
                            .unwrap()
                            .push(mt_ref);
                        *pushed_counts.entry(alias_set_id).or_default() += 1;
                    }

                    let inst_refs = self.ssa_ctx.blocks[block_ref]
                        .as_basic()
                        .unwrap()
                        .inst
                        .clone();

                    for inst_ref in inst_refs {
                        if let Some(alias_set_id) = self.get_alias_set_for_inst(inst_ref) {
                            let inst = self.ssa_ctx.functions[self.func_ref].instructions[inst_ref]
                                .clone();
                            let mut meta = MemoryInstMeta::default();
                            meta.alias_set = Some(alias_set_id);

                            if self.is_memory_use(&inst) {
                                let current_token =
                                    *self.renaming_stacks[&alias_set_id].last().unwrap();
                                meta.uses.push(current_token);
                            }

                            let is_def = self.is_memory_def(&inst);
                            let func = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
                            if is_def {
                                meta.may_modify_memory = true;
                                let new_token = MemoryToken::Inst(inst_ref);
                                let new_mt_ref = func.memory_tokens.insert(new_token);
                                meta.def = Some(new_mt_ref);
                                self.renaming_stacks
                                    .get_mut(&alias_set_id)
                                    .unwrap()
                                    .push(new_mt_ref);
                                *pushed_counts.entry(alias_set_id).or_default() += 1;
                            }
                            func.memory_inst_meta.insert(inst_ref, meta);
                        }
                    }

                    let term = self.ssa_ctx.blocks[block_ref]
                        .as_basic()
                        .unwrap()
                        .term
                        .clone();
                                 if let Some(term) = term {
                        let successors = get_successors(&term);
                        for succ_ref in successors {
                            // --- 核心修复：避免同时持有不可变和可变借用 ---
                            // 1. 克隆需要的数据，而不是持有对整个 func 的不可变引用。
                            let succ_meta_clone = self.ssa_ctx.functions[self.func_ref]
                                .memory_block_meta
                                .get(succ_ref)
                                .cloned();

                            if let Some(succ_meta) = succ_meta_clone {
                                for (alias_set_id, phi_mt_ref) in &succ_meta.memory_params {
                                    let incoming_token =
                                        *self.renaming_stacks[alias_set_id].last().unwrap();
                                    
                                    // 2. 现在可以安全地获取可变借用，因为没有活跃的不可变借用。
                                    let func_mut =
                                        self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
                                    if let Some(MemoryToken::BlockParam { uses, .. }) =
                                        func_mut.memory_tokens.get_mut(*phi_mt_ref)
                                    {
                                        uses.push(incoming_token);
                                    }
                                }
                            }
                        }
                    }

                            all_pushed_counts.insert(block_ref, pushed_counts);
                    worklist.push((block_ref, WalkerAction::Exit));

                    // FIX: Call .into_iter() to convert the slice to an iterator before calling .cloned()
                    let children: Vec<BlockRef> = self
                        .dom_tree
                        .children_of(block_ref)
                        .into_iter()
                        .cloned()
                        .collect();
                    for &child_block in children.iter().rev() {
                        worklist.push((child_block, WalkerAction::Enter));
                    }
                }
                WalkerAction::Exit => {
                    let pushed_counts = all_pushed_counts.remove(&block_ref).unwrap();
                    let total_pops: usize = pushed_counts.values().sum();
                    if total_pops > 0 {
                        compiler_log!(
                            info,
                            CompilerStage::SSAOpt,
                            "    - Finished block {:?}, popping {} stack values. (Exit)",
                            block_ref,
                            total_pops
                        );
                    }
                    for (alias_set_id, count) in pushed_counts {
                        let stack = self.renaming_stacks.get_mut(&alias_set_id).unwrap();
                        for _ in 0..count {
                            stack.pop();
                        }
                    }
                }
            }
        }
    }

    /// 递归地遍历支配树并重命名内存状态。
    /// THIS FUNCTION IS NOW DEPRECATED AND REPLACED BY `rename_walker_iterative`
    #[allow(dead_code)]
    fn rename_walker(&mut self, block_ref: BlockRef) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "    - Renaming in block {:?}",
            block_ref
        );
        let mut pushed_counts: HashMap<AliasSetId, usize> = HashMap::new();

        let memory_params = self.ssa_ctx.functions[self.func_ref]
            .memory_block_meta
            .get(block_ref)
            .map(|meta| meta.memory_params.clone())
            .unwrap_or_default();

        for (alias_set_id, mt_ref) in memory_params {
            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "      - Pushing PHI {:?} for alias set {:?} onto stack.",
                mt_ref,
                alias_set_id
            );
            self.renaming_stacks
                .get_mut(&alias_set_id)
                .unwrap()
                .push(mt_ref);
            *pushed_counts.entry(alias_set_id).or_default() += 1;
        }

        // FIX: 从全局 ssa_ctx.blocks 获取块
        let inst_refs = self.ssa_ctx.blocks[block_ref]
            .as_basic()
            .unwrap()
            .inst
            .clone();

        for inst_ref in inst_refs {
            if let Some(alias_set_id) = self.get_alias_set_for_inst(inst_ref) {
                // FIX: 克隆指令以解决借用冲突。
                let inst = self.ssa_ctx.functions[self.func_ref].instructions[inst_ref].clone();

                let mut meta = MemoryInstMeta::default();
                meta.alias_set = Some(alias_set_id);

                if self.is_memory_use(&inst) {
                    let current_token = *self.renaming_stacks[&alias_set_id].last().unwrap();
                    compiler_log!(
                        info,
                        CompilerStage::SSAOpt,
                        "      - Inst {:?} uses memory state {:?} from alias set {:?}",
                        inst_ref,
                        current_token,
                        alias_set_id
                    );
                    meta.uses.push(current_token);
                }

                // FIX: 先调用 is_memory_def，再获取可变借用，以解决借用冲突。
                let is_def = self.is_memory_def(&inst);

                let func = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
                if is_def {
                    meta.may_modify_memory = true;
                    let new_token = MemoryToken::Inst(inst_ref);
                    let new_mt_ref = func.memory_tokens.insert(new_token);
                    compiler_log!(
                        info,
                        CompilerStage::SSAOpt,
                        "      - Inst {:?} defines new memory state {:?} for alias set {:?}",
                        inst_ref,
                        new_mt_ref,
                        alias_set_id
                    );
                    meta.def = Some(new_mt_ref);

                    self.renaming_stacks
                        .get_mut(&alias_set_id)
                        .unwrap()
                        .push(new_mt_ref);
                    *pushed_counts.entry(alias_set_id).or_default() += 1;
                }
                func.memory_inst_meta.insert(inst_ref, meta);
            }
        }

        // FIX: 从全局 ssa_ctx.blocks 获取块
        let term = self.ssa_ctx.blocks[block_ref]
            .as_basic()
            .unwrap()
            .term
            .clone();
        if let Some(term) = term {
            let successors = get_successors(&term);
            for succ_ref in successors {
                let func = &self.ssa_ctx.functions[self.func_ref];
                let succ_meta = func.memory_block_meta.get(succ_ref).cloned();
                if let Some(succ_meta) = succ_meta {
                    for (alias_set_id, phi_mt_ref) in &succ_meta.memory_params {
                        let incoming_token = *self.renaming_stacks[alias_set_id].last().unwrap();
                        compiler_log!(
                            info,
                            CompilerStage::SSAOpt,
                            "      - Filling PHI {:?} in successor {:?} with incoming token {:?}",
                            phi_mt_ref,
                            succ_ref,
                            incoming_token
                        );
                        let func_mut = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
                        if let Some(MemoryToken::BlockParam { uses, .. }) =
                            func_mut.memory_tokens.get_mut(*phi_mt_ref)
                        {
                            uses.push(incoming_token);
                        }
                    }
                }
            }
        }

        // FIX: Use self.dom_tree which is available on Renamer.
        let children = self.dom_tree.children_of(block_ref).to_vec();
        for child_block in children {
            self.rename_walker(child_block);
        }

        let total_pops: usize = pushed_counts.values().sum();
        if total_pops > 0 {
            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "    - Finished block {:?}, popping {} stack values.",
                block_ref,
                total_pops
            );
        }
        for (alias_set_id, count) in pushed_counts {
            let stack = self.renaming_stacks.get_mut(&alias_set_id).unwrap();
            for _ in 0..count {
                stack.pop();
            }
        }
    }

    /// 检查指令是否使用了内存状态 (e.g., Load, Store, Call)。
    fn is_memory_use(&self, inst: &Instruction) -> bool {
        matches!(
            inst,
            Instruction::Load { .. }
                | Instruction::Store { .. }
                | Instruction::CallDirect { .. }
                | Instruction::CallClosure { .. }
                | Instruction::CallExtern { .. }
        )
    }

    /// 检查指令是否定义了一个新的内存状态 (e.g., Store, Call)。
    fn is_memory_def(&self, inst: &Instruction) -> bool {
        matches!(
            inst,
            Instruction::Store { .. }
                | Instruction::CallDirect { .. }
                | Instruction::CallClosure { .. }
                | Instruction::CallExtern { .. }
        )
    }

    /// 根据指令引用查找其所属的别名集 ID。
    fn get_alias_set_for_inst(&self, inst_ref: InstRef) -> Option<AliasSetId> {
        let func = &self.ssa_ctx.functions[self.func_ref];
        for (&id, insts) in &func.alias_sets {
            if insts.contains(&inst_ref) {
                return Some(id);
            }
        }
        None
    }
}

/// 从一个块的终止指令获取其所有后继块 (本地辅助函数)。
fn get_successors(term: &Control) -> Vec<BlockRef> {
    match term {
        Control::Jump { target, .. } => vec![*target],
        Control::Branch {
            then_block,
            else_block,
            ..
        } => vec![*then_block, *else_block],
        Control::Select {
            targets, fallback, ..
        } => {
            let mut succs = targets.clone();
            succs.push(*fallback);
            succs
        }
        Control::Return { .. } | Control::Unreachable => vec![],
    }
}
