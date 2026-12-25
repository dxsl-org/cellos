import Std.Tactic.BVDecide

namespace CellProofZig

def ring_next_slot (slot : BitVec 64) (mask : BitVec 64) : BitVec 64 :=
  if mask == 0#64 then 0#64 else (slot + 1#64) &&& mask

theorem ring_next_slot_bounded (slot : BitVec 64) (mask : BitVec 64) :
    ring_next_slot slot mask <= mask := by
  unfold ring_next_slot
  split
  · bv_decide
  · bv_decide

end CellProofZig
