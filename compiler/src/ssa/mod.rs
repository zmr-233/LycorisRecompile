//! SSA (Static Single Assignment) 中间表示
//!
//! 基于函数式数组模型的Memory SSA实现，专为SysY2022语言设计。
//!
//! ## 核心特性
//! - 函数式数组建模：数组视为不可变值，每次修改产生新版本
//! - 显式Memory SSA：直接在IR中建模内存版本
//! - 高级数组操作：ArrayAlloc/Get/Put代替低级Load/Store
//! - 简化设计：只保留SysY2022必要特性

pub mod ast_to_ssa;
pub mod ir;
pub mod ir_fmt;
pub mod ir_impl;

#[cfg(test)]
mod ir_test;

// 重新导出核心类型
// pub use ir::{
//     Module, Global, GlobalInit, ConstValue,
//     Function, FunctionSignature, BasicBlock, Terminator,
//     InstPool, InstData, InstMetadata, Instruction,
//     BinaryOp, UnaryOp, ArrayInit,
//     Value, ArrayMem, ArrayDims, ArrayType, AccessPattern, MemoryLocation,
//     TypePool, TypeData,
//     IrDisplay, IrVerify,
// };

// // 重新导出构建器
// pub use ir_impl::{InstBuilder};

// 导出AST到SSA的转换
// pub use ast_to_ssa::AstToSsaPass;
