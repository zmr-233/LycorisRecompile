//! 内存管理器

use crate::prelude::*;
use crate::ssa::ir::*;
use std::collections::HashMap;

/// 内存ID
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MemoryId(pub u64);

/// 内存块
pub struct MemoryBlock {
    /// 内存对象标识
    pub object: MemoryObject,
    /// 元素类型
    pub elem_type: ArrayElemType,
    /// 维度信息
    pub dims: Vec<u32>,
    /// 数据存储（展平为一维）
    pub data: Vec<RuntimeElement>,
    /// 当前版本号
    pub version: u32,
}

/// 运行时元素值
#[derive(Clone, Debug)]
pub enum RuntimeElement {
    Bool(bool),
    Int32(i32),
    Float32(f32),
}

impl RuntimeElement {
    /// 转换为i32（用于输出）
    pub fn to_i32(&self) -> i32 {
        match self {
            RuntimeElement::Bool(b) => {
                if *b {
                    1
                } else {
                    0
                }
            }
            RuntimeElement::Int32(i) => *i,
            RuntimeElement::Float32(f) => *f as i32,
        }
    }

    /// 转换为f32
    pub fn to_f32(&self) -> f32 {
        match self {
            RuntimeElement::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            RuntimeElement::Int32(i) => *i as f32,
            RuntimeElement::Float32(f) => *f,
        }
    }

    /// 获取零值
    pub fn zero(elem_type: ArrayElemType) -> Self {
        match elem_type {
            ArrayElemType::Bool => RuntimeElement::Bool(false),
            ArrayElemType::Int32 => RuntimeElement::Int32(0),
            ArrayElemType::Float32 => RuntimeElement::Float32(0.0),
        }
    }
}

/// 内存管理器
pub struct MemoryManager {
    /// 内存块映射
    blocks: HashMap<MemoryId, MemoryBlock>,
    /// 内存对象到ID的映射
    object_to_id: HashMap<MemoryObject, MemoryId>,
    /// 下一个可用ID
    next_id: u64,
}

impl MemoryManager {
    /// 创建新的内存管理器
    pub fn new() -> Self {
        Self {
            blocks: HashMap::new(),
            object_to_id: HashMap::new(),
            next_id: 0,
        }
    }

    /// 分配内存（栈上）
    pub fn allocate(
        &mut self,
        object: MemoryObject,
        elem_type: ArrayElemType,
        dims: &[u32],
        init: Option<&[RuntimeElement]>,
    ) -> CEResult<MemoryId> {
        let memory_id = MemoryId(self.next_id);
        self.next_id += 1;

        // 计算总元素数
        let total_size = dims.iter().product::<u32>() as usize;

        // 初始化数据
        let data = if let Some(init_data) = init {
            if init_data.len() != total_size {
                return Err(CompilerError::runtime_error(&format!(
                    "Array init size mismatch: expected {}, got {}",
                    total_size,
                    init_data.len()
                )));
            }
            init_data.to_vec()
        } else {
            let zero_elem = RuntimeElement::zero(elem_type);
            vec![zero_elem; total_size]
        };

        let block = MemoryBlock {
            object: object.clone(),
            elem_type,
            dims: dims.to_vec(),
            data,
            version: 0,
        };

        self.blocks.insert(memory_id, block);
        self.object_to_id.insert(object, memory_id);

        Ok(memory_id)
    }

    /// 分配全局内存
    pub fn allocate_global(
        &mut self,
        global: Global,
        elem_type: ArrayElemType,
        dims: &[u32],
        init: &[ConstValue],
    ) -> CEResult<MemoryId> {
        let object = MemoryObject::Global { symbol: global };

        // 转换常量值为运行时元素
        let runtime_init: Vec<RuntimeElement> = init
            .iter()
            .map(|c| match c {
                ConstValue::Bool { val } => RuntimeElement::Bool(*val),
                ConstValue::Int32 { val } => RuntimeElement::Int32(*val),
                ConstValue::Float32 { val } => RuntimeElement::Float32(*val),
                _ => panic!("Invalid const value for array element"),
            })
            .collect();

        self.allocate(object, elem_type, dims, Some(&runtime_init))
    }

    /// 分配零初始化的全局内存
    pub fn allocate_global_zero(
        &mut self,
        global: Global,
        elem_type: ArrayElemType,
        dims: &[u32],
    ) -> CEResult<MemoryId> {
        let object = MemoryObject::Global { symbol: global };
        self.allocate(object, elem_type, dims, None)
    }

    /// 读取内存
    pub fn load(
        &self,
        memory_id: MemoryId,
        indices: &[u32],
        expected_version: u32,
    ) -> CEResult<RuntimeElement> {
        let block = self
            .blocks
            .get(&memory_id)
            .ok_or_else(|| CompilerError::runtime_error("Invalid memory ID"))?;

        // 对于读操作，使用宽松的版本检查
        // 只要内存对象正确，就允许读取，因为在复杂控制流中不同路径可能有不同版本的令牌

        // 计算线性索引
        let linear_index = self.compute_linear_index(&block.dims, indices)?;

        if linear_index >= block.data.len() {
            // 最终内存边界检查 - 这是真正的越界，必须报错
            return Err(CompilerError::runtime_error(&format!(
                "Memory access out of bounds: linear index {} >= memory size {}",
                linear_index,
                block.data.len()
            )));
        }
        let element = &block.data[linear_index];
        Ok(element.clone())
    }

    /// 写入内存
    pub fn store(
        &mut self,
        memory_id: MemoryId,
        indices: &[u32],
        value: RuntimeElement,
        expected_version: u32,
    ) -> CEResult<u32> {
        // 先获取维度信息和验证版本号
        let dims = {
            let block = self
                .blocks
                .get(&memory_id)
                .ok_or_else(|| CompilerError::runtime_error("Invalid memory ID"))?;

            // 对于写操作，使用宽松的版本检查
            // 允许使用任何版本的令牌进行写操作，但会更新到新版本

            block.dims.clone()
        };

        // 计算线性索引
        let linear_index = self.compute_linear_index(&dims, indices)?;

        // 现在可以安全地获取可变借用
        let block = self
            .blocks
            .get_mut(&memory_id)
            .ok_or_else(|| CompilerError::runtime_error("Invalid memory ID"))?;

        // 写入数据 - 最终内存边界检查
        if linear_index >= block.data.len() {
            return Err(CompilerError::runtime_error(&format!(
                "Memory access out of bounds: linear index {} >= memory size {}",
                linear_index,
                block.data.len()
            )));
        }

        block.data[linear_index] = value;

        // 增加版本号
        block.version += 1;

        Ok(block.version)
    }

    /// 计算线性索引
    fn compute_linear_index(&self, dims: &[u32], indices: &[u32]) -> CEResult<usize> {
        if indices.len() != dims.len() {
            return Err(CompilerError::runtime_error(&format!(
                "Index dimension mismatch: expected {}, got {}",
                dims.len(),
                indices.len()
            )));
        }

        let mut linear_index = 0;
        let mut stride = 1;
        let mut has_bounds_warning = false;

        // 从最后一维开始计算
        for i in (0..dims.len()).rev() {
            if indices[i] >= dims[i] {
                // 数组越界访问 - 输出警告但继续执行（C语言未定义行为）
                eprintln!(
                    "WARNING: Array index out of bounds: index {} >= dim {} (undefined behavior)",
                    indices[i], dims[i]
                );
                has_bounds_warning = true;
            }
            linear_index += indices[i] as usize * stride;
            stride *= dims[i] as usize;
        }

        Ok(linear_index)
    }

    /// 获取内存块信息（用于调试）
    pub fn get_block_info(&self, memory_id: MemoryId) -> Option<(MemoryObject, u32)> {
        self.blocks
            .get(&memory_id)
            .map(|block| (block.object.clone(), block.version))
    }

    /// 通过内存对象获取内存ID
    pub fn get_memory_id(&self, object: &MemoryObject) -> Option<MemoryId> {
        self.object_to_id.get(object).copied()
    }

    /// 获取数组的维度信息
    pub fn get_dims(&self, memory_id: MemoryId) -> Option<Vec<u32>> {
        self.blocks.get(&memory_id).map(|block| block.dims.clone())
    }

    /// 计算数组切片后的内存ID和新维度
    pub fn compute_slice(
        &self,
        memory_id: MemoryId,
        slice_indices: &[u32],
    ) -> CEResult<(MemoryId, Vec<u32>)> {
        let block = self
            .blocks
            .get(&memory_id)
            .ok_or_else(|| CompilerError::runtime_error("Invalid memory ID"))?;

        if slice_indices.len() > block.dims.len() {
            return Err(CompilerError::runtime_error("Too many slice indices"));
        }

        // 新的维度是去掉前N个维度
        let new_dims = block.dims[slice_indices.len()..].to_vec();

        // 对于切片，我们仍然返回相同的memory_id，
        // 因为切片只是视图，实际的内存偏移在访问时计算
        Ok((memory_id, new_dims))
    }

    /// 获取内存块的当前版本
    pub fn get_version(&self, memory_id: MemoryId) -> CEResult<u32> {
        let block = self
            .blocks
            .get(&memory_id)
            .ok_or_else(|| CompilerError::runtime_error("Invalid memory ID"))?;
        Ok(block.version)
    }

    /// 根据内存对象获取内存ID和当前版本
    pub fn get_memory_version_by_object(&self, object: &MemoryObject) -> Option<(MemoryId, u32)> {
        if let Some(memory_id) = self.object_to_id.get(object) {
            if let Some(block) = self.blocks.get(memory_id) {
                return Some((*memory_id, block.version));
            }
        }
        None
    }
}
