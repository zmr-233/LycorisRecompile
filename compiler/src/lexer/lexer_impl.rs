use super::config::LexerConfig;
use super::token::{Token, TokenType};
use crate::utils::CompilerError;
use std::iter::Peekable;
use std::str::Chars;

/// C 语言词法分析器
///
/// 它持有一个对源字符串的引用 (`&'a str`)，并实现了 `Iterator` trait，
/// 可以逐个生成 Token
pub struct Lexer<'a> {
    source: &'a str,
    /// 使用 `Peekable` 迭代器可以方便地向前查看字符，而无需手动管理索引
    chars: Peekable<Chars<'a>>,
    /// 当前在源字符串中的字节位置
    position: usize,
    /// 当前行号 (1-based)
    line: usize,
    /// 当前列号 (1-based)
    column: usize,
    /// 词法分析器配置
    config: LexerConfig,
    /// 标记是否已发出 EOF Token，防止迭代器无限循环
    eof_sent: bool,
}

impl<'a> Lexer<'a> {
    /// 创建一个新的 Lexer 实例
    pub fn new(source: &'a str, config: LexerConfig) -> Self {
        Self {
            source,
            chars: source.chars().peekable(),
            position: 0,
            line: 1,
            column: 1,
            config,
            eof_sent: false,
        }
    }

    /// 核心的 Token 扫描函数
    /// 它被 `Iterator::next` 调用
    fn scan_token(&mut self) -> Result<Token, CompilerError> {
        self.skip_whitespace_and_comments()?;

        let start_pos = self.position;
        let start_line = self.line;
        let start_col = self.column;

        if self.is_at_end() {
            return Ok(self.make_token(TokenType::Eof, start_pos, start_line, start_col));
        }

        let c = self.advance().unwrap(); // Safe to unwrap, checked by is_at_end()

        match c {
            // 简单标点
            '(' => Ok(self.make_token(TokenType::LParen, start_pos, start_line, start_col)),
            ')' => Ok(self.make_token(TokenType::RParen, start_pos, start_line, start_col)),
            '[' => Ok(self.make_token(TokenType::LBrack, start_pos, start_line, start_col)),
            ']' => Ok(self.make_token(TokenType::RBrack, start_pos, start_line, start_col)),
            '{' => Ok(self.make_token(TokenType::LBrace, start_pos, start_line, start_col)),
            '}' => Ok(self.make_token(TokenType::RBrace, start_pos, start_line, start_col)),
            ',' => Ok(self.make_token(TokenType::Comma, start_pos, start_line, start_col)),
            ';' => Ok(self.make_token(TokenType::Semicolon, start_pos, start_line, start_col)),
            '~' => Ok(self.make_token(TokenType::Tilde, start_pos, start_line, start_col)),
            '?' => Ok(self.make_token(TokenType::Question, start_pos, start_line, start_col)),

            // 可能是一或两个字符的操作符
            '!' => Ok(self.match_char_then(
                '=',
                TokenType::Neq,
                TokenType::LogicalNot,
                start_pos,
                start_line,
                start_col,
            )),
            '=' => Ok(self.match_char_then(
                '=',
                TokenType::Eq,
                TokenType::Assign,
                start_pos,
                start_line,
                start_col,
            )),
            '^' => Ok(self.match_char_then(
                '=',
                TokenType::XorAssign,
                TokenType::Caret,
                start_pos,
                start_line,
                start_col,
            )),
            '%' => Ok(self.match_char_then(
                '=',
                TokenType::ModAssign,
                TokenType::Percent,
                start_pos,
                start_line,
                start_col,
            )),

            // 可能是一、二或三个字符的操作符
            '+' => {
                if self.match_char('=') {
                    Ok(self.make_token(TokenType::PlusAssign, start_pos, start_line, start_col))
                } else if self.match_char('+') {
                    Ok(self.make_token(TokenType::Inc, start_pos, start_line, start_col))
                } else {
                    Ok(self.make_token(TokenType::Plus, start_pos, start_line, start_col))
                }
            }
            '-' => {
                if self.match_char('=') {
                    Ok(self.make_token(TokenType::MinusAssign, start_pos, start_line, start_col))
                } else if self.match_char('-') {
                    Ok(self.make_token(TokenType::Dec, start_pos, start_line, start_col))
                } else if self.match_char('>') {
                    Ok(self.make_token(TokenType::Arrow, start_pos, start_line, start_col))
                } else {
                    Ok(self.make_token(TokenType::Minus, start_pos, start_line, start_col))
                }
            }
            '*' => {
                if self.match_char('=') {
                    Ok(self.make_token(TokenType::MulAssign, start_pos, start_line, start_col))
                } else {
                    Ok(self.make_token(TokenType::Asterisk, start_pos, start_line, start_col))
                }
            }
            '/' => {
                if self.match_char('=') {
                    Ok(self.make_token(TokenType::DivAssign, start_pos, start_line, start_col))
                } else {
                    Ok(self.make_token(TokenType::Slash, start_pos, start_line, start_col))
                }
            }
            '&' => {
                if self.match_char('=') {
                    Ok(self.make_token(TokenType::AndAssign, start_pos, start_line, start_col))
                } else if self.match_char('&') {
                    Ok(self.make_token(TokenType::LogicalAnd, start_pos, start_line, start_col))
                } else {
                    Ok(self.make_token(TokenType::Ampersand, start_pos, start_line, start_col))
                }
            }
            '|' => {
                if self.match_char('=') {
                    Ok(self.make_token(TokenType::OrAssign, start_pos, start_line, start_col))
                } else if self.match_char('|') {
                    Ok(self.make_token(TokenType::LogicalOr, start_pos, start_line, start_col))
                } else {
                    Ok(self.make_token(TokenType::Pipe, start_pos, start_line, start_col))
                }
            }
            '<' => {
                if self.match_char('<') {
                    Ok(self.match_char_then(
                        '=',
                        TokenType::LShiftAssign,
                        TokenType::LShift,
                        start_pos,
                        start_line,
                        start_col,
                    ))
                } else if self.match_char('=') {
                    Ok(self.make_token(TokenType::Le, start_pos, start_line, start_col))
                } else {
                    Ok(self.make_token(TokenType::Lt, start_pos, start_line, start_col))
                }
            }
            '>' => {
                if self.match_char('>') {
                    Ok(self.match_char_then(
                        '=',
                        TokenType::RShiftAssign,
                        TokenType::RShift,
                        start_pos,
                        start_line,
                        start_col,
                    ))
                } else if self.match_char('=') {
                    Ok(self.make_token(TokenType::Ge, start_pos, start_line, start_col))
                } else {
                    Ok(self.make_token(TokenType::Gt, start_pos, start_line, start_col))
                }
            }
            ':' => Ok(self.make_token(TokenType::Colon, start_pos, start_line, start_col)),
            '.' => {
                if self.peek().map_or(false, |c| c.is_ascii_digit()) {
                    self.handle_number(start_pos, start_line, start_col)
                } else if self.match_char('.') && self.match_char('.') {
                    Ok(self.make_token(TokenType::Ellipsis, start_pos, start_line, start_col))
                } else {
                    Ok(self.make_token(TokenType::Dot, start_pos, start_line, start_col))
                }
            }
            '#' => {
                if self.match_char('#') {
                    Ok(self.make_token(TokenType::DoubleHash, start_pos, start_line, start_col))
                } else if self.config.handle_preprocessor {
                    self.handle_preprocessor_directive(start_pos, start_line, start_col)
                } else {
                    Ok(self.make_token(TokenType::Hash, start_pos, start_line, start_col))
                }
            }

            // 字面量
            '\'' => self.handle_char_literal(start_pos, start_line, start_col),
            '"' => self.handle_string_literal(start_pos, start_line, start_col),

            // 标识符或关键字
            c if is_c_identifier_start(c) => {
                Ok(self.handle_identifier(start_pos, start_line, start_col))
            }

            // 数字
            c if c.is_ascii_digit() => self.handle_number(start_pos, start_line, start_col),

            _ => Err(CompilerError::lexer_error(
                start_line,
                start_col,
                format!("Unknown character: '{}'", c),
            )),
        }
    }

    // 私有辅助方法

    fn advance(&mut self) -> Option<char> {
        match self.chars.next() {
            Some(c) => {
                self.position += c.len_utf8();
                if c == '\n' {
                    self.line += 1;
                    self.column = 1;
                } else if c == '\t' {
                    let tab_width = self.config.tab_width;
                    self.column += tab_width - (self.column - 1) % tab_width;
                } else {
                    self.column += 1;
                }
                Some(c)
            }
            None => None,
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.chars.peek().copied()
    }

    fn match_char(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn match_char_then(
        &mut self,
        expected: char,
        then: TokenType,
        otherwise: TokenType,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Token {
        if self.match_char(expected) {
            self.make_token(then, start_pos, start_line, start_col)
        } else {
            self.make_token(otherwise, start_pos, start_line, start_col)
        }
    }

    fn is_at_end(&self) -> bool {
        self.position >= self.source.len()
    }

    fn make_token(
        &self,
        token_type: TokenType,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Token {
        let range = start_pos..self.position;
        let value = self.source[range.clone()].to_string();
        Token::new(token_type, value, range, start_line, start_col, None, None)
    }

    fn skip_whitespace_and_comments(&mut self) -> Result<(), CompilerError> {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\r' | '\n' | '\x0C' | '\x0B') => {
                    self.advance();
                }
                Some('/') => {
                    let mut chars_clone = self.chars.clone();
                    chars_clone.next(); // Skip '/'
                    match chars_clone.peek() {
                        Some('/') => {
                            // 行注释
                            self.advance(); // /
                            self.advance(); // /
                            while let Some(c) = self.peek() {
                                if c == '\n' {
                                    break;
                                }
                                self.advance();
                            }
                        }
                        Some('*') => {
                            // 块注释
                            self.advance(); // /
                            self.advance(); // *
                            let start_line = self.line;
                            let start_col = self.column;
                            loop {
                                if self.is_at_end() {
                                    return Err(CompilerError::lexer_error(
                                        start_line,
                                        start_col,
                                        "Unterminated block comment",
                                    ));
                                }
                                if self.match_char('*') && self.match_char('/') {
                                    break;
                                } else {
                                    self.advance();
                                }
                            }
                        }
                        _ => break, // 是除法操作符
                    }
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn handle_identifier(
        &mut self,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Token {
        while let Some(c) = self.peek() {
            if !is_c_identifier_continue(c) {
                break;
            }
            self.advance();
        }
        let range = start_pos..self.position;
        let value = &self.source[range.clone()];
        let token_type = lookup_identifier(value);
        Token::new(
            token_type,
            value.to_string(),
            range,
            start_line,
            start_col,
            None,
            None,
        )
    }

    fn handle_number(
        &mut self,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Result<Token, CompilerError> {
        let mut is_float = false;
        let mut is_hex = false;
        let mut is_binary = false;
        //let mut is_octal = false;

        // 跟踪前缀和后缀
        let mut prefix = String::new();
        let mut suffix = String::new();

        // 检查是否已经消费了 '.' (从 scan_token 调用而来)
        let started_with_dot =
            start_pos < self.position && self.source.chars().nth(start_pos) == Some('.');

        if started_with_dot {
            // 以'.'开头，例如".123"
            is_float = true;
            let digits_after_dot_start = self.position;
            while let Some(c) = self.peek() {
                if !c.is_ascii_digit() {
                    break;
                }
                self.advance();
            }
            // 如果小数点后没有数字，检查下一个字符是否是指数标记
            if self.position == digits_after_dot_start
                && self.peek() != Some('e')
                && self.peek() != Some('E')
            {
                eprintln!(
                    "错误: 第 {} 行，第 {} 列的小数点 '.' 后缺少数字或指数标记",
                    start_line, start_col
                );
            }
        } else {
            // 检查起始字符是否是 '0' （通过查看源字符串中的起始位置）
            let first_char = self.source.chars().nth(start_pos);

            if first_char == Some('0') {
                // 处理以 '0' 开头的数字：十六进制、二进制、八进制
                if let Some(next_char) = self.peek() {
                    if next_char == 'x' || next_char == 'X' {
                        // 十六进制
                        is_hex = true;
                        self.advance(); // 消费 'x' 或 'X'
                        // 保持原始大小写的前缀
                        prefix = format!("0{}", next_char);

                        let hex_digits_start = self.position;
                        while let Some(c) = self.peek() {
                            if !c.is_ascii_hexdigit() {
                                break;
                            }
                            self.advance();
                        }

                        // 检查是否是"0x"后面没有任何可以形成有效十六进制数的内容
                        if self.position == hex_digits_start
                            && self.peek() != Some('.')
                            && self.peek() != Some('p')
                            && self.peek() != Some('P')
                        {
                            eprintln!(
                                "警告: 第 {} 行，第 {} 列的十六进制字面量 '0x'/'0X' 后缺少有效的十六进制数字、'.' 或 'p'/'P'",
                                start_line, start_col
                            );
                        }

                        // 十六进制浮点数部分 (例如, 0x1.fp+2, 0x1p+2, 0x.fp1)
                        if self.peek() == Some('.') {
                            is_float = true;
                            self.advance(); // 消费 '.'
                            while let Some(c) = self.peek() {
                                if !c.is_ascii_hexdigit() {
                                    break;
                                }
                                self.advance();
                            }
                        }

                        if self.peek() == Some('p') || self.peek() == Some('P') {
                            // 如果'p'之前没有数字（例如"0xp2"），除非前面有点，否则无效
                            if self.position == hex_digits_start && !is_float {
                                eprintln!(
                                    "错误: 第 {} 行，第 {} 列的十六进制浮点数在 'p'/'P' 前缺少数字或小数点部分",
                                    self.line, self.column
                                );
                            }
                            is_float = true; // 'p'或'P'表示十六进制浮点数
                            self.advance(); // 消费 p 或 P
                            if self.peek() == Some('+') || self.peek() == Some('-') {
                                self.advance();
                            }
                            let exp_digits_start = self.position;
                            while let Some(c) = self.peek() {
                                if !c.is_ascii_digit() {
                                    break;
                                }
                                self.advance(); // 指数数字是十进制的
                            }
                            if self.position == exp_digits_start {
                                eprintln!(
                                    "错误: 第 {} 行，第 {} 列的十六进制浮点数指数缺少数字",
                                    self.line, self.column
                                );
                            }
                        }

                        if is_hex && !is_float && self.position == hex_digits_start {
                            eprintln!(
                                "警告: 第 {} 行，第 {} 列的十六进制整数不完整",
                                start_line, start_col
                            );
                        }
                    } else if next_char == 'b' || next_char == 'B' {
                        // 二进制常量 (0b... 或 0B...)
                        is_binary = true;
                        self.advance(); // 消费 'b' 或 'B'
                        // 保持原始大小写的前缀
                        prefix = format!("0{}", next_char);

                        let bin_digits_start = self.position;
                        while let Some(c) = self.peek() {
                            if c != '0' && c != '1' {
                                break;
                            }
                            self.advance();
                        }

                        // 检查二进制字面量后面是否有有效数字
                        if self.position == bin_digits_start {
                            eprintln!(
                                "警告: 第 {} 行，第 {} 列的二进制字面量 '0b'/'0B' 后缺少有效的二进制数字",
                                start_line, start_col
                            );
                        }
                    } else if next_char >= '0' && next_char <= '7' {
                        // 八进制数
                        //is_octal = true;
                        prefix = "0".to_string();

                        while let Some(c) = self.peek() {
                            if !('0'..='7').contains(&c) {
                                break;
                            }
                            self.advance();
                        }

                        // 检查后续是否有浮点数指示符
                        if let Some(next_c) = self.peek() {
                            if next_c.is_ascii_digit()
                                || next_c == '.'
                                || next_c.to_ascii_lowercase() == 'e'
                            {
                                eprintln!(
                                    "词法分析器信息: 第 {} 行的八进制序列后可能跟有浮点数指示符或更多数字",
                                    start_line
                                );
                                //is_octal = false; // 重新评估为可能的十进制/浮点数
                            }
                        }
                    } else if next_char == '8' || next_char == '9' {
                        // "0"后面跟着"8"或"9"，无效的八进制开始，作为十进制处理
                        eprintln!(
                            "警告: 第 {} 行的数字以0开头，但后跟无效的八进制数字 '{}'",
                            start_line, next_char
                        );
                        // 消费'8'、'9'和其他十进制数字
                        while let Some(c) = self.peek() {
                            if !c.is_ascii_digit() {
                                break;
                            }
                            self.advance();
                        }
                    }
                    // 对于仅仅是"0"的情况，不需要特殊处理
                }
            } else {
                // 以1-9开头的十进制数
                while let Some(c) = self.peek() {
                    if !c.is_ascii_digit() {
                        break;
                    }
                    self.advance();
                }
            }
        }

        // 处理十进制浮点数部分（如果尚未确定为浮点数）
        if !is_hex && !is_binary && !started_with_dot {
            if !is_float && self.peek() == Some('.') {
                // 检查此点之前是否有数字或下一个是否是数字
                if self.position > start_pos {
                    is_float = true;
                    self.advance(); // 消费 '.'
                    while let Some(c) = self.peek() {
                        if !c.is_ascii_digit() {
                            break;
                        }
                        self.advance();
                    }
                }
            }
        }

        // 处理指数部分（对于所有非二进制数）
        if !is_binary {
            if self.peek() == Some('e') || self.peek() == Some('E') {
                // 确保'e'/'E'之前有东西可以附加
                if self.position > start_pos || is_float {
                    is_float = true;
                    self.advance(); // 消费 e 或 E
                    if self.peek() == Some('+') || self.peek() == Some('-') {
                        self.advance();
                    }
                    let exp_digits_start = self.position;
                    while let Some(c) = self.peek() {
                        if !c.is_ascii_digit() {
                            break;
                        }
                        self.advance();
                    }
                    if self.position == exp_digits_start {
                        eprintln!(
                            "错误: 第 {} 行，第 {} 列的科学计数法指数缺少数字",
                            self.line, self.column
                        );
                    }
                }
            }
        }

        // 处理后缀
        if !self.is_at_end() {
            if is_float {
                // 浮点数后缀：f, F, l, L
                if let Some(c) = self.peek() {
                    let lower_c = c.to_ascii_lowercase();
                    if lower_c == 'f' || lower_c == 'l' {
                        suffix.push(c);
                        self.advance();
                    }
                }
            } else {
                // 整数后缀：U, u, L, l, LL, ll, UL, ul, ULL, ull等
                let mut u_consumed = false;

                if let Some(c) = self.peek() {
                    let lower_c = c.to_ascii_lowercase();

                    if lower_c == 'u' {
                        suffix.push(c);
                        self.advance();
                        u_consumed = true;

                        // 检查U后面的L/LL
                        if let Some(c_after_u) = self.peek() {
                            let lower_after_u = c_after_u.to_ascii_lowercase();
                            if lower_after_u == 'l' {
                                suffix.push(c_after_u);
                                self.advance();

                                // 检查第二个L
                                if let Some(c2) = self.peek() {
                                    if c2.to_ascii_lowercase() == 'l' {
                                        suffix.push(c2);
                                        self.advance();
                                    }
                                }
                            }
                        }
                    } else if lower_c == 'l' {
                        suffix.push(c);
                        self.advance();

                        // 检查第二个L
                        if let Some(c2) = self.peek() {
                            if c2.to_ascii_lowercase() == 'l' {
                                suffix.push(c2);
                                self.advance();
                            }
                        }

                        // 检查L/LL后面的U
                        if !u_consumed {
                            if let Some(c_after_l) = self.peek() {
                                let lower_after_l = c_after_l.to_ascii_lowercase();
                                if lower_after_l == 'u' {
                                    suffix.push(c_after_l);
                                    self.advance();
                                }
                            }
                        }
                    }
                }
            }
        }

        // 安全检查：如果位置没有前进，这是错误/循环
        if start_pos == self.position && start_pos < self.source.len() {
            eprintln!(
                "内部错误: handle_number 未能推进位置起始字符: '{}' at {}:{}",
                self.source.chars().nth(start_pos).unwrap_or('\0'),
                start_line,
                start_col
            );
            // 强制前进并返回错误token，以打破任何不可预见的循环
            self.advance(); // 至少消费一个字符
            return Err(CompilerError::lexer_error(
                start_line,
                start_col,
                "Internal error: handle_number failed to advance position",
            ));
        }

        // 组合前缀和后缀到literal_prefix字段
        let mut literal_prefix_val = prefix;
        if !suffix.is_empty() {
            if !literal_prefix_val.is_empty() {
                literal_prefix_val.push(',');
                literal_prefix_val.push_str(&suffix);
            } else {
                literal_prefix_val = suffix;
            }
        }

        let token_type = if is_float {
            TokenType::FloatLiteral
        } else {
            TokenType::IntegerLiteral
        };

        let literal_prefix = if literal_prefix_val.is_empty() {
            None
        } else {
            Some(literal_prefix_val)
        };

        let range = start_pos..self.position;
        let value = self.source[range.clone()].to_string();

        Ok(Token::new(
            token_type,
            value,
            range,
            start_line,
            start_col,
            literal_prefix,
            None,
        ))
    }

    fn handle_string_literal(
        &mut self,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Result<Token, CompilerError> {
        let delimiter = '"';
        // 为字符串字面量定义前缀
        let prefix_str = String::new(); // C 标准中字符串字面量没有前缀

        while let Some(c) = self.peek() {
            if c == delimiter {
                self.advance(); // 消费结束的 "
                let full_range = start_pos..self.position;
                // value 的范围不包含首尾的引号
                let value_range = (start_pos + 1)..(self.position - 1);
                let value = self.source[value_range].to_string();

                return Ok(Token::new(
                    TokenType::StringLiteral,
                    value,
                    full_range, // range 仍然是完整的范围
                    start_line,
                    start_col,
                    if prefix_str.is_empty() {
                        None
                    } else {
                        Some(prefix_str)
                    },
                    Some(delimiter),
                ));
            }
            if c == '\\' {
                // 处理转义字符以正确前进
                self.advance(); // \
                if !self.is_at_end() {
                    self.advance();
                } // a
            } else if c == '\n' {
                return Err(CompilerError::lexer_error(
                    start_line,
                    start_col,
                    "Unterminated string literal (newline found)",
                ));
            } else {
                self.advance();
            }
        }
        Err(CompilerError::lexer_error(
            start_line,
            start_col,
            "Unterminated string literal",
        ))
    }

    fn handle_char_literal(
        &mut self,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Result<Token, CompilerError> {
        let delimiter = '\'';
        // 为字符字面量定义前缀
        let prefix_str = String::new(); // C 标准中字符字面量没有前缀

        while let Some(c) = self.peek() {
            if c == delimiter {
                self.advance(); // 消费结束的 '
                let full_range = start_pos..self.position;
                // value 的范围不包含首尾的引号
                let value_range = (start_pos + 1)..(self.position - 1);
                let value = self.source[value_range].to_string();

                return Ok(Token::new(
                    TokenType::CharLiteral,
                    value,
                    full_range, // range 仍然是完整的范围
                    start_line,
                    start_col,
                    if prefix_str.is_empty() {
                        None
                    } else {
                        Some(prefix_str)
                    },
                    Some(delimiter),
                ));
            }
            if c == '\\' {
                self.advance();
                if !self.is_at_end() {
                    self.advance();
                }
            } else if c == '\n' {
                return Err(CompilerError::lexer_error(
                    start_line,
                    start_col,
                    "Unterminated char literal (newline found)",
                ));
            } else {
                self.advance();
            }
        }
        Err(CompilerError::lexer_error(
            start_line,
            start_col,
            "Unterminated char literal",
        ))
    }

    fn handle_preprocessor_directive(
        &mut self,
        start_pos: usize,
        start_line: usize,
        start_col: usize,
    ) -> Result<Token, CompilerError> {
        // 消费直到行尾，但要处理行连接符 `\`
        while !self.is_at_end() {
            if self.peek() == Some('\\') {
                let mut chars_clone = self.chars.clone();
                chars_clone.next(); // \
                if chars_clone.peek() == Some(&'\n') {
                    self.advance(); // \
                    self.advance(); // \n
                    continue;
                }
            }
            if self.peek() == Some('\n') {
                break;
            }
            self.advance();
        }
        Ok(self.make_token(
            TokenType::PreprocDirective,
            start_pos,
            start_line,
            start_col,
        ))
    }
}

/// 实现 Iterator trait 是 Rust 中创建词法分析器的惯用方式
impl<'a> Iterator for Lexer<'a> {
    type Item = Result<Token, CompilerError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.eof_sent {
            return None;
        }

        match self.scan_token() {
            Ok(token) => {
                if token.token_type == TokenType::Eof {
                    self.eof_sent = true;
                }
                Some(Ok(token))
            }
            Err(e) => {
                self.eof_sent = true; // Stop on first error
                Some(Err(e))
            }
        }
    }
}

fn is_c_identifier_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_c_identifier_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn lookup_identifier(ident: &str) -> TokenType {
    match ident {
        "auto" => TokenType::Auto,
        "break" => TokenType::Break,
        "case" => TokenType::Case,
        "char" => TokenType::Char,
        "const" => TokenType::Const,
        "continue" => TokenType::Continue,
        "default" => TokenType::Default,
        "do" => TokenType::Do,
        "double" => TokenType::Double,
        "else" => TokenType::Else,
        "enum" => TokenType::Enum,
        "extern" => TokenType::Extern,
        "float" => TokenType::Float,
        "for" => TokenType::For,
        "goto" => TokenType::Goto,
        "if" => TokenType::If,
        "int" => TokenType::Int,
        "long" => TokenType::Long,
        "register" => TokenType::Register,
        "return" => TokenType::Return,
        "short" => TokenType::Short,
        "signed" => TokenType::Signed,
        "sizeof" => TokenType::Sizeof,
        "static" => TokenType::Static,
        "struct" => TokenType::Struct,
        "switch" => TokenType::Switch,
        "typedef" => TokenType::Typedef,
        "union" => TokenType::Union,
        "unsigned" => TokenType::Unsigned,
        "void" => TokenType::Void,
        "volatile" => TokenType::Volatile,
        "while" => TokenType::While,
        // C99
        "inline" => TokenType::Inline,
        "restrict" => TokenType::Restrict,
        "_Bool" => TokenType::BoolC99,
        "_Complex" => TokenType::ComplexC99,
        "_Imaginary" => TokenType::ImaginaryC99,
        // C11
        "_Generic" => TokenType::GenericC11,
        _ => TokenType::Identifier,
    }
}
