//! SSA IR 格式化输出
//!
//! 主要特点:
//! - 仅仅打印被用到的extern函数的函数声明

use super::ir::*;
use crate::prelude::*;
use std::fmt::{self, Write};

//==============================================================================
// Module Formatter
//==============================================================================

impl Module {
    pub fn format_module(&self) -> String {
        let mut result = String::new();
        writeln!(&mut result, "Module '{}' {{", self.name).unwrap();

        // 输出所有全局变量
        if !self.ref_pool.globals.is_empty() {
            writeln!(&mut result, "    # Global variables:").unwrap();
            for (_global_ref, global) in self.ref_pool.globals.iter() {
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

        for (func_ref, func) in self.ref_pool.functions.iter() {
            if func.is_external {
                all_externals.push((func_ref, func));
            } else {
                definitions.push((func_ref, func));
            }
        }

        // A. 有函数体的函数
        for (i, (func_ref, func)) in definitions.iter().enumerate() {
            if i > 0 {
                writeln!(&mut result).unwrap();
            }
            write!(&mut result, "{}", self.format_function(*func_ref, func)).unwrap();
        }

        // B. 外部函数声明
        let mut used_external_funcs: Vec<_> = all_externals
            .into_iter()
            .filter(|(_, func)| self.used_extfuncs.contains(&func.name))
            .collect();
        used_external_funcs.sort_by(|(_, a), (_, b)| a.name.cmp(&b.name));

        if !used_external_funcs.is_empty() {
            if !definitions.is_empty() {
                writeln!(&mut result).unwrap();
            }
            for (func_ref, func) in used_external_funcs {
                write!(&mut result, "{}", self.format_function(func_ref, func)).unwrap();
            }
        }

        writeln!(&mut result, "}}").unwrap();
        result
    }

    /// 格式化函数
    pub fn format_function(&self, func_ref: FunctionRef, func: &Function) -> String {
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
            ") -> ({})",
            func.signature
                .returns
                .iter()
                .map(|&ty| self.format_type_ref(ty))
                .collect::<Vec<_>>()
                .join(", ")
        )
        .unwrap();

        // 外部函数只显示声明
        if func.is_external {
            writeln!(&mut result, ";").unwrap();
            return result;
        }

        // 内部函数显示完整函数体
        writeln!(&mut result, " {{").unwrap();

        // SSA 构造信息 -- 调试用
        if let Some(info) = self.ref_pool.get_ssa_construct_info(func_ref) {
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
        // 从函数的入口块开始，遍历所有可达的块
        let mut visited = std::collections::HashSet::new();
        let mut worklist = std::collections::VecDeque::new();

        if let Some(_entry_block) = self.ref_pool.basic_blocks.get(func.entry) {
            worklist.push_back(func.entry);
            visited.insert(func.entry);

            while let Some(block_ref) = worklist.pop_front() {
                if let Some(block) = self.ref_pool.basic_blocks.get(block_ref) {
                    write!(
                        &mut result,
                        "{}",
                        self.format_basic_block(block_ref, block, func)
                    )
                    .unwrap();

                    // 添加后继块到工作列表
                    match &block.terminator {
                        Terminator::Jump { target, .. } => {
                            if visited.insert(*target) {
                                worklist.push_back(*target);
                            }
                        }
                        Terminator::Branch {
                            then_target,
                            else_target,
                            ..
                        } => {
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
        for &inst_ref in &block.insts {
            if let Some(inst_data) = self.ref_pool.instructions.get(inst_ref) {
                writeln!(
                    &mut result,
                    "{}",
                    self.format_instruction(inst_ref, inst_data, func)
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
        inst: &Instruction,
        _func: &Function,
    ) -> String {
        // 根据指令类型决定结果格式
        let result_str = match inst {
            Instruction::Call { func, .. } => {
                // Call指令可能有多个返回值
                let func_data = &self.ref_pool.functions[*func];
                let return_count = func_data.signature.returns.len();

                if return_count <= 1 {
                    format!("%inst.{}", inst_ref)
                } else {
                    // 多返回值格式: %inst.N:0, %inst.N:1, ...
                    (0..return_count)
                        .map(|idx| format!("%inst.{}:{}", inst_ref, idx))
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            }
            Instruction::ArrayAlloc { .. } => {
                // ArrayAlloc返回两个值: ptr和token
                format!("%inst.{}:0, %inst.{}:1", inst_ref, inst_ref)
            }
            _ => {
                // 其他指令只有单一返回值
                format!("%inst.{}", inst_ref)
            }
        };

        match inst {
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
                let args_str: Vec<_> = self.ref_pool.value_vecs[*args]
                    .iter()
                    .map(|arg| self.format_value(arg))
                    .collect();
                let func_name = self
                    .ref_pool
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
            Instruction::GlobalScalarGet { global, token } => {
                format!(
                    "        {} = global.get {} ({})",
                    result_str,
                    self.format_value(global),
                    self.format_value(token)
                )
            }
            Instruction::GlobalScalarSet { global, value, token } => {
                format!(
                    "        {} = global.set {} = {} ({})",
                    result_str,
                    self.format_value(global),
                    self.format_value(value),
                    self.format_value(token)
                )
            }
            Instruction::ArrayAlloc {
                elem,
                dims,
                is_const,
                mem_loc,
                init,
            } => {
                let dims_str = self.ref_pool.type_dims[*dims]
                    .iter()
                    .map(|d| match d {
                        Some(val) => val.to_string(),
                        None => "?".to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "        {} = array.alloc {}[{}] {} {:?} {}",
                    result_str,
                    self.format_type_ref(*elem),
                    dims_str,
                    if *is_const { "const" } else { "mut" },
                    mem_loc,
                    self.format_array_init(init)
                )
            }
            Instruction::ArrayGet { ptr, indices, token } => {
                let indices_str: Vec<_> = self.ref_pool.value_vecs[*indices]
                    .iter()
                    .map(|idx| self.format_value(idx))
                    .collect();
                format!(
                    "        {} = array.get {} [{}] ({})",
                    result_str,
                    self.format_value(ptr),
                    indices_str.join(", "),
                    self.format_value(token)
                )
            }
            Instruction::ArrayPut {
                ptr,
                indices,
                value,
                token,
            } => {
                let indices_str: Vec<_> = self.ref_pool.value_vecs[*indices]
                    .iter()
                    .map(|idx| self.format_value(idx))
                    .collect();
                format!(
                    "        {} = array.put {} [{}] = {} ({})",
                    result_str,
                    self.format_value(ptr),
                    indices_str.join(", "),
                    self.format_value(value),
                    self.format_value(token)
                )
            }
            Instruction::ArraySlice { ptr, sdims } => {
                let sdims_str = self.ref_pool.value_vecs[*sdims]
                    .iter()
                    .map(|val| self.format_value(val))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "        {} = array.slice {} [{}]",
                    result_str,
                    self.format_value(ptr),
                    sdims_str
                )
            }
        }
    }

    /// 格式化终结指令
    pub fn format_terminator(&self, terminator: &Terminator) -> String {
        match terminator {
            Terminator::Jump { target, args } => {
                if self.ref_pool.value_vecs[*args].is_empty() {
                    format!("        jump {}", target)
                } else {
                    let args_str: Vec<_> = self.ref_pool.value_vecs[*args]
                        .iter()
                        .map(|arg| self.format_value(arg))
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
                let mut result = format!("        branch {} ", self.format_value(cond));

                // then 分支
                result.push_str("then ");
                result.push_str(&then_target.to_string());
                if !self.ref_pool.value_vecs[*then_args].is_empty() {
                    let args_str: Vec<_> = self.ref_pool.value_vecs[*then_args]
                        .iter()
                        .map(|arg| self.format_value(arg))
                        .collect();
                    result.push_str(&format!("({})", args_str.join(", ")));
                }

                // else 分支
                result.push_str(" else ");
                result.push_str(&else_target.to_string());
                if !self.ref_pool.value_vecs[*else_args].is_empty() {
                    let args_str: Vec<_> = self.ref_pool.value_vecs[*else_args]
                        .iter()
                        .map(|arg| self.format_value(arg))
                        .collect();
                    result.push_str(&format!("({})", args_str.join(", ")));
                }

                result
            }
            Terminator::Return { returns } => {
                let return_vals = &self.ref_pool.value_vecs[*returns];
                if return_vals.is_empty() {
                    "        return".to_string()
                } else {
                    let vals_str = return_vals
                        .iter()
                        .map(|val| self.format_value(val))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("        return ({})", vals_str)
                }
            }
            Terminator::Unreachable => "        unreachable".to_string(),
        }
    }

    /// 格式化值（带全局变量名称）
    pub fn format_value(&self, val: &Value) -> String {
        match val {
            Value::GlobalSymbol {
                sym: global_ref, ..
            } => {
                if let Some(global) = self.ref_pool.globals.get(*global_ref) {
                    format!("@{}", global.name)
                } else {
                    format!("@{}", global_ref)
                }
            }
            Value::Inst { inst, idx, .. } => {
                if *idx == 0 {
                    format!("%inst.{}", inst)
                } else {
                    format!("%inst.{}:{}", inst, idx)
                }
            }
            Value::FnParam { idx, .. } => {
                format!("%arg.{}", idx)
            }
            Value::BlockParam { block, idx, .. } => {
                format!("%bb{}.{}", block, idx)
            }
            _ => val.to_string(),
        }
    }

    /// 格式化类型引用
    pub fn format_type_ref(&self, ty_ref: TypeRef) -> String {
        match self.get_ty(ty_ref) {
            TypeData::Unit => "unit".to_string(),
            TypeData::Bool => "bool".to_string(),
            TypeData::Int32 => "i32".to_string(),
            TypeData::Float32 => "f32".to_string(),
            TypeData::ArrayPtr { elem, dims, .. } => {
                let dims_vec = self.get_dims(*dims);
                let dims_str: Vec<_> = dims_vec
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
            TypeData::MemToken => "token".to_string(),
        }
    }

    /// 格式化全局初始值
    pub fn format_global_init(&self, init: &ArrayInit) -> String {
        match init {
            ArrayInit::Zero => "zeroinit".to_string(),
            ArrayInit::Undef => "undef".to_string(),
            ArrayInit::List { vals } => {
                let vals_str: Vec<_> = self.ref_pool.value_vecs[*vals]
                    .iter()
                    .map(|v| self.format_value(v))
                    .collect();
                format!("{{ {} }}", vals_str.join(", "))
            }
        }
    }

    /// 格式化数组初始化
    pub fn format_array_init(&self, init: &ArrayInit) -> String {
        match init {
            ArrayInit::Zero => "zeroinit".to_string(),
            ArrayInit::Undef => "undef".to_string(),
            ArrayInit::List { vals } => {
                let vals_str: Vec<_> = self.ref_pool.value_vecs[*vals]
                    .iter()
                    .map(|v| self.format_value(v))
                    .collect();
                format!("{{ {} }}", vals_str.join(", "))
            }
        }
    }
}

//==============================================================================
// 独立格式化函数 - 暂时注释掉直到架构修复
//==============================================================================

// TODO: 所有独立格式化函数需要重新设计以适应新的RefMapPool架构
// 在新架构中，Function不再直接包含blocks和insts，这些都在RefMapPool中管理

/*

/// 格式化函数（独立函数版本）
pub fn format_function_standalone(
    func_ref: FunctionRef,
    func: &Function,
    module: &Module,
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
        .map(|(i, ty)| format!("arg.{}: {}", i, format_type_standalone(module, *ty)))
        .collect();
    write!(&mut result, "{}", params.join(", ")).unwrap();

    // 返回类型
    write!(
        &mut result,
        ") -> {}",
        format_type_standalone(module, func.signature.ret)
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
    if let Some(info) = module.ref_pool.get_ssa_construction_info(func_ref) {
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
            format_basic_block_standalone(block_ref, block, func, module)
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
    module: &Module,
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
            .map(|(i, ty)| format!("p{}: {}", i, format_type_standalone(module, *ty)))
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
                format_instruction_standalone(*inst_ref, inst_data, module)
            )
            .unwrap();
        }
    }

    // 终结指令
    writeln!(
        &mut result,
        "{}",
        format_terminator_standalone(&block.terminator, module)
    )
    .unwrap();

    result
}

/// 格式化指令（独立函数版本）
pub fn format_instruction_standalone(
    inst_ref: InstructionRef,
    inst_data: &InstData,
    module: &Module,
) -> String {
    let result_str = format!("%inst.{}", inst_ref);

    match &inst_data.inst {
        Instruction::Binary { op, lhs, rhs } => {
            format!(
                "        {} = {} {} {}",
                result_str,
                format_value_standalone(lhs, module),
                op,
                format_value_standalone(rhs, module)
            )
        }
        Instruction::Unary { op, val } => {
            format!(
                "        {} = {} {}",
                result_str,
                op,
                format_value_standalone(val, module)
            )
        }
        Instruction::Call {
            func: func_ref,
            args,
        } => {
            let args_str: Vec<_> = args
                .iter()
                .map(|arg| format_value_standalone(arg, module))
                .collect();
            let func_name = module.ref_pool.functions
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
                format_value_standalone(val, module),
                format_type_standalone(module, *to)
            )
        }
        Instruction::GlobalGet { mem, global } => {
            format!(
                "        {} = global.get {} {}",
                result_str,
                format_value_standalone(mem, module),
                format_value_standalone(global, module)
            )
        }
        Instruction::GlobalSet { mem, global, value } => {
            format!(
                "        global.set {} {} = {}",
                format_value_standalone(mem, module),
                format_value_standalone(global, module),
                format_value_standalone(value, module)
            )
        }
        Instruction::ArrayAlloc { mem, desc, init } => {
            format!(
                "        {} = array.alloc {} {} {}",
                result_str,
                format_value_standalone(mem, module),
                format_array_desc_standalone(desc, module),
                format_array_init_standalone(init, module)
            )
        }
        Instruction::ArrayGet { mem, ptr, indices } => {
            let indices_str: Vec<_> = indices
                .iter()
                .map(|idx| format_value_standalone(idx, module))
                .collect();
            format!(
                "        {} = array.get {} {} [{}]",
                result_str,
                format_value_standalone(mem, module),
                format_value_standalone(ptr, module),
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
                .map(|idx| format_value_standalone(idx, module))
                .collect();
            format!(
                "        {} = array.put {} {} [{}] = {}",
                result_str,
                format_value_standalone(mem, module),
                format_value_standalone(ptr, module),
                indices_str.join(", "),
                format_value_standalone(value, module)
            )
        }
    }
}

/// 格式化终结指令（独立函数版本）
pub fn format_terminator_standalone(
    terminator: &Terminator,
    module: &Module,
) -> String {
    match terminator {
        Terminator::Jump { target, args } => {
            if args.is_empty() {
                format!("        jump {}", target)
            } else {
                let args_str: Vec<_> = args
                    .iter()
                    .map(|arg| format_value_standalone(arg, module))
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
            let mut result = format!("        branch {} ", format_value_standalone(cond, module));

            // then 分支
            result.push_str("then ");
            result.push_str(&then_target.to_string());
            if !then_args.is_empty() {
                let args_str: Vec<_> = then_args
                    .iter()
                    .map(|arg| format_value_standalone(arg, module))
                    .collect();
                result.push_str(&format!("({})", args_str.join(", ")));
            }

            // else 分支
            result.push_str(" else ");
            result.push_str(&else_target.to_string());
            if !else_args.is_empty() {
                let args_str: Vec<_> = else_args
                    .iter()
                    .map(|arg| format_value_standalone(arg, module))
                    .collect();
                result.push_str(&format!("({})", args_str.join(", ")));
            }

            result
        }
        Terminator::Return { returns } => {
            let return_vals = &module.ref_pool.value_vecs[*returns];
            if return_vals.is_empty() {
                "        return".to_string()
            } else {
                let vals_str = return_vals
                    .iter()
                    .map(|val| format_value_standalone(val, module))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("        return ({})", vals_str)
            }
        },
        Terminator::Unreachable => "        unreachable".to_string(),
    }
}

/// 格式化值（独立函数版本，带全局变量名称）
pub fn format_value_standalone(val: &Value, module: &Module) -> String {
    match val {
        Value::GlobalSymbol { sym: global_ref, .. } => {
            if let Some(global) = module.ref_pool.globals.get(*global_ref) {
                format!("@{}", global.name)
            } else {
                format!("@{}", global_ref)
            }
        }
        Value::Inst { inst, idx, .. } => {
            if *idx == 0 {
                format!("%inst.{}", inst)
            } else {
                format!("%inst.{}:{}", inst, idx)
            }
        }
        _ => val.to_string(),
    }
}

/// 格式化类型（独立函数版本）
pub fn format_type_standalone(module: &Module, ty_ref: TypeRef) -> String {
    match module.get_ty(ty_ref) {
        TypeData::Unit => "unit".to_string(),
        TypeData::Bool => "bool".to_string(),
        TypeData::Int32 => "i32".to_string(),
        TypeData::Float32 => "f32".to_string(),
        TypeData::ArrayPtr { elem, dims, .. } => {
            let dims_vec = module.get_dims(*dims);
            let dims_str: Vec<_> = dims_vec
                .iter()
                .map(|d| match d {
                    Some(size) => size.to_string(),
                    None => "?".to_string(),
                })
                .collect();
            format!(
                "ptr<{}[{}]>",
                format_type_standalone(module, *elem),
                dims_str.join(", ")
            )
        }
    }
}

/// 格式化数组描述（独立函数版本）
pub fn format_array_desc_standalone(desc: &ArrayDesc, module: &Module) -> String {
    let dims_vec = module.get_dims(desc.dims);
    let dims_str: Vec<_> = dims_vec
        .iter()
        .map(|d| match d {
            Some(size) => size.to_string(),
            None => "?".to_string(),
        })
        .collect();

    let mut result = format!(
        "{}[{}]",
        format_type_standalone(module, desc.elem),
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
    module: &Module,
) -> String {
    match init {
        ArrayInit::Zero => "zeroinit".to_string(),
        ArrayInit::Undef => "undef".to_string(),
        ArrayInit::List { vals } => {
            let vals_str: Vec<_> = vals
                .iter()
                .map(|v| format_value_standalone(v, module))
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
            writeln!(&mut result, "    unit_t: {}", self.module.unit_t).unwrap();
            writeln!(&mut result, "    bool_t: {}", self.module.bool_t).unwrap();
            writeln!(&mut result, "    int32_t: {}", self.module.int32_t).unwrap();
            writeln!(
                &mut result,
                "    float32_t: {}",
                self.module.float32_t
            )
            .unwrap();
            writeln!(&mut result).unwrap();
        }

        // 全局变量
        if !self.ref_pool.globals.is_empty() {
            writeln!(&mut result, "全局变量:").unwrap();
            for (global_ref, global) in self.ref_pool.globals.iter() {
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
        for (func_ref, func) in self.ref_pool.functions.iter() {
            writeln!(&mut result, "函数 '{}' (ref: {})", func.name, func_ref).unwrap();

            if self.show_ssa_info {
                if let Some(info) = self.ref_pool.get_ssa_construction_info(func_ref) {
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

            writeln!(&mut result, "{}", self.module.format_function(func_ref, func)).unwrap();
            writeln!(&mut result).unwrap();
        }

        result
    }
}

*/

//==============================================================================
// Display trait 实现
//==============================================================================

impl fmt::Display for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.format_module())
    }
}
