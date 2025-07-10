use std::fmt;
use std::ops::Range;

/// 定义 Token 类型
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenType {
    // 基础 Token
    Eof,        // 文件结束符
    Error,      // 词法错误
    Unknown,    // 未知 Token
    Whitespace, // 空白字符 (通常被跳过)
    Newline,    // 换行符
    Comment,    // 注释

    // 关键字
    Auto,
    Break,
    Case,
    Char,
    Const,
    Continue,
    Default,
    Do,
    Double,
    Else,
    Enum,
    Extern,
    Float,
    For,
    Goto,
    If,
    Int,
    Long,
    Register,
    Return,
    Short,
    Signed,
    Sizeof,
    Static,
    Struct,
    Switch,
    Typedef,
    Union,
    Unsigned,
    Void,
    Volatile,
    While,
    // C99 关键字
    Inline,
    Restrict,
    BoolC99,      // _Bool
    ComplexC99,   // _Complex
    ImaginaryC99, // _Imaginary
    // C11 关键字
    GenericC11, // _Generic

    // 操作符和标点符号
    LParen,    // (
    RParen,    // )
    LBrack,    // [
    RBrack,    // ]
    LBrace,    // {
    RBrace,    // }
    Comma,     // ,
    Dot,       // .
    Arrow,     // ->
    Semicolon, // ;
    Colon,     // :
    Question,  // ?
    Ellipsis,  // ...

    // 算术运算符
    Plus,     // +
    Minus,    // -
    Asterisk, // *
    Slash,    // /
    Percent,  // %
    Inc,      // ++
    Dec,      // --

    // 位运算符
    Ampersand, // &
    Pipe,      // |
    Caret,     // ^
    Tilde,     // ~
    LShift,    // <<
    RShift,    // >>

    // 赋值运算符
    Assign,
    PlusAssign,
    MinusAssign,
    MulAssign,
    DivAssign,
    ModAssign,
    AndAssign,
    OrAssign,
    XorAssign,
    LShiftAssign,
    RShiftAssign,

    // 比较运算符
    Eq,  // ==
    Neq, // !=
    Lt,  // <
    Gt,  // >
    Le,  // <=
    Ge,  // >=

    // 逻辑运算符
    LogicalNot, // !
    LogicalAnd, // &&
    LogicalOr,  // ||

    // 字面量
    Identifier,
    IntegerLiteral,
    FloatLiteral,
    StringLiteral,
    CharLiteral,

    // 预处理器
    Hash,             // #
    DoubleHash,       // ##
    PreprocDirective, // 完整的预处理指令
}

impl TokenType {
    /// 返回 Token 类型名称的字符串表示形式，用于调试
    pub fn as_str(&self) -> &'static str {
        match self {
            // 基础 Token
            Self::Eof => "EOF",
            Self::Error => "ERROR",
            Self::Unknown => "UNKNOWN",
            Self::Whitespace => "WHITESPACE",
            Self::Newline => "NEWLINE",
            Self::Comment => "COMMENT",
            // 关键字
            Self::Auto => "AUTO",
            Self::Break => "BREAK",
            Self::Case => "CASE",
            Self::Char => "CHAR",
            Self::Const => "CONST",
            Self::Continue => "CONTINUE",
            Self::Default => "DEFAULT",
            Self::Do => "DO",
            Self::Double => "DOUBLE",
            Self::Else => "ELSE",
            Self::Enum => "ENUM",
            Self::Extern => "EXTERN",
            Self::Float => "FLOAT",
            Self::For => "FOR",
            Self::Goto => "GOTO",
            Self::If => "IF",
            Self::Int => "INT",
            Self::Long => "LONG",
            Self::Register => "REGISTER",
            Self::Return => "RETURN",
            Self::Short => "SHORT",
            Self::Signed => "SIGNED",
            Self::Sizeof => "SIZEOF",
            Self::Static => "STATIC",
            Self::Struct => "STRUCT",
            Self::Switch => "SWITCH",
            Self::Typedef => "TYPEDEF",
            Self::Union => "UNION",
            Self::Unsigned => "UNSIGNED",
            Self::Void => "VOID",
            Self::Volatile => "VOLATILE",
            Self::While => "WHILE",
            Self::Inline => "INLINE",
            Self::Restrict => "RESTRICT",
            Self::BoolC99 => "_BOOL_C99",
            Self::ComplexC99 => "_COMPLEX_C99",
            Self::ImaginaryC99 => "_IMAGINARY_C99",
            Self::GenericC11 => "_GENERIC_C11",
            // 操作符和标点
            Self::LParen => "LPAREN",
            Self::RParen => "RPAREN",
            Self::LBrack => "LBRACK",
            Self::RBrack => "RBRACK",
            Self::LBrace => "LBRACE",
            Self::RBrace => "RBRACE",
            Self::Comma => "COMMA",
            Self::Dot => "DOT",
            Self::Arrow => "ARROW",
            Self::Semicolon => "SEMICOLON",
            Self::Colon => "COLON",
            Self::Question => "QUESTION",
            Self::Ellipsis => "ELLIPSIS",
            // 算术运算符
            Self::Plus => "PLUS",
            Self::Minus => "MINUS",
            Self::Asterisk => "ASTERISK",
            Self::Slash => "SLASH",
            Self::Percent => "PERCENT",
            Self::Inc => "INC",
            Self::Dec => "DEC",
            // 位运算符
            Self::Ampersand => "AMPERSAND",
            Self::Pipe => "PIPE",
            Self::Caret => "CARET",
            Self::Tilde => "TILDE",
            Self::LShift => "LSHIFT",
            Self::RShift => "RSHIFT",
            // 赋值运算符
            Self::Assign => "ASSIGN",
            Self::PlusAssign => "PLUS_ASSIGN",
            Self::MinusAssign => "MINUS_ASSIGN",
            Self::MulAssign => "MUL_ASSIGN",
            Self::DivAssign => "DIV_ASSIGN",
            Self::ModAssign => "MOD_ASSIGN",
            Self::AndAssign => "AND_ASSIGN",
            Self::OrAssign => "OR_ASSIGN",
            Self::XorAssign => "XOR_ASSIGN",
            Self::LShiftAssign => "LSHIFT_ASSIGN",
            Self::RShiftAssign => "RSHIFT_ASSIGN",
            // 比较运算符
            Self::Eq => "EQ",
            Self::Neq => "NEQ",
            Self::Lt => "LT",
            Self::Gt => "GT",
            Self::Le => "LE",
            Self::Ge => "GE",
            // 逻辑运算符
            Self::LogicalNot => "LOGICAL_NOT",
            Self::LogicalAnd => "LOGICAL_AND",
            Self::LogicalOr => "LOGICAL_OR",
            // 字面量
            Self::Identifier => "IDENTIFIER",
            Self::IntegerLiteral => "INTEGER_LITERAL",
            Self::FloatLiteral => "FLOAT_LITERAL",
            Self::StringLiteral => "STRING_LITERAL",
            Self::CharLiteral => "CHAR_LITERAL",
            // 预处理器
            Self::Hash => "HASH",
            Self::DoubleHash => "DOUBLE_HASH",
            Self::PreprocDirective => "PREPROC_DIRECTIVE",
        }
    }
}

impl fmt::Display for TokenType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// 代表一个词法单元 (Token)
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub token_type: TokenType,
    /// Token 的文本值 (拥有所有权)
    pub value: String,
    /// Token 在源文件中的字节范围 (0-based)。
    /// 这与 Rust 的字符串切片索引一致。
    pub range: Range<usize>,
    /// Token 所在的行号 (1-based)，用于用户界面显示。
    pub line: usize,
    /// Token 所在的列号 (1-based)，用于用户界面显示。
    pub column: usize,
    /// 对于字面量，存储其前缀，如 L, u, u8, U
    pub literal_prefix: Option<String>,
    /// 对于字符串或字符字面量，存储其界定符，如 ' 或 "
    pub delimiter: Option<char>,
}

impl Token {
    /// 创建一个新的 Token
    pub fn new(
        token_type: TokenType,
        value: String,
        range: Range<usize>,
        line: usize,
        column: usize,
        literal_prefix: Option<String>,
        delimiter: Option<char>,
    ) -> Self {
        Self {
            token_type,
            value,
            range,
            line,
            column,
            literal_prefix,
            delimiter,
        }
    }
}

/// 为 Token 实现 Display trait，用于生成类似 C++ `toString()` 的调试输出
impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Token(type: {}, value: \"{}\", range: {:?}, line: {}, col: {}",
            self.token_type, self.value, self.range, self.line, self.column
        )?;

        if let Some(prefix) = &self.literal_prefix {
            write!(f, ", prefix: \"{}\"", prefix)?;
        }

        if let Some(delim) = self.delimiter {
            write!(f, ", delimiter: '{}'", delim)?;
        }

        write!(f, ")")
    }
}
