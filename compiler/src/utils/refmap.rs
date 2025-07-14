//| 一个简单的Id

use slotmap::{Key, SecondaryMap, SlotMap, new_key_type};
use std::any::TypeId;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::ops::{Index, IndexMut};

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

    // === SSA额外引用类型 ===
    /// 全局符号引用
    pub struct GlobalRef;
    /// 函数引用
    pub struct FunctionRef;
    /// 基本块引用
    pub struct BasicBlockRef;
    /// 指令引用
    pub struct InstructionRef;
    /// 常量引用
    pub struct ConstantRef;
    /// 数组内存引用
    pub struct ArrayMemRef;
}

pub type RefSecMap<K, V> = SecondaryMap<K, V>;

#[cfg(feature = "intern-stats")]
#[derive(Debug, Clone)]
struct InternStats {
    call_count: usize,
    total_queries: usize,
    max_queries_per_call: usize,
}

#[cfg(feature = "intern-stats")]
impl InternStats {
    fn new() -> Self {
        Self {
            call_count: 0,
            total_queries: 0,
            max_queries_per_call: 0,
        }
    }

    fn record_call(&mut self, queries: usize) {
        self.call_count += 1;
        self.total_queries += queries;
        self.max_queries_per_call = self.max_queries_per_call.max(queries);
    }
}

#[derive(Debug, Clone)]
pub struct RefMap<K: Key, V> {
    inner: SlotMap<K, V>,
}

impl<K: Key, V> RefMap<K, V> {
    pub fn new() -> Self {
        Self {
            inner: SlotMap::with_key(),
        }
    }

    pub fn with_key() -> Self {
        Self {
            inner: SlotMap::with_key(),
        }
    }

    pub fn insert(&mut self, val: V) -> K {
        self.inner.insert(val)
    }

    pub fn get(&self, key: K) -> Option<&V> {
        self.inner.get(key)
    }

    pub fn get_mut(&mut self, key: K) -> Option<&mut V> {
        self.inner.get_mut(key)
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = (K, &V)> {
        self.inner.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (K, &mut V)> {
        self.inner.iter_mut()
    }
}

impl<K: Key, V> Default for RefMap<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Key, V> Index<K> for RefMap<K, V> {
    type Output = V;
    
    fn index(&self, key: K) -> &Self::Output {
        &self.inner[key]
    }
}

impl<K: Key, V> IndexMut<K> for RefMap<K, V> {
    fn index_mut(&mut self, key: K) -> &mut Self::Output {
        &mut self.inner[key]
    }
}

// RefMap在intern的时候可能复杂度会比较高，设置了 --feature intern-stats 测试一下
#[cfg(feature = "intern-stats")]
static INTERN_STATS: OnceLock<Mutex<HashMap<TypeId, InternStats>>> = OnceLock::new();

#[cfg(feature = "intern-stats")]
fn get_stats_map() -> &'static Mutex<HashMap<TypeId, InternStats>> {
    INTERN_STATS.get_or_init(|| Mutex::new(HashMap::new()))
}

impl<K: Key + 'static, V> RefMap<K, V>
where
    V: PartialEq,
{
    pub fn intern(&mut self, val: V) -> K {
        #[cfg(feature = "intern-stats")]
        {
            let type_id = TypeId::of::<K>();
            let stats_map = get_stats_map();
            let mut stats_guard = stats_map.lock().unwrap();
            let stats = stats_guard.entry(type_id).or_insert_with(InternStats::new);

            // 检查累计调用次数
            if stats.call_count >= 10000 {
                panic!(
                    "intern called too many times for type {:?}: {} calls, {} total queries",
                    std::any::type_name::<K>(),
                    stats.call_count,
                    stats.total_queries
                );
            }

            let mut queries = 0;
            for (k, v) in self.iter() {
                queries += 1;
                if *v == val {
                    stats.record_call(queries);
                    return k;
                }
            }

            // 检查单次调用的查询复杂度
            if queries > 300 {
                panic!(
                    "High time complexity O(n) for intern {:?}, consider use BiMap",
                    queries
                );
            }

            let result = self.insert(val);
            stats.record_call(queries);
            result
        }

        #[cfg(not(feature = "intern-stats"))]
        {
            for (k, v) in self.iter() {
                if *v == val {
                    return k;
                }
            }

            self.insert(val)
        }
    }
}
