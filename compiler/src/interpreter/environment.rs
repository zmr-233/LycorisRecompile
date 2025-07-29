//! 解释器执行环境

use crate::prelude::*;
use crate::ssa::{
    builder::BuilderContext,
    dfg::DataFlowGraph,
    function::Function,
    globals::{GlobalData, GlobalInit},
    ir::*,
};
use crate::{Settings, StageSettings};
use std::collections::HashMap;

/// 解释器执行环境
pub struct Environment {
    /// 全局变量存储
    pub globals: HashMap<Global, RuntimeValue>,
    /// 函数映射表
    pub functions: HashMap<FuncRef, usize>, // 函数名到函数索引的映射
    /// 调用栈
    pub call_stack: Vec<CallFrame>,
    /// 内存分配器
    pub memory: super::memory::MemoryManager,
    /// 捕获的输出（包括putint、putch、putfloat等）
    pub captured_output: String,
    /// 捕获的输入请求（用于从pipeline提供的输入读取）
    pub input_buffer: Vec<String>,
    pub input_index: usize,
    /// 字符缓冲区（用于getch）
    pub char_buffer: Vec<char>,
    pub char_index: usize,
    /// 统计信息
    pub stats: ExecutionStats,
}

/// 调用栈帧
pub struct CallFrame {
    /// 当前函数
    pub function: Function,
    /// 当前块
    pub current_block: Block,
    /// 下一条要执行的指令索引
    pub next_inst: usize,
    /// 局部值存储
    pub locals: HashMap<Value, RuntimeValue>,
    /// 块参数映射
    pub block_params: HashMap<(Block, u32), RuntimeValue>,
    /// 返回地址（调用者的块和指令索引）
    pub return_address: Option<(Block, usize)>,
}

/// 运行时值
#[derive(Clone, Debug)]
pub enum RuntimeValue {
    /// 单元值
    Unit,
    /// 布尔值
    Bool(bool),
    /// 32位整数
    Int32(i32),
    /// 32位浮点数
    Float32(f32),
    /// 数组指针
    ArrayPtr {
        memory_id: super::memory::MemoryId,
        elem_type: ArrayElemType,
        dims: Vec<u32>,
        /// 切片的基础索引（用于切片访问时的偏移计算）
        base_indices: Vec<u32>,
    },
    /// 内存令牌
    MemToken { object: MemoryObject, version: u32 },
}

/// 执行统计
#[derive(Default, Debug)]
pub struct ExecutionStats {
    /// 执行的指令数
    pub instruction_count: u64,
    /// 函数调用次数
    pub call_count: HashMap<FuncRef, u64>,
    /// 内存分配次数
    pub alloc_count: u64,
    /// 内存读取次数
    pub load_count: u64,
    /// 内存写入次数  
    pub store_count: u64,
}

impl Environment {
    /// 创建新的执行环境
    pub fn new(builder_context: &BuilderContext) -> CEResult<Self> {
        let mut env = Self {
            globals: HashMap::new(),
            functions: HashMap::new(),
            call_stack: Vec::new(),
            memory: super::memory::MemoryManager::new(),
            captured_output: String::new(),
            input_buffer: Vec::new(),
            input_index: 0,
            char_buffer: Vec::new(),
            char_index: 0,
            stats: ExecutionStats::default(),
        };

        // 初始化全局变量
        env.init_globals(builder_context)?;

        Ok(env)
    }

    /// 设置输入缓冲区（从文件或其他源提供）
    pub fn set_input_buffer(&mut self, input: Vec<String>) {
        // 将所有行的内容按C语言标准的空白字符分割成单独的标记
        // C语言空白字符包括：空格、制表符、换行符、回车符、垂直制表符、换页符
        let mut tokens = Vec::new();
        let mut chars = Vec::new();

        // 同时保存所有字符用于getch，并处理token
        for line in input.iter() {
            // 添加行内容的所有字符
            chars.extend(line.chars());
            // 每行都添加换行符，确保 getstr 等函数能正确检测行结束
            chars.push('\n');

            // split_whitespace() 已经按照Unicode标准处理所有空白字符，符合C语言标准
            for token in line.split_whitespace() {
                if !token.is_empty() {
                    tokens.push(token.to_string());
                }
            }
        }

        self.input_buffer = tokens;
        self.input_index = 0;
        self.char_buffer = chars;
        self.char_index = 0;

        // 调试输出
        // eprintln!("字符缓冲区长度: {}", self.char_buffer.len());
        // eprintln!("字符缓冲区内容: {:?}", self.char_buffer);
    }

    /// 初始化全局变量
    fn init_globals(&mut self, builder_context: &BuilderContext) -> CEResult<()> {
        for (global_ref, global_data) in builder_context.globals.iter() {
            match &global_data.init {
                GlobalInit::Array(values) => {
                    // 获取元素类型
                    let elem_type = match global_data.ty {
                        Type::Bool => ArrayElemType::Bool,
                        Type::Int32 => ArrayElemType::Int32,
                        Type::Float32 => ArrayElemType::Float32,
                        Type::ArrayPtr { elem, .. } => elem,
                        _ => return Err(CompilerError::runtime_error("Invalid global array type")),
                    };

                    // 获取维度信息
                    let dims: Vec<u32> = builder_context.type_dims[global_data.dims]
                        .iter()
                        .map(|d| {
                            d.ok_or_else(|| {
                                CompilerError::runtime_error(
                                    "Global array dimension must be constant",
                                )
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?;

                    // 分配内存并初始化
                    let memory_id = self
                        .memory
                        .allocate_global(global_ref, elem_type, &dims, values)?;

                    // 创建数组指针
                    let ptr_value = RuntimeValue::ArrayPtr {
                        memory_id,
                        elem_type,
                        dims: dims.clone(),
                        base_indices: Vec::new(), // 原始数组没有基础索引
                    };

                    // 创建初始内存令牌
                    let token_value = RuntimeValue::MemToken {
                        object: MemoryObject::Global { symbol: global_ref },
                        version: 0,
                    };

                    // 存储全局变量的指针
                    self.globals.insert(global_ref, ptr_value);
                    // 令牌通过特殊的全局符号值处理，在这里不需要额外存储
                }
                GlobalInit::Zero => {
                    // 获取元素类型和维度信息
                    let (elem_type, dims) = match global_data.ty {
                        Type::Bool => (ArrayElemType::Bool, vec![1u32]), // 标量作为单元素数组
                        Type::Int32 => (ArrayElemType::Int32, vec![1u32]), // 标量作为单元素数组
                        Type::Float32 => (ArrayElemType::Float32, vec![1u32]), // 标量作为单元素数组
                        Type::ArrayPtr { elem, .. } => {
                            // 真正的数组，获取维度信息
                            let dims: Vec<u32> = builder_context.type_dims[global_data.dims]
                                .iter()
                                .map(|d| {
                                    d.ok_or_else(|| {
                                        CompilerError::runtime_error(
                                            "Global array dimension must be constant",
                                        )
                                    })
                                })
                                .collect::<Result<Vec<_>, _>>()?;
                            (elem, dims)
                        }
                        _ => return Err(CompilerError::runtime_error("Invalid global type")),
                    };

                    // 分配零初始化的内存
                    let memory_id = self
                        .memory
                        .allocate_global_zero(global_ref, elem_type, &dims)?;

                    let ptr_value = RuntimeValue::ArrayPtr {
                        memory_id,
                        elem_type,
                        dims: dims.clone(),
                        base_indices: Vec::new(), // 原始数组没有基础索引
                    };

                    let token_value = RuntimeValue::MemToken {
                        object: MemoryObject::Global { symbol: global_ref },
                        version: 0,
                    };

                    self.globals.insert(global_ref, ptr_value);
                    // 令牌通过特殊的全局符号值处理，在这里不需要额外存储
                }
                GlobalInit::Scalar(val) => {
                    // 标量全局变量作为单元素数组处理
                    let elem_type = match global_data.ty {
                        Type::Bool => ArrayElemType::Bool,
                        Type::Int32 => ArrayElemType::Int32,
                        Type::Float32 => ArrayElemType::Float32,
                        _ => {
                            return Err(CompilerError::runtime_error("Invalid global scalar type"));
                        }
                    };

                    let memory_id = self.memory.allocate_global(
                        global_ref,
                        elem_type,
                        &[1], // 标量作为单元素数组
                        &[*val],
                    )?;

                    let ptr_value = RuntimeValue::ArrayPtr {
                        memory_id,
                        elem_type,
                        dims: vec![1],
                        base_indices: Vec::new(), // 标量数组没有基础索引
                    };

                    let token_value = RuntimeValue::MemToken {
                        object: MemoryObject::Global { symbol: global_ref },
                        version: 0,
                    };

                    self.globals.insert(global_ref, ptr_value);
                    // 令牌通过特殊的全局符号值处理，在这里不需要额外存储
                }
            }
        }
        Ok(())
    }

    /// 压入新的调用栈帧
    pub fn push_frame(&mut self, function: Function) {
        let frame = CallFrame {
            current_block: function.entry,
            function,
            next_inst: 0,
            locals: HashMap::new(),
            block_params: HashMap::new(),
            return_address: None,
        };
        self.call_stack.push(frame);
    }

    /// 弹出调用栈帧
    pub fn pop_frame(&mut self) -> Option<CallFrame> {
        self.call_stack.pop()
    }

    /// 获取当前栈帧
    pub fn current_frame(&self) -> Option<&CallFrame> {
        self.call_stack.last()
    }

    /// 获取当前栈帧（可变）
    pub fn current_frame_mut(&mut self) -> Option<&mut CallFrame> {
        self.call_stack.last_mut()
    }

    /// 获取值
    pub fn get_value(&self, value: Value, dfg: &DataFlowGraph) -> CEResult<RuntimeValue> {
        let value_data = dfg.valuedata(value);

        match value_data {
            ValueData::Const { ty, c } => Ok(self.const_to_runtime(c)),

            ValueData::Inst { inst, idx, .. } => {
                let frame = self
                    .current_frame()
                    .ok_or_else(|| CompilerError::runtime_error("No active call frame"))?;

                // 多返回值指令的每个返回值都用相同的value存储
                // 因为Value已经包含了idx信息来区分不同的返回值
                let key = Value::from(value);

                frame.locals.get(&key).cloned().ok_or_else(|| {
                    CompilerError::runtime_error(&format!("Value {:?} not found", value))
                })
            }

            ValueData::BlockParam { block, idx, .. } => {
                let frame = self
                    .current_frame()
                    .ok_or_else(|| CompilerError::runtime_error("No active call frame"))?;

                frame
                    .block_params
                    .get(&(*block, *idx))
                    .cloned()
                    .ok_or_else(|| {
                        CompilerError::runtime_error(&format!(
                            "Block param {:?}:{} not found",
                            block, idx
                        ))
                    })
            }

            ValueData::GlobalSymbol { sym, ty } => {
                match ty {
                    Type::MemToken => {
                        // 返回全局变量的内存令牌，使用实际的当前版本
                        let mem_obj = MemoryObject::Global { symbol: *sym };
                        if let Some((_, version)) =
                            self.memory.get_memory_version_by_object(&mem_obj)
                        {
                            Ok(RuntimeValue::MemToken {
                                object: mem_obj,
                                version,
                            })
                        } else {
                            Err(CompilerError::runtime_error(&format!(
                                "Global memory object {:?} not found",
                                sym
                            )))
                        }
                    }
                    _ => {
                        // 返回全局变量的数组指针
                        self.globals.get(sym).cloned().ok_or_else(|| {
                            CompilerError::runtime_error(&format!("Global {:?} not found", sym))
                        })
                    }
                }
            }

            ValueData::Alias { original, .. } => self.get_value(*original, dfg),
        }
    }

    /// 设置值
    pub fn set_value(&mut self, value: Value, runtime_value: RuntimeValue) -> CEResult<()> {
        let frame = self
            .current_frame_mut()
            .ok_or_else(|| CompilerError::runtime_error("No active call frame"))?;

        frame.locals.insert(value, runtime_value);
        Ok(())
    }

    /// 常量值转换为运行时值
    fn const_to_runtime(&self, const_val: &ConstValue) -> RuntimeValue {
        match const_val {
            ConstValue::Unit => RuntimeValue::Unit,
            ConstValue::Bool { val } => RuntimeValue::Bool(*val),
            ConstValue::Int32 { val } => RuntimeValue::Int32(*val),
            ConstValue::Int64 { val } => RuntimeValue::Int32(*val as i32), // 临时转换，可能溢出
            ConstValue::Float32 { val } => RuntimeValue::Float32(*val),
            ConstValue::Float64 { val } => RuntimeValue::Float32(*val as f32), // 临时转换，可能丢失精度
        }
    }

    /// 更新统计信息
    pub fn update_stats(&mut self, inst: &InstructionData) {
        self.stats.instruction_count += 1;

        match inst {
            InstructionData::Call { func, .. } => {
                *self.stats.call_count.entry(*func).or_insert(0) += 1;
            }
            InstructionData::ArrayAlloc { .. } => {
                self.stats.alloc_count += 1;
            }
            InstructionData::ArrayGet { .. } | InstructionData::GlobalScalarGet { .. } => {
                self.stats.load_count += 1;
            }
            InstructionData::ArrayPut { .. } | InstructionData::GlobalScalarSet { .. } => {
                self.stats.store_count += 1;
            }
            _ => {}
        }
    }

    /// 捕获输出（用于与.out文件对比）
    pub fn capture_output(&mut self, output: &str) {
        self.captured_output.push_str(output);
    }

    /// 获取所有捕获的输出
    pub fn get_captured_output(&self) -> &str {
        &self.captured_output
    }
}
