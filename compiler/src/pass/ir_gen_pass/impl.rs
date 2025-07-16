use super::{
    builder::FunctionBuilder,
    const_eval::ConstEvaluator,
    symbol_table::{Symbol, SymbolKind, SymbolTable},
};
use crate::{
    parser::ast,
    prelude::*,
    ssa::ir::{self as ssa, Function, TypeData},
    utils::refmap::{FnRef, TypeRef},
};
use std::io::Write;

/// SSAGenPass 负责将 AST 转换为 SSA IR。
///
/// 这个过程主要分为两个阶段：
/// 1. **声明阶段**: 遍历所有全局声明，为函数创建符号和类型签名。
///    这确保了在处理任何函数体之前，所有全局实体的签名都是已知的，从而可以正确处理前向引用。
/// 2. **定义阶段**: 再次遍历全局声明，这次专注于构建每个函数的函数体和计算全局常量的值。
///    它使用一个 `FunctionBuilder` 实例来处理每个函数的具体实现，并使用 `ConstEvaluator` 来处理常量。
#[derive(derive_new::new, Debug)]
pub struct SSAGenPass;

/// 用于描述内建函数参数类型的辅助枚举。
enum BuiltinParamType {
    Int,
    IntPtr,
}

impl SSAGenPass {
    /// 此方法处理一个 AST 函数声明，在 SSA 上下文中创建相应的 `Function` 对象和
    /// `TypeData::Function` 类型，并将一个代表此函数的符号添加到全局符号表中。
    ///
    /// - **符号注册**: 将函数注册到符号表中，使其可以被其他函数调用。
    fn declare_function(
        &self,
        ssa_ctx: &mut ssa::SSAContext,
        ast_ctx: &ast::AstContext, 
        global_symbols: &mut SymbolTable,
        func_decl: &ast::FuncDecl,
    ) -> CEResult<()> {
        // 1. 转换参数类型，处理数组到指针的退化
        let mut param_ssa_types = Vec::new();
        for param in &func_decl.params {
            let param_ty_ref = if !param.ty.dimensions.is_empty() {
                // 数组参数退化为指向其基类型的指针
                let base_ty = self.convert_base_type(ssa_ctx, param.ty.base)?;
                ssa_ctx.get_pointer_type(base_ty)
            } else {
                self.convert_ast_type(ssa_ctx, ast_ctx, global_symbols, &param.ty)?
            };
            param_ssa_types.push(param_ty_ref);
        }

        // 2. 转换返回类型
        let ret_ty_ref = self.convert_base_type(ssa_ctx, func_decl.return_type)?;

        // 3. 创建函数类型
        let func_type_data = ssa::TypeData::Function {
            params: param_ssa_types,
            ret: ret_ty_ref,
            kind: ssa::FunctionKind::DirectFn,
        };
        let func_ty_ref = ssa_ctx.types.insert(func_type_data);

        // 4. 创建函数对象
        let func = ssa::Function::new(func_decl.name.clone(), func_ty_ref);
        let func_ref = ssa_ctx.functions.insert(func);
        // 回填正确的ID
        ssa_ctx.functions[func_ref].id = func_ref;

        // 5. 在全局符号表中定义函数符号
        let symbol = Symbol {
            name: func_decl.name.clone(),
            kind: SymbolKind::Function,
            value: ssa::Value::Function(func_ref),
            ty: func_ty_ref,
            ast_ty: ast::Type::new(func_decl.return_type, vec![]), // 简化AST类型表示
            is_mutable: false,
            alloc_inst: None,
            scope_depth: 0,
            is_address_taken: false,
            use_count: 0,
        };
        global_symbols.define(symbol);

        Ok(())
    }

    /// 预先声明所有 SysY 的内建库函数。
    /// 这确保了在编译用户代码时，对这些函数的调用可以被正确解析。
    fn declare_builtin_functions(
        &self,
        ssa_ctx: &mut ssa::SSAContext,
        global_symbols: &mut SymbolTable,
    ) -> CEResult<()> {
        // 定义内建函数的抽象签名: (名称, [参数类型], 返回类型是否为int)
        let builtins = vec![
            ("getint", vec![], true),
            ("getch", vec![], true),
            ("getarray", vec![BuiltinParamType::IntPtr], true),
            ("putint", vec![BuiltinParamType::Int], false),
            ("putch", vec![BuiltinParamType::Int], false),
            (
                "putarray",
                vec![BuiltinParamType::Int, BuiltinParamType::IntPtr],
                false,
            ),
            ("starttime", vec![], false),
            ("stoptime", vec![], false),
        ];

        for (name, params_sig, ret_is_int) in builtins {
            // 将抽象签名解析为具体的 SSA 类型引用
            let mut param_ssa_types = Vec::new();
            for p_sig in params_sig {
                let ty = match p_sig {
                    BuiltinParamType::Int => ssa_ctx.int32_ty,
                    BuiltinParamType::IntPtr => ssa_ctx.get_pointer_type(ssa_ctx.int32_ty),
                };
                param_ssa_types.push(ty);
            }
            let ret_ty_ref = if ret_is_int {
                ssa_ctx.int32_ty
            } else {
                ssa_ctx.unit_ty
            };

            // 创建函数类型
            let func_type_data = ssa::TypeData::Function {
                params: param_ssa_types,
                ret: ret_ty_ref,
                kind: ssa::FunctionKind::DirectFn,
            };
            let func_ty_ref = ssa_ctx.types.insert(func_type_data);

            // 创建函数对象 (这些函数没有IR级别的函数体)
            let func = ssa::Function::new(name.to_string(), func_ty_ref);
            let func_ref = ssa_ctx.functions.insert(func);
            ssa_ctx.functions[func_ref].id = func_ref;

            // 在全局符号表中定义函数符号
            let symbol = Symbol {
                name: name.to_string(),
                kind: SymbolKind::Function,
                value: ssa::Value::Function(func_ref),
                ty: func_ty_ref,
                ast_ty: ast::Type::new(ast::BaseType::Void, vec![]), // 虚拟AST类型
                is_mutable: false,
                alloc_inst: None,
                scope_depth: 0,
                is_address_taken: false,
                use_count: 0,
            };
            global_symbols.define(symbol);
        }

        Ok(())
    }

    /// 转换 AST 基本类型到 SSA 类型。
    fn convert_base_type(
        &self,
        ssa_ctx: &mut ssa::SSAContext,
        base: ast::BaseType,
    ) -> CEResult<TypeRef> {
        Ok(match base {
            ast::BaseType::Int => ssa_ctx.int32_ty,
            ast::BaseType::Float => ssa_ctx.f32_ty,
            ast::BaseType::Void => ssa_ctx.unit_ty,
        })
    }

    /// 转换完整的 AST 类型（包括数组）到 SSA 类型。
    fn convert_ast_type(
        &self,
        ssa_ctx: &mut ssa::SSAContext,
        ast_ctx: &ast::AstContext,
        symbols: &SymbolTable, // 新增参数
        ast_ty: &ast::Type,
    ) -> CEResult<TypeRef> {
        let mut current_ty = self.convert_base_type(ssa_ctx, ast_ty.base)?;
        let const_eval = ConstEvaluator::new(ast_ctx, symbols);

        // 从内到外构建多维数组类型
        for dim_expr_opt in ast_ty.dimensions.iter().rev() {
            let dim_size = if let Some(dim_expr_ref) = dim_expr_opt {
                let value = const_eval.eval(*dim_expr_ref)?;
                if let ssa::Value::Int32(val) = value {
                    if val < 0 {
                        return Err(CompilerError::ssa_gen_error("数组维度不能为负".to_string()));
                    }
                    val as u32
                } else {
                    return Err(CompilerError::ssa_gen_error(
                        "数组维度必须是常量整数".to_string(),
                    ));
                }
            } else {
                // `None` 维度（例如 `int x[]`）应该由调用者处理，
                // 因为它需要初始化列表来推断大小。
                return Err(CompilerError::ssa_gen_error(
                    "在全局/常量上下文中遇到了未指定大小的数组维度".to_string(),
                ));
            };

            let array_type_data = ssa::TypeData::Aggregate(ssa::AggType {
                kind: ssa::AggKind::Array(ssa::ArrayLen::Const(dim_size)),
                fields: vec![current_ty],
            });
            current_ty = ssa_ctx.types.insert(array_type_data);
        }

        Ok(current_ty)
    }
}

impl CompilerPass for SSAGenPass {
    fn name(&self) -> &'static str {
        "ssa-gen"
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::SSA
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        let ast_ctx = ctx
            .ast_context
            .as_ref()
            .ok_or_else(|| CompilerError::ssa_gen_error("AST context not found."))?;
        let ast_root = ctx
            .ast_root
            .ok_or_else(|| CompilerError::ssa_gen_error("AST root not found."))?;

        let mut ssa_ctx = ssa::SSAContext::new();
        let mut global_symbols = SymbolTable::new();

        // --- 首先声明所有内建函数 ---
        self.declare_builtin_functions(&mut ssa_ctx, &mut global_symbols)?;

        let comp_unit = ast_ctx.get_comp_unit(ast_root).unwrap();

        // --- 声明所有全局函数 ---
        // 这一遍确保了所有函数签名在构建任何函数体之前都是已知的，从而支持前向引用。
    for &decl_ref in &comp_unit.items {
        let decl = ast_ctx.get_decl(decl_ref).unwrap();
        if let ast::DeclKind::Function(func_decl) = &decl.kind {
            // 错误修复：传递 ast_ctx
            self.declare_function(&mut ssa_ctx, ast_ctx, &mut global_symbols, func_decl)?;
        }
    }

        // --- 定义函数体和全局常量 ---
        // 按照声明顺序处理，这自然地解决了常量之间的依赖关系。
        for &decl_ref in &comp_unit.items {
            let decl = ast_ctx.get_decl(decl_ref).unwrap();
            match &decl.kind {
                ast::DeclKind::Function(func_decl) => {
                    // 查找之前创建的函数引用
                    let func_symbol = global_symbols.lookup(&func_decl.name).unwrap();
                    let func_ref = func_symbol.value.as_function().unwrap();

                    // 创建 FunctionBuilder，传递整个 ssa_ctx 的可变引用
                    let mut builder = FunctionBuilder::new(&mut ssa_ctx, ast_ctx, func_ref);

                    // 将全局符号表克隆到 builder 中，以便它可以解析全局函数/常量
                    builder.symbol_table = global_symbols.clone();

                    // 构建函数体
                    builder.build(func_decl)?;
                }
                ast::DeclKind::Const(const_decl) => {
                    // 处理每个常量项
                    for item in &const_decl.items {
                         let ty_ref = self.convert_ast_type(
                        &mut ssa_ctx,
                        ast_ctx,
                        &global_symbols,
                        &item.ty,
                    )?;

                        // 创建常量求值器，只在需要时借用 global_symbols
                        let const_val = {
                            let const_eval = ConstEvaluator::new(ast_ctx, &global_symbols);
                            const_eval.eval(item.init)?
                        }; // const_eval 在这里被销毁，释放对 global_symbols 的借用

                        // 现在可以安全地可变借用 global_symbols
                        let symbol = Symbol {
                            name: item.name.clone(),
                            kind: SymbolKind::Const,
                            value: const_val,
                            ty: ty_ref,
                            ast_ty: item.ty.clone(),
                            is_mutable: false,
                            alloc_inst: None,
                            scope_depth: 0, // 全局作用域
                            is_address_taken: false,
                            use_count: 0,
                        };
                        // 立即定义符号，使其对后续的常量声明可见
                        global_symbols.define(symbol);
                    }
                }
                ast::DeclKind::Var(var_decl) => {
                    // 支持全局变量
                    for item in &var_decl.items {
                           let ty_ref = self.convert_ast_type(
                        &mut ssa_ctx,
                        ast_ctx,
                        &global_symbols,
                        &item.ty,
                    )?;

                        // 全局变量的初始化必须是常量表达式
                        let init_val = if let Some(init_expr_ref) = item.init {
                            let const_eval = ConstEvaluator::new(ast_ctx, &global_symbols);
                            Some(const_eval.eval(init_expr_ref)?)
                        } else {
                            None // 默认零初始化
                        };

                        let mut global_ir_symbol = ssa::Symbol {
                            id: SymbolRef::default(),
                            name: item.name.clone(),
                            ty: ty_ref,
                            data: init_val,
                            thunk: None,
                            linkage: ssa::Linkage::External,
                        };
                        let symbol_ref = ssa_ctx.globals.insert(global_ir_symbol);
                        ssa_ctx.globals[symbol_ref].id = symbol_ref;

                        let symbol = Symbol {
                            name: item.name.clone(),
                            kind: SymbolKind::GlobalVar,
                            value: ssa::Value::Symbol(symbol_ref),
                            ty: ssa_ctx.get_pointer_type(ty_ref),
                            ast_ty: item.ty.clone(),
                            is_mutable: true,
                            alloc_inst: None,
                            scope_depth: 0,
                            is_address_taken: true,
                            use_count: 0,
                        };
                        global_symbols.define(symbol);
                    }
                }
            }
        }

        // 将生成的 SSA 上下文存储到主编译器上下文中
        ctx.ssa_context = Some(ssa_ctx);
        ctx.cur_stage = self.stage();

        Ok(())
    }

    fn write_output(&self, ctx: &CompilerContext, writer: &mut dyn Write) -> CEResult<()> {
        let ssa_ctx = ctx
            .ssa_context
            .as_ref()
            .ok_or_else(|| CompilerError::ssa_gen_error("No SSA Context found for writing."))?;

        write!(writer, "{}", ssa_ctx.format())
            .map_err(|e| CompilerError::ssa_gen_error(format!("Failed to write SSA IR: {}", e)))?;

        Ok(())
    }
}
