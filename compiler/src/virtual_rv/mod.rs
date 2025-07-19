mod r#impl;
pub mod ir;
mod ir_impl; // 1. 将新文件声明为私有模块
mod translator;

pub use r#impl::SSAToVirtRvPass;
