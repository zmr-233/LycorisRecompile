//! SSA IR Display trait impl
use super::ir::*;
use crate::prelude::*;
use std::fmt;

// 模块打印器
// pub struct ModulePrinter<'a> {
//     pub module: &'a Module,
// }

// impl<'a> ModulePrinter<'a> {
//     pub fn new(module: &'a Module) -> Self {
//         Self { module }
//     }

//     fn format_type(&self, ty: TypeRef) -> String {
//         match self.module.types.get_ty(ty) {
//             TypeData::Unit => "unit".to_string(),
//             TypeData::Bool => "bool".to_string(),
//             TypeData::Int32 => "i32".to_string(),
//             TypeData::Float32 => "f32".to_string(),
//             TypeData::ArrayPtr { elem, dims } => {
//                 let elem_str = self.format_type(*elem);
//                 let dims_str = dims
//                     .iter()
//                     .map(|d| match d {
//                         Some(n) => format!("{}", n),
//                         None => "?".to_string(),
//                     })
//                     .collect::<Vec<_>>()
//                     .join(" x ");
//                 format!("[{} x {}]*", elem_str, dims_str)
//             }
//         }
//     }

//     fn format_global(&self, global: &Global) -> String {
//         let const_str = if global.is_const { "" } else { "mut" };
//         format!(
//             "let {} @{}: {} = {}\n",
//             const_str,
//             global.name,
//             self.format_type(global.ty),
//             self.format_global_init(&global.init)
//         )
//     }
// }

// impl<'a> fmt::Display for ModulePrinter<'a> {
//     fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
//         writeln!(f, "; Module: {}", self.module.name)?;
//         writeln!(
//             f,
//             "; Entry: {}",
//             self.module
//                 .entry
//                 .map(|e| format!("@{}", self.module.functions[e].name))
//                 .unwrap_or_else(|| "<UNKOWN>".to_string())
//         )?;
//         writeln!(f)?;

//         // 全局变量
//         if self.module.globals.len() > 0 {
//             writeln!(f, "; Globals")?;
//             for (_, global) in self.module.globals.iter() {
//                 write!(f, "{}", self.format_global(global))?;
//             }
//             writeln!(f)?;
//         }

//         // 函数
//         writeln!(f, "; Functions")?;
//         for (func_ref, func) in self.module.functions.iter() {
//             write!(f, "{}", self.format_function(func_ref, func))?;
//             writeln!(f)?;
//         }

//         Ok(())
//     }
// }
