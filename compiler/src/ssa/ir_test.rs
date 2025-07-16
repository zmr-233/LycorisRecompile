#[cfg(test)]
mod tests {
    use crate::parser::ast::{self, AstContext};
    use crate::prelude::*;
    use crate::ssa::ast_to_pssa::ast_to_pssa;
    use crate::ssa::ir_fmt::ModulePrinter;

    /// 创建一个简单的AST用于测试
    fn create_simple_ast() -> (AstContext, ast::CompUnitRef) {
        let mut ctx = AstContext::new();

        // 创建 main 函数: int main() { return 42; }
        let return_expr = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(42)));

        let return_stmt = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Return(Some(return_expr))));

        let main_func = ast::FuncDecl::new(
            ast::BaseType::Int,
            "main".to_string(),
            vec![],
            Some(return_stmt),
        );

        let func_decl = ctx.add_decl(ast::Decl::new(ast::DeclKind::Function(main_func)));

        let comp_unit = ctx.add_comp_unit(ast::CompUnit::new(vec![func_decl]));

        (ctx, comp_unit)
    }

    #[test]
    fn test_simple_function() {
        let (ast_ctx, root) = create_simple_ast();
        let module = ast_to_pssa(&ast_ctx, "<TEST>".to_string(), root)
            .expect("Failed to convert AST to PSSA");

        // 验证模块
        assert_eq!(module.name, "main");
        assert!(module.entry.is_some());
        assert_eq!(module.functions.len(), 1);

        // 打印结果用于调试
        let printer = ModulePrinter::new(&module);
        println!("{}", printer);
    }

    #[test]
    fn test_arithmetic_expr() {
        let mut ctx = AstContext::new();

        // 创建表达式: 1 + 2 * 3
        let one = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(1)));
        let two = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(2)));
        let three = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(3)));

        let mul = ctx.add_expr(ast::Expr::new(ast::ExprKind::Binary {
            lhs: two,
            op: ast::BinOp::Mul,
            rhs: three,
        }));

        let add = ctx.add_expr(ast::Expr::new(ast::ExprKind::Binary {
            lhs: one,
            op: ast::BinOp::Add,
            rhs: mul,
        }));

        let return_stmt = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Return(Some(add))));

        let main_func = ast::FuncDecl::new(
            ast::BaseType::Int,
            "main".to_string(),
            vec![],
            Some(return_stmt),
        );

        let func_decl = ctx.add_decl(ast::Decl::new(ast::DeclKind::Function(main_func)));

        let comp_unit = ctx.add_comp_unit(ast::CompUnit::new(vec![func_decl]));

        let module = ast_to_pssa(&ctx, "<TEST>".to_string(), comp_unit).expect("Failed to convert");
        let printer = ModulePrinter::new(&module);
        println!("{}", printer);
    }

    #[test]
    fn test_if_statement() {
        let mut ctx = AstContext::new();

        // if (1) return 2; else return 3;
        let cond = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(1)));
        let then_expr = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(2)));
        let else_expr = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(3)));

        let then_stmt = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Return(Some(then_expr))));

        let else_stmt = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Return(Some(else_expr))));

        let if_stmt = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::If {
            cond,
            then_stmt,
            else_stmt: Some(else_stmt),
        }));

        let main_func = ast::FuncDecl::new(
            ast::BaseType::Int,
            "main".to_string(),
            vec![],
            Some(if_stmt),
        );

        let func_decl = ctx.add_decl(ast::Decl::new(ast::DeclKind::Function(main_func)));

        let comp_unit = ctx.add_comp_unit(ast::CompUnit::new(vec![func_decl]));

        let module = ast_to_pssa(&ctx, "<TEST>".to_string(), comp_unit).expect("Failed to convert");
        let printer = ModulePrinter::new(&module);
        println!("{}", printer);

        // 验证控制流
        let main_func_ref = module.entry.unwrap();
        let main_func = &module.functions[main_func_ref];
        // 应该有4个基本块: entry, then, else, merge
        assert_eq!(main_func.blocks.len(), 4);
    }

    #[test]
    fn test_while_loop() {
        let mut ctx = AstContext::new();

        // int i = 0; while (i < 10) { i = i + 1; } return i;
        let zero = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(0)));
        let ten = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(10)));
        let one = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(1)));

        // 变量声明
        let var_decl = ast::VarDecl::new(
            ast::BaseType::Int,
            vec![ast::VarDefItem::new(
                "i".to_string(),
                ast::Type::new(ast::BaseType::Int, vec![]),
                Some(zero),
            )],
        );

        let var_decl_ref = ctx.add_decl(ast::Decl::new(ast::DeclKind::Var(var_decl)));
        let decl_stmt = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Decl(var_decl_ref)));

        // 循环条件: i < 10
        let i_ref1 = ctx.add_expr(ast::Expr::new(ast::ExprKind::Ident("i".to_string())));
        let cond = ctx.add_expr(ast::Expr::new(ast::ExprKind::Binary {
            lhs: i_ref1,
            op: ast::BinOp::Lt,
            rhs: ten,
        }));

        // 循环体: i = i + 1
        let i_ref2 = ctx.add_expr(ast::Expr::new(ast::ExprKind::Ident("i".to_string())));
        let i_ref3 = ctx.add_expr(ast::Expr::new(ast::ExprKind::Ident("i".to_string())));
        let add = ctx.add_expr(ast::Expr::new(ast::ExprKind::Binary {
            lhs: i_ref3,
            op: ast::BinOp::Add,
            rhs: one,
        }));

        let assign = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Assign {
            lval: i_ref2,
            rval: add,
        }));

        // while语句
        let while_stmt = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::While { cond, body: assign }));

        // return i
        let i_ref4 = ctx.add_expr(ast::Expr::new(ast::ExprKind::Ident("i".to_string())));
        let return_stmt = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Return(Some(i_ref4))));

        // 函数体块
        let block = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Block(ast::BlockStmt::new(
            vec![decl_stmt, while_stmt, return_stmt],
        ))));

        let main_func =
            ast::FuncDecl::new(ast::BaseType::Int, "main".to_string(), vec![], Some(block));

        let func_decl = ctx.add_decl(ast::Decl::new(ast::DeclKind::Function(main_func)));

        let comp_unit = ctx.add_comp_unit(ast::CompUnit::new(vec![func_decl]));

        let module = ast_to_pssa(&ctx, "<TEST>".to_string(), comp_unit).expect("Failed to convert");
        let printer = ModulePrinter::new(&module);
        println!("While loop PSSA:\n{}", printer);
    }

    #[test]
    fn test_function_call() {
        let mut ctx = AstContext::new();

        // int add(int a, int b) { return a + b; }
        let a_ref = ctx.add_expr(ast::Expr::new(ast::ExprKind::Ident("a".to_string())));
        let b_ref = ctx.add_expr(ast::Expr::new(ast::ExprKind::Ident("b".to_string())));
        let add_expr = ctx.add_expr(ast::Expr::new(ast::ExprKind::Binary {
            lhs: a_ref,
            op: ast::BinOp::Add,
            rhs: b_ref,
        }));

        let add_return = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Return(Some(add_expr))));

        let add_func = ast::FuncDecl::new(
            ast::BaseType::Int,
            "add".to_string(),
            vec![
                ast::FuncParam::new("a".to_string(), ast::Type::new(ast::BaseType::Int, vec![])),
                ast::FuncParam::new("b".to_string(), ast::Type::new(ast::BaseType::Int, vec![])),
            ],
            Some(add_return),
        );

        // int main() { return add(3, 4); }
        let three = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(3)));
        let four = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(4)));
        let call = ctx.add_expr(ast::Expr::new(ast::ExprKind::Call {
            func: "add".to_string(),
            args: vec![three, four],
        }));

        let main_return = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Return(Some(call))));

        let main_func = ast::FuncDecl::new(
            ast::BaseType::Int,
            "main".to_string(),
            vec![],
            Some(main_return),
        );

        let add_decl = ctx.add_decl(ast::Decl::new(ast::DeclKind::Function(add_func)));
        let main_decl = ctx.add_decl(ast::Decl::new(ast::DeclKind::Function(main_func)));

        let comp_unit = ctx.add_comp_unit(ast::CompUnit::new(vec![add_decl, main_decl]));

        let module = ast_to_pssa(&ctx, "<TEST>".to_string(), comp_unit).expect("Failed to convert");
        let printer = ModulePrinter::new(&module);
        println!("Function call PSSA:\n{}", printer);

        // 验证两个函数都存在
        assert_eq!(module.functions.len(), 2);
    }

    #[test]
    fn test_array_access() {
        let mut ctx = AstContext::new();

        // int a[10]; a[5] = 42; return a[5];
        let array_decl = ast::VarDecl::new(
            ast::BaseType::Int,
            vec![ast::VarDefItem::new(
                "a".to_string(),
                ast::Type::new(ast::BaseType::Int, vec![Some(10)]),
                None,
            )],
        );

        let array_decl_ref = ctx.add_decl(ast::Decl::new(ast::DeclKind::Var(array_decl)));
        let decl_stmt = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Decl(array_decl_ref)));

        // a[5] = 42
        let a_ref1 = ctx.add_expr(ast::Expr::new(ast::ExprKind::Ident("a".to_string())));
        let five1 = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(5)));
        let index1 = ctx.add_expr(ast::Expr::new(ast::ExprKind::Index {
            array: a_ref1,
            index: five1,
        }));
        let fortytwo = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(42)));

        let assign = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Assign {
            lval: index1,
            rval: fortytwo,
        }));

        // return a[5]
        let a_ref2 = ctx.add_expr(ast::Expr::new(ast::ExprKind::Ident("a".to_string())));
        let five2 = ctx.add_expr(ast::Expr::new(ast::ExprKind::Int(5)));
        let index2 = ctx.add_expr(ast::Expr::new(ast::ExprKind::Index {
            array: a_ref2,
            index: five2,
        }));

        let return_stmt = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Return(Some(index2))));

        // 函数体
        let block = ctx.add_stmt(ast::Stmt::new(ast::StmtKind::Block(ast::BlockStmt::new(
            vec![decl_stmt, assign, return_stmt],
        ))));

        let main_func =
            ast::FuncDecl::new(ast::BaseType::Int, "main".to_string(), vec![], Some(block));

        let func_decl = ctx.add_decl(ast::Decl::new(ast::DeclKind::Function(main_func)));

        let comp_unit = ctx.add_comp_unit(ast::CompUnit::new(vec![func_decl]));

        let module = ast_to_pssa(&ctx, "<TEST>".to_string(), comp_unit).expect("Failed to convert");
        let printer = ModulePrinter::new(&module);
        println!("Array access PSSA:\n{}", printer);
    }
}
