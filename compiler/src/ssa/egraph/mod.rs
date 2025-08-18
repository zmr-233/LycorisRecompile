use crate::{
    prelude::CEResult,
    ssa::{CoreContext, FuncContext},
};

pub mod datatype;
pub use datatype::Egraph;
pub mod canonicalize;
pub mod elaborate;

const REWRITE_ITERS: usize = 100000;

pub fn egraph(func_ctx: &mut FuncContext, core_ctx: &mut CoreContext) -> CEResult<()> {
    let mut ctx = EgraphCtx::new(func_ctx, core_ctx);
    ctx.init_egraph()?;
    ctx.saturate()?;
    ctx.elaborate()?;
    Ok(())
}

pub struct EgraphCtx<'a> {
    egraph: Egraph,
    func_ctx: &'a mut FuncContext,
    core_ctx: &'a mut CoreContext,
}

impl<'a> EgraphCtx<'a> {
    pub fn new(func_ctx: &'a mut FuncContext, core_ctx: &'a mut CoreContext) -> Self {
        Self {
            egraph: Egraph::new(),
            func_ctx,
            core_ctx,
        }
    }
}
