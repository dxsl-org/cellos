import Std.Tactic.BVDecide

namespace CellProofManual

def safe_scale_model (units : BitVec 32) (factor : BitVec 32) : BitVec 32 :=
  if units > 4096#32 || factor > 4096#32 then
    0#32
  else
    units * factor

theorem safe_scale_no_overflow (units : BitVec 32) (factor : BitVec 32) :
    safe_scale_model units factor <= 16777216#32 := by
  unfold safe_scale_model
  split
  · bv_decide
  · bv_decide

end CellProofManual
