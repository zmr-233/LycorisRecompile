//| 一个简单的Id

use slotmap::{ SecondaryMap, SlotMap, new_key_type};
pub use slotmap::Key;
// 使用SlotMap解决enum递归的Box/Rc/Arc装箱麻烦
new_key_type! {
    pub struct RefKey;

    // === AST节点引用 ===
    /// 编译单元引用
    pub struct CompUnitRef;
    /// 声明引用  
    pub struct DeclRef;
    /// 语句引用
    pub struct StmtRef;
    /// 表达式引用
    pub struct ExprRef;

    // === SSA/IR引用 ===
    /// 类型系统
    pub struct TypeRef;
    /// 函数
    pub struct FnRef;
    /// 基本块
    pub struct BlockRef;
    /// 全局符号
    pub struct SymbolRef;
    /// 指令
    pub struct InstRef;

    /// 块参数 -- 替代Phi
    pub struct BlockParamRef;
    /// 函数参数
    pub struct FnParamRef;
    /// 闭包捕获自由变量 -- 肯定用不到但写着玩吧 :)
    pub struct FnFreeVarRef;

    /// 内存区域
    pub struct MemRef;

    /// 内存令牌 -- 用于Memory SSA
    pub struct MTRef;

    

    // pub struct ;
    // pub struct ;
    // pub struct ;
    // pub struct ;
    // pub struct ;
    // pub struct ;
    // pub struct ;
    // pub struct ;
}

pub type RefMap<K, V> = SlotMap<K, V>;
pub type RefSecMap<K, V> = SecondaryMap<K, V>;
