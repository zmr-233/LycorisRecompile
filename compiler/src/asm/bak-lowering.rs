//! ISLE Context trait实现 - SSA IR到汇编的指令选择
//!

use super::generated::selection::Context;
use super::types::*;
use crate::prelude::*;
use crate::ssa::ir::*;

/// ISLE Context trait的实现
/// Lowering上下文 - 负责SSA IR到汇编的指令选择和lowering
#[derive(Debug)]
pub struct LoweringContext<'a> {
    /// SSA模块的可变引用 - 用于访问和修改IR数据
    pub module: &'a mut Module,
}

impl<'a> LoweringContext<'a> {
    /// 创建新的lowering上下文
    pub fn new(module: &'a mut Module) -> Self {
        Self { module }
    }

    /// 获取RefMapPool的引用
    #[inline]
    fn pool(&self) -> &RefMapPool {
        &self.module.ref_pool
    }

    /// 获取RefMapPool的可变引用
    #[inline]
    fn pool_mut(&mut self) -> &mut RefMapPool {
        &mut self.module.ref_pool
    }
}

impl<'a> Context for LoweringContext<'a> {
    /// 创建Unit值
    fn unit(&mut self) -> Unit {
        Unit
    }

    /// 获取值的类型信息
    fn value_type(&mut self, value: &Value) -> Option<TypeData> {
        // 直接使用Module中的get_value_type_data方法，包装成Option以满足ISLE约束
        Some(self.module.get_value_type_data(value))
    }

    /// 验证u32值为非负数
    fn u32_nonnegative(&mut self, val: u32) -> Option<u32> {
        Some(val) // u32本身就是非负数
    }

    /// 从Value中提取定义它的指令 - ISLE extractor
    fn def_instruction(&mut self, value: &Value) -> Option<Instruction> {
        // 判断是否是 Value::Inst，如果是则提取其中的指令
        match value {
            Value::Inst { inst, .. } => {
                // 从指令引用获取指令数据
                let inst = self.pool().instructions.get(*inst)?;
                Some(*inst)
            }
            _ => None, // 其他类型的Value不是由指令定义的
        }
    }

    /// TypeRef到TypeData的转换
    fn ref_to_type_data(&mut self, type_ref: TypeRef) -> TypeData {
        self.pool().types[type_ref]
    }

    /// TypeData到TypeRef的转换
    fn ref_from_type_data(&mut self, type_data: &TypeData) -> TypeRef {
        self.pool_mut().types.intern(type_data)
    }

    /// GlobalRef到Global的转换
    fn ref_to_global(&mut self, global_ref: GlobalRef) -> Global {
        self.pool().globals[global_ref].clone()
    }

    /// Global到GlobalRef的转换
    fn ref_from_global(&mut self, global: Global) -> GlobalRef {
        self.pool_mut()
            .globals
            .intern_with_string_index_owned(global, |g| &g.name)
    }

    /// FunctionRef到Function的转换
    fn ref_to_function(&mut self, func_ref: FunctionRef) -> Function {
        self.pool().functions[func_ref].clone()
    }

    /// Function到FunctionRef的转换
    fn ref_from_function(&mut self, function: Function) -> FunctionRef {
        self.pool_mut()
            .functions
            .intern_with_string_index_owned(function, |f| &f.name)
    }

    /// BasicBlockRef到BasicBlock的转换
    fn ref_to_basic_block(&mut self, bb_ref: BasicBlockRef) -> BasicBlock {
        self.pool().basic_blocks[bb_ref].clone()
    }

    /// BasicBlock到BasicBlockRef的转换
    fn ref_from_basic_block(&mut self, basic_block: BasicBlock) -> BasicBlockRef {
        self.pool_mut().basic_blocks.intern(&basic_block)
    }

    /// InstructionRef到Instruction的转换
    fn ref_to_instruction(&mut self, inst_ref: InstructionRef) -> Instruction {
        self.pool().instructions[inst_ref]
    }

    /// Instruction到InstructionRef的转换
    fn ref_from_instruction(&mut self, instruction: &Instruction) -> InstructionRef {
        self.pool_mut().instructions.intern(instruction)
    }

    /// ValueVecRef到ValueVec的转换
    fn ref_to_value_vec(&mut self, vec_ref: ValueVecRef) -> ValueVec {
        self.pool().value_vecs[vec_ref].clone()
    }

    /// ValueVec到ValueVecRef的转换
    fn ref_from_value_vec(&mut self, value_vec: ValueVec) -> ValueVecRef {
        self.pool_mut().value_vecs.intern(&value_vec)
    }

    /// U32OptVecRef到U32OptVec的转换
    fn ref_to_u32_opt_vec(&mut self, vec_ref: U32OptVecRef) -> U32OptVec {
        self.pool().type_dims[vec_ref].clone()
    }

    /// U32OptVec到U32OptVecRef的转换
    fn ref_from_u32_opt_vec(&mut self, u32_opt_vec: U32OptVec) -> U32OptVecRef {
        self.pool_mut().type_dims.intern(&u32_opt_vec)
    }
}
