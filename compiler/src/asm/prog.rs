use std::fmt::{Debug, Display, Formatter};

use itertools::Itertools;

pub type VirtProg = Prog<VirtInst>;
pub type RvProg = Prog<RvInst>;

impl Display for RvProg {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        if !self.data.is_empty() {
            write!(f, ".data\n")?;
        }
        for data_sym in &self.data {
            write!(f, "{}", data_sym)?;
        }

        if !self.rodata.is_empty() {
            write!(f, ".rodata\n")?;
        }
        for rodata_sym in &self.rodata {
            write!(f, "{}", rodata_sym)?;
        }

        if !self.bss.is_empty() {
            write!(f, ".bss\n")?;
        }
        for bss_sym in &self.bss {
            write!(f, "{}", bss_sym)?;
        }

        if !self.text.is_empty() {
            write!(f, ".text\n")?;
        }
        for func in &self.text {
            write!(f, "{}", func)?;
        }

        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Prog<I: AnyInst> {
    data: Vec<Data>,
    rodata: Vec<Data>,
    bss: Vec<Bss>,
    text: Vec<Func<I>>,
}

type Label = String;

#[derive(Debug, Clone)]
pub struct Data {
    label: Label,
    data: Vec<u8>,
}

impl Display for Data {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, ".globl {}\n", self.label)?;
        write!(f, ".p2align 3\n")?;
        write!(f, "{}:\n", self.label)?;
        for chunk in &self.data.iter().chunks(8) {
            write!(
                f,
                "        .byte {}\n",
                chunk.map(|v| format!("{v:#04x}")).join(", ")
            )?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Bss {
    label: Label,
    size: usize,
}

impl Display for Bss {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, ".comm {}, {}, 8\n", self.label, self.size)
    }
}

type FuncName = String;

#[derive(Debug, Clone)]
pub struct Func<I: AnyInst> {
    name: FuncName,
    exported: bool,
    blocks: Vec<Block<I>>,
}

impl Display for Func<RvInst> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        if self.exported {
            write!(f, ".globl {}\n", self.name)?;
        }
        write!(f, ".p2align 2\n")?;
        write!(f, ".type {}, @function:\n", self.name)?;
        write!(f, "{}:\n", self.name)?;
        for block in &self.blocks {
            write!(f, "{}", block)?;
        }
        write!(f, "END_{}:\n", self.name)?;
        write!(f, ".size {0}, .END_{0}-{0}\n", self.name)?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Block<I: AnyInst> {
    label: Label,
    instructions: Vec<I>,
}

impl Display for Block<RvInst> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:\n", self.label)?;
        for inst in &self.instructions {
            write!(f, "        {}\n", inst)?;
        }
        Ok(())
    }
}

pub trait AnyInst: Debug + Clone {}

pub type VirtInst = Inst<VirtReg, VirtFReg>;
impl AnyInst for VirtInst {}
pub type RvInst = Inst<RvReg, RvFReg>;
impl AnyInst for RvInst {}

impl Display for RvInst {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Inst::Li(rd, imm) => write!(f, "li {rd}, {imm}"),
            Inst::La(rd, label) => write!(f, "la {rd}, {label}"),
            Inst::Lw(rd, base, offset) => write!(f, "lw {rd}, {offset}({base})"),
            Inst::Ld(rd, base, offset) => write!(f, "ld {rd}, {offset}({base})"),
            Inst::Sw(rs, base, offset) => write!(f, "sw {rs}, {offset}({base})"),
            Inst::Sd(rs, base, offset) => write!(f, "sd {rs}, {offset}({base})"),
            Inst::Mv(rd, rs) => write!(f, "mv {rd}, {rs}"),
            Inst::Add(rd, rs1, rs2) => write!(f, "add {rd}, {rs1}, {rs2}"),
            Inst::Addi(rd, rs, imm) => write!(f, "addi {rd}, {rs}, {imm}"),
            Inst::Sub(rd, rs1, rs2) => write!(f, "sub {rd}, {rs1}, {rs2}"),
            Inst::Mul(rd, rs1, rs2) => write!(f, "mul {rd}, {rs1}, {rs2}"),
            Inst::Div(rd, rs1, rs2) => write!(f, "div {rd}, {rs1}, {rs2}"),
            Inst::Rem(rd, rs1, rs2) => write!(f, "rem {rd}, {rs1}, {rs2}"),
            Inst::Addw(rd, rs1, rs2) => write!(f, "addw {rd}, {rs1}, {rs2}"),
            Inst::Addiw(rd, rs, imm) => write!(f, "addiw {rd}, {rs}, {imm}"),
            Inst::Subw(rd, rs1, rs2) => write!(f, "subw {rd}, {rs1}, {rs2}"),
            Inst::Mulw(rd, rs1, rs2) => write!(f, "mulw {rd}, {rs1}, {rs2}"),
            Inst::Divw(rd, rs1, rs2) => write!(f, "divw {rd}, {rs1}, {rs2}"),
            Inst::Remw(rd, rs1, rs2) => write!(f, "remw {rd}, {rs1}, {rs2}"),
            Inst::Xor(rd, rs1, rs2) => write!(f, "xor {rd}, {rs1}, {rs2}"),
            Inst::Xori(rd, rs, imm) => write!(f, "xori {rd}, {rs}, {imm}"),
            Inst::Or(rd, rs1, rs2) => write!(f, "or {rd}, {rs1}, {rs2}"),
            Inst::Ori(rd, rs, imm) => write!(f, "ori {rd}, {rs}, {imm}"),
            Inst::And(rd, rs1, rs2) => write!(f, "and {rd}, {rs1}, {rs2}"),
            Inst::Andi(rd, rs, imm) => write!(f, "andi {rd}, {rs}, {imm}"),
            Inst::Sll(rd, rs1, rs2) => write!(f, "sll {rd}, {rs1}, {rs2}"),
            Inst::Slli(rd, rs, imm) => write!(f, "slli {rd}, {rs}, {imm}"),
            Inst::Srl(rd, rs1, rs2) => write!(f, "srl {rd}, {rs1}, {rs2}"),
            Inst::Srli(rd, rs, imm) => write!(f, "srli {rd}, {rs}, {imm}"),
            Inst::Sra(rd, rs1, rs2) => write!(f, "sra {rd}, {rs1}, {rs2}"),
            Inst::Srai(rd, rs, imm) => write!(f, "srai {rd}, {rs}, {imm}"),
            Inst::Sllw(rd, rs1, rs2) => write!(f, "sllw {rd}, {rs1}, {rs2}"),
            Inst::Slliw(rd, rs, imm) => write!(f, "slliw {rd}, {rs}, {imm}"),
            Inst::Srlw(rd, rs1, rs2) => write!(f, "srlw {rd}, {rs1}, {rs2}"),
            Inst::Srliw(rd, rs, imm) => write!(f, "srliw {rd}, {rs}, {imm}"),
            Inst::Sraw(rd, rs1, rs2) => write!(f, "sraw {rd}, {rs1}, {rs2}"),
            Inst::Sraiw(rd, rs, imm) => write!(f, "sraiw {rd}, {rs}, {imm}"),
            Inst::Slt(rd, rs1, rs2) => write!(f, "slt {rd}, {rs1}, {rs2}"),
            Inst::Slti(rd, rs, imm) => write!(f, "slti {rd}, {rs}, {imm}"),
            Inst::Sltu(rd, rs1, rs2) => write!(f, "sltu {rd}, {rs1}, {rs2}"),
            Inst::Sltiu(rd, rs, imm) => write!(f, "sltiu {rd}, {rs}, {imm}"),
            Inst::Seqz(rd, rs) => write!(f, "seqz {rd}, {rs}"),
            Inst::Snez(rd, rs) => write!(f, "snez {rd}, {rs}"),
            Inst::Flw(rd, base, offset) => write!(f, "flw {rd}, {offset}({base})"),
            Inst::Fsw(rs, base, offset) => write!(f, "fsw {rs}, {offset}({base})"),
            Inst::FmvXW(rd, rs) => write!(f, "fmv.x.w {rd}, {rs}"),
            Inst::FmvWX(rd, rs) => write!(f, "fmv.w.x {rd}, {rs}"),
            Inst::FcvtSW(rd, rs) => write!(f, "fcvt.s.w {rd}, {rs}"),
            Inst::FcvtWSRtz(rd, rs) => write!(f, "fcvt.w.s {rd}, {rs}, rtz"),
            Inst::FmvS(rd, rs) => write!(f, "fmv.s {rd}, {rs}"),
            Inst::FaddS(rd, rs1, rs2) => write!(f, "fadd.s {rd}, {rs1}, {rs2}"),
            Inst::FsubS(rd, rs1, rs2) => write!(f, "fsub.s {rd}, {rs1}, {rs2}"),
            Inst::FmulS(rd, rs1, rs2) => write!(f, "fmul.s {rd}, {rs1}, {rs2}"),
            Inst::FdivS(rd, rs1, rs2) => write!(f, "fdiv.s {rd}, {rs1}, {rs2}"),
            Inst::FeqS(rd, rs1, rs2) => write!(f, "feq.s {rd}, {rs1}, {rs2}"),
            Inst::FltS(rd, rs1, rs2) => write!(f, "flt.s {rd}, {rs1}, {rs2}"),
            Inst::FleS(rd, rs1, rs2) => write!(f, "fle.s {rd}, {rs1}, {rs2}"),
            Inst::FnegS(rd, rs) => write!(f, "fneg.s {rd}, {rs}"),
            Inst::J(label) => write!(f, "j {label}"),
            Inst::Call(label) => write!(f, "call {label}"),
            Inst::Ret => write!(f, "ret"),
            Inst::Beq(rs1, rs2, label) => write!(f, "beq {rs1}, {rs2}, {label}"),
            Inst::Bne(rs1, rs2, label) => write!(f, "bne {rs1}, {rs2}, {label}"),
            Inst::Blt(rs1, rs2, label) => write!(f, "blt {rs1}, {rs2}, {label}"),
            Inst::Bge(rs1, rs2, label) => write!(f, "bge {rs1}, {rs2}, {label}"),
            Inst::Bltu(rs1, rs2, label) => write!(f, "bltu {rs1}, {rs2}, {label}"),
            Inst::Bgeu(rs1, rs2, label) => write!(f, "bgeu {rs1}, {rs2}, {label}"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Inst<R, F>
where
    R: Reg,
    F: FReg,
{
    Li(R, i64),
    La(R, Label),
    Lw(R, R, i16),
    Ld(R, R, i16),
    Sw(R, R, i16),
    Sd(R, R, i16),
    Mv(R, R),

    Add(R, R, R),
    Addi(R, R, i16),
    Sub(R, R, R),
    Mul(R, R, R),
    Div(R, R, R),
    Rem(R, R, R),

    Addw(R, R, R),
    Addiw(R, R, i16),
    Subw(R, R, R),
    Mulw(R, R, R),
    Divw(R, R, R),
    Remw(R, R, R),

    Xor(R, R, R),
    Xori(R, R, i32),
    Or(R, R, R),
    Ori(R, R, i32),
    And(R, R, R),
    Andi(R, R, i32),

    Sll(R, R, R),
    Slli(R, R, u8),
    Srl(R, R, R),
    Srli(R, R, u8),
    Sra(R, R, R),
    Srai(R, R, u8),

    Sllw(R, R, R),
    Slliw(R, R, u8),
    Srlw(R, R, R),
    Srliw(R, R, u8),
    Sraw(R, R, R),
    Sraiw(R, R, u8),

    Slt(R, R, R),
    Slti(R, R, i16),
    Sltu(R, R, R),
    Sltiu(R, R, u16),
    Seqz(R, R),
    Snez(R, R),

    Flw(F, R, i16),
    Fsw(F, R, i16),
    FmvXW(F, R),
    FmvWX(R, F),
    FcvtSW(F, R),
    FcvtWSRtz(R, F),
    FmvS(F, F),

    FaddS(F, F, F),
    FsubS(F, F, F),
    FmulS(F, F, F),
    FdivS(F, F, F),
    FeqS(R, F, F),
    FltS(R, F, F),
    FleS(R, F, F),
    FnegS(F, F),

    J(String),
    Call(String),
    Ret,
    Beq(R, R, String),
    Bne(R, R, String),
    Blt(R, R, String),
    Bge(R, R, String),
    Bltu(R, R, String),
    Bgeu(R, R, String),
}

pub trait Reg: Debug + Clone {}

#[derive(Debug, Clone, Copy)]
pub enum VirtReg {
    Rv(RvReg),
    Tbd(usize),
}

impl Reg for VirtReg {}

#[repr(i8)]
#[derive(Debug, Clone, Copy, strum::Display)]
#[strum(serialize_all = "lowercase")]
pub enum RvReg {
    Zero = 0,
    Ra = 1,
    Sp = 2,
    Gp = 3,
    Tp = 4,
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

impl Reg for RvReg {}

pub trait FReg: Debug + Clone {}

#[derive(Debug, Clone, Copy)]
pub enum VirtFReg {
    Rv(RvFReg),
    Tbd(usize),
}

impl FReg for VirtFReg {}

#[repr(i8)]
#[derive(Debug, Clone, Copy, strum::Display)]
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

impl FReg for RvFReg {}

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
                        instructions: vec![RvInst::Li(RvReg::A0, 0), RvInst::Ret]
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
