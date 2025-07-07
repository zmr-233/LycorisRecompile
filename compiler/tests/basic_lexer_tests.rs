mod lexer;

use lexer::{Lexer, LexerConfig, TokenType};
use std::fs;
use std::path::PathBuf;

// 用于定义期望的结果
// 修改为拥有字符串数据，而不是借用
#[derive(Debug, PartialEq)]
struct ExpectedToken {
    token_type: TokenType,
    value: String,                  // 改为 String 而不是 &'static str
    literal_prefix: Option<String>, // 改为 Option<String> 而不是 Option<&'static str>
    delimiter: Option<char>,
}

// 辅助函数，用于读取测试文件
fn read_test_file(filename: &str) -> String {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests/basic_lexer_tests");
    path.push(filename);
    fs::read_to_string(&path).unwrap_or_else(|_| panic!("无法读取测试文件: {:?}", path))
}

// 核心辅助函数，类似于 C++ 中的 ExpectTokens
fn expect_tokens(source: &str, expected: Vec<ExpectedToken>) {
    let config = LexerConfig::default();
    let lexer = Lexer::new(source, config);

    // 将词法分析器的结果（Result<Token, LexerError>）收集起来
    let actual_results: Vec<_> = lexer.collect();

    // 将实际的 Token 转换为可比较的 ExpectedToken
    let actual_tokens: Vec<ExpectedToken> = actual_results
        .into_iter()
        .map(|res| {
            // 在这里我们假设测试应该总是成功，如果失败则 panic
            let token = res.expect("词法分析时发生错误");
            ExpectedToken {
                token_type: token.token_type,
                value: token.value.to_string(),       // 转换为 String
                literal_prefix: token.literal_prefix, // 已经是 Option<String>
                delimiter: token.delimiter,
            }
        })
        .collect();

    // 使用 assert_eq! 进行比较，如果失败，它会漂亮地打印出差异
    assert_eq!(actual_tokens, expected);
}

#[test]
fn test_empty_input() {
    let source = read_test_file("empty_input.c");
    let expected = vec![ExpectedToken {
        token_type: TokenType::Eof,
        value: "".to_string(),
        literal_prefix: None,
        delimiter: None,
    }];
    expect_tokens(&source, expected);
}

#[test]
fn test_keywords() {
    let source = read_test_file("keywords.c");
    let expected = vec![
        ExpectedToken {
            token_type: TokenType::Int,
            value: "int".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::Identifier,
            value: "main".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::Void,
            value: "void".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::Eof,
            value: "".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
    ];
    expect_tokens(&source, expected);
}

#[test]
fn test_identifiers() {
    // 1、标识符 Ident
    let source = read_test_file("identifiers.c");
    let expected = vec![
        ExpectedToken {
            token_type: TokenType::Identifier,
            value: "var_name".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::Identifier,
            value: "_anotherId".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::Identifier,
            value: "id123".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::Eof,
            value: "".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
    ];
    expect_tokens(&source, expected);
}

#[test]
fn test_integer_literals() {
    // 3、数值常量 整数和浮点数(包括8进制和16进制)
    let source = read_test_file("integer_literals.c");
    let expected = vec![
        ExpectedToken {
            token_type: TokenType::IntegerLiteral,
            value: "123".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::IntegerLiteral,
            value: "0".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::IntegerLiteral,
            value: "0x1A".to_string(),
            literal_prefix: Some("0x".to_string()),
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::IntegerLiteral,
            value: "0X22".to_string(),
            literal_prefix: Some("0X".to_string()),
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::IntegerLiteral,
            value: "077".to_string(),
            literal_prefix: Some("0".to_string()),
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::Eof,
            value: "".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
    ];
    expect_tokens(&source, expected);
}

#[test]
fn test_float_literals() {
    let source = read_test_file("float_literals.c");
    let expected = vec![
        ExpectedToken {
            token_type: TokenType::FloatLiteral,
            value: "3.14".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::FloatLiteral,
            value: "0.5".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::FloatLiteral,
            value: ".5".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::FloatLiteral,
            value: "1e10".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::FloatLiteral,
            value: "2.E-5".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::Eof,
            value: "".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
    ];
    expect_tokens(&source, expected);
}

#[test]
fn test_string_literals() {
    let source = read_test_file("string_literals.c");
    let expected = vec![
        ExpectedToken {
            token_type: TokenType::StringLiteral,
            value: "hello".to_string(),
            literal_prefix: None,
            delimiter: Some('"'),
        },
        ExpectedToken {
            token_type: TokenType::StringLiteral,
            value: "world\\n\\t\\\"".to_string(),
            literal_prefix: None,
            delimiter: Some('"'),
        },
        ExpectedToken {
            token_type: TokenType::Eof,
            value: "".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
    ];
    expect_tokens(&source, expected);
}

#[test]
fn test_char_literals() {
    let source = read_test_file("char_literals.c");
    let expected = vec![
        ExpectedToken {
            token_type: TokenType::CharLiteral,
            value: "a".to_string(),
            literal_prefix: None,
            delimiter: Some('\''),
        },
        ExpectedToken {
            token_type: TokenType::CharLiteral,
            value: "\\n".to_string(),
            literal_prefix: None,
            delimiter: Some('\''),
        },
        ExpectedToken {
            token_type: TokenType::CharLiteral,
            value: "\\'".to_string(),
            literal_prefix: None,
            delimiter: Some('\''),
        },
        ExpectedToken {
            token_type: TokenType::Eof,
            value: "".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
    ];
    expect_tokens(&source, expected);
}

// 错误
#[test]
fn test_unterminated_string() {
    let source = read_test_file("unterminated_string.c");
    let config = LexerConfig::default();
    let lexer = Lexer::new(&source, config);
    let results: Vec<_> = lexer.collect();

    // 检查迭代器是否在某个点返回了错误
    let has_error = results.iter().any(|res| res.is_err());
    assert!(has_error, "未终止的字符串应该产生一个词法错误");

    // 你还可以进一步检查错误的具体类型
    if let Some(Err(e)) = results.iter().find(|res| res.is_err()) {
        assert!(e.message.contains("Unterminated string literal"));
    }
}

#[test]
fn test_line_comment() {
    // 2、注释 单行注释
    let source = read_test_file("line_comment.c");
    let expected = vec![
        ExpectedToken {
            token_type: TokenType::Int,
            value: "int".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::Eof,
            value: "".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
    ];
    expect_tokens(&source, expected);
}

#[test]
fn test_block_comment() {
    // 3、注释 块注释
    let source = read_test_file("block_comment.c");
    let expected = vec![
        ExpectedToken {
            token_type: TokenType::Void,
            value: "void".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
        ExpectedToken {
            token_type: TokenType::Eof,
            value: "".to_string(),
            literal_prefix: None,
            delimiter: None,
        },
    ];
    expect_tokens(&source, expected);
}
