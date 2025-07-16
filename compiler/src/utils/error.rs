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
    #[error("SSA generation error: {msg}")]
    SSAGenError { msg: String },
    #[error("Argument error: {msg}")]
    ArgumentError { msg: String },
    #[error("Constant evaluation error: {msg}")] 
    ConstEvalError { msg: String },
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

    pub fn ssa_gen_error(msg: impl Display) -> Self {
        Self::SSAGenError {
            msg: msg.to_string(),
        }
    }

    pub fn argument_error(msg: impl Display) -> Self {
        Self::ArgumentError {
            msg: msg.to_string(),
        }
    }

    // 添加这个方法
    pub fn const_eval_error(msg: impl Display) -> Self {
        Self::ConstEvalError {
            msg: msg.to_string(),
        }
    }
}

pub type CEResult<V> = Result<V, CompilerError>;
