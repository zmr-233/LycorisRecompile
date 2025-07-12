//! Token 单元测试

#[cfg(test)]
mod tests {
    use super::super::token::*;
    use super::super::token_impl::Lexer;

    #[test]
    fn test_keywords() {
        let source = "int float void const if else while break continue return".to_string();
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().unwrap();

        let expected_types = vec![
            TokenType::Int,
            TokenType::Float,
            TokenType::Void,
            TokenType::Const,
            TokenType::If,
            TokenType::Else,
            TokenType::While,
            TokenType::Break,
            TokenType::Continue,
            TokenType::Return,
            TokenType::Eof,
        ];

        assert_eq!(tokens.len(), expected_types.len());
        for (token, expected) in tokens.iter().zip(expected_types.iter()) {
            assert_eq!(token.kind, *expected);
        }
    }

    #[test]
    fn test_operators() {
        let source = "+ - * / % < <= > >= == != && || ! =".to_string();
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().unwrap();

        let expected_types = vec![
            TokenType::Plus,
            TokenType::Minus,
            TokenType::Star,
            TokenType::Slash,
            TokenType::Percent,
            TokenType::Lt,
            TokenType::Le,
            TokenType::Gt,
            TokenType::Ge,
            TokenType::Eq,
            TokenType::Ne,
            TokenType::And,
            TokenType::Or,
            TokenType::Not,
            TokenType::Assign,
            TokenType::Eof,
        ];

        assert_eq!(tokens.len(), expected_types.len());
        for (token, expected) in tokens.iter().zip(expected_types.iter()) {
            assert_eq!(token.kind, *expected);
        }
    }

    #[test]
    fn test_symbols() {
        let source = "( ) [ ] { } ; ,".to_string();
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().unwrap();

        let expected_types = vec![
            TokenType::LParen,
            TokenType::RParen,
            TokenType::LBrack,
            TokenType::RBrack,
            TokenType::LBrace,
            TokenType::RBrace,
            TokenType::Semi,
            TokenType::Comma,
            TokenType::Eof,
        ];

        assert_eq!(tokens.len(), expected_types.len());
        for (token, expected) in tokens.iter().zip(expected_types.iter()) {
            assert_eq!(token.kind, *expected);
        }
    }

    #[test]
    fn test_numbers() {
        let source = "123 456 3.14 0.5 42.0 0x1a 0XFF 0xb".to_string();
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().unwrap();

        let expected = vec![
            (TokenType::IntLit, "123"),
            (TokenType::IntLit, "456"),
            (TokenType::FloatLit, "3.14"),
            (TokenType::FloatLit, "0.5"),
            (TokenType::FloatLit, "42.0"),
            (TokenType::IntLit, "0x1a"),
            (TokenType::IntLit, "0XFF"),
            (TokenType::IntLit, "0xb"),
        ];

        assert_eq!(tokens.len(), expected.len() + 1); // +1 for EOF
        for (i, (expected_type, expected_text)) in expected.iter().enumerate() {
            assert_eq!(tokens[i].kind, *expected_type);
            assert_eq!(tokens[i].text, *expected_text);
        }
    }

    #[test]
    fn test_identifiers() {
        let source = "variable_name func123 _private".to_string();
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().unwrap();

        let expected = vec![
            (TokenType::Ident, "variable_name"),
            (TokenType::Ident, "func123"),
            (TokenType::Ident, "_private"),
        ];

        assert_eq!(tokens.len(), expected.len() + 1); // +1 for EOF
        for (i, (expected_type, expected_text)) in expected.iter().enumerate() {
            assert_eq!(tokens[i].kind, *expected_type);
            assert_eq!(tokens[i].text, *expected_text);
        }
    }

    #[test]
    fn test_comments() {
        let source = "int x; // line comment\n/* block comment */ float y;".to_string();
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().unwrap();

        let expected_types = vec![
            TokenType::Int,
            TokenType::Ident,
            TokenType::Semi,
            TokenType::Float,
            TokenType::Ident,
            TokenType::Semi,
            TokenType::Eof,
        ];

        assert_eq!(tokens.len(), expected_types.len());
        for (token, expected) in tokens.iter().zip(expected_types.iter()) {
            assert_eq!(token.kind, *expected);
        }
    }

    #[test]
    fn test_simple_program() {
        let source = r#"
int main() {
    int x = 42;
    if (x > 0) {
        return x + 1;
    }
    return 0;
}
"#
        .to_string();

        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().unwrap();

        // 验证基本结构
        assert!(tokens.len() > 20); // 至少有这么多token
        assert!(tokens.last().unwrap().is_eof());

        // 验证包含预期的token类型
        let token_types: Vec<_> = tokens.iter().map(|t| &t.kind).collect();
        assert!(token_types.contains(&&TokenType::Int));
        assert!(token_types.contains(&&TokenType::If));
        assert!(token_types.contains(&&TokenType::Return));
        assert!(token_types.contains(&&TokenType::LBrace));
        assert!(token_types.contains(&&TokenType::RBrace));
    }

    #[test]
    fn test_token_position() {
        let source = "int x = 42;".to_string();
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().unwrap();

        // 验证第一个token (int) 的位置
        assert_eq!(tokens[0].pos.line, 1);
        assert_eq!(tokens[0].pos.column, 1);
        assert_eq!(tokens[0].pos.offset, 0);
        assert_eq!(tokens[0].pos.len, 3);

        // 验证标识符 x 的位置
        assert_eq!(tokens[1].pos.line, 1);
        assert_eq!(tokens[1].pos.column, 5);
        assert_eq!(tokens[1].pos.offset, 4);
        assert_eq!(tokens[1].pos.len, 1);
    }

    #[test]
    fn test_error_handling() {
        let source = "int x = @;".to_string(); // @ 是无效字符
        let mut lexer = Lexer::new(source);
        let result = lexer.tokenize();

        assert!(result.is_err());
        let error = result.unwrap_err();
        assert!(error.to_string().contains("Unexpected character"));
    }

    #[test]
    fn test_unterminated_block_comment() {
        let source = "int x; /* unterminated comment".to_string();
        let mut lexer = Lexer::new(source);
        let result = lexer.tokenize();

        assert!(result.is_err());
        let error = result.unwrap_err();
        assert!(error.to_string().contains("Unterminated block comment"));
    }
}
