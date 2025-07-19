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
    // 修复：直接持有对 Function 的可变引用，简化生命周期和借用
    func: &'a mut Function,
    dom_tree: &'a DominatorTree,
}

/// Memory SSA 重命名过程中的状态。
///
/// 这个结构体被独立出来，以简化 `rename_walker` 的递归调用和生命周期管理。
struct Renamer<'a, 'b> {
    builder: &'a mut MemorySSABuilder<'b>,
    /// 映射：别名集 -> 该别名集的当前内存状态栈。
    renaming_stacks: HashMap<AliasSetId, Vec<MTRef>>,
}

impl<'a> MemorySSABuilder<'a> {
    // 修复：更新构造函数签名
    pub fn new(func: &'a mut Function, dom_tree: &'a DominatorTree) -> Self {
        Self { func, dom_tree }
    }

    /// 运行完整的 Memory SSA 构建流程。
    pub fn run(&mut self) {
        if self.func.alias_sets.is_empty() {
            return; // 没有内存访问，无需构建
        }

        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "MemorySSABuilder: Starting for function '{}'.",
            self.func.name
        );

        // 1. 插入内存 Phi 节点
        self.insert_phis();

        // 2. 重命名内存状态
        self.rename();

        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "MemorySSABuilder: Finished for function '{}'.",
            self.func.name
        );
    }

    /// 步骤 1: 为每个别名集在需要的地方插入内存 Phi 节点。
    fn insert_phis(&mut self) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "  - Phase 1: Inserting PHIs..."
        );
        // 修复：预先计算指令到块的反向映射
        let mut inst_to_block = HashMap::new();
        for (block_ref, block_data) in &self.func.blocks {
            if let Some(bb) = block_data.as_basic() {
                for &inst_ref in &bb.inst {
                    inst_to_block.insert(inst_ref, block_ref);
                }
            }
        }

        let dom_frontier = DominanceFrontier::new(self.func, self.dom_tree);

        // 对每个别名集独立进行处理
        // 克隆 alias_sets 以避免在循环中同时持有对 self.func 的可变和不可变引用
        let alias_sets = self.func.alias_sets.clone();
        for (&alias_set_id, insts_in_set) in &alias_sets {
            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "    - Processing Alias Set {:?}",
                alias_set_id
            );
            // 找到所有定义此别名集内存状态的块
            let mut defining_blocks = HashSet::new();
            for &inst_ref in insts_in_set {
                let inst = &self.func.instructions[inst_ref];
                if self.is_memory_def(inst) {
                    // 修复：使用预先计算的映射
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

            // 使用支配边界计算需要插入 Phi 的块
            let mut phi_blocks = HashSet::new();
            let mut worklist: VecDeque<BlockRef> = defining_blocks.into_iter().collect();

            // 修复：修正 while let 语法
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

            // 在计算出的块中创建内存 Phi 节点 (即 MemoryToken::BlockParam)
            for block_ref in phi_blocks {
                // 创建一个临时的 Phi Token
                let temp_token = MemoryToken::BlockParam {
                    block: block_ref,
                    id: MTRef::default(), // 临时 ID
                    uses: Vec::new(),
                };
                let mt_ref = self.func.memory_tokens.insert(temp_token);

                compiler_log!(
                    info,
                    CompilerStage::SSAOpt,
                    "        - Created Memory PHI {:?} in block {:?}",
                    mt_ref,
                    block_ref
                );

                // 回填正确的 ID
                if let MemoryToken::BlockParam { id, .. } = &mut self.func.memory_tokens[mt_ref] {
                    *id = mt_ref;
                }

                // 将 Phi 节点注册到块的元数据中
                self.func
                    .memory_block_meta
                    .entry(block_ref)
                    // 修复：SecondaryMap::entry 返回 Option<Entry>，必须先解包。
                    // 在此上下文中，block_ref 总是有效的，所以 unwrap 是安全的。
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
            "  - Phase 2: Renaming memory states..."
        );
        // 修复：在 self 被可变借用之前，先获取 entry_block
        let entry_block = self.func.entry;
        let mut renamer = Renamer::new(self);
        renamer.rename_walker(entry_block);
    }

    // --- 辅助函数 ---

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

    /// 根据指令引用查找其所属的别名集 ID。
    fn get_alias_set_for_inst(&self, inst_ref: InstRef) -> Option<AliasSetId> {
        // 使用 self.func.alias_sets
        for (&id, insts) in &self.func.alias_sets {
            if insts.contains(&inst_ref) {
                return Some(id);
            }
        }
        None
    }
}

impl<'a, 'b> Renamer<'a, 'b> {
    fn new(builder: &'a mut MemorySSABuilder<'b>) -> Self {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "    - Initializing renamer. Creating Entry tokens for {} alias sets.",
            builder.func.alias_sets.len()
        );
        let mut renaming_stacks = HashMap::new();
        // 初始化每个别名集的重命名栈
        // 克隆以避免借用冲突
        let alias_set_keys: Vec<AliasSetId> = builder.func.alias_sets.keys().cloned().collect();
        for alias_set_id in alias_set_keys {
            // 每个别名集的初始状态都是函数入口的 "LiveOnEntry" 状态。
            // 我们为每个别名集创建一个独立的入口令牌。
            let entry_token = MemoryToken::Entry(builder.func.id);
            let mt_ref = builder.func.memory_tokens.insert(entry_token);
            renaming_stacks.insert(alias_set_id, vec![mt_ref]);
        }
        Self {
            builder,
            renaming_stacks,
        }
    }

    /// 递归地遍历支配树并重命名内存状态。
    fn rename_walker(&mut self, block_ref: BlockRef) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "    - Renaming in block {:?}",
            block_ref
        );
        let mut pushed_counts: HashMap<AliasSetId, usize> = HashMap::new();

        // 1. 处理当前块的内存 Phi 节点
        // 克隆以避免借用冲突
        let memory_params = self
            .builder
            .func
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

        // 2. 遍历块中的指令
        let inst_refs = self.builder.func.blocks[block_ref]
            .as_basic()
            .unwrap()
            .inst
            .clone();

        for inst_ref in inst_refs {
            if let Some(alias_set_id) = self.builder.get_alias_set_for_inst(inst_ref) {
                let inst = &self.builder.func.instructions[inst_ref];
                let mut meta = MemoryInstMeta::default();
                meta.alias_set = Some(alias_set_id);

                // 处理内存使用 (Use)
                if self.builder.is_memory_use(inst) {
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

                // 处理内存定义 (Def)
                if self.builder.is_memory_def(inst) {
                    meta.may_modify_memory = true;
                    let new_token = MemoryToken::Inst(inst_ref);
                    let new_mt_ref = self.builder.func.memory_tokens.insert(new_token);
                    compiler_log!(
                        info,
                        CompilerStage::SSAOpt,
                        "      - Inst {:?} defines new memory state {:?} for alias set {:?}",
                        inst_ref,
                        new_mt_ref,
                        alias_set_id
                    );
                    meta.def = Some(new_mt_ref);

                    // 更新重命名栈
                    self.renaming_stacks
                        .get_mut(&alias_set_id)
                        .unwrap()
                        .push(new_mt_ref);
                    *pushed_counts.entry(alias_set_id).or_default() += 1;
                }

                // 存储元数据
                self.builder.func.memory_inst_meta.insert(inst_ref, meta);
            }
        }

        // 3. 填充后继块的内存 Phi 节点的 `uses`
        let term = self.builder.func.blocks[block_ref]
            .as_basic()
            .unwrap()
            .term
            .clone();
        if let Some(term) = term {
            let successors = get_successors(&term);
            for succ_ref in successors {
                let succ_meta = self.builder.func.memory_block_meta.get(succ_ref).cloned();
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
                        if let Some(MemoryToken::BlockParam { uses, .. }) =
                            self.builder.func.memory_tokens.get_mut(*phi_mt_ref)
                        {
                            uses.push(incoming_token);
                        }
                    }
                }
            }
        }

        // 4. 递归到支配树的子节点
        let children = self.builder.dom_tree.children_of(block_ref).to_vec();
        for child_block in children {
            self.rename_walker(child_block);
        }

        // 5. 回溯：弹出在此块中压入的值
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
