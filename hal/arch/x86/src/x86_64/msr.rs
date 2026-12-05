//! Model-specific register access for code added after the per-module
//! helpers (`cet.rs`, `svm.rs`, `syscall.rs`, `vmx.rs`), which keep their own.

/// What `RDTSCP` returns in ECX and `RDPID` in its register. Neither exits a
/// guest, so a vCPU's value must be in the register while it runs.
pub const IA32_TSC_AUX: u32 = 0xC000_0103;

/// Whether this CPU has [`IA32_TSC_AUX`]: it has `RDTSCP` or `RDPID`.
pub fn has_tsc_aux() -> bool {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let rdtscp = __cpuid(0x8000_0001).edx & (1 << 27) != 0;
    let rdpid = __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ecx & (1 << 22) != 0;
    rdtscp || rdpid
}

/// Read MSR `msr`.
///
/// # Safety
/// Ring 0 only, and `msr` must exist on this CPU (otherwise `#GP`).
#[inline]
pub unsafe fn read(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: the caller guarantees ring 0 and an implemented MSR.
    unsafe {
        core::arch::asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi,
            options(nomem, nostack, preserves_flags));
    }
    (hi as u64) << 32 | lo as u64
}

/// Write `value` to MSR `msr`.
///
/// # Safety
/// Ring 0 only; `msr` must exist and accept `value` (otherwise `#GP`), and the
/// write's side effect must be valid for the caller's state.
#[inline]
pub unsafe fn write(msr: u32, value: u64) {
    // SAFETY: the caller guarantees ring 0, an implemented MSR and a valid value.
    unsafe {
        core::arch::asm!("wrmsr", in("ecx") msr, in("eax") value as u32,
            in("edx") (value >> 32) as u32, options(nostack, preserves_flags));
    }
}
