//! 第一阶段 AST -> PSSA
//!
//! 具体设计如下:
//! - 该阶段仅仅简单一对一翻译，不进行SSA构造
//! - 创建基本块但不插入 BlockParam (Phi节点)
//! - 数组转换为 ArrayAlloc/Get/Put，但不进行Memory SSA分析
//! - 所有复杂SSA构造保留至第二阶段 PSSA → SSA

use super::ir::*;
use crate::parser::ast::{self, AstContext};
use crate::parser::ast_impl::AstVisitor;
use crate::prelude::*;
use std::collections::HashMap;

pub struct AstToPSSABuilder {
    /// 生成的模块
    pub module: Module,

    /// 局部符号表 -- 变量名 → (Value, TypeRef)
    /// 注意是具有作用域的符号表, 进入新函数就会清空
    local_symtab: HashMap<String, (Value, TypeRef)>,

    /// 全局符号表 -- 变量名 -> (Value, TypeRef)
    global_symtab: HashMap<String, (Value, TypeRef)>,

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
        let module = Module::new(module_name);
        Self {
            module,
            local_symtab: HashMap::new(),
            global_symtab: HashMap::new(),
            cur_func: None,
            cur_block: None,
            loop_stack: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// 核心构建
    pub fn build(mut self, ast_ctx: &AstContext, root: ast::CompUnitRef) -> Result<Module, String> {
        // 全局声明
        self.collect_globals(ast_ctx, root);

        // 访问编译单元
        self.visit_comp_unit(ast_ctx, root);

        if !self.errors.is_empty() {
            return Err(self.errors.join("\n"));
        }

        Ok(self.module)
    }

    //==============================================================================
    // 辅助函数
    //==============================================================================

    /// 添加错误
    fn add_error(&mut self, msg: String) {
        self.errors.push(msg);
    }

    /// 获取 & 设置当前块
    fn current_function(&self) -> &Function {
        let func_ref = self.cur_func.expect("No current function");
        &self.module.functions[func_ref]
    }

    fn current_function_mut(&mut self) -> &mut Function {
        let func_ref = self.cur_func.expect("No current function");
        &mut self.module.functions[func_ref]
    }

    fn set_current_function(&mut self, func: FunctionRef) {
        self.cur_func = Some(func)
    }

    fn unset_current_function(&mut self) {
        self.cur_func = None;
    }

    /// 获取 & 设置当前块
    // #[allow(dead_code)]
    fn current_block(&self) -> &BasicBlock {
        let block = self.cur_block.expect("No current block");
        self.current_function().get_block(block)
    }

    fn current_block_mut(&mut self) -> &mut BasicBlock {
        let block = self.cur_block.expect("No current block");
        self.current_function_mut().get_block_mut(block)
    }

    fn set_current_block(&mut self, block: BasicBlockRef) {
        self.cur_block = Some(block);
    }

    fn unset_current_block(&mut self) {
        self.cur_block = None;
    }

    /// 新的内存版本 -- 占位使用
    fn mem_placeholder(&mut self) -> ArrayMemRef {
        let mem = ArrayMem {
            version: 0,                             // 占位使用
            base_type: self.module.types.unit_ty(), // 占位
            dims: ArrayDims::new(vec![]),
            total_size: 0,
            access_pattern: AccessPattern::Unknown,
            location: MemoryLocation::Unknown,
        };
        self.current_function_mut().array_mems.insert(mem)
    }

    /// 查找函数
    fn find_function(&self, name: &str) -> Option<FunctionRef> {
        self.module
            .functions
            .find_str(name, |f: &Function| f.name.as_str())
    }

    //==============================================================================
    // 类型系统
    //==============================================================================

    /// 转换基本类型
    fn convert_base_type(&mut self, base_ty: ast::BaseType) -> TypeRef {
        match base_ty {
            ast::BaseType::Int => self.module.types.int32_ty(),
            ast::BaseType::Float => self.module.types.float32_ty(),
            ast::BaseType::Void => self.module.types.unit_ty(),
        }
    }

    /// 转换完整类型
    fn convert_type(&mut self, ty: &ast::Type) -> TypeRef {
        if ty.dimensions.is_empty() {
            self.convert_base_type(ty.base)
        } else {
            // 多维数组平铺为单层 ArrayPtr
            // 例如 int[2][3] 应该是 ArrayPtr { elem: int32, dims: [Some(2), Some(3)] }
            let elem_ty = self.convert_base_type(ty.base);
            let dims = ty.dimensions.iter().map(|d| d.map(|v| v as u32)).collect();
            self.module.types.arptr_ty(elem_ty, dims)
        }
    }

    /// 计算二元运算结果类型
    fn binary_result_type(&self, op: Op, lhs_ty: TypeRef, _rhs_ty: TypeRef) -> TypeRef {
        match op {
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge | Op::And | Op::Or => {
                self.module.types.bool_ty()
            }
            _ => lhs_ty, // 算术运算保持操作数类型
        }
    }

    //==============================================================================
    // 值系统 / 常量
    //==============================================================================

    /// 创建默认值
    fn make_default_value(&mut self, ty: TypeRef) -> Value {
        match self.module.types.get_ty(ty) {
            TypeData::Unit => Value::unit_val(),
            TypeData::Bool => Value::bool_val(false),
            TypeData::Int32 => Value::int32_val(0),
            TypeData::Float32 => Value::float32_val(0.0),
            TypeData::ArrayPtr { .. } => {
                panic!("Cannot create default value for array type")
            }
        }
    }

    /// 检查表达式是否为简单常量 -- 在 RISC-V 层面有性能收益
    fn is_simple_constant(&self, ctx: &AstContext, expr: ast::ExprRef) -> bool {
        if let Some(ast_expr) = ctx.get_expr(expr) {
            match &ast_expr.kind {
                // 字面量常量
                ast::ExprKind::Int(_) | ast::ExprKind::Float(_) => true,

                // 常量标识符（已在符号表中的标量常量）
                ast::ExprKind::Ident(name) => {
                    if let Some((val, _)) = self.local_symtab.get(name) {
                        matches!(val, Value::Const(_))
                    } else {
                        false
                    }
                }

                // 简单的常量表达式（如 1+2）
                ast::ExprKind::Binary { lhs, op: _, rhs } => {
                    self.is_simple_constant(ctx, *lhs) && self.is_simple_constant(ctx, *rhs)
                }

                ast::ExprKind::Unary { op: _, expr } => self.is_simple_constant(ctx, *expr),

                // 其他都是复杂表达式
                _ => false,
            }
        } else {
            false
        }
    }

    //==============================================================================
    // 符号信息
    //==============================================================================

    /// 获得符号信息
    fn symtab_get(&mut self, name: &String) -> Option<(Value, TypeRef)> {
        if let Some(&(value, ty)) = self.local_symtab.get(name) {
            // 局部作用域符号表
            Some((value, ty))
        } else if let Some(&(value, ty)) = self.global_symtab.get(name) {
            // 全局作用域符号表
            Some((value, ty))
        } else {
            self.add_error(format!("Undefined variable: {}", name));
            None
        }
    }

    /// 带有判断是否是全局符号
    fn symtab_check_global(&mut self, name: &String) -> Option<(Value, TypeRef, bool)> {
        if let Some(&(value, ty)) = self.local_symtab.get(name) {
            // 局部作用域符号表
            Some((value, ty, false))
        } else if let Some(&(value, ty)) = self.global_symtab.get(name) {
            // 全局作用域符号表
            Some((value, ty, true))
        } else {
            self.add_error(format!("Undefined variable: {}", name));
            None
        }
    }

    /// 插入符号到正确的符号表：根据 cur_func 判断是否在函数内
    fn symtab_insert(&mut self, name: String, value: Value, ty: TypeRef) {
        if self.cur_func.is_some() {
            // 在函数内，插入到局部符号表
            self.local_symtab.insert(name, (value, ty));
        } else {
            // 在全局作用域，插入到全局符号表
            self.global_symtab.insert(name, (value, ty));
        }
    }

    /// 收集全局符号 -- 第一遍扫描
    fn collect_globals(&mut self, ast_ctx: &AstContext, root: ast::CompUnitRef) {
        if let Some(comp_unit) = ast_ctx.get_comp_unit(root) {
            for decl_ref in &comp_unit.items {
                if let Some(decl) = ast_ctx.get_decl(*decl_ref) {
                    match &decl.kind {
                        ast::DeclKind::Function(func_decl) => {
                            self.declare_function(func_decl);
                        }
                        ast::DeclKind::Const(_const_decl) => {
                            // 全局常量将在第二遍处理
                        }
                        ast::DeclKind::Var(_var_decl) => {
                            // 全局变量将在第二遍处理
                        }
                    }
                }
            }
        }
    }

    /// 声明函数 -- 第一遍扫描
    fn declare_function(&mut self, func_decl: &ast::FuncDecl) {
        let ret_ty = self.convert_base_type(func_decl.return_type);
        let mut param_types = Vec::new();

        for param in &func_decl.params {
            let ty = self.convert_type(&param.ty);
            param_types.push(ty);
        }

        let signature = FunctionSignature {
            params: param_types,
            ret: ret_ty,
        };

        let func = Function::new(func_decl.name.clone(), signature, &self.module.types);
        let func_ref = self.module.functions.insert(func);

        if func_decl.name == "main" {
            self.module.entry = Some(func_ref);
        }
    }

    //==============================================================================
    // 数组处理辅助函数
    //==============================================================================

    /// 计算数组的总元素个数
    fn calculate_array_size(&self, array_ty: TypeRef) -> usize {
        match self.module.types.get_ty(array_ty) {
            TypeData::ArrayPtr { dims, .. } => dims
                .iter()
                .fold(1, |acc, dim| acc * dim.unwrap_or(1) as usize),
            _ => 1,
        }
    }

    /// 获取数组的元素类型
    fn get_array_elem_type(&self, array_ty: TypeRef) -> TypeRef {
        match self.module.types.get_ty(array_ty) {
            TypeData::ArrayPtr { elem, .. } => *elem,
            _ => array_ty,
        }
    }

    /// 收集数组访问的所有索引
    /// 返回: (最内层数组表达式, 索引列表)
    fn collect_array_indices(
        &self,
        ctx: &AstContext,
        array_expr: ast::ExprRef,
        index_expr: ast::ExprRef,
    ) -> Option<(ast::ExprRef, Vec<ast::ExprRef>)> {
        // 检查 array_expr 是否也是一个 Index 表达式
        if let Some(expr) = ctx.get_expr(array_expr) {
            if let ast::ExprKind::Index {
                array: inner_array,
                index: inner_index,
            } = &expr.kind
            {
                // 递归收集内层索引
                let (base, mut indices) =
                    self.collect_array_indices(ctx, *inner_array, *inner_index)?;
                // 添加当前索引
                indices.push(index_expr);
                return Some((base, indices));
            }
        }

        // 这是最内层的数组，返回它和当前索引
        Some((array_expr, vec![index_expr]))
    }

    /// 按照数组结构处理初始化列表
    fn process_init_list_with_structure(
        &mut self,
        ctx: &AstContext,
        exprs: &[ast::ExprRef],
        dims: &[Option<u32>],
        linear_pos: &mut usize,
        const_values: &mut Vec<(usize, Value)>,
        complex_exprs: &mut Vec<(usize, ast::ExprRef)>,
    ) {
        if dims.is_empty() {
            return;
        }

        // 计算子数组的大小
        let sub_size = if dims.len() > 1 {
            dims[1..]
                .iter()
                .fold(1, |acc, d| acc * d.unwrap_or(1) as usize)
        } else {
            1
        };

        let mut i = 0;
        while i < exprs.len() {
            if let Some(ast_expr) = ctx.get_expr(exprs[i]) {
                match &ast_expr.kind {
                    ast::ExprKind::InitList(_) => {
                        // 子初始化列表，处理一个完整的子数组
                        // 调整到下一个子数组的边界
                        let current_subarray = *linear_pos / sub_size;
                        let start_pos = current_subarray * sub_size;
                        *linear_pos = start_pos;

                        self.analyze_init_list_recursive(
                            ctx,
                            exprs[i],
                            &dims[1..],
                            linear_pos,
                            const_values,
                            complex_exprs,
                        );

                        // 移动到下一个子数组
                        *linear_pos = (current_subarray + 1) * sub_size;
                        i += 1;
                    }
                    _ => {
                        // 标量元素，继续填充当前子数组
                        if self.is_simple_constant(ctx, exprs[i]) {
                            if let Some((val, _)) = self.convert_expr(ctx, exprs[i]) {
                                const_values.push((*linear_pos, val));
                            }
                        } else {
                            complex_exprs.push((*linear_pos, exprs[i]));
                        }

                        *linear_pos += 1;
                        i += 1;
                    }
                }
            } else {
                i += 1;
            }
        }
    }

    /// 将线性索引转换为多维数组索引
    fn linearize_array_index(&mut self, linear_index: usize, dims: &[Option<u32>]) -> Vec<Value> {
        let mut indices = Vec::new();
        let mut remaining = linear_index;

        for i in 0..dims.len() {
            let dim_size = dims[i].unwrap_or(1) as usize;
            if i == dims.len() - 1 {
                // 最后一个维度
                indices.push(Value::int32_val(remaining as i32));
            } else {
                // 计算后续维度的总大小
                let stride: usize = dims[i + 1..]
                    .iter()
                    .map(|d| d.unwrap_or(1) as usize)
                    .product();
                let index = remaining / stride;
                indices.push(Value::int32_val(index as i32));
                remaining %= stride;
            }
        }

        indices
    }

    /// 分析初始化列表，区分常量和复杂表达式
    /// 返回：(常量值列表, 复杂表达式列表)
    fn analyze_init_list(
        &mut self,
        ctx: &AstContext,
        expr: ast::ExprRef,
        array_ty: TypeRef,
    ) -> (Vec<(usize, Value)>, Vec<(usize, ast::ExprRef)>) {
        let mut const_values = Vec::new();
        let mut complex_exprs = Vec::new();

        // 获取数组维度信息
        let dims = match self.module.types.get_ty(array_ty) {
            TypeData::ArrayPtr { dims, .. } => dims.clone(),
            _ => vec![None],
        };

        let mut linear_pos = 0;
        self.analyze_init_list_recursive(
            ctx,
            expr,
            &dims,
            &mut linear_pos,
            &mut const_values,
            &mut complex_exprs,
        );

        (const_values, complex_exprs)
    }

    /// 递归分析初始化列表
    /// 正确处理 C 语言的初始化列表语义
    fn analyze_init_list_recursive(
        &mut self,
        ctx: &AstContext,
        expr: ast::ExprRef,
        dims: &[Option<u32>],
        linear_pos: &mut usize,
        const_values: &mut Vec<(usize, Value)>,
        complex_exprs: &mut Vec<(usize, ast::ExprRef)>,
    ) {
        if let Some(ast_expr) = ctx.get_expr(expr) {
            match &ast_expr.kind {
                ast::ExprKind::InitList(exprs) => {
                    // 初始化列表需要按照数组的结构进行处理
                    self.process_init_list_with_structure(
                        ctx,
                        exprs,
                        dims,
                        linear_pos,
                        const_values,
                        complex_exprs,
                    );
                }
                _ => {
                    // 单个标量元素
                    if self.is_simple_constant(ctx, expr) {
                        if let Some((val, _)) = self.convert_expr(ctx, expr) {
                            const_values.push((*linear_pos, val));
                        }
                    } else {
                        // 复杂表达式，需要后续赋值
                        complex_exprs.push((*linear_pos, expr));
                    }

                    // 移动到下一个位置
                    *linear_pos += 1;
                }
            }
        }
    }

    //==============================================================================
    // 节点创建
    //==============================================================================

    /// 创建 & 推送指令
    pub fn create_push_inst(
        &mut self,
        inst: Instruction,
        ty: TypeRef,
        span: Option<Span>,
    ) -> Value {
        let block = self.cur_block.expect("No current block");
        let func = self.current_function_mut();
        let inst_ref = func.insts.create_inst(inst, ty, span);
        func.blocks[block].push_inst(inst_ref);
        Value::Inst(inst_ref)
    }

    /// 创建新基本块
    fn create_block(&mut self) -> BasicBlockRef {
        self.current_function_mut().create_block()
    }

    /// 创建二元运算
    fn create_binary(&mut self, op: Op, lhs: Value, rhs: Value, ty: TypeRef) -> Value {
        let inst = Instruction::Binary { op, lhs, rhs };
        self.create_push_inst(inst, ty, None)
    }

    /// 创建全局符号
    fn create_global(
        &mut self,
        name: String,
        ty: TypeRef,
        init: GlobalInit,
        is_const: bool,
    ) -> Value {
        let global = Global {
            name,
            ty,
            init,
            is_const,
            span: None,
        };
        Value::GlobalSymbol(self.module.globals.insert(global))
    }

    /// 创建全局变量读取指令
    fn create_global_get(&mut self, mem: Value, global: Value, ty: TypeRef) -> Value {
        let inst = Instruction::GlobalGet { mem, global };
        self.create_push_inst(inst, ty, None)
    }

    /// 创建全局变量写入指令
    fn create_global_set(&mut self, mem: Value, global: Value, value: Value) -> Value {
        let inst = Instruction::GlobalSet { mem, global, value };
        let unit_ty = self.module.types.unit_ty();
        self.create_push_inst(inst, unit_ty, None)
    }

    /// 创建数组分配
    fn create_array_alloc(
        &mut self,
        mem: Value,
        desc: ArrayDesc,
        init: ArrayInit,
        ty: TypeRef,
    ) -> Value {
        let inst = Instruction::ArrayAlloc { mem, desc, init };
        self.create_push_inst(inst, ty, None)
    }

    /// 创建数组读取
    fn create_array_get(
        &mut self,
        mem: Value,
        ptr: Value,
        indices: Vec<Value>,
        elem_ty: TypeRef,
    ) -> Value {
        let inst = Instruction::ArrayGet { mem, ptr, indices };
        self.create_push_inst(inst, elem_ty, None)
    }

    /// 创建数组更新
    fn create_array_put(
        &mut self,
        mem: Value,
        ptr: Value,
        indices: Vec<Value>,
        value: Value,
        result_ty: TypeRef,
    ) -> Value {
        let inst = Instruction::ArrayPut {
            mem,
            ptr,
            indices,
            value,
        };
        self.create_push_inst(inst, result_ty, None)
    }

    /// 创建跳转
    fn create_jump(&mut self, target: BasicBlockRef, args: Vec<Value>) {
        self.current_block_mut()
            .set_terminator(Terminator::Jump { target, args });
    }

    /// 创建条件分支
    fn create_branch(
        &mut self,
        cond: Value,
        then_target: BasicBlockRef,
        then_args: Vec<Value>,
        else_target: BasicBlockRef,
        else_args: Vec<Value>,
    ) {
        self.current_block_mut().set_terminator(Terminator::Branch {
            cond,
            then_target,
            then_args,
            else_target,
            else_args,
        });
    }

    /// 创建返回
    fn create_return(&mut self, value: Option<Value>) {
        self.current_block_mut()
            .set_terminator(Terminator::Return { value });
    }
}

//==============================================================================
// 节点转换
//==============================================================================

impl AstToPSSABuilder {
    /// 转换二元运算符
    fn convert_binary_op(&self, op: ast::BinOp, lhs_ty: TypeRef) -> Op {
        let is_float = self.module.types.is_float32(lhs_ty);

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

    /// 转换表达式
    fn convert_expr(
        &mut self,
        ast_ctx: &AstContext,
        expr_ref: ast::ExprRef,
    ) -> Option<(Value, TypeRef)> {
        let expr = ast_ctx.get_expr(expr_ref)?;

        match &expr.kind {
            ast::ExprKind::Int(val) => {
                let const_val = ConstValue::Int32(*val);
                let ty = self.module.types.int32_ty();
                Some((Value::Const(const_val), ty))
            }

            ast::ExprKind::Float(val) => {
                let const_val = ConstValue::Float32(*val);
                let ty = self.module.types.float32_ty();
                Some((Value::Const(const_val), ty))
            }

            ast::ExprKind::Ident(name) => {
                match self.symtab_check_global(name) {
                    Some((value, ty, is_global)) if is_global => {
                        // 全局变量：生成 GlobalGet 指令
                        let mem_ref = self.mem_placeholder();
                        let mem_val = Value::GlobalMem(mem_ref);
                        let result = self.create_global_get(mem_val, value, ty);
                        Some((result, ty))
                    }
                    Some((value, ty, _)) => {
                        // 局部变量：直接返回值
                        Some((value, ty))
                    }
                    None => None, // 已经添加过错误
                }
            }

            ast::ExprKind::Binary { lhs, op, rhs } => {
                let (lhs_val, lhs_ty) = self.convert_expr(ast_ctx, *lhs)?;
                let (rhs_val, rhs_ty) = self.convert_expr(ast_ctx, *rhs)?;

                let binary_op = self.convert_binary_op(*op, lhs_ty);
                let result_ty = self.binary_result_type(binary_op, lhs_ty, rhs_ty);

                let result = self.create_binary(binary_op, lhs_val, rhs_val, result_ty);
                Some((result, result_ty))
            }

            ast::ExprKind::Unary { op, expr } => {
                let ret @ (val, ty) = self.convert_expr(ast_ctx, *expr)?;
                let is_float = self.module.types.is_float32(ty);
                match op {
                    ast::UnaryOp::Plus => {
                        // UnaryOp::Plus 不做任何操作
                        Some(ret)
                    }
                    ast::UnaryOp::Minus if is_float => {
                        // UnaryOp::FNeg
                        let zero = Value::float32_val(0.0);
                        let result = self.create_binary(Op::FSub, zero, val, ty);
                        Some((result, ty))
                    }
                    ast::UnaryOp::Minus => {
                        //UnaryOp::INeg
                        let zero = Value::int32_val(0);
                        let result = self.create_binary(Op::ISub, zero, val, ty);
                        Some((result, ty))
                    }
                    ast::UnaryOp::Not => {
                        let false_val = Value::bool_val(false);
                        let bool_ty = self.module.types.bool_ty();
                        let result = self.create_binary(Op::Eq, val, false_val, bool_ty);
                        Some((result, bool_ty))
                    }
                }
            }

            ast::ExprKind::Call { func, args } => {
                // 查找函数
                let func_ref = self.find_function(func)?;
                let result_ty = self.module.functions[func_ref].signature.ret;

                // 转换参数
                let mut arg_vals = Vec::new();
                for arg in args {
                    let (val, _) = self.convert_expr(ast_ctx, *arg)?;
                    arg_vals.push(val);
                }

                // 创建调用指令
                let inst = Instruction::Call {
                    func: func_ref,
                    args: arg_vals,
                };
                let result = self.create_push_inst(inst, result_ty, None);
                Some((result, result_ty))
            }

            ast::ExprKind::Index { array, index } => {
                // 处理数组访问
                // 对于多维数组 a[i][j]，AST 结构是 Index{Index{a, i}, j}
                // 需要收集所有索引并一次性传递给 array.get

                // 递归收集所有索引和最内层的数组
                let (base_array, indices) = self.collect_array_indices(ast_ctx, *array, *index)?;

                // 获取数组的值和类型
                let (array_val, array_ty) = self.convert_expr(ast_ctx, base_array)?;

                // 检查数组类型
                match self.module.types.get_ty(array_ty) {
                    TypeData::ArrayPtr { elem, dims } => {
                        // 检查索引数量是否匹配
                        if indices.len() > dims.len() {
                            self.add_error(format!(
                                "Too many indices: array has {} dimensions but {} indices provided",
                                dims.len(),
                                indices.len()
                            ));
                            return None;
                        }

                        // 计算结果类型
                        let elem_ty = if indices.len() == dims.len() {
                            // 完全索引，返回元素类型
                            *elem
                        } else {
                            // 部分索引，返回子数组
                            panic!("Partial array access not supported yet");
                            // let remaining_dims = dims[indices.len()..].to_vec();
                            // self.module.types.arptr_ty(*elem, remaining_dims)
                        };

                        // 转换所有索引
                        let mut index_values = Vec::new();
                        for idx_expr in indices {
                            let (idx_val, _) = self.convert_expr(ast_ctx, idx_expr)?;
                            index_values.push(idx_val);
                        }

                        // 创建数组访问指令
                        let mem_ref = self.mem_placeholder();
                        let mem = Value::ArrayMem(mem_ref);
                        let result = self.create_array_get(mem, array_val, index_values, elem_ty);
                        Some((result, elem_ty))
                    }
                    _ => {
                        self.add_error(format!(
                            "Invalid array access: expected array type, got {:?}",
                            array_ty
                        ));
                        None
                    }
                }
            }

            ast::ExprKind::InitList(exprs) => {
                // 初始化列表只在数组初始化时使用，这里不应该出现
                // 但为了完整性，我们还是处理一下
                // 返回第一个元素的值和类型（如果有的话）
                if let Some(first_expr) = exprs.first() {
                    self.convert_expr(ast_ctx, *first_expr)
                } else {
                    // 空的初始化列表，返回默认值
                    let int32_ty = self.module.types.int32_ty();
                    Some((Value::int32_val(0), int32_ty))
                }
            }

            ast::ExprKind::Paren(inner) => self.convert_expr(ast_ctx, *inner),
        }
    }

    /// 转换函数定义
    fn convert_function(&mut self, ctx: &AstContext, func_decl: &ast::FuncDecl) {
        // 查找已声明的函数
        let func_ref = self
            .find_function(&func_decl.name)
            .expect("Function not declared");
        self.set_current_function(func_ref);

        // 清空符号表 -- 新作用域
        self.local_symtab.clear();

        // 设置入口块
        let entry = self.current_function().entry;
        self.set_current_block(entry);

        // 添加参数到符号表
        for (idx, param) in func_decl.params.iter().enumerate() {
            let param_val = Value::FnParam(idx as u32);
            let param_ty = self.convert_type(&param.ty);
            self.symtab_insert(param.name.clone(), param_val, param_ty);
        }

        // 转换函数体
        if let Some(body) = func_decl.body {
            self.visit_stmt(ctx, body);
        }

        // 确保有终结指令
        let cur_block = self.cur_block.unwrap();
        let need_return = {
            let func = self.current_function();
            matches!(func.blocks[cur_block].terminator, Terminator::Unreachable)
        };

        if need_return {
            let ret_ty = self.current_function().signature.ret;
            let ret_val = if ret_ty == self.module.types.unit_ty() {
                None
            } else {
                Some(self.make_default_value(ret_ty))
            };
            self.current_function_mut().blocks[cur_block]
                .set_terminator(Terminator::Return { value: ret_val });
        }

        self.unset_current_function();
        self.unset_current_block();
    }

    /// 转换常量声明
    fn convert_const_decl(&mut self, ctx: &AstContext, const_decl: &ast::ConstDecl) {
        for item in &const_decl.items {
            let ty = self.convert_type(&item.ty);

            if item.ty.dimensions.is_empty() {
                // 标量常量
                if let Some((val, _)) = self.convert_expr(ctx, item.init) {
                    self.symtab_insert(item.name.clone(), val, ty);
                }
            } else {
                // 常量数组 -- 像普通数组一样处理, 而不是
                let mem_ref = self.mem_placeholder();
                let mem = Value::ArrayMem(mem_ref);

                let desc = ArrayDesc {
                    elem: self.convert_base_type(item.ty.base),
                    dims: item
                        .ty
                        .dimensions
                        .iter()
                        .map(|d| d.map(|v| v as u32))
                        .collect(),
                    is_param: false,
                };

                let (init, complex_exprs) = self.convert_array_init(ctx, item.init, ty);

                let array_val = self.create_array_alloc(mem, desc.clone(), init, ty);
                self.symtab_insert(item.name.clone(), array_val, ty);

                // 处理复杂表达式，生成赋值指令
                for (index, expr) in complex_exprs {
                    if let Some((val, _)) = self.convert_expr(ctx, expr) {
                        let indices = self.linearize_array_index(index, &desc.dims);
                        let mem_ref = self.mem_placeholder();
                        let mem = Value::ArrayMem(mem_ref);
                        let new_array = self.create_array_put(mem, array_val, indices, val, ty);
                        self.symtab_insert(item.name.clone(), new_array, ty);
                    }
                }
            }
        }
    }

    /// 将初始化表达式转换为数组初始化
    /// 返回：(ArrayInit, 需要后续赋值的复杂表达式列表)
    fn convert_array_init(
        &mut self,
        ctx: &AstContext,
        init_expr: ast::ExprRef,
        array_ty: TypeRef,
    ) -> (ArrayInit, Vec<(usize, ast::ExprRef)>) {
        // 计算数组的总元素个数
        let total_size = self.calculate_array_size(array_ty);
        let elem_ty = self.get_array_elem_type(array_ty);

        // 分析初始化列表，区分常量和复杂表达式
        let (const_values, complex_exprs) = self.analyze_init_list(ctx, init_expr, array_ty);

        // 创建初始化值数组
        let mut init_values = vec![self.make_default_value(elem_ty); total_size];

        // 填入常量值
        for (index, value) in const_values {
            if index < total_size {
                init_values[index] = value;
            }
        }

        // 检查是否全部为零值
        let all_zero = init_values.iter().all(|v| {
            matches!(v, Value::Const(const_val) if {
                const_val.is_zero()
            })
        });

        let array_init = if all_zero {
            ArrayInit::Zero
        } else {
            ArrayInit::List(init_values)
        };

        (array_init, complex_exprs)
    }

    /// 转换变量声明
    fn convert_var_decl(&mut self, ctx: &AstContext, var_decl: &ast::VarDecl) {
        for item in &var_decl.items {
            let ty = self.convert_type(&item.ty);

            if item.ty.dimensions.is_empty() {
                // 标量变量
                if self.cur_func.is_none() {
                    // 全局标量变量：创建全局符号
                    let init = if let Some(init_expr) = item.init {
                        if let Some((init_val, _)) = self.convert_expr(ctx, init_expr) {
                            if let Value::Const(const_val) = init_val {
                                GlobalInit::Const(const_val)
                            } else {
                                GlobalInit::Zero
                            }
                        } else {
                            GlobalInit::Zero
                        }
                    } else {
                        GlobalInit::Zero
                    };

                    let global_ref = self.create_global(item.name.clone(), ty, init, false);
                    self.symtab_insert(item.name.clone(), global_ref, ty);
                } else {
                    // 局部标量变量：保持原有逻辑（虚拟寄存器）
                    let val = if let Some(init_expr) = item.init {
                        self.convert_expr(ctx, init_expr)
                            .map(|(v, _)| v)
                            .unwrap_or_else(|| self.make_default_value(ty))
                    } else {
                        self.make_default_value(ty)
                    };
                    self.symtab_insert(item.name.clone(), val, ty);
                }
            } else {
                // 数组变量
                let mem_ref = self.mem_placeholder();
                let mem = Value::ArrayMem(mem_ref);

                let desc = ArrayDesc {
                    elem: self.convert_base_type(item.ty.base),
                    dims: item
                        .ty
                        .dimensions
                        .iter()
                        .map(|d| d.map(|v| v as u32))
                        .collect(),
                    is_param: false,
                };

                let (init, complex_exprs) = if let Some(init_expr) = item.init {
                    self.convert_array_init(ctx, init_expr, ty)
                } else {
                    (ArrayInit::Undef, Vec::new())
                };

                let array_val = self.create_array_alloc(mem, desc.clone(), init, ty);
                self.symtab_insert(item.name.clone(), array_val, ty);

                // 处理复杂表达式，生成赋值指令
                for (index, expr) in complex_exprs {
                    if let Some((val, _)) = self.convert_expr(ctx, expr) {
                        let indices = self.linearize_array_index(index, &desc.dims);
                        let mem_ref = self.mem_placeholder();
                        let mem_val = Value::ArrayMem(mem_ref);
                        let new_array = self.create_array_put(mem_val, array_val, indices, val, ty);
                        self.symtab_insert(item.name.clone(), new_array, ty);
                    }
                }
            }
        }
    }

    /// 转换赋值语句
    fn convert_assign(&mut self, ctx: &AstContext, lval: ast::ExprRef, rval: ast::ExprRef) {
        let lval_expr = ctx.get_expr(lval).unwrap();
        let (rval_val, _) = self.convert_expr(ctx, rval).unwrap();

        match &lval_expr.kind {
            ast::ExprKind::Ident(name) => {
                match self.symtab_check_global(name) {
                    Some((global, ty, is_global)) if is_global => {
                        // 全局变量：生成 GlobalGet 指令
                        let mem_ref = self.mem_placeholder();
                        let mem_val = Value::GlobalMem(mem_ref);
                        self.create_global_set(mem_val, global, rval_val);
                    }
                    Some((_, ty, _)) => {
                        // 局部变量：直接更新符号表
                        self.symtab_insert(name.clone(), rval_val, ty);
                    }
                    _ => {}
                }
                // // 简单变量赋值
                // if let Some((value, ty)) = self.symtab_get(name) {
                //     // 检查是否为全局变量
                //     if let Value::Global(global_ref) = value {
                //         // 全局变量：生成 GlobalSet 指令
                //         self.create_global_set(global_ref, rval_val);
                //     } else {
                //         // 局部变量：直接更新符号表
                //         self.symtab_insert(name.clone(), rval_val, ty);
                //     }
                // }
            }
            ast::ExprKind::Index { array, index } => {
                // 数组元素赋值
                let (array_val, array_ty) = self.convert_expr(ctx, *array).unwrap();
                let (index_val, _) = self.convert_expr(ctx, *index).unwrap();

                let mem_ref = self.mem_placeholder();
                let mem_val = Value::ArrayMem(mem_ref);

                let new_array =
                    self.create_array_put(mem_val, array_val, vec![index_val], rval_val, array_ty);

                // 更新符号表中的数组引用
                if let ast::ExprKind::Ident(name) = &ctx.get_expr(*array).unwrap().kind {
                    self.symtab_insert(name.clone(), new_array, array_ty);
                }
            }
            _ => {
                self.add_error("Invalid lvalue".to_string());
            }
        }
    }

    /// 转换if语句
    fn convert_if(
        &mut self,
        ctx: &AstContext,
        cond: ast::ExprRef,
        then_stmt: ast::StmtRef,
        else_stmt: Option<ast::StmtRef>,
    ) {
        let (cond_val, _) = self.convert_expr(ctx, cond).unwrap();

        let then_block = self.create_block();
        let else_block = self.create_block();
        let merge_block = self.create_block();

        // 条件分支
        self.create_branch(cond_val, then_block, vec![], else_block, vec![]);

        // then分支
        self.set_current_block(then_block);
        self.visit_stmt(ctx, then_stmt);
        if !self.block_has_terminator(then_block) {
            self.create_jump(merge_block, vec![]);
        }

        // else分支
        self.set_current_block(else_block);
        if let Some(else_stmt) = else_stmt {
            self.visit_stmt(ctx, else_stmt);
        }
        if !self.block_has_terminator(else_block) {
            self.create_jump(merge_block, vec![]);
        }

        // 合并块
        self.set_current_block(merge_block);
    }

    /// 转换while循环
    fn convert_while(&mut self, ctx: &AstContext, cond: ast::ExprRef, body: ast::StmtRef) {
        let cond_block = self.create_block();
        let body_block = self.create_block();
        let exit_block = self.create_block();

        // 跳转到条件块
        self.create_jump(cond_block, vec![]);

        // 条件判断
        self.set_current_block(cond_block);
        let (cond_val, _) = self.convert_expr(ctx, cond).unwrap();
        self.create_branch(cond_val, body_block, vec![], exit_block, vec![]);

        // 循环体
        self.loop_stack.push((cond_block, exit_block));
        self.set_current_block(body_block);
        self.visit_stmt(ctx, body);
        if !self.block_has_terminator(body_block) {
            self.create_jump(cond_block, vec![]);
        }
        self.loop_stack.pop();

        // 退出块
        self.set_current_block(exit_block);
    }

    /// 检查基本块是否有终结指令
    fn block_has_terminator(&mut self, block: BasicBlockRef) -> bool {
        let func = self.current_function();
        !matches!(func.blocks[block].terminator, Terminator::Unreachable)
    }
}

//==============================================================================
// AST Visitor 实现
//==============================================================================

// 这不是标准的Visitor, 绕过了 walk_* 方法，直接在 visit_* 中进行了遍历
// 是由于需要在遍历过程中维护复杂的状态的权衡设计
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
                        self.create_jump(break_target, vec![]);
                    } else {
                        self.add_error("Break outside loop".to_string());
                    }
                }

                ast::StmtKind::Continue => {
                    if let Some(&(continue_target, _)) = self.loop_stack.last() {
                        self.create_jump(continue_target, vec![]);
                    } else {
                        self.add_error("Continue outside loop".to_string());
                    }
                }

                ast::StmtKind::Return(expr_opt) => {
                    let value = expr_opt.and_then(|e| self.convert_expr(ctx, e).map(|(v, _)| v));
                    self.create_return(value);
                }

                ast::StmtKind::Decl(decl_ref) => {
                    self.visit_decl(ctx, *decl_ref);
                }
            }
        }
    }
}

/// 转换AST到PSSA
pub fn ast_to_pssa(
    ast_ctx: &AstContext,
    module_name: String,
    root: ast::CompUnitRef,
) -> Result<Module, String> {
    let builder = AstToPSSABuilder::new(module_name);
    builder.build(ast_ctx, root)
}
