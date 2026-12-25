import CellProofX86.IsaSubset

namespace CellProofX86

/-!
System V AMD64 calling convention (`rdi, rsi, rdx, rcx, r8, r9` → `rax`).

Every `runSysV*` takes an arbitrary entry state `s0`: only the argument registers are fixed, so
a theorem `∀ s0 …, runSysV* prog fuel s0 … = …` holds whatever the caller left in the other
registers and flags. The abstract stack and memory slice start empty.
-/

@[simp] def entryState (s0 : MachineState) : MachineState :=
  { s0 with stack := [], memBase := 0#64, memSlice := [] }

@[simp] def initSysV1 (s0 : MachineState) (a0 : BitVec 64) : MachineState :=
  { entryState s0 with rdi := a0 }

@[simp] def initSysV2 (s0 : MachineState) (a0 a1 : BitVec 64) : MachineState :=
  { entryState s0 with rdi := a0, rsi := a1 }

@[simp] def initSysV3 (s0 : MachineState) (a0 a1 a2 : BitVec 64) : MachineState :=
  { entryState s0 with rdi := a0, rsi := a1, rdx := a2 }

@[simp] def initSysV6 (s0 : MachineState) (a0 a1 a2 a3 a4 a5 : BitVec 64) : MachineState :=
  { entryState s0 with rdi := a0, rsi := a1, rdx := a2, rcx := a3, r8 := a4, r9 := a5 }

@[simp] def runFrom (prog : List Instr) (fuel : Nat) (st : MachineState) : Bool × BitVec 64 :=
  stepProg prog st fuel 0 st

@[simp] def runSysV1 (prog : List Instr) (fuel : Nat) (s0 : MachineState) (a0 : BitVec 64) :
    Bool × BitVec 64 :=
  runFrom prog fuel (initSysV1 s0 a0)

@[simp] def runSysV2 (prog : List Instr) (fuel : Nat) (s0 : MachineState) (a0 a1 : BitVec 64) :
    Bool × BitVec 64 :=
  runFrom prog fuel (initSysV2 s0 a0 a1)

@[simp] def runSysV3 (prog : List Instr) (fuel : Nat) (s0 : MachineState)
    (a0 a1 a2 : BitVec 64) : Bool × BitVec 64 :=
  runFrom prog fuel (initSysV3 s0 a0 a1 a2)

@[simp] def runSysV6 (prog : List Instr) (fuel : Nat) (s0 : MachineState)
    (a0 a1 a2 a3 a4 a5 : BitVec 64) : Bool × BitVec 64 :=
  runFrom prog fuel (initSysV6 s0 a0 a1 a2 a3 a4 a5)

end CellProofX86
