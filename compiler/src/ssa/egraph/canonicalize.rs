use log::warn;

use super::{EgraphCtx, REWRITE_ITERS};
use crate::{prelude::CEResult, ssa::FuncCursor};

impl<'a> EgraphCtx<'a> {
    pub(super) fn init_egraph(&mut self) -> CEResult<()> {
        let cursor = FuncCursor::new(&mut self.func_ctx.func, self.core_ctx);
        Ok(())
    }

    fn init_egraph_bb(&mut self) -> CEResult<()> {
        Ok(())
    }

    pub(super) fn saturate(&mut self) -> CEResult<()> {
        for _ in 0..REWRITE_ITERS {
            if self.rewrite_once()? {
                continue;
            }
            return Ok(());
        }
        warn!("failed to saturate egraph");
        Ok(())
    }

    /// returns whether egraph has been changed
    fn rewrite_once(&mut self) -> CEResult<bool> {
        Ok(false)
    }
}
