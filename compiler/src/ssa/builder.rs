//! SSA Builder - 构造 SSA IR
//!
//! The algorithm is based upon Braun M., Buchwald S., Hack S., Leißa R., Mallon C.,
//! Zwinkau A. (2013) Simple and Efficient Construction of Static Single Assignment Form.
//! In: Jhala R., De Bosschere K. (eds) Compiler Construction. CC 2013.
//! Lecture Notes in Computer Science, vol 7791. Springer, Berlin, Heidelberg
//!
//! <https://link.springer.com/content/pdf/10.1007/978-3-642-37051-9_6.pdf>
//!
//! 核心特点: 每个数组指针变量需要同时跟踪 (ptr, token) 对

use super::ir::*;
use crate::prelude::*;
use std::collections::{HashMap, HashSet};
use std::mem;

/// SSA 构造器
pub struct SSABuilder {
    /// 模块引用
    pub module: Module,
    /// 记录每个变量在每个块里的最新值 (ptr, token)
    variables: RefSparseMap<VarName, RefSparseMap<Block, Option<ValueToken>>>,
    /// 块的构造辅助信息
    ssa_blocks: RefSecMap<Block, SSABlockData>,
    /// 防止循环引用的访问集合
    visited: HashSet<Block>,
    /// 状态机任务栈
    tasks: Vec<Task>,
    /// 状态机结果栈
    results: Vec<ValueToken>,
    /// 当前函数
    current_func: Option<Func>,
    /// 每个函数的下一个块索引
    next_index: RefSecMap<Func, u32>,
}

/// 状态机任务
#[derive(Debug)]
enum Task {
    /// 使用变量 - 参数为产生跳转的指令
    UseVar(Inst),
    /// 完成前驱查找
    FinishPredLookup(ValueToken, Block),
}

/// 块的构造时辅助信息
#[derive(Clone, Default)]
struct SSABlockData {
    /// 前驱指令列表
    preds: Vec<Inst>,
    /// 密封状态
    sealed: Sealed,
    /// 单前驱优化
    single_pred: Option<Block>,
}

/// 块的密封状态
#[derive(Clone)]
enum Sealed {
    /// 未密封 - 包含未定义变量列表
    No { undef_vars: Vec<VarName> },
    /// 已密封
    Yes,
}

impl Default for Sealed {
    fn default() -> Self {
        Sealed::No {
            undef_vars: Vec::new(),
        }
    }
}

impl SSABuilder {
    /// 创建新的 SSA 构造器
    pub fn new(module: Module) -> Self {
        Self {
            module,
            variables: RefSparseMap::new(),
            ssa_blocks: RefSecMap::new(),
            visited: HashSet::new(),
            tasks: Vec::new(),
            results: Vec::new(),
            current_func: None,
            next_index: RefSecMap::new(),
        }
    }

    /// 清空构造器状态
    pub fn clear(&mut self) {
        self.variables.clear();
        self.ssa_blocks.clear();
        self.visited.clear();
        self.tasks.clear();
        self.results.clear();
    }

    /// 获取模块的可变引用
    pub fn module_mut(&mut self) -> &mut Module {
        &mut self.module
    }

    /// 获取模块的不可变引用
    pub fn module(&self) -> &Module {
        &self.module
    }

    //==============================================================================
    // 块操作
    //==============================================================================

    /// 获取块的前驱指令列表
    fn block_preds(&self, block: Block) -> &[Inst] {
        self.ssa_blocks
            .get(block)
            .map(|data| data.preds.as_slice())
            .unwrap_or(&[])
    }

    /// 声明一个新块
    pub fn declare_block(&mut self, block: Block) {
        // 确保块存在，即使没有前驱或变量
        if !self.ssa_blocks.contains_key(block) {
            self.ssa_blocks.insert(block, SSABlockData::default());
        }
    }

    /// 声明块的前驱
    pub fn declare_block_pred(&mut self, block: Block, inst: Inst) {
        debug_assert!(!self.is_sealed(block), "不能向已密封的块添加前驱");
        if let Some(block_data) = self.ssa_blocks.get_mut(block) {
            block_data.preds.push(inst);
        } else {
            // 如果块不存在，创建它
            let mut block_data = SSABlockData::default();
            block_data.preds.push(inst);
            self.ssa_blocks.insert(block, block_data);
        }
    }

    /// 移除块的前驱
    pub fn remove_block_pred(&mut self, block: Block, inst: Inst) {
        debug_assert!(!self.is_sealed(block), "不能修改已密封的块");
        let preds = &mut self.ssa_blocks[block].preds;
        if let Some(pos) = preds.iter().position(|&x| x == inst) {
            preds.remove(pos);
        }
    }

    /// 判断块是否已密封
    pub fn is_sealed(&self, block: Block) -> bool {
        self.ssa_blocks
            .get(block)
            .map(|data| matches!(data.sealed, Sealed::Yes))
            .unwrap_or(false)
    }

    /// 判断块是否有前驱
    pub fn has_any_preds(&self, block: Block) -> bool {
        !self.block_preds(block).is_empty()
    }

    /// 密封一个块 - 所有前驱均已知
    pub fn seal_block(&mut self, block: Block) {
        debug_assert!(!self.is_sealed(block), "尝试密封已密封的块 {block}");
        self.seal_one_block(block);
    }

    /// 密封所有未密封的块
    pub fn seal_all_blocks(&mut self) {
        // 收集所有需要密封的块
        let blocks: Vec<Block> = self.ssa_blocks.keys().collect();

        // 密封每个块
        for block in blocks {
            self.seal_one_block(block);
        }
    }

    /// 密封单个块的内部实现
    fn seal_one_block(&mut self, block: Block) {
        // 获取未定义变量列表
        let undef_vars = match mem::replace(&mut self.ssa_blocks[block].sealed, Sealed::Yes) {
            Sealed::No { undef_vars } => undef_vars,
            Sealed::Yes => return, // 已密封
        };

        // eprintln!("密封块 {}: 未定义变量 = {:?}", block, undef_vars);

        if undef_vars.is_empty() {
            return;
        }

        let preds = self.block_preds(block).to_vec(); // 复制以避免借用冲突

        // 单前驱优化
        if preds.len() == 1 {
            let pred_block = self.module.inst_block(preds[0]);
            self.ssa_blocks[block].single_pred = Some(pred_block);
        }

        // 获取块参数以建立变量和参数的对应关系
        let block_params = self.module.block_params(block).to_vec();
        let mut param_idx = 0;

        // 处理每个未定义变量 - 按照它们被创建的顺序
        // eprintln!("  块参数: {:?}", block_params);
        // eprintln!("  前驱: {:?}", preds);

        for var in undef_vars {
            // eprintln!("  处理变量 {:?}", var);
            // 查找对应的块参数
            // 如果变量被重新定义了，我们需要找到原始的块参数
            let val_token = if param_idx < block_params.len() {
                // 构造块参数的Value
                let param_ty = block_params[param_idx];
                let param_val = Value::BlockParam {
                    ty: param_ty,
                    block,
                    idx: param_idx as u32,
                };

                // 检查是否有对应的token参数
                let token = if param_idx + 1 < block_params.len()
                    && self.module.get_ty(block_params[param_idx + 1]) == &TypeNode::MemToken
                {
                    let token_val = Value::BlockParam {
                        ty: block_params[param_idx + 1],
                        block,
                        idx: (param_idx + 1) as u32,
                    };
                    Some(token_val)
                } else {
                    None
                };

                (param_val, token)
            } else {
                // 如果没有对应的块参数，从variables表中获取
                self.variables
                    .get(var)
                    .and_then(|var_blocks| var_blocks.get(block))
                    .and_then(|opt| opt.clone())
                    .expect("未定义变量应该已经在find_var中创建了块参数")
            };

            // 清空状态机栈
            debug_assert!(self.tasks.is_empty());
            debug_assert!(self.results.is_empty());

            // 开始前驱查找
            self.begin_pred_lookup(val_token, block);

            // 运行状态机
            let ty = val_token.0.ty();
            // eprintln!("  开始状态机处理 val_token={:?}", val_token);
            self.run_state_machine(var, ty);
            // eprintln!("  状态机处理完成");

            // 跳过已处理的参数（包括内存令牌）
            param_idx += if val_token.1.is_some() { 2 } else { 1 };
        }
    }

    //==============================================================================
    // 变量定义与使用
    //==============================================================================

    /// 定义变量
    pub fn def_var(&mut self, var: VarName, val: ValueToken, block: Block) {
        // 确保变量映射存在
        if !self.variables.contains_key(var) {
            self.variables.insert(var, RefSparseMap::new());
        }
        // 确保块键存在
        if !self.variables[var].contains_key(block) {
            self.variables[var].insert(block, None);
        }
        self.variables[var][block] = Some(val);
    }

    /// 使用变量
    pub fn use_var(&mut self, block: Block, var: VarName, ty: Type) -> ValueToken {
        debug_assert!(self.tasks.is_empty());
        debug_assert!(self.results.is_empty());

        // 准备状态机 - 设置初始的查找任务
        self.use_var_nonlocal(block, var, ty);

        // 运行状态机
        let value = self.run_state_machine(var, ty);

        value
    }

    /// 非本地变量使用 - 填入查找任务
    fn use_var_nonlocal(&mut self, mut block: Block, var: VarName, ty: Type) {
        // 1. Local Value Numbering - 快速路径检查本地缓存
        if let Some(var_blocks) = self.variables.get(var) {
            if let Some(val) = var_blocks.get(block).and_then(|v| v.clone()) {
                self.results.push(val);
                return;
            }
        }

        // 2. Global Value Numbering - 慢速路径深度查找
        let (val, from) = self.find_var(block, var, ty);

        // 3. 缓存填充：将找到的值传播并缓存到沿途所有单前驱路径的块中
        // 但要注意：只有当值不是块参数，或者块参数属于当前块时，才能安全缓存

        // 确保变量映射存在
        if !self.variables.contains_key(var) {
            self.variables.insert(var, RefSparseMap::new());
        }

        let var_defs = &mut self.variables[var];

        // 只缓存当前块的值
        if !var_defs.contains_key(block) {
            var_defs.insert(block, None);
        }
        var_defs[block] = Some(val);

        // 对于单前驱链上的其他块，我们不缓存块参数值
        // 因为块参数只在定义它的块中有效
        // 这避免了作用域违规
    }

    /// 查找变量定义
    /// 1. 找不到就添加块参数并作为定义
    /// 2. 如果pred唯一且sealed，那么该块中的定义与前驱相同，无需块参数
    /// 3. 如果有循环，选择在循环入口处添加块参数
    fn find_var(&mut self, mut block: Block, var: VarName, ty: Type) -> (ValueToken, Block) {
        // 1. 尝试沿单前驱链向上查找（分两步避免借用冲突）
        self.visited.clear();

        // 第一步：只查找，收集信息
        let mut search_block = block;
        let found_result = loop {
            if !self.visited.insert(search_block) {
                break None; // 检测到循环
            }

            // 检查当前块是否有定义
            if self.variables.contains_key(var) {
                if let Some(block_map) = self.variables.get(var) {
                    if let Some(Some(val)) = block_map.get(search_block) {
                        break Some((*val, search_block));
                    }
                }
            }

            // 移动到前驱块
            if let Some(pred) = self.ssa_blocks[search_block].single_pred {
                search_block = pred;
            } else {
                break None;
            }
        };

        // 如果找到了定义，需要检查是否可以直接使用
        if let Some((val, found_block)) = found_result {
            // 如果值就在当前块定义，可以直接使用
            if found_block == block {
                self.results.push(val);
                return (val, found_block);
            }

            // 如果值来自其他块，不能直接使用（会导致作用域违规）
            // 需要为当前块创建块参数，并让前驱传递这个值
            // 继续执行下面的代码来创建块参数
        }

        // 2. 如果找不到，说明到达了一个合并点或未定义点，需要创建新的 SSA 值
        // append_block_param 已经正确处理了数组类型（会创建两个块参数）
        let val_token = self.module.append_block_param(block, ty);

        // 确保变量映射存在
        if !self.variables.contains_key(var) {
            self.variables.insert(var, RefSparseMap::new());
        }
        // 确保块键存在
        if !self.variables[var].contains_key(block) {
            self.variables[var].insert(block, None);
        }
        self.variables[var][block] = Some(val_token);

        // 3. 为新创建的块参数，安排对所有前驱的递归查找任务
        match &mut self.ssa_blocks[block].sealed {
            Sealed::Yes => self.begin_pred_lookup(val_token, block),
            Sealed::No { undef_vars } => {
                // eprintln!("  块 {} 未密封，添加变量 {:?} 到未定义列表", block, var);
                undef_vars.push(var);
                self.results.push(val_token);
            }
        }

        (val_token, block)
    }

    /// 开始前驱查找
    fn begin_pred_lookup(&mut self, sentinel: ValueToken, dest_block: Block) {
        // 添加完成查找任务
        self.tasks
            .push(Task::FinishPredLookup(sentinel, dest_block));

        // 为每个前驱添加使用变量任务
        let preds = self.ssa_blocks[dest_block].preds.clone(); // 复制以避免借用冲突
        self.tasks.extend(
            preds
                .into_iter()
                .rev() // 反向添加以保持正确的处理顺序
                .map(Task::UseVar),
        );
    }

    /// 完成前驱查找
    fn finish_pred_lookup(&mut self, sentinel: ValueToken, dest_block: Block) -> ValueToken {
        let num_preds = self.block_preds(dest_block).len();

        // eprintln!(
        //     "finish_pred_lookup: 块 {}, 前驱数 = {}, sentinel = {:?}",
        //     dest_block, num_preds, sentinel
        // );

        // 从结果栈中取出所有前驱的值
        let pred_results: Vec<ValueToken> = self
            .results
            .drain(self.results.len() - num_preds..)
            .collect();

        // eprintln!("  前驱结果: {:?}", pred_results);

        // 解析别名并检查是否所有前驱都使用相同的值
        let resolved_vals: Vec<ValueToken> = pred_results
            .iter()
            .map(|&val_token| self.resolve_aliases(val_token))
            .filter(|&val_token| val_token != sentinel)
            .collect();

        // 检查是否可以安全地优化掉块参数
        let pred_val = if let Some(first_val_token) = resolved_vals.first() {
            let (first_val, _) = *first_val_token;

            // 检查所有值是否都与第一个值相同
            let all_same = resolved_vals.iter().all(|val| val == first_val_token);

            if all_same {
                // 关键检查：如果这个唯一的值是另一个块的块参数，那么我们不能消除Phi
                if let Value::BlockParam {
                    block: param_block, ..
                } = first_val
                {
                    if param_block != dest_block {
                        // 这个值来自前驱块的参数，不能直接使用（会导致作用域违规）
                        // 必须保留当前块的参数，通过跳转指令传递
                        None
                    } else {
                        // 值是当前块自己的块参数（可能在循环中发生），可以优化
                        Some(*first_val_token)
                    }
                } else {
                    // 值不是块参数（例如是常量或指令结果），可以安全地优化
                    Some(*first_val_token)
                }
            } else {
                // 值不唯一，必须使用Phi
                None
            }
        } else {
            // 变量从未定义，创建零值初始化
            let zero_val = self.emit_zero(sentinel);
            Some(zero_val)
        };

        if let Some(pred_val) = pred_val {
            // 检查块参数是否已经被使用
            let (sent_val, sent_token) = sentinel;
            if let Value::BlockParam { block, idx, .. } = sent_val {
                // 检查块中是否有指令使用了这个块参数或其关联的令牌
                let is_used = self.is_value_used_in_block(sent_val, block)
                    || (sent_token.is_some()
                        && self.is_value_used_in_block(sent_token.unwrap(), block));

                if is_used {
                    // 块参数已被使用，不能优化，必须保留并传递参数
                    // eprintln!("  块参数已被使用，保留并传递参数");
                    self.add_pred_args(dest_block, &pred_results);
                    sentinel
                } else {
                    // 可以安全地移除块参数并创建别名
                    // eprintln!("  可以优化：移除块参数");
                    self.remove_block_param_and_alias(sentinel, pred_val);
                    pred_val
                }
            } else {
                // 不是块参数，可以优化
                // eprintln!("  可以优化：移除块参数");
                self.remove_block_param_and_alias(sentinel, pred_val);
                pred_val
            }
        } else {
            // 必须保留块参数，为每个前驱添加参数
            // eprintln!("  需要块参数：调用add_pred_args");
            self.add_pred_args(dest_block, &pred_results);
            sentinel
        }
    }

    /// 运行状态机
    fn run_state_machine(&mut self, var: VarName, ty: Type) -> ValueToken {
        while let Some(task) = self.tasks.pop() {
            match task {
                Task::UseVar(branch) => {
                    let block = self.module.inst_block(branch);
                    // 直接调用 use_var_nonlocal 将值推入结果栈
                    self.use_var_nonlocal(block, var, ty);
                }
                Task::FinishPredLookup(sentinel, dest_block) => {
                    let val = self.finish_pred_lookup(sentinel, dest_block);
                    self.results.push(val);
                }
            }
        }

        debug_assert_eq!(self.results.len(), 1);
        self.results.pop().unwrap()
    }

    //==============================================================================
    // 辅助方法
    //==============================================================================

    /// 解析值的别名
    fn resolve_aliases(&self, val_token: ValueToken) -> ValueToken {
        // 对于 ValueToken，需要分别解析值和令牌的别名
        let (val, token) = val_token;

        // 递归解析值的别名
        let resolved_val = self.resolve_value_alias(val);

        // 如果有令牌，也要解析令牌的别名
        let resolved_token = token.map(|t| self.resolve_value_alias(t));

        (resolved_val, resolved_token)
    }

    /// 解析单个值的别名
    fn resolve_value_alias(&self, mut val: Value) -> Value {
        // 追踪已访问的值，防止循环引用
        let mut visited = HashSet::new();

        while let Value::Placeholder { ty, id } = val {
            if !visited.insert(id) {
                // 检测到循环引用，返回当前值
                break;
            }

            // 占位符在我们的设计中不应该出现
            // 如果出现，说明有编程错误
            panic!("出现意外的占位符值: id={}", id);
        }

        val
    }

    /// 创建零值初始化
    fn emit_zero(&mut self, val_token: ValueToken) -> ValueToken {
        let (val, token) = val_token;
        let ty = val.ty();

        match self.module.get_ty(ty) {
            TypeNode::Bool => (Value::bool_val(ty, false), None),
            TypeNode::Int32 => (Value::int32_val(ty, 0), None),
            TypeNode::Float32 => (Value::float32_val(ty, 0.0), None),
            TypeNode::ArrayPtr { .. } => {
                // 数组指针不应该未初始化
                panic!("未初始化的数组指针变量");
            }
            _ => (Value::unit_val(ty), None),
        }
    }

    /// 移除块参数并创建别名
    fn remove_block_param_and_alias(&mut self, sentinel: ValueToken, target: ValueToken) {
        let (sent_val, sent_token) = sentinel;
        let (tgt_val, tgt_token) = target;

        // 收集需要移除的参数索引
        let mut indices_to_remove = Vec::new();

        // 处理值的别名
        if let Value::BlockParam { block, idx, .. } = sent_val {
            indices_to_remove.push((block, idx));

            // 移除参数后需要更新所有引用
            for var_map in self.variables.values_mut() {
                if let Some(Some(val_token)) = var_map.get_mut(block) {
                    if val_token.0 == sent_val {
                        val_token.0 = tgt_val;
                    } else if let Value::BlockParam {
                        block: b,
                        idx: i,
                        ty,
                    } = val_token.0
                    {
                        // 如果是同一个块的参数，且索引大于被移除的参数，需要调整索引
                        if b == block && i > idx {
                            val_token.0 = Value::BlockParam {
                                block: b,
                                idx: i - 1,
                                ty,
                            };
                        }
                    }
                }
            }
        }

        // 处理令牌的别名
        if let (Some(sent_tok), Some(tgt_tok)) = (sent_token, tgt_token) {
            if let Value::BlockParam { block, idx, .. } = sent_tok {
                indices_to_remove.push((block, idx));

                // 更新所有引用该块参数令牌的变量定义
                for var_map in self.variables.values_mut() {
                    if let Some(Some(val_token)) = var_map.get_mut(block) {
                        if val_token.1 == Some(sent_tok) {
                            val_token.1 = Some(tgt_tok);
                        } else if let Some(Value::BlockParam {
                            block: b,
                            idx: i,
                            ty,
                        }) = val_token.1
                        {
                            // 如果是同一个块的参数，且索引大于被移除的参数，需要调整索引
                            if b == block && i > idx {
                                val_token.1 = Some(Value::BlockParam {
                                    block: b,
                                    idx: i - 1,
                                    ty,
                                });
                            }
                        }
                    }
                }
            }
        }

        // 按索引从大到小排序，这样移除时不会影响较小索引的位置
        indices_to_remove.sort_by(|a, b| b.1.cmp(&a.1));

        // 从Module中物理移除块参数
        for (block, idx) in indices_to_remove {
            self.module.remove_block_param(block, idx);
        }
    }

    /// 为前驱添加跳转参数
    fn add_pred_args(&mut self, dest_block: Block, pred_vals: &[ValueToken]) {
        let preds = self.ssa_blocks[dest_block].preds.clone();

        // eprintln!(
        //     "add_pred_args: 目标块 {}, 前驱数 = {}, 值 = {:?}",
        //     dest_block,
        //     preds.len(),
        //     pred_vals
        // );

        for (idx, &val_token) in pred_vals.iter().enumerate() {
            let pred_inst = preds[idx];
            let (val, token) = val_token;

            // eprintln!("  处理前驱 {}: 指令 {}, 值 {:?}", idx, pred_inst, val_token);

            // 获取指令并修改其跳转参数
            match &mut self.module.pool.insts[pred_inst] {
                Instruction::Jump { target, args } => {
                    if *target == dest_block {
                        // 获取或创建参数列表
                        let args_vec = if let Some(vec) = self.module.pool.value_vecs.get(*args) {
                            let mut new_vec = vec.clone();
                            new_vec.push(val);
                            if let Some(tok) = token {
                                new_vec.push(tok);
                            }
                            new_vec
                        } else {
                            let mut new_vec = Vec::new();
                            new_vec.push(val);
                            if let Some(tok) = token {
                                new_vec.push(tok);
                            }
                            new_vec
                        };
                        // 插入新的参数列表并更新引用
                        *args = self.module.pool.value_vecs.insert(args_vec);
                    }
                }
                Instruction::Branch {
                    cond,
                    then_target,
                    then_args,
                    else_target,
                    else_args,
                } => {
                    // 检查是哪个分支跳转到目标块
                    if *then_target == dest_block {
                        // 获取或创建 then 参数列表
                        let args_vec =
                            if let Some(vec) = self.module.pool.value_vecs.get(*then_args) {
                                let mut new_vec = vec.clone();
                                new_vec.push(val);
                                if let Some(tok) = token {
                                    new_vec.push(tok);
                                }
                                new_vec
                            } else {
                                let mut new_vec = Vec::new();
                                new_vec.push(val);
                                if let Some(tok) = token {
                                    new_vec.push(tok);
                                }
                                new_vec
                            };
                        *then_args = self.module.pool.value_vecs.insert(args_vec);
                    } else if *else_target == dest_block {
                        // 获取或创建 else 参数列表
                        let args_vec =
                            if let Some(vec) = self.module.pool.value_vecs.get(*else_args) {
                                let mut new_vec = vec.clone();
                                new_vec.push(val);
                                if let Some(tok) = token {
                                    new_vec.push(tok);
                                }
                                new_vec
                            } else {
                                let mut new_vec = Vec::new();
                                new_vec.push(val);
                                if let Some(tok) = token {
                                    new_vec.push(tok);
                                }
                                new_vec
                            };
                        *else_args = self.module.pool.value_vecs.insert(args_vec);
                    }
                }
                _ => {
                    panic!("前驱指令 {pred_inst} 不是跳转指令");
                }
            }
        }
    }
}

impl Drop for SSABuilder {
    fn drop(&mut self) {
        // 确保状态机已清空
        debug_assert!(self.tasks.is_empty(), "SSABuilder 析构时任务栈非空");
        debug_assert!(self.results.is_empty(), "SSABuilder 析构时结果栈非空");
    }
}

//==============================================================================
// 公共 API - AST 转换支持
//==============================================================================

impl SSABuilder {
    /// 创建并声明一个新的基本块
    pub fn create_block(&mut self, func: Func) -> Block {
        // 获取并递增函数的块索引
        let index = self.next_index.get(func).copied().unwrap_or(0);
        self.next_index.insert(func, index + 1);

        let block = self.module.pool.blocks.insert(BlockNode {
            func,
            index,
            params: Vec::new(),
            insts: Vec::new(),
            span: None,
        });
        // 直接插入到 ssa_blocks，避免键不存在的问题
        self.ssa_blocks.insert(block, SSABlockData::default());
        block
    }

    /// 添加指令到块
    pub fn add_inst(&mut self, block: Block, inst: Instruction) -> Inst {
        let inst_ref = self.module.pool.insts.insert(inst);
        // 对于 RefSecMap，需要使用 insert 方法
        self.module
            .pool
            .inst_nodes
            .insert(inst_ref, InstNode { block });
        self.module.pool.blocks[block].insts.push(inst_ref);
        inst_ref
    }

    /// 获取当前函数
    pub fn current_func(&self) -> Option<Func> {
        self.current_func
    }

    /// 设置当前函数
    pub fn set_current_func(&mut self, func: Func) {
        self.current_func = Some(func);
    }

    /// 完成当前块的构建
    pub fn finish_block(&mut self, block: Block) {
        // 如果块没有终结指令，添加 unreachable
        let block_data = &self.module.pool.blocks[block];
        if block_data.insts.is_empty() || !self.is_terminator(block_data.insts.last().copied()) {
            self.add_inst(block, Instruction::Unreachable);
        }
    }

    /// 判断指令是否为终结指令
    fn is_terminator(&self, inst: Option<Inst>) -> bool {
        match inst {
            Some(inst_ref) => matches!(
                self.module.pool.insts[inst_ref],
                Instruction::Jump { .. }
                    | Instruction::Branch { .. }
                    | Instruction::Return { .. }
                    | Instruction::Unreachable
            ),
            None => false,
        }
    }

    /// 获取指令的多返回值
    pub fn inst_results(&mut self, inst: Inst, result_count: usize) -> Vec<Value> {
        // 根据指令类型推导结果类型
        let inst_data = &self.module.pool.insts[inst];

        // 根据不同的指令类型生成结果
        match inst_data {
            Instruction::Binary { op, lhs, rhs } => {
                // 二元运算的结果类型
                let result_ty = match op {
                    Op::IAdd | Op::ISub | Op::IMul | Op::IDiv | Op::IMod => lhs.ty(),
                    Op::FAdd | Op::FSub | Op::FMul | Op::FDiv => lhs.ty(),
                    Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge | Op::And | Op::Or => {
                        self.module.bool_ty()
                    }
                };
                vec![Value::Inst {
                    ty: result_ty,
                    inst,
                    idx: 0,
                }]
            }
            Instruction::Unary { op, val } => {
                // 一元运算的结果类型
                let result_ty = match op {
                    UnaryOp::INeg => val.ty(),
                    UnaryOp::FNeg => val.ty(),
                    UnaryOp::Not => self.module.bool_ty(),
                };
                vec![Value::Inst {
                    ty: result_ty,
                    inst,
                    idx: 0,
                }]
            }
            Instruction::Cast { to, .. } => {
                // 类型转换的结果类型
                vec![Value::Inst {
                    ty: *to,
                    inst,
                    idx: 0,
                }]
            }
            Instruction::ArrayAlloc { elem, dims, .. } => {
                // 数组分配返回指针和令牌
                let ptr_ty = self.module.arptr_ty(elem.clone(), dims.clone());
                let token_ty = self.module.token_ty();
                vec![
                    Value::Inst {
                        ty: ptr_ty,
                        inst,
                        idx: 0,
                    },
                    Value::Inst {
                        ty: token_ty,
                        inst,
                        idx: 1,
                    },
                ]
            }
            Instruction::ArrayGet { ptr, .. } => {
                // 从数组指针类型中获取元素类型
                let ptr_ty = ptr.ty();
                if let TypeNode::ArrayPtr { elem, .. } = self.module.get_ty(ptr_ty) {
                    vec![Value::Inst {
                        ty: *elem,
                        inst,
                        idx: 0,
                    }]
                } else {
                    // 如果不是数组指针，默认返回 int32
                    vec![Value::Inst {
                        ty: self.module.int32_ty(),
                        inst,
                        idx: 0,
                    }]
                }
            }
            Instruction::ArrayPut { .. } => {
                // 数组写入返回新的令牌
                vec![Value::Inst {
                    ty: self.module.token_ty(),
                    inst,
                    idx: 0,
                }]
            }
            Instruction::ArraySlice { ptr, .. } => {
                // 数组切片返回新的指针
                vec![Value::Inst {
                    ty: ptr.ty(),
                    inst,
                    idx: 0,
                }]
            }
            Instruction::GlobalScalarGet { .. } => {
                // TODO: 需要实际类型
                vec![Value::Inst {
                    ty: self.module.int32_ty(),
                    inst,
                    idx: 0,
                }]
            }
            Instruction::GlobalScalarSet { .. } => {
                vec![Value::Inst {
                    ty: self.module.token_ty(),
                    inst,
                    idx: 0,
                }]
            }
            Instruction::Call { func, .. } => {
                // 函数调用返回类型根据函数签名
                let func_data = &self.module.pool.functions[*func];
                let returns = &func_data.signature.returns;
                returns
                    .iter()
                    .enumerate()
                    .map(|(idx, &ty)| Value::Inst {
                        ty,
                        inst,
                        idx: idx as u32,
                    })
                    .collect()
            }
            _ => vec![], // Jump, Branch, Return, Unreachable 没有返回值
        }
        .into_iter()
        .take(result_count)
        .collect()
    }

    // 删除未使用的方法 get_inst_result_types
    // 该方法已被 inst_results 取代，后者基于实际值类型推导

    /// 获取二元运算结果类型
    fn get_binary_result_type(&self, op: Op, lhs_ty: Type, rhs_ty: Type) -> Type {
        match op {
            Op::IAdd | Op::ISub | Op::IMul | Op::IDiv | Op::IMod => self.module.int32_ty(),
            Op::FAdd | Op::FSub | Op::FMul | Op::FDiv => self.module.float32_ty(),
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge | Op::And | Op::Or => {
                self.module.bool_ty()
            }
        }
    }

    /// 获取一元运算结果类型
    fn get_unary_result_type(&self, op: UnaryOp, val_ty: Type) -> Type {
        match op {
            UnaryOp::INeg => self.module.int32_ty(),
            UnaryOp::FNeg => self.module.float32_ty(),
            UnaryOp::Not => self.module.bool_ty(),
        }
    }

    /// 检查某个值是否在块内被使用
    fn is_value_used_in_block(&self, value: Value, block: Block) -> bool {
        let block_data = &self.module.pool.blocks[block];

        // 遍历块中的所有指令
        for &inst_ref in &block_data.insts {
            let inst = &self.module.pool.insts[inst_ref];

            // 检查指令的所有操作数
            match inst {
                Instruction::Binary { lhs, rhs, .. } => {
                    if *lhs == value || *rhs == value {
                        return true;
                    }
                }
                Instruction::Unary { val, .. } => {
                    if *val == value {
                        return true;
                    }
                }
                Instruction::Cast { val, .. } => {
                    if *val == value {
                        return true;
                    }
                }
                Instruction::ArrayAlloc { .. } => {
                    // ArrayAlloc 不使用其他值作为操作数
                }
                Instruction::ArrayGet {
                    ptr,
                    indices,
                    token,
                } => {
                    if *ptr == value || *token == value {
                        return true;
                    }
                    // 检查索引中的值
                    if let Some(indices_vec) = self.module.pool.value_vecs.get(*indices) {
                        for idx_val in indices_vec {
                            if *idx_val == value {
                                return true;
                            }
                        }
                    }
                }
                Instruction::ArrayPut {
                    ptr,
                    indices,
                    value: val,
                    token,
                } => {
                    if *ptr == value || *val == value || *token == value {
                        return true;
                    }
                    // 检查索引中的值
                    if let Some(indices_vec) = self.module.pool.value_vecs.get(*indices) {
                        for idx_val in indices_vec {
                            if *idx_val == value {
                                return true;
                            }
                        }
                    }
                }
                Instruction::ArraySlice { ptr, sdims } => {
                    if *ptr == value {
                        return true;
                    }
                    // 检查切片维度中的值
                    if let Some(sdims_vec) = self.module.pool.value_vecs.get(*sdims) {
                        for dim_val in sdims_vec {
                            if *dim_val == value {
                                return true;
                            }
                        }
                    }
                }
                Instruction::GlobalScalarGet { global, token } => {
                    if *global == value || *token == value {
                        return true;
                    }
                }
                Instruction::GlobalScalarSet {
                    global,
                    value: val,
                    token,
                } => {
                    if *global == value || *val == value || *token == value {
                        return true;
                    }
                }
                Instruction::Call { args, .. } => {
                    // 检查函数调用参数
                    if let Some(args_vec) = self.module.pool.value_vecs.get(*args) {
                        for arg_val in args_vec {
                            if *arg_val == value {
                                return true;
                            }
                        }
                    }
                }
                Instruction::Jump { args, .. } => {
                    // 检查跳转参数
                    if let Some(args_vec) = self.module.pool.value_vecs.get(*args) {
                        for arg_val in args_vec {
                            if *arg_val == value {
                                return true;
                            }
                        }
                    }
                }
                Instruction::Branch {
                    cond,
                    then_args,
                    else_args,
                    ..
                } => {
                    if *cond == value {
                        return true;
                    }
                    // 检查 then 分支参数
                    if let Some(args_vec) = self.module.pool.value_vecs.get(*then_args) {
                        for arg_val in args_vec {
                            if *arg_val == value {
                                return true;
                            }
                        }
                    }
                    // 检查 else 分支参数
                    if let Some(args_vec) = self.module.pool.value_vecs.get(*else_args) {
                        for arg_val in args_vec {
                            if *arg_val == value {
                                return true;
                            }
                        }
                    }
                }
                Instruction::Return { returns } => {
                    // 检查返回值
                    if let Some(returns_vec) = self.module.pool.value_vecs.get(*returns) {
                        for ret_val in returns_vec {
                            if *ret_val == value {
                                return true;
                            }
                        }
                    }
                }
                Instruction::Unreachable => {
                    // Unreachable 不使用任何值
                }
            }
        }

        false
    }
}
