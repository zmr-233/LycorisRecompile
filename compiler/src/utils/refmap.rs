//| 一个简单的Id

use refkey_utils::RefUtils;
use slotmap::{Key, KeyData, SecondaryMap, SlotMap, new_key_type};
use std::ops::{Index, IndexMut};

// 使用SlotMap解决enum递归的Box/Rc/Arc装箱麻烦
new_key_type! {
    #[derive(RefUtils)]
    pub struct RefKey;

    // === AST节点引用 ===
    /// 编译单元引用
    #[derive(RefUtils)]
    pub struct CompUnitRef;
    /// 声明引用
    #[derive(RefUtils)]
    pub struct DeclRef;
    /// 语句引用
    #[derive(RefUtils)]
    pub struct StmtRef;
    /// 表达式引用
    #[derive(RefUtils)]
    pub struct ExprRef;

    // === SSA/IR引用 ===
    /// 类型系统
    #[derive(RefUtils)]
    pub struct TypeRef;
    /// 全局符号引用
    #[derive(RefUtils)]
    pub struct GlobalRef;
    /// 函数引用
    #[derive(RefUtils)]
    pub struct FunctionRef;
    /// 基本块引用
    #[derive(RefUtils)]
    pub struct BasicBlockRef;
    /// 指令引用
    #[derive(RefUtils)]
    pub struct InstructionRef;
    /// 常量引用
    #[derive(RefUtils)]
    pub struct ConstantRef;
    /// 数组内存引用
    #[derive(RefUtils)]
    pub struct ArrayMemRef;
}

pub type RefSecMap<K, V> = SecondaryMap<K, V>;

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

#[cfg(feature = "intern-stats")]
use std::{
    any::TypeId,
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

/// RefMap在intern的时候可能复杂度会比较高，设置了 --feature intern-stats 测试一下
#[cfg(feature = "intern-stats")]
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct InternStats {
    call_count: usize,
    total_queries: usize,
    max_queries_per_call: usize,
}

#[cfg(feature = "intern-stats")]
impl InternStats {
    #[allow(dead_code)]
    fn new() -> Self {
        Self {
            call_count: 0,
            total_queries: 0,
            max_queries_per_call: 0,
        }
    }

    #[allow(dead_code)]
    fn record_call(&mut self, queries: usize) {
        self.call_count += 1;
        self.total_queries += queries;
        self.max_queries_per_call = self.max_queries_per_call.max(queries);
    }
}

#[cfg(feature = "intern-stats")]
#[allow(dead_code)]
static INTERN_STATS: OnceLock<Mutex<HashMap<TypeId, InternStats>>> = OnceLock::new();

#[cfg(feature = "intern-stats")]
#[allow(dead_code)]
fn get_stats_map() -> &'static Mutex<HashMap<TypeId, InternStats>> {
    INTERN_STATS.get_or_init(|| Mutex::new(HashMap::new()))
}

impl<K: Key + 'static, V> RefMap<K, V> {
    /// 辅助函数：使用谓词函数查找值并返回键，同时记录统计信息
    fn with_predicate<F>(&self, predicate: F) -> Option<K>
    where
        F: Fn(&V) -> bool,
    {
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
            let mut result = None;
            for (k, v) in self.iter() {
                queries += 1;
                if predicate(v) {
                    result = Some(k);
                    break;
                }
            }

            // 检查单次调用的查询复杂度
            if queries > 300 {
                panic!(
                    "High time complexity O(n) for intern {:?}, consider use BiMap",
                    queries
                );
            }

            stats.record_call(queries);
            result
        }

        #[cfg(not(feature = "intern-stats"))]
        {
            for (k, v) in self.iter() {
                if predicate(v) {
                    return Some(k);
                }
            }
            None
        }
    }

    fn find_with_stats(&self, val: &V) -> Option<K>
    where
        V: PartialEq,
    {
        self.with_predicate(|v| *v == *val)
    }

    pub fn intern(&mut self, val: V) -> K
    where
        V: PartialEq,
    {
        if let Some(existing_key) = self.find_with_stats(&val) {
            existing_key
        } else {
            self.insert(val)
        }
    }

    /// 直接查找值
    pub fn find(&self, val: V) -> Option<K>
    where
        V: PartialEq,
    {
        self.find_with_stats(&val)
    }

    /// 根据提取函数查找匹配的键
    pub fn find_by<T, F>(&self, target: T, extractor: F) -> Option<K>
    where
        T: PartialEq,
        F: Fn(&V) -> T,
    {
        self.with_predicate(|v| extractor(v) == target)
    }

    /// 根据提取函数查找匹配的键 -- 引用
    pub fn find_by_ref<T, U, F>(&self, target: T, extractor: F) -> Option<K>
    where
        T: PartialEq<U>,
        F: Fn(&V) -> U,
    {
        self.with_predicate(|v| target == extractor(v))
    }

    /// 专门字符串查找
    pub fn find_str<F>(&self, target: &str, extractor: F) -> Option<K>
    where
        F: Fn(&V) -> &str,
    {
        self.with_predicate(|v| extractor(v) == target)
    }
}
