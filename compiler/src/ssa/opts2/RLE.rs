//! RLE - 控制流敏感的冗余加载消除
//!
//! 重构版算法:
//! 1. 使用CFG而非DomTree指导分析，确保捕获所有控制流路径
//! 2. 在控制流合并点，保守地合并内存状态
//! 3. 全局变量的加载操作只有在完全确定其没有被修改时才消除

use crate::ssa::{
    ctx::{CoreContext, FuncContext},
    ir::*,
};
use crate::{prelude::*, ssa_log};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::hash::Hash; // 用于实现Debug特性

/// RLE 优化的主入口函数
pub fn run_rle(func_ctx: &mut FuncContext, _core_ctx: &mut CoreContext) {
    ssa_log!(info, "==== 开始执行冗余加载消除 (RLE) ====");
    let mut rle = RedundantLoadElim::new(func_ctx);
    rle.run();
    ssa_log!(info, "==== 冗余加载消除 (RLE) 完成 ====");
}

/// 规范化的地址表达式
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum AddressExpr {
    /// 规范化的地址表达式
    Canonical {
        base: MemoryObject,      // 基地址对象
        var_offsets: Vec<Value>, // 变量偏移，已排序
        const_offset: i64,       // 常量偏移
    },
    /// 无法规范化的地址
    Unknown(Value),
}

impl fmt::Display for AddressExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AddressExpr::Canonical {
                base,
                var_offsets,
                const_offset,
            } => {
                write!(f, "{}", base)?;
                if *const_offset != 0 {
                    write!(f, " + {}", const_offset)?;
                }
                for offset in var_offsets {
                    write!(f, " + %{}", offset.index())?;
                }
                Ok(())
            }
            AddressExpr::Unknown(val) => write!(f, "未知地址(%{})", val.index()),
        }
    }
}

/// 内存状态
#[derive(Clone, Debug)]
struct MemoryState {
    /// 内存对象的当前令牌
    current_tokens: HashMap<MemoryObject, Value>,
    /// 有效加载 (对象,地址表达式,类型) -> 加载值
    valid_loads: HashMap<(MemoryObject, AddressExpr, Type), Value>,
}

impl MemoryState {
    fn new() -> Self {
        Self {
            current_tokens: HashMap::new(),
            valid_loads: HashMap::new(),
        }
    }

    /// 合并两个内存状态，用于控制流合并点
    fn merge_with(&mut self, other: &MemoryState) {
        ssa_log!(
            debug,
            "合并内存状态: 当前有效加载: {}, 其他状态有效加载: {}",
            self.valid_loads.len(),
            other.valid_loads.len()
        );

        // 保留两个状态中都有且相同的令牌
        let old_tokens_count = self.current_tokens.len();
        self.current_tokens
            .retain(|obj, token| match other.current_tokens.get(obj) {
                Some(other_token) => {
                    let keep = token == other_token;
                    if !keep {
                        ssa_log!(debug, "  丢弃令牌: {} (不匹配)", obj);
                    }
                    keep
                }
                None => {
                    ssa_log!(debug, "  丢弃令牌: {} (在另一路径中不存在)", obj);
                    false
                }
            });
        ssa_log!(
            debug,
            "  合并后令牌: {} -> {}",
            old_tokens_count,
            self.current_tokens.len()
        );

        // 保留两个状态中都有且相同的加载
        let old_loads_count = self.valid_loads.len();
        self.valid_loads
            .retain(|key, value| match other.valid_loads.get(key) {
                Some(other_value) => {
                    let keep = value == other_value;
                    if !keep {
                        ssa_log!(
                            debug,
                            "  丢弃加载: {}@{} (值不匹配: %{} vs %{})",
                            key.0,
                            key.1,
                            value.index(),
                            other_value.index()
                        );
                    }
                    keep
                }
                None => {
                    ssa_log!(
                        debug,
                        "  丢弃加载: {}@{} (在另一路径中不存在)",
                        key.0,
                        key.1
                    );
                    false
                }
            });
        ssa_log!(
            debug,
            "  合并后有效加载: {} -> {}",
            old_loads_count,
            self.valid_loads.len()
        );
    }

    /// 打印当前内存状态的摘要
    fn print_summary(&self) -> String {
        format!(
            "令牌数:{}, 有效加载:{}",
            self.current_tokens.len(),
            self.valid_loads.len()
        )
    }
}

/// RLE 优化过程的结构体
struct RedundantLoadElim<'a> {
    func_ctx: &'a mut FuncContext,
    addr_exprs: HashMap<Value, AddressExpr>,
    token_objects: HashMap<Value, MemoryObject>,
    // 每个块的输入内存状态
    block_in_states: HashMap<Block, MemoryState>,
    // 每个块的输出内存状态
    block_out_states: HashMap<Block, MemoryState>,
    // 避免重复处理
    processed_blocks: HashSet<Block>,
    // 加载优化统计
    stats_loads_found: usize,
    stats_loads_eliminated: usize,
}

impl<'a> RedundantLoadElim<'a> {
    fn new(func_ctx: &'a mut FuncContext) -> Self {
        Self {
            func_ctx,
            addr_exprs: HashMap::new(),
            token_objects: HashMap::new(),
            block_in_states: HashMap::new(),
            block_out_states: HashMap::new(),
            processed_blocks: HashSet::new(),
            stats_loads_found: 0,
            stats_loads_eliminated: 0,
        }
    }

    pub fn run(&mut self) {
        // 确保CFG已计算
        if !self.func_ctx.cfg.is_valid() {
            self.func_ctx.cfg.compute(&self.func_ctx.func);
        }

        // 找到入口块
        let entry_block = match self.func_ctx.func.layout.entry_block() {
            Some(block) => block,
            None => return,
        };

        ssa_log!(info, "开始数据流分析...");
        // 数据流分析 - 为每个块计算输入状态
        self.compute_memory_states(entry_block);

        ssa_log!(info, "开始优化过程...");
        // 优化 - 基于计算出的状态消除冗余加载
        self.optimize_blocks();

        ssa_log!(
            info,
            "RLE完成: 发现 {} 个加载，优化了 {} 个冗余加载",
            self.stats_loads_found,
            self.stats_loads_eliminated
        );
    }

    /// 使用工作队列算法计算每个块的输入和输出内存状态
    fn compute_memory_states(&mut self, entry_block: Block) {
        // 为入口块创建初始状态
        let mut worklist = VecDeque::new();
        let initial_state = MemoryState::new();
        self.block_in_states
            .insert(entry_block, initial_state.clone());
        worklist.push_back(entry_block);

        ssa_log!(debug, "开始工作队列算法，初始块: BB{}", entry_block.index());

        // 工作列表算法
        let mut iterations = 0;
        while let Some(block) = worklist.pop_front() {
            iterations += 1;
            ssa_log!(debug, "分析块 BB{} (迭代 {})", block.index(), iterations);

            // 获取块的输入状态
            let in_state = self.block_in_states.get(&block).unwrap().clone();
            ssa_log!(
                debug,
                "BB{} 输入状态: {}",
                block.index(),
                in_state.print_summary()
            );

            // 分析块，计算输出状态
            let out_state = self.analyze_block_effects(block, in_state);
            ssa_log!(
                debug,
                "BB{} 输出状态: {}",
                block.index(),
                out_state.print_summary()
            );

            self.block_out_states.insert(block, out_state.clone());

            // 将状态传递给后继块
            let successors: Vec<_> = self.func_ctx.cfg.succ_iter(block).collect();
            ssa_log!(
                debug,
                "BB{} 有 {} 个后继块",
                block.index(),
                successors.len()
            );

            for succ in successors {
                ssa_log!(debug, "  传播状态到后继块 BB{}", succ.index());

                if let Some(succ_state) = self.block_in_states.get_mut(&succ) {
                    // 记录旧状态大小，用于检测变化
                    let old_size = succ_state.valid_loads.len();

                    ssa_log!(
                        debug,
                        "  BB{} 合并前状态: {}",
                        succ.index(),
                        succ_state.print_summary()
                    );

                    // 合并状态
                    succ_state.merge_with(&out_state);

                    ssa_log!(
                        debug,
                        "  BB{} 合并后状态: {}",
                        succ.index(),
                        succ_state.print_summary()
                    );

                    // 如果状态改变，将后继加入工作列表
                    if old_size != succ_state.valid_loads.len() {
                        ssa_log!(debug, "  状态发生变化，重新加入工作队列 BB{}", succ.index());
                        worklist.push_back(succ);
                    }
                } else {
                    // 首次遇到该后继，直接设置状态
                    ssa_log!(debug, "  首次遇到后继块 BB{}", succ.index());
                    self.block_in_states.insert(succ, out_state.clone());
                    worklist.push_back(succ);
                }
            }
        }

        ssa_log!(
            info,
            "数据流分析完成，共进行 {} 次迭代，分析了 {} 个块",
            iterations,
            self.block_in_states.len()
        );
    }

    /// 分析块对内存状态的影响
    fn analyze_block_effects(&mut self, block: Block, mut state: MemoryState) -> MemoryState {
        ssa_log!(debug, "分析块 BB{} 的效果", block.index());

        // 收集所有指令数据，避免借用冲突
        let mut instructions = Vec::new();
        for inst in self.func_ctx.func.layout.block_insts(block) {
            let inst_data = self.func_ctx.func.dfg.insts[inst];
            instructions.push((inst, inst_data));
        }

        // 处理收集到的指令
        for (inst, inst_data) in instructions {
            ssa_log!(debug, "  分析指令 %{}: {:?}", inst.index(), inst_data);

            match inst_data {
                // 存储指令 - 使相关加载失效，并提供新的有效值
                InstructionData::Store {
                    token, addr, value, ..
                } => {
                    ssa_log!(
                        debug,
                        "  处理Store指令: 地址=%{}, 值=%{}, 令牌=%{}",
                        addr.index(),
                        value.index(),
                        token.index()
                    );

                    if let Some(mem_obj) = self.get_memory_object_for_token(token) {
                        let store_addr_expr = self.super_canonicalize_address(addr);
                        ssa_log!(debug, "  存储地址规范化为: {}", store_addr_expr);

                        // 精确失效：如果存储地址未知，则使该对象的所有加载失效。
                        // 否则，仅使地址未知或地址完全匹配的加载失效。
                        if matches!(store_addr_expr, AddressExpr::Unknown(_)) {
                            ssa_log!(debug, "  存储地址未知，使 {} 的所有加载失效", mem_obj);
                            state
                                .valid_loads
                                .retain(|(load_obj, _, _), _| *load_obj != mem_obj);
                        } else {
                            state.valid_loads.retain(|(load_obj, load_addr, _), _| {
                                if *load_obj != mem_obj {
                                    return true;
                                }
                                if matches!(load_addr, AddressExpr::Unknown(_)) {
                                    ssa_log!(
                                        debug,
                                        "  失效未知地址的加载: {}@{}",
                                        load_obj,
                                        load_addr
                                    );
                                    return false;
                                }
                                if load_addr == &store_addr_expr {
                                    ssa_log!(
                                        debug,
                                        "  失效精确匹配的加载: {}@{}",
                                        load_obj,
                                        load_addr
                                    );
                                    return false;
                                }
                                true
                            });
                        }

                        // Store 指令本身也提供了一个新的有效值
                        let stored_value = self.func_ctx.func.dfg.resolve_aliases(value);
                        let stored_type = self.func_ctx.func.dfg.value_type(stored_value);
                        state
                            .valid_loads
                            .insert((mem_obj, store_addr_expr, stored_type), stored_value);
                        ssa_log!(
                            debug,
                            "  存储为地址提供了新的有效值: %{}",
                            stored_value.index()
                        );

                        // 更新令牌
                        let new_token = self.func_ctx.func.dfg.first_result(inst);
                        state.current_tokens.insert(mem_obj, new_token);
                        self.token_objects.insert(new_token, mem_obj);
                    }
                }

                // 全局地址指令 - 记录令牌和对象关系
                InstructionData::GlobalAddr { global, .. } => {
                    let results = self.func_ctx.func.dfg.inst_results(inst);
                    if results.len() >= 2 {
                        let addr = results[0];
                        let token = results[1];
                        let mem_obj = MemoryObject::Global { symbol: global };
                        ssa_log!(
                            debug,
                            "  记录全局地址: %{} 和令牌 %{} -> {}",
                            addr.index(),
                            token.index(),
                            mem_obj
                        );
                        self.token_objects.insert(token, mem_obj);
                    }
                }

                // 栈地址指令 - 记录令牌和对象关系
                InstructionData::StackAddr { slot, .. } => {
                    let results = self.func_ctx.func.dfg.inst_results(inst);
                    if results.len() >= 2 {
                        let addr = results[0];
                        let token = results[1];
                        let mem_obj = MemoryObject::StackSlot { slot };
                        ssa_log!(
                            debug,
                            "  记录栈地址: %{} 和令牌 %{} -> {}",
                            addr.index(),
                            token.index(),
                            mem_obj
                        );
                        self.token_objects.insert(token, mem_obj);
                    }
                }

                // 函数调用 - 保守处理
                InstructionData::Call { .. } => {
                    ssa_log!(debug, "  函数调用 - 保守清除所有全局对象的加载");
                    // 保守地假设所有全局内存都被修改
                    state
                        .valid_loads
                        .retain(|(obj, _, _), _| !matches!(obj, MemoryObject::Global { .. }));
                }

                // 加载指令 - 记录到状态中
                InstructionData::Load {
                    addr, ty, token, ..
                } => {
                    ssa_log!(
                        debug,
                        "  发现Load指令: 地址=%{}, 类型={:?}, 令牌=%{}",
                        addr.index(),
                        ty,
                        token.index()
                    );

                    if let Some(mem_obj) = self.get_memory_object_for_token(token) {
                        let addr_expr = self.super_canonicalize_address(addr);
                        ssa_log!(debug, "  规范化地址: %{} -> {}", addr.index(), addr_expr);

                        let load_result = self.func_ctx.func.dfg.first_result(inst);
                        // 总是将最新的加载结果作为该地址的有效值
                        state
                            .valid_loads
                            .insert((mem_obj, addr_expr, ty), load_result);
                        ssa_log!(
                            debug,
                            "  记录/更新有效加载: {} -> %{}",
                            mem_obj,
                            load_result.index()
                        );
                    } else {
                        ssa_log!(debug, "  未找到内存对象，不记录加载");
                    }
                }

                _ => {}
            }
        }

        state
    }

    /// 根据计算出的内存状态优化各个块
    fn optimize_blocks(&mut self) {
        // 先收集所有块，避免借用冲突
        let blocks: Vec<_> = self.func_ctx.func.layout.blocks().collect();
        ssa_log!(info, "开始优化 {} 个块", blocks.len());

        // 然后处理每个块
        for block in blocks {
            // 克隆状态以避免借用问题
            if let Some(state) = self.block_in_states.get(&block).cloned() {
                ssa_log!(
                    debug,
                    "优化块 BB{}, 输入状态: {}",
                    block.index(),
                    state.print_summary()
                );
                self.optimize_block(block, state);
            } else {
                ssa_log!(debug, "跳过块 BB{} (无输入状态)", block.index());
            }
        }
    }

    /// 优化单个块
    fn optimize_block(&mut self, block: Block, mut state: MemoryState) {
        let mut insts_to_remove = Vec::new();

        // 收集所有指令，避免借用冲突
        let block_insts: Vec<_> = self.func_ctx.func.layout.block_insts(block).collect();

        for inst in &block_insts {
            let inst_data = self.func_ctx.func.dfg.insts[*inst];

            match inst_data {
                // 加载指令 - 可能的冗余消除目标
                InstructionData::Load {
                    addr, ty, token, ..
                } => {
                    self.stats_loads_found += 1;
                    ssa_log!(
                        debug,
                        "检查加载 %{}: addr=%{}, ty={:?}, token=%{}",
                        inst.index(),
                        addr.index(),
                        ty,
                        token.index()
                    );

                    if let Some(mem_obj) = self.get_memory_object_for_token(token) {
                        let addr_expr = self.super_canonicalize_address(addr);

                        let key = (mem_obj, addr_expr.clone(), ty);

                        if let Some(&existing_value) = state.valid_loads.get(&key) {
                            let load_result = self.func_ctx.func.dfg.first_result(*inst);
                            // 确保不是用自身替换自身
                            if load_result != existing_value {
                                ssa_log!(
                                    debug,
                                    "  发现冗余! 替换 %{} -> %{}",
                                    load_result.index(),
                                    existing_value.index()
                                );

                                self.func_ctx
                                    .func
                                    .dfg
                                    .change_to_alias(load_result, existing_value);
                                insts_to_remove.push(*inst);
                                self.stats_loads_eliminated += 1;
                            } else {
                                ssa_log!(debug, "  有效加载是自身，不替换");
                            }
                        } else {
                            // 如果在输入状态中没有找到，那么它就是这个块内第一个对该地址的加载
                            // 需要将其添加到状态中，以供块内后续指令使用
                            let load_result = self.func_ctx.func.dfg.first_result(*inst);
                            ssa_log!(
                                debug,
                                "  新的加载，记录: {}@{} -> %{}",
                                mem_obj,
                                addr_expr,
                                load_result.index()
                            );
                            state.valid_loads.insert(key, load_result);
                        }
                    }
                }

                // 存储指令 - 更新内存状态
                InstructionData::Store {
                    token, addr, value, ..
                } => {
                    if let Some(mem_obj) = self.get_memory_object_for_token(token) {
                        // 与分析阶段相同的精确失效逻辑
                        let store_addr_expr = self.super_canonicalize_address(addr);
                        if matches!(store_addr_expr, AddressExpr::Unknown(_)) {
                            state
                                .valid_loads
                                .retain(|(load_obj, _, _), _| *load_obj != mem_obj);
                        } else {
                            state.valid_loads.retain(|(load_obj, load_addr, _), _| {
                                if *load_obj != mem_obj {
                                    return true;
                                }
                                if matches!(load_addr, AddressExpr::Unknown(_)) {
                                    return false;
                                }
                                if load_addr == &store_addr_expr {
                                    return false;
                                }
                                true
                            });
                        }

                        // Store 指令本身也提供了一个新的有效值
                        let stored_value = self.func_ctx.func.dfg.resolve_aliases(value);
                        let stored_type = self.func_ctx.func.dfg.value_type(stored_value);
                        state
                            .valid_loads
                            .insert((mem_obj, store_addr_expr, stored_type), stored_value);

                        // 更新令牌
                        let new_token = self.func_ctx.func.dfg.first_result(*inst);
                        state.current_tokens.insert(mem_obj, new_token);
                        self.token_objects.insert(new_token, mem_obj);
                    }
                }

                // 函数调用
                InstructionData::Call { .. } => {
                    ssa_log!(
                        debug,
                        "  函数调用 %{}: 清除所有全局对象的加载",
                        inst.index()
                    );

                    // 保守地假设所有全局内存都被修改
                    state
                        .valid_loads
                        .retain(|(obj, _, _), _| !matches!(obj, MemoryObject::Global { .. }));
                }

                _ => {}
            }
        }

        // 移除冗余指令
        for inst in insts_to_remove {
            ssa_log!(debug, "移除冗余指令 %{}", inst.index());
            self.func_ctx.func.layout.remove_inst(inst);
        }
    }

    /// 从令牌获取内存对象
    fn get_memory_object_for_token(&mut self, token: Value) -> Option<MemoryObject> {
        // 解析别名
        let resolved = self.func_ctx.func.dfg.resolve_aliases(token);

        // 查缓存
        if let Some(&obj) = self.token_objects.get(&resolved) {
            ssa_log!(
                debug,
                "令牌 %{} -> 内存对象 {} (缓存命中)",
                token.index(),
                obj
            );
            return Some(obj);
        }

        // 根据值类型推断
        let obj = match self.func_ctx.func.dfg.valuedata(resolved) {
            ValueData::Inst { inst, .. } => match self.func_ctx.func.dfg.insts[*inst] {
                InstructionData::GlobalAddr { global, .. } => {
                    let mem_obj = MemoryObject::Global { symbol: global };
                    ssa_log!(debug, "令牌 %{} -> 全局对象 {}", token.index(), mem_obj);
                    Some(mem_obj)
                }
                InstructionData::StackAddr { slot, .. } => {
                    let mem_obj = MemoryObject::StackSlot { slot };
                    ssa_log!(debug, "令牌 %{} -> 栈对象 {}", token.index(), mem_obj);
                    Some(mem_obj)
                }
                InstructionData::Store {
                    token: prev_token, ..
                } => {
                    ssa_log!(
                        debug,
                        "令牌 %{} 来自Store，递归解析 %{}",
                        token.index(),
                        prev_token.index()
                    );
                    return self.get_memory_object_for_token(prev_token);
                }
                _ => {
                    ssa_log!(debug, "令牌 %{} 来自未知指令类型", token.index());
                    None
                }
            },
            ValueData::GlobalSymbol { sym, .. } => {
                let mem_obj = MemoryObject::Global { symbol: *sym };
                ssa_log!(debug, "令牌 %{} -> 全局符号 {}", token.index(), mem_obj);
                Some(mem_obj)
            }
            _ => {
                ssa_log!(debug, "令牌 %{} 来自未知值类型", token.index());
                None
            }
        };

        // 缓存并返回
        if let Some(obj_val) = obj {
            self.token_objects.insert(resolved, obj_val);
            ssa_log!(debug, "缓存令牌关系: %{} -> {}", resolved.index(), obj_val);
        }
        obj
    }
    /// 获取常量整数值
    fn get_const_int(&self, val: Value) -> Option<i64> {
        let resolved = self.func_ctx.func.dfg.resolve_aliases(val);
        match self.func_ctx.func.dfg.valuedata(resolved) {
            ValueData::Const { c, .. } => match c {
                ConstValue::Int32 { val } => Some(*val as i64),
                ConstValue::Int64 { val } => Some(*val),
                _ => None,
            },
            _ => None,
        }
    }
    /// 地址规范化 - 简单版，作为备用
    fn canonicalize_address(&mut self, addr_val: Value) -> AddressExpr {
        // 检查缓存
        if let Some(expr) = self.addr_exprs.get(&addr_val) {
            return expr.clone();
        }

        // 收集数据而不是递归（避免借用问题）
        let mut data_to_process = Vec::new();
        data_to_process.push(addr_val);
        let mut base: Option<Global> = None;
        let mut var_components = Vec::new();
        let mut const_offset: i64 = 0;
        let mut visited = HashSet::new();

        while let Some(val) = data_to_process.pop() {
            let resolved = self.func_ctx.func.dfg.resolve_aliases(val);
            if !visited.insert(resolved) {
                continue; // 避免循环
            }

            match self.func_ctx.func.dfg.valuedata(resolved) {
                ValueData::Inst { inst, .. } => {
                    match self.func_ctx.func.dfg.insts[*inst] {
                        // 加法 - 分解两侧
                        InstructionData::Binary {
                            op: BinOp::IAdd,
                            lhs,
                            rhs,
                        } => {
                            data_to_process.push(lhs);
                            data_to_process.push(rhs);
                        }
                        // 乘法 - 特殊处理索引计算
                        InstructionData::Binary {
                            op: BinOp::IMul,
                            lhs,
                            rhs,
                        } => {
                            // 对数组索引的常见模式进行特殊处理
                            // 例如: %idx * 4 或 %row * 5 * 4
                            if let Some(_c) = self.get_const_int(lhs) {
                                // 常量 * 变量: 将变量加入组件
                                var_components.push(rhs);
                            } else if let Some(_c) = self.get_const_int(rhs) {
                                // 变量 * 常量: 将变量加入组件
                                var_components.push(lhs);
                            } else {
                                // 两个变量相乘: 保持整体作为组件
                                var_components.push(resolved);
                            }
                        }
                        // 类型转换 - 穿透获取原值
                        InstructionData::Cast { val: cast_val, .. } => {
                            data_to_process.push(cast_val);
                        }
                        // 全局地址 - 设置基地址
                        InstructionData::GlobalAddr { global, .. } => {
                            if base.is_some() {
                                return self.create_unknown_expr(addr_val);
                            }
                            base = Some(global);
                        }
                        // 其他指令 - 视为变量组件
                        _ => var_components.push(resolved),
                    }
                }
                ValueData::Const { c, .. } => {
                    if let Some(val) = self.get_const_int(resolved) {
                        const_offset = const_offset.wrapping_add(val);
                    } else {
                        var_components.push(resolved);
                    }
                }
                ValueData::GlobalSymbol { sym, .. } => {
                    if base.is_some() {
                        return self.create_unknown_expr(addr_val);
                    }
                    base = Some(*sym);
                }
                _ => var_components.push(resolved),
            }
        }

        // 创建规范化表达式
        let expr = if let Some(global_sym) = base {
            // 规范化变量组件: 排序并去重
            var_components.sort_by_key(|&v| self.component_identity(v));
            var_components.dedup_by_key(|&mut v| self.component_identity(v));

            AddressExpr::Canonical {
                base: MemoryObject::Global { symbol: global_sym },
                var_offsets: var_components,
                const_offset,
            }
        } else {
            AddressExpr::Unknown(addr_val)
        };

        // 缓存结果
        self.addr_exprs.insert(addr_val, expr.clone());
        expr
    }

    /// 计算表达式组件的标识符，用于排序和去重
    fn component_identity(&self, val: Value) -> u64 {
        // 解析到原始指令
        let resolved = self.func_ctx.func.dfg.resolve_aliases(val);
        match self.func_ctx.func.dfg.valuedata(resolved) {
            ValueData::Inst { inst, .. } => {
                // 使用指令ID作为标识
                inst.index() as u64
            }
            _ => {
                // 使用值ID作为标识
                resolved.index() as u64
            }
        }
    }

    /// 为未知地址创建表达式
    fn create_unknown_expr(&mut self, val: Value) -> AddressExpr {
        let expr = AddressExpr::Unknown(val);
        ssa_log!(debug, "创建未知地址表达式: %{}", val.index());
        self.addr_exprs.insert(val, expr.clone());
        expr
    }

    /// 深度增强型地址规范化 - 专门解决86_long_code2等复杂情况
    fn super_canonicalize_address(&mut self, addr_val: Value) -> AddressExpr {
        // 检查缓存
        if let Some(expr) = self.addr_exprs.get(&addr_val) {
            ssa_log!(
                debug,
                "地址 %{} 已规范化为 {} (缓存命中)",
                addr_val.index(),
                expr
            );
            return expr.clone();
        }

        ssa_log!(debug, "开始规范化地址 %{}", addr_val.index());

        // 跟踪和收集
        let mut work_stack = vec![addr_val];
        let mut visited = HashSet::new();
        let mut const_offset = 0i64;
        let mut base: Option<Global> = None;
        let mut var_offsets = HashMap::new(); // 使用HashMap确保唯一性

        // 深度优先展开所有嵌套结构
        while let Some(val) = work_stack.pop() {
            let resolved = self.func_ctx.func.dfg.resolve_aliases(val);

            // 避免循环处理
            if !visited.insert(resolved) {
                ssa_log!(debug, "  已访问值 %{}, 跳过", resolved.index());
                continue;
            }

            ssa_log!(debug, "  分析值 %{}", resolved.index());

            match self.func_ctx.func.dfg.valuedata(resolved) {
                ValueData::Inst { inst, .. } => {
                    let inst_data = &self.func_ctx.func.dfg.insts[*inst];
                    ssa_log!(debug, "  指令 %{}: {:?}", inst.index(), inst_data);

                    match inst_data {
                        // 加法 - 完全分解
                        InstructionData::Binary {
                            op: BinOp::IAdd,
                            lhs,
                            rhs,
                        } => {
                            ssa_log!(debug, "  分解加法: %{} + %{}", lhs.index(), rhs.index());
                            work_stack.push(*lhs);
                            work_stack.push(*rhs);
                        }

                        // 全局地址指令 - 提取基地址
                        InstructionData::GlobalAddr { global, .. } => {
                            if base.is_none() {
                                ssa_log!(debug, "  找到基地址: @{}", global.index());
                                base = Some(*global);
                            } else if Some(*global) != base {
                                ssa_log!(debug, "  检测到多个不同基地址，返回未知表达式");
                                return self.create_unknown_expr(addr_val);
                            }
                        }

                        // 其他指令和变量表达式
                        _ => {
                            // 尝试从指令提取常量值
                            if let Some(const_val) = self.evaluate_const_expr(resolved) {
                                ssa_log!(
                                    debug,
                                    "  提取常量值: %{} -> {}",
                                    resolved.index(),
                                    const_val
                                );
                                const_offset = const_offset.wrapping_add(const_val);
                            } else {
                                // 无法评估为常量，视为变量偏移
                                let canonical_id = self.get_canonical_id(resolved);
                                ssa_log!(
                                    debug,
                                    "  添加变量偏移: %{} (ID={})",
                                    resolved.index(),
                                    canonical_id
                                );
                                var_offsets.insert(canonical_id, resolved);
                            }
                        }
                    }
                }

                // 常量值 - 累加到偏移量
                ValueData::Const { c, .. } => {
                    if let Some(val) = match c {
                        ConstValue::Int32 { val } => Some(*val as i64),
                        ConstValue::Int64 { val } => Some(*val),
                        _ => None,
                    } {
                        ssa_log!(debug, "  常量值: {} 加入偏移", val);
                        const_offset = const_offset.wrapping_add(val);
                    } else {
                        // 非整数常量，作为变量处理
                        let canonical_id = self.get_canonical_id(resolved);
                        ssa_log!(
                            debug,
                            "  非整数常量: %{} (ID={})",
                            resolved.index(),
                            canonical_id
                        );
                        var_offsets.insert(canonical_id, resolved);
                    }
                }

                // 全局符号 - 作为基地址
                ValueData::GlobalSymbol { sym, .. } => {
                    if base.is_none() {
                        ssa_log!(debug, "  全局符号: @{} 作为基地址", sym.index());
                        base = Some(*sym);
                    } else if Some(*sym) != base {
                        ssa_log!(debug, "  检测到多个不同基地址，返回未知表达式");
                        return self.create_unknown_expr(addr_val);
                    }
                }

                // 其他值类型 - 变量偏移
                _ => {
                    let canonical_id = self.get_canonical_id(resolved);
                    ssa_log!(
                        debug,
                        "  其他值类型: %{} (ID={})",
                        resolved.index(),
                        canonical_id
                    );
                    var_offsets.insert(canonical_id, resolved);
                }
            }
        }

        // 创建规范化表达式
        let expr = if let Some(global_sym) = base {
            // 提取并排序变量偏移，确保一致的顺序
            let mut sorted_var_offsets: Vec<Value> = var_offsets.into_values().collect();
            sorted_var_offsets.sort_by_key(|v| self.get_canonical_id(*v));

            let result = AddressExpr::Canonical {
                base: MemoryObject::Global { symbol: global_sym },
                var_offsets: sorted_var_offsets.clone(),
                const_offset,
            };

            ssa_log!(
                debug,
                "规范化结果: %{} -> {} (基地址=@{}, 常量偏移={}, 变量偏移={}个)",
                addr_val.index(),
                result,
                global_sym.index(),
                const_offset,
                sorted_var_offsets.len()
            );

            result
        } else {
            let result = AddressExpr::Unknown(addr_val);
            ssa_log!(
                debug,
                "无法规范化地址 %{}, 返回未知表达式",
                addr_val.index()
            );
            result
        };

        // 缓存结果
        self.addr_exprs.insert(addr_val, expr.clone());
        expr
    }

    /// 获取值的规范化ID - 关键方法，确保识别等价值
    fn get_canonical_id(&self, val: Value) -> u64 {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::Hasher;

        let resolved = self.func_ctx.func.dfg.resolve_aliases(val);

        // 基于指令类型、操作数等生成独特标识
        let result = match self.func_ctx.func.dfg.valuedata(resolved) {
            ValueData::Inst { inst, .. } => {
                let mut hasher = DefaultHasher::new();

                // 收集指令的所有信息并生成哈希
                let inst_data = &self.func_ctx.func.dfg.insts[*inst];
                match inst_data {
                    // 二元操作 - 考虑操作类型和规范化的操作数
                    InstructionData::Binary { op, lhs, rhs } => {
                        // 将加法视为可交换运算，确保lhs和rhs的顺序不影响结果
                        if *op == BinOp::IAdd {
                            let lhs_id =
                                self.get_canonical_id(self.func_ctx.func.dfg.resolve_aliases(*lhs));
                            let rhs_id =
                                self.get_canonical_id(self.func_ctx.func.dfg.resolve_aliases(*rhs));
                            // 排序操作数ID确保一致性
                            if lhs_id <= rhs_id {
                                (1u8, *op as u8, lhs_id, rhs_id).hash(&mut hasher);
                            } else {
                                (1u8, *op as u8, rhs_id, lhs_id).hash(&mut hasher);
                            }
                        } else {
                            // 非交换运算，保持操作数顺序
                            let lhs_id =
                                self.get_canonical_id(self.func_ctx.func.dfg.resolve_aliases(*lhs));
                            let rhs_id =
                                self.get_canonical_id(self.func_ctx.func.dfg.resolve_aliases(*rhs));
                            (1u8, *op as u8, lhs_id, rhs_id).hash(&mut hasher);
                        }
                        hasher.finish()
                    }

                    // 全局地址 - 使用全局变量作为标识
                    InstructionData::GlobalAddr { global, .. } => {
                        let mut hasher = DefaultHasher::new();
                        (2u8, global.index()).hash(&mut hasher);
                        hasher.finish()
                    }

                    // 其他指令类型...使用指令索引
                    _ => {
                        let mut hasher = DefaultHasher::new();
                        (9u8, inst.index()).hash(&mut hasher);
                        hasher.finish()
                    }
                }
            }

            // 常量值 - 使用其实际值
            ValueData::Const { c, .. } => {
                let mut hasher = DefaultHasher::new();
                match c {
                    ConstValue::Int32 { val } => (101u8, *val as u64).hash(&mut hasher),
                    ConstValue::Int64 { val } => (102u8, *val as u64).hash(&mut hasher),
                    _ => (109u8, val.index() as u64).hash(&mut hasher),
                }
                hasher.finish()
            }

            // 其他值 - 使用值索引
            _ => val.index() as u64,
        };

        // 这里不记录日志，因为这个方法调用太频繁，会产生大量输出
        result
    }

    /// 尝试评估表达式为常量值
    fn evaluate_const_expr(&self, val: Value) -> Option<i64> {
        let resolved = self.func_ctx.func.dfg.resolve_aliases(val);

        match self.func_ctx.func.dfg.valuedata(resolved) {
            ValueData::Const { c, .. } => match c {
                ConstValue::Int32 { val } => Some(*val as i64),
                ConstValue::Int64 { val } => Some(*val),
                _ => None,
            },

            ValueData::Inst { inst, .. } => {
                match &self.func_ctx.func.dfg.insts[*inst] {
                    // 常量折叠 - 尝试评估二元操作
                    InstructionData::Binary {
                        op: BinOp::IAdd,
                        lhs,
                        rhs,
                    } => {
                        if let (Some(lhs_val), Some(rhs_val)) = (
                            self.evaluate_const_expr(*lhs),
                            self.evaluate_const_expr(*rhs),
                        ) {
                            Some(lhs_val.wrapping_add(rhs_val))
                        } else {
                            None
                        }
                    }

                    // 常量折叠 - 尝试评估乘法操作
                    InstructionData::Binary {
                        op: BinOp::IMul,
                        lhs,
                        rhs,
                    } => {
                        if let (Some(lhs_val), Some(rhs_val)) = (
                            self.evaluate_const_expr(*lhs),
                            self.evaluate_const_expr(*rhs),
                        ) {
                            Some(lhs_val.wrapping_mul(rhs_val))
                        } else {
                            None
                        }
                    }

                    // 暂不支持其他操作的常量折叠
                    _ => None,
                }
            }

            _ => None,
        }
    }
}
