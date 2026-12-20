//! Per-cell completion queue: the kernel-owned place an asynchronous result lands.
//!
//! The queue is heap memory the kernel allocates and holds through the task
//! record. It is deliberately **not** a grant: a grant can be unregistered or
//! freed by the cell that owns it, and a queue that can vanish under an
//! in-flight operation turns every completion into a write to whatever was
//! handed the frame next. Because the queue is kernel-owned, appending needs no
//! address resolution and no allocator, which is what lets the append path hold
//! one leaf lock and nothing else.
//!
//! Two rules make a completion infallible:
//!
//! - **A slot is reserved when the operation is submitted**, from the submitting
//!   context, where a refusal is an ordinary error the caller can act on. By the
//!   time anything is in flight its landing place already exists.
//! - **Appending never allocates and never grows the queue.** The drainable ring
//!   holds slot indexes and is exactly as long as the slot array, so it cannot
//!   overflow: a slot contributes at most one entry between reservation and
//!   release.
//!
//! Waking the task that is waiting is a *separate*, deferred step. An append may
//! run in interrupt context, and making a task runnable needs the scheduler lock,
//! which must never be taken from there. So an append only raises a flag; the
//! flag is turned into a scheduler wake by [`deliver_pending_wakes`], called from
//! `yield_cpu` after `SCHEDULER` is free — the same deferral the grant reap uses
//! for work that cannot run under the sweep's locks.
//!
//! Lock order: this module's leaf lock is taken alone. It is never held across a
//! call that takes `SCHEDULER`, `FRAME_ALLOCATOR` or `KERNEL_ROOT`, and none of
//! those is held when it is taken.

use super::tcb::TaskState;
use crate::sched::scheduler::Scheduler;
use crate::sync::Spinlock;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use types::CellId;

/// Operations one cell may have outstanding at once.
///
/// The cap is the backpressure: a cell that submits without draining is refused
/// at submission rather than served, so the failure is visible, attributable and
/// confined to the cell that caused it.
pub const QUEUE_CAPACITY: usize = 32;
/// Maximum number of concurrent registered waiters per cell completion queue.
pub const MAX_WAITERS: usize = 32;

/// Names one submission within the cell that reserved it.
///
/// A slot — not a task id — is the identifier a completion carries. Task ids are
/// reused, do not survive a restart, and cannot tell two operations of one task
/// apart. A slot is meaningful only inside the cell that owns the queue and dies
/// with it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SlotId(u16);

impl SlotId {
    /// Position of this slot in its queue. Always `< QUEUE_CAPACITY`.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A finished operation, ready to be handed to whoever was waiting.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Completion {
    pub slot: SlotId,
    /// One public source bit from `abi::completion::source`, or zero for
    /// kernel-only queue self-tests that do not model a public producer.
    pub source: u32,
    /// Operation result. Negative values are reserved for errors; the exact
    /// encoding belongs with the first operation migrated onto the queue, not
    /// here, so nothing is frozen before a real caller exists.
    pub result: isize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// No submission owns this index.
    Free,
    /// A submission owns this index; its result has not arrived.
    Reserved,
    /// The result arrived and has not been drained.
    Done { source: u32, result: isize },
}

struct Ring {
    slots: [Slot; QUEUE_CAPACITY],
    /// Indexes of slots holding an undrained result, oldest first.
    drainable: [u16; QUEUE_CAPACITY],
    head: usize,
    len: usize,
    #[cfg(feature = "p01-trace")]
    p01_obligations: [Option<crate::p01_resources::Obligation>; QUEUE_CAPACITY],
}

/// Raised by any append, cleared by [`deliver_pending_wakes`]. A single relaxed
/// load keeps the common tick — no completions anywhere — at one atomic read.
static WAKES_PENDING: AtomicBool = AtomicBool::new(false);

/// The landing ground for one cell's completions.
///
/// Shared by every thread of the cell through `Arc`, so the last reference to
/// disappear frees it. A completion source that still holds a reference keeps
/// the queue alive past the cell's death: the append then lands in a queue
/// nobody drains, which leaks a bounded allocation rather than corrupting
/// whatever took the memory next.
pub struct CompletionQueue {
    cell: CellId,
    ring: Spinlock<Ring>,
    /// Task to make runnable when a completion arrives; 0 means nobody is
    /// waiting. See [`CompletionQueue::register_waiter`] for the contract.
    /// Registered waiters in this Cell.
    waiters: Spinlock<Vec<usize>>,
    /// Task to make runnable when a completion arrives; 0 means nobody is
    /// waiting. Kept for atomic single-waiter fast path.
    waiter: AtomicUsize,
    wake_requested: AtomicBool,
    #[cfg(feature = "p01-trace")]
    p01_tid: AtomicUsize,
    /// [`QUEUE_BYTES`] charged to the owning Cell incarnation; the storage
    /// itself is kernel memory, so the charge is refunded exactly when the
    /// queue is freed.
    _charge: crate::memory::cell_quota::Reservation,
}

/// Heap bytes one queue occupies: its `Arc` block (two counts and the queue)
/// and the pre-sized waiter table.
const QUEUE_BYTES: usize = 2 * core::mem::size_of::<AtomicUsize>()
    + core::mem::size_of::<CompletionQueue>()
    + MAX_WAITERS * core::mem::size_of::<usize>();

impl CompletionQueue {
    /// Capacity of the pre-sized waiter table (test observation only).
    #[cfg(test)]
    pub(crate) fn waiter_capacity(&self) -> usize {
        self.waiters.lock().capacity()
    }

    /// A queue whose waiter table already holds [`MAX_WAITERS`] entries, so
    /// [`register_waiter`](Self::register_waiter) never allocates on the wait
    /// path, holding `charge` for its bytes. `None` when the table cannot be
    /// reserved.
    fn new(cell: CellId, charge: crate::memory::cell_quota::Reservation) -> Option<Self> {
        let mut waiters = Vec::new();
        waiters.try_reserve_exact(MAX_WAITERS).ok()?;
        Some(Self {
            cell,
            ring: Spinlock::new(Ring {
                slots: [Slot::Free; QUEUE_CAPACITY],
                drainable: [0; QUEUE_CAPACITY],
                head: 0,
                len: 0,
                #[cfg(feature = "p01-trace")]
                p01_obligations: [None; QUEUE_CAPACITY],
            }),
            waiters: Spinlock::new(waiters),
            waiter: AtomicUsize::new(0),
            wake_requested: AtomicBool::new(false),
            #[cfg(feature = "p01-trace")]
            p01_tid: AtomicUsize::new(0),
            _charge: charge,
        })
    }

    #[cfg(feature = "p01-trace")]
    pub(crate) fn p01_bind(&self, owner: crate::p01_measurement::Owner) {
        let refused = {
            let previous = self.p01_tid.load(Ordering::Acquire);
            if previous == owner.tid as usize {
                return;
            }
            self.p01_tid
                .compare_exchange(0, owner.tid as usize, Ordering::Release, Ordering::Relaxed)
                .is_err()
        };
        if refused {
            crate::p01_resources::unknown(owner, 2);
        }
    }

    /// Cell this queue belongs to.
    pub fn cell(&self) -> CellId {
        self.cell
    }

    /// Take a slot for an operation about to be submitted.
    ///
    /// # Errors
    /// `None` when every slot is taken. Call this from the submitting cell's own
    /// context and turn it into an ordinary error there: refusing an interrupt
    /// handler that is trying to report completion would deadlock the system it
    /// was serving, so the refusal has to happen here, before anything is in
    /// flight.
    pub fn reserve(&self) -> Option<SlotId> {
        let mut ring = self.ring.lock();
        let Some(index) = ring.slots.iter().position(|s| *s == Slot::Free) else {
            #[cfg(feature = "p01-trace")]
            if let Some(owner) =
                crate::p01_resources::owner_for_tid(self.p01_tid.load(Ordering::Acquire))
            {
                crate::p01_resources::unknown(owner, 2);
            }
            return None;
        };
        ring.slots[index] = Slot::Reserved;
        #[cfg(feature = "p01-trace")]
        if let Some(owner) =
            crate::p01_resources::owner_for_tid(self.p01_tid.load(Ordering::Acquire))
        {
            ring.p01_obligations[index] = crate::p01_resources::completion_obligation(owner);
        }
        Some(SlotId(index as u16))
    }

    /// Record the result of the operation holding `slot`.
    ///
    /// Takes this queue's leaf lock and nothing else, so it is safe from
    /// interrupt context. Waking the waiter is deliberately not done here — see
    /// [`deliver_pending_wakes`].
    ///
    /// # Returns
    /// `true` once the result is stored. `false` only for a kernel-side protocol
    /// violation — completing a slot that was never reserved, or completing one
    /// twice — which is logged and leaves the queue untouched. A slot obtained
    /// from [`reserve`](Self::reserve) and completed once always succeeds, which
    /// is the property the whole design rests on.
    #[must_use = "a refused completion means a slot was misused and the waiter will hang"]
    pub fn complete(&self, slot: SlotId, result: isize) -> bool {
        self.complete_from(slot, abi::completion::source::UNSPECIFIED, result)
    }

    /// Record a public source and result for the operation holding `slot`.
    ///
    /// Production completion sources must use this method so the userspace
    /// record identifies why the parked executor woke. The zero-source
    /// [`complete`](Self::complete) wrapper remains for kernel-only queue tests.
    #[must_use = "a refused completion means a slot was misused and the waiter will hang"]
    pub fn complete_from(&self, slot: SlotId, source: u32, result: isize) -> bool {
        let index = slot.index();
        // The whole lock-holding region is this block, and it contains no call
        // that could reach another lock — not the logger, which is why the
        // refusal below reports after the guard is dropped.
        let refused = {
            let mut ring = self.ring.lock();
            match ring.slots.get(index) {
                Some(Slot::Reserved) => {
                    ring.slots[index] = Slot::Done { source, result };
                    #[cfg(feature = "p01-trace")]
                    crate::p01_resources::reservation_terminal(&mut ring.p01_obligations[index]);
                    // Cannot overflow: `drainable` is as long as `slots`, and a
                    // slot is only pushed on the Reserved -> Done edge, which
                    // happens once per reservation.
                    let position = (ring.head + ring.len) % QUEUE_CAPACITY;
                    ring.drainable[position] = index as u16;
                    ring.len += 1;
                    // Publish the wake while the ring transition is serialized.
                    // A drain that empties the ring can then cancel this exact
                    // request without erasing a later completion's wake.
                    self.wake_requested.store(true, Ordering::Release);
                    None
                }
                Some(Slot::Free) => Some("free"),
                Some(Slot::Done { .. }) => Some("already done"),
                None => Some("out of range"),
            }
        };

        if let Some(why) = refused {
            log::error!(
                "[completion] cell {} slot {} completed while {}",
                self.cell.0,
                index,
                why
            );
            return false;
        }

        // The queue-local request is already visible with the entry. Raising the
        // global scan flag afterwards may cause a harmless empty scan if the
        // submitter drains first, but can never hide a completion.
        WAKES_PENDING.store(true, Ordering::Release);
        true
    }

    /// Withdraw a reservation whose operation never started.
    ///
    /// This is not a completion and must never be expressed as one: completing
    /// a slot raises a wake request, and a request raised by the submitter
    /// itself — which is already running — is still outstanding when that same
    /// task parks next, so the park is cancelled the instant it begins. A
    /// submitter that withdraws and re-submits in a loop would then never
    /// sleep at all.
    ///
    /// # Returns
    /// `true` when the slot was reserved and is now free. `false` when it
    /// already holds a result: the submitter lost the race with the source and
    /// must [`drain`](Self::drain) that result rather than discard it.
    #[must_use = "a refused withdrawal means a result is waiting and would be lost"]
    pub fn release(&self, slot: SlotId) -> bool {
        let mut ring = self.ring.lock();
        match ring.slots.get(slot.index()) {
            Some(Slot::Reserved) => {
                ring.slots[slot.index()] = Slot::Free;
                #[cfg(feature = "p01-trace")]
                crate::p01_resources::finish(ring.p01_obligations[slot.index()].take(), 1);
                true
            }
            _ => false,
        }
    }

    /// Take the oldest undrained completion, releasing its slot for reuse.
    ///
    /// Holds the same single leaf lock as [`complete`](Self::complete); the
    /// report of an inconsistency is deliberately made after the guard drops.
    pub fn drain(&self) -> Option<Completion> {
        let taken = {
            let mut ring = self.ring.lock();
            if ring.len == 0 {
                return None;
            }
            let index = ring.drainable[ring.head] as usize;
            ring.head = (ring.head + 1) % QUEUE_CAPACITY;
            ring.len -= 1;
            if ring.len == 0 {
                self.wake_requested.store(false, Ordering::Release);
            }
            match ring.slots[index] {
                Slot::Done { source, result } => {
                    ring.slots[index] = Slot::Free;
                    #[cfg(feature = "p01-trace")]
                    crate::p01_resources::finish(ring.p01_obligations[index].take(), 1);
                    Ok(Completion {
                        slot: SlotId(index as u16),
                        source,
                        result,
                    })
                }
                // Unreachable while the ring and the slot array agree; treat a
                // disagreement as an empty drain rather than a stale read.
                _ => Err(index),
            }
        };

        match taken {
            Ok(completion) => Some(completion),
            Err(index) => {
                log::error!(
                    "[completion] cell {} drained slot {} that holds no result",
                    self.cell.0,
                    index
                );
                None
            }
        }
    }

    /// Slots taken by submissions that have not yet reported a result.
    pub fn reserved(&self) -> usize {
        let ring = self.ring.lock();
        ring.slots.iter().filter(|s| **s == Slot::Reserved).count()
    }

    /// Completions recorded and not yet drained.
    pub fn drainable(&self) -> usize {
        self.ring.lock().len
    }

    /// Name `tid` as the task to make runnable when a completion arrives.
    ///
    /// # Contract
    /// The registrant must publish its `WaitKind::Completion` park before yielding.
    /// A NET_RX waiter is also intentionally interruptible by queued IPC; that
    /// path readies the task but leaves this queue's reservation and any
    /// concurrent completion under the waiter's normal cleanup protocol.
    /// TIMER waiters remain deadline-only.
    pub fn register_waiter(&self, tid: usize) {
        self.waiter.store(tid, Ordering::Release);
        let mut list = self.waiters.lock();
        if !list.contains(&tid) && list.len() < MAX_WAITERS {
            list.push(tid);
        }
    }

    /// Stop waking `tid` for this queue if it still owns the registration.
    ///
    /// Returns `false` when another waiter replaced `tid`; the older wait must
    /// not erase the newer waiter's registration while unwinding.
    pub fn clear_waiter(&self, tid: usize) -> bool {
        let _ = self
            .waiter
            .compare_exchange(tid, 0, Ordering::AcqRel, Ordering::Acquire);
        let mut list = self.waiters.lock();
        if let Some(pos) = list.iter().position(|&x| x == tid) {
            list.swap_remove(pos);
            true
        } else {
            false
        }
    }

    /// Consume a pending wake request, yielding the task to make runnable.
    pub fn take_wake_request(&self) -> Option<usize> {
        if !self.wake_requested.swap(false, Ordering::AcqRel) {
            return None;
        }
        match self.waiter.load(Ordering::Acquire) {
            0 => None,
            tid => Some(tid),
        }
    }

    /// Consume pending wake requests, yielding all registered tasks to make runnable.
    pub fn drain_wake_requests(&self, out: &mut Vec<usize>) {
        if !self.wake_requested.swap(false, Ordering::AcqRel) {
            return;
        }
        let list = self.waiters.lock();
        for &tid in list.iter() {
            if tid != 0 && !out.contains(&tid) {
                out.push(tid);
            }
        }
        let w = self.waiter.load(Ordering::Acquire);
        if w != 0 && !out.contains(&w) {
            out.push(w);
        }
    }
}

#[cfg(feature = "p01-trace")]
impl Drop for CompletionQueue {
    fn drop(&mut self) {
        let mut ring = self.ring.lock();
        for token in &mut ring.p01_obligations {
            crate::p01_resources::finish(token.take(), 1);
        }
        if let Some(owner) =
            crate::p01_resources::owner_for_tid(self.p01_tid.load(Ordering::Acquire))
        {
            crate::p01_resources::checked(owner, 2);
        }
    }
}

/// The queue serving `tid`'s cell, created on first use.
///
/// Threads of one cell share one queue, so the handle is looked up across the
/// cell before a new one is allocated. Returns `None` when `tid` names no live task
/// or the queue cannot be allocated.
///
/// The queue's bytes are charged to the owning Cell incarnation, since every
/// thread of that Cell shares them: an explicit reservation taken before
/// anything is allocated, so a refusal is a clean `None`. The storage is
/// allocated as kernel memory, so nothing infallible (the `Arc` block) is ever
/// charged to the Cell while `SCHEDULER` is held. It is allocated once per
/// Cell here, so later waits allocate nothing.
///
/// Call from a submitting context with `SCHEDULER` held. The append path never
/// comes here — it uses the handle it was given, which is the reason it needs no
/// lock but its own.
pub fn queue_for(sched: &mut Scheduler, tid: usize) -> Option<Arc<CompletionQueue>> {
    let task = sched.tasks.get(&tid)?;
    let (cell, owner) = (task.cell_id, crate::memory::cell_quota::Charge::of(task));
    if let Some(existing) = sched.tasks.get(&tid).and_then(|t| t.completion.clone()) {
        return Some(existing);
    }
    let queue = match sched
        .tasks
        .values()
        .filter(|t| t.cell_id == cell)
        .find_map(|t| t.completion.clone())
    {
        Some(shared) => shared,
        None => {
            #[cfg(feature = "p01-trace")]
            let _semantic = crate::memory::heap::p01_owner::creation(
                None,
                crate::memory::heap::p01_owner::COMPLETION_SHARED,
            );
            let charge = crate::memory::cell_quota::Reservation::take(
                owner,
                crate::memory::cell_quota::Account::Memory,
                QUEUE_BYTES,
            )
            .ok()?;
            crate::memory::heap::alloc_for(crate::memory::cell_quota::Charge::KERNEL, || {
                CompletionQueue::new(cell, charge).map(Arc::new)
            })?
        }
    };
    #[cfg(feature = "p01-trace")]
    if let Some(owner) = crate::p01_resources::owner_for_tid(tid) {
        queue.p01_bind(owner);
    }
    sched.tasks.get_mut(&tid)?.completion = Some(queue.clone());
    Some(queue)
}

/// Whether any append has asked for a wake since the last delivery.
pub fn wakes_pending() -> bool {
    WAKES_PENDING.load(Ordering::Acquire)
}

/// A state a completion wake may leave, versus one it must not disturb.
///
/// `Ready`/`Running` are already runnable, and terminal task records must not
/// be revived. `Frozen` is held deliberately by hot-swap — unfreezing it here
/// would run a cell mid-swap.
fn is_parked(state: &TaskState) -> bool {
    !matches!(
        state,
        TaskState::Ready
            | TaskState::Running
            | TaskState::Terminated
            | TaskState::Retiring
            | TaskState::Frozen { .. }
            | TaskState::Stopped
    )
}

/// Turn flagged completions into scheduler wakes.
///
/// Runs where `SCHEDULER` may be taken and neither `FRAME_ALLOCATOR` nor
/// `KERNEL_ROOT` is held — that is, from `yield_cpu` and not from an append.
/// Requires `SCHEDULER` to be held by the caller.
pub fn deliver_pending_wakes(sched: &mut Scheduler) {
    // Cleared before the scan: an append landing during the scan re-raises the
    // flag, so at worst its wake waits for the next tick. Clearing afterwards
    // would swallow it entirely.
    if !WAKES_PENDING.swap(false, Ordering::AcqRel) {
        return;
    }

    // Reached through the task table, so a queue kept alive only by a completion
    // source outlives its cell unreachable — which is the intended end state: its
    // registered waiter is dead, and the alternative, a wake for a tid the table
    // has since reissued, would make a stranger runnable.
    let mut requested: Vec<usize> = Vec::new();
    for task in sched.tasks.values() {
        if let Some(queue) = task.completion.as_ref() {
            queue.drain_wake_requests(&mut requested);
        }
    }

    let mut runnable: Vec<usize> = Vec::new();
    for tid in requested {
        if let Some(task) = sched.tasks.get_mut(&tid) {
            if is_parked(&task.state) {
                task.state = TaskState::Ready;
                runnable.push(tid);
            }
        }
    }
    for tid in runnable {
        sched.push_ready(tid);
    }
}
