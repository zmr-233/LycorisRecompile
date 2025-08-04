//! 将高级数组操作展开为低级内存操作
//!
//! ArrayAlloc/Get/Put/Slice和全局操作转换为低级指令：
//! - ArrayAlloc -> StackSlot + StackAddr
//! - ArrayGet/Put -> 地址计算 + Load/Store
//! - ArraySlice -> 地址计算
//! - GlobalScalarGet/Set -> GlobalAddr + Load/Store
//!
//! 内存语义仍然被维护，并且几乎和ArrayXXX的方法逻辑完全一致:
//! - (ptr,token) = StackAddr ...
//! - (ptr, token) = GlobalAddr
//! - val = Load .. token (使用token)
//! - token = Store .. token (消费一个token，并产生一个新token)

use crate::prelude::*;
use crate::ssa::{
    CoreContext,
    cursor::{Cursor, CursorPosition, FuncCursor},
    function::Function,
    inst_builder::InstBuilder,
    ir::*,
};
use std::collections::HashMap;

pub struct AddressExpander<'a, 'c> {
    func: &'a mut Function,
    core_ctx: &'c mut CoreContext,
}

/// 过程中状态
struct ExpanderState {
    /// ArrayAlloc指令到StackSlot的映射
    alloc_to_slot: HashMap<Inst, StackSlot>,
    /// 值的重映射表
    value_remap: HashMap<Value, Value>,
    /// 指针类型信息缓存
    ptr_info: HashMap<Value, PtrInfo>,
    /// 原始的别名关系  -- 别名 -> 原始值
    original_aliases: HashMap<Value, Value>,
}

/// 指针的类型信息
#[derive(Debug, Clone)]
struct PtrInfo {
    elem_ty: ArrayElemType,
    dims: U32OptVec,
}

impl<'a, 'c> AddressExpander<'a, 'c> {
    pub fn new(func: &'a mut Function, core_ctx: &'c mut CoreContext) -> Self {
        Self { func, core_ctx }
    }

    /// 运行地址展开pass
    pub fn run(mut self) {
        let mut state = ExpanderState {
            alloc_to_slot: HashMap::default(),
            value_remap: HashMap::default(),
            ptr_info: HashMap::default(),
            original_aliases: HashMap::default(),
        };

        // 0. 收集原始的别名关系
        self.collect_original_aliases(&mut state);

        // 1. 收集所有ArrayAlloc并创建StackSlot
        self.collect_allocations(&mut state);

        // 2. 收集所有指针类型信息
        self.collect_pointer_info(&mut state);

        // 3. 更新所有ArrayPtr类型为Int64
        self.update_types_to_i64(&state);

        // 4. 展开所有指令
        self.expand_instructions(&mut state);

        // 5. 更新所有分支指令中的参数
        self.update_branch_arguments(&state);

        // 6. 应用别名映射
        self.apply_aliases(&state);
    }

    /// 收集原始的别名关系
    fn collect_original_aliases(&self, state: &mut ExpanderState) {
        for (value, value_data) in self.func.dfg.all_values().iter() {
            if let ValueData::Alias { original, .. } = value_data {
                state.original_aliases.insert(value, *original);
            }
        }
    }

    /// 收集所有ArrayAlloc指令并创建对应的StackSlot
    fn collect_allocations(&mut self, state: &mut ExpanderState) {
        let mut allocs = Vec::new();

        // 收集所有ArrayAlloc指令
        for block in self.func.layout.blocks() {
            for inst in self.func.layout.block_insts(block) {
                if matches!(
                    self.func.dfg.insts[inst],
                    InstructionData::ArrayAlloc { .. }
                ) {
                    allocs.push(inst);
                }
            }
        }

        // 为每个ArrayAlloc创建StackSlot
        for inst in allocs {
            if let InstructionData::ArrayAlloc {
                elem,
                dims,
                is_const,
                init,
                ..
            } = self.func.dfg.insts[inst]
            {
                let _elem_ty =
                    ArrayElemType::from_type(elem).expect("Array element must be primitive type");
                let elem_size = Self::get_type_size(elem);

                // 计算数组大小
                let dims_vec = &self.core_ctx.type_dims[dims];
                let mut total_size = elem_size;
                for &dim in dims_vec.iter() {
                    match dim {
                        Some(d) => total_size *= d,
                        None => panic!("Dynamic array allocation not supported"),
                    }
                }

                // 创建StackSlot
                let align = elem_size.next_power_of_two().trailing_zeros() as u8;
                let slot = self
                    .func
                    .dfg
                    .stack_slots
                    .add(elem, is_const, total_size, align, init);
                state.alloc_to_slot.insert(inst, slot);
            }
        }
    }

    /// 收集所有指针的类型信息
    fn collect_pointer_info(&self, state: &mut ExpanderState) {
        for (value, value_data) in self.func.dfg.all_values().iter() {
            if let Type::ArrayPtr { elem, dims } = value_data.ty() {
                state.ptr_info.insert(
                    value,
                    PtrInfo {
                        elem_ty: elem,
                        dims,
                    },
                );
            }
        }
    }

    /// 将所有ArrayPtr类型更新为Int64
    fn update_types_to_i64(&mut self, state: &ExpanderState) {
        // 更新值的类型
        for (value, _) in state.ptr_info.iter() {
            let value_data = self.func.dfg.valuedata_mut(*value);
            match value_data {
                ValueData::Inst { ty, .. } => *ty = Type::Int64,
                ValueData::BlockParam { ty, .. } => *ty = Type::Int64,
                ValueData::Alias { ty, .. } => *ty = Type::Int64,
                _ => {}
            }
        }

        // 更新函数签名
        for param_ty in &mut self.func.signature.params {
            if matches!(param_ty, Type::ArrayPtr { .. }) {
                *param_ty = Type::Int64;
            }
        }
        for ret_ty in &mut self.func.signature.returns {
            if matches!(ret_ty, Type::ArrayPtr { .. }) {
                *ret_ty = Type::Int64;
            }
        }
    }

    /// 展开所有高级数组操作为低级操作
    fn expand_instructions(&mut self, state: &mut ExpanderState) {
        // 收集所有需要处理的指令
        let mut instructions_to_process = Vec::new();

        for block in self.func.layout.blocks() {
            for inst in self.func.layout.block_insts(block) {
                let inst_data = &self.func.dfg.insts[inst];
                match inst_data {
                    InstructionData::ArrayAlloc { .. }
                    | InstructionData::ArrayGet { .. }
                    | InstructionData::ArrayPut { .. }
                    | InstructionData::ArraySlice { .. }
                    | InstructionData::GlobalScalarGet { .. }
                    | InstructionData::GlobalScalarSet { .. } => {
                        instructions_to_process.push((block, inst, *inst_data));
                    }
                    _ => {}
                }
            }
        }

        // 处理收集到的指令
        for (block, inst, inst_data) in instructions_to_process {
            // 为每条指令创建新的cursor
            let mut cursor = FuncCursor::new(self.func, self.core_ctx);
            cursor.goto_first_insertion_point(block);
            cursor.set_position(CursorPosition::At(inst));

            match inst_data {
                InstructionData::ArrayAlloc { .. } => {
                    Self::expand_array_alloc(&mut cursor, inst, state);
                }
                InstructionData::ArrayGet {
                    ptr,
                    indices,
                    token,
                } => {
                    Self::expand_array_get(&mut cursor, inst, ptr, indices, token, state);
                }
                InstructionData::ArrayPut {
                    ptr,
                    indices,
                    value,
                    token,
                } => {
                    Self::expand_array_put(&mut cursor, inst, ptr, indices, value, token, state);
                }
                InstructionData::ArraySlice { ptr, sdims } => {
                    Self::expand_array_slice(&mut cursor, inst, ptr, sdims, state);
                }
                InstructionData::GlobalScalarGet { global, token } => {
                    Self::expand_global_scalar_get(&mut cursor, inst, global, token, state);
                }
                InstructionData::GlobalScalarSet {
                    global,
                    value,
                    token,
                } => {
                    Self::expand_global_scalar_set(&mut cursor, inst, global, value, token, state);
                }
                _ => {}
            }
        }
    }

    /// 更新所有分支指令中的参数
    fn update_branch_arguments(&mut self, state: &ExpanderState) {
        // 遍历所有块
        for block in self.func.layout.blocks() {
            // 获取块的终结指令
            if let Some(terminator) = self.func.layout.last_inst(block) {
                let inst_data = &self.func.dfg.insts[terminator];

                // 检查是否是分支指令
                match inst_data {
                    InstructionData::Jump { target } => {
                        let target_block = target.block;
                        let args = target.args;
                        let mut updated_args = Vec::new();
                        let mut needs_update = false;

                        // 检查并更新每个参数
                        for &arg in &self.func.dfg.value_vecs[args] {
                            let resolved_arg = Self::resolve_value(arg, state);

                            updated_args.push(resolved_arg);
                            if resolved_arg != arg {
                                needs_update = true;
                            }
                        }

                        // 如果有参数被重映射，更新跳转指令
                        if needs_update {
                            let new_args = self.func.dfg.value_vecs.insert(updated_args);
                            self.func.dfg.insts[terminator] = InstructionData::Jump {
                                target: BlockCall {
                                    block: target_block,
                                    args: new_args,
                                },
                            };
                        }
                    }
                    InstructionData::Brif { cond, targets } => {
                        let cond = *cond;
                        let resolved_cond = Self::resolve_value(cond, state);
                        let mut needs_update = resolved_cond != cond;

                        // 处理true分支 (targets[0])
                        let true_block = targets[0].block;
                        let true_args = targets[0].args;
                        let mut updated_true_args = Vec::new();
                        for &arg in &self.func.dfg.value_vecs[true_args] {
                            let resolved_arg = Self::resolve_value(arg, state);
                            updated_true_args.push(resolved_arg);
                            if resolved_arg != arg {
                                needs_update = true;
                            }
                        }

                        // 处理false分支 (targets[1])
                        let false_block = targets[1].block;
                        let false_args = targets[1].args;
                        let mut updated_false_args = Vec::new();
                        for &arg in &self.func.dfg.value_vecs[false_args] {
                            let resolved_arg = Self::resolve_value(arg, state);
                            updated_false_args.push(resolved_arg);
                            if resolved_arg != arg {
                                needs_update = true;
                            }
                        }

                        // 如果有参数被重映射，更新分支指令
                        if needs_update {
                            let new_true_args = self.func.dfg.value_vecs.insert(updated_true_args);
                            let new_false_args =
                                self.func.dfg.value_vecs.insert(updated_false_args);
                            self.func.dfg.insts[terminator] = InstructionData::Brif {
                                cond: resolved_cond,
                                targets: [
                                    BlockCall {
                                        block: true_block,
                                        args: new_true_args,
                                    },
                                    BlockCall {
                                        block: false_block,
                                        args: new_false_args,
                                    },
                                ],
                            };
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// 展开ArrayAlloc为StackAddr
    fn expand_array_alloc(cursor: &mut FuncCursor, inst: Inst, state: &mut ExpanderState) {
        let slot = state.alloc_to_slot[&inst];
        let old_ptr = cursor.func.dfg.inst_results(inst)[0];
        let old_token = cursor.func.dfg.inst_results(inst)[1];

        // 创建StackAddr指令
        let stack_addr_inst = cursor.ins().stack_addr(slot);
        let new_ptr = cursor.func.dfg.inst_results(stack_addr_inst)[0];
        let new_token = cursor.func.dfg.inst_results(stack_addr_inst)[1];

        // 记录重映射
        state.value_remap.insert(old_ptr, new_ptr);
        state.value_remap.insert(old_token, new_token);

        // 复制指针信息
        if let Some(info) = state.ptr_info.remove(&old_ptr) {
            state.ptr_info.insert(new_ptr, info);
        }

        // 删除原指令
        cursor.remove_inst_and_step_back();
    }

    /// 展开ArrayGet为地址计算+Load
    fn expand_array_get(
        cursor: &mut FuncCursor,
        inst: Inst,
        ptr: Value,
        indices: ValueVec,
        token: Value,
        state: &mut ExpanderState,
    ) {
        let (base_addr, final_token) = Self::get_base_address(cursor, ptr, token, state);
        let indices_vec = cursor.func.dfg.value_vecs[indices].clone();

        // 解析ptr的重映射以正确查找类型信息
        let resolved_ptr = Self::resolve_value(ptr, state);

        // 计算最终地址
        let final_addr = if let Some(info) = state.ptr_info.get(&resolved_ptr).cloned() {
            Self::calculate_address(cursor, base_addr, &indices_vec, &info)
        } else if let Some(info) = state.ptr_info.get(&ptr).cloned() {
            // 尝试使用原始ptr查找
            Self::calculate_address(cursor, base_addr, &indices_vec, &info)
        } else {
            // 没有类型信息时的fallback（如函数参数）
            Self::calculate_address_simple(cursor, base_addr, &indices_vec)
        };

        // 获取结果类型
        let result_ty = cursor.func.dfg.inst_result_type(inst, 0);

        // 创建Load指令
        let load_val = cursor.ins().load(final_addr, 0, result_ty, final_token);

        // 记录重映射
        let old_result = cursor.func.dfg.inst_results(inst)[0];
        state.value_remap.insert(old_result, load_val);

        // 删除原指令
        cursor.remove_inst_and_step_back();
    }

    /// 展开ArrayPut为地址计算+Store
    fn expand_array_put(
        cursor: &mut FuncCursor,
        inst: Inst,
        ptr: Value,
        indices: ValueVec,
        value: Value,
        token: Value,
        state: &mut ExpanderState,
    ) {
        // 检查ptr是否是全局符号
        let is_global = if let ValueData::GlobalSymbol { sym, .. } = cursor.func.dfg.valuedata(ptr)
        {
            Some(*sym)
        } else {
            None
        };

        let (base_addr, final_token) = Self::get_base_address(cursor, ptr, token, state);
        let indices_vec = cursor.func.dfg.value_vecs[indices].clone();

        // 解析ptr的重映射以正确查找类型信息
        let resolved_ptr = Self::resolve_value(ptr, state);

        // 计算最终地址
        let final_addr = if let Some(info) = state.ptr_info.get(&resolved_ptr).cloned() {
            Self::calculate_address(cursor, base_addr, &indices_vec, &info)
        } else if let Some(info) = state.ptr_info.get(&ptr).cloned() {
            // 尝试使用原始ptr查找
            Self::calculate_address(cursor, base_addr, &indices_vec, &info)
        } else {
            // 没有类型信息时的fallback（如函数参数）
            Self::calculate_address_simple(cursor, base_addr, &indices_vec)
        };

        // 创建Store指令
        let value_ty = cursor.func.dfg.value_type(value);
        let new_token = cursor
            .ins()
            .store(final_addr, 0, value, value_ty, final_token);

        // 记录重映射
        let old_result = cursor.func.dfg.inst_results(inst)[0];
        state.value_remap.insert(old_result, new_token);

        // Debug: Track token updates

        // 删除原指令
        cursor.remove_inst_and_step_back();
    }

    /// 展开ArraySlice为地址计算
    fn expand_array_slice(
        cursor: &mut FuncCursor,
        inst: Inst,
        ptr: Value,
        sdims: ValueVec,
        state: &mut ExpanderState,
    ) {
        let dummy_token = cursor.ins().iconst32(0); // slice不需要token
        let (base_addr, _) = Self::get_base_address(cursor, ptr, dummy_token, state);
        let sdims_vec = cursor.func.dfg.value_vecs[sdims].clone();

        // 解析ptr的重映射以正确查找类型信息
        let resolved_ptr = Self::resolve_value(ptr, state);

        // 计算切片地址
        let slice_addr = if let Some(info) = state.ptr_info.get(&resolved_ptr).cloned() {
            let offset_addr = Self::calculate_address(cursor, base_addr, &sdims_vec, &info);

            // 即使偏移为0，也创建一个新的值来携带正确的类型信息
            // 这避免了多个切片共享同一个地址值导致的类型信息覆盖问题
            let new_addr = if offset_addr == base_addr {
                // 创建一个 iadd 0 来产生新的值
                let zero = cursor.ins().iconst64(0);
                cursor.ins().iadd(base_addr, zero)
            } else {
                offset_addr
            };

            // 创建新的指针信息（去掉前面的维度）
            let original_dims = &cursor.type_dims()[info.dims];
            let new_dims_vec: Vec<_> = original_dims
                .iter()
                .skip(sdims_vec.len())
                .cloned()
                .collect();
            let new_dims = cursor.core_ctx_mut().type_dims.insert(new_dims_vec);
            state.ptr_info.insert(
                new_addr,
                PtrInfo {
                    elem_ty: info.elem_ty,
                    dims: new_dims,
                },
            );

            new_addr
        } else if let Some(info) = state.ptr_info.get(&ptr).cloned() {
            let offset_addr = Self::calculate_address(cursor, base_addr, &sdims_vec, &info);

            // 即使偏移为0，也创建一个新的值来携带正确的类型信息
            let new_addr = if offset_addr == base_addr {
                let zero = cursor.ins().iconst64(0);
                cursor.ins().iadd(base_addr, zero)
            } else {
                offset_addr
            };

            // 创建新的指针信息（去掉前面的维度）
            let original_dims = &cursor.type_dims()[info.dims];
            let new_dims_vec: Vec<_> = original_dims
                .iter()
                .skip(sdims_vec.len())
                .cloned()
                .collect();
            let new_dims = cursor.core_ctx_mut().type_dims.insert(new_dims_vec);
            state.ptr_info.insert(
                new_addr,
                PtrInfo {
                    elem_ty: info.elem_ty,
                    dims: new_dims,
                },
            );

            new_addr
        } else {
            // 没有类型信息时的fallback
            Self::calculate_address_simple(cursor, base_addr, &sdims_vec)
        };

        // 记录重映射
        let old_result = cursor.func.dfg.inst_results(inst)[0];
        state.value_remap.insert(old_result, slice_addr);

        // 删除原指令
        cursor.remove_inst_and_step_back();
    }

    /// 展开GlobalScalarGet
    fn expand_global_scalar_get(
        cursor: &mut FuncCursor,
        inst: Inst,
        global: Value,
        _token: Value,
        state: &mut ExpanderState,
    ) {
        let value_data = *cursor.func.dfg.valuedata(global);
        let global_sym = if let ValueData::GlobalSymbol { sym, .. } = value_data {
            sym
        } else {
            panic!("GlobalScalarGet expects a global symbol");
        };

        // 创建GlobalAddr指令
        let global_addr_inst = cursor.ins().global_addr(global_sym);
        let addr = cursor.func.dfg.inst_results(global_addr_inst)[0];
        let new_token = cursor.func.dfg.inst_results(global_addr_inst)[1];

        // 获取结果类型
        let result_ty = cursor.func.dfg.inst_result_type(inst, 0);

        // 创建Load指令
        let load_val = cursor.ins().load(addr, 0, result_ty, new_token);

        // 记录重映射
        let old_result = cursor.func.dfg.inst_results(inst)[0];
        state.value_remap.insert(old_result, load_val);

        // 删除原指令
        cursor.remove_inst_and_step_back();
    }

    /// 展开GlobalScalarSet
    fn expand_global_scalar_set(
        cursor: &mut FuncCursor,
        inst: Inst,
        global: Value,
        value: Value,
        _token: Value,
        state: &mut ExpanderState,
    ) {
        let value_data = *cursor.func.dfg.valuedata(global);
        let global_sym = if let ValueData::GlobalSymbol { sym, .. } = value_data {
            sym
        } else {
            panic!("GlobalScalarSet expects a global symbol");
        };

        // 创建GlobalAddr指令
        let global_addr_inst = cursor.ins().global_addr(global_sym);
        let addr = cursor.func.dfg.inst_results(global_addr_inst)[0];
        let new_token = cursor.func.dfg.inst_results(global_addr_inst)[1];

        // 创建Store指令
        let value_ty = cursor.func.dfg.value_type(value);
        let store_token = cursor.ins().store(addr, 0, value, value_ty, new_token);

        // 记录重映射
        let old_result = cursor.func.dfg.inst_results(inst)[0];
        state.value_remap.insert(old_result, store_token);

        // 删除原指令
        cursor.remove_inst_and_step_back();
    }

    /// 获取基地址，处理全局符号
    fn get_base_address(
        cursor: &mut FuncCursor,
        ptr: Value,
        token: Value,
        state: &ExpanderState,
    ) -> (Value, Value) {
        // 应用重映射
        let ptr = Self::resolve_value(ptr, state);
        let token = Self::resolve_value(token, state);

        // 处理全局符号
        let value_data = *cursor.func.dfg.valuedata(ptr);
        if let ValueData::GlobalSymbol { sym, .. } = value_data {
            let global_addr_inst = cursor.ins().global_addr(sym);
            let addr = cursor.func.dfg.inst_results(global_addr_inst)[0];
            let new_token = cursor.func.dfg.inst_results(global_addr_inst)[1];
            return (addr, new_token);
        }

        // 确保地址是Int64类型
        let addr = if cursor.func.dfg.value_type(ptr) == Type::Int64 {
            ptr
        } else {
            cursor.ins().cast(ptr, Type::Int64)
        };

        (addr, token)
    }

    /// 计算数组地址 -- 有类型信息
    fn calculate_address(
        cursor: &mut FuncCursor,
        base_addr: Value,
        indices: &[Value],
        info: &PtrInfo,
    ) -> Value {
        if indices.is_empty() {
            return base_addr;
        }

        let dims = &cursor.type_dims()[info.dims];
        let mut strides = vec![0u32; dims.len()];

        // 计算步长
        if !dims.is_empty() {
            strides[dims.len() - 1] = Self::get_elem_type_size(info.elem_ty);
            for i in (0..dims.len() - 1).rev() {
                let dim = dims[i + 1].expect("Dynamic dims not supported");
                strides[i] = strides[i + 1] * dim;
            }
        }

        // 计算偏移
        let mut final_addr = base_addr;
        for (i, &index) in indices.iter().enumerate() {
            if i >= strides.len() || strides[i] == 0 {
                continue;
            }

            // 优化：如果索引是常量0，跳过整个偏移计算
            let value_data = *cursor.func.dfg.valuedata(index);
            match value_data {
                ValueData::Const {
                    c: ConstValue::Int32 { val: 0 },
                    ..
                } => {
                    // 索引为0，不需要任何偏移
                    continue;
                }
                ValueData::Const {
                    c: ConstValue::Int32 { val },
                    ..
                } => {
                    // 索引是非0常量，直接计算偏移
                    let offset_val = cursor.ins().iconst64((strides[i] as i64) * (val as i64));
                    final_addr = cursor.ins().iadd(final_addr, offset_val);
                }
                _ => {
                    // 索引不是常量，需要运行时计算
                    let stride_val = cursor.ins().iconst64(strides[i] as i64);
                    let index_i64 = cursor.ins().cast(index, Type::Int64);
                    let offset = cursor.ins().imul(index_i64, stride_val);
                    final_addr = cursor.ins().iadd(final_addr, offset);
                }
            }
        }

        final_addr
    }

    /// 计算数组地址（无类型信息，假设4字节元素）
    fn calculate_address_simple(
        cursor: &mut FuncCursor,
        base_addr: Value,
        indices: &[Value],
    ) -> Value {
        let mut final_addr = base_addr;

        for (i, &index) in indices.iter().enumerate() {
            // 优化：如果索引是常量0，跳过整个偏移计算
            let value_data = *cursor.func.dfg.valuedata(index);
            match value_data {
                ValueData::Const {
                    c: ConstValue::Int32 { val: 0 },
                    ..
                } => {
                    // 索引为0，不需要任何偏移
                    continue;
                }
                ValueData::Const {
                    c: ConstValue::Int32 { val },
                    ..
                } => {
                    // 索引是非0常量，直接计算偏移（假设4字节元素）
                    let offset_val = cursor.ins().iconst64(4 * (val as i64));
                    final_addr = cursor.ins().iadd(final_addr, offset_val);
                }
                _ => {
                    // 索引不是常量，需要运行时计算
                    let stride_val = cursor.ins().iconst64(4); // 假设4字节元素
                    let index_i64 = cursor.ins().cast(index, Type::Int64);
                    let offset = cursor.ins().imul(index_i64, stride_val);
                    final_addr = cursor.ins().iadd(final_addr, offset);
                }
            }
        }

        final_addr
    }

    /// 应用所有值的别名映射
    fn apply_aliases(&mut self, state: &ExpanderState) {
        // 首先应用value_remap中的映射
        for (from, to) in &state.value_remap {
            self.func.dfg.change_to_alias(*from, *to);
        }

        // 然后恢复那些不在value_remap中的原始别名关系
        for (alias_value, original_value) in &state.original_aliases {
            // 如果这个别名值没有被value_remap处理
            if !state.value_remap.contains_key(alias_value) {
                // 解析原始值的重映射
                let remapped_original = Self::resolve_value(*original_value, state);
                // 重新创建别名关系
                self.func
                    .dfg
                    .change_to_alias(*alias_value, remapped_original);
            }
        }

        self.func.dfg.resolve_all_aliases();
    }

    /// 解析值的重映射
    fn resolve_value(value: Value, state: &ExpanderState) -> Value {
        let mut current = value;
        while let Some(&remapped) = state.value_remap.get(&current) {
            current = remapped;
        }
        current
    }

    /// 获取元素类型大小
    fn get_elem_type_size(ty: ArrayElemType) -> u32 {
        Self::get_type_size(ty.to_type())
    }

    /// 获取类型大小
    fn get_type_size(ty: Type) -> u32 {
        match ty {
            Type::Unit => 0,
            Type::Bool => 1,
            Type::Int32 => 4,
            Type::Float32 => 4,
            Type::Int64 | Type::Float64 | Type::ArrayPtr { .. } => 8,
            Type::MemToken => 0,
        }
    }
}
