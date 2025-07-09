//| 语法解析

use super::{CompilerContext, CompilerError, CompilerPass, CompilerStage};

#[derive(derive_new::new, Debug)]
pub struct ParserPass;

impl CompilerPass for ParserPass {
    fn name(&self) -> &'static str {
        "parser"
    }
    fn run(&mut self, ctx: &mut CompilerContext) -> Result<(), CompilerError> {
        Err(CompilerError::parse_error(0, 0, "No Implement"))
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::Parser
    }
}
