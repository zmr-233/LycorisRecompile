// 使用 #[path] 属性来指定模块的具体路径
#[path = "../src/lexer/config.rs"]
pub mod config;

#[path = "../src/lexer/error.rs"]
pub mod error;

#[path = "../src/lexer/lexer_impl.rs"]
pub mod lexer_impl;

#[path = "../src/lexer/token.rs"]
pub mod token;

// 重新导出主要类型，使测试文件能够像 `use lexer::Lexer;` 这样使用
pub use self::config::LexerConfig;
pub use self::error::LexerError;
pub use self::lexer_impl::Lexer;
pub use self::token::{Token, TokenType};
