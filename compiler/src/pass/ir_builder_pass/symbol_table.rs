use crate::{
    parser::ast,
    prelude::*,
    ssa::ir as ssa,
    utils::refmap::{FnRef, InstRef},
};
use std::collections::HashMap;

/// 定义符号的种类，用于区分不同的命名实体。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    /// 全局变量。
    GlobalVar,
    /// 局部变量，通常在函数栈帧上分配。
    LocalVar,
    /// 编译时常量。
    Const,
    /// 函数。
    Function,
}

/// 符号信息的核心数据结构。
/// 包含了足够丰富的信息，以支持未来的各种优化。
/// 实现了 Clone，以简化所有权和生命周期管理。
#[derive(Debug, Clone)]
pub struct Symbol {
    /// 符号在源代码中的原始名称。
    pub name: String,
    /// 符号的种类（变量、函数等）。
    pub kind: SymbolKind,
    /// 与此符号关联的当前 SSA 值。
    /// 对于可变变量，这是指向其栈分配的指针 `Value::InstValue(Alloc)`.
    /// 对于函数，这是 `ssa::Value::Function(FnRef)`.
    /// 对于常量，这是其字面值 `ssa::Value::Int32` 等.
    pub value: ssa::Value,
    /// 符号的 SSA 类型。
    /// 对于变量，这是其指针类型 `ptr<T>` 或 `ptr<[N x T]>`.
    /// 对于函数，这是其函数类型.
    pub ty: TypeRef,
    /// 符号的原始 AST 类型，用于提供更丰富的上下文或调试。
    pub ast_ty: ast::Type,
    /// 如果为 true，表示该符号代表一个可变变量（由 'const' 关键字决定）。
    pub is_mutable: bool,
    /// 对于局部变量，此字段持有创建其栈存储的 `Alloc` 指令的引用。
    /// 这对于内存到寄存器（mem2reg）优化和别名分析至关重要。
    pub alloc_inst: Option<InstRef>,
    /// 此符号被定义的词法作用域深度。
    pub scope_depth: usize,

    /// 此变量的地址是否曾被获取。
    /// 如果为 true，该变量通常不能被提升到 SSA 虚拟寄存器中（mem2reg 失败），
    /// 因为可能存在未知的别名指针访问它。
    /// 在 `build_lval` 中被设置。
    pub is_address_taken: bool,

    /// 此符号被读取（使用）的次数。
    /// 对于局部变量，如果 use_count 为 0 且地址未被获取，它可能是死代码。
    /// 在 `build_expr` 中被递增。
    pub use_count: u32,

    /// 对于数组，此字段缓存其退化为指向第一个元素的指针后的 SSA 值。
    /// 这可以避免在每次使用数组时都生成冗余的 `Bitcast` 指令。
    /// 在 `FunctionBuilder::build_expr` 中被填充和使用。
    pub decayed_ptr: Option<ssa::Value>,
}

/// 代表一个词法作用域，存储该作用域内定义的符号。
#[derive(Debug, Clone, Default)]
struct Scope {
    /// 将变量名映射到其完整的符号信息。
    symbols: HashMap<String, Symbol>,
}

impl Scope {
    fn new() -> Self {
        Self::default()
    }
}

/// 符号表，管理所有作用域和符号。
/// 内部实现为一个作用域栈。
#[derive(Debug, Clone)]
pub struct SymbolTable {
    /// 作用域栈。最后一个元素是当前作用域。
    scopes: Vec<Scope>,
    /// 当前作用域的嵌套深度。
    /// 0 代表全局作用域，1 代表函数级作用域，2+ 代表嵌套块作用域。
    current_depth: usize,
}

impl SymbolTable {
    /// 创建一个新的符号表，并自动进入全局作用域（深度为 0）。
    pub fn new() -> Self {
        Self {
            scopes: vec![Scope::new()], // 以全局作用域开始
            current_depth: 0,
        }
    }
    pub fn get_all_mutable_vars_in_scope(&self) -> Vec<Symbol> {
        let mut vars = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for scope in self.scopes.iter().rev() {
            for symbol in scope.symbols.values() {
                // 只关心可变的、在栈上分配的局部变量
                if symbol.is_mutable
                    && symbol.kind == SymbolKind::LocalVar
                    && !seen.contains(&symbol.name)
                {
                    vars.push(symbol.clone());
                    seen.insert(symbol.name.clone());
                }
            }
        }
        vars
    }
    /// 进入一个新的、更深层次的作用域。
    pub fn enter_scope(&mut self) {
        self.current_depth += 1;
        self.scopes.push(Scope::new());
    }

    /// 离开当前作用域，返回到父作用域。
    pub fn leave_scope(&mut self) {
        // 确保不会弹出全局作用域
        if self.current_depth > 0 {
            self.current_depth -= 1;
            self.scopes.pop();
        }
    }

    /// 在当前作用域中定义一个新符号。
    pub fn define(&mut self, symbol: Symbol) {
        let name = symbol.name.clone();
        self.scopes
            .last_mut()
            .expect("SymbolTable should always have at least one scope")
            .symbols
            .insert(name, symbol);
    }

    /// 根据名称查找符号，从当前作用域开始，向外层作用域依次搜索。
    ///
    /// 返回对符号的不可变引用。
    pub fn lookup(&self, name: &str) -> Option<&Symbol> {
        for scope in self.scopes.iter().rev() {
            if let Some(symbol) = scope.symbols.get(name) {
                return Some(symbol);
            }
        }
        None
    }

    /// 根据名称查找符号，提供可变访问权限。
    pub fn lookup_mut(&mut self, name: &str) -> Option<&mut Symbol> {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(symbol) = scope.symbols.get_mut(name) {
                return Some(symbol);
            }
        }
        None
    }

    /// 增加一个符号的使用计数。
    /// 当符号作为右值被读取时调用。
    pub fn increment_use_count(&mut self, name: &str) {
        if let Some(symbol) = self.lookup_mut(name) {
            symbol.use_count += 1;
        }
    }

    /// 标记一个符号的地址已被获取。
    /// 当符号作为左值或指针基址时调用。
    pub fn mark_address_taken(&mut self, name: &str) {
        if let Some(symbol) = self.lookup_mut(name) {
            symbol.is_address_taken = true;
        }
    }

    /// 新增：为符号设置其缓存的退化指针值。
    pub fn set_decayed_ptr(&mut self, name: &str, ptr: ssa::Value) {
        if let Some(symbol) = self.lookup_mut(name) {
            symbol.decayed_ptr = Some(ptr);
        }
    }

    /// 获取当前的作用域嵌套深度。
    pub fn get_current_scope_depth(&self) -> usize {
        self.current_depth
    }

    /// 返回一个迭代器，遍历所有作用域中的所有符号。
    ///
    /// 这是从外部安全访问所有符号的推荐方式，无需暴露内部结构。
    pub fn all_symbols(&self) -> impl Iterator<Item = &Symbol> {
        self.scopes.iter().flat_map(|scope| scope.symbols.values())
    }
}
