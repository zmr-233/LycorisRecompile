use crate::lexer::source_manager::SourceLoc;

pub enum ASTContextErrorType {
    CreateError,
    DeclIdNotFound,
}

pub struct ASTContextError {
    pub kind: ASTContextErrorType,
    pub message: Option<String>,
    pub loc: Option<SourceLoc>,
}
