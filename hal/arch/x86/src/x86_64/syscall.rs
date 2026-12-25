//! x86_64 SYSCALL/SYSRET MSR configuration and dispatch.
//!
//! ## Syscall ABI translation
//!
//! x86_64 syscall ABI: RAX=number, args in RDI/RSI/RDX/R10/R8/R9.
//! Hardware saves: RCX=user RIP, R11=user RFLAGS, then clears the FMASK bits
//! (IF, TF, DF, AC, NT, IOPL) so Rust never runs with a caller's DF or AC.
//!
//! The kernel dispatcher `ViCell_syscall_dispatch` uses the RISC-V index
//! convention (regs[17]=number, regs[10]=a0, …).  `syscall_entry` translates:
//!
//! | x86_64 reg | ViTrapFrame slot | Offset | Role                  |
//! |------------|-----------------|--------|-----------------------|
//! | RAX        | regs[17]        | +136   | syscall number        |
//! | RDI        | regs[10]        | +80    | arg0 / return value   |
//! | RSI        | regs[11]        | +88    | arg1                  |
//! | RDX        | regs[12]        | +96    | arg2                  |
//! | R10        | regs[13]        | +104   | arg3 (SYSCALL ABI)    |
//! | R8         | regs[14]        | +112   | arg4                  |
//! | R9         | regs[15]        | +120   | arg5                  |
//! | RSP (user) | regs[2]         | +16    | user stack pointer    |
//! | RCX        | sepc            | +264   | return RIP            |
//! | R11        | sstatus         | +256   | saved RFLAGS          |
//! | RBX        | regs[3]         | +24    | callee-saved          |
//! | RBP        | regs[4]         | +32    | callee-saved          |
//! | R12        | regs[18]        | +144   | callee-saved (scratch)|
//! | R13        | regs[19]        | +152   | callee-saved (scratch)|
//! | R14        | regs[20]        | +160   | callee-saved (scratch)|
//! | R15        | regs[21]        | +168   | callee-saved (scratch)|
//!
//! Note: regs[10..15] hold syscall args in this path, NOT the x86-specific
//! register assignment from the exception-path doc in trap.rs (which is only
//! authoritative for `__trap_exit` context restoration, not for SYSCALL entry).
use core::arch::asm;
use core::arch::global_asm;
use hal_arch_trait::ViCell_syscall_dispatch;

const IA32_EFER: u32 = 0xC000_0080;
const IA32_STAR: u32 = 0xC000_0081;
const IA32_LSTAR: u32 = 0xC000_0082;
const IA32_FMASK: u32 = 0xC000_0084;
/// RFLAGS bits cleared on SYSCALL: TF(8) IF(9) DF(10) IOPL(12-13) NT(14) AC(18).
/// DF=0 is a Rust ABI requirement; AC=0 keeps a caller from opening an SMAP
/// window for the kernel. SYSRET restores the caller's flags from R11.
pub const SYSCALL_FMASK: u64 = (1 << 8) | (1 << 9) | (1 << 10) | (3 << 12) | (1 << 14) | (1 << 18);
const IA32_GSBASE: u32 = 0xC000_0101;
const IA32_KERNEL_GSBASE: u32 = 0xC000_0102; // Swapped into GS_BASE by swapgs

/// Per-CPU storage addressed through GS while the CPU is in kernel state.
///
/// Layout (offsets are load-bearing — referenced directly in asm):
///   gs:0  = kernel RSP (loaded on syscall entry)
///   gs:8  = scratch (user RSP saved here during syscall)
///   gs:16 = PKU value for the selected task (loaded on every Ring-3 return)
///   gs:20 = 1 while this CPU's IA32_U_CET is non-zero (CPL3 IBT armed), else 0
///   gs:24 = user CR3 saved on IDT entry from user mode (Tier 2 domain isolation)
///
/// Kernel GS selects the current CPU's stable record; SWAPGS selects user GS=0.
///
/// Logical CPUs the HAL has per-CPU state for: this GS record, a GDT/TSS
/// (`gdt.rs`) and an IST stack set (`ist.rs`). The kernel's x86_64
/// `task::smp::MAX_HARTS` is defined from it. 64 keeps every `u64` hart mask
/// exact (plan 261103-2218 H-S2-5); how many CPUs actually come online is the
/// kernel's bring-up decision, not this bound.
pub const MAX_CPUS: usize = 64;
#[repr(C, align(64))]
struct CpuLocal {
    kernel_rsp: u64,    // offset 0  — gs:0
    user_rsp: u64,      // offset 8  — gs:8
    pku_value: u32,     // offset 16 — gs:16 (restored to PKRU on ring-3 re-entry)
    user_cet_live: u32, // offset 20 — gs:20 (1 while IA32_U_CET is non-zero; see cet.rs)
    user_cr3: u64,      // offset 24 — gs:24 (user CR3 saved on IDT user entry; 0 if SAS)
    logical_id: usize,  // offset 32 — gs:32
}
impl CpuLocal {
    const EMPTY: Self = Self {
        kernel_rsp: 0,
        user_rsp: 0,
        pku_value: 0,
        user_cet_live: 0,
        user_cr3: 0,
        logical_id: 0,
    };
}
static mut CPU_LOCALS: [CpuLocal; MAX_CPUS] = [CpuLocal::EMPTY; MAX_CPUS];

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(offset_of!(CpuLocal, kernel_rsp) == 0);
    assert!(offset_of!(CpuLocal, user_rsp) == 8);
    assert!(offset_of!(CpuLocal, pku_value) == 16);
    assert!(offset_of!(CpuLocal, user_cet_live) == 20);
    assert!(offset_of!(CpuLocal, user_cr3) == 24);
    assert!(offset_of!(CpuLocal, logical_id) == 32);
    assert!(size_of::<CpuLocal>() == 64);
};

/// Install the kernel/user GS pair before any CPU-current access.
///
/// # Safety
/// Called once on this logical CPU with interrupts disabled, in kernel mode.
/// No other CPU may use this record.
pub unsafe fn install_cpu(logical: usize) {
    assert!(logical < MAX_CPUS);
    let local = core::ptr::addr_of_mut!(CPU_LOCALS)
        .cast::<CpuLocal>()
        .add(logical);
    core::ptr::write(
        local,
        CpuLocal {
            logical_id: logical,
            ..CpuLocal::EMPTY
        },
    );
    wrmsr(IA32_GSBASE, local as u64);
    wrmsr(IA32_KERNEL_GSBASE, 0);
}

/// Kernel-only logical CPU identity; requires installed kernel GS state.
#[inline(always)]
pub fn current_cpu_id() -> usize {
    let logical: usize;
    unsafe {
        asm!("mov {}, gs:[32]", out(reg) logical, options(nostack, readonly, preserves_flags))
    };
    logical
}
/// Read the current CPU's user-CR3 scratch from gs:24.
#[inline(always)]
pub fn current_user_cr3() -> usize {
    let cr3: usize;
    unsafe { asm!("mov {}, gs:[24]", out(reg) cr3, options(nostack, readonly, preserves_flags)) };
    cr3
}

/// Set the current CPU's user-CR3 scratch in gs:24.
#[inline(always)]
pub fn set_user_cr3(cr3: u64) {
    unsafe { asm!("mov gs:[24], {}", in(reg) cr3, options(nostack, preserves_flags)) };
}

#[cfg(feature = "x86-idt-cpl3-test")]
pub(crate) fn cpu_local_addr_for_test() -> u64 {
    core::ptr::addr_of!(CPU_LOCALS).cast::<CpuLocal>() as u64
}

const _: hal_arch_trait::SyscallDispatch = ViCell_syscall_dispatch;

fn rdmsr(msr: u32) -> u64 {
    let lo: u32;
    let hi: u32;
    // SAFETY: rdmsr from Ring 0 does not affect memory safety.
    unsafe {
        asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem,nostack));
    }
    (hi as u64) << 32 | lo as u64
}
fn wrmsr(msr: u32, val: u64) {
    let lo = val as u32;
    let hi = (val >> 32) as u32;
    // SAFETY: wrmsr to a valid MSR from Ring 0 does not affect memory safety.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") lo, in("edx") hi, options(nomem,nostack));
    }
}

/// Initialise this CPU's SYSCALL/SYSRET MSRs after `install_cpu`.
pub fn init() {
    wrmsr(IA32_EFER, rdmsr(IA32_EFER) | 1); // SCE=1
                                            // STAR[47:32] = kernel CS (syscall: CS=0x08, SS=0x10).
                                            // STAR[63:48] = user_CS_base for sysretq: CS = (base+16)|3, SS = (base+8)|3.
                                            // Our GDT: uCS=0x20 (GDT[4]), uDS=0x18 (GDT[3]).
                                            // To get sysretq CS=0x23, SS=0x1B: base = 0x20-16 = 0x10.
                                            // NOTE: using 0x0020 here gives CS=0x0033 (TSS high!), breaking iretq from ISR.
    wrmsr(IA32_STAR, (0x0010_u64 << 48) | (0x0008_u64 << 32));
    extern "C" {
        fn syscall_entry();
    }
    wrmsr(IA32_LSTAR, syscall_entry as *const () as u64);
    wrmsr(IA32_FMASK, SYSCALL_FMASK);
}

/// Update the current CPU's syscall-entry stack while kernel GS is active.
pub fn set_kernel_stack(sp: u64) {
    unsafe { asm!("mov gs:[0], {}", in(reg) sp, options(nostack, preserves_flags)) };
}

/// Update the PKU value for the current task.
///
/// Called by the scheduler alongside `set_kernel_stack` before every ring-3 re-entry.
/// The value is loaded from `gs:16` into PKRU by the asm exit paths in `syscall_entry`
/// (sysretq path) and `__trap_exit` (iretq path).
///
/// Writes only the current CPU's record in kernel GS state.
pub fn set_task_pku(val: u32) {
    unsafe { asm!("mov gs:[16], {val:e}", val = in(reg) val, options(nostack, preserves_flags)) };
}

/// Whether this CPU's `IA32_U_CET` currently holds a non-zero (CET-enabled)
/// value, as last recorded by [`set_user_cet_live`].
///
/// A plain per-CPU word rather than an `rdmsr`: the scheduler asks on every
/// switch, and a task switch between two non-CET tasks must cost no MSR access.
#[inline(always)]
pub fn user_cet_live() -> bool {
    let live: u32;
    unsafe {
        asm!("mov {live:e}, gs:[20]", live = out(reg) live, options(nostack, readonly, preserves_flags))
    };
    live != 0
}

/// Record whether this CPU's `IA32_U_CET` is non-zero. Only `cet.rs` calls
/// this, immediately after its own `wrmsr`, so the word never disagrees with
/// the MSR while the scheduler can observe it.
#[inline(always)]
pub fn set_user_cet_live(live: bool) {
    let val = u32::from(live);
    unsafe { asm!("mov gs:[20], {val:e}", val = in(reg) val, options(nostack, preserves_flags)) };
}

// The syscall_entry stub is written in AT&T syntax. Rust's global_asm!
// defaults to Intel syntax on every target, so we MUST pass
// options(att_syntax) or the `%reg` / src,dst operand order fails to parse.
//
// On SYSCALL entry (hardware invariants):
//   RCX = user RIP (return address)
//   R11 = user RFLAGS (saved by CPU; IF/TF/DF/AC/NT/IOPL cleared via FMASK)
//   RSP = still user RSP
//   CS  = kernel CS from STAR[47:32]
//   GS_BASE = user GS (currently 0), KERNEL_GS_BASE = &CPU_LOCAL
//   PKRU = selected task value; hardware changes neither GS nor PKRU
// Software immediately SWAPGS, saves every user field, then changes PKRU to 0.
//
// Frame layout on kernel stack (288 bytes total, 16-byte aligned):
//   RSP+0   … RSP+255  = regs[0..31]   (256 bytes, 32 × 8)
//   RSP+256 = sstatus  (saved RFLAGS = R11)
//   RSP+264 = sepc     (return RIP = RCX)
//   RSP+272 = stval    (0, unused in syscall path)
//   RSP+280 = scause   (0, unused in syscall path)
//
// Argument mapping into ViTrapFrame (RISC-V a-register convention):
//   regs[10]  +80  ← RDI  (arg0 / return-value slot)
//   regs[11]  +88  ← RSI  (arg1)
//   regs[12]  +96  ← RDX  (arg2)
//   regs[13] +104  ← R10  (arg3)
//   regs[14] +112  ← R8   (arg4)
//   regs[15] +120  ← R9   (arg5)
//   regs[17] +136  ← RAX  (syscall number)
//   regs[2]  +16   ← user RSP (from %gs:8)
//   regs[3]  +24   ← RBX  (callee-saved: preserve across dispatch)
//   regs[4]  +32   ← RBP  (callee-saved: preserve across dispatch)
//   regs[6]  +48   ← RDI  (second copy: regs[10] is overwritten by the return
//                          value, exit restores original RDI from here)
//   regs[18] +144  ← R12  (callee-saved: scratch slots regs[18..21])
//   regs[19] +152  ← R13
//   regs[20] +160  ← R14
//   regs[21] +168  ← R15
//   sstatus  +256  ← R11  (RFLAGS)
//   sepc     +264  ← RCX  (return RIP)
//   stval    +272  = 0
//   scause   +280  = 0
//
// After dispatch: RAX ← frame.regs[10] (return value); RCX/R11 ← sepc/sstatus;
// RDI/RSI/RDX/R10/R8/R9 ← original argument values (preserve-all contract —
// user code may cache live values, even the next syscall number, in any of
// them; only RAX/RCX/R11 are clobbered, matching the ostd stub's asm! decl).
global_asm!(
    r#"
    .section .text
    .global syscall_entry
    .balign 16
syscall_entry:
    # CET-IBT landing pad: SYSCALL is a hardware-directed branch so technically
    # ENDBR64 is not required by the CPU here, but having it keeps this address
    # valid for any static-analysis tool or future IBT audit of the syscall path.
    # Encoding: F3 0F 1E FA (NOP on non-CET CPUs).
    .byte 0xF3, 0x0F, 0x1E, 0xFA
    swapgs
    # Save every user register before WRPKRU clobbers EAX/ECX/EDX.
    # Save user RSP into per-CPU scratch; load kernel RSP.
    movq %rsp, %gs:8
    movq %gs:0, %rsp

    # Allocate 288-byte ViTrapFrame on the kernel stack.
    # 288 % 16 == 0, so RSP is still 16-byte aligned here.
    subq $288, %rsp

    # --- Zero out the slots we do not explicitly write ---
    # regs[0]  (+0): always 0 (mirrors x0 on RISC-V)
    movq $0,   0(%rsp)
    # regs[1]  (+8):  unused in syscall path
    movq $0,   8(%rsp)
    # regs[5]  (+40):  RSI physical slot — unused (RSI→regs[11] for dispatch)
    movq $0,  40(%rsp)
    # regs[6]  (+48):  original RDI — regs[10] is overwritten by the return
    # value, so the exit path restores RDI from here (preserve-all contract:
    # the ostd stub declares rdi/rsi/rdx/r10 as `in` and never mentions r8/r9,
    # so the compiler assumes every register except rax/rcx/r11 survives).
    movq %rdi, 48(%rsp)
    # regs[7]  (+56):  R8 physical slot — unused (R8→regs[14] for dispatch)
    movq $0,  56(%rsp)
    # regs[8]  (+64):  R9 physical slot — unused (R9→regs[15] for dispatch)
    movq $0,  64(%rsp)
    # regs[9]  (+72):  R10 physical slot — unused (R10→regs[13] for dispatch)
    movq $0,  72(%rsp)
    # regs[16] (+128): unused
    movq $0, 128(%rsp)
    # regs[22..26] (+176..+208): unused scratch
    movq $0, 176(%rsp)
    movq $0, 184(%rsp)
    movq $0, 192(%rsp)
    movq $0, 200(%rsp)
    movq $0, 208(%rsp)
    # regs[27..31] (+216..+248): __trap_exit iretq scratch, 0 for syscall path
    movq $0, 216(%rsp)
    movq $0, 224(%rsp)
    movq $0, 232(%rsp)
    movq $0, 240(%rsp)
    movq $0, 248(%rsp)
    # stval (+272) = 0; scause (+280) = saved user CR3 (filled below after regs saved)
    movq $0, 272(%rsp)
    movq $0, 280(%rsp)

    # --- Save syscall arguments into RISC-V a-register slots ---
    movq %rdi,  80(%rsp)    # regs[10] = arg0
    movq %rsi,  88(%rsp)    # regs[11] = arg1
    movq %rdx,  96(%rsp)    # regs[12] = arg2
    movq %r10, 104(%rsp)    # regs[13] = arg3 (R10 not RCX per x86 SYSCALL ABI)
    movq %r8,  112(%rsp)    # regs[14] = arg4
    movq %r9,  120(%rsp)    # regs[15] = arg5
    movq %rax, 136(%rsp)    # regs[17] = syscall number

    # --- Save user RSP (was stashed in %gs:8 above) ---
    movq %gs:8, %rax
    movq %rax,  16(%rsp)    # regs[2] = user RSP

    # --- Save callee-saved registers (needed if scheduler preempts) ---
    movq %rbx,  24(%rsp)    # regs[3]
    movq %rbp,  32(%rsp)    # regs[4]
    movq %r12, 144(%rsp)    # regs[18] (spare area)
    movq %r13, 152(%rsp)    # regs[19]
    movq %r14, 160(%rsp)    # regs[20]
    movq %r15, 168(%rsp)    # regs[21]

    # --- Save SYSCALL-hardwired return state ---
    movq %r11, 256(%rsp)    # sstatus = saved RFLAGS (R11 by hardware)
    movq %rcx, 264(%rsp)    # sepc    = return RIP   (RCX by hardware)
    # PKU: enter the kernel domain only after RAX/RCX/RDX and every other
    # user-visible field have been captured in the frame.
    cmpb $0, ViCell_pku_active(%rip)
    je .Lpku_entry_skip
    xorl %eax, %eax
    xorl %ecx, %ecx
    xorl %edx, %edx
    wrpkru
.Lpku_entry_skip:
    # CR3 switch: save user CR3, switch to kernel root.
    # %rax and %rcx are scratch here (already committed to frame above).
    movq %cr3, %rax
    movq %rax, 280(%rsp)
    movq %rax, %gs:24
    movq VI_KERNEL_CR3(%rip), %rcx
    testq %rcx, %rcx
    jz .Lkernel_cr3_entry_skip
    cmpq %rax, %rcx
    je .Lkernel_cr3_entry_skip
    movq %rcx, %cr3
.Lkernel_cr3_entry_skip:

    # Save all floating-point control/data state before any Rust activation.
    # R12/R13 user values have already been saved in the trap frame.
    movq %rsp, %r12
    subq $528, %rsp
    fxsave64 (%rsp)
    fninit
    movl $0x1f80,512(%rsp)
    ldmxcsr 512(%rsp)
    movq %rsp, %r13
    movq %r12, %rdi
    call ViCell_syscall_dispatch
    call vi_park_if_stopped_from_user
    cli
    fxrstor64 (%r13)
    movq %r12, %rsp

    # Validate the SYSRET destination while kernel PKRU=0. RDI is scratch until
    # the frame restores it below.
    movq 264(%rsp), %rcx
    movq %rcx, %rdi
    sarq $47, %rdi
    jnz 1f

    # A blocked syscall resumes through yield_cpu with IF set. From this point
    # through SYSRET there is no interruptible user-PKRU or user-GS window.
    cli
    cmpb $0, ViCell_pku_active(%rip)
    je .Lpku_exit_skip
    movl %gs:16, %eax
    xorl %ecx, %ecx
    xorl %edx, %edx
    wrpkru
.Lpku_exit_skip:
    # Restore user CR3 if different from kernel CR3
    movq %gs:24, %rax
    testq %rax, %rax
    jz .Luser_cr3_exit_skip
    movq %cr3, %rcx
    cmpq %rax, %rcx
    je .Luser_cr3_exit_skip
    movq %rax, %cr3
.Luser_cr3_exit_skip:
    # Restore all user-visible registers only after WRPKRU's clobbers.
    movq 144(%rsp), %r12
    movq 152(%rsp), %r13
    movq 160(%rsp), %r14
    movq 168(%rsp), %r15
    movq 24(%rsp), %rbx
    movq 32(%rsp), %rbp
    movq 80(%rsp), %rax
    movq 264(%rsp), %rcx
    movq 256(%rsp), %r11
    movq 88(%rsp), %rsi
    movq 96(%rsp), %rdx
    movq 104(%rsp), %r10
    movq 112(%rsp), %r8
    movq 120(%rsp), %r9
    movq 48(%rsp), %rdi

    # Switch to user RSP saved at entry (frame.regs[2], +16). Reading %gs:8
    # instead would be wrong when this task blocked via yield_cpu(): another
    # task's syscall overwrites CPU_LOCAL.user_rsp. This is the LAST frame
    # access — the kernel frame is unreachable after this instruction.
    movq  16(%rsp), %rsp
    swapgs
    sysretq
1:  # Non-canonical RCX: trap — caller has a bug or is malicious.
    ud2
"#,
    options(att_syntax)
);
