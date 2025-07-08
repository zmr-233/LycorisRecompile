use thiserror::Error;

#[derive(Error, Debug)]
pub enum CompileError {
    #[error("Parsing error at {line}:{column} -- {message}")]
    ParseError {
        line: usize,
        column: usize,
        message: String,
    },
    #[error("Lexer error at {line}:{column} -- {message}")]
    LexerError {
        line: usize,
        column: usize,
        message: String,
    },
    #[error("Argument error: {message}")]
    ArgumentError { message: String },
}

impl CompileError {
    pub fn parse_error(line: usize, column: usize, message: impl Into<String>) -> Self {
        Self::ParseError {
            line,
            column,
            message: message.into(),
        }
    }

    pub fn lexer_error(line: usize, column: usize, message: impl Into<String>) -> Self {
        Self::LexerError {
            line,
            column,
            message: message.into(),
        }
    }

    pub fn argument_error(message: impl Into<String>) -> Self {
        Self::ArgumentError {
            message: message.into(),
        }
    }
}
