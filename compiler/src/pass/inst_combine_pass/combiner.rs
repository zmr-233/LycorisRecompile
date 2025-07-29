use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashMap, HashSet, VecDeque};

/// 指令合并与常量折叠 Pass。
///
/// 此 Pass 负责在编译时简化指令，它使用一个工作列表算法来迭代地应用优化，
/// 直到达到不动点。它只对没有副作用的“纯”指令进行操作。
#[derive(Debug, derive_new::new)]
pub struct InstCombinePass;

/// 指令合并的结果。
///
/// 允许优化将一条指令替换为一个常量值，或替换为一条全新的、更简单的指令。
#[derive(Debug)]
enum CombineResult {
    /// 用一个常量或已有的 SSA 值替换。
    ReplacedWith(Value),
    /// 用一条新创建的指令替换。
    ReplacedWithNewInst(Instruction),
}

impl CompilerPass for InstCombinePass {
    fn name(&self) -> &'static str {
        "inst-combine"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSAOpt
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        compiler_log!(
            info,
            self.stage(),
            "--- Running Instruction Combining Pass ---"
        );
        let ssa_ctx = ctx.ssa_context.as_mut().ok_or_else(|| {
            CompilerError::ssa_gen_error("SSA context not found for InstCombine pass.")
        })?;

        let func_refs: Vec<FnRef> = ssa_ctx.functions.keys().collect();
        for func_ref in func_refs {
            // FIX: 检查 block_list 而不是 blocks
            if ssa_ctx.functions[func_ref].block_list.is_empty() {
                continue;
            }
            compiler_log!(
                info,
                self.stage(),
                "Running InstCombine for function: '{}'",
                ssa_ctx.functions[func_ref].name
            );
            let mut combiner = InstCombiner::new(func_ref, ssa_ctx);
            combiner.run();
        }

        compiler_log!(
            info,
            self.stage(),
            "--- Finished Instruction Combining Pass ---"
        );
        Ok(())
    }

    fn write_output(
        &self,
        _ctx: &CompilerContext,
        _writer: &mut dyn std::io::Write,
    ) -> CEResult<()> {
        Ok(())
    }
}

/// 封装了在单个函数上执行指令合并的核心逻辑和状态。
struct InstCombiner<'a> {
    func_ref: FnRef,
    ssa_ctx: &'a mut SSAContext,
    worklist: VecDeque<InstRef>,
    insts_to_remove: HashSet<InstRef>,
    replacements: HashMap<InstRef, Value>,
}

impl<'a> InstCombiner<'a> {
    fn new(func_ref: FnRef, ssa_ctx: &'a mut SSAContext) -> Self {
        Self {
            func_ref,
            ssa_ctx,
            worklist: VecDeque::new(),
            insts_to_remove: HashSet::new(),
            replacements: HashMap::new(),
        }
    }

    fn run(&mut self) {
        // FIX: 遍历函数的 block_list，然后从全局上下文中获取块数据
        let func = &self.ssa_ctx.functions[self.func_ref];
        for &block_ref in &func.block_list {
            if let Some(bb) = self.ssa_ctx.blocks[block_ref].as_basic() {
                for &inst_ref in &bb.inst {
                    self.worklist.push_back(inst_ref);
                }
            }
        }

        while let Some(inst_ref) = self.worklist.pop_front() {
            if self.insts_to_remove.contains(&inst_ref) {
                continue;
            }

            let inst = self.ssa_ctx.functions[self.func_ref].instructions[inst_ref].clone();

            if let Some(result) = self.combine(&inst) {
                match result {
                    CombineResult::ReplacedWith(new_val) => {
                        self.replace_inst_with_value(inst_ref, new_val);
                    }
                    CombineResult::ReplacedWithNewInst(new_inst) => {
                        self.replace_inst_with_new_inst(inst_ref, new_inst);
                    }
                }
            }
        }

        self.sweep();
    }

    fn combine(&self, inst: &Instruction) -> Option<CombineResult> {
        if !self.is_pure(inst) {
            return None;
        }

        match inst {
            Instruction::Op { op, vals, ty } => {
                let operands = &vals.0;
                // --- 核心逻辑修复 ---
                // 根据操作码分发到不同的辅助函数。
                // 辅助函数返回 Option<Value> 或 Option<CombineResult>。
                // 在这里统一将 Option<Value> 包装成 Option<CombineResult>。
                match op {
                    // 这些函数只返回 Option<Value>
                    Op::AddI => self.combine_add(operands).map(CombineResult::ReplacedWith),
                    Op::SubI => self.combine_sub(operands).map(CombineResult::ReplacedWith),
                    Op::RemI => self.combine_rem(operands).map(CombineResult::ReplacedWith),
                    Op::And | Op::Or | Op::Xor => self
                        .combine_bitwise(operands, *op)
                        .map(CombineResult::ReplacedWith),
                    Op::Shl | Op::ShrI => self
                        .combine_shift(operands, *op)
                        .map(CombineResult::ReplacedWith),
                    Op::EqI | Op::NeI | Op::LtI | Op::LeI | Op::GtI | Op::GeI => self
                        .combine_icmp(operands, *op)
                        .map(CombineResult::ReplacedWith),
                    Op::Bitcast => self
                        .combine_bitcast(operands, *ty)
                        .map(CombineResult::ReplacedWith),
                    Op::Neg => self.combine_neg(operands).map(CombineResult::ReplacedWith),

                    // 这些函数可能返回新指令，所以它们直接返回 Option<CombineResult>
                    Op::MulI => self.combine_mul(operands, *ty),
                    Op::DivI => self.combine_div(operands),

                    _ => None,
                }
            }
            Instruction::GetElemPtr { base, path, ty } => self.combine_gep(base, path, *ty),
            _ => None,
        }
    }

    // --- 具体优化模式的实现 ---

    fn combine_add(&self, operands: &[Value]) -> Option<Value> {
        let v1 = &operands[0];
        let v2 = &operands[1];
        if let (Value::Int32(c1), Value::Int32(c2)) = (v1, v2) {
            return Some(Value::Int32(c1.wrapping_add(*c2)));
        }
        if let Value::Int32(0) = v2 {
            return Some(v1.clone());
        }
        if let Value::Int32(0) = v1 {
            return Some(v2.clone());
        }
        None
    }

    fn combine_sub(&self, operands: &[Value]) -> Option<Value> {
        let v1 = &operands[0];
        let v2 = &operands[1];
        if let (Value::Int32(c1), Value::Int32(c2)) = (v1, v2) {
            return Some(Value::Int32(c1.wrapping_sub(*c2)));
        }
        if let Value::Int32(0) = v2 {
            return Some(v1.clone());
        }
        if v1 == v2 {
            return Some(Value::Int32(0));
        }
        None
    }

    fn combine_mul(&self, operands: &[Value], result_ty: TypeRef) -> Option<CombineResult> {
        let v1 = &operands[0];
        let v2 = &operands[1];
        if let (Value::Int32(c1), Value::Int32(c2)) = (v1, v2) {
            return Some(CombineResult::ReplacedWith(Value::Int32(
                c1.wrapping_mul(*c2),
            )));
        }
        if let Value::Int32(1) = v2 {
            return Some(CombineResult::ReplacedWith(v1.clone()));
        }
        if let Value::Int32(1) = v1 {
            return Some(CombineResult::ReplacedWith(v2.clone()));
        }
        if let Value::Int32(0) = v2 {
            return Some(CombineResult::ReplacedWith(Value::Int32(0)));
        }
        if let Value::Int32(0) = v1 {
            return Some(CombineResult::ReplacedWith(Value::Int32(0)));
        }

        // --- 强度削减: mul x, 2^N -> shl x, N ---
        let check_and_replace = |val: &Value, other: &Value| {
            if let Value::Int32(c) = val {
                // 修复: i32 没有 is_power_of_two。需先检查正数，再转为 u32 调用。
                if *c > 0 && (*c as u32).is_power_of_two() {
                    let shift_amount = Value::Int32(c.trailing_zeros() as i32);
                    let new_inst = Instruction::Op {
                        ty: result_ty,
                        op: Op::Shl,
                        vals: Values(vec![other.clone(), shift_amount]),
                    };
                    return Some(CombineResult::ReplacedWithNewInst(new_inst));
                }
            }
            None
        };

        if let Some(res) = check_and_replace(v2, v1) {
            return Some(res);
        }
        if let Some(res) = check_and_replace(v1, v2) {
            return Some(res);
        }

        None
    }

    fn combine_div(&self, operands: &[Value]) -> Option<CombineResult> {
        let v1 = &operands[0];
        let v2 = &operands[1];
        if let (Value::Int32(c1), Value::Int32(c2)) = (v1, v2) {
            if *c2 != 0 {
                return Some(CombineResult::ReplacedWith(Value::Int32(
                    c1.wrapping_div(*c2),
                )));
            }
        }
        if let Value::Int32(1) = v2 {
            return Some(CombineResult::ReplacedWith(v1.clone()));
        }
        if v1 == v2 {
            if let Value::Int32(c) = v1 {
                if *c != 0 {
                    return Some(CombineResult::ReplacedWith(Value::Int32(1)));
                }
            }
        }

        // --- 强度削减: div x, 2^N -> shr x, N ---
        // **重要**: 此优化对于有符号整数仅在 x >= 0 时正确。
        // 例如: -5 / 2 = -2, 但 -5 >> 1 = -3。
        // 一个严谨的实现需要生成一个指令序列来处理负数，例如：
        //   tmp = x + (x >> 31) & (C-1)
        //   res = tmp >> N
        // 由于当前框架一次只能替换为一条指令，为保证绝对正确，我们暂时禁用此优化。
        // 在未来的工作中，可以扩展框架以支持一对多指令替换，或引入范围分析来证明 x >= 0。

        None
    }

    fn combine_rem(&self, operands: &[Value]) -> Option<Value> {
        let v1 = &operands[0];
        let v2 = &operands[1];
        if let (Value::Int32(c1), Value::Int32(c2)) = (v1, v2) {
            if *c2 != 0 {
                return Some(Value::Int32(c1.wrapping_rem(*c2)));
            }
        }
        if let Value::Int32(1) | Value::Int32(-1) = v2 {
            return Some(Value::Int32(0));
        }
        if v1 == v2 {
            if let Value::Int32(c) = v1 {
                if *c != 0 {
                    return Some(Value::Int32(0));
                }
            }
        }
        None
    }

    fn combine_shift(&self, operands: &[Value], op: Op) -> Option<Value> {
        let v1 = &operands[0];
        let v2 = &operands[1];

        if let (Value::Int32(c1), Value::Int32(c2)) = (v1, v2) {
            let result = match op {
                Op::Shl => c1.wrapping_shl(*c2 as u32),
                Op::ShrI => c1.wrapping_shr(*c2 as u32),
                _ => unreachable!(),
            };
            return Some(Value::Int32(result));
        }

        if let Value::Int32(0) = v2 {
            return Some(v1.clone());
        } // x << 0 -> x, x >> 0 -> x
        if let Value::Int32(0) = v1 {
            return Some(Value::Int32(0));
        } // 0 << x -> 0, 0 >> x -> 0

        None
    }

    fn combine_bitwise(&self, operands: &[Value], op: Op) -> Option<Value> {
        let v1 = &operands[0];
        let v2 = &operands[1];

        if let (Value::Int32(c1), Value::Int32(c2)) = (v1, v2) {
            let result = match op {
                Op::And => c1 & c2,
                Op::Or => c1 | c2,
                Op::Xor => c1 ^ c2,
                _ => unreachable!(),
            };
            return Some(Value::Int32(result));
        }

        match op {
            Op::And => {
                if v1 == v2 {
                    return Some(v1.clone());
                }
                if let Value::Int32(0) = v1 {
                    return Some(Value::Int32(0));
                }
                if let Value::Int32(0) = v2 {
                    return Some(Value::Int32(0));
                }
                if let Value::Int32(-1) = v1 {
                    return Some(v2.clone());
                }
                if let Value::Int32(-1) = v2 {
                    return Some(v1.clone());
                }
            }
            Op::Or => {
                if v1 == v2 {
                    return Some(v1.clone());
                }
                if let Value::Int32(0) = v1 {
                    return Some(v2.clone());
                }
                if let Value::Int32(0) = v2 {
                    return Some(v1.clone());
                }
                if let Value::Int32(-1) = v1 {
                    return Some(Value::Int32(-1));
                }
                if let Value::Int32(-1) = v2 {
                    return Some(Value::Int32(-1));
                }
            }
            Op::Xor => {
                if v1 == v2 {
                    return Some(Value::Int32(0));
                }
                if let Value::Int32(0) = v1 {
                    return Some(v2.clone());
                }
                if let Value::Int32(0) = v2 {
                    return Some(v1.clone());
                }
            }
            _ => {}
        }
        None
    }

    fn combine_icmp(&self, operands: &[Value], op: Op) -> Option<Value> {
        let v1 = &operands[0];
        let v2 = &operands[1];

        if let (Value::Int32(c1), Value::Int32(c2)) = (v1, v2) {
            let result = match op {
                Op::EqI => c1 == c2,
                Op::NeI => c1 != c2,
                Op::LtI => c1 < c2,
                Op::LeI => c1 <= c2,
                Op::GtI => c1 > c2,
                Op::GeI => c1 >= c2,
                _ => unreachable!(),
            };
            return Some(Value::Bool(result));
        }

        if v1 == v2 {
            let result = match op {
                Op::EqI | Op::LeI | Op::GeI => true,
                Op::NeI | Op::LtI | Op::GtI => false,
                _ => return None,
            };
            return Some(Value::Bool(result));
        }
        None
    }

    fn combine_bitcast(&self, operands: &[Value], to_ty: TypeRef) -> Option<Value> {
        let val = &operands[0];
        let from_ty = self.get_value_type(val).ok()?;
        if from_ty == to_ty {
            return Some(val.clone());
        }
        None
    }

    fn combine_neg(&self, operands: &[Value]) -> Option<Value> {
        let val = &operands[0];
        if let Value::InstValue(inner_inst_ref) = val {
            let func = &self.ssa_ctx.functions[self.func_ref];
            if let Instruction::Op {
                op: Op::Neg, vals, ..
            } = &func.instructions[*inner_inst_ref]
            {
                return Some(vals.0[0].clone());
            }
        }
        None
    }

    fn combine_gep(
        &self,
        base: &Value,
        path: &[GepStep],
        result_ty: TypeRef,
    ) -> Option<CombineResult> {
        // GEP simplification: gep ptr, 0 -> ptr (if types match)
        if path.len() == 1 {
            if let GepStep::Index {
                idx: Value::Int32(0),
                ..
            } = &path[0]
            {
                if self.get_value_type(base).ok()? == result_ty {
                    return Some(CombineResult::ReplacedWith(base.clone()));
                }
            }
        }

        // GEP folding: gep (gep base, path1), path2 -> gep base, [path1, path2]
        if let Value::InstValue(base_inst_ref) = base {
            let func = &self.ssa_ctx.functions[self.func_ref];
            if let Instruction::GetElemPtr {
                base: inner_base,
                path: inner_path,
                ..
            } = &func.instructions[*base_inst_ref]
            {
                let mut combined_path = inner_path.clone();
                combined_path.extend_from_slice(path);

                let new_inst = Instruction::GetElemPtr {
                    ty: result_ty,
                    base: inner_base.clone(),
                    path: combined_path,
                };
                return Some(CombineResult::ReplacedWithNewInst(new_inst));
            }
        }
        None
    }

    // --- 核心辅助函数 ---

    fn replace_inst_with_value(&mut self, inst_to_replace: InstRef, new_value: Value) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "  [InstCombine] Replacing {:?} with value {:?}",
            inst_to_replace,
            new_value
        );
        self.insts_to_remove.insert(inst_to_replace);
        self.replacements.insert(inst_to_replace, new_value);
        self.add_users_to_worklist(inst_to_replace);
    }

    fn replace_inst_with_new_inst(&mut self, inst_to_replace: InstRef, new_inst: Instruction) {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "  [InstCombine] Replacing {:?} with new instruction {:?}",
            inst_to_replace,
            new_inst
        );
        // FIX: 适配新的 IR 结构，分离对 function 和 blocks 的可变借用
        let new_inst_ref = self
            .ssa_ctx
            .functions
            .get_mut(self.func_ref)
            .unwrap()
            .instructions
            .insert(new_inst);

        // 将新指令插入到旧指令所在的基本块的相同位置
        let block_list = self.ssa_ctx.functions[self.func_ref].block_list.clone();
        for block_ref in block_list {
            let bb = self
                .ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap();
            if let Some(pos) = bb.inst.iter().position(|&r| r == inst_to_replace) {
                bb.inst.insert(pos, new_inst_ref);
                break;
            }
        }

        let new_value = Value::InstValue(new_inst_ref);
        self.insts_to_remove.insert(inst_to_replace);
        self.replacements.insert(inst_to_replace, new_value.clone());
        self.add_users_to_worklist(inst_to_replace);
        self.worklist.push_back(new_inst_ref);
    }

    fn add_users_to_worklist(&mut self, old_inst: InstRef) {
        let func = &self.ssa_ctx.functions[self.func_ref];
        let mut users_to_update = Vec::new();
        // 这是一个昂贵的操作，但在正确性上是必要的。
        // 更好的方法是维护一个 use-def 链。
        for (user_inst_ref, user_inst) in &func.instructions {
            for used_val in get_inst_uses(user_inst) {
                if let Value::InstValue(used_inst_ref) = used_val {
                    if *used_inst_ref == old_inst {
                        users_to_update.push(user_inst_ref);
                        break;
                    }
                }
            }
        }
        for user_ref in users_to_update {
            if !self.insts_to_remove.contains(&user_ref) {
                self.worklist.push_back(user_ref);
            }
        }
    }

    fn sweep(&mut self) {
        if self.insts_to_remove.is_empty() {
            return;
        }
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "  [InstCombine] Sweeping {} dead instructions...",
            self.insts_to_remove.len()
        );

        let replacements = self.replacements.clone();
        // FIX: 克隆 block_list 以避免在修改 ssa_ctx 时出现借用冲突
        let block_list = self.ssa_ctx.functions[self.func_ref].block_list.clone();

        // 阶段 1: 更新所有终止指令中的 uses
        for block_ref in &block_list {
            let bb = self
                .ssa_ctx
                .blocks
                .get_mut(*block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap();
            if let Some(term) = &mut bb.term {
                replace_uses_in_control(term, &replacements);
            }
        }

        // 阶段 2: 更新函数中所有指令的 uses
        let func = self.ssa_ctx.functions.get_mut(self.func_ref).unwrap();
        let inst_keys: Vec<InstRef> = func.instructions.keys().collect();
        for inst_ref in inst_keys {
            if self.insts_to_remove.contains(&inst_ref) {
                continue;
            }
            let inst = func.instructions.get_mut(inst_ref).unwrap();
            replace_uses_in_inst(inst, &replacements);
        }

        // 阶段 3: 从块中移除被标记为删除的指令
        for block_ref in block_list {
            let bb = self
                .ssa_ctx
                .blocks
                .get_mut(block_ref)
                .unwrap()
                .as_basic_mut()
                .unwrap();
            bb.inst
                .retain(|inst_ref| !self.insts_to_remove.contains(inst_ref));
        }
    }

    fn is_pure(&self, inst: &Instruction) -> bool {
        match inst {
            Instruction::Op { .. } | Instruction::GetElemPtr { .. } => true,
            Instruction::Load { .. } => true,
            Instruction::Store { .. }
            | Instruction::CallDirect { .. }
            | Instruction::CallClosure { .. }
            | Instruction::CallExtern { .. }
            | Instruction::Alloc { .. } => false,
            Instruction::LoadSymbol { .. } => true,
            _ => false,
        }
    }

    fn get_value_type(&self, val: &Value) -> CEResult<TypeRef> {
        match val {
            Value::Int32(_) => Ok(self.ssa_ctx.int32_ty),
            Value::Float32(_) => Ok(self.ssa_ctx.f32_ty),
            Value::Bool(_) => Ok(self.ssa_ctx.bool_ty),
            Value::Unit => Ok(self.ssa_ctx.unit_ty),
            Value::InstValue(inst_ref) => {
                let func = &self.ssa_ctx.functions[self.func_ref];
                let inst = &func.instructions[*inst_ref];
                inst.result_type().ok_or_else(|| {
                    CompilerError::ssa_gen_error(format!("指令 {:?} 不产生值", inst))
                })
            }
            Value::BlockParam(block_ref, index) => {
                // FIX: 从全局 ssa_ctx.blocks 获取块信息
                let block = self.ssa_ctx.blocks[*block_ref].as_basic().unwrap();
                Ok(block.params[*index])
            }
            _ => Err(CompilerError::ssa_gen_error(format!(
                "无法确定值的类型: {:?}",
                val
            ))),
        }
    }
}

// --- 全局辅助函数 ---

fn find_final_replacement(val: &Value, replacements: &HashMap<InstRef, Value>) -> Value {
    if let Value::InstValue(inst_ref) = val {
        if let Some(replacement) = replacements.get(inst_ref) {
            return find_final_replacement(replacement, replacements);
        }
    }
    val.clone()
}

fn get_inst_uses(inst: &Instruction) -> Vec<&Value> {
    let mut uses = Vec::new();
    match inst {
        Instruction::Op { vals, .. } => uses.extend(vals.0.iter()),
        Instruction::CallDirect { args, .. } => uses.extend(args.0.iter()),
        Instruction::CallClosure { func, args, .. } => {
            uses.push(func);
            uses.extend(args.0.iter());
        }
        Instruction::CallExtern { args, .. } => uses.extend(args.0.iter()),
        Instruction::GetElemPtr { base, path, .. } => {
            uses.push(base);
            for step in path {
                if let GepStep::Index { idx, .. } = step {
                    uses.push(idx);
                }
            }
        }
        Instruction::Load { ptr, .. } => uses.push(ptr),
        Instruction::Store { ptr, val, .. } => {
            uses.push(ptr);
            uses.push(val);
        }
        _ => {}
    }
    uses
}

fn replace_uses_in_inst(inst: &mut Instruction, replacements: &HashMap<InstRef, Value>) {
    let mut replace_in_values = |vals: &mut Values| {
        for v in &mut vals.0 {
            *v = find_final_replacement(v, replacements);
        }
    };

    match inst {
        Instruction::Op { vals, .. } => replace_in_values(vals),
        Instruction::CallDirect { args, .. } => replace_in_values(args),
        Instruction::CallClosure { func, args, .. } => {
            *func = find_final_replacement(func, replacements);
            replace_in_values(args);
        }
        Instruction::CallExtern { args, .. } => replace_in_values(args),
        Instruction::GetElemPtr { base, path, .. } => {
            *base = find_final_replacement(base, replacements);
            for step in path {
                if let GepStep::Index { idx, .. } = step {
                    *idx = find_final_replacement(idx, replacements);
                }
            }
        }
        Instruction::Load { ptr, .. } => {
            *ptr = find_final_replacement(ptr, replacements);
        }
        Instruction::Store { ptr, val, .. } => {
            *ptr = find_final_replacement(ptr, replacements);
            *val = find_final_replacement(val, replacements);
        }
        _ => {}
    }
}

fn replace_uses_in_control(term: &mut Control, replacements: &HashMap<InstRef, Value>) {
    let mut replace_in_values = |vals: &mut Values| {
        for v in &mut vals.0 {
            *v = find_final_replacement(v, replacements);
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
            *cond = find_final_replacement(cond, replacements);
            replace_in_values(then_args);
            replace_in_values(else_args);
        }
        Control::Return { val, .. } => {
            if let Some(v) = val {
                *v = find_final_replacement(v, replacements);
            }
        }
        Control::Select { cond, .. } => {
            *cond = find_final_replacement(cond, replacements);
        }
        Control::Unreachable => {}
    }
}
