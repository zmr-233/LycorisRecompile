use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;

const INLINE_CANDIDATE_THRESHOLD: usize = 40;
const INLINE_CALLER_BUDGET: usize = 150;

/// 函数内联优化 Pass
///
/// 该 Pass 遵循一个成本模型来决定是否内联函数调用：
/// 1. **构建调用图**：分析整个程序，确定函数间的调用关系。
/// 2. **检测递归**：使用 Tarjan 算法在调用图上寻找强连通分量 (SCC)，
///    所有在 SCC 中的函数（包括自递归和相互递归）都不会被内联。
/// 3. **识别候选函数**：指令数小于 `INLINE_CANDIDATE_THRESHOLD` 的非递归、非内建函数
///    被视为可内联的候选项。
/// 4. **执行内联**：遍历所有函数（调用者），检查其内部的 `CallDirect` 指令。
///    如果被调用者是候选项，并且内联后调用者的总指令数不会超过 `INLINE_CALLER_BUDGET`，
///    则执行内联。
#[derive(Debug, Default, derive_new::new)]
pub struct InliningPass;

impl CompilerPass for InliningPass {
    fn name(&self) -> &'static str {
        "inlining"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "Running Inlining Pass...");
        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for inlining pass.")
        })?;

        let builtins = get_builtin_function_names();
        let call_graph = CallGraph::build(ssa_ctx);
        let recursive_funcs = call_graph.find_recursive_functions(ssa_ctx);

        let mut instruction_counts = HashMap::new();
        let mut inlining_candidates = HashSet::new();

        // 1. 计算所有函数的指令数，并找出符合条件的内联候选项
        compiler_log!(trace, stage, "Step 1: Identifying inlining candidates...");
        for (fn_ref, func) in &ssa_ctx.functions {
            let count = func.instructions.len();
            instruction_counts.insert(fn_ref, count);

            let is_builtin = builtins.contains(func.name.as_str());
            let is_recursive = recursive_funcs.contains(&fn_ref);
            let is_too_large = count >= INLINE_CANDIDATE_THRESHOLD;

            if !is_builtin && !is_recursive && !is_too_large {
                compiler_log!(
                    trace,
                    stage,
                    "  -> '{}' ({:?}) is a candidate (size: {})",
                    func.name,
                    fn_ref,
                    count
                );
                inlining_candidates.insert(fn_ref);
            } else {
                let mut reasons = Vec::new();
                if is_builtin {
                    reasons.push("is builtin");
                }
                if is_recursive {
                    reasons.push("is recursive");
                }
                if is_too_large {
                    reasons.push("too large");
                }
                compiler_log!(
                    trace,
                    stage,
                    "  -> '{}' ({:?}) rejected as candidate (size: {}): {}",
                    func.name,
                    fn_ref,
                    count,
                    reasons.join(", ")
                );
            }
        }

        compiler_log!(
            info,
            stage,
            "Found {} recursive functions.",
            recursive_funcs.len()
        );
        compiler_log!(
            info,
            stage,
            "Found {} functions as inlining candidates.",
            inlining_candidates.len()
        );

        // 2. 遍历所有函数，尝试对其内部的调用点进行内联
        compiler_log!(
            trace,
            stage,
            "Step 2: Performing inlining until fixed point..."
        );
        let all_funcs: Vec<FnRef> = ssa_ctx.functions.keys().collect();
        let mut changed = true;
        let mut iteration = 0;
        while changed {
            iteration += 1;
            compiler_log!(trace, stage, "Starting inlining iteration #{}", iteration);
            changed = false;
            for &caller_ref in &all_funcs {
                compiler_log!(
                    trace,
                    stage,
                    "  Scanning caller '{}' ({:?}) for opportunities...",
                    ssa_ctx.functions[caller_ref].name,
                    caller_ref
                );

                let worklist = find_inlineable_calls(ssa_ctx, caller_ref, &inlining_candidates);

                if let Some(mut worklist) = worklist {
                    while let Some((call_block_ref, call_inst_ref)) = worklist.pop_front() {
                        let callee_ref = if let Some(Instruction::CallDirect { func, .. }) = ssa_ctx
                            .functions[caller_ref]
                            .instructions
                            .get(call_inst_ref)
                        {
                            *func
                        } else {
                            continue;
                        };

                        compiler_log!(
                            trace,
                            stage,
                            "    - Considering call to '{}' ({:?}) at {:?}",
                            ssa_ctx.functions[callee_ref].name,
                            callee_ref,
                            call_inst_ref
                        );

                        let caller_size = *instruction_counts.get(&caller_ref).unwrap_or(&0);
                        let callee_size = *instruction_counts.get(&callee_ref).unwrap_or(&0);

                        if caller_size + callee_size > INLINE_CALLER_BUDGET {
                            compiler_log!(
                                trace,
                                stage,
                                "      - REJECTED: Inlining would exceed budget (caller: {}, callee: {}, budget: {}).",
                                caller_size,
                                callee_size,
                                INLINE_CALLER_BUDGET
                            );
                            continue;
                        }

                        compiler_log!(
                            info,
                            stage,
                            "Inlining call to '{}' inside '{}' (size: {} -> {})",
                            ssa_ctx.functions[callee_ref].name,
                            ssa_ctx.functions[caller_ref].name,
                            caller_size,
                            caller_size + callee_size
                        );

                        let mut inliner = Inliner::new(
                            ssa_ctx,
                            caller_ref,
                            callee_ref,
                            call_block_ref,
                            call_inst_ref,
                        );
                        if inliner.run().is_ok() {
                            instruction_counts.insert(caller_ref, caller_size + callee_size);
                            changed = true;
                            compiler_log!(
                                trace,
                                stage,
                                "    - SUCCESS: IR changed, re-scanning caller '{}'.",
                                ssa_ctx.functions[caller_ref].name
                            );
                            break;
                        } else {
                            compiler_log!(
                                warn,
                                stage,
                                "    - FAILED: Inliner returned an error for call to '{}'.",
                                ssa_ctx.functions[callee_ref].name
                            );
                        }
                    }
                }
            }
        }

        compiler_log!(
            info,
            stage,
            "Finished Inlining Pass after {} iterations.",
            iteration
        );
        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error("No SSA Context found for writing after inlining.")
        })?;

        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::pipeline_error(format!("Failed to write SSA IR after inlining: {}", e))
        })
    }
}

/// 查找一个函数内所有可内联的调用点
fn find_inlineable_calls(
    ssa_ctx: &SSAContext,
    caller_ref: FnRef,
    candidates: &HashSet<FnRef>,
) -> Option<VecDeque<(BlockRef, InstRef)>> {
    let caller = &ssa_ctx.functions[caller_ref];
    let mut worklist = VecDeque::new();
    for &block_ref in &caller.block_list {
        let block = ssa_ctx.blocks[block_ref].as_basic()?;
        for &inst_ref in &block.inst {
            if let Instruction::CallDirect {
                func: callee_ref, ..
            } = caller.instructions[inst_ref]
            {
                if candidates.contains(&callee_ref) {
                    worklist.push_back((block_ref, inst_ref));
                }
            }
        }
    }
    Some(worklist)
}

/// 内联操作的核心执行器
struct Inliner<'a> {
    ssa_ctx: &'a mut SSAContext,
    caller_ref: FnRef,
    callee_ref: FnRef,
    call_block_ref: BlockRef,
    call_inst_ref: InstRef,
    remap_blocks: HashMap<BlockRef, BlockRef>,
    remap_insts: HashMap<InstRef, InstRef>,
    call_args: Values,
}

impl<'a> Inliner<'a> {
    fn new(
        ssa_ctx: &'a mut SSAContext,
        caller_ref: FnRef,
        callee_ref: FnRef,
        call_block_ref: BlockRef,
        call_inst_ref: InstRef,
    ) -> Self {
        let call_args = if let Instruction::CallDirect { args, .. } =
            &ssa_ctx.functions[caller_ref].instructions[call_inst_ref]
        {
            args.clone()
        } else {
            Values(vec![])
        };

        Self {
            ssa_ctx,
            caller_ref,
            callee_ref,
            call_block_ref,
            call_inst_ref,
            remap_blocks: HashMap::new(),
            remap_insts: HashMap::new(),
            call_args,
        }
    }

    /// 执行内联
    fn run(&mut self) -> CEResult<()> {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(
            trace,
            stage,
            "  [Inliner] Starting to inline call to '{}' at {:?}.",
            self.ssa_ctx.functions[self.callee_ref].name,
            self.call_inst_ref
        );

        // 1. 克隆被调用者的所有块和指令，并建立新旧 ID 的映射
        self.clone_and_remap_callee();
        compiler_log!(
            trace,
            stage,
            "    [Inliner] Cloned {} blocks and {} instructions.",
            self.remap_blocks.len(),
            self.remap_insts.len()
        );

        // 2. 分裂调用点所在的块，并缝合 CFG
        let post_block_ref = self.split_and_stitch_cfg()?;
        compiler_log!(
            trace,
            stage,
            "    [Inliner] Split call block {:?}, created post-call block {:?}.",
            self.call_block_ref,
            post_block_ref
        );

        // 3. 将原调用指令的所有使用替换为新块的参数
        self.replace_uses_of_call(post_block_ref);
        compiler_log!(
            trace,
            stage,
            "    [Inliner] Replaced uses of original call instruction {:?}.",
            self.call_inst_ref
        );

        // 4. 从调用者中移除原始的调用指令
        let call_block = self.ssa_ctx.blocks[self.call_block_ref]
            .as_basic_mut()
            .unwrap();
        call_block.inst.retain(|&i| i != self.call_inst_ref);
        compiler_log!(
            trace,
            stage,
            "    [Inliner] Removed original call instruction."
        );

        compiler_log!(
            trace,
            stage,
            "  [Inliner] Successfully finished inlining operation."
        );
        Ok(())
    }

    /// 克隆被调用者的 IR
    fn clone_and_remap_callee(&mut self) {
        let callee = self.ssa_ctx.functions[self.callee_ref].clone();

        // 克隆并映射所有块
        for &block_ref in &callee.block_list {
            let new_block_ref = self.clone_block(block_ref);
            self.remap_blocks.insert(block_ref, new_block_ref);
        }

        // --- 核心修复：采用两阶段克隆指令，避免依赖 HashMap 迭代顺序 ---

        // 阶段 1: 克隆所有指令，并建立完整的 `remap_insts` 映射。
        // 此时，新克隆的指令内部的操作数仍然是旧的 InstRef。
        for (old_inst_ref, old_inst) in &callee.instructions {
            let new_inst_ref = self
                .ssa_ctx
                .functions
                .get_mut(self.caller_ref)
                .unwrap()
                .instructions
                .insert(old_inst.clone());
            self.remap_insts.insert(old_inst_ref, new_inst_ref);
        }

        // 阶段 2: 现在 `remap_insts` 已经完整，遍历所有新克隆的指令，
        // 并使用完整的映射来更新它们的操作数。
        for &new_inst_ref in self.remap_insts.values() {
            let mut inst_clone =
                self.ssa_ctx.functions[self.caller_ref].instructions[new_inst_ref].clone();
            self.remap_instruction(&mut inst_clone);
            // 将更新后的指令写回
            self.ssa_ctx
                .functions
                .get_mut(self.caller_ref)
                .unwrap()
                .instructions[new_inst_ref] = inst_clone;
        }

        // 遍历所有克隆的块，用新的 InstRef 更新它们的指令列表。
        // 这是至关重要的一步，确保克隆的块指向克隆的指令。
        for (&old_block_ref, &new_block_ref) in &self.remap_blocks {
            let old_block_insts = self.ssa_ctx.blocks[old_block_ref]
                .as_basic()
                .unwrap()
                .inst
                .clone();
            let new_block = self.ssa_ctx.blocks[new_block_ref].as_basic_mut().unwrap();

            new_block.inst.clear();
            for old_inst_ref in old_block_insts {
                new_block.inst.push(self.remap_insts[&old_inst_ref]);
            }
        }
    }

    /// 分裂调用点块，并将克隆的代码块插入其中
    fn split_and_stitch_cfg(&mut self) -> CEResult<BlockRef> {
        let call_block = self.ssa_ctx.blocks[self.call_block_ref]
            .as_basic()
            .unwrap()
            .clone();
        let call_inst_pos = call_block
            .inst
            .iter()
            .position(|&i| i == self.call_inst_ref)
            .unwrap();

        // 创建 post_block，用于存放调用点之后的所有指令
        let mut post_block = BasicBlock {
            id: BlockRef::default(), // 临时
            params: vec![],
            inst: call_block.inst[call_inst_pos + 1..].to_vec(),
            term: call_block.term,
        };

        // 如果调用有返回值，为 post_block 添加一个参数来接收它
        let call_inst_type =
            self.ssa_ctx.functions[self.caller_ref].instructions[self.call_inst_ref].result_type();
        if let Some(ty) = call_inst_type {
            if !self.ssa_ctx.types[ty].is_unit() {
                post_block.params.push(ty);
            }
        }
        let post_block_ref = self.ssa_ctx.blocks.insert(Block::BasicBlock(post_block));
        self.ssa_ctx
            .functions
            .get_mut(self.caller_ref)
            .unwrap()
            .block_list
            .push(post_block_ref);
        self.ssa_ctx
            .block_owner
            .insert(post_block_ref, self.caller_ref);

        // 修改调用点块，移除调用指令之后的所有内容，并跳转到被调用者的入口
        let call_block_mut = self.ssa_ctx.blocks[self.call_block_ref]
            .as_basic_mut()
            .unwrap();
        call_block_mut.inst.truncate(call_inst_pos);
        let callee_entry = self.remap_blocks[&self.ssa_ctx.functions[self.callee_ref].entry];

        // --- 核心修复 ---
        // 由于 remap_value 已经将所有 FnParam 替换为实际的调用参数值（值预替换策略），
        // 因此这里的 Jump 指令不应该再传递任何参数。被内联的块也不期望接收任何块参数。
        call_block_mut.term = Some(Control::Jump {
            target: callee_entry,
            args: Values(vec![]),
        });

        // 修改所有被调用者克隆块的终止指令
        for (&_old_ref, &new_ref) in &self.remap_blocks {
            // 注意：这里我将 old_ref 改为 _old_ref 因为它没有被使用
            let mut cloned_block = self.ssa_ctx.blocks[new_ref].as_basic_mut().unwrap().clone();
            if let Some(term) = cloned_block.term.as_mut() {
                self.remap_terminator(term, post_block_ref);
            }
            *self.ssa_ctx.blocks[new_ref].as_basic_mut().unwrap() = cloned_block;
        }

        Ok(post_block_ref)
    }

    /// 替换原调用指令的所有使用
    fn replace_uses_of_call(&mut self, post_block_ref: BlockRef) {
        let call_inst_type =
            self.ssa_ctx.functions[self.caller_ref].instructions[self.call_inst_ref].result_type();

        if let Some(ty) = call_inst_type {
            if !self.ssa_ctx.types[ty].is_unit() {
                let old_val = Value::InstValue(self.call_inst_ref);
                let new_val = Value::BlockParam(post_block_ref, 0); // 返回值总是 post_block 的第一个参数
                self.replace_all_uses_with(&old_val, &new_val);
            }
        }
    }

    // --- 辅助函数 ---

    fn clone_block(&mut self, old_ref: BlockRef) -> BlockRef {
        let block_data = self.ssa_ctx.blocks[old_ref].clone();
        let new_ref = self.ssa_ctx.blocks.insert(block_data);
        self.ssa_ctx
            .functions
            .get_mut(self.caller_ref)
            .unwrap()
            .block_list
            .push(new_ref);
        self.ssa_ctx.block_owner.insert(new_ref, self.caller_ref);
        new_ref
    }

    fn remap_instruction(&self, inst: &mut Instruction) {
        let mut remap_val = |v: &mut Value| *v = self.remap_value(v);
        let mut remap_vals = |vals: &mut Values| {
            for v in &mut vals.0 {
                remap_val(v);
            }
        };

        match inst {
            Instruction::Op { vals, .. } => remap_vals(vals),
            Instruction::CallDirect { args, .. } => remap_vals(args),
            Instruction::CallClosure { func, args, .. } => {
                remap_val(func);
                remap_vals(args);
            }
            Instruction::CallExtern { args, .. } => remap_vals(args),
            Instruction::GetElemPtr { base, path, .. } => {
                remap_val(base);
                for step in path {
                    if let GepStep::Index { idx, .. } | GepStep::Offset { offset: idx } = step {
                        remap_val(idx);
                    }
                }
            }
            Instruction::Load { ptr, .. } => remap_val(ptr),
            Instruction::Store { ptr, val, .. } => {
                remap_val(ptr);
                remap_val(val);
            }
            _ => {}
        }
    }

    fn remap_terminator(&self, term: &mut Control, post_block_ref: BlockRef) {
        match term {
            Control::Jump { target, args } => {
                *target = self.remap_blocks[target];
                for val in &mut args.0 {
                    *val = self.remap_value(val);
                }
            }
            Control::Branch {
                cond,
                then_block,
                then_args,
                else_block,
                else_args,
            } => {
                *cond = self.remap_value(cond);
                *then_block = self.remap_blocks[then_block];
                *else_block = self.remap_blocks[else_block];
                for val in &mut then_args.0 {
                    *val = self.remap_value(val);
                }
                for val in &mut else_args.0 {
                    *val = self.remap_value(val);
                }
            }
            Control::Return { val } => {
                let new_args = if let Some(v) = val {
                    Values(vec![self.remap_value(v)])
                } else {
                    Values(vec![])
                };
                *term = Control::Jump {
                    target: post_block_ref,
                    args: new_args,
                };
            }
            _ => {}
        }
    }

    fn remap_value(&self, val: &Value) -> Value {
        match val {
            Value::InstValue(inst_ref) => Value::InstValue(self.remap_insts[inst_ref]),
            Value::BlockParam(block_ref, idx) => {
                Value::BlockParam(self.remap_blocks[block_ref], *idx)
            }
            Value::FnParam(_, idx) => self.call_args.0[*idx].clone(),
            Value::Aggregate(vals) => {
                Value::Aggregate(vals.iter().map(|v| self.remap_value(v)).collect())
            }
            _ => val.clone(),
        }
    }

    fn replace_all_uses_with(&mut self, old_val: &Value, new_val: &Value) {
        let caller = self.ssa_ctx.functions.get_mut(self.caller_ref).unwrap();
        let inst_refs: Vec<InstRef> = caller.instructions.keys().collect();
        for inst_ref in inst_refs {
            let inst = caller.instructions.get_mut(inst_ref).unwrap();
            replace_uses_in_inst(inst, old_val, new_val);
        }

        let block_list = self.ssa_ctx.functions[self.caller_ref].block_list.clone();
        for block_ref in block_list {
            if let Some(block) = self.ssa_ctx.blocks.get_mut(block_ref) {
                if let Some(basic_block) = block.as_basic_mut() {
                    if let Some(term) = &mut basic_block.term {
                        replace_uses_in_control(term, old_val, new_val);
                    }
                }
            }
        }
    }
}

/// 用于构建调用图和查找递归的数据结构
struct CallGraph {
    graph: HashMap<FnRef, HashSet<FnRef>>,
}

// --- Tarjan 算法的状态结构 ---
struct TarjanContext {
    index: u32,
    stack: Vec<FnRef>,
    on_stack: HashSet<FnRef>,
    indices: HashMap<FnRef, u32>,
    low_links: HashMap<FnRef, u32>,
    sccs: Vec<Vec<FnRef>>,
}

impl TarjanContext {
    fn new() -> Self {
        Self {
            index: 0,
            stack: Vec::new(),
            on_stack: HashSet::new(),
            indices: HashMap::new(),
            low_links: HashMap::new(),
            sccs: Vec::new(),
        }
    }
}

impl CallGraph {
    fn build(ssa_ctx: &SSAContext) -> Self {
        let mut graph: HashMap<FnRef, HashSet<FnRef>> = HashMap::new();
        for (caller_ref, func) in &ssa_ctx.functions {
            let entry = graph.entry(caller_ref).or_default();
            for inst in func.instructions.values() {
                if let Instruction::CallDirect {
                    func: callee_ref, ..
                } = inst
                {
                    entry.insert(*callee_ref);
                }
            }
        }
        Self { graph }
    }

    /// 使用 Tarjan 算法精确查找所有递归函数。
    fn find_recursive_functions(&self, ssa_ctx: &SSAContext) -> HashSet<FnRef> {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(
            trace,
            stage,
            "[Tarjan] Starting recursive function analysis..."
        );
        let mut ctx = TarjanContext::new();
        for &fn_ref in self.graph.keys() {
            if !ctx.indices.contains_key(&fn_ref) {
                self.strong_connect(&mut ctx, fn_ref, ssa_ctx);
            }
        }

        let mut recursive_funcs = HashSet::new();
        for scc in &ctx.sccs {
            let is_recursive = if scc.len() > 1 {
                true
            } else if let Some(node) = scc.first() {
                self.graph
                    .get(node)
                    .map_or(false, |callees| callees.contains(node))
            } else {
                false
            };

            compiler_log!(
                trace,
                stage,
                "  [Tarjan] SCC {:?} is recursive: {}",
                scc,
                is_recursive
            );
            if is_recursive {
                recursive_funcs.extend(scc);
            }
        }
        compiler_log!(trace, stage, "[Tarjan] Finished analysis.");
        recursive_funcs
    }

    /// Tarjan 算法的核心递归函数。
    fn strong_connect(&self, ctx: &mut TarjanContext, u: FnRef, ssa_ctx: &SSAContext) {
        let stage = CompilerStage::SSAOpt;
        compiler_log!(
            trace,
            stage,
            "  [Tarjan] Visiting node '{}' ({:?})",
            ssa_ctx.functions[u].name,
            u
        );
        ctx.indices.insert(u, ctx.index);
        ctx.low_links.insert(u, ctx.index);
        ctx.index += 1;
        ctx.stack.push(u);
        ctx.on_stack.insert(u);

        if let Some(callees) = self.graph.get(&u) {
            for &v in callees {
                if !ctx.indices.contains_key(&v) {
                    self.strong_connect(ctx, v, ssa_ctx);
                    let u_low_link = *ctx.low_links.get(&u).unwrap();
                    let v_low_link = *ctx.low_links.get(&v).unwrap();
                    if v_low_link < u_low_link {
                        ctx.low_links.insert(u, v_low_link);
                    }
                } else if ctx.on_stack.contains(&v) {
                    compiler_log!(
                        trace,
                        stage,
                        "    [Tarjan] Found back edge from '{}' to '{}'",
                        ssa_ctx.functions[u].name,
                        ssa_ctx.functions[v].name
                    );
                    let u_low_link = *ctx.low_links.get(&u).unwrap();
                    let v_index = *ctx.indices.get(&v).unwrap();
                    if v_index < u_low_link {
                        ctx.low_links.insert(u, v_index);
                    }
                }
            }
        }

        if ctx.low_links[&u] == ctx.indices[&u] {
            let mut new_scc = Vec::new();
            loop {
                let w = ctx.stack.pop().unwrap();
                ctx.on_stack.remove(&w);
                new_scc.push(w);
                if w == u {
                    break;
                }
            }
            compiler_log!(
                trace,
                stage,
                "  [Tarjan] Found SCC: {:?}",
                new_scc
                    .iter()
                    .map(|r| &ssa_ctx.functions[*r].name)
                    .collect::<Vec<_>>()
            );
            ctx.sccs.push(new_scc);
        }
    }
}

fn get_builtin_function_names() -> HashSet<&'static str> {
    [
        "getint",
        "getch",
        "getarray",
        "putint",
        "putch",
        "putarray",
        "getfloat",
        "getfarray",
        "putfloat",
        "putfarray",
        "starttime",
        "stoptime",
        "_sysy_starttime",
        "_sysy_stoptime",
    ]
    .iter()
    .cloned()
    .collect()
}

// --- 临时辅助函数 (长期应移至 ssa/ir_impl.rs 或类似位置) ---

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
