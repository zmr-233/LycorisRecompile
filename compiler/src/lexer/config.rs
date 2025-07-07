/// C 词法分析器的配置选项
#[derive(Debug, Clone, Copy)]
pub struct LexerConfig {
    /// Tab 字符代表的空格数
    pub tab_width: usize,

    /// 是否跳过注释，或者将注释作为 Token
    // pub ignore_comments: bool,

    /// 是否尝试识别预处理指令行
    pub handle_preprocessor: bool,
    // 是否启用 Token 后的检查器 (例如，检查未闭合的字符串字面量)
    //pub after_tokens_checker: bool,
}

/// 为 LexerConfig 实现 Default trait，提供一个方便的默认构造函数
/// `LexerConfig::default()` 获取一个标准配置
impl Default for LexerConfig {
    fn default() -> Self {
        // 与 CLexerConfig 中的默认值相匹配
        Self {
            tab_width: 4,
            //ignore_comments: true,
            handle_preprocessor: true,
            //after_tokens_checker: false,
        }
    }
}
