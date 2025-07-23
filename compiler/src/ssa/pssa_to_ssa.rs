//! 第二阶段 PSSA -> SSA
//!
//! 基于第一阶段收集的信息，完成SSA构造:
//! - 插入BlockParam -- Phi节点
//! - SSA重命名
//! - 填充跳转指令的参数

use crate::prelude::*;
use crate::ssa::ir::*;
use crate::ssa::ssa_analysis::SSAAnalysisContext;
use std::collections::{HashMap, HashSet};
use slotmap::Key;

pub struct PSSAToSSAConverter {
    /// 分析上下文缓存
    analysis_cache: HashMap<FunctionRef, SSAAnalysisContext>,
}

impl PSSAToSSAConverter {
    pub fn new() -> Self {
        Self {
            analysis_cache: HashMap::new(),
        }
    }

    /// 转换整个模块
    pub fn convert(&mut self, mut module: Module) -> Result<Module, String> {
        // 处理每个函数
        let func_refs: Vec<_> = module
            .ref_pool
            .functions
            .iter()
            .filter(|(_, f)| {
                let has_blocks = !module.ref_pool.basic_blocks.is_empty(); // 检查是否有基本块
                // log::debug!("Function '{}' has blocks: {}", f.name, has_blocks);
                // 外部函数没有块
                has_blocks && !f.is_external
            }) // 只处理有函数体的函数
            .map(|(k, _)| k)
            .collect();

        for func_ref in func_refs {
            self.convert_function(&mut module, func_ref)?;
        }

        // 完成模块的最终化
        module.finalize()?;

        Ok(module)
    }

    /// 转换单个函数
    fn convert_function(
        &mut self,
        module: &mut Module,
        func_ref: FunctionRef,
    ) -> Result<(), String> {
        // 跳过外部函数 -- 没有函数体的函数
        let func = &module.ref_pool.functions[func_ref];
        if func.is_external {
            // 外部函数没有函数体
            return Ok(());
        }

        // 获取SSA构造信息
        let construction_info = {
            let func = &module.ref_pool.functions[func_ref];
            module
                .ref_pool
                .get_ssa_construct_info(func_ref)
                .ok_or_else(|| format!("Missing SSA construction info for function {}", func.name))?
                .clone()
        };

        // Debug: 仅在有占位符时打印映射信息
        // if !construction_info.placeholder_values.is_empty() {
        //     log::debug!(
        //         "Placeholder values mapping for function {}:",
        //         module.ref_pool.functions[func_ref].name
        //     );
        //     for ((block, val), (var_name, _ty)) in &construction_info.placeholder_values {
        //         log::debug!("  Block {}, {:?} -> Variable '{}'", block, val, var_name);
        //     }
        // }

        // 注意: 不要清理第一阶段创建的BlockParam

        // 1. 计算需要插入Phi的位置
        let phi_locations = {
            if !self.analysis_cache.contains_key(&func_ref) {
                self.analysis_cache
                    .insert(func_ref, SSAAnalysisContext::new(func_ref));
            }

            // 构建支配树
            let analysis_ctx = self.analysis_cache.get_mut(&func_ref).unwrap();
            analysis_ctx.dominator_tree(module);

            Self::compute_phi_locations_static(module, func_ref, &construction_info, analysis_ctx)?
        };

        // 2. 插入BlockParam并记录映射
        let block_param_map =
            self.insert_block_params(module, func_ref, &phi_locations, &construction_info)?;

        // 3. SSA重命名
        {
            let analysis_ctx = self.analysis_cache.get_mut(&func_ref).unwrap();
            Self::rename_variables_static(
                module,
                func_ref,
                &construction_info,
                &block_param_map,
                analysis_ctx,
            )?;
        }

        // 清理构造信息
        module.ref_pool.remove_ssa_construct_info(func_ref);

        Ok(())
    }

    /// 计算需要插入Phi的位置
    fn compute_phi_locations_static(
        module: &Module,
        _func_ref: FunctionRef,
        construction_info: &SSAConstructInfo,
        analysis_ctx: &mut SSAAnalysisContext,
    ) -> Result<HashMap<String, HashSet<BasicBlockRef>>, String> {
        let mut phi_locations: HashMap<String, HashSet<BasicBlockRef>> = HashMap::new();

        // 对每个变量计算需要Phi的位置
        for (var, defs) in &construction_info.variables {
            let def_blocks: HashSet<BasicBlockRef> = defs.keys().copied().collect();

            // 🔴 删除错误逻辑: 不应该将未定义变量的块当作定义块
            // 未定义变量的块表示需要Phi节点的位置，而不是定义位置
            // 这个逻辑会导致支配边界计算错误
            //
            // 原错误:
            // for (block, undef_vars) in &construction_info.undef_vars {
            //     if undef_vars.iter().any(|(v, _)| v == var) {
            //         def_blocks.insert(*block);
            //     }
            // }

            // 计算支配边界
            let mut phi_blocks = HashSet::new();
            let mut worklist: Vec<_> = def_blocks.iter().copied().collect();
            let mut processed = HashSet::new();

            while let Some(block) = worklist.pop() {
                if !processed.insert(block) {
                    continue;
                }

                // 获取支配边界
                if let Some(df) = analysis_ctx
                    .dominance_frontiers(module)
                    .frontiers
                    .get(&block)
                {
                    for &df_block in df {
                        if phi_blocks.insert(df_block) {
                            // 如果这个块还没有定义这个变量，继续迭代
                            if !def_blocks.contains(&df_block) {
                                worklist.push(df_block);
                            }
                        }
                    }
                }
            }

            if !phi_blocks.is_empty() {
                phi_locations.insert(var.clone(), phi_blocks);
            }
        }

        // 额外处理未定义变量 + 解决传递性活跃变量问题
        // 修复策略：对于分支结构，确保所有可能需要的变量都有Phi节点
        for (block, undef_vars) in &construction_info.undef_vars {
            for (var, _ty) in undef_vars {
                // 检查这个变量是否有定义
                if let Some(defs) = construction_info.variables.get(var) {
                    if !defs.is_empty() {
                        let phi_blocks = phi_locations.entry(var.clone()).or_default();

                        if !phi_blocks.contains(block) {
                            if let Some(predecessors) =
                                construction_info.block_predecessors.get(block)
                            {
                                if predecessors.len() > 1 {
                                    phi_blocks.insert(*block);
                                    log::debug!(
                                        "Added Phi for '{}' in block {} (multiple preds)",
                                        var,
                                        block
                                    );
                                } else if predecessors.len() == 1 {
                                    phi_blocks.insert(*block);
                                    log::debug!(
                                        "Added Phi for '{}' in block {} (single pred)",
                                        var,
                                        block
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        // 🔴 关键修复：处理传递性活跃变量问题
        // 对于 if-else，确保所有在分支后可能需要的变量都有Phi节点
        for (block, predecessors) in &construction_info.block_predecessors {
            if predecessors.len() > 1 {
                // 这是一个汇合点，需要检查是否有分支结构
                // 收集所有前驱块中定义的变量
                let mut all_vars_in_preds: HashSet<String> = HashSet::new();
                for &pred in predecessors {
                    for (var, var_defs) in &construction_info.variables {
                        if var_defs.contains_key(&pred) {
                            all_vars_in_preds.insert(var.clone());
                        }
                    }
                }

                // 为所有这些变量在当前汇合块插入Phi节点
                for var in all_vars_in_preds {
                    let phi_blocks = phi_locations.entry(var.clone()).or_default();
                    if phi_blocks.insert(*block) {
                        // log::debug!(
                        //     "Added Phi for '{}' in merge block {} (convergence point)",
                        //     var,
                        //     block
                        // );
                    }
                }
            }
        }

        // 🔴 关键修复：传递性活跃变量分析
        // 分析每个块需要传递给后继块的变量，确保所有必需的参数都有Phi节点
        
        // 第一步：构建后继块需求映射
        let mut successor_needs: HashMap<BasicBlockRef, HashSet<String>> = HashMap::new();
        
        for (block_ref, block) in &module.ref_pool.basic_blocks {
            // 收集后继块
            let successors = match &block.terminator {
                Terminator::Jump { target, .. } => vec![*target],
                Terminator::Branch { then_target, else_target, .. } => {
                    vec![*then_target, *else_target]
                }
                _ => vec![],
            };
            
            for &succ in &successors {
                let succ_needs = successor_needs.entry(succ).or_default();
                
                // 分析后继块需要的变量（从占位符和未定义变量）
                for ((placeholder_block, _value), (var_name, _ty)) in &construction_info.placeholder_values {
                    if *placeholder_block == succ {
                        succ_needs.insert(var_name.clone());
                    }
                }
                
                if let Some(undef_vars) = construction_info.undef_vars.get(&succ) {
                    for (var_name, _ty) in undef_vars {
                        succ_needs.insert(var_name.clone());
                    }
                }
            }
        }
        
        // 第二步：基于后继需求和当前定义，确定每个块需要的参数
        for (block_ref, _) in &module.ref_pool.basic_blocks {
            let mut needs_vars = HashSet::new();
            
            // 当前块的变量定义
            let mut has_i_def = false;
            let mut has_j_def = false;
            if let Some(i_defs) = construction_info.variables.get("i_1") {
                has_i_def = i_defs.contains_key(&block_ref);
            }
            if let Some(j_defs) = construction_info.variables.get("j_2") {
                has_j_def = j_defs.contains_key(&block_ref);
            }
            
            // 1. 直接使用的变量（从占位符）
            for ((placeholder_block, _value), (var_name, _ty)) in &construction_info.placeholder_values {
                if *placeholder_block == block_ref {
                    needs_vars.insert(var_name.clone());
                }
            }
            
            // 2. 未定义但需要的变量
            if let Some(undef_vars) = construction_info.undef_vars.get(&block_ref) {
                for (var_name, _ty) in undef_vars {
                    needs_vars.insert(var_name.clone());
                }
            }
            
            // 3. 传递性需求：检查当前块的后继块需要哪些变量
            let successors = match &module.ref_pool.basic_blocks[block_ref].terminator {
                Terminator::Jump { target, .. } => vec![*target],
                Terminator::Branch { then_target, else_target, .. } => {
                    vec![*then_target, *else_target]
                }
                _ => vec![],
            };
            
            for &succ_block in &successors {
                if let Some(succ_needs) = successor_needs.get(&succ_block) {
                    for var_name in succ_needs {
                        // 通用处理：如果后继块需要某个变量，但当前块没有定义，则当前块需要此变量作为参数
                        if let Some(var_defs) = construction_info.variables.get(var_name) {
                            let has_def = var_defs.contains_key(&block_ref);
                            if !has_def {
                                needs_vars.insert(var_name.clone());
                                log::debug!("Block {} needs '{}' to pass to successor block {}", 
                                          block_ref, var_name, succ_block);
                            }
                        }
                    }
                }
            }
            
            // 为需要的变量添加Phi节点
            for var_name in &needs_vars {
                // 🔴 特殊检查：防止内层循环体获得不修改的变量参数
                // 检查当前块是否不修改该变量，但后继块需要该变量
                let has_modification = if let Some(var_defs) = construction_info.variables.get(var_name) {
                    var_defs.contains_key(&block_ref)
                } else {
                    false
                };
                
                // 如果当前块不修改该变量，但需要传递给后继，则不应该添加Phi节点
                // 应该通过继承机制处理
                if !has_modification {
                    // 检查是否所有后继块都有该变量作为参数（即可以通过继承处理）
                    let successors = match &module.ref_pool.basic_blocks[block_ref].terminator {
                        Terminator::Jump { target, .. } => vec![*target],
                        Terminator::Branch { then_target, else_target, .. } => vec![*then_target, *else_target],
                        _ => vec![],
                    };
                    
                    let all_successors_have_param = successors.iter().all(|&succ| {
                        // 检查后继块是否会有该变量的参数（通过检查其他分析）
                        // 这里简化为检查是否该后继块在Phi分析中会得到该变量
                        if let Some(already_added) = phi_locations.get(var_name) {
                            already_added.contains(&succ)
                        } else {
                            // 如果还没分析到，则检查该后继块是否会需要该变量
                            if let Some(succ_needs) = successor_needs.get(&succ) {
                                succ_needs.contains(var_name)
                            } else {
                                false
                            }
                        }
                    });
                    
                    if all_successors_have_param {
                        log::debug!(
                            "Block {} will inherit '{}' from successors instead of adding Phi (no modification)", 
                            block_ref, var_name
                        );
                        continue;
                    }
                }
                
                let phi_blocks = phi_locations.entry(var_name.clone()).or_default();
                if phi_blocks.insert(block_ref) {
                    log::debug!("Added Phi for '{}' in block {} (needed by analysis)", var_name, block_ref);
                }
            }
            
            log::debug!(
                "Block {} analysis: has_i_def={}, has_j_def={}, needs_vars={:?}",
                block_ref, has_i_def, has_j_def, needs_vars
            );
        }

        Ok(phi_locations)
    }

    /// 插入BlockParam，返回变量到BlockParam的映射
    fn insert_block_params(
        &self,
        module: &mut Module,
        func_ref: FunctionRef,
        phi_locations: &HashMap<String, HashSet<BasicBlockRef>>,
        construction_info: &SSAConstructInfo,
    ) -> Result<HashMap<(BasicBlockRef, String), u32>, String> {
        // let func = &mut module.ref_pool.functions[func_ref];

        // 记录每个变量在每个块的BlockParam索引
        let mut block_param_map: HashMap<(BasicBlockRef, String), u32> = HashMap::new();

        // 1. 扫描所有块，找出第一阶段已经添加的块参数
        // 2. 这些参数是在ast_to_pssa阶段为了处理变量作用域而手动添加的
        for (block_ref, block) in &module.ref_pool.basic_blocks {
            if !block.params.is_empty() {
                // 3. 这个块已经有参数，需要找出对应的变量
                // 4. 查找哪些变量在这个块中有BlockParam定义
                for (var_name, var_defs) in &construction_info.variables {
                    if let Some(val) = var_defs.get(&block_ref) {
                        if let Value::BlockParam {
                            block: param_block,
                            idx: param_idx,
                            ..
                        } = val
                        {
                            if *param_block == block_ref {
                                // 这个变量在当前块有BlockParam定义
                                block_param_map.insert((block_ref, var_name.clone()), *param_idx);
                            }
                        }
                    }
                }
            }
        }

        // 🔴 修复：确保参数顺序的一致性
        // 按块分组，然后对每个块按变量名排序添加参数
        let mut block_vars: HashMap<BasicBlockRef, Vec<String>> = HashMap::new();
        for (var, blocks) in phi_locations {
            for &block in blocks {
                block_vars.entry(block).or_default().push(var.clone());
            }
        }

        // 对每个块，按变量名排序添加参数
        for (block, mut vars) in block_vars {
            vars.sort(); // 🔴 关键修复：按变量名排序，确保确定性顺序
            log::debug!("Block {}: Adding BlockParams for variables in order: {:?}", block, vars);

            for var in vars {
                // 检查是否已经为这个变量在这个块添加了参数
                if block_param_map.contains_key(&(block, var.clone())) {
                    log::debug!(
                        "Block {}: Skipping duplicate BlockParam for variable '{}'",
                        block,
                        var
                    );
                    continue;
                }

                // 获取变量类型
                let var_ty =
                    self.determine_variable_type(module, func_ref, &var, block, construction_info)?;

                // 添加BlockParam
                let param_idx = module.ref_pool.get_block(block).params.len() as u32;
                module.ref_pool.get_block_mut(block).params.push(var_ty);

                // 记录映射
                block_param_map.insert((block, var.clone()), param_idx);
                
                // 如果是数组指针类型，添加对应的 token 参数
                if let TypeData::ArrayPtr { .. } = module.ref_pool.types[var_ty] {
                    let token_idx = module.ref_pool.get_block(block).params.len() as u32;
                    let mem_token_ty = module.mem_token_ty();
                    module.ref_pool.get_block_mut(block).params.push(mem_token_ty);
                    
                    // 为 token 创建一个特殊的变量名
                    let token_var_name = format!("{}_token", var);
                    block_param_map.insert((block, token_var_name), token_idx);
                    
                    log::debug!(
                        "Block {}: Added token BlockParam for '{}' at index {} (following ptr at {})",
                        block,
                        var,
                        token_idx,
                        param_idx
                    );
                }
                log::debug!(
                    "Block {}: Added BlockParam for '{}' at index {} (type: {:?})",
                    block,
                    var,
                    param_idx,
                    var_ty
                );
            }
        }

        // Debug: 打印最终的block_param_map
        // log::debug!("Final block_param_map:");
        // for ((block, var), param_idx) in &block_param_map {
        //     log::debug!("  Block {}: '{}' -> param[{}]", block, var, param_idx);
        // }

        Ok(block_param_map)
    }

    /// 确定变量类型
    fn determine_variable_type(
        &self,
        module: &Module,
        func_ref: FunctionRef,
        var: &str,
        block: BasicBlockRef,
        construction_info: &SSAConstructInfo,
    ) -> Result<TypeRef, String> {
        // 首先检查undef_vars
        if let Some(undef_vars) = construction_info.undef_vars.get(&block) {
            if let Some((_, ty)) = undef_vars.iter().find(|(v, _)| v == var) {
                return Ok(*ty);
            }
        }

        // 然后从变量定义中查找类型
        let _func = &module.ref_pool.functions[func_ref];
        if let Some(defs) = construction_info.variables.get(var) {
            for val in defs.values() {
                // 在新设计中，所有Value都携带ty字段
                return Ok(val.ty());
            }
        }

        Err(format!("Cannot determine type for variable '{}'", var))
    }

    /// SSA重命名
    fn rename_variables_static(
        module: &mut Module,
        func_ref: FunctionRef,
        construction_info: &SSAConstructInfo,
        block_param_map: &HashMap<(BasicBlockRef, String), u32>,
        analysis_ctx: &mut SSAAnalysisContext,
    ) -> Result<(), String> {
        // 变量的值栈: 变量名 -> 值栈
        let mut var_stacks: HashMap<String, ValueVec> = HashMap::new();

        // 初始化全局变量到变量栈
        // 占位符问题关键: 确保全局变量在重命名开始时就在栈中
        for (global_ref, global) in module.ref_pool.globals.iter() {
            var_stacks.insert(
                global.name.clone(),
                vec![Value::GlobalSymbol {
                    ty: global.ty,
                    sym: global_ref,
                }],
            );
        }

        // 记录变量到参数的映射 -- 用于填充跳转参数
        let mut var_to_param: HashMap<(BasicBlockRef, String), Vec<(BasicBlockRef, u32)>> =
            HashMap::new();

        // 初始化映射
        for ((block, var), &param_idx) in block_param_map {
            var_to_param
                .entry((*block, var.clone()))
                .or_default()
                .push((*block, param_idx));
        }

        // 获取支配树
        let dom_tree = analysis_ctx.dominator_tree(module);
        let entry_block = module.ref_pool.functions[func_ref].entry;

        // 从入口块开始，按支配树顺序遍历
        Self::rename_block_static(
            module,
            func_ref,
            construction_info,
            dom_tree,
            entry_block,
            &mut var_stacks,
            block_param_map,
            &mut HashMap::new(), // 跳转参数记录
        )?;

        Ok(())
    }

    /// 递归重命名块
    fn rename_block_static(
        module: &mut Module,
        func_ref: FunctionRef,
        construction_info: &SSAConstructInfo,
        dom_tree: &crate::ssa::ssa_analysis::DominatorTree,
        block: BasicBlockRef,
        var_stacks: &mut HashMap<String, ValueVec>,
        block_param_map: &HashMap<(BasicBlockRef, String), u32>,
        jump_args: &mut HashMap<(BasicBlockRef, BasicBlockRef), ValueVec>,
    ) -> Result<(), String> {
        let mut stack_pops: Vec<String> = Vec::new();

        // 1. 处理BlockParam -- Phi节点
        // 将BlockParam推入对应变量的值栈
        for ((param_block, var), &param_idx) in block_param_map {
            if *param_block == block {
                // 获取BlockParam的类型
                let param_ty = module.ref_pool.basic_blocks[block].params[param_idx as usize];
                let param_val = Value::BlockParam {
                    ty: param_ty,
                    block,
                    idx: param_idx,
                };
                var_stacks.entry(var.clone()).or_default().push(param_val);
                stack_pops.push(var.clone());
            }
        }

        // 同时处理undef_vars中记录的变量
        // 这些变量在当前块中使用了占位符值
        if let Some(undef_vars) = construction_info.undef_vars.get(&block) {
            log::debug!(
                "Block {}: Processing {} undefined variables",
                block,
                undef_vars.len()
            );
            for (var, _ty) in undef_vars {
                // 如果这个变量有对应的BlockParam，确保它在值栈中
                if let Some(&param_idx) = block_param_map.get(&(block, var.clone())) {
                    let param_ty = module.ref_pool.basic_blocks[block].params[param_idx as usize];
                    let param_val = Value::BlockParam {
                        ty: param_ty,
                        block,
                        idx: param_idx,
                    };
                    // 无论如何都推入值栈，确保占位符能找到对应的块参数
                    var_stacks.entry(var.clone()).or_default().push(param_val);
                    if !stack_pops.contains(var) {
                        stack_pops.push(var.clone());
                    }
                    log::debug!(
                        "Block {}: Added BlockParam for '{}' at index {}",
                        block,
                        var,
                        param_idx
                    );
                } else {
                    log::error!(
                        "Block {}: No BlockParam found for undefined variable '{}'",
                        block,
                        var
                    );
                }
            }
        }

        // 2. 清理继承的变量栈 - 只保留当前块有参数的变量
        // 🔴 防止内层循环体等块从前驱继承不应有的变量
        let current_block_params: HashSet<String> = block_param_map
            .keys()
            .filter(|(param_block, _)| *param_block == block)
            .map(|(_, var_name)| var_name.clone())
            .collect();
        
        // 清理变量栈，只保留当前块有参数的变量
        var_stacks.retain(|var_name, _| current_block_params.contains(var_name));
        stack_pops.retain(|var_name| current_block_params.contains(var_name));
        
        // 3. 处理当前块的变量定义 -- 包括常量和指令结果
        // 将当前块定义的变量推入值栈
        for (var_name, var_defs) in &construction_info.variables {
            if let Some(&defined_value) = var_defs.get(&block) {
                // 跳过占位符值，不推入栈
                if matches!(defined_value, Value::Placeholder { .. }) {
                    log::debug!(
                        "Block {}: Skipping placeholder value {} = {:?}",
                        block,
                        var_name,
                        defined_value
                    );
                    continue;
                }

                // 检查是否已经为这个变量推入了BlockParam
                // 如果是，并且当前定义是常量，则跳过，优先使用BlockParam
                let has_block_param = block_param_map.contains_key(&(block, var_name.clone()));
                if has_block_param && matches!(defined_value, Value::Const { .. }) {
                    log::debug!(
                        "Block {}: Skipping constant definition {} = {:?} because BlockParam exists",
                        block,
                        var_name,
                        defined_value
                    );
                    continue;
                }

                // 如果这个变量在当前块有定义，推入值栈
                // 注意: 对于指令结果等非常量定义，仍然需要覆盖BlockParam
                var_stacks
                    .entry(var_name.clone())
                    .or_default()
                    .push(defined_value);
                if !stack_pops.contains(var_name) {
                    stack_pops.push(var_name.clone());
                }
                log::debug!(
                    "Block {}: Pushed {} = {:?} onto stack",
                    block,
                    var_name,
                    defined_value
                );
            }
        }

        // Debug: 打印当前块的变量栈状态（仅在有变量时）
        if !var_stacks.is_empty() {
            log::debug!(
                "Block {}: Variable stack has {} vars",
                block,
                var_stacks.len()
            );
        }

        // 3. 处理块内的指令
        // 遍历指令，更新使用和定义
        let num_insts = module.ref_pool.basic_blocks[block].insts.len();
        for i in 0..num_insts {
            let inst_ref = module.ref_pool.basic_blocks[block].insts[i];
            if let Some(inst) = module.ref_pool.instructions.get_mut(inst_ref) {
                match inst {
                    Instruction::Binary { lhs, rhs, .. } => {
                        let old_lhs = *lhs;
                        let old_rhs = *rhs;
                        *lhs =
                            Self::lookup_value_static(&*lhs, var_stacks, block, construction_info)?;
                        *rhs =
                            Self::lookup_value_static(&*rhs, var_stacks, block, construction_info)?;
                        log::debug!(
                            "Binary instruction in block {}: lhs {:?} -> {:?}, rhs {:?} -> {:?}",
                            block,
                            old_lhs,
                            lhs,
                            old_rhs,
                            rhs
                        );
                    }
                    Instruction::Unary { val, .. } => {
                        *val =
                            Self::lookup_value_static(&*val, var_stacks, block, construction_info)?;
                    }
                    Instruction::Call { args, .. } => {
                        let mut new_args = Vec::new();
                        let old_args = *args;
                        for arg in &module.ref_pool.value_vecs[old_args] {
                            new_args.push(Self::lookup_value_static(
                                &*arg,
                                var_stacks,
                                block,
                                construction_info,
                            )?);
                        }
                        // drop(inst_data);
                        let new_args_ref = module.ref_pool.intern_values(new_args);
                        // Get the instruction again and update it
                        if let Some(inst) = module.ref_pool.instructions.get_mut(inst_ref) {
                            if let Instruction::Call { args, .. } = inst {
                                *args = new_args_ref;
                            }
                        }
                        continue;
                    }
                    Instruction::Cast { val, .. } => {
                        *val =
                            Self::lookup_value_static(&*val, var_stacks, block, construction_info)?;
                    }
                    Instruction::GlobalScalarGet { global, token } => {
                        *global = Self::lookup_value_static(
                            &*global,
                            var_stacks,
                            block,
                            construction_info,
                        )?;
                        *token = Self::lookup_value_static(
                            &*token,
                            var_stacks,
                            block,
                            construction_info,
                        )?;
                    }
                    Instruction::GlobalScalarSet { global, value, token } => {
                        *global = Self::lookup_value_static(
                            &*global,
                            var_stacks,
                            block,
                            construction_info,
                        )?;
                        *value = Self::lookup_value_static(
                            &*value,
                            var_stacks,
                            block,
                            construction_info,
                        )?;
                        *token = Self::lookup_value_static(
                            &*token,
                            var_stacks,
                            block,
                            construction_info,
                        )?;
                    }
                    Instruction::ArrayGet { ptr, indices, token } => {
                        *ptr =
                            Self::lookup_value_static(&*ptr, var_stacks, block, construction_info)?;
                        *token = Self::lookup_value_static(&*token, var_stacks, block, construction_info)?;
                        let mut new_indices = Vec::new();
                        let old_indices = *indices;
                        for idx in &module.ref_pool.value_vecs[old_indices] {
                            new_indices.push(Self::lookup_value_static(
                                &*idx,
                                var_stacks,
                                block,
                                construction_info,
                            )?);
                        }
                        let new_indices_ref = module.ref_pool.intern_values(new_indices);
                        if let Some(inst) = module.ref_pool.instructions.get_mut(inst_ref) {
                            if let Instruction::ArrayGet { indices, .. } = inst {
                                *indices = new_indices_ref;
                            }
                        }
                        continue;
                    }
                    Instruction::ArrayPut {
                        ptr,
                        indices,
                        value,
                        token,
                    } => {
                        *ptr =
                            Self::lookup_value_static(&*ptr, var_stacks, block, construction_info)?;
                        *token = Self::lookup_value_static(&*token, var_stacks, block, construction_info)?;
                        let mut new_indices = Vec::new();
                        let old_indices = *indices;
                        for idx in &module.ref_pool.value_vecs[old_indices] {
                            new_indices.push(Self::lookup_value_static(
                                &*idx,
                                var_stacks,
                                block,
                                construction_info,
                            )?);
                        }
                        *value = Self::lookup_value_static(
                            &*value,
                            var_stacks,
                            block,
                            construction_info,
                        )?;
                        let new_indices_ref = module.ref_pool.intern_values(new_indices);

                        if let Some(inst) = module.ref_pool.instructions.get_mut(inst_ref) {
                            if let Instruction::ArrayPut { indices, .. } = inst {
                                *indices = new_indices_ref;
                            }
                        }
                        continue;
                    }
                    _ => {}
                }
            }
        }

        // 4. 处理后继块的参数
        let successors = match &module.ref_pool.basic_blocks[block].terminator {
            Terminator::Jump { target, .. } => vec![*target],
            Terminator::Branch {
                then_target,
                else_target,
                ..
            } => {
                vec![*then_target, *else_target]
            }
            _ => vec![],
        };

        for succ in &successors {
            let mut args = Vec::new();

            // 获取后继块的所有参数信息，按照参数顺序排列
            let mut param_info: Vec<(u32, String)> = Vec::new();
            for ((param_block, var), &param_idx) in block_param_map {
                if param_block == succ {
                    param_info.push((param_idx, var.clone()));
                }
            }
            // 按参数索引排序，确保参数顺序正确
            param_info.sort_by_key(|&(idx, _)| idx);

            // 为每个参数位置提供对应的值
            for (param_idx, var) in param_info {
                // 查找变量的当前值
                if let Some(stack) = var_stacks.get(&var) {
                    if let Some(&val) = stack.last() {
                        // 确保参数索引对应正确的位置
                        while args.len() <= param_idx as usize {
                            args.push(Value::Const {
                                ty: module.unit_ty(),
                                c: ConstValue::Unit,
                            });
                        }
                        args[param_idx as usize] = val;
                    } else {
                        log::error!(
                            "Block {} -> Block {}: Variable '{}' has empty stack",
                            block,
                            succ,
                            var
                        );
                        // 使用Unit作为默认值
                        while args.len() <= param_idx as usize {
                            args.push(Value::Const {
                                ty: module.unit_ty(),
                                c: ConstValue::Unit,
                            });
                        }
                    }
                } else {
                    // 🔴 关键修复：变量继承逻辑
                    // 如果当前块没有这个变量，但需要传递给后继块，
                    // 检查当前块是否有该变量的block parameter来传递
                    log::debug!(
                        "Block {} -> Block {}: Variable '{}' not in current stack, trying inheritance",
                        block,
                        succ,
                        var
                    );
                    
                    // 检查当前块是否有该变量的block parameter
                    if let Some(&current_param_idx) = block_param_map.get(&(block, var.clone())) {
                        let inherited_val = Value::BlockParam {
                            ty: module.ref_pool.basic_blocks[block].params[current_param_idx as usize],
                            block: block,
                            idx: current_param_idx,
                        };
                        
                        while args.len() <= param_idx as usize {
                            args.push(Value::Const {
                                ty: module.unit_ty(),
                                c: ConstValue::Unit,
                            });
                        }
                        args[param_idx as usize] = inherited_val;
                        
                        log::debug!(
                            "Block {} -> Block {}: Inherited from current block '{}' = {:?} at param[{}]",
                            block,
                            succ,
                            var,
                            inherited_val,
                            param_idx
                        );
                    } else {
                        // 🔴 优化继承逻辑：优先查找当前块的前驱块，特别是目标块
                        let mut inherited = false;
                        
                        // 1. 首先检查目标块是否是当前块的前驱，并且目标块有该变量的参数
                        if let Some(predecessors) = construction_info.block_predecessors.get(&block) {
                            if predecessors.contains(succ) {
                                // 目标块是当前块的前驱（跳回情况）
                                if let Some(&target_param_idx) = block_param_map.get(&(*succ, var.clone())) {
                                    let inherited_val = Value::BlockParam {
                                        ty: module.ref_pool.basic_blocks[*succ].params[target_param_idx as usize],
                                        block: *succ,
                                        idx: target_param_idx,
                                    };
                                    
                                    while args.len() <= param_idx as usize {
                                        args.push(Value::Const {
                                            ty: module.unit_ty(),
                                            c: ConstValue::Unit,
                                        });
                                    }
                                    args[param_idx as usize] = inherited_val;
                                    inherited = true;
                                    
                                    log::debug!(
                                        "Block {} -> Block {}: Inherited from predecessor/target block '{}' = {:?} at param[{}]",
                                        block,
                                        succ,
                                        var,
                                        inherited_val,
                                        param_idx
                                    );
                                }
                            }
                        }
                        
                        // 2. 如果没有找到，再查找目标块的参数（原有逻辑）
                        if !inherited {
                            if let Some(&target_param_idx) = block_param_map.get(&(*succ, var.clone())) {
                                let inherited_val = Value::BlockParam {
                                    ty: module.ref_pool.basic_blocks[*succ].params[target_param_idx as usize],
                                    block: *succ,
                                    idx: target_param_idx,
                                };
                                
                                while args.len() <= param_idx as usize {
                                    args.push(Value::Const {
                                        ty: module.unit_ty(),
                                        c: ConstValue::Unit,
                                    });
                                }
                                args[param_idx as usize] = inherited_val;
                                inherited = true;
                                
                                log::debug!(
                                    "Block {} -> Block {}: Inherited from target block '{}' = {:?} at param[{}]",
                                    block,
                                    succ,
                                    var,
                                    inherited_val,
                                    param_idx
                                );
                            }
                        }
                        
                        if !inherited {
                            log::error!(
                                "Block {} -> Block {}: Variable '{}' not found in stacks and no inheritance available",
                                block,
                                succ,
                                var
                            );
                            // 使用Unit作为默认值
                            while args.len() <= param_idx as usize {
                                args.push(Value::Const {
                                    ty: module.unit_ty(),
                                    c: ConstValue::Unit,
                                });
                            }
                        }
                    }
                }
            }

            // 记录跳转参数
            // log::debug!(
            //     "Final jump args from block {} to block {}: {:?}",
            //     block,
            //     succ,
            //     args
            // );
            jump_args.insert((block, *succ), args);
        }

        // 更新终结指令的参数
        // 克隆终结指令以避免借用冲突
        let terminator_clone = module.ref_pool.basic_blocks[block].terminator.clone();
        match terminator_clone {
            Terminator::Jump { target, .. } => {
                if let Some(jump_args_for_target) = jump_args.get(&(block, target)) {
                    log::debug!(
                        "Updating jump from block {} to block {} with args: {:?}",
                        block,
                        target,
                        jump_args_for_target
                    );
                    module.ref_pool.basic_blocks[block].terminator = Terminator::Jump {
                        target,
                        args: module.ref_pool.intern_values(jump_args_for_target.clone()),
                    };
                } else {
                    log::debug!("No jump args found for block {} to block {}", block, target);
                }
            }
            Terminator::Branch {
                cond,
                then_target,
                else_target,
                ..
            } => {
                // 解析条件中的占位符
                let new_cond =
                    Self::lookup_value_static(&cond, var_stacks, block, construction_info)?;

                let then_args_new = jump_args
                    .get(&(block, then_target))
                    .cloned()
                    .unwrap_or_default();
                let else_args_new = jump_args
                    .get(&(block, else_target))
                    .cloned()
                    .unwrap_or_default();

                module.ref_pool.basic_blocks[block].terminator = Terminator::Branch {
                    cond: new_cond,
                    then_target,
                    then_args: module.ref_pool.intern_values(then_args_new),
                    else_target,
                    else_args: module.ref_pool.intern_values(else_args_new),
                };
            }
            Terminator::Return { returns } => {
                // 处理返回语句中的值
                let return_values = &module.ref_pool.value_vecs[returns];
                let mut new_return_values = Vec::new();
                for val in return_values {
                    let new_val =
                        Self::lookup_value_static(val, var_stacks, block, construction_info)?;
                    new_return_values.push(new_val);
                }
                module.ref_pool.basic_blocks[block].terminator = Terminator::Return {
                    returns: module.ref_pool.intern_values(new_return_values),
                };
            }
            _ => {}
        }

        // 5. 递归处理被支配的块
        if let Some(children) = dom_tree.children.get(&block) {
            for &child in children {
                Self::rename_block_static(
                    module,
                    func_ref,
                    construction_info,
                    dom_tree,
                    child,
                    var_stacks,
                    block_param_map,
                    jump_args,
                )?;
            }
        }

        // 6. 弹出这个块定义的变量
        for var in stack_pops {
            if let Some(stack) = var_stacks.get_mut(&var) {
                stack.pop();
            }
        }

        Ok(())
    }

    /// 查找值 -- 处理变量引用和占位符
    /// TODO: 该函数相当复杂
    fn lookup_value_static(
        val: &Value,
        var_stacks: &HashMap<String, ValueVec>,
        block: BasicBlockRef,
        construction_info: &SSAConstructInfo,
    ) -> Result<Value, String> {
        // 检查这个值是否是占位符
        if let Some((var_name, _ty)) = construction_info.placeholder_values.get(&(block, *val)) {
            log::debug!(
                "Resolving placeholder for '{}' in block {}",
                var_name,
                block
            );

            // 这是一个占位符，查找变量的当前值
            if let Some(stack) = var_stacks.get(var_name) {
                log::debug!(
                    "Found variable '{}' in stack with {} values",
                    var_name,
                    stack.len()
                );

                // 策略：优先查找当前块的块参数，避免指令自引用
                // 第一轮：专门查找当前块的块参数
                for &current_val in stack.iter().rev() {
                    if let Value::BlockParam {
                        block: param_block, ..
                    } = current_val
                    {
                        if param_block == block {
                            log::debug!("Resolved '{}' to current block param", var_name);
                            return Ok(current_val);
                        }
                    }
                }

                // 第二轮：查找其他块的块参数
                for &current_val in stack.iter().rev() {
                    if matches!(current_val, Value::BlockParam { .. }) {
                        log::debug!("Resolved '{}' to other block param", var_name);
                        return Ok(current_val);
                    }
                }

                // 第三轮：如果没有找到块参数，再考虑其他值 -- 但警告可能的自引用
                for &current_val in stack.iter().rev() {
                    if !matches!(current_val, Value::Placeholder { .. }) {
                        log::warn!(
                            "Resolved '{}' to non-BlockParam - potential self-reference",
                            var_name
                        );
                        return Ok(current_val);
                    }
                }
                log::debug!(
                    "All values in stack for variable '{}' are placeholders",
                    var_name
                );
            } else {
                log::debug!(
                    "Variable '{}' not found in variable stack. Available variables: {:?}",
                    var_name,
                    var_stacks.keys().collect::<Vec<_>>()
                );
            }

            // 如果在当前块的变量栈中找不到，尝试在全局变量中查找
            // 这可能是一个全局变量引用，需要特殊处理
            log::debug!(
                "Placeholder for variable '{}' has no current value in block {} variable stack, attempting fallback resolution",
                var_name,
                block
            );

            // 检查是否是全局变量
            // 在这种情况下，应该使用全局符号或全局内存
            // 这里先使用一个Unit值作为占位符，让第二阶段处理
            // 更好的方法是在第一阶段就正确处理全局变量
            log::error!(
                "Placeholder for variable '{}' in block {} could not be resolved - this indicates incomplete SSA construction. Available variables in stack: {:?}",
                var_name,
                block,
                var_stacks.keys().collect::<Vec<_>>()
            );

            // 对于无法解析的占位符，返回错误而不是继续
            // 这样可以更好地发现问题
            return Err(format!(
                "Failed to resolve placeholder for variable '{}' in block {} - this indicates a bug in SSA construction",
                var_name, block
            ));
        }

        // 对于非占位符值，直接返回
        Ok(*val)
    }
}

/// PSSA => SSA 入口函数
pub fn pssa_to_ssa(module: Module) -> Result<Module, String> {
    let mut converter = PSSAToSSAConverter::new();
    converter.convert(module)
}
