use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

// 确保引入了新的 Token 结构和 Lexer
use super::{config::LexerConfig, error::LexerError, lexer_impl::Lexer, token::Token};

/// 管理源文件代码和分析出的 Token。
///
/// 此结构体拥有源文本内容，并提供实用工具，用于将 Token 映射回
/// 它们在源文件中的原始位置，这对于错误报告和语言服务至关重要。
#[derive(Debug)]
pub struct SourceManager {
    file_path: PathBuf,
    source_text: String,
    /// 词法分析后生成的 Token 列表，按位置排序。
    tokens: Vec<Token>,
    /// 存储每行起始位置的字节偏移量 (0-based)，用于快速行列转换。
    /// line_map[0] 是第一行的起始偏移量 (0)。
    line_map: Vec<usize>,
}

impl SourceManager {
    /// 通过读取源文件创建一个新的 `SourceManager`。
    ///
    /// # 注意
    /// 创建后，需要调用 `tokenize()` 方法来执行词法分析并填充 Token 映射。
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self, io::Error> {
        let path = path.as_ref();
        if !path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("File not found: {}", path.display()),
            ));
        }
        if !path.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Path is not a file: {}", path.display()),
            ));
        }

        let source_text = fs::read_to_string(path)?;
        Ok(Self {
            file_path: path.to_path_buf(),
            source_text,
            tokens: Vec::new(),
            line_map: Vec::new(),
        })
    }

    /// 执行词法分析并构建内部的 Token 映射表。
    ///
    /// 这是进行任何位置查询之前必须调用的方法。
    /// 返回词法分析过程中可能出现的错误列表。
    pub fn tokenize(&mut self, config: Option<LexerConfig>) -> Vec<LexerError> {
        let lexer = Lexer::new(&self.source_text, config.unwrap_or_default());
        let mut errors = Vec::new();

        // 从 Lexer 收集 Token 和错误
        for result in lexer {
            match result {
                Ok(token) => self.tokens.push(token),
                Err(e) => errors.push(e),
            }
        }
        // Lexer 按顺序生成 Token，所以这里不需要排序。

        // 构建行映射表
        self.line_map.push(0); // 第 1 行从偏移量 0 开始
        self.line_map.extend(
            self.source_text.match_indices('\n').map(|(i, _)| i + 1), // 下一行的起始偏移量
        );

        errors
    }

    // --- 新增的高效查询函数 ---

    /// 1. 根据字节偏移量 (0-based) 查找 Token。
    ///
    /// 如果偏移量落在某个 Token 的 `[start, end)` 范围内，则返回该 Token。
    /// 使用二分搜索，时间复杂度为 O(log N)，其中 N 是 Token 的数量。
    pub fn get_token_at_offset(&self, offset: usize) -> Option<&Token> {
        // 使用 binary_search_by 查找第一个其 range.start > offset 的 Token
        let index = match self.tokens.binary_search_by(|t| t.range.start.cmp(&offset)) {
            Ok(i) => i, // 偏移量正好是某个 Token 的开头
            Err(i) => {
                // 偏移量在两个 Token 之间，我们关心的是前一个 Token
                if i > 0 {
                    i - 1
                } else {
                    return None;
                }
            }
        };

        // 检查找到的 Token 是否包含该偏移量
        self.tokens.get(index).filter(|t| t.range.contains(&offset))
    }

    /// 2. 根据行列号 (1-based) 查找 Token。
    ///
    /// 首先将行列号转换为字节偏移量，然后调用 `get_token_at_offset`。
    pub fn get_token_at_line_col(&self, line: usize, column: usize) -> Option<&Token> {
        let offset = self.line_col_to_offset(line, column)?;
        self.get_token_at_offset(offset)
    }

    /// 3. 获取指定字节范围内的所有完整 Token。
    ///
    /// 返回所有其范围 `[start, end)` 完全被查询范围 (0-based) 包含的 Token。
    pub fn get_tokens_in_range(&self, range: Range<usize>) -> Vec<&Token> {
        if self.tokens.is_empty() || range.is_empty() {
            return Vec::new();
        }

        // 使用二分搜索找到第一个可能在范围内的 Token 的索引
        let start_index = self
            .tokens
            .binary_search_by(|t| t.range.start.cmp(&range.start))
            .unwrap_or_else(|i| i);

        // 从该位置开始，收集所有完全包含在范围内的 Token
        self.tokens[start_index..]
            .iter()
            .take_while(|t| t.range.start < range.end) // 优化：一旦 Token 起始点超出范围，就停止
            .filter(|t| t.range.end <= range.end) // 确保 Token 的结尾也在范围内
            .collect()
    }

    // --- 辅助函数 ---

    /// 将行列号 (1-based) 转换为字节偏移量 (0-based)。
    pub fn line_col_to_offset(&self, line: usize, column: usize) -> Option<usize> {
        if line == 0 || column == 0 {
            return None;
        }
        // line-1 将 1-based 的行号转为 0-based 的 line_map 索引
        let line_start = *self.line_map.get(line - 1)?;
        // column-1 将 1-based 的列号转为 0-based 的偏移量
        Some(line_start + column - 1)
    }

    /// 将字节偏移量 (0-based) 转换为行列号 (1-based)。
    ///
    /// 如果偏移量无效，则返回 None。
    pub fn offset_to_line_col(&self, offset: usize) -> Option<(usize, usize)> {
        if offset > self.source_text.len() {
            return None;
        }

        // 使用二分搜索找到包含该偏移量的行。
        // `binary_search` 在找不到精确匹配时返回 `Err(i)`，其中 `i` 是插入点。
        // 我们需要的是该偏移量所在行的起始位置，也就是 `i-1`。
        let line_index = match self.line_map.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };

        let line_number = line_index + 1; // 转换为 1-based
        let line_start_offset = self.line_map[line_index];
        let column_number = offset - line_start_offset + 1; // 转换为 1-based

        Some((line_number, column_number))
    }

    /// 计算 Token 相对于源文本开头的起始字节偏移量。
    ///
    /// **0-based**
    pub fn get_source_location(token: &Token) -> usize {
        // Token 结构体中已直接存储了 0-based 的起始偏移量。
        token.range.start
    }

    /// 返回一个字节范围，表示 Token 在源文本中的位置。
    ///
    /// **0-based**
    pub fn get_source_range(token: &Token) -> Range<usize> {
        // Token 结构体中已直接存储了 0-based 的范围。
        token.range.clone()
    }

    /// 返回 Token 的行列号。
    ///
    /// **1-based**
    pub fn get_token_line_col(token: &Token) -> (usize, usize) {
        // Token 结构体中已直接存储了 1-based 的行列号。
        (token.line, token.column)
    }

    // --- 现有函数的保留和适配 ---

    /// 获取源文件的路径。
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// 获取完整的源文本。
    pub fn source_text(&self) -> &str {
        &self.source_text
    }

    /// 获取所有分析出的 Token 的不可变切片。
    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    /// 返回 Token 原始文本的字节长度。
    pub fn get_token_length(token: &Token) -> usize {
        token.range.len()
    }

    /// 一个辅助函数，用于获取特定行的代码以进行错误报告。
    /// 行号是 1-based 的。
    pub fn get_line_content(&self, line_number: usize) -> Option<&str> {
        if line_number == 0 {
            return None;
        }
        self.source_text.lines().nth(line_number - 1)
    }

    // --- 示例函数更新 ---
    pub fn lexer_from_file_example() {
        // 为示例创建一个临时文件
        let file_path = Path::new("test_example.c");
        // 将 r#" 改为 r#"int...，去掉前导换行符
        let file_content = r#"int main(int argc, char **argv) {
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

        match SourceManager::from_file(file_path) {
            Ok(mut source_manager) => {
                // 1. manager 需要是可变的
                // 2. 执行词法分析
                let errors = source_manager.tokenize(Some(LexerConfig::default()));
                if !errors.is_empty() {
                    eprintln!("词法分析时发现错误: {:?}", errors);
                }

                println!("\n--- 打印所有 Tokens ---");
                for token in source_manager.tokens() {
                    println!(
                        "Token: {:<18} | Value: {:<15} | Range: {:?} | Line: {}, Col: {}",
                        token.token_type.to_string(),
                        format!("\"{}\"", token.value),
                        token.range,
                        token.line,
                        token.column
                    );
                }

                println!("\n--- 从偏移量查询token方法演示 ---");

                // 示例 1: 根据偏移量查找 (偏移量 5 (0-based) 对应 "main" 的 'a')
                let offset = 5;
                if let Some(token) = source_manager.get_token_at_offset(offset) {
                    println!(
                        "偏移量 {} 处的 Token: {:?} (文本: '{}')",
                        offset, token.token_type, token.value
                    );
                } else {
                    println!("在偏移量 {} 处未找到 Token", offset);
                }

                // 示例 2: 根据行列号查找 (第 4 行, 第 11 列 (1-based) 对应 "value")
                let (line, col) = (4, 11);
                if let Some(token) = source_manager.get_token_at_line_col(line, col) {
                    println!(
                        "行列号 ({}, {}) 处的 Token: {:?} (文本: '{}')",
                        line, col, token.token_type, token.value
                    );
                } else {
                    println!("在行列号 ({}, {}) 处未找到 Token", line, col);
                }

                // 示例 3: 根据范围查找 (包含 "value = 1.23e-4;")
                let range = 60..80;
                let tokens_in_range = source_manager.get_tokens_in_range(range.clone());
                println!("\n范围 {:?} 中的 Tokens:", range);
                for token in tokens_in_range {
                    println!("  - {:?} (文本: '{}')", token.token_type, token.value);
                }
            }
            Err(e) => eprintln!("创建 SourceManager 时出错: {}", e),
        }

        // 清理临时文件
        let _ = fs::remove_file(file_path);
    }
}
