use std::fmt;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum CompilerError {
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

impl CompilerError {
    pub fn parse_error(line: usize, column: usize, message: impl fmt::Display) -> Self {
        Self::ParseError {
            line,
            column,
            message: message.to_string(),
        }
    }

    pub fn lexer_error(line: usize, column: usize, message: impl fmt::Display) -> Self {
        Self::LexerError {
            line,
            column,
            message: message.to_string(),
        }
    }

    pub fn argument_error(message: impl fmt::Display) -> Self {
        Self::ArgumentError {
            message: message.to_string(),
        }
    }
}
