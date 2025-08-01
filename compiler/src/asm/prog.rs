use std::fmt::Debug;

pub type VirtProg = Prog<VirtInst>;
pub type RvProg = Prog<RvInst>;

#[derive(Debug, Clone)]
pub struct Prog<I: AnyInst> {
    data: Vec<Data>,
    bss: Vec<Bss>,
    text: Vec<Func<I>>,
}

type Label = String;

#[derive(Debug, Clone)]
pub struct Data {
    label: Label,
    data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Bss {
    label: Label,
    size: usize,
}

type FuncName = String;

#[derive(Debug, Clone)]
pub struct Func<I: AnyInst> {
    name: FuncName,
    exported: bool,
    blocks: Vec<Block<I>>,
}

#[derive(Debug, Clone)]
pub struct Block<I: AnyInst> {
    label: Label,
    instructions: Vec<I>,
}

pub trait AnyInst: Debug + Clone {}

pub type VirtInst = Inst<VirtReg, VirtFReg>;
impl AnyInst for VirtInst {}
pub type RvInst = Inst<RvReg, RvFReg>;
impl AnyInst for RvInst {}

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
    FcvtWS(R, F),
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
#[derive(Debug, Clone, Copy)]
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
#[derive(Debug, Clone, Copy)]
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
