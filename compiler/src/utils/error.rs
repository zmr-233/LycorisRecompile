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
    #[error("Lowering error: {msg}")]
    LoweringError { msg: String },
    #[error("Argument error: {msg}")]
    ArgumentError { msg: String },
    #[error("Constant evaluation error: {msg}")]
    ConstEvalError { msg: String },
    #[error("Pipeline error: {msg}")]
    PipelineError { msg: String },
    #[error("Register allocation error: {msg}")]
    RegisterAllocError { msg: String },

    // 1. 新增一个用于 I/O 错误的变体
    #[error("I/O error: {msg}")]
    IoError {
        msg: String,
        #[source]
        source: std::io::Error,
    },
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

    pub fn lower_error(msg: impl Display) -> Self {
        Self::LoweringError {
            msg: msg.to_string(),
        }
    }

    pub fn argument_error(msg: impl Display) -> Self {
        Self::ArgumentError {
            msg: msg.to_string(),
        }
    }

    pub fn const_eval_error(msg: impl Display) -> Self {
        Self::ConstEvalError {
            msg: msg.to_string(),
        }
    }

    pub fn pipeline_error(msg: impl Display) -> Self {
        Self::PipelineError {
            msg: msg.to_string(),
        }
    }

    pub fn register_alloc_error(msg: impl Display) -> Self {
        Self::RegisterAllocError {
            msg: msg.to_string(),
        }
    }

    pub fn io_error(msg: impl Display, source: std::io::Error) -> Self {
        Self::IoError {
            msg: msg.to_string(),
            source,
        }
    }

    // 2. 为新的变体添加一个构造函数
    pub fn virtual_rv_pass_error(msg: impl Display, source: std::io::Error) -> Self {
        Self::IoError {
            msg: msg.to_string(),
            source,
        }
    }
}

pub type CEResult<V> = Result<V, CompilerError>;
