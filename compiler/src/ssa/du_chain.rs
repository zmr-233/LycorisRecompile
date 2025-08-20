//! 定义-使用链
use crate::RefSecMap;
use crate::ssa::function::Function;
use crate::ssa::ir::InstructionData;
use crate::ssa::ir::ValueData;
use crate::{Block, Inst, Value};
// use std::slice::Iter;

#[derive(Clone, Debug)]
pub enum DefPoint {
    BlockParam { blk: Block, idx: u32 },
    Instruction { inst: Inst },
}

#[derive(Clone, Debug)]
pub struct DUChain {
    pub def: DefPoint,
    pub uses: Vec<Inst>,
}

#[derive(Clone, Debug)]
pub struct DUChains {
    inner: RefSecMap<Value, DUChain>,
}

impl DUChains {
    pub fn new() -> Self {
        DUChains {
            inner: RefSecMap::new(),
        }
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }

    pub fn get_du_chain(&self, val: Value) -> Option<&DUChain> {
        self.inner.get(val)
    }

    pub fn dump(&mut self) {
        for (val, duc) in self.inner.iter() {
            eprint!("Value: {}, defined in ", val,);
            match duc.def {
                DefPoint::Instruction { inst } => {
                    eprintln!("inst{}", inst);
                }
                DefPoint::BlockParam { blk, idx } => {
                    eprintln!("param {} of block{}", idx, blk);
                }
            }
            eprint!("Use Points: [");
            for inst in &duc.uses {
                eprint!("inst{}, ", inst);
            }
            eprintln!("\x08\x08]");
        }
    }

    pub fn compute(&mut self, func: &Function) {
        self.clear();
        // 遍历block和inst
        // 除了终止指令, 其他的都视作定义点
        // 遍历操作数, 根据value查找inst
        for block in func.layout.blocks() {
            for inst in func.layout.block_insts(block) {
                let mut process_value = |val: &Value| {
                    let val_data = func.dfg.valuedata(*val);
                    // 值也可能定义在块参数里面
                    match val_data {
                        ValueData::Inst { .. } => {
                            eprintln!(
                                "Found value {} (defined in inst{}), used in inst{}",
                                val,
                                val_data.as_inst().unwrap().0,
                                inst
                            );
                            if self.inner.contains_key(*val) {
                                self.inner.get_mut(*val).unwrap().uses.push(inst);
                            } else {
                                self.inner.insert(
                                    *val,
                                    DUChain {
                                        def: DefPoint::Instruction { inst },
                                        uses: vec![inst],
                                    },
                                );
                            }
                        }
                        ValueData::BlockParam { block, idx, .. } => {
                            eprintln!(
                                "Found Value {} (defined in params of block{}, index{}), used in inst{}",
                                val, block, idx, inst
                            );
                            if self.inner.contains_key(*val) {
                                self.inner.get_mut(*val).unwrap().uses.push(inst);
                            } else {
                                self.inner.insert(
                                    *val,
                                    DUChain {
                                        def: DefPoint::BlockParam {
                                            blk: *block,
                                            idx: *idx,
                                        },
                                        uses: vec![inst],
                                    },
                                );
                            }
                        }
                        _ => {}
                    }
                };
                macro_rules! process_value_vec {
                    ($args:expr) => {
                        if let Some(value_vec_data) = func.dfg.value_vecs.get($args) {
                            for val in value_vec_data {
                                process_value(val);
                            }
                        }
                    };
                }
                if let Some(idata) = func.dfg.insts.get(inst) {
                    use InstructionData::*;
                    match idata {
                        Binary { lhs, rhs, .. } => {
                            process_value(lhs);
                            process_value(rhs);
                        }
                        Unary { val, .. } => {
                            process_value(val);
                        }
                        Call { args, .. } => {
                            process_value_vec!(*args);
                        }
                        Cast { val, .. } => {
                            process_value(val);
                        }
                        ArrayGet {
                            ptr,
                            indices,
                            token,
                        } => {
                            process_value(ptr);
                            process_value_vec!(*indices);
                            process_value(token);
                        }
                        ArrayPut {
                            ptr,
                            indices,
                            value,
                            token,
                        } => {
                            process_value(ptr);
                            process_value_vec!(*indices);
                            process_value(token);
                            process_value(value);
                        }
                        ArraySlice { ptr, sdims } => {
                            process_value(ptr);
                            process_value_vec!(*sdims);
                        }
                        Load { addr, token, .. } => {
                            process_value(token);
                            process_value(addr);
                        }
                        Store {
                            addr, value, token, ..
                        } => {
                            process_value(token);
                            process_value(value);
                            process_value(addr);
                        }
                        GlobalScalarGet { global, token } => {
                            process_value(token);
                            process_value(global);
                        }
                        GlobalScalarSet {
                            global,
                            value,
                            token,
                        } => {
                            process_value(token);
                            process_value(value);
                            process_value(global);
                        }
                        Jump { target } => {
                            process_value_vec!(target.args);
                        }
                        BranchTable { idx, table, .. } => {
                            process_value(idx);
                            if let Some(jtdata) = func.dfg.jump_tables.get(*table) {
                                for bc in &jtdata.table {
                                    process_value_vec!(bc.args);
                                }
                            }
                        }
                        Brif { cond, targets } => {
                            process_value(cond);
                            process_value_vec!(targets[0].args);
                            process_value_vec!(targets[1].args);
                        }
                        ReturnCall { args, .. } => {
                            process_value_vec!(*args);
                        }
                        Return { returns } => {
                            process_value_vec!(*returns);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}
