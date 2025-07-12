//! 性能瓶颈
//! [SUCCESS] 79_var_name.sy -- [28363ms] parser: 15ms, lexer: 28347ms
//! [SUCCESS] 82_long_func.sy -- [35040ms] parser: 8ms, lexer: 35030ms
//! [SUCCESS] 86_long_code2.sy -- [326435ms] parser: 37ms, lexer: 326397ms

use super::token::{Token, TokenPos, TokenType};
use crate::utils::error::CompilerError;

pub struct Lexer {
    /// 源代码
    source: String,
    /// 当前位置
    pos: usize,
    /// 当前行号 (1-based)
    line: usize,
    /// 当前列号 (1-based)
    column: usize,
}

impl Lexer {
    pub fn new(source: String) -> Self {
        Self {
            source,
            pos: 0,
            line: 1,
            column: 1,
        }
    }

    pub fn tokenize(&mut self) -> Result<Vec<Token>, CompilerError> {
        let mut tokens = Vec::new();

        loop {
            let token = self.next_token()?;
            let is_eof = token.is_eof();
            tokens.push(token);

            if is_eof {
                break;
            }
        }

        Ok(tokens)
    }

    pub fn next_token(&mut self) -> Result<Token, CompilerError> {
        self.skip_whitespace();

        if self.is_at_end() {
            return Ok(self.make_token(TokenType::Eof, String::new(), 0));
        }

        let start_pos = self.pos;
        let start_line = self.line;
        let start_column = self.column;

        let ch = self.cur_char().unwrap();

        match ch {
            // 注释
            '/' if self.peek() == Some('/') => {
                self.skip_line_comment();
                self.next_token()
            }
            '/' if self.peek() == Some('*') => {
                self.skip_block_comment()?;
                self.next_token()
            }

            // 单字符号
            '(' => Ok(self.eat_single_char(TokenType::LParen)),
            ')' => Ok(self.eat_single_char(TokenType::RParen)),
            '[' => Ok(self.eat_single_char(TokenType::LBrack)),
            ']' => Ok(self.eat_single_char(TokenType::RBrack)),
            '{' => Ok(self.eat_single_char(TokenType::LBrace)),
            '}' => Ok(self.eat_single_char(TokenType::RBrace)),
            ';' => Ok(self.eat_single_char(TokenType::Semi)),
            ',' => Ok(self.eat_single_char(TokenType::Comma)),
            '+' => Ok(self.eat_single_char(TokenType::Plus)),
            '-' => Ok(self.eat_single_char(TokenType::Minus)),
            '*' => Ok(self.eat_single_char(TokenType::Star)),
            '%' => Ok(self.eat_single_char(TokenType::Percent)),

            // 多字符运算符
            '=' => {
                if self.peek() == Some('=') {
                    Ok(self.eat_double_char(TokenType::Eq))
                } else {
                    Ok(self.eat_single_char(TokenType::Assign))
                }
            }
            '!' => {
                if self.peek() == Some('=') {
                    Ok(self.eat_double_char(TokenType::Ne))
                } else {
                    Ok(self.eat_single_char(TokenType::Not))
                }
            }
            '<' => {
                if self.peek() == Some('=') {
                    Ok(self.eat_double_char(TokenType::Le))
                } else {
                    Ok(self.eat_single_char(TokenType::Lt))
                }
            }
            '>' => {
                if self.peek() == Some('=') {
                    Ok(self.eat_double_char(TokenType::Ge))
                } else {
                    Ok(self.eat_single_char(TokenType::Gt))
                }
            }
            '&' => {
                if self.peek() == Some('&') {
                    Ok(self.eat_double_char(TokenType::And))
                } else {
                    Err(self.make_error("Unexpected character '&'"))
                }
            }
            '|' => {
                if self.peek() == Some('|') {
                    Ok(self.eat_double_char(TokenType::Or))
                } else {
                    Err(self.make_error("Unexpected character '|'"))
                }
            }
            '/' => Ok(self.eat_single_char(TokenType::Slash)),

            // 数字
            '0'..='9' => self.scan_number(),

            // 以小数点开头的浮点数
            '.' => {
                if let Some(next_ch) = self.peek() {
                    if next_ch.is_ascii_digit() {
                        self.scan_float_starting_with_dot()
                    } else {
                        Err(self.make_error(&format!("Unexpected character '{}'", ch)))
                    }
                } else {
                    Err(self.make_error(&format!("Unexpected character '{}'", ch)))
                }
            }

            // 标识符或关键字
            'a'..='z' | 'A'..='Z' | '_' => self.scan_ident(),

            // 其他字符
            _ => Err(self.make_error(&format!("Unexpected character '{}'", ch))),
        }
    }

    /// 跳过空白字符
    fn skip_whitespace(&mut self) {
        while let Some(ch) = self.cur_char() {
            if ch.is_whitespace() {
                self.advance();
            } else {
                break;
            }
        }
    }

    /// 跳过行注释
    fn skip_line_comment(&mut self) {
        while let Some(ch) = self.cur_char() {
            self.advance();
            if ch == '\n' {
                break;
            }
        }
    }

    /// 跳过块注释
    fn skip_block_comment(&mut self) -> Result<(), CompilerError> {
        self.advance(); // 跳过 '/'
        self.advance(); // 跳过 '*'

        while let Some(ch) = self.cur_char() {
            if ch == '*' && self.peek() == Some('/') {
                self.advance(); // 跳过 '*'
                self.advance(); // 跳过 '/'
                return Ok(());
            }
            self.advance();
        }

        Err(self.make_error("Unterminated block comment"))
    }

    /// 扫描数字
    fn scan_number(&mut self) -> Result<Token, CompilerError> {
        let start_pos = self.pos;
        let start_line = self.line;
        let start_column = self.column;
        let mut text = String::new();
        let mut is_float = false;

        // 十六进制数 0x / 0X
        if self.cur_char() == Some('0') && (self.peek() == Some('x') || self.peek() == Some('X')) {
            return self.scan_hex_number();
        }

        // 普通十进制整数
        while let Some(ch) = self.cur_char() {
            if ch.is_ascii_digit() {
                text.push(ch);
                self.advance();
            } else {
                break;
            }
        }

        // 检查小数点
        if self.cur_char() == Some('.') {
            // 检查是否为合法的浮点数格式
            if let Some(next_ch) = self.peek() {
                // 如果小数点后是数字，或者是科学计数法标记(e/E)，则为浮点数
                if next_ch.is_ascii_digit() || next_ch == 'e' || next_ch == 'E' {
                    is_float = true;
                    text.push('.');
                    self.advance(); // 跳过 '.'

                    // 扫描小数部分
                    while let Some(ch) = self.cur_char() {
                        if ch.is_ascii_digit() {
                            text.push(ch);
                            self.advance();
                        } else {
                            break;
                        }
                    }
                } else {
                    // FIX: 小数点后不是数字或e/E，检查是否 <num>. 格式
                    // 这种情况下是合法的浮点数，例如 2. 等价于 2.0
                    is_float = true;
                    text.push('.');
                    self.advance();
                }
            } else {
                // 文件结尾前面有数字则 <num>. 合法
                is_float = true;
                text.push('.');
                self.advance();
            }
        }

        // 科学计数 e/E
        if let Some(ch) = self.cur_char() {
            if ch == 'e' || ch == 'E' {
                is_float = true;
                text.push(ch);
                self.advance();

                // + -
                if let Some(sign_ch) = self.cur_char() {
                    if sign_ch == '+' || sign_ch == '-' {
                        text.push(sign_ch);
                        self.advance();
                    }
                }

                // 指数部分
                while let Some(ch) = self.cur_char() {
                    if ch.is_ascii_digit() {
                        text.push(ch);
                        self.advance();
                    } else {
                        break;
                    }
                }
            }
        }

        let len = self.pos - start_pos;
        let pos = TokenPos::new(start_line, start_column, start_pos, len);

        if is_float {
            Ok(Token::new(TokenType::FloatLit, text, pos))
        } else {
            Ok(Token::new(TokenType::IntLit, text, pos))
        }
    }

    /// 十六进制 -- 浮点数
    fn scan_hex_number(&mut self) -> Result<Token, CompilerError> {
        let start_pos = self.pos;
        let start_line = self.line;
        let start_column = self.column;
        let mut text = String::new();
        let mut is_float = false;

        text.push('0');
        self.advance();
        text.push(self.cur_char().unwrap()); // x 或 X
        self.advance();

        let mut has_integer_part = false;
        let mut has_fractional_part = false;

        // 整数部分
        while let Some(ch) = self.cur_char() {
            if ch.is_ascii_hexdigit() {
                has_integer_part = true;
                text.push(ch);
                self.advance();
            } else {
                break;
            }
        }

        // 检查小数点
        if self.cur_char() == Some('.') {
            is_float = true;
            text.push('.');
            self.advance();

            // 扫描小数部分的十六进制数字
            while let Some(ch) = self.cur_char() {
                if ch.is_ascii_hexdigit() {
                    has_fractional_part = true;
                    text.push(ch);
                    self.advance();
                } else {
                    break;
                }
            }
        }

        // 十六进制数字必须至少有整数部分或小数部分
        if !has_integer_part && !has_fractional_part {
            return Err(self.make_error("Invalid hexadecimal number"));
        }

        // 十六进制浮点数必须有指数部分
        if is_float {
            if let Some(ch) = self.cur_char() {
                if ch == 'p' || ch == 'P' {
                    text.push(ch);
                    self.advance();

                    // 检查可选的正负号
                    if let Some(sign_ch) = self.cur_char() {
                        if sign_ch == '+' || sign_ch == '-' {
                            text.push(sign_ch);
                            self.advance();
                        }
                    }

                    // 扫描指数部分（十进制）
                    let mut has_exponent_digits = false;
                    while let Some(ch) = self.cur_char() {
                        if ch.is_ascii_digit() {
                            has_exponent_digits = true;
                            text.push(ch);
                            self.advance();
                        } else {
                            break;
                        }
                    }

                    if !has_exponent_digits {
                        return Err(
                            self.make_error("Hexadecimal floating point requires exponent digits")
                        );
                    }
                } else {
                    return Err(
                        self.make_error("Hexadecimal floating point requires 'p' or 'P' exponent")
                    );
                }
            } else {
                return Err(
                    self.make_error("Hexadecimal floating point requires 'p' or 'P' exponent")
                );
            }
        }

        let len = self.pos - start_pos;
        let pos = TokenPos::new(start_line, start_column, start_pos, len);

        if is_float {
            Ok(Token::new(TokenType::FloatLit, text, pos))
        } else {
            Ok(Token::new(TokenType::IntLit, text, pos))
        }
    }

    /// 扫描以小数点开头的浮点数
    fn scan_float_starting_with_dot(&mut self) -> Result<Token, CompilerError> {
        let start_pos = self.pos;
        let start_line = self.line;
        let start_column = self.column;
        let mut text = String::new();

        text.push('.');
        self.advance(); // 跳过 '.'

        // 扫描小数部分
        while let Some(ch) = self.cur_char() {
            if ch.is_ascii_digit() {
                text.push(ch);
                self.advance();
            } else {
                break;
            }
        }

        // 检查科学计数法 (e 或 E)
        if let Some(ch) = self.cur_char() {
            if ch == 'e' || ch == 'E' {
                text.push(ch);
                self.advance();

                // 检查可选的正负号
                if let Some(sign_ch) = self.cur_char() {
                    if sign_ch == '+' || sign_ch == '-' {
                        text.push(sign_ch);
                        self.advance();
                    }
                }

                // 扫描指数部分
                while let Some(ch) = self.cur_char() {
                    if ch.is_ascii_digit() {
                        text.push(ch);
                        self.advance();
                    } else {
                        break;
                    }
                }
            }
        }

        let len = self.pos - start_pos;
        let pos = TokenPos::new(start_line, start_column, start_pos, len);
        Ok(Token::new(TokenType::FloatLit, text, pos))
    }

    /// 扫描标识符或关键字
    fn scan_ident(&mut self) -> Result<Token, CompilerError> {
        let start_pos = self.pos;
        let start_line = self.line;
        let start_column = self.column;
        let mut text = String::new();

        while let Some(ch) = self.cur_char() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                text.push(ch);
                self.advance();
            } else {
                break;
            }
        }

        let len = self.pos - start_pos;
        let pos = TokenPos::new(start_line, start_column, start_pos, len);

        // 检查是否为关键字
        let token_type = match text.as_str() {
            "int" => TokenType::Int,
            "float" => TokenType::Float,
            "void" => TokenType::Void,
            "const" => TokenType::Const,
            "if" => TokenType::If,
            "else" => TokenType::Else,
            "while" => TokenType::While,
            "break" => TokenType::Break,
            "continue" => TokenType::Continue,
            "return" => TokenType::Return,
            _ => TokenType::Ident,
        };

        Ok(Token::new(token_type, text, pos))
    }

    /// 消费单个字符 Token
    fn eat_single_char(&mut self, token_type: TokenType) -> Token {
        let start_pos = self.pos;
        let start_line = self.line;
        let start_column = self.column;
        self.advance();
        let pos = TokenPos::new(start_line, start_column, start_pos, 1);
        Token::simple(token_type, pos)
    }

    /// 消费双字符 Token
    fn eat_double_char(&mut self, token_type: TokenType) -> Token {
        let start_pos = self.pos;
        let start_line = self.line;
        let start_column = self.column;
        self.advance();
        self.advance();
        let pos = TokenPos::new(start_line, start_column, start_pos, 2);
        Token::simple(token_type, pos)
    }

    /// 前进一个字符
    fn advance(&mut self) {
        if let Some(ch) = self.cur_char() {
            if ch == '\n' {
                self.line += 1;
                self.column = 1;
            } else {
                self.column += 1;
            }
            self.pos += ch.len_utf8();
        }
    }

    /// 获取当前字符
    fn cur_char(&self) -> Option<char> {
        self.source.chars().nth(self.char_index())
    }

    /// 查看下一字符
    fn peek(&self) -> Option<char> {
        self.source.chars().nth(self.char_index() + 1)
    }

    /// 获取字符索引
    fn char_index(&self) -> usize {
        self.source[..self.pos].chars().count()
    }

    /// 是否到达文件末尾
    fn is_at_end(&self) -> bool {
        self.pos >= self.source.len()
    }

    /// 创建 Token
    fn make_token(&self, kind: TokenType, text: String, len: usize) -> Token {
        let pos = TokenPos::new(self.line, self.column - len, self.pos - len, len);
        Token::new(kind, text, pos)
    }

    /// 创建错误
    fn make_error(&self, msg: &str) -> CompilerError {
        CompilerError::lexer_error(self.line, self.column, msg)
    }
}
