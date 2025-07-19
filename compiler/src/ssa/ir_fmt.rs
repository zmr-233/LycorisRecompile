//! SSA IR 格式化输出
//!
//! 主要特点:
//! - 仅仅打印被用到的extern函数的函数声明

use super::ir::*;
use crate::prelude::*;
use std::fmt::{self, Write};

//==============================================================================
// 模块级别格式化
//==============================================================================

impl Module {
    /// 格式化整个模块
    pub fn format_module(&self) -> String {
        let mut result = String::new();
        writeln!(&mut result, "Module '{}' {{", self.name).unwrap();

        // 输出所有全局变量
        if !self.globals.is_empty() {
            writeln!(&mut result, "    # Global variables:").unwrap();
            for (_global_ref, global) in self.globals.iter() {
                writeln!(
                    &mut result,
                    "    @{} : {} = {}",
                    global.name,
                    self.format_type_ref(global.ty),
                    self.format_global_init(&global.init)
                )
                .unwrap();
            }
            writeln!(&mut result).unwrap();
        }

        // 分离函数定义和声明
        let mut definitions = Vec::new();
        let mut all_externals = Vec::new();

        for (_, func) in self.functions.iter() {
            if func.is_external {
                all_externals.push(func);
            } else {
                definitions.push(func);
            }
        }

        // 先输出函数定义，函数之间空行
        for (i, func) in definitions.iter().enumerate() {
            if i > 0 {
                writeln!(&mut result).unwrap(); // 函数定义之间加空行
            }
            write!(&mut result, "{}", self.format_function(func)).unwrap();
        }

        // 收集被使用的外部函数
        let mut used_externals = std::collections::HashSet::new();
        for (_, func) in self.functions.iter() {
            if !func.is_external {
                self.collect_used_externals(func, &mut used_externals);
            }
        }

        // 最后紧凑打印被使用的外部函数声明
        let mut used_external_funcs: Vec<_> = all_externals
            .into_iter()
            .filter(|func| used_externals.contains(&func.name))
            .collect();
        used_external_funcs.sort_by(|a, b| a.name.cmp(&b.name));

        if !used_external_funcs.is_empty() {
            if !definitions.is_empty() {
                writeln!(&mut result).unwrap(); // 定义和声明之间加空行
            }
            for func in used_external_funcs {
                write!(&mut result, "{}", self.format_function(func)).unwrap();
            }
        }

        writeln!(&mut result, "}}").unwrap();
        result
    }

    /// 格式化函数
    pub fn format_function(&self, func: &Function) -> String {
        let mut result = String::new();

        // 函数签名
        write!(&mut result, "    function {}(", func.name).unwrap();

        // 参数列表
        let params: Vec<_> = func
            .signature
            .params
            .iter()
            .enumerate()
            .map(|(i, ty)| format!("arg.{}: {}", i, self.format_type_ref(*ty)))
            .collect();
        write!(&mut result, "{}", params.join(", ")).unwrap();

        // 返回类型
        write!(
            &mut result,
            ") -> {}",
            self.format_type_ref(func.signature.ret)
        )
        .unwrap();

        // 外部函数只显示声明
        if func.is_external {
            writeln!(&mut result, ";").unwrap();
            return result;
        }

        // 内部函数显示完整函数体
        writeln!(&mut result, " {{").unwrap();

        // SSA 构造信息（调试用）
        if let Some(info) = &func.ssa_construction_info {
            writeln!(&mut result, "        # SSA 构造信息:").unwrap();
            if !info.undef_vars.is_empty() {
                writeln!(&mut result, "        # 未定义变量:").unwrap();
                for (block, vars) in &info.undef_vars {
                    writeln!(&mut result, "        #   {}: {:?}", block, vars).unwrap();
                }
            }
            writeln!(&mut result).unwrap();
        }

        // 输出所有基本块
        for (block_ref, block) in func.blocks.iter() {
            write!(
                &mut result,
                "{}",
                self.format_basic_block(block_ref, block, func)
            )
            .unwrap();
        }

        writeln!(&mut result, "    }}").unwrap();
        result
    }

    /// 格式化基本块
    pub fn format_basic_block(
        &self,
        block_ref: BasicBlockRef,
        block: &BasicBlock,
        func: &Function,
    ) -> String {
        let mut result = String::new();

        // 块标签和参数
        write!(&mut result, "    {}:", block_ref).unwrap();

        // BlockParam（Phi 节点）
        if !block.params.is_empty() {
            write!(&mut result, "(").unwrap();
            let params: Vec<_> = block
                .params
                .iter()
                .enumerate()
                .map(|(i, ty)| format!("p{}: {}", i, self.format_type_ref(*ty)))
                .collect();
            write!(&mut result, "{}", params.join(", ")).unwrap();
            write!(&mut result, ")").unwrap();
        }

        writeln!(&mut result).unwrap();

        // 普通指令
        for inst_ref in &block.insts {
            if let Some(inst_data) = func.insts.insts.get(*inst_ref) {
                writeln!(
                    &mut result,
                    "{}",
                    self.format_instruction(*inst_ref, inst_data, func)
                )
                .unwrap();
            }
        }

        // 终结指令
        writeln!(&mut result, "{}", self.format_terminator(&block.terminator)).unwrap();

        result
    }

    /// 格式化指令
    pub fn format_instruction(
        &self,
        inst_ref: InstructionRef,
        inst_data: &InstData,
        _func: &Function,
    ) -> String {
        let result_str = format!("%inst.{}", inst_ref);

        match &inst_data.inst {
            Instruction::Binary { op, lhs, rhs } => {
                format!(
                    "        {} = {} {} {}",
                    result_str,
                    self.format_value(lhs),
                    op,
                    self.format_value(rhs)
                )
            }
            Instruction::Unary { op, val } => {
                format!("        {} = {} {}", result_str, op, self.format_value(val))
            }
            Instruction::Call {
                func: func_ref,
                args,
            } => {
                let args_str: Vec<_> = args.iter().map(|arg| self.format_value(arg)).collect();
                let func_name = self
                    .functions
                    .get(*func_ref)
                    .map(|f| f.name.as_str())
                    .unwrap_or("unknown");
                format!(
                    "        {} = call @{}({})",
                    result_str,
                    func_name,
                    args_str.join(", ")
                )
            }
            Instruction::Cast { val, to } => {
                format!(
                    "        {} = cast {} to {}",
                    result_str,
                    self.format_value(val),
                    self.format_type_ref(*to)
                )
            }
            Instruction::GlobalGet { mem, global } => {
                format!(
                    "        {} = global.get {} {}",
                    result_str,
                    self.format_value(mem),
                    self.format_value(global)
                )
            }
            Instruction::GlobalSet { mem, global, value } => {
                format!(
                    "        global.set {} {} = {}",
                    self.format_value(mem),
                    self.format_value(global),
                    self.format_value(value)
                )
            }
            Instruction::ArrayAlloc { mem, desc, init } => {
                format!(
                    "        {} = array.alloc {} {} {}",
                    result_str,
                    self.format_value(mem),
                    self.format_array_desc(desc),
                    self.format_array_init(init)
                )
            }
            Instruction::ArrayGet { mem, ptr, indices } => {
                let indices_str: Vec<_> =
                    indices.iter().map(|idx| self.format_value(idx)).collect();
                format!(
                    "        {} = array.get {} {} [{}]",
                    result_str,
                    self.format_value(mem),
                    self.format_value(ptr),
                    indices_str.join(", ")
                )
            }
            Instruction::ArrayPut {
                mem,
                ptr,
                indices,
                value,
            } => {
                let indices_str: Vec<_> =
                    indices.iter().map(|idx| self.format_value(idx)).collect();
                format!(
                    "        {} = array.put {} {} [{}] = {}",
                    result_str,
                    self.format_value(mem),
                    self.format_value(ptr),
                    indices_str.join(", "),
                    self.format_value(value)
                )
            }
        }
    }

    /// 格式化终结指令
    pub fn format_terminator(&self, terminator: &Terminator) -> String {
        match terminator {
            Terminator::Jump { target, args } => {
                if args.is_empty() {
                    format!("        jump {}", target)
                } else {
                    let args_str: Vec<_> = args.iter().map(|arg| self.format_value(arg)).collect();
                    format!("        jump {}({})", target, args_str.join(", "))
                }
            }
            Terminator::Branch {
                cond,
                then_target,
                then_args,
                else_target,
                else_args,
            } => {
                let mut result = format!("        branch {} ", self.format_value(cond));

                // then 分支
                result.push_str("then ");
                result.push_str(&then_target.to_string());
                if !then_args.is_empty() {
                    let args_str: Vec<_> =
                        then_args.iter().map(|arg| self.format_value(arg)).collect();
                    result.push_str(&format!("({})", args_str.join(", ")));
                }

                // else 分支
                result.push_str(" else ");
                result.push_str(&else_target.to_string());
                if !else_args.is_empty() {
                    let args_str: Vec<_> =
                        else_args.iter().map(|arg| self.format_value(arg)).collect();
                    result.push_str(&format!("({})", args_str.join(", ")));
                }

                result
            }
            Terminator::Return { value } => match value {
                None => "        return".to_string(),
                Some(val) => format!("        return {}", self.format_value(val)),
            },
            Terminator::Unreachable => "        unreachable".to_string(),
        }
    }

    /// 格式化值（带全局变量名称）
    pub fn format_value(&self, val: &Value) -> String {
        match val {
            Value::GlobalSymbol { sym: global_ref } => {
                if let Some(global) = self.globals.get(*global_ref) {
                    format!("@{}", global.name)
                } else {
                    format!("@{}", global_ref)
                }
            }
            _ => val.to_string(),
        }
    }

    /// 格式化类型引用
    pub fn format_type_ref(&self, ty_ref: TypeRef) -> String {
        match self.types.types.get(ty_ref) {
            Some(TypeData::Unit) => "unit".to_string(),
            Some(TypeData::Bool) => "bool".to_string(),
            Some(TypeData::Int32) => "i32".to_string(),
            Some(TypeData::Float32) => "f32".to_string(),
            Some(TypeData::ArrayPtr { elem, dims }) => {
                let dims_str: Vec<_> = dims
                    .iter()
                    .map(|d| match d {
                        Some(size) => size.to_string(),
                        None => "?".to_string(),
                    })
                    .collect();
                format!(
                    "ptr<{}[{}]>",
                    self.format_type_ref(*elem),
                    dims_str.join(", ")
                )
            }
            None => format!("unknown_type_{}", ty_ref),
        }
    }

    /// 格式化全局初始值
    pub fn format_global_init(&self, init: &GlobalInit) -> String {
        match init {
            GlobalInit::Zero => "zeroinit".to_string(),
            GlobalInit::Const { val: c } => c.to_string(),
            GlobalInit::Array { vals } => {
                let vals_str: Vec<_> = vals.iter().map(|v| self.format_global_init(v)).collect();
                format!("{{ {} }}", vals_str.join(", "))
            }
        }
    }

    /// 格式化数组描述
    pub fn format_array_desc(&self, desc: &ArrayDesc) -> String {
        let dims_str: Vec<_> = desc
            .dims
            .iter()
            .map(|d| match d {
                Some(size) => size.to_string(),
                None => "?".to_string(),
            })
            .collect();

        let mut result = format!(
            "{}[{}]",
            self.format_type_ref(desc.elem),
            dims_str.join(", ")
        );

        if desc.is_param {
            result.push_str(" param");
        }
        if desc.is_const {
            result.push_str(" const");
        }

        result
    }

    /// 格式化数组初始化
    pub fn format_array_init(&self, init: &ArrayInit) -> String {
        match init {
            ArrayInit::Zero => "zeroinit".to_string(),
            ArrayInit::Undef => "undef".to_string(),
            ArrayInit::List { vals } => {
                let vals_str: Vec<_> = vals.iter().map(|v| self.format_value(v)).collect();
                format!("{{ {} }}", vals_str.join(", "))
            }
        }
    }

    /// 收集函数中使用的外部函数
    fn collect_used_externals(
        &self,
        func: &Function,
        used_externals: &mut std::collections::HashSet<String>,
    ) {
        for (_, block) in func.blocks.iter() {
            for inst_ref in &block.insts {
                if let Some(inst_data) = func.insts.insts.get(*inst_ref) {
                    if let Instruction::Call { func: func_ref, .. } = &inst_data.inst {
                        if let Some(called_func) = self.functions.get(*func_ref) {
                            if called_func.is_external {
                                used_externals.insert(called_func.name.clone());
                            }
                        }
                    }
                }
            }
        }
    }
}

//==============================================================================
// 独立格式化函数
//==============================================================================

/// 格式化函数（独立函数版本）
pub fn format_function_standalone(
    func: &Function,
    types: &TypePool,
    functions: &RefMap<FunctionRef, Function>,
    globals: &RefMap<GlobalRef, Global>,
) -> String {
    let mut result = String::new();

    // 函数签名
    write!(&mut result, "    function {}(", func.name).unwrap();

    // 参数列表
    let params: Vec<_> = func
        .signature
        .params
        .iter()
        .enumerate()
        .map(|(i, ty)| format!("arg.{}: {}", i, format_type_standalone(types, *ty)))
        .collect();
    write!(&mut result, "{}", params.join(", ")).unwrap();

    // 返回类型
    write!(
        &mut result,
        ") -> {}",
        format_type_standalone(types, func.signature.ret)
    )
    .unwrap();

    // 外部函数只显示声明
    if func.is_external {
        writeln!(&mut result, ";").unwrap();
        return result;
    }

    // 内部函数显示完整函数体
    writeln!(&mut result, " {{").unwrap();

    // SSA 构造信息（调试用）
    if let Some(info) = &func.ssa_construction_info {
        writeln!(&mut result, "        # SSA 构造信息:").unwrap();
        if !info.undef_vars.is_empty() {
            writeln!(&mut result, "        # 未定义变量:").unwrap();
            for (block, vars) in &info.undef_vars {
                writeln!(&mut result, "        #   {}: {:?}", block, vars).unwrap();
            }
        }
        writeln!(&mut result).unwrap();
    }

    // 输出所有基本块
    for (block_ref, block) in func.blocks.iter() {
        write!(
            &mut result,
            "{}",
            format_basic_block_standalone(block_ref, block, func, types, functions, globals)
        )
        .unwrap();
    }

    writeln!(&mut result, "    }}").unwrap();
    result
}

/// 格式化基本块（独立函数版本）
pub fn format_basic_block_standalone(
    block_ref: BasicBlockRef,
    block: &BasicBlock,
    func: &Function,
    types: &TypePool,
    functions: &RefMap<FunctionRef, Function>,
    globals: &RefMap<GlobalRef, Global>,
) -> String {
    let mut result = String::new();

    // 块标签和参数
    write!(&mut result, "    {}:", block_ref).unwrap();

    // BlockParam（Phi 节点）
    if !block.params.is_empty() {
        write!(&mut result, "(").unwrap();
        let params: Vec<_> = block
            .params
            .iter()
            .enumerate()
            .map(|(i, ty)| format!("p{}: {}", i, format_type_standalone(types, *ty)))
            .collect();
        write!(&mut result, "{}", params.join(", ")).unwrap();
        write!(&mut result, ")").unwrap();
    }

    writeln!(&mut result).unwrap();

    // 普通指令
    for inst_ref in &block.insts {
        if let Some(inst_data) = func.insts.insts.get(*inst_ref) {
            writeln!(
                &mut result,
                "{}",
                format_instruction_standalone(*inst_ref, inst_data, types, functions, globals)
            )
            .unwrap();
        }
    }

    // 终结指令
    writeln!(
        &mut result,
        "{}",
        format_terminator_standalone(&block.terminator, globals)
    )
    .unwrap();

    result
}

/// 格式化指令（独立函数版本）
pub fn format_instruction_standalone(
    inst_ref: InstructionRef,
    inst_data: &InstData,
    types: &TypePool,
    functions: &RefMap<FunctionRef, Function>,
    globals: &RefMap<GlobalRef, Global>,
) -> String {
    let result_str = format!("%inst.{}", inst_ref);

    match &inst_data.inst {
        Instruction::Binary { op, lhs, rhs } => {
            format!(
                "        {} = {} {} {}",
                result_str,
                format_value_standalone(lhs, globals),
                op,
                format_value_standalone(rhs, globals)
            )
        }
        Instruction::Unary { op, val } => {
            format!(
                "        {} = {} {}",
                result_str,
                op,
                format_value_standalone(val, globals)
            )
        }
        Instruction::Call {
            func: func_ref,
            args,
        } => {
            let args_str: Vec<_> = args
                .iter()
                .map(|arg| format_value_standalone(arg, globals))
                .collect();
            let func_name = functions
                .get(*func_ref)
                .map(|f| f.name.as_str())
                .unwrap_or("unknown");
            format!(
                "        {} = call @{}({})",
                result_str,
                func_name,
                args_str.join(", ")
            )
        }
        Instruction::Cast { val, to } => {
            format!(
                "        {} = cast {} to {}",
                result_str,
                format_value_standalone(val, globals),
                format_type_standalone(types, *to)
            )
        }
        Instruction::GlobalGet { mem, global } => {
            format!(
                "        {} = global.get {} {}",
                result_str,
                format_value_standalone(mem, globals),
                format_value_standalone(global, globals)
            )
        }
        Instruction::GlobalSet { mem, global, value } => {
            format!(
                "        global.set {} {} = {}",
                format_value_standalone(mem, globals),
                format_value_standalone(global, globals),
                format_value_standalone(value, globals)
            )
        }
        Instruction::ArrayAlloc { mem, desc, init } => {
            format!(
                "        {} = array.alloc {} {} {}",
                result_str,
                format_value_standalone(mem, globals),
                format_array_desc_standalone(desc, types),
                format_array_init_standalone(init, globals)
            )
        }
        Instruction::ArrayGet { mem, ptr, indices } => {
            let indices_str: Vec<_> = indices
                .iter()
                .map(|idx| format_value_standalone(idx, globals))
                .collect();
            format!(
                "        {} = array.get {} {} [{}]",
                result_str,
                format_value_standalone(mem, globals),
                format_value_standalone(ptr, globals),
                indices_str.join(", ")
            )
        }
        Instruction::ArrayPut {
            mem,
            ptr,
            indices,
            value,
        } => {
            let indices_str: Vec<_> = indices
                .iter()
                .map(|idx| format_value_standalone(idx, globals))
                .collect();
            format!(
                "        {} = array.put {} {} [{}] = {}",
                result_str,
                format_value_standalone(mem, globals),
                format_value_standalone(ptr, globals),
                indices_str.join(", "),
                format_value_standalone(value, globals)
            )
        }
    }
}

/// 格式化终结指令（独立函数版本）
pub fn format_terminator_standalone(
    terminator: &Terminator,
    globals: &RefMap<GlobalRef, Global>,
) -> String {
    match terminator {
        Terminator::Jump { target, args } => {
            if args.is_empty() {
                format!("        jump {}", target)
            } else {
                let args_str: Vec<_> = args
                    .iter()
                    .map(|arg| format_value_standalone(arg, globals))
                    .collect();
                format!("        jump {}({})", target, args_str.join(", "))
            }
        }
        Terminator::Branch {
            cond,
            then_target,
            then_args,
            else_target,
            else_args,
        } => {
            let mut result = format!("        branch {} ", format_value_standalone(cond, globals));

            // then 分支
            result.push_str("then ");
            result.push_str(&then_target.to_string());
            if !then_args.is_empty() {
                let args_str: Vec<_> = then_args
                    .iter()
                    .map(|arg| format_value_standalone(arg, globals))
                    .collect();
                result.push_str(&format!("({})", args_str.join(", ")));
            }

            // else 分支
            result.push_str(" else ");
            result.push_str(&else_target.to_string());
            if !else_args.is_empty() {
                let args_str: Vec<_> = else_args
                    .iter()
                    .map(|arg| format_value_standalone(arg, globals))
                    .collect();
                result.push_str(&format!("({})", args_str.join(", ")));
            }

            result
        }
        Terminator::Return { value } => match value {
            None => "        return".to_string(),
            Some(val) => format!("        return {}", format_value_standalone(val, globals)),
        },
        Terminator::Unreachable => "        unreachable".to_string(),
    }
}

/// 格式化值（独立函数版本，带全局变量名称）
pub fn format_value_standalone(val: &Value, globals: &RefMap<GlobalRef, Global>) -> String {
    match val {
        Value::GlobalSymbol { sym: global_ref } => {
            if let Some(global) = globals.get(*global_ref) {
                format!("@{}", global.name)
            } else {
                format!("@{}", global_ref)
            }
        }
        _ => val.to_string(),
    }
}

/// 格式化类型（独立函数版本）
pub fn format_type_standalone(types: &TypePool, ty_ref: TypeRef) -> String {
    match types.types.get(ty_ref) {
        Some(TypeData::Unit) => "unit".to_string(),
        Some(TypeData::Bool) => "bool".to_string(),
        Some(TypeData::Int32) => "i32".to_string(),
        Some(TypeData::Float32) => "f32".to_string(),
        Some(TypeData::ArrayPtr { elem, dims }) => {
            let dims_str: Vec<_> = dims
                .iter()
                .map(|d| match d {
                    Some(size) => size.to_string(),
                    None => "?".to_string(),
                })
                .collect();
            format!(
                "ptr<{}[{}]>",
                format_type_standalone(types, *elem),
                dims_str.join(", ")
            )
        }
        None => format!("unknown_type_{}", ty_ref),
    }
}

/// 格式化数组描述（独立函数版本）
pub fn format_array_desc_standalone(desc: &ArrayDesc, types: &TypePool) -> String {
    let dims_str: Vec<_> = desc
        .dims
        .iter()
        .map(|d| match d {
            Some(size) => size.to_string(),
            None => "?".to_string(),
        })
        .collect();

    let mut result = format!(
        "{}[{}]",
        format_type_standalone(types, desc.elem),
        dims_str.join(", ")
    );

    if desc.is_param {
        result.push_str(" param");
    }
    if desc.is_const {
        result.push_str(" const");
    }

    result
}

/// 格式化数组初始化（独立函数版本）
pub fn format_array_init_standalone(
    init: &ArrayInit,
    globals: &RefMap<GlobalRef, Global>,
) -> String {
    match init {
        ArrayInit::Zero => "zeroinit".to_string(),
        ArrayInit::Undef => "undef".to_string(),
        ArrayInit::List { vals } => {
            let vals_str: Vec<_> = vals
                .iter()
                .map(|v| format_value_standalone(v, globals))
                .collect();
            format!("{{ {} }}", vals_str.join(", "))
        }
    }
}

//==============================================================================
// 调试格式化器
//==============================================================================

/// 用于调试的详细格式化器
pub struct DebugFormatter<'a> {
    pub module: &'a Module,
    pub show_types: bool,
    pub show_ssa_info: bool,
    pub show_metadata: bool,
}

impl<'a> DebugFormatter<'a> {
    pub fn new(module: &'a Module) -> Self {
        Self {
            module,
            show_types: true,
            show_ssa_info: true,
            show_metadata: false,
        }
    }

    pub fn with_metadata(mut self, show_metadata: bool) -> Self {
        self.show_metadata = show_metadata;
        self
    }

    pub fn format(&self) -> String {
        let mut result = String::new();
        writeln!(&mut result, "=== SSA IR 调试输出 ===").unwrap();
        writeln!(&mut result, "模块: {}", self.module.name).unwrap();
        writeln!(&mut result).unwrap();

        // 类型信息
        if self.show_types {
            writeln!(&mut result, "类型池:").unwrap();
            writeln!(&mut result, "    unit_t: {}", self.module.types.unit_t).unwrap();
            writeln!(&mut result, "    bool_t: {}", self.module.types.bool_t).unwrap();
            writeln!(&mut result, "    int32_t: {}", self.module.types.int32_t).unwrap();
            writeln!(
                &mut result,
                "    float32_t: {}",
                self.module.types.float32_t
            )
            .unwrap();
            writeln!(&mut result).unwrap();
        }

        // 全局变量
        if !self.module.globals.is_empty() {
            writeln!(&mut result, "全局变量:").unwrap();
            for (global_ref, global) in self.module.globals.iter() {
                writeln!(
                    &mut result,
                    "    {} ({}): {} = {}",
                    global.name,
                    global_ref,
                    self.module.format_type_ref(global.ty),
                    self.module.format_global_init(&global.init)
                )
                .unwrap();
            }
            writeln!(&mut result).unwrap();
        }

        // 函数
        for (func_ref, func) in self.module.functions.iter() {
            writeln!(&mut result, "函数 '{}' (ref: {})", func.name, func_ref).unwrap();

            if self.show_ssa_info {
                if let Some(info) = &func.ssa_construction_info {
                    writeln!(&mut result, "    SSA 构造信息:").unwrap();
                    writeln!(&mut result, "        变量总数: {}", info.variables.len()).unwrap();
                    writeln!(
                        &mut result,
                        "        有未定义变量的块数: {}",
                        info.undef_vars.len()
                    )
                    .unwrap();
                    writeln!(
                        &mut result,
                        "        已填充块数: {}",
                        info.filled_blocks.len()
                    )
                    .unwrap();
                    writeln!(&mut result).unwrap();
                }
            }

            writeln!(&mut result, "{}", self.module.format_function(func)).unwrap();
            writeln!(&mut result).unwrap();
        }

        result
    }
}

//==============================================================================
// Display trait 实现
//==============================================================================

impl fmt::Display for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.format_module())
    }
}
