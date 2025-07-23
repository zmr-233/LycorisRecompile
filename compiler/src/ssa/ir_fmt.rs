//! SSA IR 格式化输出

use super::ir::*;
use crate::prelude::*;
use std::fmt::{self, Write};

//==============================================================================
// Module Formatter
//==============================================================================

impl Module {
    /// 格式化整个模块
    pub fn format_module(&self) -> String {
        let mut result = String::new();
        writeln!(&mut result, "Module '{}' {{", self.name).unwrap();

        // 输出所有全局变量
        if !self.pool.globals.is_empty() {
            writeln!(&mut result, "    # Global variables:").unwrap();
            for (_global_ref, global) in self.pool.globals.iter() {
                writeln!(
                    &mut result,
                    "    @{} : {} = {}",
                    global.name,
                    self.format_type(global.ty),
                    self.format_global_init(&global.init)
                )
                .unwrap();
            }
            writeln!(&mut result).unwrap();
        }

        // 分离函数定义和声明
        let mut definitions = Vec::new();
        let mut all_externals = Vec::new();

        for (func_ref, func) in self.pool.functions.iter() {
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
    pub fn format_function(&self, func_ref: Func, func: &FuncNode) -> String {
        let mut result = String::new();

        // 函数签名
        write!(&mut result, "    function {}(", func.name).unwrap();

        // 参数列表
        let params: Vec<_> = func
            .signature
            .params
            .iter()
            .enumerate()
            .map(|(i, ty)| format!("arg.{}: {}", i, self.format_type(*ty)))
            .collect();
        write!(&mut result, "{}", params.join(", ")).unwrap();

        // 返回类型
        write!(
            &mut result,
            ") -> ({})",
            func.signature
                .returns
                .iter()
                .map(|&ty| self.format_type(ty))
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

        // 输出所有基本块
        // 从函数的入口块开始，遍历所有可达的块
        let mut visited = std::collections::HashSet::new();
        let mut worklist = std::collections::VecDeque::new();

        if let Some(_entry_block) = self.pool.blocks.get(func.entry) {
            worklist.push_back(func.entry);
            visited.insert(func.entry);

            while let Some(block_ref) = worklist.pop_front() {
                if let Some(block) = self.pool.blocks.get(block_ref) {
                    write!(&mut result, "{}", self.format_block(block_ref, block, func)).unwrap();

                    // 添加后继块到工作列表
                    if let Some(&last_inst) = block.insts.last() {
                        match &self.pool.insts[last_inst] {
                            Instruction::Jump { target, .. } => {
                                if visited.insert(*target) {
                                    worklist.push_back(*target);
                                }
                            }
                            Instruction::Branch {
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
        }

        writeln!(&mut result, "    }}").unwrap();
        result
    }

    /// 格式化基本块
    pub fn format_block(&self, block_ref: Block, block: &BlockNode, _func: &FuncNode) -> String {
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
                .map(|(i, ty)| format!("p{}: {}", i, self.format_type(*ty)))
                .collect();
            write!(&mut result, "{}", params.join(", ")).unwrap();
            write!(&mut result, ")").unwrap();
        }

        writeln!(&mut result).unwrap();

        // 指令
        for &inst_ref in &block.insts {
            if let Some(inst_data) = self.pool.insts.get(inst_ref) {
                writeln!(
                    &mut result,
                    "{}",
                    self.format_instruction(inst_ref, inst_data)
                )
                .unwrap();
            }
        }

        result
    }

    /// 格式化指令
    pub fn format_instruction(&self, inst_ref: Inst, inst: &Instruction) -> String {
        // 根据指令类型决定结果格式
        let result_str = match inst {
            Instruction::Call { func, .. } => {
                // Call指令可能有多个返回值
                let func_data = &self.pool.functions[*func];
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
            Instruction::ArrayPut { .. } | Instruction::GlobalScalarSet { .. } => {
                // 这些指令返回新的token
                format!("%inst.{}", inst_ref)
            }
            Instruction::Binary { .. }
            | Instruction::Unary { .. }
            | Instruction::Cast { .. }
            | Instruction::ArrayGet { .. }
            | Instruction::ArraySlice { .. }
            | Instruction::GlobalScalarGet { .. } => {
                // 单一返回值
                format!("%inst.{}", inst_ref)
            }
            // 终结指令
            Instruction::Jump { .. }
            | Instruction::Branch { .. }
            | Instruction::Return { .. }
            | Instruction::Unreachable => {
                // 终结指令没有返回值
                String::new()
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
            Instruction::Call { func, args } => {
                let args_str: Vec<_> = self.pool.value_vecs[*args]
                    .iter()
                    .map(|arg| self.format_value(arg))
                    .collect();
                let func_name = self
                    .pool
                    .functions
                    .get(*func)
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
                    self.format_type(*to)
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
            Instruction::GlobalScalarSet {
                global,
                value,
                token,
            } => {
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
                let dims_str = self.pool.type_dims[*dims]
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
                    self.format_type(*elem),
                    dims_str,
                    if *is_const { "const" } else { "mut" },
                    mem_loc,
                    self.format_array_init(init)
                )
            }
            Instruction::ArrayGet {
                ptr,
                indices,
                token,
            } => {
                let indices_str: Vec<_> = self.pool.value_vecs[*indices]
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
                let indices_str: Vec<_> = self.pool.value_vecs[*indices]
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
                let sdims_str = self.pool.value_vecs[*sdims]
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
            // 终结指令
            Instruction::Jump { target, args } => {
                if self.pool.value_vecs[*args].is_empty() {
                    format!("        jump {}", target)
                } else {
                    let args_str: Vec<_> = self.pool.value_vecs[*args]
                        .iter()
                        .map(|arg| self.format_value(arg))
                        .collect();
                    format!("        jump {}({})", target, args_str.join(", "))
                }
            }
            Instruction::Branch {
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
                if !self.pool.value_vecs[*then_args].is_empty() {
                    let args_str: Vec<_> = self.pool.value_vecs[*then_args]
                        .iter()
                        .map(|arg| self.format_value(arg))
                        .collect();
                    result.push_str(&format!("({})", args_str.join(", ")));
                }

                // else 分支
                result.push_str(" else ");
                result.push_str(&else_target.to_string());
                if !self.pool.value_vecs[*else_args].is_empty() {
                    let args_str: Vec<_> = self.pool.value_vecs[*else_args]
                        .iter()
                        .map(|arg| self.format_value(arg))
                        .collect();
                    result.push_str(&format!("({})", args_str.join(", ")));
                }

                result
            }
            Instruction::Return { returns } => {
                let return_vals = &self.pool.value_vecs[*returns];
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
            Instruction::Unreachable => "        unreachable".to_string(),
        }
    }

    /// 格式化值（带全局变量名称）
    pub fn format_value(&self, val: &Value) -> String {
        match val {
            Value::GlobalSymbol { sym, .. } => {
                if let Some(global) = self.pool.globals.get(*sym) {
                    format!("@{}", global.name)
                } else {
                    format!("@{}", sym)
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

    /// 格式化类型
    pub fn format_type(&self, ty: Type) -> String {
        match self.get_ty(ty) {
            TypeNode::Unit => "unit".to_string(),
            TypeNode::Bool => "bool".to_string(),
            TypeNode::Int32 => "i32".to_string(),
            TypeNode::Float32 => "f32".to_string(),
            TypeNode::ArrayPtr { elem, dims } => {
                let dims_vec = &self.pool.type_dims[*dims];
                let dims_str: Vec<_> = dims_vec
                    .iter()
                    .map(|d| match d {
                        Some(size) => size.to_string(),
                        None => "?".to_string(),
                    })
                    .collect();
                format!("ptr<{}[{}]>", self.format_type(*elem), dims_str.join(", "))
            }
            TypeNode::MemToken => "token".to_string(),
        }
    }

    /// 格式化全局初始值
    pub fn format_global_init(&self, init: &ArrayInit) -> String {
        match init {
            ArrayInit::Zero => "zeroinit".to_string(),
            ArrayInit::Undef => "undef".to_string(),
            ArrayInit::List { vals } => {
                let vals_str: Vec<_> = self.pool.value_vecs[*vals]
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
                let vals_str: Vec<_> = self.pool.value_vecs[*vals]
                    .iter()
                    .map(|v| self.format_value(v))
                    .collect();
                format!("{{ {} }}", vals_str.join(", "))
            }
        }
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
