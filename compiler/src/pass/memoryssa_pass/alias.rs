use crate::{
    compiler_log,
    prelude::*,
    ssa::ir::{self as ssa, *},
};
use std::collections::{HashMap, HashSet};

/// 精确描述一个指针指向的内存来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryLocation {
    Stack(InstRef),
    Global(SymbolRef),
    Argument(FnParamRef),
    Unknown,
}

/// 别名分析器
pub struct AliasAnalysis {
    alias_sets: HashMap<AliasSetId, HashSet<InstRef>>,
    inst_to_alias_set: HashMap<InstRef, AliasSetId>,
    next_alias_id: u32,
    location_cache: HashMap<Value, MemoryLocation>,
    location_to_set: HashMap<MemoryLocation, AliasSetId>,
}

impl AliasAnalysis {
    pub fn new(function: &Function) -> Self {
        let mut analyzer = Self {
            alias_sets: HashMap::new(),
            inst_to_alias_set: HashMap::new(),
            next_alias_id: 0,
            location_cache: HashMap::new(),
            location_to_set: HashMap::new(),
        };

        analyzer.analyze_function(function);

        compiler_log!(
            debug,
            CompilerStage::SSAOpt,
            "    [AliasAnalysis] Completed for '{}'. Found {} alias sets.",
            function.name,
            analyzer.alias_sets.len()
        );
        for (id, insts) in &analyzer.alias_sets {
            // --- 修复 1：修正闭包中的引用模式 ---
            let location_str = analyzer
                .location_to_set
                .iter()
                .find(|(_, set_id_ref)| **set_id_ref == *id)
                .map(|(loc, _)| format!("{:?}", loc))
                .unwrap_or_else(|| "Unknown Location".to_string());

            compiler_log!(
                debug,
                CompilerStage::SSAOpt,
                "      - AliasSet({}): Location: {}, Instructions: {:?}",
                id.0,
                location_str,
                insts
            );
        }

        analyzer
    }

    fn analyze_function(&mut self, function: &Function) {
        for (_, block) in &function.blocks {
            if let Some(bb) = block.as_basic() {
                for &inst_ref in &bb.inst {
                    if let Some(inst) = function.instructions.get(inst_ref) {
                        if let Some(ptr_val) = self.get_pointer_operand(inst) {
                            let location = self.find_memory_location(ptr_val, function);
                            let alias_set_id = self.get_or_create_alias_set_for_location(location);
                            self.add_to_alias_set(alias_set_id, inst_ref);
                        }
                    }
                }
            }
        }
    }

    fn find_memory_location(&mut self, value: &Value, function: &Function) -> MemoryLocation {
        if let Some(location) = self.location_cache.get(value) {
            return *location;
        }

        let location = match value {
            Value::InstValue(inst_ref) => match &function.instructions[*inst_ref] {
                Instruction::Alloc { .. } => MemoryLocation::Stack(*inst_ref),
                Instruction::LoadSymbol { symbol, .. } => MemoryLocation::Global(*symbol),
                Instruction::GetElemPtr { base, .. } => self.find_memory_location(base, function),
                // --- 修复 2：修正对 Bitcast 的处理以匹配 `Values` 结构体 ---
                Instruction::Op {
                    op: ssa::Op::Bitcast,
                    vals: ssa::Values(vals_vec),
                    ..
                } => {
                    // Bitcast 是一个一元操作，我们安全地获取第一个操作数
                    if let Some(val) = vals_vec.first() {
                        self.find_memory_location(val, function)
                    } else {
                        // 对于格式错误的 IR，保守地返回 Unknown
                        MemoryLocation::Unknown
                    }
                }
                _ => MemoryLocation::Unknown,
            },
            Value::FnParam(_, param_ref) => MemoryLocation::Argument(*param_ref),
            Value::Symbol(symbol_ref) => MemoryLocation::Global(*symbol_ref),
            _ => MemoryLocation::Unknown,
        };

        self.location_cache.insert(value.clone(), location);
        location
    }

    fn get_pointer_operand<'a>(&self, inst: &'a Instruction) -> Option<&'a Value> {
        match inst {
            Instruction::Load { ptr, .. } => Some(ptr),
            Instruction::Store { ptr, .. } => Some(ptr),
            Instruction::CallDirect { .. }
            | Instruction::CallClosure { .. }
            | Instruction::CallExtern { .. } => Some(&Value::Unit), // 用虚拟值触发 Unknown
            _ => None,
        }
    }

    fn get_or_create_alias_set_for_location(&mut self, location: MemoryLocation) -> AliasSetId {
        if let Some(id) = self.location_to_set.get(&location) {
            *id
        } else {
            let new_id = self.create_alias_set();
            self.location_to_set.insert(location, new_id);
            new_id
        }
    }

    fn create_alias_set(&mut self) -> AliasSetId {
        let id = AliasSetId(self.next_alias_id);
        self.next_alias_id += 1;
        self.alias_sets.insert(id, HashSet::new());
        id
    }

    fn add_to_alias_set(&mut self, alias_set_id: AliasSetId, inst_ref: InstRef) {
        if let Some(set) = self.alias_sets.get_mut(&alias_set_id) {
            set.insert(inst_ref);
            self.inst_to_alias_set.insert(inst_ref, alias_set_id);
        }
    }

    pub fn get_alias_set(&self, inst_ref: InstRef) -> Option<AliasSetId> {
        self.inst_to_alias_set.get(&inst_ref).copied()
    }

    pub fn get_alias_sets(&self) -> &HashMap<AliasSetId, HashSet<InstRef>> {
        &self.alias_sets
    }
}
