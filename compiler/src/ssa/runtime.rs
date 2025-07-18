//! Runtime 运行时函数

use crate::ssa::ir::*;

/// SysY2022运行时函数
pub fn create_runtime_functions(types: &mut TypePool) -> Vec<Function> {
    vec![
        // I/O 函数 - 输入
        Function::new_external(
            "getint".to_string(),
            FunctionSignature {
                params: vec![],
                ret: types.int32_ty(),
            },
        ),
        Function::new_external(
            "getch".to_string(),
            FunctionSignature {
                params: vec![],
                ret: types.int32_ty(),
            },
        ),
        Function::new_external(
            "getfloat".to_string(),
            FunctionSignature {
                params: vec![],
                ret: types.float32_ty(),
            },
        ),
        Function::new_external(
            "getarray".to_string(),
            FunctionSignature {
                params: vec![types.arptr_ty(types.int32_ty(), vec![])],
                ret: types.int32_ty(),
            },
        ),
        Function::new_external(
            "getfarray".to_string(),
            FunctionSignature {
                params: vec![types.arptr_ty(types.float32_ty(), vec![])],
                ret: types.int32_ty(),
            },
        ),
        // I/O 函数 - 输出
        Function::new_external(
            "putint".to_string(),
            FunctionSignature {
                params: vec![types.int32_ty()],
                ret: types.unit_ty(),
            },
        ),
        Function::new_external(
            "putch".to_string(),
            FunctionSignature {
                params: vec![types.int32_ty()],
                ret: types.unit_ty(),
            },
        ),
        Function::new_external(
            "putfloat".to_string(),
            FunctionSignature {
                params: vec![types.float32_ty()],
                ret: types.unit_ty(),
            },
        ),
        Function::new_external(
            "putarray".to_string(),
            FunctionSignature {
                params: vec![types.int32_ty(), types.arptr_ty(types.int32_ty(), vec![])],
                ret: types.unit_ty(),
            },
        ),
        Function::new_external(
            "putfarray".to_string(),
            FunctionSignature {
                params: vec![types.int32_ty(), types.arptr_ty(types.float32_ty(), vec![])],
                ret: types.unit_ty(),
            },
        ),
        // TODO: 格式化输出函数 -- 可变参数函数，使用特殊处理
        // putf arg0-格式字符串，arg1-参数个数，arg*-可变参数
        // 需要特殊处理可变参数
        Function::new_external(
            "putf".to_string(),
            FunctionSignature {
                params: vec![
                    types.arptr_ty(types.int32_ty(), vec![]), // 格式字符串 (const char*)
                    types.int32_ty(),                         // 参数个数
                                                              // 注意: 这里无法完全表示可变参数，需要在调用时特殊处理
                ],
                ret: types.unit_ty(),
            },
        ),
        // 计时函数
        Function::new_external(
            "starttime".to_string(),
            FunctionSignature {
                params: vec![],
                ret: types.unit_ty(),
            },
        ),
        Function::new_external(
            "stoptime".to_string(),
            FunctionSignature {
                params: vec![],
                ret: types.unit_ty(),
            },
        ),
        // 内部计时函数 -- 宏展开后的实际函数
        Function::new_external(
            "_sysy_starttime".to_string(),
            FunctionSignature {
                params: vec![types.int32_ty()], // 行号
                ret: types.unit_ty(),
            },
        ),
        Function::new_external(
            "_sysy_stoptime".to_string(),
            FunctionSignature {
                params: vec![types.int32_ty()], // 行号
                ret: types.unit_ty(),
            },
        ),
        // 构造函数和析构函数 -- 计时器初始化
        Function::new_external(
            "before_main".to_string(),
            FunctionSignature {
                params: vec![],
                ret: types.unit_ty(),
            },
        ),
        Function::new_external(
            "after_main".to_string(),
            FunctionSignature {
                params: vec![],
                ret: types.unit_ty(),
            },
        ),
    ]
}

/// 检查函数是否为SysY运行时库函数
pub fn is_runtime_function(name: &str) -> bool {
    matches!(
        name,
        "getint"
            | "getch"
            | "getfloat"
            | "getarray"
            | "getfarray"
            | "putint"
            | "putch"
            | "putfloat"
            | "putarray"
            | "putfarray"
            | "putf"
            | "starttime"
            | "stoptime"
            | "_sysy_starttime"
            | "_sysy_stoptime"
            | "before_main"
            | "after_main"
    )
}

/// 获取签名信息用于类型检查
pub fn get_function_signature(name: &str, types: &mut TypePool) -> Option<FunctionSignature> {
    match name {
        "getint" => Some(FunctionSignature {
            params: vec![],
            ret: types.int32_ty(),
        }),
        "getch" => Some(FunctionSignature {
            params: vec![],
            ret: types.int32_ty(),
        }),
        "getfloat" => Some(FunctionSignature {
            params: vec![],
            ret: types.float32_ty(),
        }),
        "getarray" => Some(FunctionSignature {
            params: vec![types.arptr_ty(types.int32_ty(), vec![])],
            ret: types.int32_ty(),
        }),
        "getfarray" => Some(FunctionSignature {
            params: vec![types.arptr_ty(types.float32_ty(), vec![])],
            ret: types.int32_ty(),
        }),
        "putint" => Some(FunctionSignature {
            params: vec![types.int32_ty()],
            ret: types.unit_ty(),
        }),
        "putch" => Some(FunctionSignature {
            params: vec![types.int32_ty()],
            ret: types.unit_ty(),
        }),
        "putfloat" => Some(FunctionSignature {
            params: vec![types.float32_ty()],
            ret: types.unit_ty(),
        }),
        "putarray" => Some(FunctionSignature {
            params: vec![types.int32_ty(), types.arptr_ty(types.int32_ty(), vec![])],
            ret: types.unit_ty(),
        }),
        "putfarray" => Some(FunctionSignature {
            params: vec![types.int32_ty(), types.arptr_ty(types.float32_ty(), vec![])],
            ret: types.unit_ty(),
        }),
        "starttime" => Some(FunctionSignature {
            params: vec![],
            ret: types.unit_ty(),
        }),
        "stoptime" => Some(FunctionSignature {
            params: vec![],
            ret: types.unit_ty(),
        }),
        "_sysy_starttime" => Some(FunctionSignature {
            params: vec![types.int32_ty()],
            ret: types.unit_ty(),
        }),
        "_sysy_stoptime" => Some(FunctionSignature {
            params: vec![types.int32_ty()],
            ret: types.unit_ty(),
        }),
        "before_main" => Some(FunctionSignature {
            params: vec![],
            ret: types.unit_ty(),
        }),
        "after_main" => Some(FunctionSignature {
            params: vec![],
            ret: types.unit_ty(),
        }),
        _ => None,
    }
}
