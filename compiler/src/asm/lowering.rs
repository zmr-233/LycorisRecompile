//! ISLE Context trait实现 - SSA IR到汇编的指令选择
//!
//! # ⚠️ 极其重要的安全指南 ⚠️
//!
//! ## RefMap 使用规则 - 生命攸关！
//!
//! **危险警告**: RefMap 的 key 带有版本号，错误使用会导致灾难性的引用断裂！
//!
//! ### 🔥 核心原理：
//! - RefMap 的每个 key 都有唯一的版本号
//! - `insert()` 总是生成新的版本号，即使内容完全相同
//! - 这会导致所有旧的引用失效，造成数据损坏或崩溃
//!
//! ### ✅ 安全使用：
//! - **`intern(&val)`** - 查找现有值或创建新值，返回稳定的引用（推荐）
//! - **`intern_owned(val)`** - 同上，但接受拥有的值（小型类型）
//! - **`find(&val)`** - 只查找，不创建（只读查询）
//!
//! ### ❌ 极度危险：
//! - **`insert(val)`** - 🚫 **绝对禁止在 ISLE Context 中使用！**
//!   - 总是创建新key，破坏现有引用
//!   - 导致类型系统不一致
//!   - 可能造成运行时崩溃
//!
//! ### 🎯 ISLE 特殊限制：
//! - ISLE 无法传递引用类型，所有转换方法必须接受值参数
//! - 但内部实现必须使用 `intern()` 来避免重复和引用断裂
//! - 这是为什么所有 `ref_from_xxx()` 方法都使用 `intern()` 的原因
//!
//! ### 📐 性能优化指南：
//! - **大型类型 (>8字节)**: `TypeData`(16字节), `Vec<_>`(24字节) → `intern(&val)`
//! - **小型类型 (≤8字节)**: 基本数值, 单个引用 → `intern_owned(val)`
//!
//! ### 💡 实际示例：
//! ```rust
//! // ✅ 正确 - ISLE Context 方法实现
//! fn ref_from_type_data(&mut self, type_data: &TypeData) -> TypeRef {
//!     self.pool_mut().types.intern(type_data)  // 复用现有或创建新的
//! }
//!
//! // ❌ 错误 - 会破坏所有现有引用！
//! fn ref_from_type_data(&mut self, type_data: &TypeData) -> TypeRef {
//!     self.pool_mut().types.insert(*type_data)  // 🚫 引用断裂！
//! }
//!
//! // ✅ 正确 - 大型类型使用引用
//! self.value_vecs.intern(&values)              // Vec<Value> 24字节
//!
//! // ✅ 正确 - 小型类型可以传值（但引用版本更统一）
//! self.types.intern(&TypeData::Int32)          // TypeData 16字节
//! ```
//!
//! ### 🚨 检查清单：
//! 1. 所有 `ref_from_xxx()` 方法必须使用 `intern()`
//! 2. 绝不使用 `insert()` 除非创建真正独特的新实体
//! 3. 优先使用引用版本以获得最佳性能
//! 4. 当你不确定时，永远选择 `intern()` 而不是 `insert()`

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

    /// ArrayMemRef到ArrayMem的转换
    fn ref_to_array_mem(&mut self, mem_ref: ArrayMemRef) -> ArrayMem {
        self.pool().array_mems[mem_ref].clone()
    }

    /// ArrayMem到ArrayMemRef的转换
    fn ref_from_array_mem(&mut self, array_mem: ArrayMem) -> ArrayMemRef {
        self.pool_mut().array_mems.intern(&array_mem)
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
