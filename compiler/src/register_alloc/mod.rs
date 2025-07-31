//! 寄存器分配的核心模块。
//!
//! 此模块包含了多种寄存器分配策略（如图着色）以及支持它们所需的
//! 所有分析工具，例如活跃性分析和目标架构信息。

// 1. 将目录中的文件声明为子模块。
//    使用 `pub` 关键字，以便其他模块 (如 virtual_rv_pass) 可以访问它们。
pub mod graph_color;
pub mod graph_color_pass;
pub mod live_interval;
pub mod liveness;
pub mod target_info;

// 2. (推荐) 为了方便，可以将最常用的类型重新导出到此模块的顶层。
//    这样，其他文件就可以使用 `use crate::register_alloc::LiveReg;`
//    而不是 `use crate::register_alloc::liveness::LiveReg;`，使导入更简洁。
pub use graph_color_pass::GraphColorAllocPass;
pub use liveness::LiveReg;
pub use target_info::{PhysicalReg, TargetInfo};
