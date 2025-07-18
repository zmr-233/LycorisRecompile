//! SSA 优化模块
//!
//! 包含各种SSA级别的优化pass

pub mod dead_code_elimit;

pub use dead_code_elimit::DeadCodeEliminator;
