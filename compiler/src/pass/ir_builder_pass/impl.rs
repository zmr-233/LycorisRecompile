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
    Float,
    FloatPtr,
}

// 用于描述内建函数返回类型的辅助枚举
enum BuiltinReturnType {
    Void,
    Int,
    Float,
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
                // 数组参数退化为指向其第一个元素的指针。
                // 例如:
                //   int a[10][20] -> ptr<[20] x int>
                //   int a[]       -> ptr<int>

                // 1. 克隆一份 AST 类型，但去掉最外层的维度
                let mut pointee_ast_ty = param.ty.clone();
                pointee_ast_ty.dimensions.remove(0);

                // 2. 转换这个新的 "pointee" AST 类型为 SSA 类型
                let pointee_ssa_ty =
                    self.convert_ast_type(ssa_ctx, ast_ctx, global_symbols, &pointee_ast_ty)?;

                // 3. 获取指向该 SSA 类型的指针
                ssa_ctx.get_pointer_type(pointee_ssa_ty)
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
            decayed_ptr: None,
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
        // 定义内建函数的抽象签名: (名称, [参数类型], 返回类型)
        let builtins = vec![
            // --- 整数/字符 I/O ---
            ("getint", vec![], BuiltinReturnType::Int),
            ("getch", vec![], BuiltinReturnType::Int),
            (
                "getarray",
                vec![BuiltinParamType::IntPtr],
                BuiltinReturnType::Int,
            ),
            (
                "putint",
                vec![BuiltinParamType::Int],
                BuiltinReturnType::Void,
            ),
            (
                "_sysy_starttime",
                vec![BuiltinParamType::Int],
                BuiltinReturnType::Void,
            ),
            (
                "_sysy_stoptime",
                vec![BuiltinParamType::Int],
                BuiltinReturnType::Void,
            ),
            (
                "putch",
                vec![BuiltinParamType::Int],
                BuiltinReturnType::Void,
            ),
            (
                "putarray",
                vec![BuiltinParamType::Int, BuiltinParamType::IntPtr],
                BuiltinReturnType::Void,
            ),
            // --- 浮点 I/O ---
            ("getfloat", vec![], BuiltinReturnType::Float),
            (
                "getfarray",
                vec![BuiltinParamType::FloatPtr],
                BuiltinReturnType::Int,
            ),
            (
                "putfloat",
                vec![BuiltinParamType::Float],
                BuiltinReturnType::Void,
            ),
            (
                "putfarray",
                vec![BuiltinParamType::Int, BuiltinParamType::FloatPtr],
                BuiltinReturnType::Void,
            ),
            // --- 计时函数 ---
            ("starttime", vec![], BuiltinReturnType::Void),
            ("stoptime", vec![], BuiltinReturnType::Void),
        ];

        for (name, params_sig, ret_type) in builtins {
            // 将抽象签名解析为具体的 SSA 类型引用
            let mut param_ssa_types = Vec::new();
            for p_sig in params_sig {
                let ty = match p_sig {
                    BuiltinParamType::Int => ssa_ctx.int32_ty,
                    BuiltinParamType::IntPtr => ssa_ctx.get_pointer_type(ssa_ctx.int32_ty),
                    BuiltinParamType::Float => ssa_ctx.f32_ty,
                    BuiltinParamType::FloatPtr => ssa_ctx.get_pointer_type(ssa_ctx.f32_ty),
                };
                param_ssa_types.push(ty);
            }
            let ret_ty_ref = match ret_type {
                BuiltinReturnType::Void => ssa_ctx.unit_ty,
                BuiltinReturnType::Int => ssa_ctx.int32_ty,
                BuiltinReturnType::Float => ssa_ctx.f32_ty,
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
                decayed_ptr: None,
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
        symbols: &SymbolTable,
        ast_ty: &ast::Type,
    ) -> CEResult<TypeRef> {
        let mut current_ty = self.convert_base_type(ssa_ctx, ast_ty.base)?;
        let const_eval = ConstEvaluator::new(ast_ctx, symbols);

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

    // --- 关键修复：新增辅助函数 ---
    /// 根据值的类型获取其 SSA 类型引用。
    fn get_value_type(&self, val: &ssa::Value, ssa_ctx: &ssa::SSAContext) -> TypeRef {
        match val {
            ssa::Value::Int32(_) => ssa_ctx.int32_ty,
            ssa::Value::Float32(_) => ssa_ctx.f32_ty,
            ssa::Value::Bool(_) => ssa_ctx.bool_ty,
            _ => panic!("get_value_type called on non-literal constant value"),
        }
    }

    /// 对常量值执行隐式类型转换。
    fn cast_const_value(
        &self,
        val: ssa::Value,
        from_ty: TypeRef,
        to_ty: TypeRef,
        ssa_ctx: &ssa::SSAContext,
    ) -> CEResult<ssa::Value> {
        if from_ty == to_ty {
            return Ok(val);
        }

        let from_ty_data = &ssa_ctx.types[from_ty];
        let to_ty_data = &ssa_ctx.types[to_ty];

        match (from_ty_data, to_ty_data) {
            // 浮点数 -> 整数 (截断)
            (TypeData::Float32, TypeData::Int32) => {
                if let ssa::Value::Float32(f) = val {
                    Ok(ssa::Value::Int32(f as i32))
                } else {
                    Err(CompilerError::const_eval_error(
                        "类型与值不匹配：期望 Float32".to_string(),
                    ))
                }
            }
            // 整数 -> 浮点数
            (TypeData::Int32, TypeData::Float32) => {
                if let ssa::Value::Int32(i) = val {
                    Ok(ssa::Value::Float32(i as f32))
                } else {
                    Err(CompilerError::const_eval_error(
                        "类型与值不匹配：期望 Int32".to_string(),
                    ))
                }
            }
            // 其他转换暂不支持或不需要
            _ => Ok(val),
        }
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
        println!("[INFO] SSAGenPass: Starting SSA generation.");
        let ast_ctx = ctx
            .ast_context
            .as_ref()
            .ok_or_else(|| CompilerError::ssa_gen_error("AST context not found."))?;
        let ast_root = ctx
            .ast_root
            .ok_or_else(|| CompilerError::ssa_gen_error("AST root not found."))?;

        let mut ssa_ctx = ssa::SSAContext::new();
        let mut global_symbols = SymbolTable::new();

        self.declare_builtin_functions(&mut ssa_ctx, &mut global_symbols)?;
        println!("[INFO] SSAGenPass: Declared builtin functions.");

        let comp_unit = ast_ctx.get_comp_unit(ast_root).unwrap();

        println!("[INFO] SSAGenPass: Pass 1: Declaring global SCALAR constants.");
        for &decl_ref in &comp_unit.items {
            let decl = ast_ctx.get_decl(decl_ref).unwrap();
            if let ast::DeclKind::Const(const_decl) = &decl.kind {
                for item in &const_decl.items {
                    let declared_ty_ref =
                        self.convert_ast_type(&mut ssa_ctx, ast_ctx, &global_symbols, &item.ty)?;

                    if ssa_ctx.types[declared_ty_ref].is_aggregate() {
                        continue;
                    }

                    println!(
                        "[INFO] SSAGenPass: Declaring const scalar '{}'. Evaluating with ConstEvaluator.",
                        item.name
                    );

                    // --- 关键修复：求值后立即进行类型转换 ---
                    let evaluated_val = {
                        let const_eval = ConstEvaluator::new(ast_ctx, &global_symbols);
                        const_eval.eval(item.init)?
                    };

                    let evaluated_ty_ref = self.get_value_type(&evaluated_val, &ssa_ctx);

                    let final_val = self.cast_const_value(
                        evaluated_val,
                        evaluated_ty_ref,
                        declared_ty_ref,
                        &ssa_ctx,
                    )?;
                    // --- 修复结束 ---

                    let symbol = Symbol {
                        name: item.name.clone(),
                        kind: SymbolKind::Const,
                        value: final_val, // 使用转换后的值
                        ty: declared_ty_ref,
                        ast_ty: item.ty.clone(),
                        is_mutable: false,
                        alloc_inst: None,
                        scope_depth: 0,
                        is_address_taken: false,
                        use_count: 0,
                        decayed_ptr: None,
                    };
                    global_symbols.define(symbol);
                }
            }
        }

        println!("[INFO] SSAGenPass: Pass 2: Declaring global functions.");
        for &decl_ref in &comp_unit.items {
            let decl = ast_ctx.get_decl(decl_ref).unwrap();
            if let ast::DeclKind::Function(func_decl) = &decl.kind {
                self.declare_function(&mut ssa_ctx, ast_ctx, &mut global_symbols, func_decl)?;
            }
        }

        println!(
            "[INFO] SSAGenPass: Pass 3: Defining global variables, const arrays, and function bodies."
        );
        for &decl_ref in &comp_unit.items {
            let decl = ast_ctx.get_decl(decl_ref).unwrap();
            match &decl.kind {
                ast::DeclKind::Function(func_decl) => {
                    println!(
                        "[INFO] SSAGenPass: Building function '{}' with FunctionBuilder.",
                        func_decl.name
                    );
                    let func_symbol = global_symbols.lookup(&func_decl.name).unwrap();
                    let func_ref = func_symbol.value.as_function().unwrap();
                    let mut builder = FunctionBuilder::new(&mut ssa_ctx, ast_ctx, func_ref);
                    builder.symbol_table = global_symbols.clone();
                    builder.build(func_decl)?;
                }
                ast::DeclKind::Var(var_decl) => {
                    for item in &var_decl.items {
                        println!("[INFO] SSAGenPass: Defining global var '{}'.", item.name);
                        let ty_ref = self.convert_ast_type(
                            &mut ssa_ctx,
                            ast_ctx,
                            &global_symbols,
                            &item.ty,
                        )?;

                        let init_val = if let Some(init_expr_ref) = item.init {
                            println!(
                                "[INFO] SSAGenPass: Evaluating initializer for global var '{}' with ConstEvaluator.",
                                item.name
                            );
                            let const_eval = ConstEvaluator::new(ast_ctx, &global_symbols);
                            Some(const_eval.eval(init_expr_ref)?)
                        } else {
                            None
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
                            decayed_ptr: None,
                        };
                        global_symbols.define(symbol);
                    }
                }
                ast::DeclKind::Const(const_decl) => {
                    // ：在此处理常量数组，它们被视为只读的全局变量
                    for item in &const_decl.items {
                        let ty_ref = self.convert_ast_type(
                            &mut ssa_ctx,
                            ast_ctx,
                            &global_symbols,
                            &item.ty,
                        )?;

                        // 只处理在第一遍中跳过的聚合类型
                        if !ssa_ctx.types[ty_ref].is_aggregate() {
                            continue;
                        }

                        println!(
                            "[INFO] SSAGenPass: Defining global const array '{}'.",
                            item.name
                        );

                        let const_eval = ConstEvaluator::new(ast_ctx, &global_symbols);
                        let init_val = Some(const_eval.eval(item.init)?);

                        let mut global_ir_symbol = ssa::Symbol {
                            id: SymbolRef::default(),
                            name: item.name.clone(),
                            ty: ty_ref,
                            data: init_val,
                            thunk: None,
                            linkage: ssa::Linkage::Internal, // Consts are usually internal
                        };
                        let symbol_ref = ssa_ctx.globals.insert(global_ir_symbol);
                        ssa_ctx.globals[symbol_ref].id = symbol_ref;

                        let symbol = Symbol {
                            name: item.name.clone(),
                            kind: SymbolKind::GlobalVar, // 关键：作为 GlobalVar 处理
                            value: ssa::Value::Symbol(symbol_ref),
                            ty: ssa_ctx.get_pointer_type(ty_ref),
                            ast_ty: item.ty.clone(),
                            is_mutable: false, // 关键：但它是不可变的
                            alloc_inst: None,
                            scope_depth: 0,
                            is_address_taken: true,
                            use_count: 0,
                            decayed_ptr: None,
                        };
                        global_symbols.define(symbol);
                    }
                }
            }
        }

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
