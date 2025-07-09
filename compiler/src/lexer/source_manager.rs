use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::{Lexer, LexerConfig, Token, TokenType};

/// 管理源文件代码。
///
/// 此结构体拥有源文本内容，并提供实用工具，用于将 Token 映射回
/// 它们在源文件中的原始位置，这对于错误报告至关重要。
#[derive(Debug)]
pub struct SourceManager {
    file_path: PathBuf,
    source_text: String,
}

impl SourceManager {
    /// 通过读取源文件创建一个新的 `SourceManager`。
    ///
    /// # 参数
    /// * `path` - 源文件的路径。
    ///
    /// # 返回
    /// 如果文件不存在或无法读取，则返回 `io::Error`。
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self, io::Error> {
        let path = path.as_ref();
        if !path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("File not found: {}", path.display()),
            )); // 后续换成统一的Err TODO
        }
        if !path.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Path is not a file: {}", path.display()),
            )); // 后续换成统一的Err TODO
        }

        let source_text = fs::read_to_string(path)?;
        Ok(Self {
            file_path: path.to_path_buf(),
            source_text,
        })
    }

    /// 返回一个 `Lexer` 实例，用于从此 `SourceManager` 管理的源文本中生成 Token。
    ///
    /// 返回的 `Lexer` 借用了 `SourceManager` 中的源文本。
    ///
    /// ## 参数
    /// * `config` - 一个可选的 `LexerConfig`。如果为 `None`，则使用 `LexerConfig::default()`。
    pub fn lexer<'a>(&'a self, config: Option<LexerConfig>) -> Lexer<'a> {
        Lexer::new(&self.source_text, config.unwrap_or_default())
    }

    /// 计算 Token 相对于源文本开头的起始字节偏移量。
    ///
    /// **0-based**
    pub fn get_source_location<'a>(&self, token: &Token<'a>) -> usize {
        // 这之所以有效，是因为 token 的 `value` 是原始 `source_text` 的一个切片。
        // 它们起始内存地址的差异即为偏移量。
        token.value.as_ptr() as usize - self.source_text.as_ptr() as usize
    }

    /// 返回 Token 原始文本的字节长度。
    pub fn get_token_length(token: &Token<'_>) -> usize {
        token.value.len()
    }

    /// 返回一个字节范围，表示 Token 在源文本中的位置。
    ///
    /// **0-based**
    pub fn get_source_range<'a>(&self, token: &Token<'a>) -> Range<usize> {
        let start = self.get_source_location(token);
        let end = start + Self::get_token_length(token);
        start..end
    }

    /// 获取源文件的路径。
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// 获取完整的源文本。
    pub fn source_text(&self) -> &str {
        &self.source_text
    }

    /// 一个辅助函数，用于获取特定行的代码以进行错误报告。
    /// 行号是 1-based 的。
    pub fn get_line_content(&self, line_number: usize) -> Option<&str> {
        if line_number == 0 {
            return None;
        }
        self.source_text.lines().nth(line_number - 1)
    }

    pub fn lexer_from_file_example() {
        // 为示例创建一个临时文件
        let file_path = Path::new("test_example.c");
        let file_content = r#"
int main(int argc, char **argv) {
    // This is a comment
    float value = 1.23e-4;
    if (value > 0) {
        return 0; /* block comment */
    }
    return 1;
}
"#;
        if let Err(e) = fs::write(file_path, file_content) {
            eprintln!("无法写入测试文件: {}", e);
            return;
        }

        println!("--- 从文件进行词法分析: {} ---", file_path.display());

        // 1. 从文件创建 SourceManager。这满足了你的第一个需求的核心部分：
        //    从文件路径读取源码并准备进行词法分析。
        match SourceManager::from_file(file_path) {
            Ok(source_manager) => {
                // 2. 从 source_manager 创建一个词法分析器。
                //    config 参数是可选的。
                let config = Some(LexerConfig::default());
                let lexer = source_manager.lexer(config);

                // 收集所有 token 以便后续处理
                let tokens: Vec<_> = lexer.filter_map(Result::ok).collect();

                println!("\n--- 生成的 Tokens 及其位置信息 ---");
                for token in &tokens {
                    // 3. 使用 SourceManager 获取每个 token 的位置信息
                    let location = source_manager.get_source_location(token); // 需求 2
                    let length = SourceManager::get_token_length(token); // 需求 3
                    let range = source_manager.get_source_range(token); // 需求 4

                    println!(
                        "Token: {:<18} | Value: {:<15} | Loc: {:<4} | Len: {:<3} | Range: {:?}",
                        token.token_type.to_string(),
                        format!("\"{}\"", token.value),
                        location,
                        length,
                        range
                    );
                }

                // 演示如何使用 SourceManager 进行错误报告
                if let Some(error_token) = tokens
                    .iter()
                    .find(|t| t.token_type == TokenType::FloatLiteral)
                {
                    println!("\n--- 错误报告示例 ---");
                    let line_num = error_token.line;
                    if let Some(line_content) = source_manager.get_line_content(line_num) {
                        println!("错误发生在第 {} 行: {}", line_num, line_content.trim());
                        let col = error_token.column;
                        // 打印一个指向错误的尖号
                        println!(
                            "{}{}",
                            " ".repeat(format!("错误发生在第 {} 行: ", line_num).len() + col - 1),
                            "^".repeat(SourceManager::get_token_length(error_token))
                        );
                        println!("  -> 在列 {} 找到 Token '{}'", col, error_token.value);
                    }
                }
            }
            Err(e) => {
                eprintln!("创建 SourceManager 时出错: {}", e);
            }
        }

        // 清理临时文件
        let _ = fs::remove_file(file_path);
    }
}
