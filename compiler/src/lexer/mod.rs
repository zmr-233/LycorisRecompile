//! C 语言词法分析器模块
//! # 示例
//!
//! ```no_run
//! use lycoris_recompile::lexer::{Lexer, LexerConfig};
//!
//! fn main() {
//!     let source_code = "int main() { return 0X77; }";
//!     let config = LexerConfig::default();
//!     let lexer = Lexer::new(source_code, config);
//!
//!     for token_result in lexer {
//!         match token_result {
//!             Ok(token) => println!("Token: {:?}", token),
//!             Err(e) => eprintln!("Error: {}", e),
//!         }
//!     }
//! }
//! ```

// 声明子模块
pub mod config;
pub mod lexer_impl;
pub mod source_manager;
pub mod token;

// 重新导出，方便外部使用
pub use self::config::LexerConfig;
pub use self::lexer_impl::Lexer;
pub use self::source_manager::SourceManager;
pub use self::token::{Token, TokenType};

use super::{CompilerContext, CompilerError, CompilerPass, CompilerStage};

#[derive(derive_new::new, Debug)]
pub struct LexerPass;

impl CompilerPass for LexerPass {
    fn name(&self) -> &'static str {
        "lexer"
    }
    fn run(&mut self, ctx: &mut CompilerContext) -> Result<(), CompilerError> {
        Err(CompilerError::lexer_error(0, 0, "No Implement"))
    }

    fn stage(&self) -> CompilerStage {
        CompilerStage::Lexer
    }
}
