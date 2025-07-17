typealias Type = @ssa.Type

pub type Slot Int derive(Compare, Eq, Hash)

pub impl Show for Slot with output(self : Slot, logger : Logger) -> Unit {
  logger.write_string("%i\{self._}")
}

fn to_string(self : Slot) -> String {
  (self as Show).to_string()
}

pub type FSlot Int derive(Compare, Eq, Hash)

pub impl Show for FSlot with output(self : FSlot, logger : Logger) -> Unit {
  logger.write_string("%f\{self._}")
}

fn to_string(self : FSlot) -> String {
  (self as Show).to_string()
}

pub enum VirtRvCallResult {
  I64(Slot)
  F64(FSlot)
  None
} derive(Show)

pub enum VirtRvInst {
  Add(Slot, Slot, Slot)
  Sub(Slot, Slot, Slot)
  Addi(Slot, Slot, Int)
  Slli(Slot, Slot, Int)
  Srai(Slot, Slot, Int)
  Lw(Slot, Slot, Int) // op, base, offset
  Ld(Slot, Slot, Int) // op, base, offset
  Sw(Slot, Slot, Int) // op, base, offset
  Sd(Slot, Slot, Int) // op, base, offset
  Mul(Slot, Slot, Slot)
  Div(Slot, Slot, Slot)
  FaddD(FSlot, FSlot, FSlot)
  FsubD(FSlot, FSlot, FSlot)
  FmulD(FSlot, FSlot, FSlot)
  FdivD(FSlot, FSlot, FSlot)
  Fld(FSlot, Slot, Int) // op, base, offset
  Fsd(FSlot, Slot, Int) // op, base, offset
  FeqD(Slot, FSlot, FSlot)
  FleD(Slot, FSlot, FSlot)
  FmvDX(FSlot, Slot)
  La(Slot, VirtRvFuncLabel)
  Li(Slot, Int64)
  Neg(Slot, Slot)
  FnegD(FSlot, FSlot)
  Mv(Slot, Slot)
  FmvD(FSlot, FSlot)
  Call(VirtRvCallResult, VirtRvFuncLabel, Array[Slot], Array[FSlot])
  CallIndirect(VirtRvCallResult, Slot, Array[Slot], Array[FSlot]) // jr
} derive(Show)

pub enum VirtRvTerm {
  Beq(Slot, Slot, VirtRvBlockLabel, VirtRvBlockLabel)
  Ble(Slot, Slot, VirtRvBlockLabel, VirtRvBlockLabel)
  Bnez(Slot, VirtRvBlockLabel, VirtRvBlockLabel)
  J(VirtRvBlockLabel)
  Tail(VirtRvFuncLabel, Array[Slot], Array[FSlot])
  TailIndirect(Slot, Array[Slot], Array[FSlot]) // ja
  Ret(VirtRvCallResult)
} derive(Show)

pub type VirtRvBlockLabel Int derive(Compare, Eq, Hash)

pub impl Show for VirtRvBlockLabel with output(
  self : VirtRvBlockLabel,
  logger : Logger
) -> Unit {
  logger.write_string(self.mangle())
}

fn to_string(self : VirtRvBlockLabel) -> String {
  (self as Show).to_string()
}

fn mangle(self : VirtRvBlockLabel) -> String {
  ".L\{self._}"
}

pub type VirtRvFuncLabel String derive(Show, Compare, Eq, Hash)

fn mangle(self : VirtRvFuncLabel) -> String {
  let label = self._
  if label == @util.entry || @util.builtin.contains(label) {
    label
  } else {
    let mut mangled = "_M"
    for ch in label {
      if @lex.is_alphanum(ch) {
        mangled += ch.to_string()
      } else {
        let hex = @util.i32_to_hex(ch.to_int())
        mangled += "_\{hex}"
      }
    }
    mangled
  }
}

pub struct VirtRvBlock {
  body : Array[VirtRvInst]
  mut term : VirtRvTerm
} derive(Show)

pub struct VirtRvFunc {
  result : Type?
  args : Array[Slot]
  fargs : Array[FSlot]
  entry : VirtRvBlockLabel
} derive(Show)

pub struct VirtRvProg {
  block : @sorted_map.T[VirtRvBlockLabel, VirtRvBlock]
  func : @sorted_map.T[VirtRvFuncLabel, VirtRvFunc]
} derive(Show)
