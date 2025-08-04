use itertools::Itertools;
use std::fmt::{self, Debug};
use strum::{
    self, AsRefStr, EnumCount, EnumIs, EnumIter, EnumString, FromRepr, IntoStaticStr, VariantArray,
};

// ===================================================================
// program structure
// ===================================================================

pub type VirtProg = Prog<VirtInst>;
pub type RvProg = Prog<RvInst>;

#[derive(Debug, Clone)]
pub struct Prog<I: AnyInst> {
    data: Vec<Data>,
    rodata: Vec<Data>,
    bss: Vec<Bss>,
    text: Vec<Func<I>>,
}

#[derive(Debug, Clone)]
pub struct Data {
    pub label: Label,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Bss {
    pub label: Label,
    pub size: usize,
}

pub type FuncName = String;

#[derive(Debug, Clone)]
pub struct Func<I: AnyInst> {
    pub name: FuncName,
    pub exported: bool,
    pub blocks: Vec<Block<I>>,
}

#[derive(Debug, Clone)]
pub struct Block<I: AnyInst> {
    pub label: Label,
    pub instructions: Vec<I>,
}

// ===================================================================
// reg types
// ===================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, AsRefStr, strum::Display, EnumIs)]
#[strum(serialize_all = "lowercase")]
pub enum Reg {
    #[strum(serialize = "{0}")]
    X(RvXReg),
    #[strum(serialize = "%x{0}")]
    V(u32),

    #[strum(serialize = "{0}")]
    F(RvFReg),
    #[strum(serialize = "%f{0}")]
    VF(u32),

    ZERO,
    SP,
    RA,
    GP,
    TP,

    #[strum(serialize = "#xsp{0}")]
    XSpill(u32),
    #[strum(serialize = "#fsp{0}")]
    FSpill(u32),
}

impl Reg {
    /// 判断是否为物理寄存器
    pub fn is_physical(&self) -> bool {
        matches!(self, Reg::X(_) | Reg::F(_))
    }

    /// 判断是否为虚拟寄存器
    pub fn is_virtual(&self) -> bool {
        matches!(self, Reg::V(_) | Reg::VF(_))
    }

    /// 判断是否为溢出槽位
    pub fn is_spill(&self) -> bool {
        matches!(self, Reg::XSpill(_) | Reg::FSpill(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct XReg(Reg);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FReg(Reg);

impl XReg {
    pub fn inner(&self) -> &Reg {
        &self.0
    }

    pub fn to_abi(&self) -> Option<&'static str> {
        match self.0 {
            Reg::X(rv) => Some(rv.into()),
            _ => None,
        }
    }

    pub fn phys(rv: RvXReg) -> Self {
        XReg(Reg::X(rv))
    }

    pub fn virt(id: u32) -> Self {
        XReg(Reg::V(id))
    }

    pub fn spill(slot: u32) -> Self {
        XReg(Reg::XSpill(slot))
    }
}

impl FReg {
    pub fn inner(&self) -> &Reg {
        &self.0
    }

    pub fn to_abi(&self) -> Option<&'static str> {
        match self.0 {
            Reg::F(rv) => Some(rv.into()),
            _ => None,
        }
    }

    pub fn phys(rv: RvFReg) -> Self {
        FReg(Reg::F(rv))
    }

    pub fn virt(id: u32) -> Self {
        FReg(Reg::VF(id))
    }

    pub fn spill(slot: u32) -> Self {
        FReg(Reg::FSpill(slot))
    }
}

// ===================================================================
// instructions
// ===================================================================

pub type VirtInst = MInst<XReg, FReg>;
pub type RvInst = MInst<XReg, FReg>;

pub trait AnyInst: Debug + Clone {}
impl AnyInst for MInst<XReg, FReg> {}

// 注意: 必须要用 (type Label extern (enum)) 传递引用
pub type Label = String;

// 立即数
pub type Imm5 = u8; // 32位移位 0-31
pub type Imm6 = u8; // 64位移位 0-63
pub type Imm8 = u8;
pub type Imm12 = i16; // I -2048 to 2047
pub type Imm20 = i32; // J -524288 to 524287
pub type UImm20 = u32; // U 0 to 1048575
pub type Imm64 = i64; // li

#[derive(Debug, Clone, strum::Display)]
pub enum MInst<R: fmt::Display, F: fmt::Display> {
    // 整数加载/存储
    #[strum(serialize = "li {rd}, {imm}")]
    Li { rd: R, imm: Imm64 }, // lui+addi
    #[strum(serialize = "la {rd}, {label}")]
    La { rd: R, label: Label }, // auipc+addi

    #[strum(serialize = "lw {rd}, {offset}({rs})")]
    Lw { rd: R, rs: R, offset: Imm12 }, // 符号扩展
    #[strum(serialize = "lwu {rd}, {offset}({rs})")]
    Lwu { rd: R, rs: R, offset: Imm12 }, // 零扩展
    #[strum(serialize = "ld {rd}, {offset}({rs})")]
    Ld { rd: R, rs: R, offset: Imm12 },

    #[strum(serialize = "sw {rs2}, {offset}({rs1})")]
    Sw { rs2: R, rs1: R, offset: Imm12 },
    #[strum(serialize = "sd {rs2}, {offset}({rs1})")]
    Sd { rs2: R, rs1: R, offset: Imm12 },
    #[strum(serialize = "mv {rd}, {rs}")]
    Mv { rd: R, rs: R }, // addi rd, rs, 0

    // 符号扩展
    #[strum(serialize = "sext.w {rd}, {rs}")]
    Sextw { rd: R, rs: R }, // addiw rd, rs, 0 (i32 -> i64)

    // I64
    #[strum(serialize = "add {rd}, {rs1}, {rs2}")]
    Add { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "addi {rd}, {rs}, {imm}")]
    Addi { rd: R, rs: R, imm: Imm12 },
    #[strum(serialize = "sub {rd}, {rs1}, {rs2}")]
    Sub { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "mul {rd}, {rs1}, {rs2}")]
    Mul { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "div {rd}, {rs1}, {rs2}")]
    Div { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "rem {rd}, {rs1}, {rs2}")]
    Rem { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "divu {rd}, {rs1}, {rs2}")]
    Divu { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "remu {rd}, {rs1}, {rs2}")]
    Remu { rd: R, rs1: R, rs2: R },

    // I32
    #[strum(serialize = "addw {rd}, {rs1}, {rs2}")]
    Addw { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "addiw {rd}, {rs}, {imm}")]
    Addiw { rd: R, rs: R, imm: Imm12 },
    #[strum(serialize = "subw {rd}, {rs1}, {rs2}")]
    Subw { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "mulw {rd}, {rs1}, {rs2}")]
    Mulw { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "divw {rd}, {rs1}, {rs2}")]
    Divw { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "remw {rd}, {rs1}, {rs2}")]
    Remw { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "divuw {rd}, {rs1}, {rs2}")]
    Divuw { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "remuw {rd}, {rs1}, {rs2}")]
    Remuw { rd: R, rs1: R, rs2: R },

    // 逻辑运算
    #[strum(serialize = "xor {rd}, {rs1}, {rs2}")]
    Xor { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "xori {rd}, {rs}, {imm}")]
    Xori { rd: R, rs: R, imm: Imm12 },
    #[strum(serialize = "or {rd}, {rs1}, {rs2}")]
    Or { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "ori {rd}, {rs}, {imm}")]
    Ori { rd: R, rs: R, imm: Imm12 },
    #[strum(serialize = "and {rd}, {rs1}, {rs2}")]
    And { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "andi {rd}, {rs}, {imm}")]
    Andi { rd: R, rs: R, imm: Imm12 },

    // I64移位
    #[strum(serialize = "sll {rd}, {rs1}, {rs2}")]
    Sll { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "slli {rd}, {rs}, {shamt}")]
    Slli { rd: R, rs: R, shamt: Imm6 }, // RV64需要6位立即数
    #[strum(serialize = "srl {rd}, {rs1}, {rs2}")]
    Srl { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "srli {rd}, {rs}, {shamt}")]
    Srli { rd: R, rs: R, shamt: Imm6 }, // RV64需要6位立即数
    #[strum(serialize = "sra {rd}, {rs1}, {rs2}")]
    Sra { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "srai {rd}, {rs}, {shamt}")]
    Srai { rd: R, rs: R, shamt: Imm6 }, // RV64需要6位立即数

    // I32移位
    #[strum(serialize = "sllw {rd}, {rs1}, {rs2}")]
    Sllw { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "slliw {rd}, {rs}, {shamt}")]
    Slliw { rd: R, rs: R, shamt: Imm5 },
    #[strum(serialize = "srlw {rd}, {rs1}, {rs2}")]
    Srlw { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "srliw {rd}, {rs}, {shamt}")]
    Srliw { rd: R, rs: R, shamt: Imm5 },
    #[strum(serialize = "sraw {rd}, {rs1}, {rs2}")]
    Sraw { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "sraiw {rd}, {rs}, {shamt}")]
    Sraiw { rd: R, rs: R, shamt: Imm5 },

    // I64比较
    #[strum(serialize = "slt {rd}, {rs1}, {rs2}")]
    Slt { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "slti {rd}, {rs}, {imm}")]
    Slti { rd: R, rs: R, imm: Imm12 },
    #[strum(serialize = "sltu {rd}, {rs1}, {rs2}")]
    Sltu { rd: R, rs1: R, rs2: R },
    #[strum(serialize = "sltiu {rd}, {rs}, {imm}")]
    Sltiu { rd: R, rs: R, imm: Imm12 },
    #[strum(serialize = "seqz {rd}, {rs}")]
    Seqz { rd: R, rs: R }, // sltiu rd, rs, 1
    #[strum(serialize = "snez {rd}, {rs}")]
    Snez { rd: R, rs: R }, // sltu rd, zero, rs

    // 浮点加载/存储
    #[strum(serialize = "flw {fd}, {offset}({rs})")]
    Flw { fd: F, rs: R, offset: Imm12 },
    #[strum(serialize = "fld {fd}, {offset}({rs})")]
    Fld { fd: F, rs: R, offset: Imm12 },
    #[strum(serialize = "fsw {fs}, {offset}({rs})")]
    Fsw { fs: F, rs: R, offset: Imm12 },
    #[strum(serialize = "fsd {fs}, {offset}({rs})")]
    Fsd { fs: F, rs: R, offset: Imm12 },
    #[strum(serialize = "fmv.s {fd}, {fs}")]
    FmvS { fd: F, fs: F }, // fsgnj.s fd, fs, fs (f32复制)
    #[strum(serialize = "fmv.d {fd}, {fs}")]
    FmvD { fd: F, fs: F }, // fsgnj.d fd, fs, fs (f64复制)

    // 整数/浮点转换
    #[strum(serialize = "fcvt.s.w {fd}, {rs}")]
    FcvtSW { fd: F, rs: R }, // i32 -> f32
    #[strum(serialize = "fcvt.s.wu {fd}, {rs}")]
    FcvtSWu { fd: F, rs: R }, // u32 -> f32
    #[strum(serialize = "fcvt.s.l {fd}, {rs}")]
    FcvtSL { fd: F, rs: R }, // i64 -> f32
    #[strum(serialize = "fcvt.s.lu {fd}, {rs}")]
    FcvtSLu { fd: F, rs: R }, // u64 -> f32
    #[strum(serialize = "fcvt.d.w {fd}, {rs}")]
    FcvtDW { fd: F, rs: R }, // i32 -> f64
    #[strum(serialize = "fcvt.d.wu {fd}, {rs}")]
    FcvtDWu { fd: F, rs: R }, // u32 -> f64
    #[strum(serialize = "fcvt.d.l {fd}, {rs}")]
    FcvtDL { fd: F, rs: R }, // i64 -> f64
    #[strum(serialize = "fcvt.d.lu {fd}, {rs}")]
    FcvtDLu { fd: F, rs: R }, // u64 -> f64

    #[strum(serialize = "fcvt.w.s {rd}, {fs}, rtz")]
    FcvtWS { rd: R, fs: F }, // f32 -> i32
    #[strum(serialize = "fcvt.wu.s {rd}, {fs}, rtz")]
    FcvtWuS { rd: R, fs: F }, // f32 -> u32
    #[strum(serialize = "fcvt.l.s {rd}, {fs}, rtz")]
    FcvtLS { rd: R, fs: F }, // f32 -> i64
    #[strum(serialize = "fcvt.lu.s {rd}, {fs}, rtz")]
    FcvtLuS { rd: R, fs: F }, // f32 -> u64
    #[strum(serialize = "fcvt.w.d {rd}, {fs}, rtz")]
    FcvtWD { rd: R, fs: F }, // f64 -> i32
    #[strum(serialize = "fcvt.wu.d {rd}, {fs}, rtz")]
    FcvtWuD { rd: R, fs: F }, // f64 -> u32
    #[strum(serialize = "fcvt.l.d {rd}, {fs}, rtz")]
    FcvtLD { rd: R, fs: F }, // f64 -> i64
    #[strum(serialize = "fcvt.lu.d {rd}, {fs}, rtz")]
    FcvtLuD { rd: R, fs: F }, // f64 -> u64

    // 浮点转换
    #[strum(serialize = "fcvt.s.d {fd}, {fs}")]
    FcvtSD { fd: F, fs: F }, // f32 -> f64
    #[strum(serialize = "fcvt.d.s {fd}, {fs}")]
    FcvtDS { fd: F, fs: F }, // f64 -> f32

    // F32
    #[strum(serialize = "fadd.s {fd}, {fs1}, {fs2}")]
    FaddS { fd: F, fs1: F, fs2: F },
    #[strum(serialize = "fsub.s {fd}, {fs1}, {fs2}")]
    FsubS { fd: F, fs1: F, fs2: F },
    #[strum(serialize = "fmul.s {fd}, {fs1}, {fs2}")]
    FmulS { fd: F, fs1: F, fs2: F },
    #[strum(serialize = "fdiv.s {fd}, {fs1}, {fs2}")]
    FdivS { fd: F, fs1: F, fs2: F },
    #[strum(serialize = "feq.s {rd}, {fs1}, {fs2}")]
    FeqS { rd: R, fs1: F, fs2: F },
    #[strum(serialize = "flt.s {rd}, {fs1}, {fs2}")]
    FltS { rd: R, fs1: F, fs2: F },
    #[strum(serialize = "fle.s {rd}, {fs1}, {fs2}")]
    FleS { rd: R, fs1: F, fs2: F },
    #[strum(serialize = "fneg.s {fd}, {fs}")]
    FnegS { fd: F, fs: F }, // fsgnjn.s fd, fs, fs

    // F64
    #[strum(serialize = "fadd.d {fd}, {fs1}, {fs2}")]
    FaddD { fd: F, fs1: F, fs2: F },
    #[strum(serialize = "fsub.d {fd}, {fs1}, {fs2}")]
    FsubD { fd: F, fs1: F, fs2: F },
    #[strum(serialize = "fmul.d {fd}, {fs1}, {fs2}")]
    FmulD { fd: F, fs1: F, fs2: F },
    #[strum(serialize = "fdiv.d {fd}, {fs1}, {fs2}")]
    FdivD { fd: F, fs1: F, fs2: F },
    #[strum(serialize = "feq.d {rd}, {fs1}, {fs2}")]
    FeqD { rd: R, fs1: F, fs2: F },
    #[strum(serialize = "flt.d {rd}, {fs1}, {fs2}")]
    FltD { rd: R, fs1: F, fs2: F },
    #[strum(serialize = "fle.d {rd}, {fs1}, {fs2}")]
    FleD { rd: R, fs1: F, fs2: F },
    #[strum(serialize = "fneg.d {fd}, {fs}")]
    FnegD { fd: F, fs: F }, // fsgnjn.d fd, fs, fs

    // 控制流
    #[strum(serialize = "j {label}")]
    J { label: Label }, // jal zero, label
    #[strum(serialize = "call {label}")]
    Call { label: Label }, // jal ra, label
    #[strum(serialize = "ret")]
    Ret, // jalr zero, ra, 0
    #[strum(serialize = "beq {rs1}, {rs2}, {label}")]
    Beq { rs1: R, rs2: R, label: Label },
    #[strum(serialize = "bne {rs1}, {rs2}, {label}")]
    Bne { rs1: R, rs2: R, label: Label },
    #[strum(serialize = "blt {rs1}, {rs2}, {label}")]
    Blt { rs1: R, rs2: R, label: Label },
    #[strum(serialize = "bge {rs1}, {rs2}, {label}")]
    Bge { rs1: R, rs2: R, label: Label },
    #[strum(serialize = "bltu {rs1}, {rs2}, {label}")]
    Bltu { rs1: R, rs2: R, label: Label },
    #[strum(serialize = "bgeu {rs1}, {rs2}, {label}")]
    Bgeu { rs1: R, rs2: R, label: Label },

    // 其他
    #[strum(serialize = "nop")]
    Nop, // addi zero, zero, 0
    #[strum(serialize = "fence iorw, iorw")]
    Fence, // TODO: 内存屏障(用于循环并行化) fence iorw, iorw
}

// ===================================================================
// physical reg
// ===================================================================
#[repr(i8)]
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    AsRefStr,       // xr.as_ref()
    IntoStaticStr,  // 'static str = xr.into()
    strum::Display, // fmt::Display
    EnumCount,      // RvReg::COUNT
    EnumIter,       // RvReg::iter(),
    EnumString,     // RvReg::from_str("t0")
    EnumIs,         // RvReg::T0.is_t0()
    FromRepr,       // RvReg::from_repr(5)
    VariantArray,   // RvReg::VARIANTS = &[RvReg::T0, RvReg::T1, ...]
)]
#[strum(serialize_all = "lowercase")]
pub enum RvXReg {
    T0 = 5,
    T1 = 6,
    T2 = 7,
    S0 = 8,
    S1 = 9,
    A0 = 10,
    A1 = 11,
    A2 = 12,
    A3 = 13,
    A4 = 14,
    A5 = 15,
    A6 = 16,
    A7 = 17,
    S2 = 18,
    S3 = 19,
    S4 = 20,
    S5 = 21,
    S6 = 22,
    S7 = 23,
    S8 = 24,
    S9 = 25,
    S10 = 26,
    S11 = 27,
    T3 = 28,
    T4 = 29,
    T5 = 30,
    T6 = 31,
}

#[repr(i8)]
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    AsRefStr,
    IntoStaticStr,
    strum::Display,
    EnumCount,
    EnumIter,
    EnumString,
    EnumIs,
    FromRepr,
    VariantArray,
)]
#[strum(serialize_all = "lowercase")]
pub enum RvFReg {
    Ft0 = 0,
    Ft1 = 1,
    Ft2 = 2,
    Ft3 = 3,
    Ft4 = 4,
    Ft5 = 5,
    Ft6 = 6,
    Ft7 = 7,
    Fs0 = 8,
    Fs1 = 9,
    Fa0 = 10,
    Fa1 = 11,
    Fa2 = 12,
    Fa3 = 13,
    Fa4 = 14,
    Fa5 = 15,
    Fa6 = 16,
    Fa7 = 17,
    Fs2 = 18,
    Fs3 = 19,
    Fs4 = 20,
    Fs5 = 21,
    Fs6 = 22,
    Fs7 = 23,
    Fs8 = 24,
    Fs9 = 25,
    Fs10 = 26,
    Fs11 = 27,
    Ft8 = 28,
    Ft9 = 29,
    Ft10 = 30,
    Ft11 = 31,
}

// ===================================================================
// Utils for lowering
// ===================================================================

// TODO:
// impl XReg {
//     ...
//     pub fn zero() -> Self { XReg(Reg::ZERO) }
//     pub fn sp() -> Self { XReg(Reg::SP) }
//     pub fn ra() -> Self { XReg(Reg::RA) }
//     ...
// }

// ===================================================================
// Display traits
// ===================================================================

impl fmt::Display for XReg {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.inner())
    }
}

impl fmt::Display for FReg {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.inner())
    }
}

impl fmt::Display for RvProg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.data.is_empty() {
            writeln!(f, ".data")?;
        }
        for data_sym in &self.data {
            write!(f, "{}", data_sym)?;
        }

        if !self.rodata.is_empty() {
            writeln!(f, ".rodata")?;
        }
        for rodata_sym in &self.rodata {
            write!(f, "{}", rodata_sym)?;
        }

        if !self.bss.is_empty() {
            writeln!(f, ".bss")?;
        }
        for bss_sym in &self.bss {
            write!(f, "{}", bss_sym)?;
        }

        if !self.text.is_empty() {
            writeln!(f, ".text")?;
        }
        for func in &self.text {
            write!(f, "{}", func)?;
        }

        Ok(())
    }
}

impl fmt::Display for Data {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, ".globl {}", self.label)?;
        writeln!(f, ".p2align 3")?;
        writeln!(f, "{}:", self.label)?;
        for chunk in &self.data.iter().chunks(8) {
            writeln!(
                f,
                "        .byte {}",
                chunk.map(|v| format!("{v:#04x}")).join(", ")
            )?;
        }
        Ok(())
    }
}

impl fmt::Display for Bss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, ".comm {}, {}, 8", self.label, self.size)
    }
}

impl fmt::Display for Func<RvInst> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> std::fmt::Result {
        if self.exported {
            writeln!(f, ".globl {}", self.name)?;
        }
        writeln!(f, ".p2align 2")?;
        writeln!(f, ".type {}, @function:", self.name)?;
        writeln!(f, "{}:", self.name)?;
        for block in &self.blocks {
            write!(f, "{}", block)?;
        }
        writeln!(f, "END_{}:", self.name)?;
        writeln!(f, ".size {0}, .END_{0}-{0}", self.name)?;
        Ok(())
    }
}

impl fmt::Display for Block<RvInst> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "{}:", self.label)?;
        for inst in &self.instructions {
            writeln!(f, "        {}", inst)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;

    use indoc::indoc;

    #[test]
    fn test_asm_writer() {
        assert_eq!(
            RvProg {
                data: vec![],
                rodata: vec![Data {
                    label: "var1".to_owned(),
                    data: "Hello, world!".to_owned().into_bytes()
                }],
                bss: vec![Bss {
                    label: "var2".to_owned(),
                    size: 1024,
                }],
                text: vec![Func::<RvInst> {
                    name: "main".to_owned(),
                    exported: true,
                    blocks: vec![Block::<RvInst> {
                        label: "L0".to_owned(),
                        instructions: vec![
                            RvInst::Li {
                                rd: XReg::phys(RvXReg::A0),
                                imm: 0
                            },
                            RvInst::Ret
                        ]
                    }]
                }]
            }
            .to_string(),
            indoc! {"
                .rodata
                .globl var1
                .p2align 3
                var1:
                        .byte 0x48, 0x65, 0x6c, 0x6c, 0x6f, 0x2c, 0x20, 0x77
                        .byte 0x6f, 0x72, 0x6c, 0x64, 0x21
                .bss
                .comm var2, 1024, 8
                .text
                .globl main
                .p2align 2
                .type main, @function:
                main:
                L0:
                        li a0, 0
                        ret
                END_main:
                .size main, .END_main-main
            "}
        );
    }
}
