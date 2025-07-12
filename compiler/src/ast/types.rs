use super::AstNodeDisplay;
use super::ctx::ASTContext;
use std::iter::Iterator;

pub enum TypeKind<'ast> {
    Builtin(BType),
    Pointer(PtrType<'ast>),
    Function(FuncType<'ast>),
    Array(ArrType<'ast>),
}

// Seems no combination type, we do not need TypeLoc
// pub trait TypeLoc {
//     // fn get_type_loc() -> SourceRange;
// }

// We only have const, so use bool here
// bitflags::bitflags! {
//     pub struct Qualifiers: u8 {
//         const CONST    = 0b00000001;
//         const VOLATILE = 0b00000010;
//         const RESTRICT = 0b00000100;
//     }
// }

pub struct QualType<'ast> {
    pub raw_type: TypeKind<'ast>,
    // Qualifiers
    pub is_const: bool,
}

impl<'ast> AstNodeDisplay<'ast> for QualType<'ast> {
    fn get_str(&self, ctx: &'ast ASTContext<'ast>) -> String {
        let raw_type_name = match &self.raw_type {
            TypeKind::Builtin(bt) => match &bt {
                BType::Int => "int".to_string(),
                BType::Char => "char".to_string(),
                BType::Float => "float".to_string(),
                BType::Void => "void".to_string(),
            },
            TypeKind::Pointer(ptr) => {
                let pointee_type_name = ptr.pointee_type.get_str(ctx);
                format!("{} *", pointee_type_name)
            }
            TypeKind::Function(func) => {
                let ret_tyname = func.ret_type.get_str(ctx);
                let param_list_name = func
                    .param_type
                    .iter()
                    .map(|p| p.get_str(ctx))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("function({}) -> {}", param_list_name, ret_tyname)
            }
            TypeKind::Array(arr) => {
                let elem_tyname = arr.elem_type.get_str(ctx);
                format!("{} [{}]", elem_tyname, arr.elem_num)
            }
        };
        if self.is_const {
            format!("const {}", raw_type_name)
        } else {
            format!("{}", raw_type_name)
        }
    }
}

pub enum BType {
    Int,
    Float,
    Char,
    Void,
}

pub struct PtrType<'ast> {
    pub pointee_type: &'ast QualType<'ast>,
}

pub struct FuncType<'ast> {
    pub ret_type: &'ast QualType<'ast>,
    pub param_type: Vec<&'ast QualType<'ast>>,
}

pub struct ArrType<'ast> {
    pub elem_type: &'ast QualType<'ast>,
    pub elem_num: usize,
}
