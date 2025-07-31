//! 定义具体的汇编 IR (Assembly IR)。
//!
//! 这个 IR 是在写入文本汇编文件之前的最终表示。
//! 它被设计为与 RISC-V 汇编语言的一对一映射，
//! 包括真实指令、伪指令和汇编器指令。`lower` Pass 负责将
//! `virtual_rv` IR 转换为此格式，而 `writer` Pass 则将此 IR 序列化为 `.s` 文件。

use crate::register_alloc::target_info::PhysicalReg;
use crate::ssa::ir as ssa;
use std::fmt;

//==============================================================================
// Operands
//==============================================================================

/// 代表一个在具体汇编指令中的操作数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AsmOperand {
    /// 一个物理寄存器，例如 `t0`, `s0`, `a0`。
    Reg(PhysicalReg),
    /// 一个立即数。
    Imm(i64),
    /// 用于函数或数据对象的标签。
    Label(String),
    /// 一个内存访问操作数，例如 `16(sp)`。
    Mem { base: PhysicalReg, offset: i32 },
}

//==============================================================================
// Instructions
//==============================================================================

/// 代表一条具体的 RISC-V 指令或伪指令。
/// 此枚举的变体直接对应于汇编助记符。
#[derive(Debug, Clone)]
pub enum AsmInst {
    // --- 整数 寄存器-寄存器 操作 ---
    Add(PhysicalReg, PhysicalReg, PhysicalReg),
    Sub(PhysicalReg, PhysicalReg, PhysicalReg),
    Mul(PhysicalReg, PhysicalReg, PhysicalReg),
    Div(PhysicalReg, PhysicalReg, PhysicalReg),
    Rem(PhysicalReg, PhysicalReg, PhysicalReg),
    Addw(PhysicalReg, PhysicalReg, PhysicalReg),
    Subw(PhysicalReg, PhysicalReg, PhysicalReg),
    Mulw(PhysicalReg, PhysicalReg, PhysicalReg),
    Divw(PhysicalReg, PhysicalReg, PhysicalReg),
    Remw(PhysicalReg, PhysicalReg, PhysicalReg),
    And(PhysicalReg, PhysicalReg, PhysicalReg),
    Or(PhysicalReg, PhysicalReg, PhysicalReg),
    Xor(PhysicalReg, PhysicalReg, PhysicalReg),
    Sll(PhysicalReg, PhysicalReg, PhysicalReg),
    Srl(PhysicalReg, PhysicalReg, PhysicalReg),
    Sra(PhysicalReg, PhysicalReg, PhysicalReg),
    Sllw(PhysicalReg, PhysicalReg, PhysicalReg),
    Srlw(PhysicalReg, PhysicalReg, PhysicalReg),
    Sraw(PhysicalReg, PhysicalReg, PhysicalReg),
    Slt(PhysicalReg, PhysicalReg, PhysicalReg),
    Sltu(PhysicalReg, PhysicalReg, PhysicalReg),

    // --- 整数 寄存器-立即数 操作 ---
    Addi(PhysicalReg, PhysicalReg, i32),
    Addiw(PhysicalReg, PhysicalReg, i32),
    Xori(PhysicalReg, PhysicalReg, i32),
    Slti(PhysicalReg, PhysicalReg, i32),
    Sltiu(PhysicalReg, PhysicalReg, i32),
    Slli(PhysicalReg, PhysicalReg, u32),
    Srli(PhysicalReg, PhysicalReg, u32),
    Srai(PhysicalReg, PhysicalReg, u32),
    Slliw(PhysicalReg, PhysicalReg, u32),
    Srliw(PhysicalReg, PhysicalReg, u32),
    Sraiw(PhysicalReg, PhysicalReg, u32),

    // --- 内存访问 ---
    Lw(PhysicalReg, PhysicalReg, i32), // 加载字 (32-bit)
    Sw(PhysicalReg, PhysicalReg, i32), // 存储字 (32-bit)
    Ld(PhysicalReg, PhysicalReg, i32), // 加载双字 (64-bit)
    Sd(PhysicalReg, PhysicalReg, i32), // 存储双字 (64-bit)

    // --- 无条件跳转 ---
    Jal(PhysicalReg, String),            // rd, label
    Jalr(PhysicalReg, PhysicalReg, i32), // rd, rs1, offset

    // --- 条件分支 ---
    Beq(PhysicalReg, PhysicalReg, String), // rs1, rs2, label
    Bne(PhysicalReg, PhysicalReg, String),
    Blt(PhysicalReg, PhysicalReg, String),
    Bge(PhysicalReg, PhysicalReg, String),
    Bltu(PhysicalReg, PhysicalReg, String),
    Bgeu(PhysicalReg, PhysicalReg, String),

    // --- 浮点操作 (单精度) ---
    FaddS(PhysicalReg, PhysicalReg, PhysicalReg),
    FsubS(PhysicalReg, PhysicalReg, PhysicalReg),
    FmulS(PhysicalReg, PhysicalReg, PhysicalReg),
    FdivS(PhysicalReg, PhysicalReg, PhysicalReg),
    FeqS(PhysicalReg, PhysicalReg, PhysicalReg),
    FltS(PhysicalReg, PhysicalReg, PhysicalReg),
    FleS(PhysicalReg, PhysicalReg, PhysicalReg),
    Flw(PhysicalReg, PhysicalReg, i32), // 加载单精度
    Fsw(PhysicalReg, PhysicalReg, i32), // 存储单精度
    FnegS(PhysicalReg, PhysicalReg),

    // --- 类型转换 ---
    FcvtSW(PhysicalReg, PhysicalReg), // f-dest, i-src
    FcvtWS(PhysicalReg, PhysicalReg, ssa::RoundMode), // i-dest, f-src
    FmvXW(PhysicalReg, PhysicalReg),
    FmvWX(PhysicalReg, PhysicalReg),

    // --- 伪指令 ---
    /// 加载立即数: `li rd, imm`
    Li(PhysicalReg, i64),
    /// 加载地址: `la rd, symbol`
    La(PhysicalReg, String),
    /// 移动: `mv rd, rs`
    Mv(PhysicalReg, PhysicalReg),
    /// 浮点移动: `fmv.s rd, rs`
    FmvS(PhysicalReg, PhysicalReg),
    /// 跳转: `j label`
    J(String),
    /// 调用: `call symbol`
    Call(String),
    /// 返回: `ret`
    Ret,
    /// 等于零则置位: `seqz rd, rs`
    Seqz(PhysicalReg, PhysicalReg),
    /// 不等于零则置位: `snez rd, rs`
    Snez(PhysicalReg, PhysicalReg),
}

//==============================================================================
// Directives
//==============================================================================

/// 代表一条汇编器指令。
#[derive(Debug, Clone)]
pub enum AsmDirective {
    /// `.text`: 标记代码段的开始。
    Text,
    /// `.data`: 标记已初始化数据段的开始。
    Data,
    /// `.globl <label>`: 使一个符号对链接器可见。
    Globl(String),
    /// `.word <value>`: 定义一个4字节的整数常量。
    Word(i32),
    /// 新增：`.dword <value>`: 定义一个8字节的整数/浮点位常量。
    DWord(i64),
    /// `.space <n>`: 在 BSS 段中分配 `n` 字节的零初始化空间。
    Space(u32),
    /// `.align <n>`: 将下一个数据对齐到 2^n 字节边界。
    Align(u32),
    /// `.string "<str>"`: 定义一个以 null 结尾的字符串。
    Asciz(String),
    /// `.type <str>, @function`: mark label as function to aid gdb
    TypeFunction(String),
    /// `.size <str>, .END_<str>-<str>`: mark function range to aid gdb
    Size(String),
}

//==============================================================================
// Top-Level Assembly Structure
//==============================================================================

/// 代表汇编文件中的单个条目。
/// 它可以是一条指令、一个指令、一个标签或一条注释。
#[derive(Debug, Clone)]
pub enum AsmItem {
    Inst(AsmInst),
    Directive(AsmDirective),
    Label(String),
    Comment(String),
}

/// 代表一个完整的、可翻译的汇编程序。
/// 它本质上是 `AsmItem` 的一个线性序列。
#[derive(Debug, Default)]
pub struct AsmProg {
    pub items: Vec<AsmItem>,
}

impl AsmProg {
    /// 向程序中添加一个新条目。
    pub fn add_item(&mut self, item: AsmItem) {
        self.items.push(item);
    }

    /// 添加一条新指令。
    pub fn add_inst(&mut self, inst: AsmInst) {
        self.items.push(AsmItem::Inst(inst));
    }

    /// 添加一条新指令。
    pub fn add_directive(&mut self, directive: AsmDirective) {
        self.items.push(AsmItem::Directive(directive));
    }

    /// 添加一个新的标签定义。
    pub fn add_label(&mut self, label: String) {
        self.items.push(AsmItem::Label(label));
    }

    /// 添加一条注释。
    pub fn add_comment(&mut self, comment: String) {
        self.items.push(AsmItem::Comment(comment));
    }
}

//==============================================================================
// Display Implementations
//==============================================================================

impl fmt::Display for AsmOperand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AsmOperand::Reg(r) => write!(f, "{}", r),
            AsmOperand::Imm(i) => write!(f, "{}", i),
            AsmOperand::Label(l) => write!(f, "{}", l),
            AsmOperand::Mem { base, offset } => write!(f, "{}({})", offset, base),
        }
    }
}

impl fmt::Display for AsmInst {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use AsmInst::*;
        // 用于格式化的辅助宏
        macro_rules! format_r {
            ($name:expr, $d:expr, $s1:expr, $s2:expr) => {
                write!(f, "    {} {}, {}, {}", $name, $d, $s1, $s2)
            };
        }
        macro_rules! format_i {
            ($name:expr, $d:expr, $s:expr, $i:expr) => {
                write!(f, "    {} {}, {}, {}", $name, $d, $s, $i)
            };
        }
        macro_rules! format_mem {
            ($name:expr, $r:expr, $base:expr, $off:expr) => {
                write!(f, "    {} {}, {}({})", $name, $r, $off, $base)
            };
        }
        macro_rules! format_b {
            ($name:expr, $s1:expr, $s2:expr, $l:expr) => {
                write!(f, "    {} {}, {}, {}", $name, $s1, $s2, $l)
            };
        }
        macro_rules! format_u {
            ($name:expr, $d:expr, $s:expr) => {
                write!(f, "    {} {}, {}", $name, $d, $s)
            };
        }

        match self {
            Add(d, s1, s2) => format_r!("add", d, s1, s2),
            Sub(d, s1, s2) => format_r!("sub", d, s1, s2),
            Mul(d, s1, s2) => format_r!("mul", d, s1, s2),
            Div(d, s1, s2) => format_r!("div", d, s1, s2),
            Rem(d, s1, s2) => format_r!("rem", d, s1, s2),
            Addw(d, s1, s2) => format_r!("addw", d, s1, s2),
            Subw(d, s1, s2) => format_r!("subw", d, s1, s2),
            Mulw(d, s1, s2) => format_r!("mulw", d, s1, s2),
            Divw(d, s1, s2) => format_r!("divw", d, s1, s2),
            Remw(d, s1, s2) => format_r!("remw", d, s1, s2),
            And(d, s1, s2) => format_r!("and", d, s1, s2),
            Or(d, s1, s2) => format_r!("or", d, s1, s2),
            Xor(d, s1, s2) => format_r!("xor", d, s1, s2),
            Sll(d, s1, s2) => format_r!("sll", d, s1, s2),
            Srl(d, s1, s2) => format_r!("srl", d, s1, s2),
            Sra(d, s1, s2) => format_r!("sra", d, s1, s2),
            Sllw(d, s1, s2) => format_r!("sllw", d, s1, s2),
            Srlw(d, s1, s2) => format_r!("srlw", d, s1, s2),
            Sraw(d, s1, s2) => format_r!("sraw", d, s1, s2),
            Slt(d, s1, s2) => format_r!("slt", d, s1, s2),
            Sltu(d, s1, s2) => format_r!("sltu", d, s1, s2),

            Addi(d, s, i) => format_i!("addi", d, s, i),
            Addiw(d, s, i) => format_i!("addiw", d, s, i),
            Xori(d, s, i) => format_i!("xori", d, s, i),
            Slti(d, s, i) => format_i!("slti", d, s, i),
            Sltiu(d, s, i) => format_i!("sltiu", d, s, i),
            Slli(d, s, i) => format_i!("slli", d, s, i),
            Srli(d, s, i) => format_i!("srli", d, s, i),
            Srai(d, s, i) => format_i!("srai", d, s, i),
            Slliw(d, s, i) => format_i!("slliw", d, s, i),
            Srliw(d, s, i) => format_i!("srliw", d, s, i),
            Sraiw(d, s, i) => format_i!("sraiw", d, s, i),

            Lw(d, base, off) => format_mem!("lw", d, base, off),
            Sw(s, base, off) => format_mem!("sw", s, base, off),
            Ld(d, base, off) => format_mem!("ld", d, base, off),
            Sd(s, base, off) => format_mem!("sd", s, base, off),

            Jal(d, l) => write!(f, "    jal {}, {}", d, l),
            Jalr(d, s, i) => write!(f, "    jalr {}, {}({})", d, i, s),

            Beq(s1, s2, l) => format_b!("beq", s1, s2, l),
            Bne(s1, s2, l) => format_b!("bne", s1, s2, l),
            Blt(s1, s2, l) => format_b!("blt", s1, s2, l),
            Bge(s1, s2, l) => format_b!("bge", s1, s2, l),
            Bltu(s1, s2, l) => format_b!("bltu", s1, s2, l),
            Bgeu(s1, s2, l) => format_b!("bgeu", s1, s2, l),

            FaddS(d, s1, s2) => format_r!("fadd.s", d, s1, s2),
            FsubS(d, s1, s2) => format_r!("fsub.s", d, s1, s2),
            FmulS(d, s1, s2) => format_r!("fmul.s", d, s1, s2),
            FdivS(d, s1, s2) => format_r!("fdiv.s", d, s1, s2),
            FeqS(d, s1, s2) => format_r!("feq.s", d, s1, s2),
            FltS(d, s1, s2) => format_r!("flt.s", d, s1, s2),
            FleS(d, s1, s2) => format_r!("fle.s", d, s1, s2),
            Flw(d, base, off) => format_mem!("flw", d, base, off),
            Fsw(s, base, off) => format_mem!("fsw", s, base, off),
            FnegS(d, s) => format_u!("fneg.s", d, s),

            FcvtSW(d, s) => format_u!("fcvt.s.w", d, s),
            FcvtWS(d, s, mode) => {
                let mode_str = match mode {
                    ssa::RoundMode::RoundTowardZero => "rtz",
                    ssa::RoundMode::RoundNearestEven => "rne",
                    ssa::RoundMode::RoundDown => "rdn",
                    ssa::RoundMode::RoundUp => "rup",
                    ssa::RoundMode::RoundNearestMaxMagnitude => "rmm",
                };
                write!(f, "    fcvt.w.s {}, {}, {}", d, s, mode_str)
            }
            FmvXW(d, s) => format_u!("fmv.x.w", d, s),
            FmvWX(d, s) => format_u!("fmv.w.x", d, s),

            Li(d, i) => write!(f, "    li {}, {}", d, i),
            La(d, l) => write!(f, "    la {}, {}", d, l),
            Mv(d, s) => format_u!("mv", d, s),
            FmvS(d, s) => format_u!("fmv.s", d, s),
            J(l) => write!(f, "    j {}", l),
            Call(l) => write!(f, "    call {}", l),
            Ret => write!(f, "    ret"),
            Seqz(d, s) => format_u!("seqz", d, s),
            Snez(d, s) => format_u!("snez", d, s),
        }
    }
}

impl fmt::Display for AsmDirective {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AsmDirective::Text => write!(f, ".text"),
            AsmDirective::Data => write!(f, ".data"),
            AsmDirective::Globl(l) => write!(f, ".globl {}", l),
            AsmDirective::Word(v) => write!(f, "    .word {}", v),
            AsmDirective::DWord(v) => write!(f, "    .dword {}", v),
            AsmDirective::Space(n) => write!(f, "    .space {}", n),
            AsmDirective::Align(n) => write!(f, ".p2align {}", n),
            AsmDirective::Asciz(s) => write!(f, "    .asciz \"{}\"", s.escape_default()),
            AsmDirective::TypeFunction(s) => write!(f, ".type {}, @function", s),
            AsmDirective::Size(s) => write!(f, ".size {}, .END_{}-{}", s, s, s),
        }
    }
}

impl fmt::Display for AsmItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AsmItem::Inst(i) => writeln!(f, "{}", i),
            AsmItem::Directive(d) => writeln!(f, "{}", d),
            AsmItem::Label(l) => writeln!(f, "{}:", l),
            AsmItem::Comment(c) => writeln!(f, "    # {}", c),
        }
    }
}
