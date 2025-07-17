use super::alias::AliasAnalysis;
use crate::{
    compiler_log,
    pass::mem2reg_pass::dominator::DominatorTree,
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashMap, HashSet, VecDeque};

// ... get_successors function ...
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


pub struct MemorySSABuilder<'a> {
    ssa_ctx: &'a mut SSAContext,
    func_ref: FnRef,
    dom_tree: DominatorTree,
    alias_analysis: AliasAnalysis,
}

impl<'a> MemorySSABuilder<'a> {
    // ... new, build, classify_memory_instructions, analyze_instruction_memory_effects ...
    pub fn new(ssa_ctx: &'a mut SSAContext, func_ref: FnRef) -> Self {
        let dom_tree = DominatorTree::new(&ssa_ctx.functions[func_ref]);
        let alias_analysis = AliasAnalysis::new(&ssa_ctx.functions[func_ref]);

        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "  Alias analysis completed, found {} alias sets.",
            alias_analysis.get_alias_sets().len()
        );

        Self {
            ssa_ctx,
            func_ref,
            dom_tree,
            alias_analysis,
        }
    }

    pub fn build(&mut self) -> CEResult<()> {
        let stage = CompilerStage::SSAOpt;

        compiler_log!(info, stage, "  Step 1: Classifying memory instructions...");
        self.classify_memory_instructions()?;

        compiler_log!(info, stage, "  Step 2: Inserting memory Phi nodes...");
        self.insert_memory_phis()?;

        compiler_log!(info, stage, "  Step 3: Renaming memory states...");
        self.rename_memory_states()?;

        Ok(())
    }

    fn classify_memory_instructions(&mut self) -> CEResult<()> {
        let mut inst_metas = Vec::new();
        {
            let func = &self.ssa_ctx.functions[self.func_ref];
            for (_, block_data) in &func.blocks {
                if let Some(bb) = block_data.as_basic() {
                    for &inst_ref in &bb.inst {
                        let inst = &func.instructions[inst_ref];
                        let memory_meta = self.analyze_instruction_memory_effects(inst, inst_ref);
                        if memory_meta.may_modify_memory
                            || matches!(inst, Instruction::Load { .. })
                        {
                            inst_metas.push((inst_ref, memory_meta));
                        }
                    }
                }
            }
        }

        let num_mem_insts = inst_metas.len();
        for (inst_ref, meta) in inst_metas {
            self.ssa_ctx.functions[self.func_ref]
                .memory_inst_meta
                .insert(inst_ref, meta);
        }

        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "    Found {} instructions that access memory.",
            num_mem_insts
        );
        Ok(())
    }

    fn analyze_instruction_memory_effects(
        &self,
        inst: &Instruction,
        inst_ref: InstRef,
    ) -> MemoryInstMeta {
        let alias_set = self.alias_analysis.get_alias_set(inst_ref);
        let may_modify = matches!(
            inst,
            Instruction::Store { .. }
                | Instruction::CallDirect { .. }
                | Instruction::CallClosure { .. }
                | Instruction::CallExtern { .. }
        );

        MemoryInstMeta {
            uses: vec![],
            def: None,
            may_modify_memory: may_modify,
            alias_set,
        }
    }

    fn insert_memory_phis(&mut self) -> CEResult<()> {
        for &alias_set_id in self.alias_analysis.get_alias_sets().keys() {
            let defining_blocks = self.find_defining_blocks_for_set(alias_set_id);
            if defining_blocks.is_empty() {
                compiler_log!(
                    debug,
                    CompilerStage::SSAOpt,
                    "    [Phi-Insert] For AliasSet({}), found NO defining blocks. Skipping.",
                    alias_set_id.0
                );
                continue;
            }

            compiler_log!(
                debug,
                CompilerStage::SSAOpt,
                "    [Phi-Insert] For AliasSet({}), found defining blocks: {:?}",
                alias_set_id.0,
                defining_blocks
            );

            let phi_blocks = self.compute_memory_phi_locations(&defining_blocks);

            compiler_log!(
                debug,
                CompilerStage::SSAOpt,
                "    [Phi-Insert] For AliasSet({}), computed phi blocks: {:?}",
                alias_set_id.0,
                phi_blocks
            );

            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "    For AliasSet({}), inserting Phis in {} blocks.",
                alias_set_id.0,
                phi_blocks.len()
            );

            for block_ref in phi_blocks {
                let func = &mut self.ssa_ctx.functions[self.func_ref];
                let mt_ref = func.memory_tokens.insert(MemoryToken::BlockParam {
                    block: block_ref,
                    id: MTRef::default(),
                    uses: Vec::new(),
                });
                if let MemoryToken::BlockParam { id, .. } =
                    func.memory_tokens.get_mut(mt_ref).unwrap()
                {
                    *id = mt_ref;
                }

                if let Some(meta) = func.memory_block_meta.get_mut(block_ref) {
                    meta.memory_params.insert(alias_set_id, mt_ref);
                } else {
                    let mut new_meta = MemoryBlockMeta::default();
                    new_meta.memory_params.insert(alias_set_id, mt_ref);
                    func.memory_block_meta.insert(block_ref, new_meta);
                }
            }
        }
        Ok(())
    }

    fn find_defining_blocks_for_set(&self, alias_set_id: AliasSetId) -> HashSet<BlockRef> {
        let mut blocks = HashSet::new();
        let func = &self.ssa_ctx.functions[self.func_ref];

        compiler_log!(
            debug,
            CompilerStage::SSAOpt,
            "    [find_defining_blocks] Searching for AliasSet({})",
            alias_set_id.0
        );

        for (block_ref, block_data) in &func.blocks {
            if let Some(bb) = block_data.as_basic() {
                for &inst_ref in &bb.inst {
                    if let Some(meta) = func.memory_inst_meta.get(inst_ref) {
                        if meta.may_modify_memory && meta.alias_set == Some(alias_set_id) {
                            compiler_log!(
                                debug,
                                CompilerStage::SSAOpt,
                                "    [find_defining_blocks] Found defining inst {:?} in block {:?}",
                                inst_ref,
                                block_ref
                            );
                            blocks.insert(block_ref);
                            break;
                        }
                    }
                }
            }
        }
        blocks
    }

    // ... compute_memory_phi_locations, rename_memory_states, rename_recursive ...
    fn compute_memory_phi_locations(
        &self,
        defining_blocks: &HashSet<BlockRef>,
    ) -> HashSet<BlockRef> {
        use crate::pass::mem2reg_pass::dominator::DominanceFrontier;
        let dom_frontier =
            DominanceFrontier::new(&self.ssa_ctx.functions[self.func_ref], &self.dom_tree);
        let mut phi_blocks = HashSet::new();
        let mut worklist: VecDeque<BlockRef> = defining_blocks.iter().copied().collect();
        while let Some(b) = worklist.pop_front() {
            if let Some(frontier) = dom_frontier.frontiers.get(&b) {
                for &f in frontier {
                    if phi_blocks.insert(f) {
                        worklist.push_back(f);
                    }
                }
            }
        }
        phi_blocks
    }

    fn rename_memory_states(&mut self) -> CEResult<()> {
        let mut memory_stacks: HashMap<AliasSetId, Vec<MTRef>> = HashMap::new();
        let entry_token_ref = self
            .ssa_ctx
            .functions
            .get_mut(self.func_ref)
            .unwrap()
            .memory_tokens
            .insert(MemoryToken::Entry(self.func_ref));

        for alias_set_id in self.alias_analysis.get_alias_sets().keys() {
            memory_stacks.insert(*alias_set_id, vec![entry_token_ref]);
        }

        let entry_block = self.ssa_ctx.functions[self.func_ref].entry;
        self.rename_recursive(entry_block, &mut memory_stacks)?;
        Ok(())
    }

    fn rename_recursive(
        &mut self,
        block_ref: BlockRef,
        memory_stacks: &mut HashMap<AliasSetId, Vec<MTRef>>,
    ) -> CEResult<()> {
        let mut pushed_counts: HashMap<AliasSetId, usize> = HashMap::new();

        if let Some(meta) = self.ssa_ctx.functions[self.func_ref]
            .memory_block_meta
            .get(block_ref)
            .cloned()
        {
            for (alias_set_id, mt_ref) in meta.memory_params {
                if let Some(stack) = memory_stacks.get_mut(&alias_set_id) {
                    stack.push(mt_ref);
                    *pushed_counts.entry(alias_set_id).or_default() += 1;
                }
            }
        }

        let block = self.ssa_ctx.functions[self.func_ref].blocks[block_ref]
            .as_basic()
            .unwrap()
            .clone();
        
        for &inst_ref in &block.inst {
            let (alias_set_id_opt, may_modify) = {
                let func = &self.ssa_ctx.functions[self.func_ref];
                if let Some(meta) = func.memory_inst_meta.get(inst_ref) {
                    (meta.alias_set, meta.may_modify_memory)
                } else {
                    (None, false)
                }
            };

            let new_token_ref_opt = if may_modify {
                Some(
                    self.ssa_ctx.functions[self.func_ref]
                        .memory_tokens
                        .insert(MemoryToken::Inst(inst_ref)),
                )
            } else {
                None
            };

            if let Some(alias_set_id) = alias_set_id_opt {
                if let Some(stack) = memory_stacks.get_mut(&alias_set_id) {
                    let meta = self.ssa_ctx.functions[self.func_ref]
                        .memory_inst_meta
                        .get_mut(inst_ref)
                        .unwrap();

                    meta.uses = vec![*stack.last().unwrap()];

                    if let Some(new_token_ref) = new_token_ref_opt {
                        meta.def = Some(new_token_ref);
                        stack.push(new_token_ref);
                        *pushed_counts.entry(alias_set_id).or_default() += 1;
                    }
                }
            }
        }

        if let Some(term) = &block.term {
            let mut phi_updates: Vec<(MTRef, MTRef)> = Vec::new();

            for succ_block_ref in get_successors(term) {
                let func = &self.ssa_ctx.functions[self.func_ref];
                if let Some(succ_meta) = func.memory_block_meta.get(succ_block_ref) {
                    for (alias_set_id, phi_token_ref) in &succ_meta.memory_params {
                        if let Some(stack) = memory_stacks.get(alias_set_id) {
                            let incoming_value_ref = *stack.last().unwrap();
                            phi_updates.push((*phi_token_ref, incoming_value_ref));
                        }
                    }
                }
            }

            let func = &mut self.ssa_ctx.functions[self.func_ref];
            for (phi_token_ref, incoming_value_ref) in phi_updates {
                if let Some(MemoryToken::BlockParam { uses, .. }) =
                    func.memory_tokens.get_mut(phi_token_ref)
                {
                    uses.push(incoming_value_ref);
                }
            }
        }

        let children = self.dom_tree.children_of(block_ref).to_vec();
        for child_block in children {
            self.rename_recursive(child_block, memory_stacks)?;
        }

        for (alias_set_id, count) in pushed_counts {
            if let Some(stack) = memory_stacks.get_mut(&alias_set_id) {
                for _ in 0..count {
                    stack.pop();
                }
            }
        }

        Ok(())
    }
}