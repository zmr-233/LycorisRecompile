use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

// --- 为了让指令可以作为 HashMap 的键，我们需要一个可哈希的表示 ---

/// 代表一个可以被消除的公共子表达式。
/// 我们只考虑没有副作用的纯计算指令。
///
/// 注意: 为了让这个枚举可以作为 HashMap 的键, 它需要实现 Hash, PartialEq, 和 Eq。
/// 这要求其所有成员也必须实现这些 trait。
#[derive(Clone, PartialEq, Eq, Hash, Debug)] // 添加 Debug 以便日志输出
enum CseExpression {
    /// 代表一个 `Instruction::Op`
    Op { op: Op, vals: Values },
    /// 代表一个 `Instruction::GetElemPtr`
    GetElemPtr { base: Value, path: Vec<GepStep> },
    /// 代表一个 `Instruction::LoadSymbol`
    LoadSymbol { symbol: SymbolRef },
    /// 新增: 代表一个 `Instruction::Load`
    Load { ptr: Value },
}

/// 检查一个 Op 是否是可交换的
fn is_commutative(op: Op) -> bool {
    matches!(
        op,
        Op::AddI
            | Op::MulI
            | Op::AddU
            | Op::MulU
            | Op::AddF
            | Op::MulF
            | Op::And
            | Op::Or
            | Op::Xor
            | Op::EqI
            | Op::NeI
            | Op::EqU
            | Op::NeU
            | Op::EqF
            | Op::NeF
            | Op::LogAnd
            | Op::LogOr
    )
}

impl CseExpression {
    /// 尝试从一个 SSA 指令创建一个可用于 CSE 的表达式。
    /// 如果指令有副作用或不适合 CSE，则返回 None。
    /// FIX: 这个函数现在需要一个 'replacements' 映射来解析规范值
    fn from_inst_canonical(
        inst: &Instruction,
        replacements: &HashMap<InstRef, Value>,
    ) -> Option<Self> {
        // 辅助函数，用于解析一个值到它的最终规范形式
        let resolve_value = |val: &Value| -> Value {
            let mut current = val.clone();
            while let Value::InstValue(inst_ref) = current {
                if let Some(replacement) = replacements.get(&inst_ref) {
                    current = replacement.clone();
                } else {
                    break;
                }
            }
            current
        };

        match inst {
            Instruction::Op { op, vals, .. } => {
                let mut canonical_vals =
                    Values(vals.0.iter().map(|v| resolve_value(v)).collect::<Vec<_>>());

                if is_commutative(*op) && canonical_vals.0.len() == 2 {
                    let mut h1 = std::collections::hash_map::DefaultHasher::new();
                    let mut h2 = std::collections::hash_map::DefaultHasher::new();
                    canonical_vals.0[0].hash(&mut h1);
                    canonical_vals.0[1].hash(&mut h2);
                    if h1.finish() > h2.finish() {
                        canonical_vals.0.swap(0, 1);
                    }
                }
                Some(CseExpression::Op {
                    op: *op,
                    vals: canonical_vals,
                })
            }
            Instruction::GetElemPtr { base, path, .. } => {
                let canonical_base = resolve_value(base);
                let canonical_path = path
                    .iter()
                    .map(|step| match step {
                        GepStep::Index { scale, idx } => GepStep::Index {
                            scale: *scale,
                            idx: resolve_value(idx),
                        },
                        _ => step.clone(),
                    })
                    .collect();

                Some(CseExpression::GetElemPtr {
                    base: canonical_base,
                    path: canonical_path,
                })
            }
            Instruction::LoadSymbol { symbol, .. } => {
                Some(CseExpression::LoadSymbol { symbol: *symbol })
            }
            // 新增: 将 Load 指令也视为可消除的表达式
            Instruction::Load { ptr, .. } => {
                let canonical_ptr = resolve_value(ptr);
                Some(CseExpression::Load { ptr: canonical_ptr })
            }
            _ => None,
        }
    }
}

/// 检查一个指令是否具有可能改变内存或控制流的副作用。
fn inst_has_side_effects(inst: &Instruction) -> bool {
    matches!(
        inst,
        Instruction::Store { .. }
            | Instruction::Alloc { .. }
            | Instruction::CallDirect { .. }
            | Instruction::CallClosure { .. }
            | Instruction::CallExtern { .. }
    )
}

// --- CSE Pass 的实现 ---

#[derive(Debug, Default, derive_new::new)]
pub struct CsePass;

impl CompilerPass for CsePass {
    fn name(&self) -> &'static str {
        "common-subexpression-elimination"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }
    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn std::io::Write) -> CEResult<()> {
        let ssa_ctx = ctx.ssa_context.as_ref().ok_or_else(|| {
            CompilerError::ssa_gen_error("No SSA Context found for writing after CsePass.")
        })?;

        write!(writer, "{}", ssa_ctx.format()).map_err(|e| {
            CompilerError::pipeline_error(format!("Failed to write SSA IR after CsePass: {}", e))
        })
    }
    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let stage = self.stage();
        compiler_log!(info, stage, "Running CsePass...");

        let ssa_ctx = ctx
            .ssa_context
            .as_mut()
            .ok_or_else(|| CompilerError::ssa_gen_error("SSA context not found for CsePass."))?;

        let mut changed = false;
        let func_refs: Vec<FnRef> = ssa_ctx.functions.keys().collect();

        for func_ref in func_refs {
            if !ssa_ctx.functions[func_ref].block_list.is_empty() {
                let mut runner = CseRunner::new(ssa_ctx, func_ref);
                changed |= runner.run();
            }
        }

        compiler_log!(info, stage, "CsePass finished. IR changed: {}", changed);
        Ok(())
    }
}

/// CSE 算法的核心执行器
struct CseRunner<'a> {
    ssa_ctx: &'a mut SSAContext,
    func_ref: FnRef,
}

impl<'a> CseRunner<'a> {
    fn new(ssa_ctx: &'a mut SSAContext, func_ref: FnRef) -> Self {
        Self { ssa_ctx, func_ref }
    }

    /// 对当前函数运行 CSE，持续迭代直到没有更多变化。
    pub fn run(&mut self) -> bool {
        let mut total_changed = false;
        loop {
            let mut changed_this_iteration = false;
            let block_list = self.ssa_ctx.functions[self.func_ref].block_list.clone();

            // 新增：在 CSE 之前运行强度削减
            for block_ref in &block_list {
                changed_this_iteration |= self.strength_reduce_block(*block_ref);
            }

            // 原有的 CSE 逻辑
            for block_ref in &block_list {
                changed_this_iteration |= self.run_on_block(*block_ref);
            }

            if changed_this_iteration {
                total_changed = true;
            } else {
                // 如果一次完整的迭代没有产生任何变化，则优化收敛，可以停止。
                break;
            }
        }
        total_changed
    }

    /// 新增函数：在基本块内进行强度削减。
    /// 目前只实现 X + X => X << 1。
    fn strength_reduce_block(&mut self, block_ref: BlockRef) -> bool {
        let mut changed = false;
        let mut transformations = Vec::new();
        let stage = CompilerStage::SSAOpt;

        // 阶段 1: 收集可转换的指令
        let block_insts = self.ssa_ctx.blocks[block_ref]
            .as_basic()
            .unwrap()
            .inst
            .clone();
        for inst_ref in block_insts {
            let func = &self.ssa_ctx.functions[self.func_ref];
            let inst = &func.instructions[inst_ref];

            if let Instruction::Op {
                op: Op::AddI,
                vals,
                ty,
            } = inst
            {
                if vals.0.len() == 2 && vals.0[0] == vals.0[1] {
                    compiler_log!(
                        debug,
                        stage,
                        "CSE/SR: Found pattern X+X at {:?}, planning to replace with X<<1.",
                        inst_ref
                    );
                    let new_inst_data = Instruction::Op {
                        ty: *ty,
                        op: Op::Shl,
                        vals: Values(vec![vals.0[0].clone(), Value::Int32(1)]),
                    };
                    transformations.push((inst_ref, new_inst_data));
                    changed = true;
                }
            }
        }

        if !changed {
            return false;
        }

        // 阶段 2: 应用转换
        // 我们直接修改指令内容，而不是替换引用，这样更简单高效。
        let func_mut = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
        for (inst_ref, new_inst_data) in transformations {
            if let Some(inst) = func_mut.instructions.get_mut(inst_ref) {
                *inst = new_inst_data;
            }
        }

        changed
    }

    /// 对单个基本块运行局部 CSE。
    fn run_on_block(&mut self, block_ref: BlockRef) -> bool {
        let stage = CompilerStage::SSAOpt; // For logging
        compiler_log!(
            debug,
            stage,
            "CSE: Running on block {:?} in function '{}'",
            block_ref,
            self.ssa_ctx.functions[self.func_ref].name
        );

        let mut available_expressions: HashMap<CseExpression, InstRef> = HashMap::new();
        let mut replacements: HashMap<InstRef, Value> = HashMap::new();
        let mut dead_insts = Vec::new();

        let func = &self.ssa_ctx.functions[self.func_ref];
        let block = self.ssa_ctx.blocks[block_ref].as_basic().unwrap().clone();

        // 1. 收集需要进行的替换
        for &inst_ref in &block.inst {
            let inst = &func.instructions[inst_ref];
            compiler_log!(trace, stage, "CSE:   Processing {:?}: {:?}", inst_ref, inst);

            if let Some(expr) = CseExpression::from_inst_canonical(inst, &replacements) {
                compiler_log!(trace, stage, "CSE:     -> Canonical expression: {:?}", expr);
                if let Some(&original_inst_ref) = available_expressions.get(&expr) {
                    compiler_log!(
                        trace,
                        stage,
                        "CSE:     -> HIT! Found existing expression from {:?}. Replacing {:?} with {:?}.",
                        original_inst_ref,
                        inst_ref,
                        original_inst_ref
                    );
                    replacements.insert(inst_ref, Value::InstValue(original_inst_ref));
                    dead_insts.push(inst_ref);
                } else {
                    compiler_log!(
                        trace,
                        stage,
                        "CSE:     -> MISS. Adding new expression to cache, produced by {:?}.",
                        inst_ref
                    );
                    available_expressions.insert(expr, inst_ref);
                }
            } else if inst_has_side_effects(inst) {
                compiler_log!(
                    warn,
                    stage,
                    "CSE:   Side-effect instruction {:?} found. Clearing available expressions cache.",
                    inst_ref
                );
                available_expressions.clear();
            } else {
                compiler_log!(
                    trace,
                    stage,
                    "CSE:   Skipping instruction {:?} (not a candidate for CSE).",
                    inst_ref
                );
            }
        }

        if replacements.is_empty() {
            compiler_log!(debug, stage, "CSE: No changes for block {:?}.", block_ref);
            return false;
        }

        compiler_log!(
            info,
            stage,
            "CSE: Applying {} replacements and removing {} dead instructions in block {:?}.",
            replacements.len(),
            dead_insts.len(),
            block_ref
        );

        // 2. 应用替换
        for (&old_inst, new_val) in &replacements {
            self.replace_all_uses_with(old_inst, new_val.clone());
        }

        // 3. 从块和函数中移除死指令
        let block = self
            .ssa_ctx
            .blocks
            .get_mut(block_ref)
            .unwrap()
            .as_basic_mut()
            .unwrap();
        let dead_set: std::collections::HashSet<InstRef> = dead_insts.iter().copied().collect();
        block.inst.retain(|inst| !dead_set.contains(inst));

        let func = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
        for inst_ref in dead_insts {
            func.instructions.remove(inst_ref);
        }

        true
    }

    /// 将函数中所有对 `old_inst_ref` 的使用替换为 `new_val`。
    fn replace_all_uses_with(&mut self, old_inst_ref: InstRef, new_val: Value) {
        let old_val = Value::InstValue(old_inst_ref);

        let func = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
        let inst_refs_to_update: Vec<InstRef> = func.instructions.keys().collect();
        for inst_ref in inst_refs_to_update {
            let inst = func.instructions.get_mut(inst_ref).unwrap();
            replace_uses_in_inst(inst, &old_val, &new_val);
        }

        let block_list = func.block_list.clone();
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

// --- 辅助函数 ---

/// 在指令内部替换对某个旧值的所有使用。
pub fn replace_uses_in_inst(inst: &mut Instruction, old_val: &Value, new_val: &Value) {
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

/// 计算一个值在指令中被使用的次数。
pub fn count_uses_in_inst(inst: &Instruction, val_to_find: &Value) -> usize {
    let mut count = 0;

    // 定义一个辅助闭包来检查单个值。
    // 它会可变地捕获 `count`。
    let mut count_in_val = |v: &Value| {
        if v == val_to_find {
            count += 1;
        }
    };

    // FIX: 移除嵌套的 `count_in_vals` 闭包，直接在 match 臂中循环。
    // 这可以避免对 `count_in_val` 的重叠可变借用。
    match inst {
        Instruction::Op { vals, .. } => {
            for v in &vals.0 {
                count_in_val(v);
            }
        }
        Instruction::CallDirect { args, .. } => {
            for v in &args.0 {
                count_in_val(v);
            }
        }
        Instruction::CallClosure { func, args, .. } => {
            count_in_val(func);
            for v in &args.0 {
                count_in_val(v);
            }
        }
        Instruction::CallExtern { args, .. } => {
            for v in &args.0 {
                count_in_val(v);
            }
        }
        Instruction::GetElemPtr { base, path, .. } => {
            count_in_val(base);
            for step in path {
                // 必须处理所有包含 Value 的 GepStep 变体
                match step {
                    GepStep::Index { idx, .. } => count_in_val(idx),
                    GepStep::Offset { offset } => count_in_val(offset),
                    _ => {} // Field 变体不包含 Value
                }
            }
        }
        Instruction::Store { ptr, val, .. } => {
            count_in_val(ptr);
            count_in_val(val);
        }
        Instruction::Load { ptr, .. } => count_in_val(ptr),
        _ => {} // Alloc, LoadSymbol 等没有值输入
    }
    count
}

/// 计算一个值在终止指令中被使用的次数。
pub fn count_uses_in_control(term: &Control, val_to_find: &Value) -> usize {
    let mut count = 0;
    let mut count_in_val = |v: &Value| {
        if v == val_to_find {
            count += 1;
        }
    };

    // FIX: 移除嵌套的 `count_in_vals` 闭包，直接在 match 臂中循环。
    match term {
        Control::Jump { args, .. } => {
            for v in &args.0 {
                count_in_val(v);
            }
        }
        Control::Branch {
            cond,
            then_args,
            else_args,
            ..
        } => {
            count_in_val(cond);
            for v in &then_args.0 {
                count_in_val(v);
            }
            for v in &else_args.0 {
                count_in_val(v);
            }
        }
        Control::Return { val } => {
            if let Some(v) = val {
                count_in_val(v);
            }
        }
        Control::Select { cond, .. } => count_in_val(cond),
        Control::Unreachable => {}
    }
    count
}
/// 在终止指令内部替换对某个旧值的所有使用。
pub fn replace_uses_in_control(term: &mut Control, old_val: &Value, new_val: &Value) {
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
