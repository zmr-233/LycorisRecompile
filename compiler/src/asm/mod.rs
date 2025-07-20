pub mod generated;
pub mod lowering;
pub mod types;

use crate::prelude::*;
use crate::ssa::ir;

#[derive(derive_new::new, Debug)]
pub struct AsmPass {}

impl CompilerPass for AsmPass {
    fn name(&self) -> &'static str {
        "asm"
    }

    fn run(&mut self, ctx: &mut CompilerContext) -> CEResult<()> {
        Ok(())
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::ASM
    }

    fn write_output(
        &self,
        _ctx: &CompilerContext,
        writer: &mut dyn std::io::Write,
    ) -> CEResult<()> {
        unimplemented!();
        Ok(())
    }
}
