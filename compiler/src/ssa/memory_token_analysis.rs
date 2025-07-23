//! 内存令牌分析和修复
//! 
//! 负责：
//! 1. 跟踪内存令牌的版本和传递
//! 2. 替换占位符token为正确的值
//! 3. 处理循环中的token phi节点
//! 4. 确保ArrayPut产生的新token被正确使用
//! 5. 修复块参数中的错误（如额外的unit参数）

use super::ir::*;
use super::ssa_analysis::SSAAnalysisContext;
use crate::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};

/// 内存令牌分析器
pub struct MemoryTokenAnalyzer {
    /// 分析上下文
    analysis_ctx: HashMap<FunctionRef, SSAAnalysisContext>,
}

impl MemoryTokenAnalyzer {
    pub fn new() -> Self {
        Self {
            analysis_ctx: HashMap::new(),
        }
    }
    
    /// 分析并修复整个模块的内存令牌
    pub fn analyze_and_fix(mut self, module: &mut Module) -> Result<(), String> {
        // 收集所有非外部函数
        let func_refs: Vec<_> = module
            .ref_pool
            .functions
            .iter()
            .filter(|(_, f)| !f.is_external)
            .map(|(k, _)| k)
            .collect();
            
        // 分析每个函数
        for func_ref in func_refs {
            self.analyze_function(module, func_ref)?;
        }
        
        Ok(())
    }
    
    /// 分析单个函数
    fn analyze_function(&mut self, module: &mut Module, func_ref: FunctionRef) -> Result<(), String> {
        let func = &module.ref_pool.functions[func_ref];
        log::debug!("Analyzing memory tokens for function '{}'", func.name);
        
        // 创建token状态跟踪器
        let mut token_state = TokenState::new();
        
        // 初始化函数参数中的数组指针和token
        self.initialize_function_params(module, func_ref, &mut token_state)?;
        
        // 如果函数没有任何输入token，创建一个初始token
        if token_state.get_latest_token().is_none() {
            // 检查函数是否有任何数组参数
            let has_array_params = func.signature.params.iter()
                .any(|&ty| matches!(module.ref_pool.types[ty], TypeData::ArrayPtr { .. }));
            
            if !has_array_params {
                // 创建一个初始内存token
                let mem_token_ty = module.mem_token_ty();
                let initial_token = Value::Const {
                    ty: mem_token_ty,
                    c: ConstValue::Unit, // 使用Unit作为初始token的值
                };
                token_state.update_latest_token(initial_token);
                log::debug!("Created initial memory token for function '{}'", func.name);
            }
        }
        
        // 使用工作列表算法遍历所有基本块
        let mut worklist = VecDeque::new();
        let mut visited = HashSet::new();
        
        worklist.push_back(func.entry);
        visited.insert(func.entry);
        
        while let Some(block) = worklist.pop_front() {
            // 处理当前块
            self.process_block(module, func_ref, block, &mut token_state)?;
            
            // 添加后继块到工作列表
            if let Some(block_data) = module.ref_pool.basic_blocks.get(block) {
                match &block_data.terminator {
                    Terminator::Jump { target, .. } => {
                        if visited.insert(*target) {
                            worklist.push_back(*target);
                        }
                    }
                    Terminator::Branch { then_target, else_target, .. } => {
                        if visited.insert(*then_target) {
                            worklist.push_back(*then_target);
                        }
                        if visited.insert(*else_target) {
                            worklist.push_back(*else_target);
                        }
                    }
                    _ => {}
                }
            }
        }
        
        Ok(())
    }
    
    /// 初始化函数参数中的数组指针和token
    fn initialize_function_params(
        &self,
        module: &Module,
        func_ref: FunctionRef,
        token_state: &mut TokenState,
    ) -> Result<(), String> {
        let func = &module.ref_pool.functions[func_ref];
        
        let mut i = 0;
        while i < func.signature.params.len() {
            let param_ty = func.signature.params[i];
            if let TypeData::ArrayPtr { .. } = module.ref_pool.types[param_ty] {
                // 这是一个数组参数
                let ptr_val = Value::FnParam {
                    ty: param_ty,
                    func: func_ref,
                    idx: i as u32,
                };
                
                // 下一个参数应该是对应的token
                if i + 1 < func.signature.params.len() {
                    let token_val = Value::FnParam {
                        ty: func.signature.params[i + 1],
                        func: func_ref,
                        idx: (i + 1) as u32,
                    };
                    
                    token_state.associate_token(ptr_val, token_val);
                    log::debug!("Associated function param {:?} with token {:?}", ptr_val, token_val);
                    i += 2; // 跳过token参数
                } else {
                    log::warn!("Array parameter at index {} missing corresponding token", i);
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        
        Ok(())
    }
    
    /// 处理单个基本块
    fn process_block(
        &self,
        module: &mut Module,
        func_ref: FunctionRef,
        block: BasicBlockRef,
        token_state: &mut TokenState,
    ) -> Result<(), String> {
        log::debug!("Processing block {} for token fixes", block);
        
        // 处理块参数中的数组指针和token
        self.process_block_params(module, block, token_state)?;
        
        // 处理块中的指令
        self.process_block_instructions(module, block, token_state)?;
        
        // 处理终结器
        self.process_terminator(module, block, token_state)?;
        
        Ok(())
    }
    
    /// 处理块参数中的数组指针和token
    fn process_block_params(
        &self,
        module: &mut Module,
        block: BasicBlockRef,
        token_state: &mut TokenState,
    ) -> Result<(), String> {
        let block_data = &module.ref_pool.basic_blocks[block];
        let params = block_data.params.clone();
        
        let mut i = 0;
        while i < params.len() {
            let param_ty = params[i];
            if let TypeData::ArrayPtr { .. } = module.ref_pool.types[param_ty] {
                // 这是一个数组参数
                let ptr_val = Value::BlockParam {
                    ty: param_ty,
                    block,
                    idx: i as u32,
                };
                
                // 下一个参数应该是token
                if i + 1 < params.len() && matches!(module.ref_pool.types[params[i + 1]], TypeData::MemToken) {
                    let token_val = Value::BlockParam {
                        ty: params[i + 1],
                        block,
                        idx: (i + 1) as u32,
                    };
                    
                    token_state.associate_token(ptr_val, token_val);
                    i += 2;
                } else {
                    log::warn!("Block {} array parameter at index {} missing token", block, i);
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        
        Ok(())
    }
    
    /// 处理块中的指令
    fn process_block_instructions(
        &self,
        module: &mut Module,
        block: BasicBlockRef,
        token_state: &mut TokenState,
    ) -> Result<(), String> {
        let block_data = &module.ref_pool.basic_blocks[block];
        let insts = block_data.insts.clone();
        let mem_token_ty = module.mem_token_ty(); // 提前获取token类型
        
        for inst_ref in insts {
            if let Some(inst) = module.ref_pool.instructions.get_mut(inst_ref) {
                match inst {
                    Instruction::ArrayAlloc { elem, dims, .. } => {
                        // ArrayAlloc产生ptr和token
                        // 手动构建数组指针类型
                        let array_type = TypeData::ArrayPtr {
                            elem: *elem,
                            dims: *dims,
                        };
                        let ptr_ty = module.ref_pool.types.intern(&array_type);
                        
                        let ptr_val = Value::Inst {
                            ty: ptr_ty,
                            inst: inst_ref,
                            idx: 0,
                        };
                        let token_val = Value::Inst {
                            ty: mem_token_ty,
                            inst: inst_ref,
                            idx: 1,
                        };
                        
                        token_state.associate_token(ptr_val, token_val);
                    }
                    
                    Instruction::ArrayGet { ptr, token, .. } => {
                        // 替换占位符token
                        if matches!(token, Value::Placeholder { .. }) {
                            if let Some(real_token) = token_state.get_token_for_ptr(ptr) {
                                *token = real_token;
                                log::debug!("Fixed ArrayGet token for {:?} in block {}", ptr, block);
                            } else {
                                log::warn!("Could not find token for ArrayGet ptr {:?} in block {}", ptr, block);
                            }
                        }
                    }
                    
                    Instruction::ArrayPut { ptr, token, .. } => {
                        // 替换占位符token
                        if matches!(token, Value::Placeholder { .. }) {
                            if let Some(real_token) = token_state.get_token_for_ptr(ptr) {
                                *token = real_token;
                                log::debug!("Fixed ArrayPut token for {:?} in block {}", ptr, block);
                            } else {
                                log::warn!("Could not find token for ArrayPut ptr {:?} in block {}", ptr, block);
                            }
                        }
                        
                        // ArrayPut产生新的token
                        let new_token = Value::Inst {
                            ty: mem_token_ty,
                            inst: inst_ref,
                            idx: 0,
                        };
                        
                        // 更新token关联
                        token_state.update_token(*ptr, new_token);
                    }
                    
                    Instruction::Call { func: called_func, args } => {
                        // 修复函数调用参数中的token占位符
                        let args_vec = module.ref_pool.value_vecs[*args].clone();
                        let mut fixed_args = args_vec.clone();
                        let mut args_changed = false;
                        
                        // 获取函数签名信息
                        let (params, returns) = {
                            let func_data = &module.ref_pool.functions[*called_func];
                            (func_data.signature.params.clone(), func_data.signature.returns.clone())
                        };
                        
                        // 扫描参数，修复token占位符
                        let mut param_idx = 0;
                        let mut arg_idx = 0;
                        while param_idx < params.len() && arg_idx < args_vec.len() {
                            if matches!(module.ref_pool.types[params[param_idx]], TypeData::MemToken) {
                                // 这是一个token参数
                                if matches!(args_vec[arg_idx], Value::Placeholder { .. }) {
                                    // 查找前一个参数是否是数组指针
                                    if param_idx > 0 && arg_idx > 0 {
                                        if let TypeData::ArrayPtr { .. } = module.ref_pool.types[params[param_idx - 1]] {
                                            let ptr_arg = &args_vec[arg_idx - 1];
                                            if let Some(token) = token_state.get_token_for_ptr(ptr_arg) {
                                                fixed_args[arg_idx] = token;
                                                args_changed = true;
                                                log::debug!("Fixed call argument token for ptr {:?}", ptr_arg);
                                            }
                                        }
                                    }
                                    
                                    // 如果还是没找到，使用最新的token
                                    if matches!(fixed_args[arg_idx], Value::Placeholder { .. }) {
                                        if let Some(latest) = token_state.get_latest_token() {
                                            fixed_args[arg_idx] = latest;
                                            args_changed = true;
                                            log::debug!("Fixed call argument token using latest token");
                                        }
                                    }
                                }
                                param_idx += 1;
                                arg_idx += 1;
                            } else {
                                param_idx += 1;
                                arg_idx += 1;
                            }
                        }
                        
                        if args_changed {
                            let new_args = module.ref_pool.intern_values(fixed_args);
                            if let Instruction::Call { args, .. } = &mut module.ref_pool.instructions[inst_ref] {
                                *args = new_args;
                            }
                        }
                        
                        // 处理函数调用的返回值
                        
                        // 查找返回的数组指针和对应的token
                        let mut i = 0;
                        let mut result_idx = 0;
                        while i < returns.len() {
                            if let TypeData::ArrayPtr { .. } = module.ref_pool.types[returns[i]] {
                                let ptr_val = Value::Inst {
                                    ty: returns[i],
                                    inst: inst_ref,
                                    idx: result_idx,
                                };
                                
                                // 下一个返回值应该是token
                                if i + 1 < returns.len() && matches!(module.ref_pool.types[returns[i + 1]], TypeData::MemToken) {
                                    let token_val = Value::Inst {
                                        ty: returns[i + 1],
                                        inst: inst_ref,
                                        idx: result_idx + 1,
                                    };
                                    
                                    token_state.associate_token(ptr_val, token_val);
                                    token_state.update_latest_token(token_val);
                                    i += 2;
                                    result_idx += 2;
                                } else {
                                    i += 1;
                                    result_idx += 1;
                                }
                            } else {
                                i += 1;
                                result_idx += 1;
                            }
                        }
                    }
                    
                    Instruction::GlobalScalarGet { global, token } => {
                        // 修复全局变量访问的token占位符
                        if matches!(token, Value::Placeholder { .. }) {
                            if let Some(latest) = token_state.get_latest_token() {
                                *token = latest;
                                log::debug!("Fixed GlobalScalarGet token using latest token");
                            } else {
                                log::warn!("Could not fix GlobalScalarGet token - no latest token available");
                            }
                        }
                        
                        // GlobalScalarGet产生一个指针，需要关联token
                        if let Value::GlobalSymbol { ty, sym } = global {
                            let global_data = &module.ref_pool.globals[*sym];
                            if let TypeData::ArrayPtr { .. } = module.ref_pool.types[global_data.ty] {
                                // 这是一个数组全局变量
                                let ptr_val = Value::Inst {
                                    ty: global_data.ty,
                                    inst: inst_ref,
                                    idx: 0,
                                };
                                
                                // 关联指针和使用的token
                                token_state.associate_token(ptr_val, *token);
                            }
                        }
                    }
                    
                    Instruction::GlobalScalarSet { global, value, token } => {
                        // 修复全局变量设置的token占位符
                        if matches!(token, Value::Placeholder { .. }) {
                            if let Some(latest) = token_state.get_latest_token() {
                                *token = latest;
                                log::debug!("Fixed GlobalScalarSet token using latest token");
                            } else {
                                log::warn!("Could not fix GlobalScalarSet token - no latest token available");
                            }
                        }
                        
                        // GlobalScalarSet产生新的token
                        let new_token = Value::Inst {
                            ty: mem_token_ty,
                            inst: inst_ref,
                            idx: 0,
                        };
                        token_state.update_latest_token(new_token);
                    }
                    
                    _ => {}
                }
            }
        }
        
        Ok(())
    }
    
    /// 处理终结器
    fn process_terminator(
        &self,
        module: &mut Module,
        block: BasicBlockRef,
        token_state: &mut TokenState,
    ) -> Result<(), String> {
        let block_data = &module.ref_pool.basic_blocks[block];
        
        match &block_data.terminator {
            Terminator::Jump { target, args } => {
                // 建立跳转参数到目标块参数的别名关系
                let args_vec = module.ref_pool.value_vecs[*args].clone();
                let target_block = &module.ref_pool.basic_blocks[*target];
                let target_params = &target_block.params;
                
                // 确保参数数量匹配
                if args_vec.len() == target_params.len() {
                    for (i, arg_val) in args_vec.iter().enumerate() {
                        let param_val = Value::BlockParam {
                            ty: target_params[i],
                            block: *target,
                            idx: i as u32,
                        };
                        
                        // 建立别名关系：目标块参数 -> 源值
                        token_state.add_alias(param_val, arg_val.clone());
                        
                        // 如果是数组指针，同时传播token关联
                        if let TypeData::ArrayPtr { .. } = module.ref_pool.types[target_params[i]] {
                            if let Some(token) = token_state.get_token_for_ptr(arg_val) {
                                // 下一个参数应该是token
                                if i + 1 < target_params.len() {
                                    let param_token = Value::BlockParam {
                                        ty: target_params[i + 1],
                                        block: *target,
                                        idx: (i + 1) as u32,
                                    };
                                    token_state.associate_token(param_val, param_token);
                                }
                            }
                        }
                    }
                }
            }
            Terminator::Branch { cond, then_target, else_target, then_args, else_args } => {
                // 处理then分支
                let args_vec = module.ref_pool.value_vecs[*then_args].clone();
                let target_block = &module.ref_pool.basic_blocks[*then_target];
                let target_params = &target_block.params;
                
                if args_vec.len() == target_params.len() {
                    for (i, arg_val) in args_vec.iter().enumerate() {
                        let param_val = Value::BlockParam {
                            ty: target_params[i],
                            block: *then_target,
                            idx: i as u32,
                        };
                        token_state.add_alias(param_val, arg_val.clone());
                    }
                }
                
                // 处理else分支
                let else_args_vec = module.ref_pool.value_vecs[*else_args].clone();
                let else_target_block = &module.ref_pool.basic_blocks[*else_target];
                let else_target_params = &else_target_block.params;
                
                if else_args_vec.len() == else_target_params.len() {
                    for (i, arg_val) in else_args_vec.iter().enumerate() {
                        let param_val = Value::BlockParam {
                            ty: else_target_params[i],
                            block: *else_target,
                            idx: i as u32,
                        };
                        token_state.add_alias(param_val, arg_val.clone());
                    }
                }
            }
            Terminator::Return { returns } => {
                // 修复返回值中的token占位符
                let returns_vec = module.ref_pool.value_vecs[*returns].clone();
                let mut fixed_returns = returns_vec.clone();
                let mut changed = false;
                
                // 查找返回值中的数组指针和对应的token位置
                let func_ref = self.find_function_for_block(module, block)?;
                let func = &module.ref_pool.functions[func_ref];
                let return_types = &func.signature.returns;
                let param_types = &func.signature.params;
                
                // 收集所有输入的数组指针参数
                let mut input_array_ptrs = Vec::new();
                let mut param_idx = 0;
                while param_idx < param_types.len() {
                    if let TypeData::ArrayPtr { .. } = module.ref_pool.types[param_types[param_idx]] {
                        let ptr_param = Value::FnParam {
                            ty: param_types[param_idx],
                            func: func_ref,
                            idx: param_idx as u32,
                        };
                        input_array_ptrs.push(ptr_param);
                        param_idx += 2; // 跳过token参数
                    } else {
                        param_idx += 1;
                    }
                }
                
                // 计算返回值中的token位置
                let mut return_token_positions = Vec::new();
                for (i, ty) in return_types.iter().enumerate() {
                    if matches!(module.ref_pool.types[*ty], TypeData::MemToken) {
                        return_token_positions.push(i);
                    }
                }
                
                // 验证数量是否匹配
                if input_array_ptrs.len() != return_token_positions.len() {
                    log::warn!(
                        "Mismatch: {} input array pointers but {} return tokens",
                        input_array_ptrs.len(),
                        return_token_positions.len()
                    );
                }
                
                let mut i = 0;
                let mut val_idx = 0;
                while i < return_types.len() && val_idx < returns_vec.len() {
                    // 检查当前返回类型是否是MemToken
                    if matches!(module.ref_pool.types[return_types[i]], TypeData::MemToken) {
                        let token_val = &returns_vec[val_idx];
                        
                        // 如果token是占位符，尝试修复
                        if matches!(token_val, Value::Placeholder { .. }) {
                            // 找到这是第几个返回token
                            let token_ordinal = return_token_positions.iter().position(|&pos| pos == i);
                            
                            if let Some(ordinal) = token_ordinal {
                                // 获取对应顺序的输入数组指针
                                if ordinal < input_array_ptrs.len() {
                                    let input_ptr = &input_array_ptrs[ordinal];
                                    
                                    // 获取该指针当前关联的token
                                    if let Some(current_token) = token_state.get_token_for_ptr(input_ptr) {
                                        fixed_returns[val_idx] = current_token;
                                        changed = true;
                                        log::debug!(
                                            "Fixed return token #{} using token for input ptr #{}", 
                                            ordinal, ordinal
                                        );
                                    } else {
                                        log::warn!(
                                            "Could not find token for input array ptr #{}", 
                                            ordinal
                                        );
                                    }
                                }
                            } else if let Some(latest_token) = token_state.get_latest_token() {
                                // 备选方案：使用最新的token状态
                                fixed_returns[val_idx] = latest_token;
                                changed = true;
                                log::debug!("Fixed return token using latest token as fallback");
                            } else {
                                log::warn!("Could not find any token to fix return placeholder at index {}", val_idx);
                            }
                        }
                        
                        i += 1;
                        val_idx += 1;
                    } else if let TypeData::ArrayPtr { .. } = module.ref_pool.types[return_types[i]] {
                        // 这是一个数组返回值，下一个应该是token
                        if i + 1 < return_types.len() && 
                           matches!(module.ref_pool.types[return_types[i + 1]], TypeData::MemToken) &&
                           val_idx + 1 < returns_vec.len() {
                            
                            let ptr_val = &returns_vec[val_idx];
                            let token_val = &returns_vec[val_idx + 1];
                            
                            // 如果token是占位符，尝试修复
                            if matches!(token_val, Value::Placeholder { .. }) {
                                // 首先尝试找到对应指针的token
                                if let Some(real_token) = token_state.get_token_for_ptr(ptr_val) {
                                    fixed_returns[val_idx + 1] = real_token;
                                    changed = true;
                                    log::debug!("Fixed return token for array ptr {:?}", ptr_val);
                                } else if let Some(latest_token) = token_state.get_latest_token() {
                                    // 如果找不到，使用最新的token
                                    fixed_returns[val_idx + 1] = latest_token;
                                    changed = true;
                                    log::debug!("Fixed return token for array ptr using latest token");
                                } else {
                                    log::warn!("Could not find any token to fix return placeholder for array ptr");
                                }
                            }
                            
                            i += 2;
                            val_idx += 2;
                        } else {
                            i += 1;
                            val_idx += 1;
                        }
                    } else {
                        i += 1;
                        val_idx += 1;
                    }
                }
                
                if changed {
                    let new_returns = module.ref_pool.intern_values(fixed_returns);
                    if let Terminator::Return { returns } = &mut module.ref_pool.basic_blocks[block].terminator {
                        *returns = new_returns;
                    }
                }
            }
            _ => {}
        }
        
        Ok(())
    }
    
    /// 查找包含指定块的函数
    fn find_function_for_block(&self, module: &Module, block: BasicBlockRef) -> Result<FunctionRef, String> {
        for (func_ref, func) in &module.ref_pool.functions {
            if func.is_external {
                continue;
            }
            
            // 检查是否是入口块
            if func.entry == block {
                return Ok(func_ref);
            }
            
            // 遍历所有可达块
            let mut visited = HashSet::new();
            let mut worklist = vec![func.entry];
            
            while let Some(current) = worklist.pop() {
                if visited.insert(current) {
                    if current == block {
                        return Ok(func_ref);
                    }
                    
                    if let Some(block_data) = module.ref_pool.basic_blocks.get(current) {
                        match &block_data.terminator {
                            Terminator::Jump { target, .. } => {
                                worklist.push(*target);
                            }
                            Terminator::Branch { then_target, else_target, .. } => {
                                worklist.push(*then_target);
                                worklist.push(*else_target);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        
        Err(format!("Could not find function containing block {}", block))
    }
}

/// Token状态跟踪器
struct TokenState {
    /// 数组指针到当前token的映射
    ptr_to_token: HashMap<Value, Value>,
    /// 最新更新的token（用于返回）
    latest_token: Option<Value>,
    /// 值的别名映射（用于跟踪通过phi节点的值）
    /// 例如：%bb3.0 -> %arg.0
    value_aliases: HashMap<Value, Value>,
}

impl TokenState {
    fn new() -> Self {
        Self {
            ptr_to_token: HashMap::new(),
            latest_token: None,
            value_aliases: HashMap::new(),
        }
    }
    
    /// 关联数组指针和对应的token
    fn associate_token(&mut self, ptr: Value, token: Value) {
        self.ptr_to_token.insert(ptr, token);
        self.latest_token = Some(token);
    }
    
    /// 更新数组指针的token（用于ArrayPut）
    fn update_token(&mut self, ptr: Value, new_token: Value) {
        // 保持原始指针不变，只更新token
        self.ptr_to_token.insert(ptr, new_token);
        self.latest_token = Some(new_token);
        
        // 同时处理可能的别名（如BlockParam）
        // 在实际实现中，可能需要更复杂的别名分析
    }
    
    /// 获取数组指针对应的token
    fn get_token_for_ptr(&self, ptr: &Value) -> Option<Value> {
        // 首先直接查找
        if let Some(token) = self.ptr_to_token.get(ptr).copied() {
            return Some(token);
        }
        
        // 尝试通过别名查找
        if let Some(original) = self.resolve_alias(ptr) {
            self.ptr_to_token.get(&original).copied()
        } else {
            None
        }
    }
    
    /// 添加值的别名关系
    fn add_alias(&mut self, alias: Value, original: Value) {
        self.value_aliases.insert(alias, original);
    }
    
    /// 解析值的原始值（跟随别名链）
    fn resolve_alias(&self, value: &Value) -> Option<Value> {
        let mut current = value.clone();
        let mut visited = HashSet::new();
        
        while let Some(next) = self.value_aliases.get(&current) {
            if !visited.insert(current.clone()) {
                // 检测到循环
                return None;
            }
            current = next.clone();
        }
        
        if &current != value {
            Some(current)
        } else {
            None
        }
    }
    
    /// 获取最新的token（用于返回）
    fn get_latest_token(&self) -> Option<Value> {
        self.latest_token
    }
    
    /// 更新最新的token（不关联到任何指针）
    fn update_latest_token(&mut self, token: Value) {
        self.latest_token = Some(token);
    }
}