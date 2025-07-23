//! 第一阶段 AST -> PSSA
//!
//! 主要改进:
//! - 使用 variables 变量-块映射 替代单一符号表
//! - 使用 def_var/use_var 机制，正确追踪变量定义和使用
//! - 延迟 BlockParam 插入到第二阶段，本阶段仅记录必要信息

use super::ir::*;
use super::runtime::create_runtime_functions;
use crate::parser::ast::{self, AstContext};
use crate::parser::ast_impl::AstVisitor;
use crate::prelude::*;
use core::panic;
use std::collections::{HashMap, HashSet};

/// PSSA构建 - 参考Cranelift的SSABuilder设计
pub struct AstToPSSABuilder {
    /// 生成的模块
    pub module: Module,

    /// 变量定义映射: 变量名 -> (块 -> 值)
    /// 核心改进：每个变量在每个块中最多一个定义
    variables: HashMap<String, HashMap<BasicBlockRef, Value>>,

    /// 变量类型映射: 变量名 -> 类型
    variable_types: HashMap<String, TypeRef>,

    /// 全局变量集合
    global_variables: HashSet<String>,

    /// 块管理
    filled_blocks: HashSet<BasicBlockRef>,
    /// 块前驱映射: 块 -> 前驱块列表
    block_predecessors: HashMap<BasicBlockRef, Vec<BasicBlockRef>>,

    /// 未定义变量追踪: 块 -> [(变量名, 类型)]
    /// 当use_var找不到定义时记录，供第二阶段插入BlockParam
    undef_vars: HashMap<BasicBlockRef, Vec<(String, TypeRef)>>,

    /// 占位符值映射: (块, 值) -> (变量名, 类型)
    placeholder_values: HashMap<(BasicBlockRef, Value), (String, TypeRef)>,

    /// 占位符计数器，用于生成唯一的占位符值
    placeholder_counter: i32,

    /// 占位符缓存: (块, 变量名) -> 占位符ID
    /// 用于避免同一变量在同一块中创建多个占位符
    placeholder_cache: HashMap<(BasicBlockRef, String), i32>,

    /// 延迟定义的变量：存储尚未使用的局部变量定义
    /// 只有在变量被实际使用时才会创建SSA值
    /// (变量名, (值, 类型, 定义所在的block))
    deferred_locals: HashMap<String, (Value, TypeRef, BasicBlockRef)>,

    /// 当前函数
    cur_func: Option<FunctionRef>,

    /// 当前基本块
    cur_block: Option<BasicBlockRef>,

    /// 循环栈：(continue_target, break_target)
    loop_stack: Vec<(BasicBlockRef, BasicBlockRef)>,

    /// 错误收集
    errors: Vec<String>,
}

impl AstToPSSABuilder {
    pub fn new(module_name: String) -> Self {
        let mut module = Module::new(module_name);

        // 预加载SysY2022运行时库函数
        let external_functions = create_runtime_functions(&mut module);
        for func in external_functions {
            module.ref_pool.functions.insert(func);
        }

        Self {
            module,
            variables: HashMap::new(),
            variable_types: HashMap::new(),
            global_variables: HashSet::new(),
            filled_blocks: HashSet::new(),
            block_predecessors: HashMap::new(),
            undef_vars: HashMap::new(),
            placeholder_values: HashMap::new(),
            placeholder_counter: 0,
            placeholder_cache: HashMap::new(),
            deferred_locals: HashMap::new(),
            cur_func: None,
            cur_block: None,
            loop_stack: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// 核心构建方法
    pub fn build(mut self, ast_ctx: &AstContext, root: ast::CompUnitRef) -> Result<Module, String> {
        // 第一遍：收集全局声明
        self.collect_globals(ast_ctx, root);

        // 第二遍：访问编译单元，构建PSSA
        self.visit_comp_unit(ast_ctx, root);

        if !self.errors.is_empty() {
            return Err(self.errors.join("\n"));
        }

        // 将收集的信息存储到Module中供第二阶段使用
        self.finalize_module();

        Ok(self.module)
    }

    /// 将构建器中的信息存储到Module中
    fn finalize_module(&mut self) {
        // SSA构造信息已经在每个函数处理完成后通过save_function_ssa_info保存
        // 这里可以进行一些全局的后处理或验证
        // 例如验证所有函数都有SSA构造信息
        let errors: Vec<_> = self
            .module
            .ref_pool
            .functions
            .iter()
            .filter_map(|(func_ref, func)| {
                if !self.module.ref_pool.has_ssa_construct_info(func_ref) && !func.is_external {
                    Some(format!(
                        "Function '{}' missing SSA construction info",
                        func.name
                    ))
                } else {
                    None
                }
            })
            .collect();

        for error in errors {
            self.add_error(error);
        }
    }

    //==============================================================================
    // 核心SSA构造
    //==============================================================================

    /// 定义变量 - 记录变量在特定块中的定义
    fn def_var(&mut self, var: String, val: Value, block: BasicBlockRef, ty: TypeRef) {
        log::debug!("def_var: {} = {:?} in block {}", var, val, block);

        // 优化：对于函数入口block的常量初始化局部变量，使用延迟定义
        // 这主要是为了解决大型测试案例的超时问题
        if self.cur_func.is_some()
            && matches!(val, Value::Const { .. })
            && self.is_function_entry_block(block)
        {
            // 只对函数入口block的常量初始化使用延迟定义
            self.deferred_locals.insert(var.clone(), (val, ty, block));
            self.variable_types.insert(var, ty);
        } else {
            // 对于非常量、全局变量或非入口block的变量，立即创建定义
            self.variables
                .entry(var.clone())
                .or_default()
                .insert(block, val);
            self.variable_types.insert(var, ty);
        }
    }

    /// 检查是否是函数的入口block
    fn is_function_entry_block(&self, block: BasicBlockRef) -> bool {
        if let Some(cur_func) = self.cur_func {
            if let Some(func) = self.module.ref_pool.functions.get(cur_func) {
                return block == func.entry;
            }
        }
        false
    }

    /// 使用变量 -- 查找变量在当前块的定义
    /// 找不到，就记录为未定义变量供第二阶段处理
    fn use_var(&mut self, var: &str, block: BasicBlockRef) -> Option<Value> {
        // 1. 先检查延迟定义的局部变量
        if let Some((val, ty, def_block)) = self.deferred_locals.get(var) {
            if block == *def_block {
                // 在定义的同一block中使用延迟定义的变量，可以直接返回常量
                let (val, ty, def_block) = self.deferred_locals.remove(var).unwrap();
                self.variables
                    .entry(var.to_string())
                    .or_default()
                    .insert(def_block, val);
                return Some(val);
            } else {
                // 在不同block中使用延迟定义的变量，需要激活到原定义block
                // 这样SSA构造逻辑可以正确处理跨block的变量传递
                let (val, ty, def_block) = self.deferred_locals.remove(var).unwrap();
                self.variables
                    .entry(var.to_string())
                    .or_default()
                    .insert(def_block, val);
                // 继续执行正常的查找逻辑，让SSA构造处理跨block传递
            }
        }

        // 2. 查找本地定义
        if let Some(block_defs) = self.variables.get(var) {
            if let Some(&val) = block_defs.get(&block) {
                return Some(val);
            }
        }

        // 3. 尝试沿单前驱查找 -- 智能循环边界检测
        let mut visited = HashSet::new();
        let mut current = block;

        while visited.insert(current) {
            if let Some(preds) = self.block_predecessors.get(&current) {
                if preds.len() == 1 {
                    let pred = preds[0];

                    // FIX: 在循环中就直接插入占位符
                    let should_stop = !self.loop_stack.is_empty();
                    if should_stop {
                        // log::debug!(
                        //     "Block {} detected loop boundary when searching for variable '{}', stopping at pred {}",
                        //     block,
                        //     var,
                        //     pred
                        // );
                        break;
                    }

                    if let Some(block_defs) = self.variables.get(var) {
                        if let Some(&val) = block_defs.get(&pred) {
                            // 检查找到的定义是否是placeholder
                            if !matches!(val, Value::Placeholder { .. }) {
                                // 找到有效定义 -- 记录到当前路径上的所有块
                                self.def_var(var.to_string(), val, block, self.variable_types[var]);
                                return Some(val);
                            }
                        }
                    }
                    current = pred;
                    continue;
                }
            }
            break;
        }

        // 3. 未找到定义
        if let Some(&ty) = self.variable_types.get(var) {
            // 检查是否已经为这个(block, var)创建过占位符
            let cache_key = (block, var.to_string());
            if let Some(&placeholder_id) = self.placeholder_cache.get(&cache_key) {
                // 返回已存在的占位符
                return Some(Value::Placeholder {
                    ty,
                    id: placeholder_id,
                });
            }

            // 记录为未定义变量
            self.undef_vars
                .entry(block)
                .or_default()
                .push((var.to_string(), ty));

            // 继续第一阶段，创建新的占位符值
            let placeholder = self.make_placeholder_value(ty);

            // 提取占位符ID并缓存
            if let Value::Placeholder { id, .. } = placeholder {
                self.placeholder_cache.insert(cache_key, id);
            }

            // 记录占位符值对应的变量名
            self.placeholder_values
                .insert((block, placeholder), (var.to_string(), ty));

            // 注意: 不调用def_var，因为这不是真正的定义
            return Some(placeholder);
        }

        None
    }

    /// 声明块
    fn declare_block(&mut self, block: BasicBlockRef) {
        self.block_predecessors.entry(block).or_default();
    }

    /// 添加块前驱
    fn declare_block_predecessor(&mut self, block: BasicBlockRef, pred: BasicBlockRef) {
        self.block_predecessors.entry(block).or_default().push(pred);
    }

    /// 标记块已填充
    fn mark_block_filled(&mut self, block: BasicBlockRef) {
        self.filled_blocks.insert(block);
    }

    /// 检查块是否已填充
    #[allow(dead_code)]
    fn is_block_filled(&self, block: BasicBlockRef) -> bool {
        self.filled_blocks.contains(&block)
    }

    //==============================================================================
    // 辅助函数
    //==============================================================================

    fn add_error(&mut self, msg: String) {
        self.errors.push(msg);
    }

    fn current_function(&self) -> &Function {
        let func_ref = self.cur_func.expect("No current function");
        &self.module.ref_pool.functions[func_ref]
    }

    #[allow(dead_code)]
    fn current_function_mut(&mut self) -> &mut Function {
        let func_ref = self.cur_func.expect("No current function");
        &mut self.module.ref_pool.functions[func_ref]
    }
    
    /// 查找数组值对应的变量名
    fn find_array_name(&self, array_val: &Value) -> Option<String> {
        let cur_block = self.cur_block?;
        
        // 在当前块的变量定义中查找
        for (var_name, var_defs) in &self.variables {
            if let Some(val) = var_defs.get(&cur_block) {
                if val == array_val {
                    return Some(var_name.clone());
                }
            }
        }
        
        // 如果是函数参数，查找参数名
        if let Value::FnParam { func, idx, .. } = array_val {
            if let Some(cur_func) = self.cur_func {
                if *func == cur_func {
                    // 简单的参数名推断（假设参数名为 arg0, arg1 等）
                    // 实际上我们应该存储参数名映射
                    return None; // 暂时返回 None，需要更好的参数名跟踪
                }
            }
        }
        
        None
    }

    fn set_current_function(&mut self, func: FunctionRef) {
        self.cur_func = Some(func);
        // 清理函数级状态
        self.variables.clear();
        self.variable_types.clear();
        self.filled_blocks.clear();
        self.block_predecessors.clear();
        self.undef_vars.clear();
        self.placeholder_values.clear();
        self.placeholder_cache.clear();
    }

    /// 保存当前函数的SSA构造信息
    fn save_function_ssa_info(&mut self, func_ref: FunctionRef) {
        let construction_info = SSAConstructInfo {
            undef_vars: self.undef_vars.clone(),
            block_predecessors: self.block_predecessors.clone(),
            variables: self.variables.clone(),
            filled_blocks: self.filled_blocks.clone(),
            placeholder_values: self
                .placeholder_values
                .iter()
                .map(|(k, (name, ty))| (*k, (name.clone(), *ty)))
                .collect(),
        };

        self.module
            .ref_pool
            .set_ssa_construct_info(func_ref, construction_info);
    }

    fn set_current_block(&mut self, block: BasicBlockRef) {
        self.cur_block = Some(block);
    }

    fn current_block_mut(&mut self) -> &mut BasicBlock {
        let block = self.cur_block.expect("No current block");
        &mut self.module.ref_pool.basic_blocks[block]
    }

    /// 获取值的类型
    #[allow(dead_code)]
    fn value_type(&self, val: Value) -> TypeRef {
        // 在新设计中，所有Value都携带ty字段，直接返回
        val.ty()
    }


    fn find_function(&self, name: &str) -> Option<FunctionRef> {
        self.module
            .ref_pool
            .functions
            .find_str(name, |f: &Function| f.name.as_str())
    }

    //==============================================================================
    // 类型系统
    //==============================================================================

    fn convert_base_type(&mut self, base_ty: ast::BaseType) -> TypeRef {
        match base_ty {
            ast::BaseType::Int => self.module.int32_ty(),
            ast::BaseType::Float => self.module.float32_ty(),
            ast::BaseType::Void => self.module.unit_ty(),
        }
    }

    fn convert_type(&mut self, ty: &ast::Type) -> TypeRef {
        if ty.dimensions.is_empty() {
            self.convert_base_type(ty.base)
        } else {
            let elem_ty = self.convert_base_type(ty.base);
            let dims: Vec<Option<u32>> =
                ty.dimensions.iter().map(|d| d.map(|v| v as u32)).collect();
            self.module.arptr_ty(elem_ty, dims)
        }
    }
    
    /// 扩展函数参数类型，遵循 ptr/token 配对约定
    /// 对于每个数组参数，紧随其后添加一个 MemToken 类型参数
    fn expand_param_types(&mut self, params: &[ast::FuncParam]) -> Vec<TypeRef> {
        let mut expanded_types = Vec::new();
        for param in params {
            let ty = self.convert_type(&param.ty);
            expanded_types.push(ty);
            // 如果是数组类型，添加对应的 token 参数
            if !param.ty.dimensions.is_empty() {
                expanded_types.push(self.module.mem_token_ty());
            }
        }
        expanded_types
    }
    
    /// 计算函数返回值类型，包括额外的 token 返回值
    /// 对于每个数组参数，添加一个对应的 token 返回值
    fn expand_return_types(&mut self, base_returns: Vec<TypeRef>, params: &[ast::FuncParam]) -> Vec<TypeRef> {
        let mut returns = base_returns;
        // 为每个数组参数添加一个 token 返回值
        for param in params {
            if !param.ty.dimensions.is_empty() {
                returns.push(self.module.mem_token_ty());
            }
        }
        returns
    }

    fn binary_result_type(&self, op: Op, lhs_ty: TypeRef, _rhs_ty: TypeRef) -> TypeRef {
        match op {
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge | Op::And | Op::Or => {
                self.module.bool_ty()
            }
            _ => lhs_ty,
        }
    }

    //==============================================================================
    // 指令创建
    //==============================================================================

    fn create_push_inst(&mut self, inst: Instruction, ty: TypeRef, span: Option<Span>) -> Value {
        let block = self.cur_block.expect("No current block");
        let inst_ref = self.module.ref_pool.create_inst(inst, span);
        self.module
            .ref_pool
            .get_block_mut(block)
            .push_inst(inst_ref);
        Value::Inst {
            ty,
            inst: inst_ref,
            idx: 0, // 大多数指令只有一个返回值，idx为0
        }
    }

    fn create_block(&mut self) -> BasicBlockRef {
        let block = self.module.ref_pool.create_block();
        self.declare_block(block);
        block
    }

    fn create_binary(&mut self, op: Op, lhs: Value, rhs: Value, ty: TypeRef) -> Value {
        let inst = Instruction::Binary { op, lhs, rhs };
        self.create_push_inst(inst, ty, None)
    }

    fn create_unary(&mut self, op: UnaryOp, val: Value, ty: TypeRef) -> Value {
        let inst = Instruction::Unary { op, val };
        self.create_push_inst(inst, ty, None)
    }

    fn create_jump(&mut self, target: BasicBlockRef, args: ValueVecRef) {
        let cur_block = self.cur_block.unwrap();
        self.current_block_mut()
            .set_terminator(Terminator::Jump { target, args });
        self.declare_block_predecessor(target, cur_block);
        self.mark_block_filled(cur_block);
    }

    fn create_branch(
        &mut self,
        cond: Value,
        then_target: BasicBlockRef,
        then_args: ValueVecRef,
        else_target: BasicBlockRef,
        else_args: ValueVecRef,
    ) {
        let cur_block = self.cur_block.unwrap();
        self.current_block_mut().set_terminator(Terminator::Branch {
            cond,
            then_target,
            then_args,
            else_target,
            else_args,
        });
        self.declare_block_predecessor(then_target, cur_block);
        self.declare_block_predecessor(else_target, cur_block);
        self.mark_block_filled(cur_block);
    }

    fn create_return(&mut self, value: Option<Value>) {
        let cur_block = self.cur_block.unwrap();
        let cur_func = self.cur_func.unwrap();
        
        // 先获取需要的信息，避免借用冲突
        let (expected_returns, return_types) = {
            let func_data = &self.module.ref_pool.functions[cur_func];
            (func_data.signature.returns.len(), func_data.signature.returns.clone())
        };
        
        let mut return_values = Vec::new();
        
        // 添加主返回值
        if let Some(val) = value {
            return_values.push(val);
        } else if expected_returns > 0 && return_types[0] != self.module.unit_ty() {
            // 如果期望非 void 返回值但没有提供，使用默认值
            return_values.push(self.make_default_value(return_types[0]));
        }
        
        // 添加 token 返回值（使用占位符）
        let mem_token_ty = self.module.mem_token_ty();
        for i in return_values.len()..expected_returns {
            let ret_ty = return_types[i];
            if ret_ty == mem_token_ty {
                // 对于 token 返回值，使用占位符
                return_values.push(Value::placeholder(mem_token_ty, -2000 - i as i32));
            } else {
                // 其他类型使用默认值
                return_values.push(self.make_default_value(ret_ty));
            }
        }
        
        let returns = self.module.ref_pool.intern_values(return_values);
        self.current_block_mut()
            .set_terminator(Terminator::Return { returns });
        self.mark_block_filled(cur_block);
    }

    /// 获取数组元素类型
    fn get_array_elem_type(&self, array_ty: TypeRef) -> TypeRef {
        match self.module.get_ty(array_ty) {
            TypeData::ArrayPtr { elem, .. } => *elem,
            _ => panic!("Expected array type"),
        }
    }

    /// 解析数组初始化 -- 将其展平为一维值列表
    fn parse_array_init(
        &mut self,
        ctx: &AstContext,
        init_expr: ast::ExprRef,
        array_ty: &ast::Type,
    ) -> ArrayInit {
        // 计算数组总大小
        let dims: Vec<usize> = array_ty
            .dimensions
            .iter()
            .filter_map(|d| d.map(|v| v as usize))
            .collect();

        if dims.is_empty() {
            return ArrayInit::Zero;
        }

        let total_size: usize = dims.iter().product();
        if total_size == 0 {
            return ArrayInit::Zero;
        }

        // 收集初始化值
        let mut values = Vec::new();
        if let Some(expr_data) = ctx.get_expr(init_expr) {
            match &expr_data.kind {
                ast::ExprKind::InitList(items) => {
                    if items.is_empty() {
                        // 空初始化列表 {} -> 全部零初始化
                        return ArrayInit::Zero;
                    }
                    // 处理多维数组初始化
                    self.parse_array_init_list(ctx, items, &dims, 0, &mut values);
                }
                _ => {
                    // 单个值初始化整个数组 -- 不应该发生
                    if let Some((val, _)) = self.convert_expr(ctx, init_expr) {
                        values.push(val);
                    }
                }
            }
        }

        // 填充剩余的元素为零
        let elem_ty = self.convert_base_type(array_ty.base);
        while values.len() < total_size {
            values.push(Value::int32_val(elem_ty, 0));
        }

        // 截断多余的元素
        values.truncate(total_size);

        let values = self.module.ref_pool.intern_values(values);

        ArrayInit::List { vals: values }
    }

    /// 解析多维数组初始化列表
    fn parse_array_init_list(
        &mut self,
        ctx: &AstContext,
        items: &[ast::ExprRef],
        dims: &[usize],
        dim_idx: usize,
        values: &mut ValueVec,
    ) {
        if dim_idx >= dims.len() {
            return;
        }

        // 计算当前维度的元素大小 -- 剩余维度的乘积
        let elem_size: usize = if dim_idx + 1 < dims.len() {
            dims[dim_idx + 1..].iter().product()
        } else {
            1
        };

        for &item in items {
            if let Some(expr_data) = ctx.get_expr(item) {
                match &expr_data.kind {
                    ast::ExprKind::InitList(sub_items) => {
                        if dim_idx + 1 < dims.len() {
                            // 嵌套初始化列表，递归处理下一维度
                            let old_len = values.len();
                            self.parse_array_init_list(ctx, sub_items, dims, dim_idx + 1, values);
                            // 填充当前子数组剩余元素
                            let expected_len = old_len + elem_size;
                            while values.len() < expected_len {
                                // 使用默认的int32类型作为零值
                                values.push(Value::int32_val(self.module.int32_t, 0));
                            }
                        } else {
                            // 最内层仍然是初始化列表，展开处理
                            for &sub_item in sub_items {
                                if let Some((val, _)) = self.convert_expr(ctx, sub_item) {
                                    values.push(val);
                                }
                            }
                        }
                    }
                    _ => {
                        // 非初始化列表，作为单个元素处理
                        if let Some((val, _)) = self.convert_expr(ctx, item) {
                            values.push(val);
                        }
                    }
                }
            }
        }
    }

    /// 解析全局数组初始化，转换为Value列表
    fn parse_array_init_to_global(
        &mut self,
        ctx: &AstContext,
        init_expr: ast::ExprRef,
        array_ty: &ast::Type,
    ) -> Vec<Value> {
        // 计算数组总大小
        let dims: Vec<usize> = array_ty
            .dimensions
            .iter()
            .filter_map(|d| d.map(|v| v as usize))
            .collect();

        if dims.is_empty() {
            return vec![];
        }

        let total_size: usize = dims.iter().product();
        if total_size == 0 {
            return vec![];
        }

        // 收集初始化值
        let mut values = Vec::new();
        if let Some(expr_data) = ctx.get_expr(init_expr) {
            match &expr_data.kind {
                ast::ExprKind::InitList(items) => {
                    if items.is_empty() {
                        // 空初始化列表 {} -> 返回空Vec，后续处理时将其视为全零初始化
                        // 这避免了为大数组创建巨大的Vec
                        return vec![];
                    }
                    // 处理多维数组初始化
                    self.parse_global_array_init_list(ctx, items, &dims, 0, &mut values);
                }
                _ => {
                    // 单个值初始化整个数组 --> 不应该发生
                    if let Some((val, _)) = self.convert_expr(ctx, init_expr) {
                        match val {
                            Value::Const { c: const_val, .. } => {
                                // 将常量值转换为Value再放入列表
                                let const_val_as_value = Value::Const {
                                    ty: val.ty(),
                                    c: const_val,
                                };
                                values.push(const_val_as_value)
                            }
                            _ => {
                                // 对于非常量值，使用零值
                                let zero_val = Value::int32_val(self.module.int32_t, 0);
                                values.push(zero_val)
                            }
                        }
                    }
                }
            }
        }

        // 填充剩余的元素为零
        while values.len() < total_size {
            let zero_val = Value::int32_val(self.module.int32_t, 0);
            values.push(zero_val);
        }

        // 截断多余的元素
        values.truncate(total_size);

        values
    }

    /// 解析全局多维数组初始化列表
    fn parse_global_array_init_list(
        &mut self,
        ctx: &AstContext,
        items: &[ast::ExprRef],
        dims: &[usize],
        dim_idx: usize,
        values: &mut Vec<Value>,
    ) {
        if dim_idx >= dims.len() {
            return;
        }

        // 计算当前维度的元素大小 -- 剩余维度的乘积
        let elem_size: usize = if dim_idx + 1 < dims.len() {
            dims[dim_idx + 1..].iter().product()
        } else {
            1
        };

        for &item in items {
            if let Some(expr_data) = ctx.get_expr(item) {
                match &expr_data.kind {
                    ast::ExprKind::InitList(sub_items) => {
                        if dim_idx + 1 < dims.len() {
                            // 嵌套初始化列表，递归处理下一维度
                            let old_len = values.len();
                            self.parse_global_array_init_list(
                                ctx,
                                sub_items,
                                dims,
                                dim_idx + 1,
                                values,
                            );
                            // 填充当前子数组剩余元素
                            let expected_len = old_len + elem_size;
                            while values.len() < expected_len {
                                // 填充零值
                                let zero_val = Value::int32_val(self.module.int32_t, 0);
                                values.push(zero_val);
                            }
                        } else {
                            // 最内层仍然是初始化列表，展开处理
                            for &sub_item in sub_items {
                                if let Some(const_val) = self.eval_const_expr(ctx, sub_item) {
                                    let const_value = Value::Const {
                                        ty: self.get_const_value_type(&const_val),
                                        c: const_val,
                                    };
                                    values.push(const_value)
                                } else {
                                    // 推断元素类型并创建零值
                                    let zero_val = Value::int32_val(self.module.int32_t, 0);
                                    values.push(zero_val)
                                }
                            }
                        }
                    }
                    _ => {
                        // 非初始化列表，作为单个元素处理
                        if let Some(const_val) = self.eval_const_expr(ctx, item) {
                            let const_value = Value::Const {
                                ty: self.get_const_value_type(&const_val),
                                c: const_val,
                            };
                            values.push(const_value)
                        } else {
                            // 推断元素类型并创建零值
                            let zero_val = Value::int32_val(self.module.int32_t, 0);
                            values.push(zero_val)
                        }
                    }
                }
            }
        }
    }

    /// 获取常量值对应的类型
    fn get_const_value_type(&self, const_val: &ConstValue) -> TypeRef {
        match const_val {
            ConstValue::Unit => self.module.unit_t,
            ConstValue::Bool { .. } => self.module.bool_t,
            ConstValue::Int32 { .. } => self.module.int32_t,
            ConstValue::Float32 { .. } => self.module.float32_t,
        }
    }

    /// 直接常量求值表达式 --- 用于常量初始化
    fn eval_const_expr(&self, ctx: &AstContext, expr: ast::ExprRef) -> Option<ConstValue> {
        if let Some(expr_data) = ctx.get_expr(expr) {
            match &expr_data.kind {
                ast::ExprKind::Int(val) => Some(ConstValue::Int32 { val: *val }),
                ast::ExprKind::Float(val) => Some(ConstValue::Float32 { val: *val }),
                ast::ExprKind::Ident(name) => {
                    // 查找全局常量
                    if let Some(global_ref) = self
                        .module
                        .ref_pool
                        .globals
                        .find_str(name, |g| g.name.as_str())
                    {
                        let global = &self.module.ref_pool.globals[global_ref];
                        if global.is_const {
                            match &global.init {
                                ArrayInit::List { vals } => {
                                    // 对于标量常量，从列表中取第一个值
                                    let values = &self.module.ref_pool.value_vecs[*vals];
                                    if let Some(Value::Const { c, .. }) = values.first() {
                                        Some(*c)
                                    } else {
                                        None
                                    }
                                }
                                _ => None,
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                ast::ExprKind::Unary { op, expr } => {
                    self.eval_const_expr(ctx, *expr)
                        .and_then(|val| match (op, val) {
                            (ast::UnaryOp::Minus, ConstValue::Int32 { val: v }) => {
                                Some(ConstValue::Int32 { val: -v })
                            }
                            (ast::UnaryOp::Minus, ConstValue::Float32 { val: v }) => {
                                Some(ConstValue::Float32 { val: -v })
                            }
                            (ast::UnaryOp::Not, ConstValue::Int32 { val: v }) => {
                                Some(ConstValue::Int32 {
                                    val: if v == 0 { 1 } else { 0 },
                                })
                            }
                            _ => None,
                        })
                }
                ast::ExprKind::Binary { lhs, op, rhs } => {
                    let lhs_val = self.eval_const_expr(ctx, *lhs)?;
                    let rhs_val = self.eval_const_expr(ctx, *rhs)?;
                    match (lhs_val, rhs_val) {
                        (ConstValue::Int32 { val: l }, ConstValue::Int32 { val: r }) => match op {
                            ast::BinOp::Add => Some(ConstValue::Int32 { val: l + r }),
                            ast::BinOp::Sub => Some(ConstValue::Int32 { val: l - r }),
                            ast::BinOp::Mul => Some(ConstValue::Int32 { val: l * r }),
                            ast::BinOp::Div => {
                                if r != 0 {
                                    Some(ConstValue::Int32 { val: l / r })
                                } else {
                                    None
                                }
                            }
                            ast::BinOp::Mod => {
                                if r != 0 {
                                    Some(ConstValue::Int32 { val: l % r })
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        },
                        (ConstValue::Float32 { val: l }, ConstValue::Float32 { val: r }) => {
                            match op {
                                ast::BinOp::Add => Some(ConstValue::Float32 { val: l + r }),
                                ast::BinOp::Sub => Some(ConstValue::Float32 { val: l - r }),
                                ast::BinOp::Mul => Some(ConstValue::Float32 { val: l * r }),
                                ast::BinOp::Div => {
                                    if r != 0.0 {
                                        Some(ConstValue::Float32 { val: l / r })
                                    } else {
                                        None
                                    }
                                }
                                _ => None,
                            }
                        }
                        // Mixed integer and float operations - promote to float
                        (ConstValue::Int32 { val: l }, ConstValue::Float32 { val: r }) => {
                            match op {
                                ast::BinOp::Add => Some(ConstValue::Float32 { val: l as f32 + r }),
                                ast::BinOp::Sub => Some(ConstValue::Float32 { val: l as f32 - r }),
                                ast::BinOp::Mul => Some(ConstValue::Float32 { val: l as f32 * r }),
                                ast::BinOp::Div => {
                                    if r != 0.0 {
                                        Some(ConstValue::Float32 { val: l as f32 / r })
                                    } else {
                                        None
                                    }
                                }
                                _ => None,
                            }
                        }
                        (ConstValue::Float32 { val: l }, ConstValue::Int32 { val: r }) => {
                            match op {
                                ast::BinOp::Add => Some(ConstValue::Float32 { val: l + r as f32 }),
                                ast::BinOp::Sub => Some(ConstValue::Float32 { val: l - r as f32 }),
                                ast::BinOp::Mul => Some(ConstValue::Float32 { val: l * r as f32 }),
                                ast::BinOp::Div => {
                                    if r != 0 {
                                        Some(ConstValue::Float32 { val: l / r as f32 })
                                    } else {
                                        None
                                    }
                                }
                                _ => None,
                            }
                        }
                        _ => None,
                    }
                }
                _ => None,
            }
        } else {
            None
        }
    }

    /// 创建默认值 - 零值
    fn make_default_value(&mut self, ty: TypeRef) -> Value {
        match self.module.get_ty(ty) {
            TypeData::Unit => Value::unit_val(ty),
            TypeData::Bool => Value::bool_val(ty, false),
            TypeData::Int32 => Value::int32_val(ty, 0),
            TypeData::Float32 => Value::float32_val(ty, 0.0),
            TypeData::ArrayPtr { elem, dims } => {
                panic!(
                    "Cannot create default value for array type: elem={:?}, dims={:?}",
                    elem, dims
                );
            }
            TypeData::MemToken => {
                panic!("Cannot create default value for memory token type");
            }
        }
    }

    /// 创建占位符
    fn make_placeholder_value(&mut self, ty: TypeRef) -> Value {
        let cur_cnt = self.placeholder_counter;
        self.placeholder_counter += 1;
        Value::Placeholder {
            ty, // 使用实际的变量类型
            id: cur_cnt,
        }
    }

    //==============================================================================
    // 符号表管理
    //==============================================================================

    /// 查找变量
    fn lookup_var(&mut self, name: &str) -> Option<(Value, TypeRef, bool)> {
        let cur_block = self.cur_block.unwrap();

        // 先尝试查找局部变量 -- 使用 use_var 会处理前驱查找
        if let Some(val) = self.use_var(name, cur_block) {
            if let Some(&ty) = self.variable_types.get(name) {
                return Some((val, ty, false));
            }
        }

        // 查找全局变量
        if self.global_variables.contains(name) {
            if let Some(global_ref) = self
                .module
                .ref_pool
                .globals
                .find_str(name, |g| g.name.as_str())
            {
                let global = &self.module.ref_pool.globals[global_ref];
                let ty = global.ty;
                let global_val = Value::GlobalSymbol {
                    ty,
                    sym: global_ref,
                };

                // 对于全局变量，生成GlobalScalarGet指令
                // 在PSSA阶段暂时使用占位符token
                let token_placeholder = Value::placeholder(self.module.mem_token_ty(), -997);
                let result = self.create_push_inst(
                    Instruction::GlobalScalarGet { 
                        global: global_val,
                        token: token_placeholder,
                    },
                    ty,
                    None,
                );
                return Some((result, ty, true));
            } else {
                log::error!(
                    "Global variable '{}' is in global_variables but not in module.globals!",
                    name
                );
            }
        }

        self.add_error(format!("Undefined variable: {}", name));
        None
    }

    /// 定义变量
    fn define_var(&mut self, name: String, val: Value, ty: TypeRef) {
        let cur_block = self.cur_block.unwrap();
        self.def_var(name, val, cur_block, ty);
    }

    //==============================================================================
    // 全局声明收集
    //==============================================================================

    fn collect_globals(&mut self, ast_ctx: &AstContext, root: ast::CompUnitRef) {
        if let Some(comp_unit) = ast_ctx.get_comp_unit(root) {
            for decl_ref in &comp_unit.items {
                if let Some(decl) = ast_ctx.get_decl(*decl_ref) {
                    match &decl.kind {
                        ast::DeclKind::Function(func_decl) => {
                            self.declare_function(func_decl);
                        }
                        ast::DeclKind::Const(const_decl) => {
                            for item in &const_decl.items {
                                // 所有全局常量都需要注册，包括数组
                                self.global_variables.insert(item.name.clone());
                            }
                        }
                        ast::DeclKind::Var(var_decl) => {
                            for item in &var_decl.items {
                                self.global_variables.insert(item.name.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    fn declare_function(&mut self, func_decl: &ast::FuncDecl) {
        let ret_ty = self.convert_base_type(func_decl.return_type);
        // 使用 expand_param_types 来处理 ptr/token 配对
        let param_types = self.expand_param_types(&func_decl.params);
        // 扩展返回值类型，包括 token 返回值
        let return_types = self.expand_return_types(vec![ret_ty], &func_decl.params);

        let signature = FunctionSignature {
            params: param_types,
            returns: return_types,
        };

        let mut func = Function::new(func_decl.name.clone(), signature);

        // 创建真正的入口块
        let entry_block = self.module.ref_pool.create_block();
        func.entry = entry_block;

        let func_ref = self.module.ref_pool.functions.insert(func);

        if func_decl.name == "main" {
            self.module.entry = Some(func_ref);
        }
    }

    //==============================================================================
    // 表达式转换
    //==============================================================================

    fn check_stack_chain(
        &self,
        ctx: &AstContext,
        expr_ref: ast::ExprRef,
        depth_threshold: usize,
    ) -> bool {
        let mut depth = 0;
        let mut current = expr_ref;

        loop {
            let expr = match ctx.get_expr(current) {
                Some(e) => e,
                None => return false,
            };

            match &expr.kind {
                ast::ExprKind::Binary { lhs, op: _, rhs: _ } => {
                    depth += 1;
                    if depth >= depth_threshold {
                        return true;
                    }
                    // 继续沿着左侧深入
                    current = *lhs;
                }
                _ => return false,
            }
        }
    }

    fn convert_stack_chain(
        &mut self,
        ctx: &AstContext,
        root_expr: ast::ExprRef,
    ) -> Option<(Value, TypeRef)> {
        // 收集表达式链中的所有节点
        let mut expr_stack = Vec::new();
        let mut current = root_expr;

        // 1. 收集所有二元表达式节点
        loop {
            let expr = ctx.get_expr(current)?;
            match &expr.kind {
                ast::ExprKind::Binary { lhs, op, rhs } => {
                    expr_stack.push((current, *op, *rhs));
                    current = *lhs;
                }
                _ => {
                    // 到达最左侧的非二元表达式
                    break;
                }
            }
        }

        // 2. 从最左侧开始构建
        let (mut result, mut result_ty) = self.convert_expr(ctx, current)?;

        // 从栈底到栈顶处理
        while let Some((_, op, rhs)) = expr_stack.pop() {
            let (rhs_val, rhs_ty) = self.convert_expr(ctx, rhs)?;
            let binary_op = self.convert_binary_op(op, result_ty);
            result_ty = self.binary_result_type(binary_op, result_ty, rhs_ty);
            result = self.create_binary(binary_op, result, rhs_val, result_ty);
        }

        Some((result, result_ty))
    }

    fn convert_expr(
        &mut self,
        ctx: &AstContext,
        expr_ref: ast::ExprRef,
    ) -> Option<(Value, TypeRef)> {
        let expr = ctx.get_expr(expr_ref)?;

        match &expr.kind {
            ast::ExprKind::Int(val) => {
                let const_val = ConstValue::Int32 { val: *val };
                let ty = self.module.int32_ty();
                Some((Value::Const { ty, c: const_val }, ty))
            }

            ast::ExprKind::Float(val) => {
                let const_val = ConstValue::Float32 { val: *val };
                let ty = self.module.float32_ty();
                Some((Value::Const { ty, c: const_val }, ty))
            }

            ast::ExprKind::Ident(name) => self.lookup_var(name).map(|(val, ty, _)| (val, ty)),

            ast::ExprKind::Binary { lhs, op, rhs } => {
                // 防止爆栈 -- 检查是否超过了递归深度
                if self.check_stack_chain(ctx, expr_ref, 100) {
                    // 使用迭代方式处理深度表达式链
                    self.convert_stack_chain(ctx, expr_ref)
                } else {
                    // 正常递归处理
                    let (lhs_val, lhs_ty) = self.convert_expr(ctx, *lhs)?;
                    let (rhs_val, rhs_ty) = self.convert_expr(ctx, *rhs)?;

                    let binary_op = self.convert_binary_op(*op, lhs_ty);
                    let result_ty = self.binary_result_type(binary_op, lhs_ty, rhs_ty);

                    let result = self.create_binary(binary_op, lhs_val, rhs_val, result_ty);
                    Some((result, result_ty))
                }
            }

            ast::ExprKind::Unary { op, expr } => {
                let ret @ (val, ty) = self.convert_expr(ctx, *expr)?;
                let is_float = self.module.is_float32(ty);
                match op {
                    ast::UnaryOp::Plus => Some(ret),
                    ast::UnaryOp::Minus if is_float => {
                        let result = self.create_unary(UnaryOp::FNeg, val, ty);
                        Some((result, ty))
                    }
                    ast::UnaryOp::Minus => {
                        let result = self.create_unary(UnaryOp::INeg, val, ty);
                        Some((result, ty))
                    }
                    ast::UnaryOp::Not => {
                        let bool_ty = self.module.bool_ty();
                        let result = self.create_unary(UnaryOp::Not, val, bool_ty);
                        Some((result, bool_ty))
                    }
                }
            }

            ast::ExprKind::Call { func, args } => {
                // 查找函数 -- 所有外部函数已在初始化时预加载
                let func_ref = if let Some(func_ref) = self.find_function(func) {
                    func_ref
                } else {
                    self.add_error(format!("Unknown function: {}", func));
                    return None;
                };

                // 对于单返回值函数，取第一个返回值类型
                let result_ty = self.module.ref_pool.functions[func_ref]
                    .signature
                    .returns
                    .first()
                    .copied()
                    .unwrap_or(self.module.unit_t);

                // 收集外部函数使用情况
                if self.module.ref_pool.functions[func_ref].is_external {
                    self.module.used_extfuncs.insert(func.clone());
                }

                // 转换参数，遵循 ptr/token 配对约定
                let mut arg_vals = Vec::new();
                for arg in args {
                    let (val, ty) = self.convert_expr(ctx, *arg)?;
                    arg_vals.push(val);
                    // 如果是数组类型，添加对应的 token 参数
                    if let TypeData::ArrayPtr { .. } = self.module.get_ty(ty) {
                        // 获取数组对应的 token
                        let cur_block = self.cur_block.unwrap();
                        let token_val = if let Some(array_name) = self.find_array_name(&val) {
                            let token_name = format!("{}_token", array_name);
                            self.use_var(&token_name, cur_block).unwrap_or_else(|| {
                                // 如果找不到 token，使用占位符
                                Value::placeholder(self.module.mem_token_ty(), -1000 - arg_vals.len() as i32)
                            })
                        } else {
                            // 如果无法确定数组名，使用占位符
                            Value::placeholder(self.module.mem_token_ty(), -1000 - arg_vals.len() as i32)
                        };
                        arg_vals.push(token_val);
                    }
                }

                // 创建函数调用指令
                let arg_vals = self.module.ref_pool.intern_values(arg_vals);
                let inst = Instruction::Call {
                    func: func_ref,
                    args: arg_vals,
                };
                
                // 处理返回值：主返回值 + 可能的 token 返回值
                let func_data = &self.module.ref_pool.functions[func_ref];
                let return_count = func_data.signature.returns.len();
                
                if return_count == 0 {
                    // 无返回值函数
                    let result = self.create_push_inst(inst, self.module.unit_ty(), None);
                    Some((result, self.module.unit_ty()))
                } else {
                    // 有返回值函数，返回第一个值
                    let result = self.create_push_inst(inst, result_ty, None);
                    Some((result, result_ty))
                }
            }

            ast::ExprKind::Index { array, index } => {
                // 递归收集所有索引
                let (base_array, indices) = self.collect_array_indices(ctx, *array, *index)?;
                let (array_val, array_ty) = self.convert_expr(ctx, base_array)?;

                // 先获取所需的类型信息，避免借用冲突
                let (elem_ty, dims_data) = match self.module.get_ty(array_ty) {
                    TypeData::ArrayPtr { elem, dims } => {
                        let dims_vec = self.module.get_dims(*dims).clone();
                        (*elem, dims_vec)
                    }
                    _ => {
                        self.add_error("Index expression on non-array type".to_string());
                        return None;
                    }
                };

                if indices.len() > dims_data.len() {
                    self.add_error(format!(
                        "Too many indices: array has {} dimensions but {} indices provided",
                        dims_data.len(),
                        indices.len()
                    ));
                    return None;
                }

                if indices.len() == dims_data.len() {
                    // 完全访问，使用ArrayGet返回元素类型
                    let mut index_values = Vec::new();
                    for idx_expr in &indices {
                        let (idx_val, _) = self.convert_expr(ctx, *idx_expr)?;
                        index_values.push(idx_val);
                    }
                    
                    let index_values = self.module.ref_pool.intern_values(index_values);
                    
                    // 获取数组对应的 token
                    let cur_block = self.cur_block.unwrap();
                    let token_val = if let Some(array_name) = self.find_array_name(&array_val) {
                        let token_name = format!("{}_token", array_name);
                        self.use_var(&token_name, cur_block).unwrap_or_else(|| {
                            // 如果找不到 token，使用占位符
                            Value::placeholder(self.module.mem_token_ty(), -999)
                        })
                    } else {
                        // 如果无法确定数组名，使用占位符
                        Value::placeholder(self.module.mem_token_ty(), -999)
                    };
                    
                    let inst = Instruction::ArrayGet {
                        ptr: array_val,
                        indices: index_values,
                        token: token_val,
                    };
                    let result = self.create_push_inst(inst, elem_ty, None);
                    Some((result, elem_ty))
                } else {
                    // 部分访问，使用ArraySlice返回子数组指针
                    let remaining_dims = dims_data[indices.len()..].to_vec();
                    let result_ty = self.module.arptr_ty(elem_ty, remaining_dims);
                    
                    // 构建sdims：收集所有已指定的索引值（可以是常量或变量）
                    let mut index_values = Vec::new();
                    for idx_expr in &indices {
                        let (idx_val, _) = self.convert_expr(ctx, *idx_expr)?;
                        index_values.push(idx_val);
                    }
                    
                    let sdims_ref = self.module.ref_pool.intern_values(index_values);
                    let inst = Instruction::ArraySlice {
                        ptr: array_val,
                        sdims: sdims_ref,
                    };
                    let result = self.create_push_inst(inst, result_ty, None);
                    Some((result, result_ty))
                }
            }

            ast::ExprKind::InitList(exprs) => {
                if let Some(first_expr) = exprs.first() {
                    self.convert_expr(ctx, *first_expr)
                } else {
                    let int32_ty = self.module.int32_ty();
                    Some((Value::int32_val(int32_ty, 0), int32_ty))
                }
            }

            ast::ExprKind::Paren(inner) => self.convert_expr(ctx, *inner),
        }
    }

    fn convert_binary_op(&self, op: ast::BinOp, lhs_ty: TypeRef) -> Op {
        let is_float = self.module.is_float32(lhs_ty);

        match op {
            ast::BinOp::Add if is_float => Op::FAdd,
            ast::BinOp::Add => Op::IAdd,
            ast::BinOp::Sub if is_float => Op::FSub,
            ast::BinOp::Sub => Op::ISub,
            ast::BinOp::Mul if is_float => Op::FMul,
            ast::BinOp::Mul => Op::IMul,
            ast::BinOp::Div if is_float => Op::FDiv,
            ast::BinOp::Div => Op::IDiv,
            ast::BinOp::Mod => Op::IMod,
            ast::BinOp::Lt => Op::Lt,
            ast::BinOp::Le => Op::Le,
            ast::BinOp::Gt => Op::Gt,
            ast::BinOp::Ge => Op::Ge,
            ast::BinOp::Eq => Op::Eq,
            ast::BinOp::Ne => Op::Ne,
            ast::BinOp::And => Op::And,
            ast::BinOp::Or => Op::Or,
        }
    }

    /// 处理数组访问
    /// 对于多维数组 a[i][j]，AST 结构是 Index{Index{a, i}, j}
    /// 需要收集所有索引并一次性传递为 (a, [i, j])
    fn collect_array_indices(
        &self,
        ctx: &AstContext,
        array_expr: ast::ExprRef,
        index_expr: ast::ExprRef,
    ) -> Option<(ast::ExprRef, Vec<ast::ExprRef>)> {
        if let Some(expr) = ctx.get_expr(array_expr) {
            if let ast::ExprKind::Index {
                array: inner_array,
                index: inner_index,
            } = &expr.kind
            {
                let (base, mut indices) =
                    self.collect_array_indices(ctx, *inner_array, *inner_index)?;
                indices.push(index_expr);
                return Some((base, indices));
            }
        }
        Some((array_expr, vec![index_expr]))
    }

    //==============================================================================
    // 语句转换
    //==============================================================================

    fn convert_if(
        &mut self,
        ctx: &AstContext,
        cond: ast::ExprRef,
        then_stmt: ast::StmtRef,
        else_stmt: Option<ast::StmtRef>,
    ) {
        // 当前块是cond_block

        let (cond_val, _) = self.convert_expr(ctx, cond).unwrap();

        let then_block = self.create_block();
        let else_block = self.create_block();
        let merge_block = self.create_block();

        // 条件分支 -- 前驱关系已经自动声明
        let empty_args = self.module.ref_pool.intern_values(vec![]);
        self.create_branch(cond_val, then_block, empty_args, else_block, empty_args);

        // then分支
        self.set_current_block(then_block);
        self.visit_stmt(ctx, then_stmt);
        if !self.block_has_terminator(then_block) {
            let empty_args = self.module.ref_pool.intern_values(vec![]);
            self.create_jump(merge_block, empty_args);
        }

        // else分支
        self.set_current_block(else_block);
        if let Some(else_stmt) = else_stmt {
            self.visit_stmt(ctx, else_stmt);
        }
        if !self.block_has_terminator(else_block) {
            let empty_args = self.module.ref_pool.intern_values(vec![]);
            self.create_jump(merge_block, empty_args);
        }

        // 合并块
        self.set_current_block(merge_block);
    }

    fn convert_while(&mut self, ctx: &AstContext, cond: ast::ExprRef, body: ast::StmtRef) {
        // 当前块是pred

        let cond_block = self.create_block();
        let body_block = self.create_block();
        let exit_block = self.create_block();

        // 跳转到条件块
        let empty_args = self.module.ref_pool.intern_values(vec![]);
        self.create_jump(cond_block, empty_args);

        // FIX: 在转换条件之前推入循环栈
        // 因为循环条件表达式也是循环的一部分，要依靠循环栈检测是否在循环内并直接插入 @placeholder
        self.loop_stack.push((cond_block, exit_block));

        // 条件判断
        self.set_current_block(cond_block);
        let (cond_val, _) = self.convert_expr(ctx, cond).unwrap();
        let empty_args = self.module.ref_pool.intern_values(vec![]);
        self.create_branch(cond_val, body_block, empty_args, exit_block, empty_args);

        // 循环体
        self.set_current_block(body_block);
        self.visit_stmt(ctx, body);
        // 检查当前块（可能已经不是原始的body_block了，比如if语句的merge_block）
        let current_block = self.cur_block.unwrap();
        if !self.block_has_terminator(current_block) {
            let empty_args = self.module.ref_pool.intern_values(vec![]);
            self.create_jump(cond_block, empty_args);
        }
        self.loop_stack.pop();

        // 退出块
        self.set_current_block(exit_block);
    }

    fn convert_assign(&mut self, ctx: &AstContext, lval: ast::ExprRef, rval: ast::ExprRef) {
        let lval_expr = ctx.get_expr(lval).unwrap();
        let (rval_val, _) = match self.convert_expr(ctx, rval) {
            Some(result) => result,
            None => {
                self.add_error(format!("Failed to convert assignment value"));
                return;
            }
        };

        match &lval_expr.kind {
            ast::ExprKind::Ident(name) => {
                if let Some((_, ty, is_global)) = self.lookup_var(name) {
                    if is_global {
                        // 全局变量赋值
                        let global_ref = self
                            .module
                            .ref_pool
                            .globals
                            .find_str(name, |g| g.name.as_str())
                            .unwrap();
                        let global_val = Value::GlobalSymbol {
                            ty,
                            sym: global_ref,
                        };
                        // GlobalScalarSet返回新的token
                        // 在PSSA阶段暂时使用占位符token
                        let token_placeholder = Value::placeholder(self.module.mem_token_ty(), -996);
                        self.create_push_inst(
                            Instruction::GlobalScalarSet {
                                global: global_val,
                                value: rval_val,
                                token: token_placeholder,
                            },
                            self.module.mem_token_ty(),
                            None,
                        );
                    } else {
                        // 局部变量赋值：检查右值是否为占位符
                        let final_val = match rval_val {
                            Value::Placeholder { .. } => {
                                // 右值是占位符，为左值生成新的占位符
                                let cur_block = self.cur_block.unwrap();
                                let cache_key = (cur_block, name.clone());

                                // 检查是否已有缓存的占位符
                                if let Some(&id) = self.placeholder_cache.get(&cache_key) {
                                    Value::Placeholder { ty, id }
                                } else {
                                    // 创建新的占位符
                                    let new_placeholder = self.make_placeholder_value(ty);
                                    if let Value::Placeholder { id, .. } = new_placeholder {
                                        self.placeholder_cache.insert(cache_key, id);
                                        self.placeholder_values.insert(
                                            (cur_block, new_placeholder),
                                            (name.clone(), ty),
                                        );
                                    }
                                    new_placeholder
                                }
                            }
                            _ => rval_val, // 非占位符值，直接使用
                        };

                        // 更新符号表
                        self.define_var(name.clone(), final_val, ty);
                    }
                }
            }
            ast::ExprKind::Index { array, index } => {
                // 数组元素赋值 - 递归收集所有索引与 convert_expr 一致
                let (base_array, indices) =
                    self.collect_array_indices(ctx, *array, *index).unwrap();
                // log::debug!("Array base: {}", ctx.format_expr(base_array, 4));
                // log::debug!(
                //     "Array indices: {}",
                //     indices
                //         .iter()
                //         .map(|idx| ctx.format_expr(*idx, 4))
                //         .collect::<Vec<_>>()
                //         .join(", ")
                // );
                let (array_val, array_ty) = self.convert_expr(ctx, base_array).unwrap();

                // 转换所有索引
                let mut index_values = Vec::new();
                for idx in indices {
                    let (idx_val, _) = self.convert_expr(ctx, idx).unwrap();
                    index_values.push(idx_val);
                }

                let index_values = self.module.ref_pool.intern_values(index_values);

                // 获取数组对应的 token
                let cur_block = self.cur_block.unwrap();
                let token_val = if let Some(array_name) = self.find_array_name(&array_val) {
                    let token_name = format!("{}_token", array_name);
                    self.use_var(&token_name, cur_block).unwrap_or_else(|| {
                        // 如果找不到 token，使用占位符
                        Value::placeholder(self.module.mem_token_ty(), -998)
                    })
                } else {
                    // 如果无法确定数组名，使用占位符
                    Value::placeholder(self.module.mem_token_ty(), -998)
                };
                
                let new_token = self.create_push_inst(
                    Instruction::ArrayPut {
                        ptr: array_val,
                        indices: index_values,
                        value: rval_val,
                        token: token_val,
                    },
                    self.module.mem_token_ty(),
                    None,
                );
                
                // ArrayPut 返回新的 token，需要更新对应的 token 变量
                if let Some(array_name) = self.find_array_name(&array_val) {
                    let token_name = format!("{}_token", array_name);
                    self.define_var(token_name, new_token, self.module.mem_token_ty());
                }

                // ArrayPut返回的是新的token，不是新的数组指针
                // 在函数式数组语义下，数组指针本身不变，只是内存令牌更新了
                // 这里不需要更新符号表中的数组引用
            }
            _ => {
                self.add_error("Invalid lvalue".to_string());
            }
        }
    }

    fn convert_var_decl(&mut self, ctx: &AstContext, var_decl: &ast::VarDecl) {
        log::debug!("convert_var_decl called, cur_func: {:?}", self.cur_func);
        for item in &var_decl.items {
            log::debug!(
                "Processing var decl item: {}, dimensions: {:?}",
                item.name,
                item.ty.dimensions
            );
            let ty = self.convert_type(&item.ty);

            if item.ty.dimensions.is_empty() {
                // 标量变量
                if self.cur_func.is_none() {
                    // 全局标量变量
                    let init: ArrayInit = if let Some(init_expr) = item.init {
                        if let Some(const_val) = self.eval_const_expr(ctx, init_expr) {
                            let const_value = Value::Const {
                                ty: self.get_const_value_type(&const_val),
                                c: const_val,
                            };
                            let vals_ref = self.module.ref_pool.intern_values(vec![const_value]);
                            ArrayInit::List { vals: vals_ref }
                        } else {
                            ArrayInit::Zero
                        }
                    } else {
                        ArrayInit::Zero
                    };

                    // 全局标量视作一维数组 [1]
                    let dims_vec = vec![Some(1u32)];
                    let dims_ref = self.module.ref_pool.type_dims.intern(&dims_vec);
                    let global = Global {
                        name: item.name.clone(),
                        ty,
                        dims: dims_ref,
                        init,
                        is_const: false,
                        span: None,
                    };
                    self.module.ref_pool.globals.insert(global);
                } else {
                    // 局部标量变量 - 支持延迟定义优化
                    let val = if let Some(init_expr) = item.init {
                        // 首先尝试快速路径：直接求值常量表达式
                        if let Some(const_val) = self.eval_const_expr(ctx, init_expr) {
                            Value::Const { ty, c: const_val }
                        } else {
                            // 不是常量表达式，需要完整转换
                            match self.convert_expr(ctx, init_expr).map(|(v, _)| v) {
                                Some(init_val) => {
                                    // 检查初始化值是否是占位符
                                    if matches!(init_val, Value::Placeholder { .. }) {
                                        // 如果初始化表达式返回占位符，为当前变量创建新的占位符
                                        // 这样避免占位符映射冲突
                                        let block = self.cur_block.unwrap();
                                        // 记录为未定义变量
                                        self.undef_vars
                                            .entry(block)
                                            .or_default()
                                            .push((item.name.clone(), ty));

                                        // 创建新的占位符
                                        let new_placeholder = self.make_placeholder_value(ty);

                                        // 记录新占位符的映射
                                        self.placeholder_values.insert(
                                            (block, new_placeholder),
                                            (item.name.clone(), ty),
                                        );

                                        new_placeholder
                                    } else {
                                        init_val
                                    }
                                }
                                None => self.make_default_value(ty),
                            }
                        }
                    } else {
                        // 未初始化的局部变量 -- 使用默认值0
                        self.make_default_value(ty)
                    };
                    // 定义变量（延迟定义逻辑在def_var中处理）
                    self.define_var(item.name.clone(), val, ty);
                }
            } else {
                // 数组变量处理
                if self.cur_func.is_none() {
                    // 全局数组
                    let init = if let Some(init_expr) = item.init {
                        // 解析全局数组初始化列表
                        let init_values = self.parse_array_init_to_global(ctx, init_expr, &item.ty);
                        if init_values.is_empty() {
                            // 对于空初始化列表，使用Zero而不是空Array
                            ArrayInit::Zero
                        } else {
                            let vals_ref = self.module.ref_pool.intern_values(init_values);
                            ArrayInit::List { vals: vals_ref }
                        }
                    } else {
                        ArrayInit::Zero // 没有初始化时使用零初始化
                    };

                    // 全局数组使用实际维度
                    let dims_vec: Vec<Option<u32>> = item.ty.dimensions.iter()
                        .map(|d| d.map(|v| v as u32))
                        .collect();
                    let dims_ref = self.module.ref_pool.type_dims.intern(&dims_vec);
                    let global = Global {
                        name: item.name.clone(),
                        ty,
                        dims: dims_ref,
                        init,
                        is_const: false,
                        span: None,
                    };
                    log::debug!("Creating global array: {}, type: {:?}", item.name, ty);
                    self.module.ref_pool.globals.insert(global);
                } else {
                    // 局部数组 - 不再需要单独的ArrayMem值

                    let dims_vec: Vec<Option<u32>> = item
                        .ty
                        .dimensions
                        .iter()
                        .map(|d| d.map(|v| v as u32))
                        .collect();
                    let dims_ref = self.module.ref_pool.type_dims.insert(dims_vec);
                    let elem_ty = self.convert_base_type(item.ty.base);

                    // 解析数组初始化
                    let init = if let Some(init_expr) = item.init {
                        self.parse_array_init(ctx, init_expr, &item.ty)
                    } else {
                        ArrayInit::Undef // 没有初始化表达式时使用未定义
                    };

                    // ArrayAlloc返回两个值：ptr和token
                    let inst = Instruction::ArrayAlloc {
                        elem: elem_ty,
                        dims: dims_ref,
                        is_const: false,                // 普通数组变量
                        mem_loc: MemoryLocation::Stack, // 局部数组在栈上
                        init,
                    };
                    let block = self.cur_block.expect("No current block");
                    let inst_ref = self.module.ref_pool.create_inst(inst, None);
                    self.module
                        .ref_pool
                        .get_block_mut(block)
                        .push_inst(inst_ref);
                    
                    // ArrayAlloc返回两个值：Value::Inst{inst, idx:0}是ptr，Value::Inst{inst, idx:1}是token
                    let array_val = Value::Inst {
                        ty,
                        inst: inst_ref,
                        idx: 0,  // 第一个返回值是数组指针
                    };
                    let token_val = Value::Inst {
                        ty: self.module.mem_token_ty(),
                        inst: inst_ref,
                        idx: 1,  // 第二个返回值是内存令牌
                    };
                    // 定义变量及其对应的token
                    self.define_var(item.name.clone(), array_val, ty);
                    self.define_var(format!("{}_token", item.name), token_val, self.module.mem_token_ty());
                }
            }
        }
    }

    fn convert_const_decl(&mut self, ctx: &AstContext, const_decl: &ast::ConstDecl) {
        for item in &const_decl.items {
            let ty = self.convert_type(&item.ty);

            if item.ty.dimensions.is_empty() {
                // 标量常量
                if self.cur_func.is_none() {
                    // 全局常量 - 直接常量求值
                    if let Some(const_val) = self.eval_const_expr(ctx, item.init) {
                        // 全局常量标量视作一维数组 [1]
                        let dims_vec = vec![Some(1u32)];
                        let dims_ref = self.module.ref_pool.type_dims.intern(&dims_vec);
                        let global = Global {
                            name: item.name.clone(),
                            ty,
                            dims: dims_ref,
                            init: {
                                let const_values = vec![Value::Const {
                                    ty: self.get_const_value_type(&const_val),
                                    c: const_val,
                                }];
                                let vals_ref = self.module.ref_pool.intern_values(const_values);
                                ArrayInit::List { vals: vals_ref }
                            },
                            is_const: true,
                            span: None,
                        };
                        self.module.ref_pool.globals.insert(global);
                    }
                } else {
                    // TODO: 局部常量 - 直接常量求值 ?
                    if let Some((val, _)) = self.convert_expr(ctx, item.init) {
                        self.define_var(item.name.clone(), val, ty);
                    }
                    // if let Some(const_val) = self.eval_const_expr(ctx, item.init) {
                    //     let val = Value::Const{c: const_val};
                    //     self.define_var(item.name.clone(), val, ty);
                    // } else {
                    //     self.add_error(format!(
                    //         "Invalid constant initialization for {}",
                    //         item.name
                    //     ));
                    // }
                }
            } else {
                // 数组常量 - 当作普通数组处理
                if self.cur_func.is_some() {
                    // 局部数组常量
                    let elem_ty = self.get_array_elem_type(ty);
                    let dims_vec: Vec<Option<u32>> = item
                        .ty
                        .dimensions
                        .iter()
                        .map(|d| d.map(|v| v as u32))
                        .collect();
                    let dims_ref = self.module.ref_pool.type_dims.insert(dims_vec);

                    // 解析数组初始化 -- 常量数组必须有初始化
                    let init = self.parse_array_init(ctx, item.init, &item.ty);

                    let inst_ref = self.module.ref_pool.create_inst(
                        Instruction::ArrayAlloc {
                            elem: elem_ty,
                            dims: dims_ref,
                            is_const: true,                 // const flag
                            mem_loc: MemoryLocation::Stack, // 局部数组在栈上
                            init,
                        },
                        None,
                    );
                    let block = self.cur_block.expect("No current block");
                    self.module
                        .ref_pool
                        .get_block_mut(block)
                        .push_inst(inst_ref);
                    
                    // ArrayAlloc返回两个值：ptr和token
                    let array_val = Value::Inst {
                        ty,
                        inst: inst_ref,
                        idx: 0,  // 第一个返回值是数组指针
                    };
                    let token_val = Value::Inst {
                        ty: self.module.mem_token_ty(),
                        inst: inst_ref,
                        idx: 1,  // 第二个返回值是内存令牌
                    };
                    // 定义变量及其对应的token
                    self.define_var(item.name.clone(), array_val, ty);
                    self.define_var(format!("{}_token", item.name), token_val, self.module.mem_token_ty());
                } else {
                    // 全局常量数组
                    // 解析初始化列表 -- 常量数组必须有初始化
                    let init_values = self.parse_array_init_to_global(ctx, item.init, &item.ty);
                    let init = if init_values.is_empty() {
                        // 对于空初始化列表，使用Zero而不是空List
                        ArrayInit::Zero
                    } else {
                        let vals_ref = self.module.ref_pool.intern_values(init_values);
                        ArrayInit::List { vals: vals_ref }
                    };
                    // 全局常量数组使用实际维度
                    let dims_vec: Vec<Option<u32>> = item.ty.dimensions.iter()
                        .map(|d| d.map(|v| v as u32))
                        .collect();
                    let dims_ref = self.module.ref_pool.type_dims.intern(&dims_vec);
                    let global = Global {
                        name: item.name.clone(),
                        ty,
                        dims: dims_ref,
                        init,
                        is_const: true,
                        span: None,
                    };
                    self.module.ref_pool.globals.insert(global);
                }
            }
        }
    }

    fn convert_function(&mut self, ctx: &AstContext, func_decl: &ast::FuncDecl) {
        let func_ref = self
            .find_function(&func_decl.name)
            .expect("Function not declared");
        self.set_current_function(func_ref);

        // 设置入口块
        let entry = self.current_function().entry;
        self.declare_block(entry); // 声明入口块
        self.set_current_block(entry);

        // 添加参数到符号表，处理 ptr/token 配对
        let mut param_idx = 0u32;
        for param in &func_decl.params {
            let param_ty = self.convert_type(&param.ty);
            let param_val = Value::FnParam {
                ty: param_ty,
                func: self.cur_func.unwrap(),
                idx: param_idx,
            };
            self.define_var(param.name.clone(), param_val, param_ty);
            
            // 更新参数索引
            param_idx += 1;
            
            // 如果是数组参数，需要同时定义对应的 token 参数
            if !param.ty.dimensions.is_empty() {
                let token_val = Value::FnParam {
                    ty: self.module.mem_token_ty(),
                    func: self.cur_func.unwrap(),
                    idx: param_idx,
                };
                self.define_var(format!("{}_token", param.name), token_val, self.module.mem_token_ty());
                param_idx += 1;  // token 参数占用一个位置
            }
        }

        // 转换函数体
        if let Some(body) = func_decl.body {
            self.visit_stmt(ctx, body);
        }

        // 确保有终结指令
        let cur_block = self.cur_block.unwrap();
        if !self.block_has_terminator(cur_block) {
            let ret_ty = self
                .current_function()
                .signature
                .returns
                .first()
                .copied()
                .unwrap_or(self.module.unit_t);
            let ret_val = if ret_ty == self.module.unit_ty() {
                None
            } else {
                // 函数返回值只有基本类型 Void/Int/Float
                Some(self.make_default_value(ret_ty))
            };
            self.create_return(ret_val);
        }

        // 函数处理后保存SSA构造信息
        self.save_function_ssa_info(func_ref);

        // 清理延迟定义的局部变量（未使用的变量）
        self.deferred_locals.clear();

        // 重置当前函数为None，确保后续的全局声明被正确处理 -- 易错
        self.cur_func = None;
    }

    fn block_has_terminator(&self, block: BasicBlockRef) -> bool {
        !matches!(
            self.module.ref_pool.basic_blocks[block].terminator,
            Terminator::Unreachable
        )
    }
}

//==============================================================================
// AST Visitor 实现
//==============================================================================

impl AstVisitor for AstToPSSABuilder {
    fn visit_comp_unit(&mut self, ctx: &AstContext, comp_unit_ref: ast::CompUnitRef) {
        self.walk_comp_unit(ctx, comp_unit_ref);
    }

    fn visit_decl(&mut self, ctx: &AstContext, decl_ref: ast::DeclRef) {
        if let Some(decl) = ctx.get_decl(decl_ref) {
            match &decl.kind {
                ast::DeclKind::Function(func_decl) => {
                    if func_decl.body.is_some() {
                        self.convert_function(ctx, func_decl);
                    }
                }
                ast::DeclKind::Const(const_decl) => {
                    self.convert_const_decl(ctx, const_decl);
                }
                ast::DeclKind::Var(var_decl) => {
                    self.convert_var_decl(ctx, var_decl);
                }
            }
        }
    }

    fn visit_stmt(&mut self, ctx: &AstContext, stmt_ref: ast::StmtRef) {
        if let Some(stmt) = ctx.get_stmt(stmt_ref) {
            match &stmt.kind {
                ast::StmtKind::Empty => {}

                ast::StmtKind::Expr(expr) => {
                    self.convert_expr(ctx, *expr);
                }

                ast::StmtKind::Assign { lval, rval } => {
                    self.convert_assign(ctx, *lval, *rval);
                }

                ast::StmtKind::Block(block) => {
                    // 变量遮蔽已在AST完全重命名, 词法Block作用域不会被考虑
                    for stmt in &block.stmts {
                        self.visit_stmt(ctx, *stmt);
                    }
                }

                ast::StmtKind::If {
                    cond,
                    then_stmt,
                    else_stmt,
                } => {
                    self.convert_if(ctx, *cond, *then_stmt, *else_stmt);
                }

                ast::StmtKind::While { cond, body } => {
                    self.convert_while(ctx, *cond, *body);
                }

                ast::StmtKind::Break => {
                    if let Some(&(_, break_target)) = self.loop_stack.last() {
                        let empty_args = self.module.ref_pool.intern_values(vec![]);
                        self.create_jump(break_target, empty_args);
                    } else {
                        self.add_error("Break outside loop".to_string());
                    }
                }

                ast::StmtKind::Continue => {
                    if let Some(&(continue_target, _)) = self.loop_stack.last() {
                        let empty_args = self.module.ref_pool.intern_values(vec![]);
                        self.create_jump(continue_target, empty_args);
                    } else {
                        self.add_error("Continue outside loop".to_string());
                    }
                }

                ast::StmtKind::Return(expr_opt) => {
                    let value = if let Some(expr) = expr_opt {
                        self.convert_expr(ctx, *expr).map(|(v, _)| v)
                    } else {
                        None
                    };
                    self.create_return(value);
                }

                ast::StmtKind::Decl(decl_ref) => {
                    self.visit_decl(ctx, *decl_ref);
                }
            }
        }
    }
}

/// AST => PSSA 入口函数
pub fn ast_to_pssa(
    ast_ctx: &AstContext,
    module_name: String,
    root: ast::CompUnitRef,
) -> Result<Module, String> {
    let builder = AstToPSSABuilder::new(module_name);
    builder.build(ast_ctx, root)
}
