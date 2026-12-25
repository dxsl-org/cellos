-- LOCKED V4 specification for `hello-pkg::attenuate_rights_mask` (Spec-Guard, human-approved).
-- CellProof generates the theorem statement from these three definitions:
--   ∀ entry state s0, ∀ parent req, cellproofPre parent req = true →
--     runFrom liftedElfProg cellproofFuel {s0 with rdi := parent, rsi := req} = (true, cellproofPost parent req)
-- Keep in sync with `hello_pkg_v4.spec.toml` (`requires parent_mask > 0`); the Z3 witness for the
-- toml precondition must also satisfy `cellproofPre`, or verification fails as vacuous.

@[simp] def cellproofFuel : Nat := 12

@[simp] def cellproofPre (parent _req : BitVec 64) : Bool := parent != 0#64

@[simp] def cellproofPost (parent req : BitVec 64) : BitVec 64 :=
  if (req &&& ~~~parent) != 0#64 then 0#64 else req
