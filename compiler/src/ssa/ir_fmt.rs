//! SSA IR Display trait impl
use super::ir::*;
use crate::prelude::*;
use std::fmt;

// BinaryOp&UnaryOp Display 已经由strum自动实现
impl fmt::Display for TypeData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TypeData::Unit => write!(f, "unit"),
            TypeData::Bool => write!(f, "bool"),
            TypeData::Int32 => write!(f, "i32"),
            TypeData::Float32 => write!(f, "f32"),
            TypeData::ArrayPtr { elem, dims } => {
                write!(f, "[{:?}", elem)?;
                for dim in dims {
                    match dim {
                        Some(n) => write!(f, " x {}", n)?,
                        None => write!(f, " x ?")?,
                    }
                }
                write!(f, "]*")
            }
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Const(c) => write!(f, "c{:?}", c),
            Value::Inst(i) => write!(f, "%{:?}", i),
            Value::FnParam(p) => write!(f, "arg{}", p),
            Value::BlockParam(b, p) => write!(f, "bb{:?}:p{}", b, p),
            Value::ArrayMem(m) => write!(f, "m{:?}", m),
        }
    }
}
