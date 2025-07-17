typealias Name = @types.Name

pub fn to_virtual_rv(ssa : @ssa.Program) -> VirtRvProg {
  let env = {
    slot: 0,
    fslot: 0,
    name_map: @hashmap.new(),
    f_name_map: @hashmap.new(),
    ssa,
    virt_rv: { block: @sorted_map.new(), func: @sorted_map.new() },
  }
  for func in ssa.func {
    env.func_to_virtual_rv(func.0, func.1)
  }
  env.virt_rv
}

struct VirtRvEnv {
  mut slot : Int
  mut fslot : Int
  name_map : @hashmap.T[Name, Slot]
  f_name_map : @hashmap.T[Name, FSlot]
  ssa : @ssa.Program
  virt_rv : VirtRvProg
}

fn new_slot(self : VirtRvEnv) -> Slot {
  let temp = self.slot
  self.slot += 1
  temp
}

fn new_fslot(self : VirtRvEnv) -> FSlot {
  let temp = self.fslot
  self.fslot += 1
  temp
}

fn block_label_from_id(
  self : VirtRvEnv,
  bid : @ssa.BlockId
) -> VirtRvBlockLabel {
  self |> ignore
  bid._
}

fn register_slot(self : VirtRvEnv, name : Name) -> Slot {
  let slot = self.new_slot()
  self.name_map[name] = slot
  slot
}

fn register_fslot(self : VirtRvEnv, name : Name) -> FSlot {
  let slot = self.new_fslot()
  self.f_name_map[name] = slot
  slot
}

fn ensure_slot(self : VirtRvEnv, name : Name) -> Slot {
  if self.f_name_map.contains(name) {
    @util.die("Invalid SSA")
  }
  match self.name_map[name] {
    Some(slot) => slot
    None => self.register_slot(name)
  }
}

fn ensure_fslot(self : VirtRvEnv, name : Name) -> FSlot {
  if self.name_map.contains(name) {
    @util.die("Invalid SSA")
  }
  match self.f_name_map[name] {
    Some(slot) => slot
    None => self.register_fslot(name)
  }
}

fn push_inst(
  self : VirtRvEnv,
  label : VirtRvBlockLabel,
  inst : VirtRvInst
) -> Unit {
  self.virt_rv.block[label].unwrap().body.push(inst)
}

fn append_inst(
  self : VirtRvEnv,
  label : VirtRvBlockLabel,
  inst : Array[VirtRvInst]
) -> Unit {
  self.virt_rv.block[label].unwrap().body.append(inst)
}

fn set_term(
  self : VirtRvEnv,
  label : VirtRvBlockLabel,
  term : VirtRvTerm
) -> Unit {
  self.virt_rv.block[label].unwrap().term = term
}

fn func_to_virtual_rv(
  self : VirtRvEnv,
  label : @ssa.Label,
  func : @ssa.Function
) -> Unit {
  let label : VirtRvFuncLabel = label._
  self.virt_rv.func[label] = {
    result: func.result,
    args: func.args.map_option(
      fn(arg) {
        match self.ssa.locals[arg.0] {
          Some(I32 | I64) => Some(self.ensure_slot(arg.0))
          Some(F64) | None => None
        }
      },
    ),
    fargs: func.args.map_option(
      fn(arg) {
        match self.ssa.locals[arg.0] {
          Some(F64) => Some(self.ensure_fslot(arg.0))
          Some(I32 | I64) | None => None
        }
      },
    ),
    entry: self.block_label_from_id(func.entry),
  }
  self.block_to_virtual_rv(label, func.entry)
}

fn block_to_virtual_rv(
  self : VirtRvEnv,
  current_func : VirtRvFuncLabel,
  bid : @ssa.BlockId
) -> Unit {
  let bl = self.block_label_from_id(bid)
  if self.virt_rv.block.contains(bl) {
    return
  }
  let ssa_block = self.ssa.bb[bid].unwrap()
  let virt_rv_block = { body: [], term: J(-1) }
  self.virt_rv.block[bl] = virt_rv_block
  for inst in ssa_block.inst {
    match inst {
      Int(n, v) => self.push_inst(bl, Li(self.ensure_slot(n), v.to_int64()))
      Double(n, v) => {
        let temp = self.new_slot()
        self.push_inst(bl, Li(temp, v.reinterpret_as_i64()))
        self.push_inst(bl, FmvDX(self.ensure_fslot(n), temp))
      }
      Neg(n, op) =>
        self.push_inst(bl, Neg(self.ensure_slot(n), self.ensure_slot(op)))
      Add(n, op0, op1) =>
        self.push_inst(
          bl,
          Add(self.ensure_slot(n), self.ensure_slot(op0), self.ensure_slot(op1)),
        )
      Sub(n, op0, op1) =>
        self.push_inst(
          bl,
          Sub(self.ensure_slot(n), self.ensure_slot(op0), self.ensure_slot(op1)),
        )
      Mul(n, op0, op1) =>
        self.push_inst(
          bl,
          Mul(self.ensure_slot(n), self.ensure_slot(op0), self.ensure_slot(op1)),
        )
      Div(n, op0, op1) =>
        self.push_inst(
          bl,
          Div(self.ensure_slot(n), self.ensure_slot(op0), self.ensure_slot(op1)),
        )
      AddI(n, op0, op1) =>
        if -2048 <= op1 && op1 <= 2047 {
          self.push_inst(
            bl,
            Addi(self.ensure_slot(n), self.ensure_slot(op0), op1),
          )
        } else {
          let temp = self.new_slot()
          self.push_inst(bl, Li(temp, op1.to_int64()))
          self.push_inst(
            bl,
            Add(self.ensure_slot(n), self.ensure_slot(op0), temp),
          )
        }
      SllI(n, op0, op1) =>
        self.push_inst(
          bl,
          Slli(self.ensure_slot(n), self.ensure_slot(op0), op1),
        )
      SraI(n, op0, op1) =>
        self.push_inst(
          bl,
          Srai(self.ensure_slot(n), self.ensure_slot(op0), op1),
        )
      FNeg(n, op) =>
        self.push_inst(bl, FnegD(self.ensure_fslot(n), self.ensure_fslot(op)))
      FAdd(n, op0, op1) =>
        self.push_inst(
          bl,
          FaddD(
            self.ensure_fslot(n),
            self.ensure_fslot(op0),
            self.ensure_fslot(op1),
          ),
        )
      FSub(n, op0, op1) =>
        self.push_inst(
          bl,
          FsubD(
            self.ensure_fslot(n),
            self.ensure_fslot(op0),
            self.ensure_fslot(op1),
          ),
        )
      FMul(n, op0, op1) =>
        self.push_inst(
          bl,
          FmulD(
            self.ensure_fslot(n),
            self.ensure_fslot(op0),
            self.ensure_fslot(op1),
          ),
        )
      FDiv(n, op0, op1) =>
        self.push_inst(
          bl,
          FdivD(
            self.ensure_fslot(n),
            self.ensure_fslot(op0),
            self.ensure_fslot(op1),
          ),
        )
      Copy(n, op) =>
        match self.ssa.locals[n].unwrap() {
          I32 | I64 =>
            self.push_inst(bl, Mv(self.ensure_slot(n), self.ensure_slot(op)))
          F64 =>
            self.push_inst(
              bl,
              FmvD(self.ensure_fslot(n), self.ensure_fslot(op)),
            )
        }
      LoadLabel(n, label) =>
        self.push_inst(bl, La(self.ensure_slot(n), label._))
      MakeTuple(n, elements) => {
        let mut addr = 0
        let store : Array[VirtRvInst] = []
        let size = self.new_slot()
        for element in elements {
          match self.ssa.locals[element] {
            Some(I32 | I64) => {
              store.push(
                Sd(self.ensure_slot(element), self.ensure_slot(n), addr * 8),
              )
              addr += 1
            }
            Some(F64) => {
              store.push(
                Fsd(self.ensure_fslot(element), self.ensure_slot(n), addr * 8),
              )
              addr += 1
            }
            None => ()
          }
        }
        self.push_inst(bl, Li(size, (addr * 8).to_int64()))
        self.push_inst(
          bl,
          Call(I64(self.ensure_slot(n)), "minimbt_malloc", [size], []),
        )
        self.append_inst(bl, store)
      }
      Select(n, tuple, index) =>
        match self.ssa.locals[n] {
          Some(I32 | I64) =>
            self.push_inst(
              bl,
              Ld(self.ensure_slot(n), self.ensure_slot(tuple), index * 8),
            )
          Some(F64) =>
            self.push_inst(
              bl,
              Fld(self.ensure_fslot(n), self.ensure_slot(tuple), index * 8),
            )
          None => ()
        }
      CallClosure(n, closure, args) => {
        let call_result = match n {
          Some(n) =>
            match self.ssa.locals[n] {
              Some(I32 | I64) => I64(self.ensure_slot(n))
              Some(F64) => F64(self.ensure_fslot(n))
              None => None
            }
          None => None
        }
        let addr = self.new_slot()
        self.push_inst(bl, Ld(addr, self.ensure_slot(closure), 0))
        self.push_inst(
          bl,
          CallIndirect(
            call_result,
            addr,
            [self.ensure_slot(closure)] +
            args.map_option(
              fn(arg) {
                match self.ssa.locals[arg] {
                  Some(I32 | I64) => Some(self.ensure_slot(arg))
                  Some(F64) | None => None
                }
              },
            ),
            args.map_option(
              fn(arg) {
                match self.ssa.locals[arg] {
                  Some(F64) => Some(self.ensure_fslot(arg))
                  Some(I32 | I64) | None => None
                }
              },
            ),
          ),
        )
      }
      CallDirect(n, label, args) => {
        let call_result = match n {
          Some(n) =>
            match self.ssa.locals[n] {
              Some(I32 | I64) => I64(self.ensure_slot(n))
              Some(F64) => F64(self.ensure_fslot(n))
              None => None
            }
          None => None
        }
        self.push_inst(
          bl,
          Call(
            call_result,
            label._,
            args.map_option(
              fn(arg) {
                match self.ssa.locals[arg] {
                  Some(I32 | I64) => Some(self.ensure_slot(arg))
                  Some(F64) | None => None
                }
              },
            ),
            args.map_option(
              fn(arg) {
                match self.ssa.locals[arg] {
                  Some(F64) => Some(self.ensure_fslot(arg))
                  Some(I32 | I64) | None => None
                }
              },
            ),
          ),
        )
      }
      ArrayGet(n, array, index) =>
        match self.ssa.locals[n] {
          Some(I32) => {
            let addr = self.new_slot()
            self.push_inst(bl, Slli(addr, self.ensure_slot(index), 2))
            let addr1 = self.new_slot()
            self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
            self.push_inst(bl, Lw(self.ensure_slot(n), addr1, 0))
          }
          Some(I64) => {
            let addr = self.new_slot()
            self.push_inst(bl, Slli(addr, self.ensure_slot(index), 3))
            let addr1 = self.new_slot()
            self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
            self.push_inst(bl, Ld(self.ensure_slot(n), addr1, 0))
          }
          Some(F64) => {
            let addr = self.new_slot()
            self.push_inst(bl, Slli(addr, self.ensure_slot(index), 3))
            let addr1 = self.new_slot()
            self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
            self.push_inst(bl, Fld(self.ensure_fslot(n), addr1, 0))
          }
          None => ()
        }
      ArrayGetI(n, array, index) =>
        match self.ssa.locals[n] {
          Some(I32) =>
            if index < 512 {
              self.push_inst(
                bl,
                Lw(self.ensure_slot(n), self.ensure_slot(array), index * 4),
              )
            } else {
              let addr = self.new_slot()
              self.push_inst(bl, Li(addr, (index * 4).to_int64()))
              let addr1 = self.new_slot()
              self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
              self.push_inst(bl, Lw(self.ensure_slot(n), addr1, 0))
            }
          Some(I64) =>
            if index < 256 {
              self.push_inst(
                bl,
                Ld(self.ensure_slot(n), self.ensure_slot(array), index * 8),
              )
            } else {
              let addr = self.new_slot()
              self.push_inst(bl, Li(addr, (index * 8).to_int64()))
              let addr1 = self.new_slot()
              self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
              self.push_inst(bl, Ld(self.ensure_slot(n), addr1, 0))
            }
          Some(F64) =>
            if index < 256 {
              self.push_inst(
                bl,
                Fld(self.ensure_fslot(n), self.ensure_slot(array), index * 8),
              )
            } else {
              let addr = self.new_slot()
              self.push_inst(bl, Li(addr, (index * 8).to_int64()))
              let addr1 = self.new_slot()
              self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
              self.push_inst(bl, Fld(self.ensure_fslot(n), addr1, 0))
            }
          None => ()
        }
      ArrayPut(array, index, value) =>
        match self.ssa.locals[value] {
          Some(I32) => {
            let addr = self.new_slot()
            self.push_inst(bl, Slli(addr, self.ensure_slot(index), 2))
            let addr1 = self.new_slot()
            self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
            self.push_inst(bl, Sw(self.ensure_slot(value), addr1, 0))
          }
          Some(I64) => {
            let addr = self.new_slot()
            self.push_inst(bl, Slli(addr, self.ensure_slot(index), 3))
            let addr1 = self.new_slot()
            self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
            self.push_inst(bl, Sd(self.ensure_slot(value), addr1, 0))
          }
          Some(F64) => {
            let addr = self.new_slot()
            self.push_inst(bl, Slli(addr, self.ensure_slot(index), 3))
            let addr1 = self.new_slot()
            self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
            self.push_inst(bl, Fsd(self.ensure_fslot(value), addr1, 0))
          }
          None => ()
        }
      ArrayPutI(array, index, value) =>
        match self.ssa.locals[value] {
          Some(I32) =>
            if index < 512 {
              self.push_inst(
                bl,
                Sw(self.ensure_slot(value), self.ensure_slot(array), index * 4),
              )
            } else {
              let addr = self.new_slot()
              self.push_inst(bl, Li(addr, (index * 4).to_int64()))
              let addr1 = self.new_slot()
              self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
              self.push_inst(bl, Sw(self.ensure_slot(value), addr1, 0))
            }
          Some(I64) =>
            if index < 256 {
              self.push_inst(
                bl,
                Sd(self.ensure_slot(value), self.ensure_slot(array), index * 8),
              )
            } else {
              let addr = self.new_slot()
              self.push_inst(bl, Li(addr, (index * 8).to_int64()))
              let addr1 = self.new_slot()
              self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
              self.push_inst(bl, Sd(self.ensure_slot(value), addr1, 0))
            }
          Some(F64) =>
            if index < 256 {
              self.push_inst(
                bl,
                Fsd(
                  self.ensure_fslot(value),
                  self.ensure_slot(array),
                  index * 8,
                ),
              )
            } else {
              let addr = self.new_slot()
              self.push_inst(bl, Li(addr, (index * 8).to_int64()))
              let addr1 = self.new_slot()
              self.push_inst(bl, Add(addr1, addr, self.ensure_slot(array)))
              self.push_inst(bl, Fsd(self.ensure_fslot(value), addr1, 0))
            }
          None => ()
        }
    }
  }
  match ssa_block.term {
    Jump(b) => {
      self.set_term(bl, J(self.block_label_from_id(b)))
      self.reify_phi(bid, self.ssa.bb[b].unwrap().phi)
      self.block_to_virtual_rv(current_func, b)
    }
    BranchEq(n0, n1, b0, b1) => {
      match self.ssa.locals[n0] {
        Some(I32 | I64) =>
          self.set_term(
            bl,
            Beq(
              self.ensure_slot(n0),
              self.ensure_slot(n1),
              self.block_label_from_id(b0),
              self.block_label_from_id(b1),
            ),
          )
        Some(F64) => {
          let cond = self.new_slot()
          self.push_inst(
            bl,
            FeqD(cond, self.ensure_fslot(n0), self.ensure_fslot(n1)),
          )
          self.set_term(
            bl,
            Bnez(
              cond,
              self.block_label_from_id(b0),
              self.block_label_from_id(b1),
            ),
          )
        }
        None => ()
      }
      self.reify_phi(bid, self.ssa.bb[b0].unwrap().phi)
      self.reify_phi(bid, self.ssa.bb[b1].unwrap().phi)
      self.block_to_virtual_rv(current_func, b0)
      self.block_to_virtual_rv(current_func, b1)
    }
    BranchLe(n0, n1, b0, b1) => {
      match self.ssa.locals[n0] {
        Some(I32 | I64) =>
          self.set_term(
            bl,
            Ble(
              self.ensure_slot(n0),
              self.ensure_slot(n1),
              self.block_label_from_id(b0),
              self.block_label_from_id(b1),
            ),
          )
        Some(F64) => {
          let cond = self.new_slot()
          self.push_inst(
            bl,
            FleD(cond, self.ensure_fslot(n0), self.ensure_fslot(n1)),
          )
          self.set_term(
            bl,
            Bnez(
              cond,
              self.block_label_from_id(b0),
              self.block_label_from_id(b1),
            ),
          )
        }
        None => ()
      }
      self.reify_phi(bid, self.ssa.bb[b0].unwrap().phi)
      self.reify_phi(bid, self.ssa.bb[b1].unwrap().phi)
      self.block_to_virtual_rv(current_func, b0)
      self.block_to_virtual_rv(current_func, b1)
    }
    TailCallDirect(label, args) =>
      self.set_term(
        bl,
        Tail(
          label._,
          args.map_option(
            fn(arg) {
              match self.ssa.locals[arg] {
                Some(I32 | I64) => Some(self.ensure_slot(arg))
                Some(F64) | None => None
              }
            },
          ),
          args.map_option(
            fn(arg) {
              match self.ssa.locals[arg] {
                Some(F64) => Some(self.ensure_fslot(arg))
                Some(I32 | I64) | None => None
              }
            },
          ),
        ),
      )
    TailCallClosure(closure, args) => {
      let addr = self.new_slot()
      self.push_inst(bl, Ld(addr, self.ensure_slot(closure), 0))
      self.set_term(
        bl,
        TailIndirect(
          addr,
          [self.ensure_slot(closure)] +
          args.map_option(
            fn(arg) {
              match self.ssa.locals[arg] {
                Some(I32 | I64) => Some(self.ensure_slot(arg))
                Some(F64) | None => None
              }
            },
          ),
          args.map_option(
            fn(arg) {
              match self.ssa.locals[arg] {
                Some(F64) => Some(self.ensure_fslot(arg))
                Some(I32 | I64) | None => None
              }
            },
          ),
        ),
      )
    }
    Return(n) =>
      match n {
        Some(n) =>
          match self.ssa.locals[n] {
            Some(I32 | I64) => self.set_term(bl, Ret(I64(self.ensure_slot(n))))
            Some(F64) => self.set_term(bl, Ret(F64(self.ensure_fslot(n))))
            None => self.set_term(bl, Ret(None))
          }
        None => self.set_term(bl, Ret(None))
      }
  }
}

fn reify_phi(
  self : VirtRvEnv,
  bid : @ssa.BlockId,
  phi : Array[@ssa.Phi]
) -> Unit {
  for phi0 in phi {
    let { var, source } = phi0
    for s in source {
      let (source_name, source_bid) = s
      if source_bid != bid {
        continue
      }
      let slot = self.ensure_slot(var)
      let source_slot = self.ensure_slot(source_name)
      self.push_inst(self.block_label_from_id(bid), Mv(slot, source_slot))
      break
    }
  }
}
