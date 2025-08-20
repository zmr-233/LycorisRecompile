//! 循环不变量外提 (Loop Invariant Code Motion - LICM)
//!
//! 核心思想:
//! 将在循环中每次迭代都计算出相同结果的指令，移动到循环之前（Preheader）执行，以减少冗余计算。
//!
//! 算法流程:
//! 1. **过程间分析 (IPA)**: 在处理任何循环之前，先对整个程序进行一次过程间分析，
//!    确定每个函数是否是“只读”的（即没有副作用）。这个结果会被缓存。
//! 2. **遍历循环**: 按嵌套深度从内到外处理所有循环。这确保了内层循环的不变量被外提后，
//!    可能成为外层循环的不变量。
//! 3. **创建前置首部 (Preheader)**:
//!    - Preheader 是一个基本块，其唯一后继是循环头 (Header)。
//!    - 循环头所有来自循环外部的前驱，都将被重定向到 Preheader。
//!    - Preheader 是存放被外提代码的安全位置。
//!    - 如果一个合法的 Preheader 不存在，就创建一个。
//! 4. **识别不变量**:
//!    - 这是一个迭代过程，使用一个工作列表 (Worklist) 来寻找所有不变量。
//!    - **初始不变量**: 在循环外定义的 `Value` 或常量。
//!    - **迭代**: 一条指令如果其所有操作数都是不变量，那么它自身也成为不变量候选者。
//! 5. **检查安全性与外提**:
//!    - 对于一个不变量指令，必须满足安全性条件才能外提：
//!      a. **无副作用**: 指令不能修改内存状态、抛出异常或有其他副作用。`Call` 指令根据第1步的IPA结果判断。
//!      b. **支配性**: 指令的定义必须支配循环的所有出口。
//!    - 如果满足条件，就将指令从原位置移动到 Preheader 的末尾。
//! 6. **更新**: 指令移动后，其结果值对于循环来说就成为了一个新的已知不变量，继续迭代过程直到没有新的不变量可以被外提。

use crate::ssa::function::Function;
use crate::ssa::{
    ctx::{CoreContext, FuncContext, FuncContexts},
    cursor::{Cursor, FuncCursor},
    inst_builder::InstBuilder, // 导入 InstBuilder trait
    ir::*,
};
use crate::{prelude::*, ssa_log};
use std::collections::{HashMap, HashSet};

/// LICM 优化的主入口函数 (全局)
/// 注意：此优化现在需要访问所有函数上下文以进行过程间分析。
pub fn run_licm_on_all_funcs(func_ctxs: &mut FuncContexts, core_ctx: &mut CoreContext) -> bool {
    ssa_log!(
        info,
        "LICM: Starting Inter-procedural Analysis for all functions..."
    );
    // 1. 对所有函数进行一次性的过程间分析，以确定其属性（如：是否只读）。
    let func_attrs = FunctionAttributes::compute(func_ctxs, core_ctx);
    ssa_log!(info, "LICM: Inter-procedural Analysis complete.");

    let mut changed_any_function = false;

    // 获取所有函数的引用，避免借用冲突
    let func_refs: Vec<FuncRef> = func_ctxs.ctxs.keys().collect();

    for func_ref in func_refs {
        if let Some(func_ctx) = func_ctxs.ctxs.get_mut(func_ref) {
            let func_name = core_ctx.ref_name(func_ref).to_string();
            ssa_log!(
                debug,
                "LICM: Running on function '{}' ({:?})",
                func_name,
                func_ref
            );
            let mut licm = Licm::new(func_ctx, core_ctx, &func_attrs);
            if licm.run() {
                changed_any_function = true;
                ssa_log!(debug, "LICM: Changes made to function '{}'", func_name);
            } else {
                ssa_log!(trace, "LICM: No changes made to function '{}'", func_name);
            }
        }
    }
    changed_any_function
}

/// LICM 优化的入口函数 (单函数)
///
/// 这个版本接收一个预先计算好的 `FunctionAttributes`，
/// 只对单个函数执行LICM，并返回是否对该函数进行了修改。
pub fn run_licm_on_single_func(
    func_ctx: &mut FuncContext,
    core_ctx: &mut CoreContext,
    func_attrs: &FunctionAttributes,
) -> bool {
    let func_name = func_ctx.func.name.clone();
    ssa_log!(debug, "LICM: Running on single function '{}'", func_name);
    let mut licm = Licm::new(func_ctx, core_ctx, func_attrs);
    let changed = licm.run();
    if changed {
        ssa_log!(debug, "LICM: Changes made to function '{}'", func_name);
    } else {
        ssa_log!(trace, "LICM: No changes made to function '{}'", func_name);
    }
    changed
}

/// 存储通过过程间分析（IPA）计算出的函数属性。
#[derive(Debug)]
pub struct FunctionAttributes {
    /// 映射一个函数引用到它是否是只读的。
    is_readonly: RefSecMap<FuncRef, bool>,
}

impl FunctionAttributes {
    /// 对程序中的所有函数进行分析，计算它们的属性。
    pub fn compute(func_ctxs: &FuncContexts, core_ctx: &mut CoreContext) -> Self {
        ssa_log!(trace, "LICM-IPA: Starting FunctionAttributes computation.");
        let mut is_readonly = RefSecMap::new();
        let worklist: Vec<FuncRef> = func_ctxs.ctxs.keys().collect();
        let mut changed = true;

        // 初始化：假设所有函数都是只读的，除非它调用了外部函数或有明显的副作用。
        ssa_log!(
            trace,
            "LICM-IPA: Initializing readonly status based on local side effects."
        );
        for &func_ref in &worklist {
            let func_ctx = &func_ctxs.ctxs[func_ref];
            let has_obvious_side_effects = Self::has_local_side_effects(&func_ctx.func, core_ctx);
            is_readonly.insert(func_ref, !has_obvious_side_effects);
            ssa_log!(
                trace,
                "  - Func '{}' ({:?}): initially readonly = {}",
                core_ctx.ref_name(func_ref),
                func_ref,
                !has_obvious_side_effects
            );
        }

        // 不动点迭代：处理函数间的调用依赖。
        ssa_log!(
            trace,
            "LICM-IPA: Starting fixed-point iteration for call dependencies..."
        );
        let mut iter_count = 0;
        while changed {
            changed = false;
            iter_count += 1;
            ssa_log!(trace, "LICM-IPA: Iteration #{}", iter_count);
            for &func_ref in &worklist {
                if !is_readonly[func_ref] {
                    continue;
                }

                let func_ctx = &func_ctxs.ctxs[func_ref];
                for (_inst, inst_data) in func_ctx.func.dfg.insts.0.iter() {
                    if let InstructionData::Call { func: callee, .. } = inst_data {
                        let callee_is_readonly = is_readonly.get(*callee).copied().unwrap_or(false);
                        if !callee_is_readonly {
                            ssa_log!(
                                trace,
                                "  - Func '{}' is no longer readonly because it calls non-readonly func '{}' ({:?})",
                                core_ctx.ref_name(func_ref),
                                core_ctx.ref_name(*callee),
                                callee
                            );
                            is_readonly[func_ref] = false;
                            changed = true;
                            break;
                        }
                    }
                }
            }
        }
        ssa_log!(
            trace,
            "LICM-IPA: Fixed-point iteration finished after {} rounds.",
            iter_count
        );

        Self { is_readonly }
    }

    /// 检查一个函数自身（不考虑其调用的函数）是否有副作用。
    fn has_local_side_effects(func: &Function, core_ctx: &mut CoreContext) -> bool {
        for (_inst, inst_data) in func.dfg.insts.0.iter() {
            match inst_data {
                // 写内存或有其他副作用的指令
                InstructionData::Store { .. }
                | InstructionData::ArrayPut { .. }
                | InstructionData::GlobalScalarSet { .. }
                | InstructionData::ArrayAlloc { .. } => return true,

                // 调用外部函数被认为有副作用
                InstructionData::Call { func: callee, .. } => {
                    if core_ctx.ext_funcs.contains_key(*callee) {
                        let func_name = core_ctx.ref_name(*callee);
                        // 根据sylib.h，所有库函数都有副作用（I/O或修改内部状态）
                        match func_name {
                            "getint" | "getch" | "getarray" | "getfloat" | "getfarray"
                            | "putint" | "putch" | "putarray" | "putfloat" | "putfarray"
                            | "putf" | "starttime" | "stoptime" | "_sysy_starttime"
                            | "_sysy_stoptime" => return true,
                            _ => {
                                // 对于未知的外部函数，保守地认为有副作用
                                return true;
                            }
                        }
                    }
                }

                // 终结指令本身没有副作用，但尾调用需要检查
                InstructionData::ReturnCall { func: callee, .. } => {
                    if core_ctx.ext_funcs.contains_key(*callee) {
                        // 同样，假设所有外部函数的尾调用都有副作用
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// 查询一个函数是否是只读的。
    pub fn is_function_readonly(&self, func_ref: FuncRef) -> bool {
        self.is_readonly.get(func_ref).copied().unwrap_or(false)
    }
}

/// LICM 优化过程的结构体
struct Licm<'a> {
    func_ctx: &'a mut FuncContext,
    core_ctx: &'a mut CoreContext,
    func_attrs: &'a FunctionAttributes,
    /// 缓存循环的出口块
    loop_exits: HashMap<Loop, Vec<Block>>,
    /// 缓存循环的所有块
    loop_blocks: HashMap<Loop, HashSet<Block>>,
}

impl<'a> Licm<'a> {
    /// 创建一个新的 LICM 实例
    fn new(
        func_ctx: &'a mut FuncContext,
        core_ctx: &'a mut CoreContext,
        func_attrs: &'a FunctionAttributes,
    ) -> Self {
        Self {
            func_ctx,
            core_ctx,
            func_attrs,
            loop_exits: HashMap::new(),
            loop_blocks: HashMap::new(),
        }
    }

    /// 运行优化
    pub fn run(&mut self) -> bool {
        // 1. 按嵌套深度从大到小（由内向外）排序循环
        let mut loops: Vec<Loop> = self.func_ctx.loop_analysis.loops().collect();
        if loops.is_empty() {
            ssa_log!(
                trace,
                "LICM: No loops found in function '{}'. Skipping.",
                self.func_ctx.func.name
            );
            return false;
        }

        loops.sort_by_key(|&lp| {
            std::cmp::Reverse(self.func_ctx.loop_analysis.loop_level_of_loop(lp))
        });
        ssa_log!(
            trace,
            "LICM: Found {} loops. Processing order: {:?}",
            loops.len(),
            loops
        );

            let mut changed = false;
    
    for lp in loops {
        self.precompute_loop_info(lp);
        
        if self.process_loop(lp) {
            changed = true;
        }
    }

    // 移除所有重分析代码，让外部ctx.rs中的recompute_all_analyses负责重分析
    // 在LICM完成后，ctx.rs会自动调用recompute_all_analyses

    changed
    }

    /// 预计算并缓存循环的块集合和出口块集合
    fn precompute_loop_info(&mut self, lp: Loop) {
        let mut blocks = HashSet::new();
        let mut exits = Vec::new();
        let header = self.func_ctx.loop_analysis.loop_header(lp).unwrap();

        ssa_log!(
            trace,
            "LICM-Structure: Begin analyzing loop {:?} with header {:?}",
            lp,
            header
        );

        // 记录循环的backedges
        let mut backedges = Vec::new();
        for pred_info in self.func_ctx.cfg.pred_iter(header) {
            if self.func_ctx.loop_analysis.is_in_loop(pred_info.block, lp) {
                backedges.push(pred_info.block);
            }
        }
        ssa_log!(
            trace,
            "LICM-Structure: Loop {:?} has backedges from {:?}",
            lp,
            backedges
        );

        // 遍历函数中所有块来确定哪些属于当前循环
        for block in self.func_ctx.func.layout.blocks() {
            let in_loop = self.func_ctx.loop_analysis.is_in_loop(block, lp);
            if in_loop {
                blocks.insert(block);

                // 检查此块是否为出口块
                let mut has_exit_edge = false;
                for succ in self.func_ctx.cfg.succ_iter(block) {
                    let succ_in_loop = self.func_ctx.loop_analysis.is_in_loop(succ, lp);
                    ssa_log!(
                        trace,
                        "LICM-Structure:   Edge {:?} -> {:?}: in_loop={}",
                        block,
                        succ,
                        succ_in_loop
                    );

                    if !succ_in_loop {
                        has_exit_edge = true;
                        ssa_log!(
                            trace,
                            "LICM-Structure:   Found exit edge: {:?} -> {:?}",
                            block,
                            succ
                        );
                    }
                }

                if has_exit_edge {
                    exits.push(block);
                    ssa_log!(
                        trace,
                        "LICM-Structure:   Block {:?} is an exit block",
                        block
                    );
                }
            }
        }

        ssa_log!(
            trace,
            "LICM-Structure: Loop {:?} contains blocks: {:?}",
            lp,
            blocks
        );
        ssa_log!(
            trace,
            "LICM-Structure: Loop {:?} has exit blocks: {:?}",
            lp,
            exits
        );

        self.loop_blocks.insert(lp, blocks);
        self.loop_exits.insert(lp, exits);
    }
    /// 检查指令是否可以安全地预计算（即使不满足支配性条件）
        fn is_safe_to_precompute(&self, inst: Inst, lp: Loop) -> bool {
        let inst_data = &self.func_ctx.func.dfg.insts[inst];
        let loop_header = self.func_ctx.loop_analysis.loop_header(lp).unwrap();

        // 首先检查是否使用了循环头参数
        for &arg in &self.func_ctx.func.dfg.inst_args(inst) {
            let resolved_arg = self.func_ctx.func.dfg.resolve_aliases(arg);
            if let ValueData::BlockParam { block, .. } = *self.func_ctx.func.dfg.valuedata(resolved_arg) {
                if block == loop_header {
                    ssa_log!(
                        trace,
                        "LICM-Precompute: CANNOT precompute inst {:?} (uses loop header parameter {:?}).",
                        inst,
                        resolved_arg
                    );
                    return false;
                }
            }
        }

        // 然后进行原有的安全性检查
        let result = match inst_data {
            // 只考虑最安全的纯计算指令
            InstructionData::Binary { op, .. } => {
                // 排除可能导致除零的指令
                !matches!(op, BinOp::IDiv | BinOp::IMod | BinOp::FDiv | BinOp::FMod)
            }
            InstructionData::Unary { .. } => true,
            InstructionData::Cast { .. } => true,
            // 所有其他类型的指令都不安全进行预计算
            _ => false,
        };
        
        ssa_log!(
            trace,
            "LICM-Precompute: Final decision for inst {:?}: {}safe for precomputation",
            inst,
            if result { "" } else { "NOT " }
        );
        
        result
    }
    /// 处理单个循环
    fn process_loop(&mut self, lp: Loop) -> bool {
        let header = self.func_ctx.loop_analysis.loop_header(lp).unwrap();

        // 循环结构验证日志
        ssa_log!(trace, "LICM-Verify: Loop {:?} structure verification", lp);
        ssa_log!(trace, "LICM-Verify: - Header: {:?}", header);

        if let Some(blocks) = self.loop_blocks.get(&lp) {
            ssa_log!(
                trace,
                "LICM-Verify: - Loop contains {} blocks: {:?}",
                blocks.len(),
                blocks
            );

            // 验证头部
            if !blocks.contains(&header) {
                ssa_log!(
                    error,
                    "LICM-Verify: - ERROR: Header {:?} is not in loop blocks!",
                    header
                );
            }

            // 验证回边
            let mut has_backedge = false;
            for pred_info in self.func_ctx.cfg.pred_iter(header) {
                if blocks.contains(&pred_info.block) && pred_info.block != header {
                    has_backedge = true;
                    ssa_log!(
                        trace,
                        "LICM-Verify: - Found backedge: {:?} -> {:?}",
                        pred_info.block,
                        header
                    );
                }
            }

            if !has_backedge {
                ssa_log!(
                    error,
                    "LICM-Verify: - ERROR: No backedge found to header {:?}!",
                    header
                );
            }
        }

        if let Some(exits) = self.loop_exits.get(&lp) {
            ssa_log!(
                trace,
                "LICM-Verify: - Loop has {} exit blocks: {:?}",
                exits.len(),
                exits
            );

            // 验证出口是否在循环内且有外部后继
            for &exit in exits {
                if let Some(blocks) = self.loop_blocks.get(&lp) {
                    if !blocks.contains(&exit) {
                        ssa_log!(
                            error,
                            "LICM-Verify: - ERROR: Exit block {:?} is not in loop!",
                            exit
                        );
                    }

                    let mut has_outside_succ = false;
                    for succ in self.func_ctx.cfg.succ_iter(exit) {
                        if !blocks.contains(&succ) {
                            has_outside_succ = true;
                            ssa_log!(
                                trace,
                                "LICM-Verify: - Exit edge verified: {:?} -> {:?}",
                                exit,
                                succ
                            );
                        }
                    }

                    if !has_outside_succ {
                        ssa_log!(
                            error,
                            "LICM-Verify: - ERROR: Exit block {:?} has no outside successors!",
                            exit
                        );
                    }
                }
            }
        }

        ssa_log!(trace, "LICM: Processing {:?} with header {:?}", lp, header);
        ssa_log!(
            trace,
            "LICM-Process: Beginning loop processing for loop {:?}. Header={:?}, Exits={:?}",
            lp,
            header,
            self.loop_exits.get(&lp).map(|e| e.as_slice())
        );
        // 2. 查找或创建 Preheader
        let preheader = match self.find_or_create_preheader(lp, header) {
            Some(ph) => {
                ssa_log!(trace, "LICM: Using preheader {:?} for loop {:?}", ph, lp);
                ph
            }
            None => {
                ssa_log!(
                    warn,
                    "LICM: Failed to find or create preheader for loop {:?}. Aborting.",
                    lp
                );
                return false;
            }
        };

        // 3. 识别不变量并外提
        let mut invariant_values = self.find_initial_invariants(lp);
        ssa_log!(
            trace,
            "LICM: Initial invariant values for {:?}: {:?}",
            lp,
            invariant_values
        );

        let mut worklist: Vec<Inst> = self.collect_loop_instructions(lp);
        ssa_log!(
            trace,
            "LICM: Collected {} instructions in {:?} for hoisting consideration.",
            worklist.len(),
            lp
        );

        let mut made_change = false;
        let mut iter_count = 0;

        loop {
            iter_count += 1;
            ssa_log!(
                trace,
                "LICM: Hoisting iteration #{} for {:?}",
                iter_count,
                lp
            );
            let mut hoisted_this_iteration = false;
            let mut i = 0;
            while i < worklist.len() {
                let inst = worklist[i];
                ssa_log!(
                    trace,
                    "  - Checking inst {:?}: {:?}",
                    inst,
                    self.func_ctx.func.dfg.insts[inst]
                );
                if self.is_inst_invariant(inst, &invariant_values) {
                    ssa_log!(trace, "    - Inst {:?} is invariant.", inst);

                    // Case 1: 可以直接外提（满足支配性条件）
                    if self.can_hoist(inst, lp) {
                        ssa_log!(trace, "    - Inst {:?} is SAFE to hoist.", inst);
                        worklist.remove(i); // 从工作列表中移除

                        let results = self.func_ctx.func.dfg.inst_results(inst).to_vec();
                        ssa_log!(
                            info,
                            "LICM: Hoisting instruction {:?}: {:?} to preheader {:?}",
                            inst,
                            self.func_ctx.func.dfg.insts[inst],
                            preheader
                        );

                        // 使用Cursor安全地移动指令
                        let mut cursor = FuncCursor::new(&mut self.func_ctx.func, self.core_ctx);
                        cursor.goto_inst(inst);
                        cursor.remove_inst();
                        cursor.goto_bottom(preheader);
                        if let Some(term) = cursor.layout().last_inst(preheader) {
                            if cursor.function().dfg.insts[term].is_terminator() {
                                cursor.goto_inst(term);
                            }
                        }
                        cursor.insert_inst(inst);

                        ssa_log!(trace, "    - Hoisted. New invariant values: {:?}", results);
                        invariant_values.extend(results);

                        hoisted_this_iteration = true;
                        made_change = true;
                        continue; // 不增加 i，因为我们移除了一个元素
                    }
                    // Case 2: 不满足支配性但可以预计算
                   /*  else if self.is_safe_to_move(&self.func_ctx.func.dfg.insts[inst]) 
        && self.is_safe_to_precompute(inst, lp)  
                    {
                        ssa_log!(
                            trace,
                            "    - Inst {:?} cannot be hoisted due to dominance, but can be safely precomputed.",
                            inst
                        );
                        worklist.remove(i); // 从工作列表中移除

                        // 1. 获取指令数据和结果类型
                        let inst_data = self.func_ctx.func.dfg.insts[inst];
                        let inst_results = self.func_ctx.func.dfg.inst_results(inst).to_vec();
                        let result_types: Vec<Type> = inst_results
                            .iter()
                            .map(|v| self.func_ctx.func.dfg.value_type(*v))
                            .collect();

                        // 2. 在preheader中创建新的相同指令 - 全部使用cursor API
                        let mut cursor = FuncCursor::new(&mut self.func_ctx.func, self.core_ctx);
                        cursor.goto_bottom(preheader);
                        if let Some(term) = cursor.layout().last_inst(preheader) {
                            if cursor.function().dfg.insts[term].is_terminator() {
                                cursor.goto_inst(term);
                            }
                        }

                        // 使用cursor API创建新指令
                        let new_inst = {
                            // 临时克隆一份指令数据
                            let dfg = &mut cursor.func_mut().dfg;
                            let new_inst = dfg.make_inst(inst_data);
                            dfg.make_inst_results(new_inst, result_types);
                            new_inst
                        };
                        ssa_log!(
                            trace,
                            "LICM-Process: Creating precomputed instruction {:?} in preheader {:?} for original instruction {:?}",
                            new_inst,
                            preheader,
                            inst
                        );
                        // 插入指令
                        cursor.insert_inst(new_inst);

                        // 这里不需要再次设置指令结果
                        let new_results = self.func_ctx.func.dfg.inst_results(new_inst).to_vec();

                        ssa_log!(
                            info,
                            "LICM: Precomputing invariant instruction {:?}: {:?} in preheader {:?} as {:?}",
                            inst,
                            inst_data,
                            preheader,
                            new_inst
                        );

                        // 3. 使用别名将原指令结果映射到新指令结果
                        for (old_result, new_result) in inst_results.iter().zip(new_results.iter())
                        {
                            ssa_log!(
                                trace,
                                "LICM-Process: Aliasing original result {} to precomputed result {}",
                                old_result,
                                new_result
                            );
                            self.func_ctx
                                .func
                                .dfg
                                .change_to_alias(*old_result, *new_result);
                        }

                        ssa_log!(
                            trace,
                            "    - Precomputed. New invariant values: {:?}",
                            new_results
                        );
                        invariant_values.extend(new_results);

                        hoisted_this_iteration = true;
                        made_change = true;
                        continue; // 不增加 i，因为我们移除了一个元素
                    } */
                }
                i += 1;
            }

            if !hoisted_this_iteration {
                ssa_log!(
                    trace,
                    "LICM: No instructions hoisted in iteration #{}. Reached fixed point for {:?}.",
                    iter_count,
                    lp
                );
                break;
            }
        }

        made_change
    }

    /// 安全地查找或创建循环的 Preheader，正确处理块参数。
    fn find_or_create_preheader(&mut self, lp: Loop, header: Block) -> Option<Block> {
        let mut outside_preds = Vec::new();
        for pred_info in self.func_ctx.cfg.pred_iter(header) {
            let is_in_loop = self.is_in_loop(pred_info.block, lp);
            ssa_log!(
                trace,
                "LICM-Preheader: Header {:?} has predecessor {:?} (in_loop={})",
                header,
                pred_info.block,
                is_in_loop
            );

            if !is_in_loop {
                outside_preds.push(pred_info.block);
            }
        }
        ssa_log!(
            trace,
            "LICM-Preheader: Header {:?} has outside predecessors: {:?}",
            header,
            outside_preds
        );

        // Case 1: 已经存在一个完美的 Preheader
        if outside_preds.len() == 1 {
            let pred_block = outside_preds[0];
            let succ_count = self.func_ctx.cfg.succ_count(pred_block);
            ssa_log!(
                trace,
                "LICM-Preheader: Single outside predecessor {:?} has {} successors",
                pred_block,
                succ_count
            );

            if succ_count == 1 {
                ssa_log!(
                    trace,
                    "LICM-Preheader: Found existing perfect preheader: {:?}",
                    pred_block
                );
                return Some(pred_block);
            }
        }

        // Case 2: 需要创建 Preheader
        ssa_log!(
            trace,
            "LICM-Preheader: Creating a new preheader for header {:?}",
            header
        );
        let preheader = self.func_ctx.func.dfg.make_block();
        self.func_ctx.func.layout.insert_block(preheader, header);
        ssa_log!(
            trace,
            "LICM-Preheader: New preheader block is {:?}",
            preheader
        );

        // --- 正确处理块参数 ---
        let header_params = self.func_ctx.func.dfg.block_params(header).to_vec();
        if !header_params.is_empty() {
            ssa_log!(
                trace,
                "LICM-Preheader: Header has params {:?}, creating corresponding params for preheader.",
                header_params
            );
        }
        let mut preheader_args = Vec::new();
        for &p in &header_params {
            let ty = self.func_ctx.func.dfg.value_type(p);
            let new_param = self.func_ctx.func.dfg.append_block_param(preheader, ty);
            preheader_args.push(new_param);
        }

        {
            let mut cursor = FuncCursor::new(&mut self.func_ctx.func, self.core_ctx);
            cursor.goto_bottom(preheader);
            cursor.ins().jump(header, &preheader_args);
            ssa_log!(
                trace,
                "LICM-Preheader: Added jump from new preheader {:?} to header {:?} with args {:?}",
                preheader,
                header,
                preheader_args
            );
        }

        for &pred_block in &outside_preds {
            ssa_log!(
                trace,
                "LICM-Preheader: Rerouting predecessor {:?} to new preheader.",
                pred_block
            );
            let term_inst = self.func_ctx.func.layout.last_inst(pred_block).unwrap();
            let old_term_data = self.func_ctx.func.dfg.insts[term_inst];

            let new_term_data = match old_term_data {
                InstructionData::Jump { mut target } => {
                    if target.block == header {
                        target.set_block(preheader);
                    }
                    InstructionData::Jump { target }
                }
                InstructionData::Brif { cond, mut targets } => {
                    if targets[0].block == header {
                        targets[0].set_block(preheader);
                    }
                    if targets[1].block == header {
                        targets[1].set_block(preheader);
                    }
                    InstructionData::Brif { cond, targets }
                }
                
                _ => old_term_data,
            };

            if new_term_data != old_term_data {
                ssa_log!(
                    trace,
                    "  - Replacing terminator {:?} in {:?} from {:?} to {:?}",
                    term_inst,
                    pred_block,
                    old_term_data,
                    new_term_data
                );
                self.func_ctx
                    .func
                    .dfg
                    .replace_inst(term_inst, new_term_data);
            }
        }
        Some(preheader)
    }

    /// 收集循环中所有指令
    fn collect_loop_instructions(&self, lp: Loop) -> Vec<Inst> {
        let mut insts = Vec::new();
        if let Some(blocks) = self.loop_blocks.get(&lp) {
            for &block in blocks {
                insts.extend(self.func_ctx.func.layout.block_insts(block));
            }
        }
        insts
    }

    /// 查找初始不变量集合
    fn find_initial_invariants(&self, lp: Loop) -> HashSet<Value> {
        let mut invariants = HashSet::new();
        let loop_header = self.func_ctx.loop_analysis.loop_header(lp).unwrap();

        // 创建一个格式化器以便在日志中打印可读的IR
        let formatter =
            super::super::ir_fmt::FunctionFormatter::new(&self.func_ctx.func, self.core_ctx);

        ssa_log!(
            trace,
            "LICM-Invariant: Finding initial invariants for {:?} (Header: {:?})",
            lp,
            loop_header
        );

        for (value, value_data) in self.func_ctx.func.dfg.all_values().iter() {
            match value_data {
                // 对于指令结果，如果其定义在循环外，则为不变量
                ValueData::Inst { inst, .. } => {
                    if let Some(def_block) = self.func_ctx.func.layout.inst_block(*inst) {
                        if !self.is_in_loop(def_block, lp) {
                            ssa_log!(
                                trace,
                                "  - Found invariant (defined outside loop): {}",
                                formatter.format_value(value)
                            );
                            invariants.insert(value);
                        }
                    }
                }
                // 对于块参数，需要特殊处理
                ValueData::BlockParam { block, idx, .. } => {
                    // 如果参数不属于循环头，但其块在循环内（理论上不常见），则它不是不变量
                    if *block != loop_header && self.is_in_loop(*block, lp) {
                        continue;
                    }
                    // 如果参数属于循环外的块，则为不变量
                    if !self.is_in_loop(*block, lp) {
                        ssa_log!(
                            trace,
                            "  - Found invariant (block param outside loop): {}",
                            formatter.format_value(value)
                        );
                        invariants.insert(value);
                        continue;
                    }

                    // 如果参数属于循环头，检查其所有传入值
                    if *block == loop_header {
                        ssa_log!(
                            trace,
                            "  - Analyzing loop header parameter: {}",
                            formatter.format_value(value)
                        );
                        let mut is_loop_invariant = true;
                        let mut defining_value = None;

                        for pred_info in self.func_ctx.cfg.pred_iter(loop_header) {
                            let pred_block = pred_info.block;
                            let term_inst = pred_info.inst;
                            let term_data = &self.func_ctx.func.dfg.insts[term_inst];

                            let incoming_value = term_data
                                .branch_destination(&self.func_ctx.func.dfg.jump_tables)
                                .iter()
                                .find(|bc| bc.block == loop_header)
                                .and_then(|bc| {
                                    bc.args(&self.func_ctx.func.dfg.value_vecs)
                                        .get(*idx as usize)
                                })
                                .map(|&v| self.func_ctx.func.dfg.resolve_aliases(v));

                            if let Some(val) = incoming_value {
                                ssa_log!(
                                    trace,
                                    "    - From pred {:?}, incoming value is {}",
                                    pred_block,
                                    formatter.format_value(val)
                                );
                                // 如果前驱在循环外
                                if !self.is_in_loop(pred_block, lp) {
                                    ssa_log!(trace, "      - Predecessor is outside loop.");
                                    // 检查其传入值是否也在循环外定义
                                    if let ValueData::Inst { inst, .. } =
                                        self.func_ctx.func.dfg.valuedata(val)
                                    {
                                        if let Some(def_block) =
                                            self.func_ctx.func.layout.inst_block(*inst)
                                        {
                                            if self.is_in_loop(def_block, lp) {
                                                ssa_log!(
                                                    trace,
                                                    "      - FAIL: Incoming value {} is defined inside the loop at {:?}.",
                                                    formatter.format_value(val),
                                                    def_block
                                                );
                                                is_loop_invariant = false;
                                                break;
                                            }
                                        }
                                    }
                                    // 检查是否所有外部传入值都相同
                                    if let Some(def_val) = defining_value {
                                        if def_val != val {
                                            ssa_log!(
                                                trace,
                                                "      - FAIL: Incoming value {} differs from previous external value {}.",
                                                formatter.format_value(val),
                                                formatter.format_value(def_val)
                                            );
                                            is_loop_invariant = false;
                                            break;
                                        }
                                    } else {
                                        ssa_log!(
                                            trace,
                                            "      - OK: Storing first external defining value {}.",
                                            formatter.format_value(val)
                                        );
                                        defining_value = Some(val);
                                    }
                                } else {
                                    // 如果前驱在循环内（回边）
                                    ssa_log!(
                                        trace,
                                        "      - Predecessor is a back-edge from within the loop."
                                    );
                                    // 其传入值必须是参数自身
                                    if val != value {
                                        ssa_log!(
                                            trace,
                                            "      - FAIL: Back-edge value {} is not the parameter {} itself.",
                                            formatter.format_value(val),
                                            formatter.format_value(value)
                                        );
                                        is_loop_invariant = false;
                                        break;
                                    }
                                    ssa_log!(
                                        trace,
                                        "      - OK: Back-edge value is the parameter itself."
                                    );
                                }
                            } else {
                                ssa_log!(
                                    warn,
                                    "      - FAIL: Could not find incoming value for param index {} from pred {:?}.",
                                    idx,
                                    pred_block
                                );
                                is_loop_invariant = false;
                                break;
                            }
                        }

                        if is_loop_invariant {
                            ssa_log!(
                                trace,
                                "  - SUCCESS: Loop header parameter {} is determined to be invariant.",
                                formatter.format_value(value)
                            );
                               // BUG: Do not add. A block param is only valid in its own block.
                            // Hoisting an instruction that uses it would be an out-of-scope error.
                            // invariants.insert(value);
                            // 这是正确的吗>
                        } else {
                            ssa_log!(
                                trace,
                                "  - FAIL: Loop header parameter {} is NOT invariant after checking all predecessors.",
                                formatter.format_value(value)
                            );
                        }
                    }
                }
                // 对于常量和全局符号，它们总是初始不变量
                ValueData::Const { .. } | ValueData::GlobalSymbol { .. } => {
                    ssa_log!(
                        trace,
                        "  - Found invariant (const/global): {}",
                        formatter.format_value(value)
                    );
                    invariants.insert(value);
                }
                // 别名和Union不直接作为不变量，它们的原始值会被处理
                ValueData::Alias { .. } | ValueData::Union { .. } => {}
            }
        }
        ssa_log!(
            trace,
            "LICM-Invariant: Finished. Final initial invariants: {:?}",
            invariants
                .iter()
                .map(|v| formatter.format_value(*v))
                .collect::<Vec<_>>()
        );
        invariants
    }

    /// 检查指令是否是循环不变量
    fn is_inst_invariant(&self, inst: Inst, invariant_values: &HashSet<Value>) -> bool {
        let inst_data = &self.func_ctx.func.dfg.insts[inst];
        if inst_data.is_terminator() {
            ssa_log!(trace, "    - Decision: NOT invariant (is a terminator).");
            return false;
        }
        for &arg in &self.func_ctx.func.dfg.inst_args(inst) {
            let resolved_arg = self.func_ctx.func.dfg.resolve_aliases(arg);
            if !invariant_values.contains(&resolved_arg) {
                ssa_log!(
                    trace,
                    "    - Decision: NOT invariant (argument {:?} is not invariant).",
                    resolved_arg
                );
                return false;
            }
        }
        true
    }

    /// 检查指令是否可以安全地外提
    /// 检查指令是否可以安全地外提
fn can_hoist(&self, inst: Inst, lp: Loop) -> bool {
    let inst_data = &self.func_ctx.func.dfg.insts[inst];
    let inst_block = self.func_ctx.func.layout.inst_block(inst).unwrap();
    let loop_header = self.func_ctx.loop_analysis.loop_header(lp).unwrap();

    ssa_log!(trace, "LICM-Hoist: Checking if inst {:?} in block {:?} can be hoisted", inst, inst_block);



        // 1. 副作用条件
        if !self.is_safe_to_move(inst_data) {
            ssa_log!(
                trace,
                "LICM-Hoist: Decision: CANNOT hoist inst {:?} (not safe to move).",
                inst
            );
            return false;
        }

        // 2. 支配性条件
        if let Some(exit_blocks) = self.loop_exits.get(&lp) {
            ssa_log!(
                trace,
                "LICM-Hoist: Checking dominance against {} exit blocks",
                exit_blocks.len()
            );

            for &exit_block in exit_blocks {
                let dominates = self.func_ctx.domtree.dominates(inst_block, exit_block);
                ssa_log!(
                    trace,
                    "LICM-Hoist:   - Block {:?} {}dominates exit block {:?}",
                    inst_block,
                    if dominates { "" } else { "does NOT " },
                    exit_block
                );

                if !dominates {
                    ssa_log!(
                        trace,
                        "LICM-Hoist: Decision: CANNOT hoist inst {:?} (defining block {:?} does not dominate exit block {:?}).",
                        inst,
                        inst_block,
                        exit_block
                    );
                    return false;
                }
            }

            ssa_log!(
                trace,
                "LICM-Hoist: Decision: CAN hoist inst {:?} (dominates all exit blocks).",
                inst
            );
            return true;
        } else {
            ssa_log!(
                warn,
                "LICM-Hoist: Decision: CANNOT hoist inst {:?} (could not find exit blocks for {:?}).",
                inst,
                lp
            );
            return false;
        }
    }

    /// 检查指令是否无副作用，可以安全移动
    fn is_safe_to_move(&self, inst_data: &InstructionData) -> bool {
        match inst_data {
            InstructionData::Binary { .. }
            | InstructionData::Unary { .. }
            | InstructionData::Cast { .. }
            | InstructionData::ArraySlice { .. }
            | InstructionData::GlobalAddr { .. }
            | InstructionData::StackAddr { .. } => true,
            InstructionData::Load { .. }
            | InstructionData::ArrayGet { .. }
            | InstructionData::GlobalScalarGet { .. } => false,

            InstructionData::Store { .. }
            | InstructionData::ArrayPut { .. }
            | InstructionData::GlobalScalarSet { .. }
            | InstructionData::ArrayAlloc { .. } => false,
            InstructionData::Call { func, .. } => self.func_attrs.is_function_readonly(*func),
            InstructionData::ReturnCall { .. }
            | InstructionData::Jump { .. }
            | InstructionData::Brif { .. }
            | InstructionData::BranchTable { .. }
            | InstructionData::Return { .. }
            | InstructionData::Unreachable => false,
        }
    }

    /// 辅助函数，判断一个块是否在循环内
    fn is_in_loop(&self, block: Block, lp: Loop) -> bool {
        self.loop_blocks
            .get(&lp)
            .map_or(false, |blocks| blocks.contains(&block))
    }
}
