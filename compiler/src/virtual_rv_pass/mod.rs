//! 此模块包含所有在 Virtual RV IR 上运行的编译遍 (Passes)。

pub mod peephole_pass;
pub mod post_alloc_cleanup_pass;
pub mod stack_frame_generation_pass; // 导出新模块

pub use peephole_pass::PeepholePass;
pub use post_alloc_cleanup_pass::PostAllocCleanupPass;
pub use stack_frame_generation_pass::StackLayoutPass; // 导出新 Pass
