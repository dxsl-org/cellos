/-
  CellProofX86.IsaSubset — Bit-precise Intel x86-64 user-mode instruction semantics in Lean 4.
  Models 64/32/8-bit GPR operations, RFLAGS (`CF, ZF, SF, OF`), `cmp`/`test`, `cmovcc`/`setcc`,
  `jcc`/`jmp`, `lea`, bounded call-frame `push`/`pop`/`ret`, and bounds-checked slice loads.
  Any unmodeled opcode, out-of-bounds memory access, or stack underflow/overflow fails closed
  to `(false, 0#64)`.

  Soundness rules (Tier-0 hardening, see `docs/cellproof/THREAT_MODEL.md`):
  * The entry state is universally quantified by `SysVAbi.runSysV*` — no register or flag is
    assumed to be zero.
  * `shl`/`shr` update RFLAGS as the Intel SDM defines; flags the SDM leaves undefined come
    from the opaque `undefinedFlag`, so no proof may depend on their value.
  * Only `push`/`pop` may change `rsp`; any other write to `rsp` fails closed. Together with an
    empty abstract stack at `ret`, this gives `rsp = entry.rsp` on return.
  * `ret` succeeds only if the System V callee-saved registers (`rbx, rbp, r12–r15`) hold their
    entry values.
-/

namespace CellProofX86

inductive Reg64 where
  | rax | rcx | rdx | rbx | rsp | rbp | rsi | rdi
  | r8  | r9  | r10 | r11 | r12 | r13 | r14 | r15
  deriving DecidableEq, Repr

inductive Width where
  | w8
  | w32
  | w64
  deriving DecidableEq, Repr

inductive Operand where
  | reg (r : Reg64)
  | imm (v : BitVec 64)
  deriving DecidableEq, Repr

inductive Cond where
  | e   | ne
  | b   | ae  | be  | a
  | l   | ge  | le  | g
  deriving DecidableEq, Repr

structure Flags where
  cf : Bool := false
  zf : Bool := false
  sf : Bool := false
  of : Bool := false
  deriving DecidableEq, Repr

/-- Opaque 64-bit initial `rsp` backed by a concrete witness: zero axioms (`#print axioms` clean)
    and never triggers `2^64` ground kernel reduction during `push`/`pop` arithmetic! -/
opaque initialRsp : BitVec 64 := 0x7fff0000#64

/-- Branch-free 64-bit mux avoiding dependent `Decidable` proof bloat inside `@ite`. -/
@[simp] def bvMux64 (c : Bool) (t f : BitVec 64) : BitVec 64 :=
  (((BitVec.ofBool c).signExtend 64) &&& t) ||| ((~~~((BitVec.ofBool c).signExtend 64)) &&& f)

structure MachineState where
  rax : BitVec 64 := 0#64
  rcx : BitVec 64 := 0#64
  rdx : BitVec 64 := 0#64
  rbx : BitVec 64 := 0#64
  rsp : BitVec 64 := initialRsp
  rbp : BitVec 64 := 0#64
  rsi : BitVec 64 := 0#64
  rdi : BitVec 64 := 0#64
  r8  : BitVec 64 := 0#64
  r9  : BitVec 64 := 0#64
  r10 : BitVec 64 := 0#64
  r11 : BitVec 64 := 0#64
  r12 : BitVec 64 := 0#64
  r13 : BitVec 64 := 0#64
  r14 : BitVec 64 := 0#64
  r15 : BitVec 64 := 0#64
  flags : Flags := {}
  stack : List (BitVec 64) := []
  memBase : BitVec 64 := 0#64
  memSlice : List (BitVec 8) := []
  deriving DecidableEq, Repr

@[simp] def MachineState.getReg (s : MachineState) : Reg64 → BitVec 64
  | .rax => s.rax | .rcx => s.rcx | .rdx => s.rdx | .rbx => s.rbx
  | .rsp => s.rsp | .rbp => s.rbp | .rsi => s.rsi | .rdi => s.rdi
  | .r8  => s.r8  | .r9  => s.r9  | .r10 => s.r10 | .r11 => s.r11
  | .r12 => s.r12 | .r13 => s.r13 | .r14 => s.r14 | .r15 => s.r15

/-- In x86-64, writing a 32-bit GPR zero-extends to 64 bits; 8-bit mask extracts low byte. -/
@[simp] def maskByWidth : Width → BitVec 64 → BitVec 64
  | .w64, v => v
  | .w32, v => (v.truncate 32).zeroExtend 64
  | .w8,  v => (v.truncate 8).zeroExtend 64

@[simp] def signBit : Width → BitVec 64 → Bool
  | .w64, v => v.msb
  | .w32, v => (v.truncate 32).msb
  | .w8,  v => (v.truncate 8).msb

/-- Single-pass register update (never nested inside another `{ ... with }` expression). -/
@[simp] def MachineState.setReg (s : MachineState) (w : Width) (r : Reg64) (raw : BitVec 64) : MachineState :=
  let v := maskByWidth w raw
  match r with
  | .rax => { s with rax := v } | .rcx => { s with rcx := v }
  | .rdx => { s with rdx := v } | .rbx => { s with rbx := v }
  | .rsp => { s with rsp := v } | .rbp => { s with rbp := v }
  | .rsi => { s with rsi := v } | .rdi => { s with rdi := v }
  | .r8  => { s with r8  := v } | .r9  => { s with r9  := v }
  | .r10 => { s with r10 := v } | .r11 => { s with r11 := v }
  | .r12 => { s with r12 := v } | .r13 => { s with r13 := v }
  | .r14 => { s with r14 := v } | .r15 => { s with r15 := v }

/-- Single-pass combined register + flags update avoiding O(16^k) record duplication! -/
@[simp] def MachineState.setRegFlags
    (s : MachineState) (w : Width) (r : Reg64) (raw : BitVec 64) (fl : Flags) : MachineState :=
  let v := maskByWidth w raw
  match r with
  | .rax => { s with rax := v, flags := fl } | .rcx => { s with rcx := v, flags := fl }
  | .rdx => { s with rdx := v, flags := fl } | .rbx => { s with rbx := v, flags := fl }
  | .rsp => { s with rsp := v, flags := fl } | .rbp => { s with rbp := v, flags := fl }
  | .rsi => { s with rsi := v, flags := fl } | .rdi => { s with rdi := v, flags := fl }
  | .r8  => { s with r8  := v, flags := fl } | .r9  => { s with r9  := v, flags := fl }
  | .r10 => { s with r10 := v, flags := fl } | .r11 => { s with r11 := v, flags := fl }
  | .r12 => { s with r12 := v, flags := fl } | .r13 => { s with r13 := v, flags := fl }
  | .r14 => { s with r14 := v, flags := fl } | .r15 => { s with r15 := v, flags := fl }

@[simp] def evalOp (s : MachineState) (w : Width) : Operand → BitVec 64
  | .reg r => maskByWidth w (s.getReg r)
  | .imm v => maskByWidth w v

@[simp] def evalCond (f : Flags) : Cond → Bool
  | .e  => f.zf
  | .ne => !f.zf
  | .b  => f.cf
  | .ae => !f.cf
  | .be => f.cf || f.zf
  | .a  => !f.cf && !f.zf
  | .l  => f.sf != f.of
  | .ge => f.sf == f.of
  | .le => f.zf || (f.sf != f.of)
  | .g  => !f.zf && (f.sf == f.of)

@[simp] def logicFlags (w : Width) (res : BitVec 64) : Flags :=
  let m := maskByWidth w res
  { cf := false, zf := (m == 0#64), sf := signBit w m, of := false }

@[simp] def subFlags : Width → BitVec 64 → BitVec 64 → BitVec 64 × Flags
  | .w64, a, b =>
    let res := a - b
    (res, { cf := BitVec.ult a b, zf := (res == 0#64), sf := res.msb, of := (a.msb != b.msb) && (res.msb != a.msb) })
  | .w32, a, b =>
    let a32 := a.truncate 32
    let b32 := b.truncate 32
    let res32 := a32 - b32
    (res32.zeroExtend 64, { cf := BitVec.ult a32 b32, zf := (res32 == 0#32), sf := res32.msb, of := (a32.msb != b32.msb) && (res32.msb != a32.msb) })
  | .w8, a, b =>
    let a8 := a.truncate 8
    let b8 := b.truncate 8
    let res8 := a8 - b8
    (res8.zeroExtend 64, { cf := BitVec.ult a8 b8, zf := (res8 == 0#8), sf := res8.msb, of := (a8.msb != b8.msb) && (res8.msb != a8.msb) })

@[simp] def addFlags : Width → BitVec 64 → BitVec 64 → BitVec 64 × Flags
  | .w64, a, b =>
    let res := a + b
    (res, { cf := BitVec.ult res a, zf := (res == 0#64), sf := res.msb, of := (a.msb == b.msb) && (res.msb != a.msb) })
  | .w32, a, b =>
    let a32 := a.truncate 32
    let b32 := b.truncate 32
    let res32 := a32 + b32
    (res32.zeroExtend 64, { cf := BitVec.ult res32 a32, zf := (res32 == 0#32), sf := res32.msb, of := (a32.msb == b32.msb) && (res32.msb != a32.msb) })
  | .w8, a, b =>
    let a8 := a.truncate 8
    let b8 := b.truncate 8
    let res8 := a8 + b8
    (res8.zeroExtend 64, { cf := BitVec.ult res8 a8, zf := (res8 == 0#8), sf := res8.msb, of := (a8.msb == b8.msb) && (res8.msb != a8.msb) })

/-- Flags that the Intel SDM leaves undefined (e.g. `OF` after a multi-bit shift). Opaque: a proof
    can learn nothing about its value, so every theorem holds for whatever the processor does,
    provided that is a function of the operation tag, operand and count. -/
opaque undefinedFlag : Nat → BitVec 64 → BitVec 64 → Bool

@[simp] def widthBits : Width → BitVec 64
  | .w64 => 64#64
  | .w32 => 32#64
  | .w8  => 8#64

/-- RFLAGS after `shl dst, shift` with `shift ≠ 0` (Intel SDM Vol. 2B, SAL/SAR/SHL/SHR). -/
@[simp] def shlFlags (w : Width) (v shift res : BitVec 64) : Flags :=
  let cf := ((v >>> (widthBits w - shift)) &&& 1#64) == 1#64
  { cf := cf
  , zf := (maskByWidth w res == 0#64)
  , sf := signBit w res
  , of := bif shift == 1#64 then (signBit w res != cf) else undefinedFlag 0 v shift }

/-- RFLAGS after `shr dst, shift` with `shift ≠ 0`. -/
@[simp] def shrFlags (w : Width) (v shift res : BitVec 64) : Flags :=
  { cf := ((v >>> (shift - 1#64)) &&& 1#64) == 1#64
  , zf := (maskByWidth w res == 0#64)
  , sf := signBit w res
  , of := bif shift == 1#64 then signBit w v else undefinedFlag 1 v shift }

@[simp] def isRsp : Reg64 → Bool
  | .rsp => true
  | _ => false

/-- System V AMD64: `rbx, rbp, r12–r15` must hold their entry values at `ret`. -/
@[simp] def calleeSavedPreserved (entry s : MachineState) : Bool :=
  s.rbx == entry.rbx && s.rbp == entry.rbp && s.r12 == entry.r12 &&
  s.r13 == entry.r13 && s.r14 == entry.r14 && s.r15 == entry.r15

@[simp] def fetchByte : List (BitVec 8) → Nat → Option (BitVec 8)
  | [], _ => none
  | b :: _, 0 => some b
  | _ :: bs, n + 1 => fetchByte bs n

inductive Instr where
  | nop
  | mov (w : Width) (dst : Reg64) (src : Operand)
  | movzx (dstW : Width) (srcW : Width) (dst : Reg64) (src : Reg64)
  | lea (w : Width) (dst : Reg64) (base : Reg64) (idxOpt : Option Reg64) (scale : BitVec 64) (disp : BitVec 64)
  | push (src : Reg64)
  | pop (dst : Reg64)
  | loadByteChecked (dst : Reg64) (idx : Nat)
  | not_ (w : Width) (dst : Reg64)
  | add (w : Width) (dst : Reg64) (src : Operand)
  | sub (w : Width) (dst : Reg64) (src : Operand)
  | and_ (w : Width) (dst : Reg64) (src : Operand)
  | or_ (w : Width) (dst : Reg64) (src : Operand)
  | xor_ (w : Width) (dst : Reg64) (src : Operand)
  | shl (w : Width) (dst : Reg64) (amt : BitVec 64)
  | shr (w : Width) (dst : Reg64) (amt : BitVec 64)
  | cmp (w : Width) (lhs : Reg64) (rhs : Operand)
  | test (w : Width) (lhs : Reg64) (rhs : Operand)
  | cmov (cc : Cond) (w : Width) (dst : Reg64) (src : Reg64)
  | setcc (cc : Cond) (dst : Reg64)
  | jcc (cc : Cond) (targetPc : Nat)
  | jmp (targetPc : Nat)
  | ret
  | unsupported (tag : Nat)
  deriving DecidableEq, Repr

@[simp] def fetchInstr : List Instr → Nat → Option Instr
  | [], _ => none
  | x :: _, 0 => some x
  | _ :: xs, n + 1 => fetchInstr xs n

/-- Instructions other than `push`/`pop` that would write `rsp`. They fail closed, because the
    model keeps the stack abstract and must not let `rsp` drift from it. -/
@[simp] def writesRsp : Instr → Bool
  | .mov _ d _ => isRsp d
  | .movzx _ _ d _ => isRsp d
  | .lea _ d _ _ _ _ => isRsp d
  | .pop d => isRsp d
  | .loadByteChecked d _ => isRsp d
  | .not_ _ d => isRsp d
  | .add _ d _ => isRsp d
  | .sub _ d _ => isRsp d
  | .and_ _ d _ => isRsp d
  | .or_ _ d _ => isRsp d
  | .xor_ _ d _ => isRsp d
  | .shl _ d _ => isRsp d
  | .shr _ d _ => isRsp d
  | .cmov _ _ d _ => isRsp d
  | .setcc _ d => isRsp d
  | _ => false

/-- Execute up to `fuel` steps starting at `pc`. Returns `(ok, rax)`; fails closed on
    trap/unsupported. `entry` is the state at the call, used to check the ABI at `ret`. -/
@[simp] def stepProg (prog : List Instr) (entry : MachineState) :
    Nat → Nat → MachineState → Bool × BitVec 64
  | 0, _, _ => (false, 0#64)
  | fuel + 1, pc, s =>
    match fetchInstr prog pc with
    | none => (false, 0#64)
    | some ins =>
      bif writesRsp ins then (false, 0#64) else
      match ins with
      | .nop => stepProg prog entry fuel (pc + 1) s
      | .mov w dst src =>
        stepProg prog entry fuel (pc + 1) (s.setReg w dst (evalOp s w src))
      | .movzx dstW srcW dst src =>
        stepProg prog entry fuel (pc + 1) (s.setReg dstW dst (maskByWidth srcW (s.getReg src)))
      | .lea w dst base idxOpt scale disp =>
        let idxVal := match idxOpt with | none => 0#64 | some ir => (s.getReg ir) * scale
        let addr := (s.getReg base) + idxVal + disp
        stepProg prog entry fuel (pc + 1) (s.setReg w dst addr)
      | .push src =>
        if s.stack.length < 8 then
          stepProg prog entry fuel (pc + 1)
            { s with rsp := s.rsp - 8#64, stack := (s.getReg src) :: s.stack }
        else
          (false, 0#64)
      | .pop dst =>
        match s.stack with
        | [] => (false, 0#64)
        | top :: rest =>
          let s1 := { s with rsp := s.rsp + 8#64, stack := rest }
          stepProg prog entry fuel (pc + 1) (s1.setReg .w64 dst top)
      | .loadByteChecked dst idx =>
        match fetchByte s.memSlice idx with
        | none => (false, 0#64)
        | some b => stepProg prog entry fuel (pc + 1) (s.setReg .w64 dst (b.zeroExtend 64))
      | .not_ w dst =>
        stepProg prog entry fuel (pc + 1) (s.setReg w dst (~~~(maskByWidth w (s.getReg dst))))
      | .add w dst src =>
        let p := addFlags w (evalOp s w (.reg dst)) (evalOp s w src)
        stepProg prog entry fuel (pc + 1) (s.setRegFlags w dst p.1 p.2)
      | .sub w dst src =>
        let p := subFlags w (evalOp s w (.reg dst)) (evalOp s w src)
        stepProg prog entry fuel (pc + 1) (s.setRegFlags w dst p.1 p.2)
      | .and_ w dst src =>
        let res := (evalOp s w (.reg dst)) &&& (evalOp s w src)
        stepProg prog entry fuel (pc + 1) (s.setRegFlags w dst res (logicFlags w res))
      | .or_ w dst src =>
        let res := (evalOp s w (.reg dst)) ||| (evalOp s w src)
        stepProg prog entry fuel (pc + 1) (s.setRegFlags w dst res (logicFlags w res))
      | .xor_ w dst src =>
        let res := (evalOp s w (.reg dst)) ^^^ (evalOp s w src)
        stepProg prog entry fuel (pc + 1) (s.setRegFlags w dst res (logicFlags w res))
      | .shl w dst amt =>
        match w with
        | .w8 => (false, 0#64)  -- 8-bit shift counts can exceed the width; not modelled
        | _ =>
          let v := evalOp s w (.reg dst)
          let shift := amt &&& (if w == .w64 then 63#64 else 31#64)
          let res := maskByWidth w (v <<< shift)
          bif shift == 0#64 then stepProg prog entry fuel (pc + 1) (s.setReg w dst res)
          else stepProg prog entry fuel (pc + 1) (s.setRegFlags w dst res (shlFlags w v shift res))
      | .shr w dst amt =>
        match w with
        | .w8 => (false, 0#64)
        | _ =>
          let v := evalOp s w (.reg dst)
          let shift := amt &&& (if w == .w64 then 63#64 else 31#64)
          let res := v >>> shift
          bif shift == 0#64 then stepProg prog entry fuel (pc + 1) (s.setReg w dst res)
          else stepProg prog entry fuel (pc + 1) (s.setRegFlags w dst res (shrFlags w v shift res))
      | .cmp w lhs rhs =>
        let p := subFlags w (evalOp s w (.reg lhs)) (evalOp s w rhs)
        stepProg prog entry fuel (pc + 1) { s with flags := p.2 }
      | .test w lhs rhs =>
        let res := (evalOp s w (.reg lhs)) &&& (evalOp s w rhs)
        stepProg prog entry fuel (pc + 1) { s with flags := logicFlags w res }
      | .cmov cc w dst src =>
        let chosen := bvMux64 (evalCond s.flags cc) (s.getReg src) (s.getReg dst)
        stepProg prog entry fuel (pc + 1) (s.setReg w dst chosen)
      | .setcc cc dst =>
        let low := (BitVec.ofBool (evalCond s.flags cc)).zeroExtend 64
        let kept := ((s.getReg dst) >>> 8#64) <<< 8#64
        stepProg prog entry fuel (pc + 1) (s.setReg .w64 dst (kept ||| low))
      | .jcc cc targetPc =>
        bif evalCond s.flags cc then
          stepProg prog entry fuel targetPc s
        else
          stepProg prog entry fuel (pc + 1) s
      | .jmp targetPc =>
        stepProg prog entry fuel targetPc s
      | .ret =>
        bif s.stack.isEmpty && calleeSavedPreserved entry s then (true, s.rax) else (false, 0#64)
      | .unsupported _ =>
        (false, 0#64)

end CellProofX86
