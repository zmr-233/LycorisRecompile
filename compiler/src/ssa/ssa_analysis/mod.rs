//! SSA分析模块
//!
//! 提供SSA构造所需的各种分析算法：
//! - 支配树 Dominator Tree
//! - 支配边界 Dominance Frontier
//! - 活跃性分析 Liveness Analysis

pub mod ctx;
pub mod dominance_frontier;
pub mod dominator;
pub mod liveness;

pub use ctx::SSAAnalysisContext;
pub use dominance_frontier::DominanceFrontiers;
pub use dominator::DominatorTree;
pub use liveness::LivenessInfo;
