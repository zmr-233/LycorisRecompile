//! 含有内存令牌的高阶形式优化
//!
//! opts1 所有数组操作均为ArrayGet/Put的高级形式所进行的优化
//!

pub mod inline;
pub mod remove_unreach;
pub mod licm;

pub use inline::Inliner;
pub use remove_unreach::remove_unreach;

use super::*;
