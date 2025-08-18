use slotmap::{Key, new_key_type};

use crate::{prelude::*, utils::refmap_marco::impl_refmap_wrapper};
use refkey_utils::RefUtils;

#[derive(Debug)]
pub struct Egraph {
    eclass: Eclasses,
    value_eclass: RefSecMap<Value, Eclass>,
}

impl Egraph {
    pub(super) fn new() -> Self {
        Self {
            eclass: Eclasses::new(),
            value_eclass: RefSecMap::new(),
        }
    }
}

new_key_type! {
    #[derive(RefUtils)]
    pub struct Eclass;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EclassData {
    values: Vec<Value>,
}

#[derive(Debug)]
pub struct Eclasses(pub RefMap<Eclass, EclassData>);
impl_refmap_wrapper!(Eclasses, Eclass, EclassData);
