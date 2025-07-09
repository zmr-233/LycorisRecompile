//! C 语言词法分析器模块
//! # 示例
//!
//! ```
//!mod lexer;
//!
//!use lexer::{Lexer, LexerConfig};
//!
//!fn main() {
//!    let source_code = "int main() { return 0X77; }";
//!    let config = LexerConfig::default();
//!    let lexer = Lexer::new(source_code, config);
//!
//!    for token_result in lexer {
//!        match token_result {
//!            Ok(token) => println!("Token: {:?}", token),
//!            Err(e) => eprintln!("Error: {}", e),
//!        }
//!    }
//!}
//! ```

// 声明子模块
pub mod config;
pub mod error;
pub mod lexer_impl;
pub mod source_manager;
pub mod token;

// 重新导出，方便外部使用
pub use self::config::LexerConfig;
pub use self::error::LexerError;
pub use self::lexer_impl::Lexer;
pub use self::source_manager::SourceManager;
pub use self::token::{Token, TokenType};
