use crate::{
    compiler_log, // 导入日志宏
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashMap, HashSet};

/// 定义指针的来源，这是别名分析的核心。
/// 如果两个指针的来源不同，它们就不会产生别名。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PointerOrigin {
    /// 指针来源于一个特定的栈分配指令 (`Alloc`)。
    /// 每个 `Alloc` 指令都创建一个唯一的、不与任何其他 `Alloc` 别名的内存区域。
    Stack(InstRef),

    /// 指针来源于一个特定的全局变量。
    /// 每个全局变量都是一个独立的内存区域。
    Global(SymbolRef),

    /// 指针的来源未知或逃逸。
    /// 这包括：
    /// - 从函数参数传入的指针。
    /// - 从内存中加载出的指针。
    /// - 从函数调用返回的指针。
    /// - 从具有不同来源的指针合并而来的 Phi 节点。
    /// - 无法追踪来源的指针（例如，经过了复杂的算术运算或类型转换）。
    /// 所有具有此来源的指针都将被保守地放入同一个“万能”别名集中，
    /// 因为它们可能指向任何地方。
    Escaping,
}

/// 别名分析器。
///
/// 它的主要任务是遍历一个函数的所有指令，并将每个内存访问指令
/// (Load, Store, Call) 划分到不同的别名集 (Alias Set) 中。
///
/// 分析逻辑：
/// 1. 追踪每个指针值 (`Value`) 的来源 (`PointerOrigin`)。
/// 2. 具有相同来源的指针访问被放入同一个别名集。
/// 3. 函数调用 (`Call*`) 被认为是内存访问指令，因为它们可能具有未知的内存副作用。
///    一个函数调用会与所有全局变量和所有逃逸指针产生别名，因此它会被添加到
///    所有这些对应的别名集中。
pub struct AliasAnalysis<'a> {
    func: &'a Function,
    // FIX: 需要 ssa_ctx 来访问全局块存储
    ssa_ctx: &'a SSAContext,
    /// 缓存已计算的指针来源，避免重复计算。
    origin_cache: HashMap<Value, PointerOrigin>,
    /// 在递归追踪指针来源时，用于检测环路。
    visited_in_path: HashSet<Value>,
    /// 预先计算好的前驱图，用于分析块参数 (Phi 节点)。
    predecessors: HashMap<BlockRef, Vec<BlockRef>>,
}

/// 从一个块的终止指令获取其所有后继块。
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

/// 为一个函数构建前驱图。
/// FIX: 需要 ssa_ctx
fn get_predecessors(func: &Function, ssa_ctx: &SSAContext) -> HashMap<BlockRef, Vec<BlockRef>> {
    let mut predecessors = HashMap::<BlockRef, Vec<BlockRef>>::new();
    // FIX: 遍历 block_list
    for &block_ref in &func.block_list {
        // FIX: 从全局 ssa_ctx.blocks 获取块
        if let Some(bb) = ssa_ctx.blocks[block_ref].as_basic() {
            if let Some(term) = &bb.term {
                for succ in get_successors(term) {
                    predecessors.entry(succ).or_default().push(block_ref);
                }
            }
        }
    }
    predecessors
}

impl<'a> AliasAnalysis<'a> {
    /// 创建一个新的别名分析器实例。
    // FIX: 接收 ssa_ctx
    pub fn new(func: &'a Function, ssa_ctx: &'a SSAContext) -> Self {
        // FIX: 传递 ssa_ctx
        let predecessors = get_predecessors(func, ssa_ctx);
        Self {
            func,
            ssa_ctx,
            origin_cache: HashMap::new(),
            visited_in_path: HashSet::new(),
            predecessors,
        }
    }

    /// 运行别名分析，并返回计算出的别名集。
    /// 结果是一个从别名集 ID 到该集合中所有指令引用的映射。
    pub fn run(&mut self) -> HashMap<AliasSetId, HashSet<InstRef>> {
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "AliasAnalysis: Starting for function '{}'.",
            self.func.name
        );

        let mut alias_sets: HashMap<AliasSetId, HashSet<InstRef>> = HashMap::new();
        let mut origin_to_set_id: HashMap<PointerOrigin, AliasSetId> = HashMap::new();
        let mut next_set_id_counter: u32 = 0;

        // 一个辅助函数，用于为每个唯一的指针来源分配一个唯一的别名集 ID。
        let mut get_or_create_set_id = |origin: PointerOrigin, next_id: &mut u32| -> AliasSetId {
            *origin_to_set_id.entry(origin).or_insert_with(|| {
                let id = AliasSetId(*next_id);
                compiler_log!(
                    info,
                    CompilerStage::SSAOpt,
                    "  - New alias set {:?} created for origin {:?}.",
                    id,
                    origin
                );
                *next_id += 1;
                id
            })
        };

        let mut load_store_insts = Vec::new();
        let mut call_insts = Vec::new();

        // --- 阶段 1: 收集所有内存访问指令 ---
        // FIX: 遍历 block_list
        for &block_ref in &self.func.block_list {
            // FIX: 从全局 ssa_ctx.blocks 获取块
            if let Some(bb) = self.ssa_ctx.blocks[block_ref].as_basic() {
                for &inst_ref in &bb.inst {
                    let inst = &self.func.instructions[inst_ref];
                    match inst {
                        Instruction::Load { .. } | Instruction::Store { .. } => {
                            load_store_insts.push(inst_ref);
                        }
                        Instruction::CallDirect { .. }
                        | Instruction::CallClosure { .. }
                        | Instruction::CallExtern { .. } => {
                            call_insts.push(inst_ref);
                        }
                        _ => {}
                    }
                }
            }
        }
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "AliasAnalysis: Found {} Load/Store instructions and {} Call instructions.",
            load_store_insts.len(),
            call_insts.len()
        );

        // --- 阶段 2: 为 Load 和 Store 指令分配别名集 ---
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "AliasAnalysis: Processing Load/Store instructions..."
        );
        for inst_ref in load_store_insts {
            let inst = &self.func.instructions[inst_ref];
            let ptr_val = match inst {
                Instruction::Load { ptr, .. } => ptr,
                Instruction::Store { ptr, .. } => ptr,
                _ => unreachable!(),
            };

            let origin = self.get_pointer_origin(ptr_val);
            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "  - Processing {:?}: ptr={:?}, origin={:?}",
                inst_ref,
                ptr_val,
                origin
            );
            let set_id = get_or_create_set_id(origin, &mut next_set_id_counter);
            alias_sets.entry(set_id).or_default().insert(inst_ref);
        }

        // --- 阶段 3: 处理函数调用指令 ---
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "AliasAnalysis: Processing Call instructions..."
        );
        let escaping_set_id =
            get_or_create_set_id(PointerOrigin::Escaping, &mut next_set_id_counter);

        let mut aliased_by_call_sets = HashSet::new();
        aliased_by_call_sets.insert(escaping_set_id);

        for (origin, set_id) in &origin_to_set_id {
            match origin {
                PointerOrigin::Global(_) => {
                    aliased_by_call_sets.insert(*set_id);
                }
                _ => {}
            }
        }
        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "  - Calls will alias with sets: {:?}",
            aliased_by_call_sets
        );

        for call_inst_ref in call_insts {
            for &set_id in &aliased_by_call_sets {
                alias_sets.entry(set_id).or_default().insert(call_inst_ref);
            }
        }

        compiler_log!(
            info,
            CompilerStage::SSAOpt,
            "AliasAnalysis: Finished. Found {} final alias sets.",
            alias_sets.len()
        );
        for (set_id, insts) in &alias_sets {
            compiler_log!(
                info,
                CompilerStage::SSAOpt,
                "  - Final Set {:?}: {:?}",
                set_id,
                insts
            );
        }

        alias_sets
    }

    /// 递归地追踪一个指针 `Value` 的来源。
    /// 这是别名分析的核心。
    fn get_pointer_origin(&mut self, val: &Value) -> PointerOrigin {
        if let Some(origin) = self.origin_cache.get(val) {
            return *origin;
        }

        if !self.visited_in_path.insert(val.clone()) {
            return PointerOrigin::Escaping;
        }

        let origin = match val {
            Value::InstValue(inst_ref) => {
                let inst = &self.func.instructions[*inst_ref];
                match inst {
                    Instruction::Alloc { .. } => PointerOrigin::Stack(*inst_ref),
                    Instruction::LoadSymbol { symbol, .. } => PointerOrigin::Global(*symbol),
                    Instruction::GetElemPtr { base, .. } => self.get_pointer_origin(base),
                    Instruction::Op {
                        op: ssa::Op::Bitcast,
                        vals,
                        ..
                    } => self.get_pointer_origin(&vals.0[0]),
                    Instruction::Load { .. }
                    | Instruction::CallDirect { .. }
                    | Instruction::CallClosure { .. }
                    | Instruction::CallExtern { .. } => PointerOrigin::Escaping,
                    _ => {
                        // ：现在直接使用索引，不再需要 is_block_param 等辅助函数
                        if let Value::BlockParam(block_ref, param_idx) = val {
                            self.get_block_param_origin(*block_ref, *param_idx)
                        } else {
                            PointerOrigin::Escaping
                        }
                    }
                }
            }
            Value::FnParam(..) => PointerOrigin::Escaping,
            Value::Symbol(symbol_ref) => PointerOrigin::Global(*symbol_ref),
            _ => PointerOrigin::Escaping,
        };

        self.visited_in_path.remove(val);
        self.origin_cache.insert(val.clone(), origin);
        origin
    }

    /// 处理来自块参数（Phi 节点）的指针的来源。
    fn get_block_param_origin(&mut self, block_ref: BlockRef, param_idx: usize) -> PointerOrigin {
        let predecessors = self
            .predecessors
            .get(&block_ref)
            .cloned()
            .unwrap_or_default();

        if predecessors.is_empty() {
            return PointerOrigin::Escaping;
        }

        let mut common_origin: Option<PointerOrigin> = None;

        for &pred_ref in &predecessors {
            // FIX: 从全局 ssa_ctx.blocks 获取块
            let pred_block = self.ssa_ctx.blocks[pred_ref].as_basic().unwrap();
            let term = pred_block.term.as_ref().unwrap();

            let incoming_args = match term {
                Control::Jump { target, args } if *target == block_ref => args,
                Control::Branch {
                    then_block,
                    then_args,
                    else_block,
                    else_args,
                    ..
                } => {
                    if *then_block == block_ref {
                        then_args
                    } else if *else_block == block_ref {
                        else_args
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };

            if param_idx >= incoming_args.0.len() {
                return PointerOrigin::Escaping;
            }

            let incoming_val = &incoming_args.0[param_idx];
            let incoming_origin = self.get_pointer_origin(incoming_val);

            if let Some(current_origin) = common_origin {
                if current_origin != incoming_origin {
                    return PointerOrigin::Escaping;
                }
            } else {
                common_origin = Some(incoming_origin);
            }
        }
        common_origin.unwrap_or(PointerOrigin::Escaping)
    }
}
