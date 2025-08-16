//! GVN (Global Value Numbering) 驱动的代码提升优化
//!
//! 当一个等价的计算出现在了多个最终会汇合到同一点的不同执行路径上时，
//! 就可以尝试将该计算“提升”到这些路径分叉之前的一个公共支配点上执行。
//!
//! 算法步骤:
//! 1. **收集候选**: 遍历函数，使用一个规范化的表达式结构对所有纯计算指令进行哈希和分组。
//! 2. **分析与提升**: 对每个拥有多个实例的计算组：
//!    a. **寻找提升点**: 使用支配树计算这些指令所在块的最近公共支配者 (LCA)。
//!    b. **安全性检查**: 确保计算的所有操作数在LCA点都是可用的（即其定义支配LCA）。
//!    c. **代码重写**: 如果安全，则在LCA块中插入新指令，并用别名替换所有旧的、冗余的计算。
//! 3. **清理**: 依赖后续的 DCE/DSE pass 来移除被别名替换后的死指令。

use crate::prelude::*;
use crate::ssa::inst_builder::InstBuilder;
use crate::ssa::{
    ctx::{CoreContext, FuncContext},
    cursor::{Cursor, FuncCursor},
    ir::*,
};
use std::collections::{HashMap, HashSet};

/// 规范化的、可哈希的表达式表示
#[derive(PartialEq, Eq, Hash, Clone, Debug)]
enum ValueExpression {
    Binary(BinOp, Value, Value),
    Unary(UnaryOp, Value),
    Cast(Type, Value),
}

pub fn run_gvn_hoist(func_ctx: &mut FuncContext, core_ctx: &mut CoreContext) -> CEResult<bool> {
    let mut hoister = GvnHoister::new(func_ctx, core_ctx);
    hoister.run()
}

struct GvnHoister<'a> {
    func_ctx: &'a mut FuncContext,
    core_ctx: &'a mut CoreContext,
    changed: bool,
}

impl<'a> GvnHoister<'a> {
    fn new(func_ctx: &'a mut FuncContext, core_ctx: &'a mut CoreContext) -> Self {
        Self {
            func_ctx,
            core_ctx,
            changed: false,
        }
    }

    fn run(&mut self) -> CEResult<bool> {
        // 阶段 1: 收集所有可提升的计算候选
        let candidates = self.collect_candidates();

        // 阶段 2: 对每个候选组进行提升分析
        for (_expr, insts) in candidates {
            if insts.len() > 1 {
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
            Some(block) => block,
            None => return,
        };

        // 获取表达式的规范形式
        let expr = {
            let first_inst_data = &self.func_ctx.func.dfg.insts[insts[0]];
            // unwrap是安全的，因为我们只处理能转换为表达式的指令
            self.inst_to_expr(first_inst_data).unwrap()
        };

        // 提取操作数用于安全检查
        let operands = self.get_expr_operands(&expr);

        // 阶段 2b: 安全性检查
        if !self.is_safe_to_hoist(&operands, hoist_block) {
            return;
        }

        // 阶段 3: 执行代码重写
        self.perform_hoist(hoist_block, expr, insts);
        self.changed = true;
    }

    /// 执行提升变换
    fn perform_hoist(&mut self, hoist_block: Block, expr: ValueExpression, old_insts: Vec<Inst>) {
        // 1. 插入新指令
        let mut cursor = FuncCursor::new(&mut self.func_ctx.func, self.core_ctx);

        // **修复**: 必须插入到块的开头，以保证定义支配(dominate)所有使用点。
        // 这是SSA优化的核心要求。
        cursor.goto_first_insertion_point(hoist_block);

        let hoisted_val = {
            let (inst, dfg) = match expr {
                ValueExpression::Binary(op, lhs, rhs) => cursor.ins().Binary(op, lhs, rhs),
                ValueExpression::Unary(op, val) => cursor.ins().Unary(op, val),
                ValueExpression::Cast(to, val) => cursor.ins().Cast(val, to),
            };
            dfg.first_result(inst)
        };

        // 2. 替换旧指令
        for inst in old_insts {
            let original_result = self.func_ctx.func.dfg.first_result(inst);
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
            let def_block = match self.func_ctx.func.dfg.valuedata(resolved) {
                ValueData::Inst { inst, .. } => self.func_ctx.func.layout.inst_block(*inst),
                ValueData::BlockParam { block, .. } => Some(*block),
                _ => None, // 常量或全局变量，总是可用的
            };

            if let Some(def_block) = def_block {
                // **修复**: 增强安全性检查
                // 1. 如果定义块和提升块是同一个块，那么提升是不安全的。
                //    因为我们将指令移动到块的开头，这几乎肯定会发生在块内定义之前。
                if def_block == hoist_block {
                    return false;
                }
                // 2. 对于不同的块，执行标准的支配检查。
                if !self.func_ctx.domtree.dominates(def_block, hoist_block) {
                    return false;
                }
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

        // 收集从 block_a 到根的路径
        let mut current = Some(block_a);
        while let Some(b) = current {
            path_a.insert(b);
            current = domtree.idom(b);
        }

        // 从 block_b 向上走，第一个在路径上的点就是LCA
        let mut current = Some(block_b);
        while let Some(b) = current {
            if path_a.contains(&b) {
                return Some(b);
            }
            current = domtree.idom(b);
        }
        None // 如果块不可达，可能找不到
    }

    /// 将指令转换为规范表达式
    fn inst_to_expr(&self, inst_data: &InstructionData) -> Option<ValueExpression> {
        let dfg = &self.func_ctx.func.dfg;
        match inst_data {
            InstructionData::Binary { op, lhs, rhs } => {
                let mut lhs = dfg.resolve_aliases(*lhs);
                let mut rhs = dfg.resolve_aliases(*rhs);
                // 规范化可交换操作
                if matches!(
                    op,
                    BinOp::IAdd
                        | BinOp::IMul
                        | BinOp::FAdd
                        | BinOp::FMul
                        | BinOp::Eq
                        | BinOp::Ne
                        | BinOp::IAnd
                        | BinOp::IOr
                        | BinOp::IXor
                        | BinOp::And
                        | BinOp::Or
                ) {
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
            _ => None,
        }
    }

    /// 从表达式中提取操作数
    fn get_expr_operands(&self, expr: &ValueExpression) -> Vec<Value> {
        match expr {
            ValueExpression::Binary(_, lhs, rhs) => vec![*lhs, *rhs],
            ValueExpression::Unary(_, val) => vec![*val],
            ValueExpression::Cast(_, val) => vec![*val],
        }
    }
}
