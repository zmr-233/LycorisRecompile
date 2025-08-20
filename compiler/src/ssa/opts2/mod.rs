//! 暴露低级地址计算的优化
//!
//! opts2 所有数组操作均为Alloc/Load/Store的低级地址操作

pub mod addr_expand;
pub use addr_expand::AddressExpander;

pub mod licm;
pub use licm::run_licm_on_all_funcs as licm;

pub mod GCSE;
pub use GCSE::run_gcse as gcse;

pub mod RLE;
pub use RLE::run_rle as rle;

pub mod tail_fmt;
pub use tail_fmt::tail_call_formatter as tail_fmt;

pub mod tail_elim;
pub use tail_elim::tail_elim;

pub mod DCE;
pub use DCE::run_dce as dce;
pub use DCE::run_interprocedural_dce as dce_onall;

pub mod function_simplification;
pub use function_simplification::run_function_simplification;

pub mod peephole;
pub use peephole::run_peephole as peephole;

pub mod partial_eval; // 在peephole中被使用


pub mod dead_store_elim;
pub use dead_store_elim::run_dse as dse;

pub mod GVNHoist;
pub use GVNHoist::run_gvn_hoist_on_all as gvn_hoist_on_all;

