//! 暴露低级地址计算的优化
//!
//! opts2 所有数组操作均为Alloc/Load/Store的低级地址操作

pub mod addr_expand;
pub use addr_expand::AddressExpander;

pub mod licm;
pub use licm::licm;

pub mod GCSE;
pub use GCSE::run_gcse as gcse;

pub mod RLE;
pub use RLE::run_rle as rle;

pub mod tail_fmt;
pub use tail_fmt::tail_call_formatter as tail_fmt;

pub mod tail_elim;
pub use tail_elim::tail_elim;

pub mod DCE;
pub use DCE::run_dce as dec;

pub mod function_simplification;
pub use function_simplification::run_function_simplification;
