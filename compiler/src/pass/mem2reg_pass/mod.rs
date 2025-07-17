pub mod dominator;
pub mod mem2reg;
pub mod optimizer; // 添加新模块

pub use mem2reg::Mem2RegPass;
pub use optimizer::SSAOptimizerPass; // 导