//! SysY2022 运行时库函数定义

use super::ast_to_ssa::AstToSsa;
use super::ir::*;
use crate::prelude::*;

impl AstToSsa {
    /// 注册运行时库函数
    pub(super) fn register_runtime_functions(&mut self) {
        let int32_t = self.module().int32_t;
        let float32_t = self.module().float32_t;
        let token_ty = self.module().token_ty();

        // I/O 函数 - 输入
        self.register_runtime_func("getint", vec![], vec![int32_t]);
        self.register_runtime_func("getch", vec![], vec![int32_t]);
        self.register_runtime_func("getfloat", vec![], vec![float32_t]);

        // getarray(int a[], token) -> (int, token')
        let empty_dims = self.module_mut().pool.type_dims.intern(&vec![]);
        let int_array_ty = self.module_mut().arptr_ty(int32_t, empty_dims);

        self.register_runtime_func(
            "getarray",
            vec![int_array_ty, token_ty],
            vec![int32_t, token_ty],
        );

        // getfarray(float a[], token) -> (int, token')
        let float_array_ty = self.module_mut().arptr_ty(float32_t, empty_dims);
        self.register_runtime_func(
            "getfarray",
            vec![float_array_ty, token_ty],
            vec![int32_t, token_ty],
        );

        // I/O 函数 - 输出
        self.register_runtime_func("putint", vec![int32_t], vec![]);
        self.register_runtime_func("putch", vec![int32_t], vec![]);
        self.register_runtime_func("putfloat", vec![float32_t], vec![]);

        // putarray(int n, int a[], token) -> (void, token')
        self.register_runtime_func(
            "putarray",
            vec![int32_t, int_array_ty, token_ty],
            vec![token_ty],
        );

        // putfarray(int n, float a[], token) -> (void, token')
        self.register_runtime_func(
            "putfarray",
            vec![int32_t, float_array_ty, token_ty],
            vec![token_ty],
        );

        // putf(format, token, ...) - 格式化输出（可变参数）
        // 注意：SysY2022 的 putf 需要特殊处理，这里只注册基本签名
        let char_array_ty = self.module_mut().arptr_ty(int32_t, empty_dims); // char 作为 int32 处理
        self.register_runtime_func("putf", vec![char_array_ty, token_ty], vec![token_ty]);

        // 计时函数
        self.register_runtime_func("starttime", vec![], vec![]);
        self.register_runtime_func("stoptime", vec![], vec![]);

        // 内部计时函数（带行号参数）
        self.register_runtime_func("_sysy_starttime", vec![int32_t], vec![]);
        self.register_runtime_func("_sysy_stoptime", vec![int32_t], vec![]);
    }

    /// 注册单个运行时函数
    fn register_runtime_func(&mut self, name: &str, params: Vec<Type>, returns: Vec<Type>) {
        let func = FuncNode::new_external(name.to_string(), FunctionSignature { params, returns });
        let func_ref = self.module_mut().pool.functions.insert(func);
        self.add_func_mapping(name.to_string(), func_ref);
        self.module_mut().used_extfuncs.insert(name.to_string());
    }
}
