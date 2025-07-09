use std::fmt;

/// 表示词法分析过程中发生的错误
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexerError {
    /// 详细的错误信息
    pub message: String,
    /// 错误发生的行号 (1-based)
    pub line: usize,
    /// 错误发生的列号 (1-based)
    pub column: usize,
}

impl LexerError {// 后续换成统一的Err TODO
    /// 创建一个新的词法分析器错误
    pub fn new(message: impl Into<String>, line: usize, column: usize) -> Self {
        Self {
            message: message.into(),
            line,
            column,
        }
    }
}

impl fmt::Display for LexerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Lexer Error at line {}, column {}: {}",
            self.line, self.column, self.message
        )
    }
}

/// 实现标准库的 `Error` trait
impl std::error::Error for LexerError {}
