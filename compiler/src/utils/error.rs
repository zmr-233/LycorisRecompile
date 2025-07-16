use std::fmt::Display;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum CompilerError {
    #[error("Parsing error at {line}:{col} -- {msg}")]
    ParseError {
        line: usize,
        col: usize,
        msg: String,
    },
    #[error("Lexer error at {line}:{col} -- {msg}")]
    LexerError {
        line: usize,
        col: usize,
        msg: String,
    },
    #[error("Argument error: {msg}")]
    ArgumentError { msg: String },
    #[error("Missing input: {0}")]
    MissingInput(String),
    #[error("Internal error: {0}")]
    Internal(String),
    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),
}

impl CompilerError {
    pub fn parse_error(line: usize, col: usize, msg: impl Display) -> Self {
        Self::ParseError {
            line,
            col,
            msg: msg.to_string(),
        }
    }

    pub fn lexer_error(line: usize, col: usize, msg: impl Display) -> Self {
        Self::LexerError {
            line,
            col,
            msg: msg.to_string(),
        }
    }

    pub fn argument_error(msg: impl Display) -> Self {
        Self::ArgumentError {
            msg: msg.to_string(),
        }
    }
}

pub type CEResult<V> = Result<V, CompilerError>;
