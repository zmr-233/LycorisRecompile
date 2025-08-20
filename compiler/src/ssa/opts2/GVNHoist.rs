//! GVN (Global Value Numbering) 驱动的代码提升优化
//!
//! 当一个等价的计算出现在了多个最终会汇合到同一点的不同执行路径上，
//! 就可以尝试将该计算“提升”到这些路径分叉之前的一个公共支配点上执行。
//!
//! **增强版**: 此版本包含过程间纯函数分析，能够安全地提升没有副作用的函数调用。
//!
//! 算法步骤:
//! 0. **纯函数分析**: 过程间分析，确定所有没有副作用的函数。
//! 1. **收集候选**: 遍历函数，对所有纯计算指令（包括对纯函数的调用）进行哈希和分组。
//! 2. **分析与提升**: 对每个拥有多个实例的计算组：
//!    a. **寻找提升点**: 使用支配树计算这些指令所在块的最近公共支配者 (LCA)。
//!    b. **安全性检查**: 确保计算的所有操作数在LCA点都是可用的（即其定义支配LCA）。
//!    c. **代码重写**: 如果安全，则在LCA块中插入新指令，并用别名替换所有旧的、冗余的计算。
//! 3. **清理**: 依赖后续的 DCE/DSE pass 来移除被别名替换后的死指令。

use crate::prelude::*;
use crate::ssa::call_graph::CallGraph;
use crate::ssa::function::Function;
use crate::ssa::inst_builder::InstBuilder;
use crate::ssa::{
    ctx::{CoreContext, FuncContext, FuncContexts},
    cursor::{Cursor, FuncCursor},
    ir::*,
};
// **新增**: 引入日志宏
use crate::ssa_log;
use std::collections::{HashMap, HashSet};

// --- 新增: 过程间纯函数分析 ---

/// **新增**: 本地辅助函数，用于判断二元操作是否可交换。
fn is_commutative(op: BinOp) -> bool {
    use crate::ssa::ir::BinOp::*;
    matches!(op, IAdd | IMul | IAnd | IOr | IXor | FAdd | FMul | Eq | Ne)
}

/// 检查函数名是否为已知的有副作用的sylib库函数。
fn is_sylib_function_with_side_effects(name: &str) -> bool {
    matches!(
        name,
        "getint"
            | "getch"
            | "getarray"
            | "getfloat"
            | "getfarray"
            | "putint"
            | "putch"
            | "putarray"
            | "putfloat"
            | "putfarray"
            | "putf"
            | "_sysy_starttime"
            | "_sysy_stoptime"
            | "starttime"
            | "stoptime"
    )
}

/// 负责分析并找出所有纯函数。
struct PurityAnalysis<'a> {
    func_ctxs: &'a FuncContexts,
    core_ctx: &'a CoreContext,
}

impl<'a> PurityAnalysis<'a> {
    fn new(func_ctxs: &'a FuncContexts, core_ctx: &'a CoreContext) -> Self {
        Self {
            func_ctxs,
            core_ctx,
        }
    }

    /// 运行分析并返回一个包含所有纯函数的集合。
    fn run(&self) -> CEResult<HashSet<FuncRef>> {
        ssa_log!(trace, "GVN PurityAnalysis: Starting...");
        let call_graph = CallGraph::build_from(self.func_ctxs)?;
        let mut functions_with_side_effects = HashSet::<FuncRef>::new();

        // 阶段 1: 局部扫描，找出直接包含副作用的函数
        ssa_log!(
            trace,
            "GVN PurityAnalysis: Phase 1 - Scanning for local side effects..."
        );
        for (func_ref, func_ctx) in self.func_ctxs.ctxs.iter() {
            if self.has_local_side_effects(&func_ctx.func) {
                ssa_log!(
                    trace,
                    "  - Function '{}' has local side effects.",
                    self.core_ctx.ref_name(func_ref)
                );
                functions_with_side_effects.insert(func_ref);
            }
        }
        ssa_log!(
            trace,
            "GVN PurityAnalysis: Found {} functions with initial side effects.",
            functions_with_side_effects.len()
        );

        // 阶段 2: 不动点迭代，通过调用图传播副作用
        ssa_log!(
            trace,
            "GVN PurityAnalysis: Phase 2 - Propagating side effects via call graph..."
        );
        let mut changed = true;
        let mut iteration = 0;
        while changed {
            iteration += 1;
            changed = false;
            ssa_log!(trace, "  - Iteration #{}", iteration);
            for (caller_ref, _) in self.func_ctxs.ctxs.iter() {
                if functions_with_side_effects.contains(&caller_ref) {
                    continue;
                }
                for &callee_ref in call_graph.callees(caller_ref) {
                    if functions_with_side_effects.contains(&callee_ref) {
                        ssa_log!(
                            trace,
                            "    - Marking '{}' as impure because it calls impure function '{}'.",
                            self.core_ctx.ref_name(caller_ref),
                            self.core_ctx.ref_name(callee_ref)
                        );
                        functions_with_side_effects.insert(caller_ref);
                        changed = true;
                        break; // 该函数已被污染，继续检查下一个
                    }
                }
            }
        }
        ssa_log!(
            trace,
            "GVN PurityAnalysis: Fixed-point iteration stabilized after {} rounds.",
            iteration
        );

        // 最终结果是所有函数中没有副作用的那些
        let pure_functions: HashSet<FuncRef> = self
            .func_ctxs
            .ctxs
            .keys()
            .filter(|func_ref| !functions_with_side_effects.contains(func_ref))
            .collect();

        ssa_log!(
            trace,
            "GVN PurityAnalysis: Found {} pure functions: {:?}",
            pure_functions.len(),
            pure_functions
                .iter()
                .map(|r| self.core_ctx.ref_name(*r))
                .collect::<Vec<_>>()
        );
        ssa_log!(trace, "GVN PurityAnalysis: Finished.");
        Ok(pure_functions)
    }

    /// 检查单个函数体是否包含具有副作用的指令。
    fn has_local_side_effects(&self, func: &Function) -> bool {
        for block in func.layout.blocks() {
            for inst in func.layout.block_insts(block) {
                let inst_data = &func.dfg.insts[inst];
                match inst_data {
                    InstructionData::ArrayPut { .. }
                    | InstructionData::Store { .. }
                    | InstructionData::GlobalScalarSet { .. } => {
                        return true;
                    }
                    InstructionData::Call {
                        func: callee_ref, ..
                    } => {
                        let callee_name = self.core_ctx.ref_name(*callee_ref);
                        if is_sylib_function_with_side_effects(callee_name) {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
        }
        false
    }
}

/// 规范化的、可哈希的表达式表示
#[derive(PartialEq, Eq, Hash, Clone, Debug)]
enum ValueExpression {
    Binary(BinOp, Value, Value),
    Unary(UnaryOp, Value),
    Cast(Type, Value),
    // 新增: 支持对纯函数的调用
    Call(FuncRef, Vec<Value>),
}

pub fn run_gvn_hoist_on_all(
    func_ctxs: &mut FuncContexts,
    core_ctx: &mut CoreContext,
) -> CEResult<bool> {
    ssa_log!(trace, "GVN Hoist: Starting pass on all functions.");
    // 在所有优化前，先进行一次全局的纯函数分析
    let purity_analyzer = PurityAnalysis::new(func_ctxs, core_ctx);
    let pure_functions = purity_analyzer.run()?;

    let mut total_changed = false;
    for func_ref in func_ctxs.ctxs.keys().collect::<Vec<_>>() {
        let mut func_ctx = func_ctxs.ctxs.remove(func_ref).unwrap();
        ssa_log!(
            trace,
            "GVN Hoist: Running on function '{}'.",
            func_ctx.func.name
        );
        let mut hoister = GvnHoister::new(&mut func_ctx, core_ctx, &pure_functions);
        if hoister.run()? {
            total_changed = true;
        }
        func_ctxs.ctxs.insert(func_ref, func_ctx);
    }

    ssa_log!(
        trace,
        "GVN Hoist: Pass finished. Total changes: {}.",
        total_changed
    );
    Ok(total_changed)
}

struct GvnHoister<'a> {
    func_ctx: &'a mut FuncContext,
    core_ctx: &'a mut CoreContext,
    // 新增: 引用纯函数分析的结果
    pure_functions: &'a HashSet<FuncRef>,
    changed: bool,
}

impl<'a> GvnHoister<'a> {
    fn new(
        func_ctx: &'a mut FuncContext,
        core_ctx: &'a mut CoreContext,
        pure_functions: &'a HashSet<FuncRef>,
    ) -> Self {
        Self {
            func_ctx,
            core_ctx,
            pure_functions,
            changed: false,
        }
    }

    fn run(&mut self) -> CEResult<bool> {
        // 阶段 1: 收集所有可提升的计算候选
        ssa_log!(trace, "  - Phase 1: Collecting candidate expressions...");
        let candidates = self.collect_candidates();
        ssa_log!(
            trace,
            "  - Found {} unique candidate expression groups.",
            candidates.len()
        );

        // 阶段 2: 对每个候选组进行提升分析
        ssa_log!(
            trace,
            "  - Phase 2: Analyzing and hoisting candidate groups..."
        );
        for (expr, insts) in candidates {
            if insts.len() > 1 {
                ssa_log!(
                    trace,
                    "    - Analyzing group for expr: {:?} with {} instances: {:?}",
                    expr,
                    insts.len(),
                    insts
                );
                self.try_hoist_group(insts);
            }
        }

        Ok(self.changed)
    }

    /// 阶段 1: 收集候选
    fn collect_candidates(&self) -> HashMap<ValueExpression, Vec<Inst>> {
        let mut candidates: HashMap<ValueExpression, Vec<Inst>> = HashMap::new();
        let func = &self.func_ctx.func;

        for block in func.layout.blocks() {
            for inst in func.layout.block_insts(block) {
                let inst_data = &func.dfg.insts[inst];

                if let Some(expr) = self.inst_to_expr(inst_data) {
                    candidates.entry(expr).or_default().push(inst);
                }
            }
        }
        candidates
    }

    /// 尝试提升一个计算组
    fn try_hoist_group(&mut self, insts: Vec<Inst>) {
        // 阶段 2a: 寻找提升点 (LCA)
        let hoist_block = match self.find_lca_for_insts(&insts) {
            Some(block) => {
                ssa_log!(trace, "      - Found LCA (hoist block): {}", block);
                block
            }
            None => {
                ssa_log!(trace, "      - Could not find a valid LCA. Skipping group.");
                return;
            }
        };

        // 获取表达式的规范形式
        let expr = {
            let first_inst_data = &self.func_ctx.func.dfg.insts[insts[0]];
            self.inst_to_expr(first_inst_data).unwrap()
        };

        // 提取操作数用于安全检查
        let operands = self.get_expr_operands(&expr);
        ssa_log!(trace, "      - Operands for safety check: {:?}", operands);

        // 阶段 2b: 安全性检查
        if !self.is_safe_to_hoist(&operands, hoist_block) {
            ssa_log!(trace, "      - Hoist is NOT safe. Skipping group.");
            return;
        }
        ssa_log!(trace, "      - Hoist is SAFE.");

        // 阶段 3: 执行代码重写
        ssa_log!(trace, "      - Performing hoist transformation...");
        self.perform_hoist(hoist_block, expr, insts);
        self.changed = true;
    }

    /// 执行提升变换
    fn perform_hoist(&mut self, hoist_block: Block, expr: ValueExpression, old_insts: Vec<Inst>) {
        // 1. 插入新指令
        let mut cursor = FuncCursor::new(&mut self.func_ctx.func, self.core_ctx);
        cursor.goto_first_insertion_point(hoist_block);
        ssa_log!(
            trace,
            "        - Inserting new instruction at the start of {}.",
            hoist_block
        );

        let hoisted_val = {
            let (inst, dfg) = match expr {
                ValueExpression::Binary(op, lhs, rhs) => cursor.ins().Binary(op, lhs, rhs),
                ValueExpression::Unary(op, val) => cursor.ins().Unary(op, val),
                ValueExpression::Cast(to, val) => cursor.ins().Cast(val, to),
                // 修改: 处理函数调用表达式
                ValueExpression::Call(func, args) => {
                    // **修复**: 直接访问 cursor.func.dfg 来获取 DFG 的可变引用
                    let args_vv = cursor.func.dfg.make_valuevec(&args);
                    cursor.ins().Call(func, args_vv)
                }
            };
            ssa_log!(trace, "        - Created new instruction: {}", inst);
            dfg.first_result(inst)
        };
        ssa_log!(
            trace,
            "        - New instruction produces value: {}",
            hoisted_val
        );

        // 2. 替换旧指令
        for inst in old_insts {
            let original_result = self.func_ctx.func.dfg.first_result(inst);
            ssa_log!(
                trace,
                "        - Replacing old inst {} (result {}) with an alias to {}.",
                inst,
                original_result,
                hoisted_val
            );
            self.func_ctx
                .func
                .dfg
                .change_to_alias(original_result, hoisted_val);
        }
    }

    /// 检查操作数是否支配提升点
    fn is_safe_to_hoist(&self, operands: &[Value], hoist_block: Block) -> bool {
        for &operand in operands {
            let resolved = self.func_ctx.func.dfg.resolve_aliases(operand);
            ssa_log!(
                trace,
                "        - Checking operand safety: {} (resolved from {})",
                resolved,
                operand
            );
            // **修复**: 同时获取定义块和值的种类 (指令结果 vs 块参数)
            let (def_block, is_inst_result) = match self.func_ctx.func.dfg.valuedata(resolved) {
                ValueData::Inst { inst, .. } => (self.func_ctx.func.layout.inst_block(*inst), true),
                ValueData::BlockParam { block, .. } => (Some(*block), false),
                _ => {
                    ssa_log!(trace, "          - Operand is a constant or global. Safe.");
                    continue; // 常量或全局变量，总是可用的
                }
            };

            if let Some(def_block) = def_block {
                ssa_log!(
                    trace,
                    "          - Defined in block {}. Hoist target is {}.",
                    def_block,
                    hoist_block
                );
                if def_block == hoist_block {
                    // **修复**: 只有当操作数是同一块内的指令结果时，提升才是不安全的。
                    // 如果是块参数，则是安全的。
                    if is_inst_result {
                        ssa_log!(
                            trace,
                            "          - UNSAFE: Operand is an instruction result defined in the same block we want to hoist to."
                        );
                        return false;
                    } else {
                        ssa_log!(
                            trace,
                            "          - SAFE: Operand is a block parameter of the hoist block."
                        );
                        continue; // 块参数在整个块中都可用，安全
                    }
                }
                if !self.func_ctx.domtree.dominates(def_block, hoist_block) {
                    ssa_log!(
                        trace,
                        "          - UNSAFE: Definition block {} does not dominate hoist block {}.",
                        def_block,
                        hoist_block
                    );
                    return false;
                }
                ssa_log!(
                    trace,
                    "          - SAFE: Definition block dominates hoist block."
                );
            }
        }
        true
    }

    /// 查找一组指令所在块的LCA
    fn find_lca_for_insts(&self, insts: &[Inst]) -> Option<Block> {
        let mut lca = self.func_ctx.func.layout.inst_block(insts[0])?;
        for &inst in &insts[1..] {
            let block = self.func_ctx.func.layout.inst_block(inst)?;
            lca = self.find_lca(lca, block)?;
        }
        Some(lca)
    }

    /// 查找两个块的LCA
    fn find_lca(&self, mut block_a: Block, mut block_b: Block) -> Option<Block> {
        let domtree = &self.func_ctx.domtree;
        let mut path_a = HashSet::new();

        let mut current = Some(block_a);
        while let Some(b) = current {
            path_a.insert(b);
            current = domtree.idom(b);
        }

        let mut current = Some(block_b);
        while let Some(b) = current {
            if path_a.contains(&b) {
                return Some(b);
            }
            current = domtree.idom(b);
        }
        None
    }

    /// 将指令转换为规范表达式
    fn inst_to_expr(&self, inst_data: &InstructionData) -> Option<ValueExpression> {
        let dfg = &self.func_ctx.func.dfg;
        match inst_data {
            InstructionData::Binary { op, lhs, rhs } => {
                let mut lhs = dfg.resolve_aliases(*lhs);
                let mut rhs = dfg.resolve_aliases(*rhs);
                // **修复**: 使用本地的 is_commutative 辅助函数
                if is_commutative(*op) {
                    if lhs > rhs {
                        std::mem::swap(&mut lhs, &mut rhs);
                    }
                }
                Some(ValueExpression::Binary(*op, lhs, rhs))
            }
            InstructionData::Unary { op, val } => {
                Some(ValueExpression::Unary(*op, dfg.resolve_aliases(*val)))
            }
            InstructionData::Cast { val, to } => {
                Some(ValueExpression::Cast(*to, dfg.resolve_aliases(*val)))
            }
            // 修改: 识别对纯函数的调用
            InstructionData::Call { func, args } => {
                if self.pure_functions.contains(func) {
                    let args_vec = dfg
                        .valuevec(*args)
                        .iter()
                        .map(|v| dfg.resolve_aliases(*v))
                        .collect();
                    Some(ValueExpression::Call(*func, args_vec))
                } else {
                    None // 有副作用的调用不是可提升的表达式
                }
            }
            _ => None,
        }
    }

    /// 从表达式中提取操作数
    fn get_expr_operands(&self, expr: &ValueExpression) -> Vec<Value> {
        match expr {
            ValueExpression::Binary(_, lhs, rhs) => vec![*lhs, *rhs],
            ValueExpression::Unary(_, val) => vec![*val],
            ValueExpression::Cast(_, val) => vec![*val],
            // 修改: 提取函数调用的参数
            ValueExpression::Call(_, args) => args.clone(),
        }
    }
}
