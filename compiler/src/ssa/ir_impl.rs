use super::ir::*;

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Unit, Value::Unit) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int32(a), Value::Int32(b)) => a == b,
            (Value::UInt32(a), Value::UInt32(b)) => a == b,
            (Value::Float32(a), Value::Float32(b)) => Self::float_eq(*a, *b),
            (Value::InstValue(a), Value::InstValue(b)) => a == b,
            (Value::BlockParam(a1, a2), Value::BlockParam(b1, b2)) => a1 == b1 && a2 == b2,
            (Value::FnParam(a1, a2), Value::FnParam(b1, b2)) => a1 == b1 && a2 == b2,
            (Value::Memory(a), Value::Memory(b)) => a == b,
            (Value::Function(a), Value::Function(b)) => a == b,
            (Value::Symbol(a), Value::Symbol(b)) => a == b,
            (Value::FreeVar(a), Value::FreeVar(b)) => a == b,
            (Value::SelfRef(a), Value::SelfRef(b)) => a == b,
            (
                Value::VectorSplat {
                    elem: e1,
                    lanes: l1,
                },
                Value::VectorSplat {
                    elem: e2,
                    lanes: l2,
                },
            ) => e1 == e2 && l1 == l2,
            (Value::VectorLiteral(a), Value::VectorLiteral(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Value {}

impl Value {
    const EPSILON: f32 = 1e-6;

    fn float_eq(a: f32, b: f32) -> bool {
        (a - b).abs() < Self::EPSILON
    }
}
