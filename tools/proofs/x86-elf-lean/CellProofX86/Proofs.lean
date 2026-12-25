import Std.Tactic.BVDecide
import CellProofX86.SysVAbi

namespace CellProofX86

/-- Rewrites spec-side `if P then t else f` over `BitVec 64` to branch-free `bvMux64` for `bv_decide`. -/
@[simp] theorem ite_bv64_eq_mux (P : Prop) [Decidable P] (t f : BitVec 64) :
    (if P then t else f) = bvMux64 (decide P) t f := by
  by_cases h : P <;> simp [h, bvMux64] <;> bv_decide

@[simp] theorem cond_prod_bv64 (c : Bool) (t f : BitVec 64) :
    (bif c then (true, t) else (true, f)) = (true, bvMux64 c t f) := by
  cases c <;> simp [bvMux64] <;> bv_decide

/-- Fail-closed theorem: an unmodeled instruction returns `(false, 0#64)`, never `(true, _)`. -/
theorem unsupported_fails_closed (s0 : MachineState) (tag : Nat) (a0 a1 : BitVec 64) :
    (runSysV2 [.unsupported tag, .ret] 4 s0 a0 a1).1 = false := by
  simp

/-- Fail-closed theorem: out-of-bounds memory slice access returns `(false, 0#64)`. -/
theorem out_of_bounds_load_fails_closed (s0 : MachineState) (a0 : BitVec 64) :
    (runSysV1 [.loadByteChecked .rax 0, .ret] 4 s0 a0).1 = false := by
  simp

/-- Fail-closed theorem: a direct write to `rsp` (other than `push`/`pop`) is rejected. -/
theorem rsp_write_fails_closed (s0 : MachineState) (a0 a1 : BitVec 64) :
    (runSysV2 [.sub .w64 .rsp (.imm 8#64), .ret] 4 s0 a0 a1).1 = false := by
  simp

/-- ABI theorem: clobbering a callee-saved register makes `ret` fail. -/
theorem callee_saved_clobber_fails (s0 : MachineState) (a0 a1 : BitVec 64)
    (h : s0.rbx ≠ 7#64) :
    (runSysV2 [.mov .w64 .rbx (.imm 7#64), .ret] 4 s0 a0 a1).1 = false := by
  simp [Ne.symm h]

/-- ABI theorem: a balanced `push`/`pop` of a callee-saved register is accepted. -/
theorem callee_saved_spill_ok (s0 : MachineState) (a0 a1 : BitVec 64) :
    runSysV2 [.push .rbx, .mov .w64 .rbx (.reg .rdi), .mov .w64 .rax (.reg .rbx), .pop .rbx, .ret]
      8 s0 a0 a1 = (true, a0) := by
  simp

@[simp] def attenuateMaskProg : List Instr :=
  [ .not_ .w64 .rdi
  , .xor_ .w32 .rax (.reg .rax)
  , .test .w64 .rsi (.reg .rdi)
  , .cmov .e .w64 .rax .rsi
  , .ret
  ]

theorem attenuate_mask_x86_v4_correct (s0 : MachineState) (parent req : BitVec 64) :
    runSysV2 attenuateMaskProg 8 s0 parent req =
      (true, if (req &&& ~~~parent) != 0#64 then 0#64 else req) := by
  simp
  bv_decide

@[simp] def clampQuotaProg : List Instr :=
  [ .push .rbp
  , .mov .w64 .rbp (.reg .rsp)
  , .mov .w64 .rax (.reg .rsi)
  , .cmp .w64 .rdi (.reg .rsi)
  , .cmov .b .w64 .rax .rdi
  , .pop .rbp
  , .ret
  ]

theorem clamp_quota_x86_v4_correct (s0 : MachineState) (req lim : BitVec 64) :
    runSysV2 clampQuotaProg 10 s0 req lim =
      (true, if req > lim then lim else req) := by
  simp
  bv_decide

/-- `shr` sets `ZF` from its result (the hole a stale-flags model would hide). -/
theorem shr_sets_zf (s0 : MachineState) (a b : BitVec 64) :
    runSysV2 [ .xor_ .w32 .rax (.reg .rax), .cmp .w64 .rsi (.reg .rsi), .shr .w64 .rdi 1#64
             , .cmov .e .w64 .rax .rsi, .ret ] 8 s0 a b =
      (true, if (a >>> 1#64) == 0#64 then b else 0#64) := by
  simp
  bv_decide

end CellProofX86
