use crate::task::tcb::{Task, TaskState, WaitKind};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use log::info;
use types::*;

/// Upper bound on live tasks sharing one `CellId` — the cell's own task plus its
/// threads. Each costs a contiguous run of `STACK_PAGES + 1` frames that cannot be
/// satisfied from fragmented memory, so this is a fragmentation bound, not a
/// fairness one. Chosen well above any current cell's use (no cell spawns threads
/// today; `ostd` exposes `sys_spawn` but nothing calls it) and far below the point
/// where 65-frame runs stop being findable.
///
/// It is also the tighter of the two bounds a thread now meets: the default 16 MiB
/// memory quota would admit about 63 stacks of `STACK_PAGES + 1` frames on its own,
/// so a cell hits this count first and the quota only binds a cell that is already
/// holding heap. Keeping the count as the first refusal is deliberate — it fails on
/// a number the operator can reason about rather than on whatever heap the cell
/// happened to be holding at the time.
pub const MAX_THREADS_PER_CELL: usize = 32;

/// Read the currently-executing cell ID (0 = kernel).
///
/// Delegates to `hart_local` which reads the per-hart `current_cell_id` field
/// — O(1), no lock. This is the dispatch and trap-attribution identity; the
/// allocator charges `heap::ChargeScope`'s charge, not this.
pub fn current_cell_id() -> usize {
    crate::sched::hart_local::current_cell_id()
}

/// Publish boot ownership at the task→boot boundary on targets without an
/// incoming-side completion hook (single-hart RISC-V32 only).
///
/// Hook-backed targets leave outgoing identity visible until their incoming
/// callback; other targets retain pre-switch publication.
#[inline(always)]
fn prepare_task_to_boot_switch(hart_id: usize) {
    use crate::sched::hart_local::ready as rl;

    if rl::CLEAR_TASK_TO_BOOT_IDENTITY_BEFORE_SWITCH {
        rl::set_current_task_id(hart_id, 0);
        crate::sched::hart_local::set_current_cell_context(0, 0);
    }
}

/// CPU-monopoly watchdog budget, in 10 ms scheduler ticks. A task may run this
/// many consecutive ticks WITHOUT voluntarily blocking before it is deemed a
/// runaway (infinite loop / livelock) and terminated. 500 ticks = 5 s of
/// uninterrupted CPU — far beyond any cooperative or real-time cell, which block
/// (Recv/Send/Sleep) every iteration — so legitimate work never trips it. The
/// budget is kernel-owned; a cell cannot extend its own.
const WATCHDOG_BUDGET_TICKS: u32 = 500;

/// CPU-monopoly *warning* threshold (80% of the kill budget). An RT cell that crosses
/// this without yielding gets a one-shot `RtCpuOverrun` audit event — an early signal
/// that it is trending toward the hard watchdog kill, so an operator/log analysis can
/// catch a degrading RT loop before it is terminated. Observability only.
const WATCHDOG_WARN_TICKS: u32 = WATCHDOG_BUDGET_TICKS * 4 / 5;

/// Sentinel recorded as the `cause` of a `CellFault` audit entry for a watchdog
/// kill, to distinguish it from a real hardware trap. Deliberately not a valid
/// syndrome on any supported architecture.
const WATCHDOG_FAULT_CAUSE: u32 = 0x0000_DEAD;

/// Death-notification subscriptions: `watched_tid → [watcher_tid, …]`.
///
/// A watcher (a `SpawnCap` holder, e.g. a supervisor) registers via the
/// `NotifyOnExit` syscall; `exit_task` delivers to each watcher when the watched
/// task dies (wakes a parked `Recv`, or queues onto `Task::pending_deaths` if the
/// watcher is busy). One-shot: the subscription is removed on delivery, so a
/// supervisor re-registers for the respawned child.
///
/// Lock order: only ever locked while already holding (or after releasing)
/// SCHEDULER — never SUBSCRIBERS-then-SCHEDULER — to avoid deadlock.
static DEATH_SUBSCRIBERS: crate::sync::Spinlock<BTreeMap<usize, Vec<usize>>> =
    crate::sync::Spinlock::ranked(BTreeMap::new(), crate::sync::rank::DEATH_SUBSCRIBERS);

/// Indirect sorted task storage. Reserved publications hold capacity rather
/// than inserting a hidden task into the live scheduler namespace.
pub struct TaskTable {
    rows: Vec<(usize, Box<Task>)>,
    reservations: usize,
    /// `(deadline, tid)` of parked tasks, sorted; at most one row per task.
    /// Rows go stale when the task wakes early and are checked before use.
    deadlines: Vec<(u64, usize)>,
    /// Parked tasks the sweep polls for events on every pass.
    event_waiters: Vec<usize>,
    /// Reused candidate list for the sweep, so the timer path never allocates.
    sweep_scratch: Vec<usize>,
}
impl TaskTable {
    fn new() -> Self {
        Self {
            rows: Vec::new(),
            reservations: 0,
            deadlines: Vec::new(),
            event_waiters: Vec::new(),
            sweep_scratch: Vec::new(),
        }
    }

    /// Keep the sweep-interest tables able to hold one row per task slot, so
    /// parking never allocates.
    fn reserve_interest(&mut self) -> Result<(), alloc::collections::TryReserveError> {
        let want = self.rows.capacity();
        self.deadlines
            .try_reserve(want.saturating_sub(self.deadlines.len()))?;
        self.event_waiters
            .try_reserve(want.saturating_sub(self.event_waiters.len()))?;
        // A sweep lists every due deadline and every event waiter at most once
        // each.
        self.sweep_scratch
            .try_reserve((2 * want).saturating_sub(self.sweep_scratch.len()))
    }

    /// Record what the sweep must watch for `id`, which just switched out in
    /// `state`: its deadline, if any, and whether it waits for events.
    /// Called on every switch-out, so it also forgets a task that left a
    /// parked state.
    pub(crate) fn note_parked(&mut self, id: usize, state: &TaskState) {
        if let Some(at) = self.deadlines.iter().position(|&(_, t)| t == id) {
            self.deadlines.remove(at);
        }
        if let Some(deadline) = state.wake_deadline() {
            let at = self.deadlines.partition_point(|&row| row < (deadline, id));
            self.deadlines.insert(at, (deadline, id));
        }
        if state.waits_for_events() {
            if !self.event_waiters.contains(&id) {
                self.event_waiters.push(id);
                // An event that fired between the park and this switch-out
                // may have had its MSI hint consumed by a sweep that did not
                // know this waiter yet; ask for another sweep.
                crate::dev::irq_wait::hint_msi_wake();
            }
        } else if let Some(at) = self.event_waiters.iter().position(|&t| t == id) {
            self.event_waiters.swap_remove(at);
        }
    }

    /// Tasks the sweep must examine at `now`, ascending by tid: every deadline
    /// that has passed (removed from the queue) and every event waiter. The
    /// list is the reserved scratch buffer; hand it back with
    /// [`return_sweep_scratch`](Self::return_sweep_scratch).
    fn sweep_candidates(&mut self, now: u64) -> Vec<usize> {
        let mut candidates = core::mem::take(&mut self.sweep_scratch);
        candidates.clear();
        let due = self
            .deadlines
            .partition_point(|&(deadline, _)| deadline <= now);
        candidates.extend(self.deadlines.drain(..due).map(|(_, id)| id));
        candidates.extend(self.event_waiters.iter().copied());
        candidates.sort_unstable();
        candidates.dedup();
        candidates
    }

    fn return_sweep_scratch(&mut self, scratch: Vec<usize>) {
        self.sweep_scratch = scratch;
    }

    /// Drop event waiters that no longer wait for events.
    fn retain_event_waiters(&mut self) {
        let rows = &self.rows;
        self.event_waiters.retain(|id| {
            rows.binary_search_by_key(id, |r| r.0)
                .is_ok_and(|i| rows[i].1.state.waits_for_events())
        });
    }
    pub fn get(&self, id: &usize) -> Option<&Task> {
        self.rows
            .binary_search_by_key(id, |r| r.0)
            .ok()
            .map(|i| &*self.rows[i].1)
    }
    pub fn get_mut(&mut self, id: &usize) -> Option<&mut Box<Task>> {
        self.rows
            .binary_search_by_key(id, |r| r.0)
            .ok()
            .map(|i| &mut self.rows[i].1)
    }
    pub fn contains_key(&self, id: &usize) -> bool {
        self.get(id).is_some()
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&usize, &Box<Task>)> {
        self.rows.iter().map(|(id, task)| (id, task))
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&usize, &mut Box<Task>)> {
        self.rows.iter_mut().map(|(id, task)| (&*id, task))
    }
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &Box<Task>> {
        self.rows.iter().map(|r| &r.1)
    }
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Box<Task>> {
        self.rows.iter_mut().map(|r| &mut r.1)
    }
    pub fn keys(&self) -> impl Iterator<Item = &usize> {
        self.rows.iter().map(|r| &r.0)
    }
    pub fn range<R: core::ops::RangeBounds<usize>>(&self, range: R) -> TaskRange<'_> {
        use core::ops::Bound;
        let start = match range.start_bound() {
            Bound::Included(first) => self.rows.partition_point(|row| row.0 < *first),
            Bound::Excluded(first) => self.rows.partition_point(|row| row.0 <= *first),
            Bound::Unbounded => 0,
        };
        let end = match range.end_bound() {
            Bound::Included(last) => self.rows.partition_point(|row| row.0 <= *last),
            Bound::Excluded(last) => self.rows.partition_point(|row| row.0 < *last),
            Bound::Unbounded => self.rows.len(),
        }
        .max(start);
        fn pair(row: &(usize, Box<Task>)) -> (&usize, &Task) {
            (&row.0, &row.1)
        }
        self.rows[start..end].iter().map(pair as TaskRangePair)
    }
    pub fn remove(&mut self, id: &usize) -> Option<Box<Task>> {
        self.deadlines.retain(|&(_, t)| t != *id);
        self.event_waiters.retain(|t| t != id);
        self.rows
            .binary_search_by_key(id, |r| r.0)
            .ok()
            .map(|i| self.rows.remove(i).1)
    }
    pub fn insert(&mut self, id: usize, task: Box<Task>) -> Option<Box<Task>> {
        match self.rows.binary_search_by_key(&id, |r| r.0) {
            Ok(i) => {
                let state = task.state;
                let old = core::mem::replace(&mut self.rows[i].1, task);
                self.note_parked(id, &state);
                Some(old)
            }
            Err(i) => {
                self.rows.reserve(self.reservations + 1);
                self.reserve_interest()
                    .expect("sweep interest grows with the task table");
                self.rows.insert(i, (id, task));
                None
            }
        }
    }
    pub(crate) fn reserve_publication(&mut self) -> Result<(), types::ViError> {
        self.rows
            .try_reserve(self.reservations + 1)
            .map_err(|_| types::ViError::OutOfMemory)?;
        self.reserve_interest()
            .map_err(|_| types::ViError::OutOfMemory)?;
        self.reservations += 1;
        Ok(())
    }
    pub(crate) fn abort_publication(&mut self) {
        self.reservations -= 1;
    }
    /// (rows, capacity, outstanding reservations) for publication regression tests.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn test_shape(&self) -> (usize, usize, usize) {
        (self.rows.len(), self.rows.capacity(), self.reservations)
    }
    pub(crate) fn publish_reserved(&mut self, id: usize, task: Box<Task>) {
        let i = self
            .rows
            .binary_search_by_key(&id, |r| r.0)
            .expect_err("reserved task already live");
        assert!(self.reservations != 0 && self.rows.len() < self.rows.capacity());
        self.reservations -= 1;
        self.rows.insert(i, (id, task));
    }
}
/// Pair projection of [`TaskTable::range`]; a concrete type, not `impl Trait`,
/// so the iterator holds no drop-time borrow callers must outlive.
type TaskRangePair = for<'a> fn(&'a (usize, Box<Task>)) -> (&'a usize, &'a Task);
pub type TaskRange<'a> = core::iter::Map<core::slice::Iter<'a, (usize, Box<Task>)>, TaskRangePair>;

impl core::ops::Index<&usize> for TaskTable {
    type Output = Task;
    fn index(&self, id: &usize) -> &Self::Output {
        self.get(id).expect("unknown task")
    }
}

/// Where [`Scheduler::push_ready`] queued a task, for the preemption check that
/// follows it.
#[derive(Clone, Copy, Debug)]
pub struct Wake {
    pub priority: u8,
    pub hart: usize,
}

/// Job-control stop reason for a live Cell incarnation (ABI §42).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    User = abi::cell_session::STOP_REASON_USER,
    Tstp = abi::cell_session::STOP_REASON_TSTP,
    Ttin = abi::cell_session::STOP_REASON_TTIN,
}

impl TryFrom<u32> for StopReason {
    type Error = ();

    fn try_from(value: u32) -> Result<Self, ()> {
        match value {
            abi::cell_session::STOP_REASON_USER => Ok(Self::User),
            abi::cell_session::STOP_REASON_TSTP => Ok(Self::Tstp),
            abi::cell_session::STOP_REASON_TTIN => Ok(Self::Ttin),
            _ => Err(()),
        }
    }
}

/// Scheduler-owned lifetime record for a bounded reusable CellId slot.
///
/// Keyed by CellId, not a task-table lookup: CellIds are quota slots and task
/// IDs are monotonic transport identities. An absent key is the Empty slot.
#[derive(Clone, Copy)]
enum CellOwnerSlot {
    Reserved(abi::cell_owner::CellOwner),
    Live(abi::cell_owner::CellOwner, Option<StopReason>),
    Retiring(abi::cell_owner::CellOwner),
}

#[derive(Clone, Copy)]
struct CellOwnerWatch {
    watched_root_tid: usize,
    watcher_tid: usize,
}

pub(crate) struct RootRetirement {
    pub owner: abi::cell_owner::CellOwner,
    pub member_tids: Vec<usize>,
    /// Matching zombies move with their generation's resource release, rather
    /// than waiting for a later global zombie sweep after quota is reusable.
    pub zombies: Vec<Task>,
    /// Waiters are retained locally until this generation's tasks have dropped.
    pub waiter_wakes: Vec<(usize, usize)>,
    requested_switch_completion: [usize; crate::sched::smp::MAX_HARTS],
    /// Bit `h`: retirement requested a remote switch completion on hart `h`.
    pub remote_hart_mask: u64,
}

/// A task removed from the scheduler with its waiters held until teardown.
pub(crate) struct ReapedTask {
    pub task: Box<Task>,
    pub waiter_wakes: Vec<(usize, usize)>,
}

/// Exact VFS lease release deferred after a holder abandons its request context.
///
/// The key remains holder+owner+generation so only that request can release its
/// lease or owner-dead quarantined frames.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct VfsLeaseRelease {
    pub holder_tid: usize,
    pub grant_owner: usize,
    pub request_generation: u64,
}

/// The sweep's deadline outcome for `task` (tid `id`), applied while the task
/// still holds the `Blocked` state of the wait that ran out.
///
/// The wait returns 0 (ostd `sys_recv_timeout` reads that as a timeout; the
/// completion waits as "no record") and counts as a deadline miss. Only a
/// receive ends the request the task is serving. A completion or event wait
/// is not a receive: a driver parks on its IRQ with a deadline while it serves
/// a request, and dropping its caller context there turned its reply into a
/// mailbox post that never completed the caller's bounded operation.
fn expire_wait(task: &mut Task, id: usize, vfs_context_drops: &mut Vec<VfsLeaseRelease>) {
    task.trap_frame.regs[10] = 0;
    if matches!(
        task.state,
        TaskState::Blocked {
            wait: WaitKind::Recv { .. },
            ..
        }
    ) {
        // A timed-out public VFS receive drops the old request at this syscall
        // boundary. Queue only its exact lease for release outside SCHEDULER;
        // a masked backend wait retains the outer request context.
        if let Some((grant_owner, request_generation)) = task.begin_receive_context(0) {
            let release = VfsLeaseRelease {
                holder_tid: id,
                grant_owner,
                request_generation,
            };
            if crate::memory::pin::find_vfs_lease(
                release.holder_tid,
                release.grant_owner,
                release.request_generation,
            )
            .is_some()
            {
                vfs_context_drops.push(release);
            }
        } else {
            task.clear_current_caller_context();
        }
    }
    task.sched_stats.deadline_misses = task.sched_stats.deadline_misses.saturating_add(1);
    // Observability: an RT cell whose awaited message missed its deadline is a
    // missed control-loop cycle — record it (no enforcement). Gated to RT
    // priority so the safety-timeout use on Normal cells stays quiet.
    if task.priority >= abi::TaskPriority::RealTime as u8 {
        crate::audit::log_event(
            crate::audit::AuditEvent::RtDeadlineMiss,
            &crate::audit::encode_u32x2(task.cell_id.0 as u32, task.sched_stats.deadline_misses),
        );
    }
}

const MAX_RETURNABLE_OWNER_WATCH_TOKEN: u64 = isize::MAX as u64;

/// Who may subscribe to the root death of the principal it is serving: the
/// Active provider of a registry row carrying `OWNER_WATCH`, matched by Cell
/// identity and generation (never by name), so a stale cell that reuses the
/// CellId cannot hold the grant. A Paused or unregistered provider is refused,
/// and a provider bound to one row has no right through another's binding. The
/// caller still has to prove it is serving the principal.
///
/// Lock order SCHEDULER -> REGISTRY, as everywhere else the registry is read
/// under the scheduler lock.
fn may_watch_owner_deaths(watcher: &Task) -> bool {
    crate::cell::service_registry::grants_owner_watch(watcher.cell_id.0, watcher.cell_generation)
}

/// Register `watcher` to be notified when `watched` exits or faults.
pub fn subscribe_death(watched: usize, watcher: usize) {
    // Kernel-funded and bounded to live watched/watcher pairs.
    let _kernel =
        crate::memory::heap::ChargeScope::enter(crate::memory::cell_quota::Charge::KERNEL);
    let mut subscribers = DEATH_SUBSCRIBERS.lock();
    #[cfg(feature = "p01-trace")]
    let _semantic = crate::memory::heap::p01_owner::creation(
        None,
        crate::memory::heap::p01_owner::DEATH_SHARED,
    );
    let registered = subscribers.entry(watched).or_default();
    #[cfg(feature = "p01-trace")]
    if registered.capacity() != 0 {
        crate::memory::heap::p01_owner::shared_buffer(
            registered.as_ptr() as usize,
            core::alloc::Layout::array::<usize>(registered.capacity()).unwrap(),
            crate::memory::heap::p01_owner::DEATH_SHARED,
        );
    }
    // NotifyOnExit is one-shot state, not an event-counter subscription.
    // Idempotence bounds kernel-funded entries to live watched/watcher pairs.
    if !registered.contains(&watcher) {
        registered.push(watcher);
    }
}
pub(crate) fn queue_pending_death(task: &mut Task, watched: usize, exit_reason: usize) {
    let _kernel =
        crate::memory::heap::ChargeScope::enter(crate::memory::cell_quota::Charge::KERNEL);
    if !task.pending_deaths.contains(&(watched, exit_reason)) {
        #[cfg(feature = "p01-trace")]
        crate::memory::heap::p01_owner::runtime_vec(
            &task.pending_deaths,
            crate::p01_resources::owner(task),
            crate::memory::heap::p01_owner::DEATH_QUEUE,
        );
        #[cfg(feature = "p01-trace")]
        let _semantic = crate::memory::heap::p01_owner::creation(
            Some(crate::p01_resources::owner(task)),
            crate::memory::heap::p01_owner::DEATH_QUEUE,
        );
        task.pending_deaths.push((watched, exit_reason));
        #[cfg(feature = "p01-trace")]
        crate::memory::heap::p01_owner::runtime_vec(
            &task.pending_deaths,
            crate::p01_resources::owner(task),
            crate::memory::heap::p01_owner::DEATH_QUEUE,
        );
    }
}

fn release_pending_deaths(task: &mut Task) {
    drop(core::mem::take(&mut task.pending_deaths));
}

fn drain_death_subscribers(watched_tid: usize, mut deliver: impl FnMut(usize)) {
    let _kernel =
        crate::memory::heap::ChargeScope::enter(crate::memory::cell_quota::Charge::KERNEL);
    let watchers = {
        let mut subscribers = DEATH_SUBSCRIBERS.lock();
        let watchers = subscribers.remove(&watched_tid).unwrap_or_default();
        // A dead watcher cannot retain entries until unrelated watched tasks
        // eventually exit.
        for registered in subscribers.values_mut() {
            registered.retain(|watcher| *watcher != watched_tid);
        }
        subscribers.retain(|_, registered| !registered.is_empty());
        watchers
    };
    for watcher in watchers {
        deliver(watcher);
    }
}

/// Run `f` over the current death subscribers of `watched`, without draining
/// them. Lock order: called with SCHEDULER held; `f` must take only leaf locks.
fn with_death_subscribers_of<R>(watched: usize, f: impl FnOnce(&[usize]) -> R) -> R {
    let subscribers = DEATH_SUBSCRIBERS.lock();
    f(subscribers.get(&watched).map_or(&[], Vec::as_slice))
}

#[cfg(feature = "test-hooks")]
pub(crate) fn death_subscription_quota_self_test() -> bool {
    use crate::memory::cell_quota::{self, Charge};
    use crate::memory::heap::ChargeScope;
    use types::CellId;

    const OWNER_CELL: usize = cell_quota::MAX_CELLS - 2;
    const EXIT_CELL: usize = cell_quota::MAX_CELLS - 1;
    const WATCHED: usize = usize::MAX - 64;
    const WATCHER: usize = usize::MAX - 1;
    const GENERATION: u64 = 1;

    let unlimited = cell_quota::Limits {
        memory: usize::MAX,
        guest: 0,
    };
    cell_quota::register(CellId(OWNER_CELL as u64), GENERATION, unlimited);
    cell_quota::register(CellId(EXIT_CELL as u64), GENERATION, unlimited);
    let owner_before = cell_quota::in_use(CellId(OWNER_CELL as u64));
    let exit_before = cell_quota::in_use(CellId(EXIT_CELL as u64));

    // Subscribing and draining from inside the owner's and the exiting cell's
    // scopes, as their syscalls would, still charges neither.
    let owner_scope = ChargeScope::enter(Charge::new(CellId(OWNER_CELL as u64), GENERATION));
    for offset in 0..32 {
        for _ in 0..8 {
            subscribe_death(WATCHED + offset, WATCHER);
        }
    }
    let subscriptions_bounded = {
        let subscribers = DEATH_SUBSCRIBERS.lock();
        subscribers.len() == 32
            && subscribers
                .values()
                .all(|registered| registered.as_slice() == [WATCHER])
    };
    let owner_after_subscribe = cell_quota::in_use(CellId(OWNER_CELL as u64));

    drop(owner_scope);
    let exit_scope = ChargeScope::enter(Charge::new(CellId(EXIT_CELL as u64), GENERATION));
    for offset in 0..16 {
        drain_death_subscribers(WATCHED + offset, |_| {});
    }
    // Simulate watcher cancellation/death; this removes its remaining entries.
    drain_death_subscribers(WATCHER, |_| {});
    let owner_after_remove = cell_quota::in_use(CellId(OWNER_CELL as u64));
    let exit_after = cell_quota::in_use(CellId(EXIT_CELL as u64));

    drop(exit_scope);
    cell_quota::deregister(CellId(OWNER_CELL as u64));
    cell_quota::deregister(CellId(EXIT_CELL as u64));
    let ok = subscriptions_bounded
        && owner_after_subscribe == owner_before
        && owner_after_remove == owner_before
        && exit_after == exit_before;
    log::info!(
        "[selftest] DEATH-SUBSCRIBER-QUOTA: {} pairs=32 duplicates=8 owner {}->{}->{} exit {}->{}",
        if ok { "PASS" } else { "FAIL" },
        owner_before,
        owner_after_subscribe,
        owner_after_remove,
        exit_before,
        exit_after
    );
    ok
}

/// Central task table (Hubris-like).
///
/// Ready queues and current_task_id are now PER-HART in `ViHartLocal::ready`
/// and `ViHartLocal::current_task_id` (Phase 03).  This struct keeps only the
/// shared state that requires the global SCHEDULER lock: the task table itself,
/// the zombie list, and the next-id counter.
pub struct Scheduler {
    pub tasks: TaskTable,
    pub zombies: Vec<Box<Task>>,
    /// Fixed CellId/generation → root-TID authority. A slot leaves `Live`
    /// before any root resources are released or its CellId is reusable.
    ///
    /// Sparse map of CellId -> occupied slot, bounded by `MAX_CELLS`; a slot
    /// that returns to Empty is removed, so only occupied CellIds hold nodes.
    cell_owners: BTreeMap<u64, CellOwnerSlot>,
    /// Token-indexed root-death subscriptions (Active providers of
    /// `OWNER_WATCH` registry rows serving that principal).
    cell_owner_watches: BTreeMap<u64, CellOwnerWatch>,
    next_cell_owner_watch: u64,
    pub next_task_id: usize,
    pub(crate) cell_session: crate::ipc::cell_session::State,
    /// Task IDs whose grant pages must be reaped outside the SCHEDULER lock.
    ///
    /// Watchdog kill paths push here instead of calling reap_grants_for_task directly,
    /// because free_grant_pages acquires KERNEL_ROOT and FRAME_ALLOCATOR while the
    /// watchdog runs inside SCHEDULER — inverting the documented lock order.
    /// yield_cpu() drains this list after dropping SCHEDULER, matching the zombie-reaper pattern.
    /// Task IDs whose task-local resources must be reaped outside SCHEDULER.
    /// Root-member IDs remain in `pending_root_retirements` until every hart
    /// has completed a switch away from the retiring generation.
    pub(in crate::sched) pending_grant_reap: Vec<usize>,
    /// Async operation token → owner, and the last token each task received
    /// (Phase 10).
    pub(crate) async_index: crate::task::async_ipc::AsyncIndex,
    /// Root retirements awaiting completed context switches before CellId-wide
    /// resource release and owner-slot reuse.
    pending_root_retirements: Vec<RootRetirement>,
    /// Dead VFS holder IDs. Every lease held by a dead task releases only
    /// after its saved context is no longer executing on any hart.
    pub(in crate::sched) pending_vfs_holder_release: Vec<usize>,
    /// Exact VFS request contexts released at a public boundary. These records
    /// retain holder, owner, and generation, unlike the holder-death queue.
    pending_vfs_context_release: Vec<VfsLeaseRelease>,
    /// TIMER reservations owned by dead tasks, released outside SCHEDULER.
    pending_completion_release: Vec<(
        usize,
        alloc::sync::Arc<crate::task::completion::CompletionQueue>,
        crate::task::completion::SlotId,
    )>,
    pub last_global_sweep_tick: usize,
    /// S6-1 exact on-CPU accounting: per-hart pass stamps and the per-Cell
    /// incarnation CPU of members that already left the task table.
    pub(crate) cpu_telemetry: crate::task::telemetry::CpuLedger,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    /// Rights of the Cell incarnation `tid` belongs to: its root's record
    /// (`Task::rights`). `EMPTY` when the task or its root is gone, so a gate
    /// fails closed while an incarnation retires.
    pub(crate) fn cell_rights(&self, tid: usize) -> crate::task::cap::CapSet {
        let Some(task) = self.tasks.get(&tid) else {
            return crate::task::cap::CapSet::EMPTY;
        };
        let Some(root) = self.tasks.get(&task.root_tid) else {
            return crate::task::cap::CapSet::EMPTY;
        };
        // A `root_tid` that does not name this task's own incarnation fails
        // closed rather than lending another Cell's rights.
        if (root.cell_id, root.cell_generation) != (task.cell_id, task.cell_generation) {
            return crate::task::cap::CapSet::EMPTY;
        }
        root.rights.without_revoke_mask(root.revoke_pending)
    }

    pub fn new() -> Self {
        // This fixed owner directory belongs to the scheduler, not to the
        // task whose execution or launch happens to trigger its construction.
        #[cfg(feature = "p01-trace")]
        let _semantic = crate::memory::heap::p01_owner::creation(
            None,
            crate::memory::heap::p01_owner::SCHEDULER_SHARED,
        );
        Self {
            tasks: TaskTable::new(),
            zombies: Vec::new(),
            cell_owners: BTreeMap::new(),
            cell_owner_watches: BTreeMap::new(),
            next_cell_owner_watch: 1,
            next_task_id: 1,
            cell_session: crate::ipc::cell_session::State::new(),
            async_index: crate::task::async_ipc::AsyncIndex::new(),
            pending_grant_reap: Vec::new(),
            pending_root_retirements: Vec::new(),
            pending_vfs_holder_release: Vec::new(),
            pending_vfs_context_release: Vec::new(),
            pending_completion_release: Vec::new(),
            last_global_sweep_tick: 0,
            cpu_telemetry: crate::task::telemetry::CpuLedger::new(),
        }
    }
    /// Occupy an absent in-range owner slot. Absence is the Empty state, so a
    /// retired or aborted CellId leaves no map node behind.
    fn insert_cell_owner_slot(&mut self, cell_id: u64, slot: CellOwnerSlot) {
        // The directory is scheduler bookkeeping, not an object of the Cell
        // whose launch happens to grow it.
        let _kernel =
            crate::memory::heap::ChargeScope::enter(crate::memory::cell_quota::Charge::KERNEL);
        self.cell_owners.insert(cell_id, slot);
    }
    pub(crate) fn reserve_session_owner(
        &mut self,
        owner: abi::cell_owner::CellOwner,
    ) -> Result<(), types::ViError> {
        if owner.cell_id as usize >= crate::memory::cell_quota::MAX_CELLS {
            return Err(types::ViError::InvalidInput);
        }
        if self.cell_owners.contains_key(&owner.cell_id) {
            return Err(types::ViError::AlreadyExists);
        }
        self.tasks.reserve_publication()?;
        self.insert_cell_owner_slot(owner.cell_id, CellOwnerSlot::Reserved(owner));
        Ok(())
    }
    pub(crate) fn session_owner_reserved(&self, owner: abi::cell_owner::CellOwner) -> bool {
        matches!(self.cell_owners.get(&owner.cell_id),
            Some(CellOwnerSlot::Reserved(current)) if *current == owner)
    }
    pub(crate) fn abort_session_owner(&mut self, owner: abi::cell_owner::CellOwner) {
        if self.session_owner_reserved(owner) {
            self.cell_owners.remove(&owner.cell_id);
            self.tasks.abort_publication();
        }
    }
    pub(crate) fn publish_session_owner(&mut self, owner: abi::cell_owner::CellOwner) {
        assert!(self.session_owner_reserved(owner));
        if let Some(slot) = self.cell_owners.get_mut(&owner.cell_id) {
            *slot = CellOwnerSlot::Live(owner, None);
        }
    }

    /// Return the root endpoint only while this exact Cell generation is live.
    pub fn resolve_live_cell_owner(
        &self,
        cell_id: CellId,
        generation: u64,
    ) -> Option<abi::cell_owner::CellOwner> {
        let slot = self.cell_owners.get(&cell_id.0)?;
        let CellOwnerSlot::Live(owner, _) = slot else {
            return None;
        };
        if owner.cell_id != cell_id.0 || owner.generation != generation || !owner.is_live() {
            return None;
        }
        let root = self.tasks.get(&(owner.root_tid as usize))?;
        (root.id as u64 == owner.root_tid
            && root.root_tid as u64 == owner.root_tid
            && root.cell_id.0 == owner.cell_id
            && root.cell_generation == owner.generation)
            .then_some(*owner)
    }

    /// Publish the owner slot during the launch commit, after task initialization
    /// and before the task is made runnable.
    pub(crate) fn publish_live_cell_owner(&mut self, owner: abi::cell_owner::CellOwner) -> bool {
        if !owner.is_live() || !self.cell_owner_slot_is_empty(CellId(owner.cell_id)) {
            return false;
        }
        if !crate::cell::cspace::register_cell_authority(CellId(owner.cell_id), owner.generation) {
            return false;
        }
        self.insert_cell_owner_slot(owner.cell_id, CellOwnerSlot::Live(owner, None));
        true
    }

    /// An out-of-range CellId has no slot, so it is never Empty (admissible).
    pub(crate) fn cell_owner_slot_is_empty(&self, cell_id: CellId) -> bool {
        (cell_id.0 as usize) < crate::memory::cell_quota::MAX_CELLS
            && !self.cell_owners.contains_key(&cell_id.0)
    }

    pub(crate) fn live_cell_owner_for_id(
        &self,
        cell_id: CellId,
    ) -> Option<abi::cell_owner::CellOwner> {
        let CellOwnerSlot::Live(owner, _) = self.cell_owners.get(&cell_id.0)? else {
            return None;
        };
        self.resolve_live_cell_owner(cell_id, owner.generation)
    }

    /// Is `generation` still the live generation of `cell_id`?
    ///
    /// A deferred terminal record (a fault or an `Exit` captured in trap context)
    /// is consumed later by the hart that published it. In between, a *root*
    /// exit on another hart can retire the whole generation — including that
    /// member — and drop its zombie. Such a record is a duplicate of work the
    /// retirement already did, because retirement is generation-scoped; it is
    /// terminal, not an integrity error. A record for a generation that is still
    /// live must match a task or a zombie, and anything else still panics.
    fn generation_is_live(&self, cell_id: usize, generation: u64) -> bool {
        matches!(
            self.cell_owners.get(&(cell_id as u64)),
            Some(CellOwnerSlot::Live(owner, _))
                if owner.cell_id == cell_id as u64 && owner.generation == generation
        )
    }

    /// Critical Service Guard for job-control `StopOperation` (ABI §42).
    ///
    /// Refuses stopping `init`, critical cells, registered system services
    /// (`vfs`, `net`, `input`, `kms`, ...), driver role holders, or any cell
    /// carrying hardware/system authority.
    pub(crate) fn is_critical_cell(&self, root_tid: usize) -> bool {
        let Some(root) = self.tasks.get(&root_tid) else {
            return true;
        };
        if root.is_critical || crate::task::syscall::is_trusted_init(root_tid) {
            return true;
        }
        let rights = self.cell_rights(root_tid);
        if rights.block_io
            || rights.network
            || rights.supervisor
            || rights.platform
            || rights.pcie_driver
            || rights.usb_driver
            || rights.serial_port
            || rights.mmio_devices != 0
        {
            return true;
        }
        crate::cell::service_registry::is_registered_tid(root_tid)
            || crate::dev::driver_cell::owns_any_role(root_tid)
    }

    /// Current job-control stop reason for a live Cell incarnation, if stopped.
    #[cfg(test)]
    pub(crate) fn cell_stop_reason(&self, cell_id: CellId, generation: u64) -> Option<StopReason> {
        let Some(CellOwnerSlot::Live(owner, reason)) = self.cell_owners.get(&cell_id.0) else {
            return None;
        };
        (owner.cell_id == cell_id.0 && owner.generation == generation)
            .then_some(*reason)
            .flatten()
    }

    /// Whether `tid`'s live Cell incarnation is currently stopped by job control.
    pub(crate) fn is_task_cell_stopped(&self, tid: usize) -> bool {
        let Some(task) = self.tasks.get(&tid) else {
            return false;
        };
        let Some(CellOwnerSlot::Live(owner, Some(_))) = self.cell_owners.get(&task.cell_id.0)
        else {
            return false;
        };
        owner.cell_id == task.cell_id.0
            && owner.generation == task.cell_generation
            && owner.root_tid as usize == task.root_tid
    }

    /// Stop all threads of live Cell incarnation `owner` at safe stop points.
    ///
    /// - Freezes `heartbeat_deadline` into `paused_heartbeat_remaining`.
    /// - `Ready` threads leave ready queues immediately into `TaskState::Stopped`.
    /// - `Running` threads finish their in-kernel frame and park at the
    ///   user-mode return boundary (`vi_park_if_stopped_from_user`); remote
    ///   harts receive a preemption IPI.
    /// - `Blocked` threads stay `Blocked` until woken, where `push_ready`
    ///   intercepts them into `TaskState::Stopped`.
    pub(crate) fn stop_cell_incarnation(
        &mut self,
        owner: abi::cell_owner::CellOwner,
        reason: StopReason,
        now_ticks: u64,
    ) -> bool {
        let Some(CellOwnerSlot::Live(current, stop_slot)) =
            self.cell_owners.get_mut(&owner.cell_id)
        else {
            return false;
        };
        if *current != owner {
            return false;
        }
        if stop_slot.is_none() {
            *stop_slot = Some(reason);
        }
        let members = self.root_generation_member_tids(owner);
        let current_hart = crate::sched::hart_local::current_hart_id();
        let mut ipi_harts: [bool; crate::sched::smp::MAX_HARTS] =
            [false; crate::sched::smp::MAX_HARTS];
        for tid in members {
            let Some(task) = self.tasks.get_mut(&tid) else {
                continue;
            };
            if matches!(task.state, TaskState::Retiring | TaskState::Terminated) {
                continue;
            }
            if let Some(deadline) = task.heartbeat_deadline.take() {
                task.paused_heartbeat_remaining = Some(deadline.saturating_sub(now_ticks));
            }
            match task.state {
                TaskState::Ready => {
                    crate::sched::hart_local::ready::remove_from_all(tid);
                    task.state = TaskState::Stopped;
                    self.tasks.note_parked(tid, &TaskState::Stopped);
                }
                TaskState::Running => {
                    for (h, send) in ipi_harts.iter_mut().enumerate() {
                        if h != current_hart
                            && (crate::sched::hart_local::ready::current_task_id_for(h) == tid
                                || crate::sched::hart_local::ready::executing_task_id_for(h) == tid)
                        {
                            *send = true;
                        }
                    }
                }
                TaskState::Blocked { .. }
                | TaskState::Stopped
                | TaskState::Frozen { .. }
                | TaskState::Retiring
                | TaskState::Terminated => {}
            }
        }
        for (h, send) in ipi_harts.iter().enumerate() {
            if *send {
                #[cfg(target_arch = "x86_64")]
                crate::sched::smp::request_preemption(h);
                #[cfg(not(target_arch = "x86_64"))]
                crate::sched::smp::send_ipi(h);
            }
        }
        true
    }

    /// Resume a stopped live Cell incarnation `owner`.
    ///
    /// Restores paused heartbeat budgets and re-queues every `TaskState::Stopped`
    /// thread (`Blocked` threads continue waiting normally).
    pub(crate) fn continue_cell_incarnation(
        &mut self,
        owner: abi::cell_owner::CellOwner,
        now_ticks: u64,
    ) -> u32 {
        let Some(CellOwnerSlot::Live(current, stop_slot)) =
            self.cell_owners.get_mut(&owner.cell_id)
        else {
            return 0;
        };
        if *current != owner {
            return 0;
        }
        *stop_slot = None;
        let members = self.root_generation_member_tids(owner);
        let mut woken = 0u32;
        for tid in members {
            let mut wake_this = false;
            if let Some(task) = self.tasks.get_mut(&tid) {
                if matches!(task.state, TaskState::Retiring | TaskState::Terminated) {
                    continue;
                }
                if let Some(rem) = task.paused_heartbeat_remaining.take() {
                    task.heartbeat_deadline = Some(now_ticks.saturating_add(rem));
                }
                if task.state == TaskState::Stopped {
                    task.state = TaskState::Ready;
                    wake_this = true;
                }
            }
            if wake_this {
                let wake = self.push_ready(tid);
                self.pend_preempt_if_needed(wake);
                woken = woken.saturating_add(1);
            }
        }
        woken
    }

    /// Transition currently-running `tid` into `TaskState::Stopped` at the
    /// return-to-User-Mode boundary if its Cell incarnation is stopped.
    pub(crate) fn park_running_if_cell_stopped(&mut self, tid: usize, now_ticks: u64) -> bool {
        if !self.is_task_cell_stopped(tid) {
            return false;
        }
        let Some(task) = self.tasks.get_mut(&tid) else {
            return false;
        };
        if let Some(deadline) = task.heartbeat_deadline.take() {
            task.paused_heartbeat_remaining = Some(deadline.saturating_sub(now_ticks));
        }
        if task.state != TaskState::Running {
            return false;
        }
        task.state = TaskState::Stopped;
        self.tasks.note_parked(tid, &TaskState::Stopped);
        true
    }

    fn begin_root_retirement(&mut self, owner: abi::cell_owner::CellOwner) {
        #[cfg(feature = "g1-cpu-accounting")]
        crate::sched::cpu_accounting::require(crate::sched::cpu_accounting::begin_retirement(
            self, owner,
        ));
        if let Some(slot) = self.cell_owners.get_mut(&owner.cell_id) {
            *slot = CellOwnerSlot::Retiring(owner);
        }
    }
    /// Withdraw a retiring owner slot at the post-quiescence release boundary.
    ///
    /// The result is the admission invariant: callers MUST retain the matching
    /// CellId quota unless this exact `Retiring(owner)` slot became `Empty`.
    pub(crate) fn finish_root_retirement(&mut self, owner: abi::cell_owner::CellOwner) -> bool {
        #[cfg(feature = "g1-cpu-accounting")]
        if !matches!(self.cell_owners.get(&owner.cell_id),
            Some(CellOwnerSlot::Retiring(current)) if *current == owner)
        {
            return false;
        }
        #[cfg(feature = "g1-cpu-accounting")]
        if !crate::sched::cpu_accounting::require(crate::sched::cpu_accounting::finish_retirement(
            self, owner,
        )) {
            return false;
        }
        if !matches!(self.cell_owners.get(&owner.cell_id),
            Some(CellOwnerSlot::Retiring(current)) if *current == owner)
        {
            return false;
        }
        self.cell_owners.remove(&owner.cell_id);
        crate::cell::cspace::retire_cell_authority(CellId(owner.cell_id), owner.generation);
        crate::ipc::cell_session::retired(self, owner);
        true
    }

    #[cfg(not(cellos_posture = "release"))]
    pub(crate) fn clear_live_cell_owner_for_test(&mut self, owner: abi::cell_owner::CellOwner) {
        if matches!(self.cell_owners.get(&owner.cell_id),
            Some(CellOwnerSlot::Live(current, _)) if *current == owner)
        {
            self.cell_owners.remove(&owner.cell_id);
        }
    }

    /// Every Live or Retiring Cell incarnation in CellId order, for telemetry.
    /// The flag is `true` for Retiring. Reserved (unpublished) slots are not Cells yet.
    pub(crate) fn telemetry_cell_owners(
        &self,
    ) -> impl Iterator<Item = (abi::cell_owner::CellOwner, bool)> + '_ {
        self.cell_owners.values().filter_map(|slot| match slot {
            CellOwnerSlot::Live(owner, _) => Some((*owner, false)),
            CellOwnerSlot::Retiring(owner) => Some((*owner, true)),
            CellOwnerSlot::Reserved(_) => None,
        })
    }

    /// S6-1 K1: charge `hart_id`'s current task the on-CPU interval since that
    /// hart's previous pass and restamp the hart. A zombie still on the hart is
    /// charged too, and its Cell incarnation retains the interval with it.
    pub(crate) fn charge_cpu(&mut self, hart_id: usize, now: Option<u64>) {
        let delta = self.cpu_telemetry.pass(hart_id, now);
        let tid = crate::sched::hart_local::ready::current_task_id_for(hart_id);
        if delta == 0 || tid == 0 {
            return;
        }
        if let Some(task) = self.tasks.get_mut(&tid) {
            task.sched_stats.cpu_ns = task.sched_stats.cpu_ns.saturating_add(delta);
        } else if let Some(zombie) = self.zombies.iter_mut().find(|task| task.id == tid) {
            zombie.sched_stats.cpu_ns = zombie.sched_stats.cpu_ns.saturating_add(delta);
            let (cell_id, generation) = (zombie.cell_id.0, zombie.cell_generation);
            self.cpu_telemetry.retain_exited(cell_id, generation, delta);
        }
    }

    /// Snapshot every live or zombie task that belongs to `owner`'s exact
    /// generation. A zombie remains a member because its saved context can be
    /// the one still executing on another hart.
    fn root_generation_member_tids(&self, owner: abi::cell_owner::CellOwner) -> Vec<usize> {
        #[cfg(feature = "p01-trace")]
        let _semantic = crate::memory::heap::p01_owner::creation(
            None,
            crate::memory::heap::p01_owner::SCHEDULER_SHARED,
        );
        self.tasks
            .values()
            .chain(self.zombies.iter())
            .filter_map(|task| {
                (task.cell_id.0 == owner.cell_id
                    && task.cell_generation == owner.generation
                    && task.root_tid as u64 == owner.root_tid)
                    .then_some(task.id)
            })
            .collect()
    }

    /// Take one positive token representable by every syscall return ABI.
    fn take_cell_owner_watch_token(&mut self) -> Option<u64> {
        let token = self.next_cell_owner_watch;
        if token == 0 || token > MAX_RETURNABLE_OWNER_WATCH_TOKEN {
            return None;
        }
        // Never expose a token the syscall return ABI cannot carry. Saturating
        // the sequence at zero fails closed after the final valid token instead
        // of wrapping into a live token.
        self.next_cell_owner_watch = token.checked_add(1).unwrap_or(0);
        Some(token)
    }

    /// Atomically attest the receive principal and install an exact root death
    /// subscription. Only a registered watcher (see [`may_watch_owner_deaths`])
    /// serving that exact principal may subscribe; it holds no authority over
    /// other cells.
    pub fn watch_live_cell_owner(
        &mut self,
        watcher_tid: usize,
        cell_id: CellId,
        generation: u64,
    ) -> Option<(abi::cell_owner::CellOwner, u64)> {
        let watcher = self.tasks.get(&watcher_tid)?;
        if !may_watch_owner_deaths(watcher)
            || watcher.caller.cell_id != cell_id.0
            || watcher.caller.cell_generation != generation
        {
            return None;
        }
        let owner = self.resolve_live_cell_owner(cell_id, generation)?;
        let token = self.take_cell_owner_watch_token()?;
        #[cfg(feature = "p01-trace")]
        let _semantic = crate::memory::heap::p01_owner::creation(
            None,
            crate::memory::heap::p01_owner::DEATH_SHARED,
        );
        self.cell_owner_watches.insert(
            token,
            CellOwnerWatch {
                watched_root_tid: owner.root_tid as usize,
                watcher_tid,
            },
        );
        Some((owner, token))
    }

    pub fn cancel_cell_owner_watch(&mut self, watcher_tid: usize, token: u64) {
        if self
            .cell_owner_watches
            .get(&token)
            .is_some_and(|watch| watch.watcher_tid == watcher_tid)
        {
            self.cell_owner_watches.remove(&token);
        }
    }

    /// Installed owner-death subscriptions (host tests of the grant rule).
    #[cfg(test)]
    pub(crate) fn cell_owner_watch_count(&self) -> usize {
        self.cell_owner_watches.len()
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) fn publication_snapshot_counters(&self) -> (usize, usize, usize, usize) {
        (
            self.pending_grant_reap.len(),
            self.pending_vfs_holder_release.len(),
            self.pending_completion_release.len(),
            self.last_global_sweep_tick,
        )
    }

    /// Push task `id` onto the target hart's local ready queue.
    ///
    /// Single wake chokepoint for job control (ABI §42): if `id`'s live Cell
    /// incarnation is currently stopped, intercepts the wake into
    /// `TaskState::Stopped` instead of enqueuing it onto a ready queue.
    ///
    /// Call while holding SCHEDULER (lock order: SCHEDULER → per-hart ready).
    pub fn push_ready(&mut self, id: usize) -> Wake {
        if self.is_task_cell_stopped(id) {
            let now_ticks = crate::task::system_ticks() as u64;
            if let Some(task) = self.tasks.get_mut(&id) {
                if !matches!(task.state, TaskState::Retiring | TaskState::Terminated) {
                    if let Some(deadline) = task.heartbeat_deadline.take() {
                        task.paused_heartbeat_remaining = Some(deadline.saturating_sub(now_ticks));
                    }
                    task.state = TaskState::Stopped;
                    self.tasks.note_parked(id, &TaskState::Stopped);
                }
            }
            crate::sched::hart_local::ready::remove_from_all(id);
            return Wake {
                priority: 0,
                hart: 0,
            };
        }
        self.requeue_running(id)
    }

    /// Enqueue `id` directly onto its ready queue without applying the
    /// job-control stop gate. Used by `pick_next_local`'s `WdAction::Requeue`
    /// so a thread preempted mid-kernel finishes its syscall frame and parks
    /// cleanly at `vi_park_if_stopped_from_user()`.
    fn requeue_running(&mut self, id: usize) -> Wake {
        let (priority, last_hart) = self
            .tasks
            .get(&id)
            .map_or((abi::TaskPriority::Normal as u8, None), |t| {
                (t.priority, t.last_hart)
            });
        // RT tasks go back to their last RT hart, else to the least-loaded
        // online RT hart; without one (single-hart systems, e.g. QEMU without
        // -smp 2) they fall back to the current hart like everything else.
        let target_hart = if priority >= abi::TaskPriority::RealTime as u8 {
            crate::sched::smp::rt_destination(last_hart)
        } else {
            None
        }
        .unwrap_or_else(crate::sched::hart_local::current_hart_id);
        crate::sched::hart_local::ready::push_on_hart(target_hart, id, priority);
        Wake {
            priority,
            hart: target_hart,
        }
    }

    /// Pend an S-mode software interrupt if `new_priority` exceeds the priority of
    /// the task running on the **target** hart.
    ///
    /// Call this after any syscall that transitions a task from blocked → Ready
    /// so that a newly-runnable RealTime cell preempts a Normal/Background cell
    /// within the same syscall return, rather than waiting for the next timer tick.
    ///
    /// The comparison deliberately reads the target hart's running priority, not
    /// the calling hart's: `wake` names the hart [`push_ready`](Self::push_ready)
    /// chose, so a wake handled on a busy hart does not swallow the interrupt and
    /// a wake handled on an idle hart does not send a pointless IPI.
    ///
    /// The interrupt fires when the trap handler returns via `sret` and
    /// `sstatus.SIE` is restored by hardware.
    #[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
    pub fn pend_preempt_if_needed(&self, wake: Wake) {
        self.pend_preempt_on_hart(wake.hart, wake.priority);
    }

    /// Preemption notification for a destination chosen earlier (a publication
    /// reservation pins its enqueue hart; the notification must follow it even
    /// if an RT hart came online or the committing hart differs).
    #[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
    pub fn pend_preempt_on_hart(&self, target_hart: usize, new_priority: u8) {
        let target_tid = crate::sched::hart_local::ready::current_task_id_for(target_hart);
        let target_priority = if target_tid > 0 {
            self.tasks.get(&target_tid).map(|t| t.priority).unwrap_or(0)
        } else {
            0
        };
        if new_priority <= target_priority {
            return;
        }
        #[cfg(all(feature = "test-hooks", target_arch = "riscv64"))]
        crate::sched::smp::note_preempt_pend(target_hart);
        #[cfg(target_arch = "x86_64")]
        crate::sched::smp::request_preemption(target_hart);
        #[cfg(target_arch = "riscv64")]
        {
            let hart_id = crate::sched::hart_local::current_hart_id();
            if target_hart == hart_id {
                // The interrupt fires after sret restores sstatus.SIE.
                crate::arch::irq::raise_local_resched();
            } else {
                // Cross-hart IPI: SSIP fires on the target hart's next interrupt check.
                if let Some((mask, base)) = crate::sched::smp::logical_sbi_target(target_hart) {
                    let _ = hal::common::sbi::sbi_send_ipi(mask, base);
                }
            }
        }
    }
}

#[cfg(not(any(target_arch = "riscv64", target_arch = "x86_64")))]
impl Scheduler {
    pub fn pend_preempt_if_needed(&self, _wake: Wake) {
        // These targets keep timer-driven selection.
    }

    pub fn pend_preempt_on_hart(&self, _target_hart: usize, _new_priority: u8) {
        // These targets keep timer-driven selection.
    }
}

impl Scheduler {
    /// Allocate a stack pair and register a task around it.
    ///
    /// Prefer [`Self::spawn_with_stacks`] from the cell-spawn path, which already
    /// owns its stacks — calling this there allocated a second pair that was
    /// overwritten and dropped a few lines later.
    pub fn spawn(
        &mut self,
        name: &str,
        cell_id: CellId,
        allowed_drivers: alloc::vec::Vec<usize>,
    ) -> Result<usize, ViError> {
        let pages = crate::task::stack_pages_for(name);
        let kstack = crate::task::stack::Stack::new_kernel(pages)?;
        let ustack = crate::task::stack::Stack::new_user(pages)?;
        self.spawn_with_stacks(name, cell_id, allowed_drivers, kstack, ustack)
    }

    /// Register a task around stacks the caller already owns.
    ///
    /// Taking the stacks by value keeps the cell-spawn path's ordering guarantee:
    /// it allocates every per-task resource *before* touching the scheduler, so a
    /// failure unwinds through `Drop` without a half-built task ever being
    /// reachable. Allocating here as well would break that, and did — the pair
    /// this function used to allocate was overwritten by the caller's pair
    /// immediately after, so every cell spawn demanded 4 contiguous 65-frame runs
    /// and used 2.
    pub fn spawn_with_stacks(
        &mut self,
        name: &str,
        cell_id: CellId,
        allowed_drivers: alloc::vec::Vec<usize>,
        kstack: crate::task::stack::Stack,
        ustack: crate::task::stack::Stack,
    ) -> Result<usize, ViError> {
        self.spawn_with_stacks_configured(name, cell_id, allowed_drivers, kstack, ustack, |_| {})
    }

    /// Advance the task-id counter, failing closed on exhaustion.
    ///
    /// Task ids are never re-issued within one boot. That invariant is load-bearing
    /// well outside the allocator: a cached local endpoint that still names a dead
    /// tid must fail closed (`TargetGone`) rather than reach a *different* provider,
    /// the service registry treats a tid as naming exactly one task for the life of
    /// the boot, and the exact-operation IPC path binds a peer as
    /// `(tid, cell_id, generation)`. A wrapping `+= 1` would re-issue id 0 — the
    /// reserved "no provider"/"none" sentinel — and could collide with a live task.
    /// The cell/ELF path already panics on exhaustion (`task/launch.rs`); these
    /// paths must agree rather than wrap. `task::task_id_selftest` guards the
    /// resulting no-re-issue property at boot under `test-hooks`.
    fn advance_task_id(&mut self) {
        self.next_task_id = self
            .next_task_id
            .checked_add(1)
            .expect("task id space exhausted");
    }

    /// Build, configure, then publish a task while the scheduler remains locked.
    ///
    /// The callback runs after stack ownership and the default context are
    /// installed but before the task reaches any ready queue. Test-only entry
    /// shims use this to avoid exposing a half-configured task to SMP stealing.
    pub(crate) fn spawn_with_stacks_configured<F>(
        &mut self,
        name: &str,
        cell_id: CellId,
        allowed_drivers: alloc::vec::Vec<usize>,
        kstack: crate::task::stack::Stack,
        ustack: crate::task::stack::Stack,
        configure: F,
    ) -> Result<usize, ViError>
    where
        F: FnOnce(&mut Task),
    {
        let mut task = crate::memory::heap::try_box(Task::new(
            self.next_task_id,
            cell_id,
            name,
            allowed_drivers,
        ))?;
        task.state = TaskState::Ready;
        let id = task.id;

        // Stack grows DOWN. Top is at end of region.
        let stack_top = kstack.top;
        let stack_base = kstack.base;

        // Zero the usable stack pages through their kernel alias
        // (`Stack::zero_usable`): exactly the usable extent this Stack
        // reports, never a constant, so a smaller stack handed in is never
        // overrun into another cell's frames.
        kstack.zero_usable();
        #[cfg(feature = "test-hooks")]
        kstack.test_hook_prime_watermark();
        #[cfg(feature = "test-hooks")]
        ustack.test_hook_prime_watermark();

        let entry = task_entry_point as *const () as usize;
        let (_gp, _tp) = crate::task::get_kernel_gp_tp();

        let ustack_top = ustack.top;

        task.context.sp = stack_top as _;
        task.trap_frame.sepc = entry as _;
        task.trap_frame.sstatus = 0x20_u64 as _; // SPIE enabled, SPP=0 (User Mode)
        task.trap_frame.regs[2] = ustack_top as _; // sp = x2
        #[cfg(target_arch = "riscv64")]
        {
            task.context.ra = entry;
            task.context.gp = _gp;
            task.context.tp = _tp;
        }
        #[cfg(target_arch = "aarch64")]
        {
            task.context.x30 = entry as u64;
        }
        #[cfg(target_arch = "x86_64")]
        {
            task.context.rip = entry as u64;
            task.context.kernel_trap_sp = stack_top as u64;
        }
        task.kernel_stack = Some(kstack);
        task.user_stack = Some(ustack);
        configure(&mut task);

        info!(
            "Task '{}' (ID {}): Stack 0x{:X}-0x{:X}, Entry 0x{:X}",
            name, id, stack_base, stack_top, entry
        );

        #[cfg(feature = "p01-trace")]
        crate::memory::heap::p01_owner::task_backing(&task);
        {
            // Observe actual map-node allocations while its owner is locked.
            #[cfg(feature = "p01-trace")]
            let _semantic = crate::memory::heap::p01_owner::creation(
                None,
                crate::memory::heap::p01_owner::SCHEDULER_SHARED,
            );
            self.tasks.insert(id, task);
        }
        self.push_ready(id);
        self.advance_task_id();
        Ok(id)
    }

    /// Spawn a thread only after resolving the Cell's live root record.
    pub fn spawn_thread(
        &mut self,
        parent_id: usize,
        name: &str,
        entry: usize,
        arg: usize,
    ) -> Result<usize, ViError> {
        #[cfg(feature = "p01-trace")]
        if let Some(parent) = self.tasks.get(&parent_id) {
            let owner = crate::p01_resources::owner(parent);
            if crate::p01_measurement::subject(owner).is_some() {
                // Root-only capture does not certify shared-thread resources.
                crate::p01_resources::unknown(owner, 1);
                crate::p01_resources::unknown(owner, 8);
                crate::p01_measurement::invalidate(1 << 12);
            }
        }
        #[cfg(all(feature = "native-domains", cellos_wide))]
        let parent_address_space = self
            .tasks
            .get(&parent_id)
            .ok_or(ViError::PermissionDenied)?
            .address_space
            .clone();
        let (
            cell_id,
            parent_allowlist,
            parent_pku,
            parent_user_cet,
            parent_tls,
            parent_allowed_drivers,
        ) = {
            let parent = self
                .tasks
                .get(&parent_id)
                .ok_or(ViError::PermissionDenied)?;
            // Fallible clone: `Vec::clone` allocates infallibly, so a full heap would
            // halt the kernel instead of refusing the thread spawn.
            let allowed_drivers = {
                let mut drivers: Vec<usize> = Vec::new();
                drivers
                    .try_reserve_exact(parent.allowed_drivers.len())
                    .map_err(|_| ViError::OutOfMemory)?;
                drivers.extend_from_slice(&parent.allowed_drivers);
                drivers
            };
            (
                parent.cell_id,
                parent.syscall_allowlist,
                (parent.pku_key, parent.pku_value),
                parent.user_cet,
                parent.tls_base,
                allowed_drivers,
            )
        };
        let owner = self
            .cell_owners
            .get(&cell_id.0)
            .and_then(|slot| match slot {
                CellOwnerSlot::Live(owner, _) => {
                    self.resolve_live_cell_owner(cell_id, owner.generation)
                }
                _ => None,
            })
            .ok_or(ViError::PermissionDenied)?;
        #[cfg(feature = "g1-cpu-accounting")]
        crate::sched::cpu_accounting::inherit(self, owner)
            .map_err(|_| ViError::PermissionDenied)?;
        let live = self
            .tasks
            .values()
            .filter(|task| task.cell_id == cell_id && task.cell_generation == owner.generation)
            .count();
        if live >= MAX_THREADS_PER_CELL {
            log::warn!(
                "[sched] cell {:?} at thread cap ({}) — refusing spawn_thread",
                cell_id,
                MAX_THREADS_PER_CELL
            );
            crate::audit::log_event(
                crate::audit::AuditEvent::ThreadCapReached,
                &crate::audit::encode_u32x2(cell_id.0 as u32, live as u32),
            );
            return Err(ViError::OutOfMemory);
        }

        // A thread is its Cell's incarnation: it takes the Cell's generation
        // rather than minting one.
        let mut task = crate::memory::heap::try_box(Task::of_incarnation(
            self.next_task_id,
            cell_id,
            owner.generation,
            name,
            parent_allowed_drivers,
        ))?;
        task.state = TaskState::Ready;
        task.root_tid = owner.root_tid as usize;
        // No rights copy: a thread is gated on its Cell's record
        // (`cell_rights` via `root_tid`), so it can never outlive a revoke.
        task.syscall_allowlist = parent_allowlist;
        task.pku_key = parent_pku.0;
        task.pku_value = parent_pku.1;
        // The parent's CET-IBT configuration, never its saved tracker state:
        // the new thread has not taken an indirect branch yet.
        #[cfg(target_arch = "x86_64")]
        {
            task.user_cet = parent_user_cet & !crate::hal::cet::USER_CET_STATE_BITS;
        }
        #[cfg(not(target_arch = "x86_64"))]
        let _ = parent_user_cet;
        #[cfg(all(feature = "native-domains", cellos_wide))]
        {
            task.address_space = parent_address_space;
        }
        let id = task.id;

        // The thread's stacks are billed to its incarnation before any frame is
        // taken; each stack's run holds its bytes and refunds them when its
        // frames return to the allocator, so a refusal leaves nothing charged
        // and nothing allocated.
        let pages = crate::task::stack_pages_for(name);
        let kernel_bytes = crate::task::stack::Stack::kernel_reserved_bytes(pages);
        let user_bytes = crate::task::stack::Stack::user_reserved_bytes(pages);
        let charge = crate::memory::cell_quota::Charge::of(&task);
        let take = |bytes| {
            crate::memory::cell_quota::Reservation::take(
                charge,
                crate::memory::cell_quota::Account::Memory,
                bytes,
            )
        };
        let (Ok(kcharge), Ok(ucharge)) = (take(kernel_bytes), take(user_bytes)) else {
            log::warn!(
                "[sched] cell {:?} cannot afford thread stacks ({} bytes, {} in use) — refusing spawn_thread",
                cell_id,
                kernel_bytes + user_bytes,
                crate::memory::cell_quota::in_use(cell_id)
            );
            return Err(ViError::OutOfMemory);
        };
        let kstack = crate::task::stack::Stack::new_kernel_billed(pages, kcharge)?;
        let ustack = crate::task::stack::Stack::new_user_billed(pages, ucharge)?;

        #[cfg(all(feature = "native-domains", cellos_wide))]
        if let crate::task::tcb::TaskAddressSpace::Domain(space) = &task.address_space {
            if let Err(error) = space.map_existing_task_stacks(&kstack, &ustack) {
                log::warn!(
                    "[sched] cell {:?} cannot map thread stacks into its domain: {:?}",
                    cell_id,
                    error
                );
                // Dropping (or quarantining) the stacks refunds their charge
                // when their frames are freed.
                if matches!(
                    error,
                    crate::memory::address_space::AddressSpaceError::InvalidationUnacknowledged
                ) {
                    // The rollback could not confirm the tag's invalidation, so a
                    // remote hart may still resolve these stack addresses: handing
                    // the backing to the allocator now would let it be reused
                    // under a live translation. The memory layer retained the
                    // tables it owns; these frames are this caller's, quarantined
                    // behind the tag (counted, logged) until a later epoch
                    // confirms it.
                    let pages = kstack.pages + ustack.pages;
                    #[cfg(feature = "p01-trace")]
                    if let Some(owner) = self
                        .tasks
                        .get(&parent_id)
                        .map(|task| crate::p01_resources::owner(task))
                        .or_else(|| crate::p01_resources::owner_for_tid(parent_id))
                    {
                        for stack in [&kstack, &ustack] {
                            if let Some((base, frames)) = stack.frames() {
                                crate::p01_retained::begin(
                                    Some(owner),
                                    base,
                                    frames,
                                    crate::p01_retained::Reason::ThreadStackForget,
                                );
                            }
                        }
                        let bytes = (kstack.allocated_bytes() + ustack.allocated_bytes()) as u64;
                        let token = crate::p01_resources::obligation(owner, 1, bytes);
                        crate::p01_resources::finish(token, 5);
                        crate::p01_resources::retained(owner, 1);
                    }
                    log::error!(
                        "[sched] cell {:?} thread stacks withheld from the allocator: {} frame(s) quarantined until the tag's invalidation is confirmed",
                        cell_id,
                        pages
                    );
                    crate::task::stack::Stack::retire_behind_tag(space.asid(), [kstack, ustack]);
                }
                return Err(ViError::OutOfMemory);
            }
        }
        #[cfg(all(feature = "native-domains", cellos_wide))]
        if matches!(
            task.address_space,
            crate::task::tcb::TaskAddressSpace::Domain(_)
        ) {
            task.has_dynamic_stack_mapping = true;
        }

        let user_stack_top = ustack.top;
        let stack_base = kstack.base;

        // Through the frames' kernel alias, never the user stack's USER VA.
        kstack.zero_usable();
        ustack.zero_usable();

        #[cfg(feature = "test-hooks")]
        kstack.test_hook_prime_watermark();
        #[cfg(feature = "test-hooks")]
        ustack.test_hook_prime_watermark();

        task.kernel_stack = Some(kstack);
        task.user_stack = Some(ustack);
        crate::task::prime_user_mode_entry(&mut task, entry, arg);
        crate::task::tls::inherit_from(&mut task, parent_tls);

        info!(
            "Thread '{}' (ID {}): KStack 0x{:X}-0x{:X}, UStackTop 0x{:X}, Entry 0x{:X}, Arg 0x{:X}",
            name,
            id,
            stack_base,
            task.kernel_stack
                .as_ref()
                .map(|stack| stack.top)
                .unwrap_or(0),
            user_stack_top,
            entry,
            arg
        );

        #[cfg(feature = "p01-trace")]
        crate::memory::heap::p01_owner::task_backing(&task);
        {
            #[cfg(feature = "p01-trace")]
            let _semantic = crate::memory::heap::p01_owner::creation(
                None,
                crate::memory::heap::p01_owner::SCHEDULER_SHARED,
            );
            self.tasks.insert(id, task);
        }
        self.push_ready(id);
        self.advance_task_id();
        Ok(id)
    }

    /// Consume one trap-captured fault after the trap path has changed
    /// allocation attribution to the kernel. The fixed record protects the
    /// fault funnel from heap work; this scheduler-side operation may use the
    /// ordinary retirement vectors and locks.
    ///
    /// A task ID alone is not sufficient because CellId slots are reusable. A
    /// matching zombie is an idempotent terminal handoff: a selected Context
    /// may fault after its root already moved the exact generation out of
    /// `tasks`, but a mismatched generation remains a fatal integrity error.
    pub fn retire_deferred_fault(&mut self, fault: crate::sched::hart_local::DeferredFault) {
        assert!(
            fault.is_trap_proven_user_fault(),
            "[fault] deferred handoff lacks trap-proven U-mode origin"
        );

        let matches_fault = self.tasks.get(&fault.tid).is_some_and(|task| {
            task.cell_id.0 as usize == fault.cell_id && task.cell_generation == fault.generation
        });
        if !matches_fault {
            let already_retired = self.zombies.iter().any(|task| {
                task.id == fault.tid
                    && task.cell_id.0 as usize == fault.cell_id
                    && task.cell_generation == fault.generation
            });
            if already_retired {
                // A selected Context may take a deferred fault after its root
                // already retired it. The matching zombie is terminal state,
                // not an invalid cross-generation handoff.
                return;
            }
            if !self.generation_is_live(fault.cell_id, fault.generation) {
                log::info!(
                    "[fault] cell {} generation {} is already retired; deferred fault for task {} dropped",
                    fault.cell_id,
                    fault.generation,
                    fault.tid,
                );
                return;
            }
            panic!(
                "[fault] invalid deferred handoff: cell={} generation={} task={} cause={:#x} pc={:#x} addr={:#x}",
                fault.cell_id,
                fault.generation,
                fault.tid,
                fault.cause,
                fault.pc,
                fault.fault_addr,
            );
        }

        // The `[fault] Cell` prefix is consumed by the QEMU smoke gate.  Keep
        // diagnostics scalar-only: cloning `Task::name` in trap context can
        // re-enter the exhausted Cell allocator.
        log::error!(
            "[fault] Cell {} (task {} generation {}) terminated: cause={:#x} pc={:#x} addr={:#x}",
            fault.cell_id,
            fault.tid,
            fault.generation,
            fault.cause,
            fault.pc,
            fault.fault_addr,
        );
        crate::audit::log_event(
            crate::audit::AuditEvent::CellFault,
            &crate::audit::encode_u32x2(fault.cell_id as u32, fault.cause as u32),
        );
        // Phase 13 init-death record: the faulting pc of init's generation
        // (root or worker) names the reason when init's root retires below.
        if let Some(root_tid) = self
            .tasks
            .get(&fault.tid)
            .map(|task| task.root_tid)
            .filter(|&root_tid| crate::task::syscall::is_trusted_init(root_tid))
        {
            crate::cell::init_death::stage_fault(root_tid, fault.pc);
        }
        // D07 / N03: Unhandled user fault from ANY thread (worker or root) routes to
        // the exact live owner and triggers whole-generation retirement.
        let live_owner = self
            .tasks
            .get(&fault.tid)
            .and_then(|task| self.resolve_live_cell_owner(task.cell_id, task.cell_generation));
        if let Some(owner) = live_owner {
            self.retire_cell_incarnation_participants(owner, fault.tid, usize::MAX);
        }
        self.exit_task(fault.tid, usize::MAX);
    }

    /// Consume one clean `Exit` captured before the caller surrendered its Cell
    /// allocation attribution.  The scheduler owns root classification, so a
    /// worker remains task-local while a root enters the established quiescent
    /// generation-retirement funnel.
    pub fn retire_deferred_exit(&mut self, exit: crate::sched::hart_local::DeferredExit) {
        let matches_exit = self.tasks.get(&exit.tid).is_some_and(|task| {
            task.cell_id.0 as usize == exit.cell_id && task.cell_generation == exit.generation
        });
        if !matches_exit {
            let already_retired = self.zombies.iter().any(|task| {
                task.id == exit.tid
                    && task.cell_id.0 as usize == exit.cell_id
                    && task.cell_generation == exit.generation
            });
            if already_retired {
                return;
            }
            if !self.generation_is_live(exit.cell_id, exit.generation) {
                log::info!(
                    "[task] cell {} generation {} is already retired; deferred Exit for task {} dropped",
                    exit.cell_id,
                    exit.generation,
                    exit.tid,
                );
                return;
            }
            panic!(
                "[task] invalid deferred Exit: cell={} generation={} task={}",
                exit.cell_id, exit.generation, exit.tid
            );
        }

        if self
            .tasks
            .get(&exit.tid)
            .is_some_and(|task| task.state == TaskState::Retiring)
        {
            return;
        }

        if let Some(task) = self.tasks.get_mut(&exit.tid) {
            task.exit_code = Some(exit.code);
        }
        crate::audit::log_event(
            crate::audit::AuditEvent::CellExit,
            &crate::audit::encode_u32x2(exit.tid as u32, exit.code as u32),
        );
        log::info!(
            "Syscall::Exit: task {} exited with code {}",
            exit.tid,
            exit.code
        );
        self.exit_task(exit.tid, exit.code);
    }

    /// Retire all participants of a Cell incarnation upon whole-Cell retirement
    /// (triggered by clean root exit, unhandled user fault on root or worker, or authorized stop).
    pub(crate) fn retire_cell_incarnation_participants(
        &mut self,
        owner: abi::cell_owner::CellOwner,
        trigger_tid: usize,
        exit_reason: usize,
    ) {
        // A root or unhandled worker fault terminates the whole generation. Mark it retiring
        // before selecting members so neither thread creation nor owner
        // attestation can race the teardown.
        self.begin_root_retirement(owner);
        // The verdict's readers are the root's subscribers now, before any
        // member or the root itself drains them in `exit_task`.
        let recorded = with_death_subscribers_of(owner.root_tid as usize, |watchers| {
            crate::cell::retirement_verdict::open(owner, watchers)
        });
        if !recorded {
            log::warn!(
                "[task] retirement verdict table full of pending records: cell={} generation={} root={} unrecorded",
                owner.cell_id,
                owner.generation,
                owner.root_tid,
            );
        }
        crate::ipc::cell_session::retiring(self, owner, exit_reason);
        let live_members: Vec<usize> = self
            .tasks
            .iter()
            .filter_map(|(&member_tid, task)| {
                (member_tid != trigger_tid
                    && task.cell_id.0 == owner.cell_id
                    && task.cell_generation == owner.generation
                    && task.root_tid as u64 == owner.root_tid)
                    .then_some(member_tid)
            })
            .collect();
        for member_tid in live_members {
            self.exit_task(member_tid, exit_reason);
        }
        // A worker can already be a zombie while its saved context remains
        // current on a remote hart. Snapshot both tables after every live
        // member has entered the same retirement funnel so its resources,
        // owner slot, and CellId all share one post-switch release point.
        let members = self.root_generation_member_tids(owner);
        // A member that exited before its root may still have task-local
        // cleanup queued. Transfer it to the generation funnel so no
        // remaining grant, pin, IOMMU mapping, BDF, VM, or VFS lease is
        // released ahead of this retirement's switch completion.
        self.pending_grant_reap
            .retain(|pending_tid| !members.contains(pending_tid));
        self.pending_vfs_holder_release
            .retain(|pending_tid| !members.contains(pending_tid));
        {
            #[cfg(feature = "p01-trace")]
            let _semantic = crate::memory::heap::p01_owner::creation(
                None,
                crate::memory::heap::p01_owner::SCHEDULER_SHARED,
            );
            self.pending_root_retirements.push(RootRetirement {
                owner,
                member_tids: members,
                zombies: Vec::new(),
                waiter_wakes: Vec::new(),
                requested_switch_completion: [0; crate::sched::smp::MAX_HARTS],
                remote_hart_mask: 0,
            });
            crate::task::note_housekeeping();
        }
    }

    /// Retire a task: move it to the zombie list, purge ready queues, unblock
    /// senders stuck on it, and defer `Wait`-er wakeup until the saved context
    /// is no longer selected or executing on any hart.
    ///
    /// `exit_reason` is delivered to waiters as their `reply_value` — the exit
    /// code for a clean `Exit`, or `usize::MAX` for a fault / force-kill.
    /// Centralizing terminal status here keeps all death paths (clean `Exit`,
    /// `ForceExit`, and hardware faults) consistent; the reaper alone publishes
    /// completion to waiters after the cross-hart quiescence proof.
    pub fn exit_task(&mut self, tid: usize, exit_reason: usize) {
        // A deferred fault can arrive from a Context whose root retirement
        // already marked it terminal. Its task record stays in `tasks` until
        // every remote switch completes; do not run terminal cleanup twice.
        if self
            .tasks
            .get(&tid)
            .is_some_and(|task| task.state == TaskState::Retiring)
        {
            return;
        }
        // Phase 13: trusted init's root is retiring. Write the `[init-death]`
        // record and publish reset/halt here, under SCHEDULER; `yield_cpu`
        // carries the action out once this lock is released.
        if crate::task::syscall::is_trusted_init(tid) {
            if let Some(task) = self.tasks.get(&tid) {
                crate::cell::init_death::record(
                    tid,
                    task.cell_id.0,
                    task.cell_generation,
                    exit_reason,
                );
            }
        }
        #[cfg(feature = "p01-trace")]
        if let Some(task) = self.tasks.get(&tid) {
            crate::p01_resources::terminal(task);
            let owner = crate::p01_resources::owner(task);
            if task.caller.current.is_some() || task.current_async_op != 0 {
                crate::p01_resources::unknown(owner, 4);
            } else {
                crate::p01_resources::checked(owner, 4);
            }
        }
        if let Some(task) = self.tasks.get_mut(&tid) {
            task.exit_code = Some(exit_reason);
        }
        // A task can die before consuming its staged or inherited argv. Both
        // live on the task record, so release them here rather than waiting for
        // the reaper: a zombie may sit unreaped while its command line occupies
        // kernel memory.
        if let Some(task) = self.tasks.get_mut(&tid) {
            task.staged_argv = None;
            task.inherited_argv = None;
        }
        // A dying waiter must not leave a queue entry behind: a later wake on the
        // same key would otherwise spend a wake slot on a task that no longer waits.
        crate::ipc::futex::on_task_leaves_wait(tid);
        // A dying owner must cancel or indeterminate its queued/dispatched operations.
        crate::task::async_ipc::on_owner_exits(self, tid);
        // A dying pipe owner must not leave an endpoint behind either: closing its
        // ends is what turns a faulted writer into an EOF for its readers.
        let owned: alloc::vec::Vec<crate::ipc::pipe::PipeHandle> = self
            .tasks
            .get(&tid)
            .map(|task| task.pipe_handles.iter().copied().collect())
            .unwrap_or_default();
        if !owned.is_empty() {
            crate::ipc::pipe::on_task_leaves(tid, &owned);
            if let Some(task) = self.tasks.get_mut(&tid) {
                task.pipe_handles.clear();
            }
        }
        #[cfg(all(feature = "test-hooks", target_arch = "aarch64"))]
        {
            let is_test_root = self.tasks.get(&tid).is_some_and(|t| {
                t.root_tid == tid && (t.name == "vfs-test" || t.name == "app-vfs-test")
            });
            if is_test_root {
                crate::qemu_exit(exit_reason == 0);
            }
        }

        let root_owner = self.tasks.get(&tid).and_then(|task| {
            (task.root_tid == tid)
                .then(|| self.resolve_live_cell_owner(task.cell_id, task.cell_generation))?
        });
        if let Some(owner) = root_owner {
            self.retire_cell_incarnation_participants(owner, tid, exit_reason);
        }
        let (dead_caller, retiring_member) = self
            .tasks
            .get(&tid)
            .map(|task| {
                let retiring_member = matches!(
                    self.cell_owners.get(&task.cell_id.0),
                    Some(CellOwnerSlot::Retiring(owner))
                        if owner.cell_id == task.cell_id.0
                            && owner.generation == task.cell_generation
                            && owner.root_tid as usize == task.root_tid
                );
                ((task.cell_id.0, task.cell_generation), retiring_member)
            })
            .unwrap_or(((0, 0), false));
        // Keep retiring root members in the dispatch table through remote
        // quiescence. A stale Context can still trap on another hart during
        // this interval, and syscall dispatch must identify it as retiring
        // rather than falling back to early-boot/kernel authority.
        if retiring_member {
            if let Some(task) = self.tasks.get_mut(&tid) {
                task.state = TaskState::Retiring;
            }
        }

        // A dead VFS watcher cannot retain subscriptions after its task-local
        // state is removed. Exact watcher matching preserves other tokens.
        self.cell_owner_watches
            .retain(|_, watch| watch.watcher_tid != tid);

        // Scheduler exit is the terminal lifecycle funnel for clean exits,
        // faults, watchdogs, and hot-swap retirement. Clear any replacement
        // authority before the TID can disappear. Callers hold SCHEDULER, so
        // this preserves the global SCHEDULER -> SWAP_CEILINGS lock order.
        crate::cell::hotswap::clear_swap_ceiling(tid);

        // The task keeps its queue handle until reap, like the rest of its state:
        // the queue is shared by the Cell's threads and p01 accounting checks it
        // at `prepare_drop`. Only the rare TIMER-wait exit pays a clone.
        let timer_release = self.tasks.get_mut(&tid).and_then(|task| {
            let wait = task.completion_wait.take()?;
            if wait.source != abi::completion::source::TIMER {
                return None;
            }
            task.completion
                .as_ref()
                .map(|queue| (tid, queue.clone(), wait.slot))
        });
        if let Some(release) = timer_release {
            #[cfg(feature = "p01-trace")]
            let _semantic = crate::memory::heap::p01_owner::creation(
                None,
                crate::memory::heap::p01_owner::SCHEDULER_SHARED,
            );
            self.pending_completion_release.push(release);
            crate::task::note_housekeeping();
        }

        // A thread's stacks stay billed until their frames are freed at reap
        // (`FrameRun` refunds them), whichever path the thread died by.
        if let Some(t) = self.tasks.get_mut(&tid) {
            #[cfg(feature = "test-hooks")]
            crate::task::maybe_emit_exit_stack_baseline(
                &t.name,
                t.kernel_stack.as_ref(),
                t.user_stack.as_ref(),
            );
            // The queued death notices die with the task, before it becomes a
            // zombie.
            release_pending_deaths(t);
        }

        // Free the dying cell's address space NOW (unmap its segment VAs) so a
        // respawn can reuse the fixed VA and the load-time overwrite guard only
        // ever sees LIVE cells' mappings. Frames are freed lazily at reap.
        // A remote root member may still be executing its saved context. Its
        // address space remains mapped until the retirement IPI is acknowledged
        // and the member has switched away; task reaping then drops it safely.
        if !retiring_member {
            if let Some(t) = self.tasks.get(&tid) {
                if let Some(seg) = &t.segment_mem {
                    seg.eager_unmap();
                }
            }
        }

        // Async-future safety: terminal tasks must not remain in the poll set.
        // Retiring root members stay in `tasks` as dispatch-visible tombstones,
        // but `TaskState::Retiring` is not polled and they move to zombies only
        // after the remote switch-completion proof.
        if !retiring_member {
            if let Some(task) = self.tasks.remove(&tid) {
                crate::task::async_ipc::forget_task(self, &task);
                #[cfg(feature = "p01-trace")]
                let _semantic = crate::memory::heap::p01_owner::creation(
                    None,
                    crate::memory::heap::p01_owner::SCHEDULER_SHARED,
                );
                self.cpu_telemetry.retain_exited(
                    task.cell_id.0,
                    task.cell_generation,
                    task.sched_stats.cpu_ns,
                );
                self.zombies.push(task);
                crate::task::note_housekeeping();
            }
        }
        if !retiring_member {
            #[cfg(feature = "p01-trace")]
            let _semantic = crate::memory::heap::p01_owner::creation(
                None,
                crate::memory::heap::p01_owner::SCHEDULER_SHARED,
            );
            self.pending_vfs_holder_release.push(tid);
            crate::task::note_housekeeping();
        }

        // Clear service routes and Driver Cell roles under the publication
        // transaction lock. A racing registration therefore completes before
        // exact-TID teardown, never leaving a dead service route behind.
        crate::dev::driver_cell::deregister_all_for(tid);

        // Remove from every hart's ready queue if present.
        crate::sched::hart_local::ready::remove_from_all(tid);

        // Keep raw one-way Send's existing sender wake semantics. Bounded RPC
        // waiters are completed separately below, without broad masked-Recv
        // wakes or an implication that dispatched work had no side effects.
        let mut to_wake = Vec::new();
        for (id, task) in self.tasks.iter_mut() {
            if let TaskState::Blocked {
                wait: WaitKind::Send { target, .. },
                ..
            } = task.state
            {
                if target == tid {
                    task.state = TaskState::Ready;
                    // The Send handler resumes inside the kernel and reads
                    // reply_value; trap a0 alone would be overwritten on return.
                    task.reply_value = Some(usize::MAX);
                    task.trap_frame.regs[10] = usize::MAX as _; // error return: target gone
                    to_wake.push(*id);
                }
            }
            if task.caller.current == Some(tid)
                && (task.caller.cell_id, task.caller.cell_generation) == dead_caller
            {
                // A live VFS holder may still be using the raw GrantSlice
                // pointer. Mark precisely its holder+owner+generation lease
                // pending revoke, but retain the task context and pin until it
                // completes the reply or drops the request at a public receive.
                let release = VfsLeaseRelease {
                    holder_tid: *id,
                    grant_owner: tid,
                    request_generation: task.caller.request_generation,
                };
                if crate::memory::pin::mark_vfs_lease_pending_revoke(
                    release.holder_tid,
                    release.grant_owner,
                    release.request_generation,
                ) {
                    log::info!(
                        "[grant] owner {tid} pending-revoked VFS lease holder={} request={}",
                        release.holder_tid,
                        release.request_generation
                    );
                } else if task.current_async_op == 0 {
                    // Retain bounded caller/token context as a tombstone until
                    // the next receive, so a late plain Send cannot fall through
                    // to a reused caller's raw mailbox. Legacy state has no pin.
                    task.clear_current_caller_context();
                }
            }
        }
        for id in to_wake {
            self.push_ready(id);
        }
        crate::task::async_ipc::owner_died(self, tid, dead_caller.0, dead_caller.1);
        crate::task::async_ipc::peer_died(self, tid, dead_caller.0, dead_caller.1);

        // Deliver NotifyOnExit death notifications. The subscriber map, its
        // nested vectors, and pending-death storage are scheduler-owned. Their
        // complete allocate/drop lifetimes stay under kernel attribution even
        // when ForceExit runs in another Cell context.
        drain_death_subscribers(tid, |w| {
            let mut wake = false;
            if let Some(wt) = self.tasks.get_mut(&w) {
                // A retiring watcher cannot consume another notification. In
                // particular, a self-watch must not recreate kernel-funded
                // pending storage after exit_task destroyed it above.
                if matches!(wt.state, TaskState::Retiring | TaskState::Terminated) {
                    return;
                }
                if matches!(
                    wt.state,
                    TaskState::Blocked {
                        wait: WaitKind::Recv { .. },
                        ..
                    }
                ) {
                    // The actual userspace write occurs when Recv resumes.
                    wt.set_received_caller_context(tid, dead_caller.0, dead_caller.1);
                    wt.pending_exit_reason = Some(exit_reason);
                    wt.state = TaskState::Ready;
                    wake = true;
                } else {
                    queue_pending_death(wt, tid, exit_reason);
                }
            }
            if wake {
                self.push_ready(w);
            }
        });

        // A receive masked to exactly this task can never be satisfied once it
        // is gone. Complete it through the same death lane as a watcher (the
        // reason lands in the receive buffer), unless a NotifyOnExit delivery
        // above already woke that receiver. Wildcard receives are untouched.
        let masked_receivers: Vec<usize> = self
            .tasks
            .iter()
            .filter_map(|(&id, task)| {
                matches!(task.state, TaskState::Blocked { wait: WaitKind::Recv { mask, .. }, .. } if mask == tid).then_some(id)
            })
            .collect();
        for receiver in masked_receivers {
            if let Some(task) = self.tasks.get_mut(&receiver) {
                task.set_received_caller_context(tid, dead_caller.0, dead_caller.1);
                task.pending_exit_reason = Some(exit_reason);
                task.state = TaskState::Ready;
            }
            self.push_ready(receiver);
        }

        // Owner watches are token-indexed and use a distinct delivery lane.
        // Backend receives are masked to a service TID, so only a wildcard VFS
        // public receive may wake for this event; masked receives leave it queued.
        let owner_watchers: Vec<(u64, usize)> = self
            .cell_owner_watches
            .iter()
            .filter_map(|(&token, watch)| {
                (watch.watched_root_tid == tid).then_some((token, watch.watcher_tid))
            })
            .collect();
        let mut woken_owner_watchers = Vec::new();
        for (token, watcher) in owner_watchers {
            self.cell_owner_watches.remove(&token);
            if let Some(task) = self.tasks.get_mut(&watcher) {
                #[cfg(feature = "p01-trace")]
                crate::memory::heap::p01_owner::runtime_vec(
                    &task.pending_owner_deaths,
                    crate::p01_resources::owner(task),
                    crate::memory::heap::p01_owner::DEATH_QUEUE,
                );
                #[cfg(feature = "p01-trace")]
                let _semantic = crate::memory::heap::p01_owner::creation(
                    Some(crate::p01_resources::owner(task)),
                    crate::memory::heap::p01_owner::DEATH_QUEUE,
                );
                task.pending_owner_deaths.push((token, tid, exit_reason));
                #[cfg(feature = "p01-trace")]
                drop(_semantic);
                #[cfg(feature = "p01-trace")]
                crate::memory::heap::p01_owner::runtime_vec(
                    &task.pending_owner_deaths,
                    crate::p01_resources::owner(task),
                    crate::memory::heap::p01_owner::DEATH_QUEUE,
                );
                if matches!(
                    task.state,
                    TaskState::Blocked { wait: WaitKind::Recv { mask, .. }, .. }
                        if Task::owner_death_matches_receive_mask(mask)
                ) {
                    task.set_received_caller_context(tid, dead_caller.0, dead_caller.1);
                    task.state = TaskState::Ready;
                    woken_owner_watchers.push(watcher);
                }
            }
        }
        for watcher in woken_owner_watchers {
            self.push_ready(watcher);
        }

        // Worker exit is task-local. Root-member resources and CellId-wide
        // resources are released only by the deferred retirement funnel after
        // completed context-switch proof.
        if root_owner.is_none() && !retiring_member {
            #[cfg(feature = "p01-trace")]
            let _semantic = crate::memory::heap::p01_owner::creation(
                None,
                crate::memory::heap::p01_owner::SCHEDULER_SHARED,
            );
            self.pending_grant_reap.push(tid);
            crate::task::note_housekeeping();
        }
    }

    /// Remove and return zombies whose saved context is neither selected nor
    /// executing on any hart. Scheduler selection is published before the raw
    /// switch, so both ownership identities are part of the liveness proof.
    ///
    /// The caller MUST drop the returned tasks OUTSIDE the SCHEDULER lock: dropping
    /// a `Box<Task>` runs `Stack::drop`, which locks `FRAME_ALLOCATOR` and unmaps
    /// via `KERNEL_ROOT`; doing that while holding `SCHEDULER` would invert the lock
    /// order. Returning the tasks (cheap pointer moves) keeps the lock window tiny.
    ///
    /// This is what actually frees a dead cell's kernel + user stack frames (the
    /// largest per-cell allocation) — without it, zombies accumulate forever and
    /// `Stack::drop` never runs (every cell death leaked its stacks).
    pub(crate) fn take_reapable_zombies(&mut self) -> Vec<ReapedTask> {
        if self.zombies.is_empty() {
            return Vec::new();
        }

        let mut keep = Vec::new();
        let mut reap = Vec::new();
        for mut z in core::mem::take(&mut self.zombies) {
            let retained_by_root_retirement = self
                .pending_root_retirements
                .iter()
                .any(|retirement| retirement.member_tids.contains(&z.id));
            if crate::sched::hart_local::ready::any_hart_running(z.id)
                || retained_by_root_retirement
            {
                keep.push(z);
            } else {
                let waiter_wakes = Self::take_waiters_after_quiescence(&mut z);
                reap.push(ReapedTask {
                    task: z,
                    waiter_wakes,
                });
            }
        }
        self.zombies = keep;
        reap
    }

    /// Detach a quiescent task's waiters for publication after resource teardown.
    fn take_waiters_after_quiescence(task: &mut crate::task::tcb::Task) -> Vec<(usize, usize)> {
        let exit_reason = task.exit_code.unwrap_or(0);
        core::mem::take(&mut task.waiters)
            .into_iter()
            .map(|waiter_id| (waiter_id, exit_reason))
            .collect()
    }

    /// Publish waits only after the target task's resources have been released.
    pub(crate) fn release_waiters_after_resource_drop(
        &mut self,
        waiter_wakes: Vec<(usize, usize)>,
    ) {
        for (waiter_id, exit_reason) in waiter_wakes {
            if self.tasks.get(&waiter_id).is_some_and(|waiter| {
                matches!(
                    waiter.state,
                    TaskState::Blocked {
                        wait: WaitKind::Join { .. },
                        ..
                    }
                )
            }) {
                if let Some(waiter) = self.tasks.get_mut(&waiter_id) {
                    waiter.state = TaskState::Ready;
                    waiter.reply_value = Some(exit_reason);
                }
                self.push_ready(waiter_id);
            }
        }
    }
    /// Whether `yield_cpu` still has housekeeping to drain.
    pub(crate) fn housekeeping_pending(&self) -> bool {
        !self.zombies.is_empty()
            || !self.pending_grant_reap.is_empty()
            || !self.pending_root_retirements.is_empty()
            || !self.pending_vfs_holder_release.is_empty()
            || !self.pending_vfs_context_release.is_empty()
            || !self.pending_completion_release.is_empty()
    }

    /// Take task IDs whose resources can be reaped outside SCHEDULER. A task
    /// remains pending until its outgoing saved context has stopped executing
    /// and every DMA publication reservation has committed or rolled back.
    pub fn take_pending_grant_reap(&mut self) -> Vec<usize> {
        let mut reap = Vec::new();
        self.pending_grant_reap.retain(|tid| {
            if crate::sched::hart_local::ready::any_hart_running(*tid)
                || crate::task::syscall::dma_publication_in_flight(*tid)
            {
                true
            } else {
                reap.push(*tid);
                false
            }
        });
        reap
    }

    /// Return root retirements only after every member has left every hart and
    /// each remote hart that selected or executed a member has completed its raw
    /// context switch. The owner slot remains `Retiring` while this returns
    /// nothing, so neither quota nor CellId reuse can race a selected Context.
    pub(crate) fn take_quiescent_root_retirements(&mut self) -> Vec<RootRetirement> {
        let current_hart = crate::sched::hart_local::current_hart_id();
        let mut ready = Vec::new();
        let mut pending = Vec::new();
        for mut retirement in core::mem::take(&mut self.pending_root_retirements) {
            let mut members_live = false;
            #[cfg(feature = "g1-cpu-accounting")]
            if !crate::sched::cpu_accounting::quiescent(self, retirement.owner) {
                members_live = true;
            }
            for hart in 0..crate::sched::smp::MAX_HARTS {
                // Read selection before execution. Switch completion publishes
                // executing (Release) before clearing selection (Release), so
                // these Acquire loads cannot observe a false quiescent gap.
                let selected = crate::sched::hart_local::ready::selected_task_id_for(hart);
                let current = crate::sched::hart_local::ready::current_task_id_for(hart);
                let executing = crate::sched::hart_local::ready::executing_task_id_for(hart);
                let outgoing =
                    crate::sched::hart_local::ready::outgoing_context_save_task_id_for(hart);
                if retirement.member_tids.contains(&selected)
                    || retirement.member_tids.contains(&current)
                    || retirement.member_tids.contains(&executing)
                    || retirement.member_tids.contains(&outgoing)
                {
                    members_live = true;
                    if hart != current_hart
                        && (retirement.requested_switch_completion[hart] == 0
                            || crate::sched::smp::retirement_switch_completed(
                                hart,
                                retirement.requested_switch_completion[hart],
                            ))
                    {
                        // A completed epoch while the member is still live only
                        // proves a switch *into* (or back to) that member. Arm a
                        // fresh epoch so release waits for its eventual switch-away.
                        retirement.requested_switch_completion[hart] =
                            crate::sched::smp::request_retirement_switch(hart);
                        retirement.remote_hart_mask |= 1u64.checked_shl(hart as u32).unwrap_or(0);
                    }
                }
            }
            let completed = retirement
                .requested_switch_completion
                .iter()
                .enumerate()
                .all(|(hart, &epoch)| crate::sched::smp::retirement_switch_completed(hart, epoch));
            let dma_publication_in_flight = retirement
                .member_tids
                .iter()
                .any(|tid| crate::task::syscall::dma_publication_in_flight(*tid));
            if !members_live && completed && !dma_publication_in_flight {
                // Retiring members remain in `tasks` until this exact
                // quiescence boundary so a stale remote Context is visibly
                // terminal to syscall dispatch. Move those records and any
                // pre-existing matching zombies together before resources or
                // the owner slot can be released.
                let mut retirement_zombies = Vec::new();
                for member_tid in &retirement.member_tids {
                    if let Some(mut task) = self.tasks.remove(member_tid) {
                        crate::task::async_ipc::forget_task(self, &task);
                        self.cpu_telemetry.retain_exited(
                            task.cell_id.0,
                            task.cell_generation,
                            task.sched_stats.cpu_ns,
                        );
                        retirement
                            .waiter_wakes
                            .extend(Self::take_waiters_after_quiescence(&mut task));
                        retirement_zombies.push(*task);
                    }
                }
                let mut other_zombies = Vec::new();
                for mut zombie in core::mem::take(&mut self.zombies) {
                    if retirement.member_tids.contains(&zombie.id) {
                        retirement
                            .waiter_wakes
                            .extend(Self::take_waiters_after_quiescence(&mut zombie));
                        retirement_zombies.push(*zombie);
                    } else {
                        other_zombies.push(zombie);
                    }
                }
                self.zombies = other_zombies;
                retirement.zombies = retirement_zombies;
                ready.push(retirement);
            } else {
                pending.push(retirement);
            }
        }
        self.pending_root_retirements = pending;
        ready
    }

    /// Take holders proven no longer current, then release all of each
    /// holder's leases outside the scheduler lock.
    pub fn take_pending_vfs_holder_release(&mut self) -> Vec<usize> {
        let mut release = Vec::new();
        self.pending_vfs_holder_release.retain(|tid| {
            if crate::sched::hart_local::ready::any_hart_running(*tid) {
                true
            } else {
                release.push(*tid);
                false
            }
        });
        release
    }

    /// Take dead-task TIMER slots for release outside the scheduler lock.
    pub fn take_pending_completion_release(
        &mut self,
    ) -> Vec<(
        usize,
        alloc::sync::Arc<crate::task::completion::CompletionQueue>,
        crate::task::completion::SlotId,
    )> {
        core::mem::take(&mut self.pending_completion_release)
    }

    pub(crate) fn take_pending_vfs_context_release(&mut self) -> Vec<VfsLeaseRelease> {
        core::mem::take(&mut self.pending_vfs_context_release)
    }
    /// Picks the next task to run on `hart_id` and returns pointers for context switch.
    ///
    /// Hart 0 also runs the global sweep (timer wakes, heartbeat, async-poll, watchdog).
    /// Other harts only do the per-hart pick + work stealing.
    ///
    /// Returns: Option<(current_context_ptr, next_context_ptr)>
    #[cfg(feature = "g1-cpu-accounting")]
    pub fn pick_next(
        &mut self,
        hart_id: usize,
    ) -> Option<(
        *mut crate::hal::arch::Context,
        *const crate::hal::arch::Context,
    )> {
        let result = self.pick_next_unaccounted(hart_id);
        let tid = crate::sched::hart_local::ready::current_task_id_for(hart_id);
        let task = self
            .tasks
            .get(&tid)
            .or_else(|| self.zombies.iter().find(|t| t.id == tid).map(|t| &**t));
        match result {
            Some((_, incoming)) if incoming.is_null() => {
                crate::sched::cpu_accounting::require(crate::sched::cpu_accounting::stage(
                    self, hart_id, None,
                ));
            }
            Some(_) => {} // Incoming accounting tuple was staged before publication.
            None => crate::sched::cpu_accounting::require(crate::sched::cpu_accounting::no_switch(
                self, hart_id, task,
            )),
        }
        result
    }

    #[cfg(not(feature = "g1-cpu-accounting"))]
    pub fn pick_next(
        &mut self,
        hart_id: usize,
    ) -> Option<(
        *mut crate::hal::arch::Context,
        *const crate::hal::arch::Context,
    )> {
        self.pick_next_unaccounted(hart_id)
    }

    /// Test kernels and host tests: every parked task the full scan would have
    /// examined is tracked by the deadline queue or the event-waiter list,
    /// unless it is still current on a hart (it parked but has not switched
    /// out yet) or has never been dispatched (a fixture's synthetic task,
    /// which parks without a switch-out).
    #[cfg(any(feature = "test-hooks", test))]
    fn assert_sweep_interest_tracked(&self) {
        for (&id, task) in self.tasks.iter() {
            let current = (0..crate::sched::smp::MAX_HARTS)
                .any(|hart| crate::sched::hart_local::ready::current_task_id_for(hart) == id);
            if current || task.last_hart.is_none() {
                continue;
            }
            if let Some(deadline) = task.state.wake_deadline() {
                assert!(
                    self.tasks.deadlines.contains(&(deadline, id)),
                    "task {id} parked with deadline {deadline} but is not in the deadline queue"
                );
            }
            if task.state.waits_for_events() {
                assert!(
                    self.tasks.event_waiters.contains(&id),
                    "task {id} waits for events but is not an event waiter"
                );
            }
        }
    }

    fn pick_next_unaccounted(
        &mut self,
        hart_id: usize,
    ) -> Option<(
        *mut crate::hal::arch::Context,
        *const crate::hal::arch::Context,
    )> {
        let now = crate::task::system_ticks();
        // S6-1 K1: charge before any selection or watchdog decision, so every
        // pass — timer or voluntary — closes the outgoing interval exactly once.
        self.charge_cpu(hart_id, crate::arch::clock::monotonic_ns());
        // The global sweep (timer wakes, heartbeat, async-poll) runs on whichever
        // hart passes first after the tick advances or an event is hinted: it is
        // serialized by SCHEDULER and gated by `last_global_sweep_tick`, so a
        // busy hart 0 no longer delays every timeout (Phase 10 step 5). The G1
        // barrier stays on hart 0.
        #[cfg(feature = "g1-cpu-accounting")]
        if hart_id == 0 {
            let join = crate::sched::cpu_accounting::require(
                crate::sched::cpu_accounting::join_wait_target(self),
            );
            let period = crate::sched::cpu_accounting::require(
                crate::sched::cpu_accounting::period_wait_target(self),
            );
            let (start, harts) = crate::sched::cpu_accounting::require(
                crate::sched::cpu_accounting::start_wait_targets(self),
            );
            for tid in start.into_iter().flatten() {
                let task = self.tasks.get_mut(&tid).expect("locked G1 start target");
                let data = crate::ipc::pending_mailbox::PendingMsgData::try_copy(
                    &[0x74, harts, 0],
                    crate::memory::cell_quota::Charge::KERNEL,
                )
                .expect("three-byte inline G1 compute barrier");
                if task
                    .pending_msgs
                    .try_push(crate::task::tcb::PendingMsg {
                        sender_tid: 0,
                        data,
                        wire: None,
                        enqueued_tick: now as u64,
                    })
                    .is_err()
                {
                    crate::sched::cpu_accounting::fatal(
                        crate::sched::cpu_accounting::Error::WitnessFull,
                    );
                }
                task.state = TaskState::Ready;
                self.push_ready(tid);
            }
            for (target, token) in [(join, [0x73, 0]), (period, [0x72, 16])] {
                let Some(tid) = target else { continue };
                // Existing inline mailbox after ACCOUNTING unlock: either the
                // root has installed a real Wait, or checked HPET reached16P.
                let task = self.tasks.get_mut(&tid).expect("locked G1 wait target");
                let data = crate::ipc::pending_mailbox::PendingMsgData::try_copy(
                    &token,
                    crate::memory::cell_quota::Charge::KERNEL,
                )
                .expect("two-byte inline G1 notification");
                if task
                    .pending_msgs
                    .try_push(crate::task::tcb::PendingMsg {
                        sender_tid: 0,
                        data,
                        wire: None,
                        enqueued_tick: now as u64,
                    })
                    .is_err()
                {
                    crate::sched::cpu_accounting::fatal(
                        crate::sched::cpu_accounting::Error::WitnessFull,
                    );
                }
                task.state = TaskState::Ready;
                self.push_ready(tid);
            }
        }

        let time_advanced = now > self.last_global_sweep_tick;
        // The MSI wake hint is swapped on every pass (non-short-circuit `|`), so
        // an idle BSP woken from `hlt` by an MSI sweeps now, not at the next tick.
        let events_pending =
            crate::task::waker::has_any_pending() | crate::dev::irq_wait::take_wake_hint();

        if time_advanced || events_pending {
            if time_advanced {
                self.last_global_sweep_tick = now;
            }

            // Expiry and the heartbeat check compare deadlines with `now`; an
            // event-only pass has the same `now` as the last sweep, so they run
            // only when the tick advanced.
            if time_advanced {
                crate::task::async_ipc::expire(self, now as u64);
            }
            crate::ipc::cell_session::sweep(self);
            // 1. Wake tasks whose deadline elapsed: Sleeping (timer) and RecvTimeout
            //    (a Recv with a deadline). Without the RecvTimeout sweep a cell that
            //    RecvTimeout's a peer that never replies would block forever — the
            //    infinite-block-on-dead-peer hazard. Deadlines are absolute
            //    `system_ticks` (the dispatch stores `system_ticks() + timeout`).
            //    Only tasks whose deadline passed (from the deadline queue) and
            //    event waiters can wake here; every other parked task is left
            //    as the full scan left it. Candidates are visited by tid, the
            //    order the full scan used.
            #[cfg(any(feature = "test-hooks", test))]
            self.assert_sweep_interest_tracked();
            let candidates = self.tasks.sweep_candidates(now as u64);
            let mut waking_tasks = VecDeque::new();
            let mut vfs_context_drops = Vec::new();
            for id in candidates.iter() {
                let Some(task) = self.tasks.get_mut(id) else {
                    continue;
                };
                let mut should_wake = false;
                let mut timed_out = false;
                match &task.state {
                    TaskState::Blocked {
                        wait: WaitKind::Sleep,
                        deadline: Some(d),
                    } if now as u64 >= *d => {
                        should_wake = true;
                    }
                    // `deadline` is u64 (mtime-domain field); `now` is usize system
                    // ticks. On rv64 usize == u64, so the cast is lossless.
                    TaskState::Blocked {
                        wait: WaitKind::Recv { .. },
                        deadline: Some(d),
                    } if now as u64 >= *d => {
                        should_wake = true;
                        timed_out = true;
                    }
                    // Pipe reader/writer whose deadline elapsed: drop the queue entry
                    // and hand the task a 0-byte result so it re-checks.
                    TaskState::Blocked {
                        wait: WaitKind::PipeRead { handle },
                        deadline,
                    } if deadline.map(|d| now as u64 >= d).unwrap_or(false) => {
                        crate::ipc::pipe::on_deadline(
                            *handle,
                            *id,
                            crate::ipc::pipe::PipeEnd::Read,
                        );
                        task.trap_frame.regs[10] = 0;
                        should_wake = true;
                    }
                    TaskState::Blocked {
                        wait: WaitKind::PipeWrite { handle },
                        deadline,
                    } if deadline.map(|d| now as u64 >= d).unwrap_or(false) => {
                        crate::ipc::pipe::on_deadline(
                            *handle,
                            *id,
                            crate::ipc::pipe::PipeEnd::Write,
                        );
                        task.trap_frame.regs[10] = 0;
                        should_wake = true;
                    }
                    // Futex waiter whose deadline elapsed: drop its queue entry and
                    // hand it the timed-out outcome.
                    //
                    // `timed_out` stays false on purpose: the shared timeout block
                    // below owns `regs[10]` for the Recv/WaitEvent convention
                    // (Ok(0) on timeout) and would clobber the futex outcome. This
                    // arm publishes its own result in `on_deadline`, so it only has
                    // to request the wake.
                    TaskState::Blocked {
                        wait: WaitKind::Futex { key },
                        deadline,
                    } if deadline.map(|d| now as u64 >= d).unwrap_or(false) => {
                        crate::ipc::futex::on_deadline(task, *id, *key);
                        should_wake = true;
                    }
                    // Every completion-source wait (WaitCompletion and the legacy
                    // WaitForEvent / IpcWait / WaitIrq): one rule set, keyed on
                    // how the wait reports its result.
                    TaskState::Blocked {
                        wait: WaitKind::Completion { source, delivery },
                        deadline,
                    } => {
                        use crate::task::completion_wait::{sweep_wake, SweepWake};
                        match sweep_wake(task, *source, *delivery, *deadline, now as u64) {
                            SweepWake::Stay => {}
                            SweepWake::Ready => should_wake = true,
                            SweepWake::Fired(mask) => {
                                // WaitForEvent returns the fired mask.
                                task.trap_frame.regs[10] = mask as _;
                                should_wake = true;
                            }
                            SweepWake::Deadline { timed_out: late } => {
                                task.trap_frame.regs[10] = 0;
                                should_wake = true;
                                timed_out = late;
                            }
                        }
                    }
                    _ => {}
                }
                if should_wake {
                    if timed_out {
                        expire_wait(task, *id, &mut vfs_context_drops);
                    }
                    task.state = TaskState::Ready;
                    waking_tasks.push_back(*id);
                }
            }
            self.tasks.return_sweep_scratch(candidates);
            self.tasks.retain_event_waiters();
            self.pending_vfs_context_release.extend(vfs_context_drops);
            if !self.pending_vfs_context_release.is_empty() {
                crate::task::note_housekeeping();
            }
            for id in waking_tasks {
                self.push_ready(id);
            }

            // 1b. Heartbeat liveness sweep: terminate any cell that opted into heartbeating
            //     but missed its deadline — a SILENT hang (deadlock / stuck loop) that the
            //     CPU-monopoly watchdog cannot see (that only fires on RT compute hogs). The
            //     death flows through the normal path so the supervisor restarts it. Collect
            //     first, then `exit_task` outside the iteration (it mutates self.tasks).
            let mut hung: Vec<(usize, u64)> = Vec::new();
            let mut freeze_hb: Vec<(usize, u64)> = Vec::new();
            for (id, task) in self.tasks.iter().filter(|_| time_advanced) {
                if let Some(d) = task.heartbeat_deadline {
                    if self.is_task_cell_stopped(*id) {
                        freeze_hb.push((*id, d));
                    } else if now as u64 >= d {
                        hung.push((*id, task.cell_id.0));
                    }
                }
            }
            for (tid, d) in freeze_hb {
                if let Some(task) = self.tasks.get_mut(&tid) {
                    task.heartbeat_deadline = None;
                    task.paused_heartbeat_remaining = Some(d.saturating_sub(now as u64));
                }
            }
            for (tid, cell_raw) in hung {
                log::error!(
                    "[heartbeat] task {} (cell {}) missed liveness deadline — terminating (hung)",
                    tid,
                    cell_raw
                );
                // Dump the hung task's park point (Sending{target}/Recv{mask}/…) —
                // a silent kill costs hours of triage; the blocked-on peer's state
                // is the single most useful forensic fact for IPC hangs.
                if let Some(t) = self.tasks.get(&tid) {
                    log::error!("[heartbeat] task {} state at kill: {:?}", tid, t.state);
                    if let TaskState::Blocked {
                        wait: WaitKind::Send { target, .. },
                        ..
                    } = t.state
                    {
                        if let Some(tt) = self.tasks.get(&target) {
                            log::error!(
                                "[heartbeat] send target {} state: {:?} pending_msgs={}",
                                target,
                                tt.state,
                                tt.pending_msgs.len()
                            );
                        } else {
                            log::error!("[heartbeat] send target {} no longer exists", target);
                        }
                    }
                }
                crate::audit::log_event(
                    crate::audit::AuditEvent::CellHung,
                    &crate::audit::encode_u32x2(cell_raw as u32, tid as u32),
                );
                // Release resources the hung cell owned (each locks its own state, not
                // `exit_task` classifies worker versus root teardown. Root
                // CellId-wide cleanup waits for the common quiescent funnel.
                self.exit_task(tid, usize::MAX);
                // The terminal task remains this hart's identity until the raw
                // task→boot switch has saved its Context. `vi_context_switch_complete`
                // clears the task and Cell tuple from the incoming boot stack.
            }
        }

        // After global sweep, fall through to per-hart pick.
        self.pick_next_local(hart_id, now)
    }

    /// Convert the stable scheduler choice into the root decision.  The
    /// decision owns any private-root reference until the raw-switch boundary.
    #[cfg(all(feature = "native-domains", cellos_wide))]
    pub(crate) fn pick_next_domain(
        &mut self,
        hart_id: usize,
    ) -> Option<crate::sched::domain_switch::RootDecision> {
        let (outgoing, incoming) = self.pick_next(hart_id)?;
        let incoming_task = (!incoming.is_null())
            .then(|| crate::sched::hart_local::ready::current_task_id_for(hart_id))
            .and_then(|id| self.tasks.get(&id));
        crate::sched::domain_switch::RootDecision::new(outgoing, incoming, incoming_task)
    }

    /// Per-hart task selection: watchdog on current task, then pop from local queue
    /// (with work-stealing fallback).  Called by `pick_next` for both hart 0
    /// (after global sweep) and all other harts.
    fn pick_next_local(
        &mut self,
        hart_id: usize,
        _now: usize,
    ) -> Option<(
        *mut crate::hal::arch::Context,
        *const crate::hal::arch::Context,
    )> {
        use crate::sched::hart_local::ready as rl;

        // 3. Decide if the current task yields, and run the CPU-monopoly watchdog.
        let current_id_raw = rl::current_task_id_for(hart_id);
        let current_id: Option<usize> = if current_id_raw > 0 {
            Some(current_id_raw)
        } else {
            None
        };
        if let Some(cid) = current_id {
            enum WdAction {
                None,
                Requeue,
                Kill(u64),
            }
            let mut action = WdAction::None;
            if let Some(task) = self.tasks.get_mut(&cid) {
                if task.state == TaskState::Running {
                    task.sched_stats.cpu_run_ticks =
                        task.sched_stats.cpu_run_ticks.saturating_add(1);
                    // Only RealTime-priority tasks can livelock the system.
                    if task.priority >= abi::TaskPriority::RealTime as u8 {
                        task.sched_stats.run_ticks = task.sched_stats.run_ticks.saturating_add(1);
                        if task.sched_stats.run_ticks >= WATCHDOG_WARN_TICKS
                            && !task.sched_stats.rt_overrun_warned
                        {
                            task.sched_stats.rt_overrun_warned = true;
                            crate::audit::log_event(
                                crate::audit::AuditEvent::RtCpuOverrun,
                                &crate::audit::encode_u32x2(
                                    task.cell_id.0 as u32,
                                    task.sched_stats.run_ticks,
                                ),
                            );
                        }
                        if task.sched_stats.run_ticks > WATCHDOG_BUDGET_TICKS {
                            action = WdAction::Kill(task.cell_id.0);
                        } else {
                            task.state = TaskState::Ready;
                            action = WdAction::Requeue;
                        }
                    } else {
                        task.state = TaskState::Ready;
                        action = WdAction::Requeue;
                    }
                } else {
                    task.sched_stats.run_ticks = 0;
                    task.sched_stats.rt_overrun_warned = false;
                    // Every deadline or event wait is a self-park, so this
                    // switch-out is where the sweep learns to watch it.
                    let state = task.state;
                    self.tasks.note_parked(cid, &state);
                }
            }
            match action {
                WdAction::Requeue => {
                    self.requeue_running(cid);
                }
                WdAction::Kill(cell_raw) => {
                    log::error!(
                        "[watchdog] task {} (cell {}) monopolized CPU >{} ticks (~{}s) — terminating",
                        cid, cell_raw, WATCHDOG_BUDGET_TICKS, WATCHDOG_BUDGET_TICKS / 100
                    );
                    crate::audit::log_event(
                        crate::audit::AuditEvent::CellFault,
                        &crate::audit::encode_u32x2(cell_raw as u32, WATCHDOG_FAULT_CAUSE),
                    );
                    // `exit_task` defers root teardown until all members have
                    // acknowledged a scheduling boundary.
                    self.exit_task(cid, usize::MAX);
                }
                WdAction::None => {}
            }
        }

        // 4. Get next task: local queue first, then work-steal from busiest other hart.
        // A wake may have queued a task while its origin still owns the old
        // Context. `pick_local_eligible` leaves that entry deferred until the
        // incoming completion hook releases the origin handoff state.
        #[cfg(not(feature = "g1-cpu-accounting"))]
        let next_id = rl::pick_local_eligible_with(hart_id).or_else(|| {
            rl::steal_from_busiest_with(hart_id);
            rl::pick_local_eligible_with(hart_id)
        });
        #[cfg(feature = "g1-cpu-accounting")]
        let next_id = {
            let mut accepted = None;
            // A normal precommit exhaustion defers that exact queue entry and
            // refreshes eligibility, so it cannot hide a lower eligible head.
            // The fixed Cell slot bound also bounds selection retries.
            for _ in 0..crate::memory::cell_quota::MAX_CELLS {
                let eligibility = crate::sched::cpu_accounting::require(
                    crate::sched::cpu_accounting::eligibility(self),
                );
                let eligible = |id| {
                    self.tasks
                        .get(&id)
                        .is_some_and(|t| eligibility.permits_on(t, hart_id))
                };
                let mut reservation = None;
                let candidate = rl::pick_local_eligible_with(hart_id, &eligible, &mut reservation)
                    .or_else(|| {
                        rl::steal_from_busiest_with(hart_id, &eligible);
                        rl::pick_local_eligible_with(hart_id, &eligible, &mut reservation)
                    });
                let Some(id) = candidate else { break };
                let task = self.tasks.get(&id);
                if Some(id) == current_id
                    || crate::sched::cpu_accounting::require(crate::sched::cpu_accounting::stage(
                        self, hart_id, task,
                    ))
                {
                    accepted = Some(id);
                    break;
                }
                rl::restore_selection(reservation.take().expect("uncommitted selection"));
            }
            accepted
        };

        // Execution-pin gate runs here, BEFORE the task is dequeued or marked
        // Running: a root that flipped Dying under `SCHEDULER` fails
        // begin_execution and takes the same dequeue-and-retire rollback as a
        // root that died earlier, so no task is ever selected-attributed
        // without its pin. After this point retirement of the pinned root is
        // legal and drain-safe; the switch plan must proceed.
        #[cfg(all(feature = "native-domains", cellos_wide))]
        let next_id = next_id.filter(|id| {
            let selected = self
                .tasks
                .get(id)
                .is_some_and(|task| task.begin_execution(hart_id).is_ok());
            if selected {
                return true;
            }
            rl::remove_from_all(*id);
            #[cfg(feature = "g1-cpu-accounting")]
            if Some(*id) != current_id {
                // No raw switch or scheduler identity publication occurred.
                crate::sched::cpu_accounting::require(unsafe {
                    crate::sched::cpu_accounting::abort_pending_before_raw(self, hart_id)
                });
            }
            if let Some(task) = self.tasks.get_mut(id) {
                task.state = TaskState::Retiring;
            }
            // RV64-only evidence: the hart count comes from the SBI SMP bring-up,
            // which no other backend implements.
            #[cfg(all(feature = "test-hooks", target_arch = "riscv64"))]
            log::info!(
                "S22-RV64-DYING-NONSCHEDULABLE: PASS harts={}",
                crate::sched::smp::online_hart_count()
            );
            false
        });

        // x86_64 CET-IBT (per-Cell opt-in): save the outgoing task's
        // IA32_U_CET (tracker state included) and load the incoming task's,
        // before the incoming task can reach CPL3. Between two tasks that did
        // not opt in this is one per-CPU load and no MSR access. A zombie
        // outgoing task has no slot left to save into; its state is dropped.
        // Hosted ownership fixtures have no privileged kernel GS base.
        #[cfg(all(target_arch = "x86_64", not(all(test, not(target_os = "none")))))]
        if let Some(nid) = next_id {
            let incoming = self.tasks.get(&nid).map_or(0, |task| task.user_cet);
            let outgoing = current_id
                .and_then(|cid| self.tasks.get_mut(&cid))
                .map(|task| &mut task.user_cet);
            crate::hal::cet::switch_user_cet(outgoing, incoming);
        }

        if let Some(nid) = next_id {
            if let Some(next_task) = self.tasks.get_mut(&nid) {
                next_task.state = TaskState::Running;
                next_task.last_hart = Some(hart_id);
                crate::sched::hart_local::set_current_cell_context(
                    next_task.cell_id.0 as usize,
                    next_task.cell_generation,
                );

                // An RV64 Context carries kernel `tp`. A task can be selected
                // on a different hart from the one that created it, so bind it
                // to the destination before the raw switch invokes its
                // incoming-side completion callback.
                #[cfg(target_arch = "riscv64")]
                {
                    next_task.context.tp = crate::sched::hart_local::HART_LOCAL_TP_ADDRS[hart_id]
                        .load(core::sync::atomic::Ordering::Acquire);
                }

                // x86_64 PKU: update CPU_LOCAL.pku_value for the incoming task so
                // the asm ring-3 exit path restores the correct PKRU. Must run while
                // we still hold a reference to the task (before releasing the lock).
                // Hosted ownership fixtures have no privileged kernel GS base.
                #[cfg(all(target_arch = "x86_64", not(all(test, not(target_os = "none")))))]
                crate::hal::syscall::set_task_pku(next_task.pku_value);

                // Publish the incoming task's user thread pointer for the resume
                // path (`task::tls::apply_on_resume`). Same lock-held window as
                // the other incoming-task state above.
                crate::sched::hart_local::set_current_tls_base(next_task.tls_base);
            }

            // A controlled test reservation protects only the queued interval:
            // once this hart has removed the task from its queue, no peer can
            // steal it. Release before the raw switch so the reservation cannot
            // survive until the task next runs on an unrelated stack.
            #[cfg(all(feature = "test-hooks", target_arch = "riscv64"))]
            let _ = rl::release_test_dispatch_on_hart(hart_id, nid);
            if Some(nid) == current_id {
                rl::set_current_task_id(hart_id, nid);
                return None;
            }
            // SAFETY: Box<Task> pins the Task on the heap; pointer is valid until reap.
            let next_ctx: *const crate::hal::arch::Context = self
                .tasks
                .get(&nid)
                .map(|t| &t.context as *const _)
                .unwrap_or_default();
            rl::set_current_task_id(hart_id, nid);

            if let Some(cid) = current_id {
                let curr_ctx: *mut crate::hal::arch::Context =
                    if let Some(t) = self.tasks.get_mut(&cid) {
                        &mut t.context as *mut _
                    } else if let Some(t) = self.zombies.iter_mut().find(|t| t.id == cid) {
                        &mut t.context as *mut _
                    } else {
                        core::ptr::null_mut()
                    };
                if !curr_ctx.is_null() && !next_ctx.is_null() {
                    // `cid` has been requeued but its saved Context is still
                    // live on this CPU.  Publish the no-steal guard immediately
                    // before relinquishing SCHEDULER; the incoming side of the
                    // raw switch clears it only after this Context is saved.
                    rl::begin_outgoing_context_save(hart_id, cid);
                    if rl::HAS_INCOMING_SWITCH_COMPLETION_HOOK {
                        rl::set_selected_task_id(hart_id, nid);
                    }
                    return Some((curr_ctx, next_ctx));
                }
            } else if !next_ctx.is_null() {
                if rl::HAS_INCOMING_SWITCH_COMPLETION_HOOK {
                    rl::set_selected_task_id(hart_id, nid);
                }
                return Some((core::ptr::null_mut(), next_ctx)); // first switch from boot context
            }
        } else {
            // No ready tasks.
            if let Some(cid) = current_id {
                if self.zombies.iter().any(|t| t.id == cid) {
                    // Zombie with no successor: switch to the idle boot context so
                    // it can be reaped without holding the SCHEDULER lock.
                    let curr_ctx = self
                        .zombies
                        .iter_mut()
                        .find(|t| t.id == cid)
                        .map(|t| &mut t.context as *mut _);
                    if let Some(c) = curr_ctx {
                        // There is no task successor, but boot is still an
                        // incoming Context. Keep the outgoing zombie and its
                        // hart attribution live until boot-side completion has
                        // saved the Context.
                        rl::begin_outgoing_context_save(hart_id, cid);
                        prepare_task_to_boot_switch(hart_id);
                        return Some((c, core::ptr::null()));
                    }
                } else if let Some(task) = self.tasks.get_mut(&cid) {
                    // Live blocked task with no peer ready to run.  Suspend it
                    // cleanly by switching to the idle (boot) context so the CPU
                    // can enter WFI and wake when a real event unblocks someone.
                    //
                    // Without this switch, yield_cpu returns without a context
                    // change, the SVC handler gets stale Ok(0) results, and
                    // current_task_id is reset to 0 — causing every subsequent
                    // SVC to be denied.
                    //
                    // The yielding hart's boot context is valid here: its first
                    // boot→task switch saved the scheduler stack and hart-local
                    // registers before any cell SVC.
                    let curr_ctx = &mut task.context as *mut _;
                    // A remote IPC wake can race this task→idle fallback. Arm
                    // before the raw switch; boot-side completion releases the
                    // saved Context and clears attribution.
                    rl::begin_outgoing_context_save(hart_id, cid);
                    prepare_task_to_boot_switch(hart_id);
                    return Some((curr_ctx, core::ptr::null()));
                } else {
                    // A nonzero current TID must retain a Context in either
                    // `tasks` or `zombies`. Returning to an unaccounted user
                    // stack would be worse than failing closed.
                    panic!(
                        "[scheduler] current task {} has no Context for required task→boot switch",
                        cid
                    );
                }
            } else {
                rl::set_current_task_id(hart_id, 0);
                crate::sched::hart_local::set_current_cell_context(0, 0);
            }
        }
        None
    }

    pub fn current_task_mut(&mut self) -> Option<&mut Task> {
        let tid = crate::sched::hart_local::ready::current_task_id_for(
            crate::sched::hart_local::current_hart_id(),
        );
        if tid > 0 {
            self.tasks.get_mut(&tid).map(|b| &mut **b)
        } else {
            None
        }
    }

    pub fn current_task_ref(&self) -> Option<&Task> {
        let tid = crate::sched::hart_local::ready::current_task_id_for(
            crate::sched::hart_local::current_hart_id(),
        );
        if tid > 0 {
            self.tasks.get(&tid)
        } else {
            None
        }
    }

    pub fn has_ready_tasks(&self) -> bool {
        crate::sched::hart_local::ready::total_ready_count() > 0
    }
}

#[cfg(test)]
mod retirement_tests {
    use super::*;

    #[cfg(not(target_arch = "riscv64"))]
    mod non_rv64_boot_retirement {
        use super::*;

        #[test]
        fn blocked_task_requeued_from_boot_is_selectable() {
            let _guard = crate::TEST_STATE_LOCK.lock();
            const TID: usize = 60_004;
            const CELL_RAW: u64 = 61;
            let hart = crate::sched::hart_local::current_hart_id();
            let old_tid = crate::sched::hart_local::ready::current_task_id_for(hart);
            let old_cell = crate::sched::hart_local::current_cell_id();
            let old_generation = crate::sched::hart_local::current_cell_generation();
            let old_executing = crate::sched::hart_local::ready::executing_task_id_for(hart);
            let old_selected = crate::sched::hart_local::ready::selected_task_id_for(hart);
            let mut scheduler = Scheduler::new();
            let mut blocked = Box::new(Task::new(
                TID,
                CellId(CELL_RAW),
                "blocked-boot",
                alloc::vec![],
            ));
            blocked.state = TaskState::Blocked {
                wait: WaitKind::Join { target: 0 },
                deadline: None,
            };
            scheduler.tasks.insert(TID, blocked);

            crate::sched::hart_local::ready::set_current_task_id(hart, TID);
            crate::sched::hart_local::set_current_cell_context(CELL_RAW as usize, 1);
            let (_, boot) = scheduler
                .pick_next_local(hart, 0)
                .expect("blocked task must switch to boot");
            assert!(boot.is_null());
            if crate::sched::hart_local::ready::HAS_INCOMING_SWITCH_COMPLETION_HOOK {
                assert_eq!(
                    crate::sched::hart_local::ready::current_task_id_for(hart),
                    TID
                );
                assert!(crate::sched::hart_local::ready::owned_by_another_hart(
                    1 - hart,
                    TID
                ));
                crate::task::vi_context_switch_complete();
            }
            assert_eq!(
                crate::sched::hart_local::ready::current_task_id_for(hart),
                0,
                "completed task→boot must release the blocked task identity"
            );
            assert_eq!(crate::sched::hart_local::current_cell_id(), 0);

            scheduler.tasks.get_mut(&TID).expect("blocked task").state = TaskState::Ready;
            crate::sched::hart_local::ready::push_on_hart(
                hart,
                TID,
                abi::TaskPriority::Normal as u8,
            );
            let (curr, next) = scheduler
                .pick_next_local(hart, 0)
                .expect("woken task must be selectable from boot");
            assert!(curr.is_null());
            assert!(!next.is_null());

            crate::sched::hart_local::ready::remove_from_all(TID);
            crate::sched::hart_local::ready::set_current_task_id(hart, old_tid);
            crate::sched::hart_local::ready::set_executing_task_id(hart, old_executing);
            crate::sched::hart_local::ready::set_selected_task_id(hart, old_selected);
            crate::sched::hart_local::ready::complete_outgoing_context_save(hart);
            crate::sched::hart_local::set_current_cell_context(old_cell, old_generation);
        }

        #[test]
        fn faulted_task_to_boot_allows_successor_selection() {
            let _guard = crate::TEST_STATE_LOCK.lock();
            const FAULTED_TID: usize = 60_005;
            const SUCCESSOR_TID: usize = 60_006;
            const CELL_RAW: u64 = 60;
            let hart = crate::sched::hart_local::current_hart_id();
            let old_tid = crate::sched::hart_local::ready::current_task_id_for(hart);
            let old_cell = crate::sched::hart_local::current_cell_id();
            let old_generation = crate::sched::hart_local::current_cell_generation();
            let old_executing = crate::sched::hart_local::ready::executing_task_id_for(hart);
            let old_selected = crate::sched::hart_local::ready::selected_task_id_for(hart);
            let mut scheduler = Scheduler::new();
            let mut faulted = Box::new(Task::new(
                FAULTED_TID,
                CellId(CELL_RAW),
                "faulted-boot",
                alloc::vec![],
            ));
            faulted.state = TaskState::Terminated;
            scheduler.zombies.push(faulted);
            scheduler.tasks.insert(
                SUCCESSOR_TID,
                Box::new(Task::new(
                    SUCCESSOR_TID,
                    CellId(CELL_RAW),
                    "boot-successor",
                    alloc::vec![],
                )),
            );

            crate::sched::hart_local::ready::set_current_task_id(hart, FAULTED_TID);
            crate::sched::hart_local::set_current_cell_context(CELL_RAW as usize, 1);
            let (_, boot) = scheduler
                .pick_next_local(hart, 0)
                .expect("faulted task must switch to boot");
            assert!(boot.is_null());
            if crate::sched::hart_local::ready::HAS_INCOMING_SWITCH_COMPLETION_HOOK {
                assert_eq!(
                    crate::sched::hart_local::ready::current_task_id_for(hart),
                    FAULTED_TID
                );
                assert!(crate::sched::hart_local::ready::owned_by_another_hart(
                    1 - hart,
                    FAULTED_TID
                ));
                crate::task::vi_context_switch_complete();
            }
            assert_eq!(
                crate::sched::hart_local::ready::current_task_id_for(hart),
                0,
                "completed task→boot must release the faulted task identity"
            );
            assert_eq!(crate::sched::hart_local::current_cell_id(), 0);

            crate::sched::hart_local::ready::push_on_hart(
                hart,
                SUCCESSOR_TID,
                abi::TaskPriority::Normal as u8,
            );
            let (curr, next) = scheduler
                .pick_next_local(hart, 0)
                .expect("successor must be selectable from boot");
            assert!(curr.is_null());
            assert!(!next.is_null());

            crate::sched::hart_local::ready::remove_from_all(SUCCESSOR_TID);
            crate::sched::hart_local::ready::set_current_task_id(hart, old_tid);
            crate::sched::hart_local::ready::set_executing_task_id(hart, old_executing);
            crate::sched::hart_local::ready::set_selected_task_id(hart, old_selected);
            crate::sched::hart_local::ready::complete_outgoing_context_save(hart);
            crate::sched::hart_local::set_current_cell_context(old_cell, old_generation);
        }
    }

    #[test]
    fn remote_root_retirement_waits_for_zombie_worker_switch_before_slot_reuse() {
        let _guard = crate::TEST_STATE_LOCK.lock();
        const ROOT_TID: usize = 60_001;
        const WORKER_TID: usize = 60_002;
        const CELL_RAW: u64 = 63;
        const GENERATION: u64 = 7;
        let remote_hart =
            if crate::sched::hart_local::current_hart_id() == crate::sched::smp::HART_RT {
                0
            } else {
                crate::sched::smp::HART_RT
            };

        let owner = abi::cell_owner::CellOwner::new(CELL_RAW, GENERATION, ROOT_TID as u64);
        let mut scheduler = Scheduler::new();
        let mut root = Box::new(Task::new(
            ROOT_TID,
            CellId(CELL_RAW),
            "retirement-root",
            alloc::vec![],
        ));
        root.cell_generation = GENERATION;
        let mut worker = Box::new(Task::new(
            WORKER_TID,
            CellId(CELL_RAW),
            "retirement-worker-zombie",
            alloc::vec![],
        ));
        worker.root_tid = ROOT_TID;
        worker.cell_generation = GENERATION;
        scheduler.tasks.insert(ROOT_TID, root);
        scheduler.zombies.push(worker);
        assert!(scheduler.publish_live_cell_owner(owner));
        scheduler.begin_root_retirement(owner);

        let members = scheduler.root_generation_member_tids(owner);
        assert!(members.contains(&ROOT_TID) && members.contains(&WORKER_TID));
        scheduler.pending_root_retirements.push(RootRetirement {
            owner,
            member_tids: members,
            zombies: Vec::new(),
            waiter_wakes: Vec::new(),
            requested_switch_completion: [0; crate::sched::smp::MAX_HARTS],
            remote_hart_mask: 0,
        });

        let old_current = crate::sched::hart_local::ready::current_task_id_for(remote_hart);
        let old_selected = crate::sched::hart_local::ready::selected_task_id_for(remote_hart);
        let old_executing = crate::sched::hart_local::ready::executing_task_id_for(remote_hart);

        // Deterministically model root exit after the worker Context pointer was
        // selected but before the incoming switch published it as executing.
        crate::sched::hart_local::ready::set_current_task_id(remote_hart, WORKER_TID);
        crate::sched::hart_local::ready::set_executing_task_id(remote_hart, 0);
        crate::sched::hart_local::ready::set_selected_task_id(remote_hart, WORKER_TID);

        assert!(scheduler.take_reapable_zombies().is_empty());
        assert!(scheduler.take_quiescent_root_retirements().is_empty());
        assert!(!scheduler.cell_owner_slot_is_empty(CellId(CELL_RAW)));

        // Incoming-side completion transfers the ownership pin without a gap:
        // executing is published before selection is cleared.
        crate::sched::hart_local::ready::complete_selected_switch(remote_hart, WORKER_TID);
        assert_eq!(
            crate::sched::hart_local::ready::selected_task_id_for(remote_hart),
            0
        );
        assert_eq!(
            crate::sched::hart_local::ready::executing_task_id_for(remote_hart),
            WORKER_TID
        );
        assert!(scheduler.take_quiescent_root_retirements().is_empty());

        crate::sched::hart_local::ready::set_current_task_id(remote_hart, 0);
        crate::sched::hart_local::ready::set_executing_task_id(remote_hart, 0);
        crate::sched::smp::complete_retirement_switch(remote_hart);
        // Model the ordinary zombie sweep happening between remote completion
        // and the root-retirement sweep. The generation-owned zombie must stay
        // retained until it moves with the quiescent retirement.
        assert!(scheduler.take_reapable_zombies().is_empty());
        let publication = crate::task::syscall::test_reserve_dma_publication(WORKER_TID)
            .expect("reserve DMA publication marker");
        assert!(scheduler.take_quiescent_root_retirements().is_empty());
        assert!(!scheduler.cell_owner_slot_is_empty(CellId(CELL_RAW)));
        drop(publication);
        let mut ready = scheduler.take_quiescent_root_retirements();
        assert_eq!(ready.len(), 1);
        let retirement = ready.pop().expect("one quiescent retirement");
        assert!(retirement.member_tids.contains(&WORKER_TID));
        assert_eq!(
            retirement.remote_hart_mask,
            1u64 << remote_hart,
            "awaited remote hart recorded"
        );
        assert_eq!(retirement.zombies.len(), 2);
        assert!(retirement.zombies.iter().any(|task| task.id == ROOT_TID));
        assert!(retirement.zombies.iter().any(|task| task.id == WORKER_TID));
        assert!(!scheduler.cell_owner_slot_is_empty(CellId(CELL_RAW)));
        let owner = retirement.owner;
        drop(retirement.zombies);
        scheduler.finish_root_retirement(owner);
        assert!(scheduler.cell_owner_slot_is_empty(CellId(CELL_RAW)));

        crate::sched::hart_local::ready::set_current_task_id(remote_hart, old_current);
        crate::sched::hart_local::ready::set_executing_task_id(remote_hart, old_executing);
        crate::sched::hart_local::ready::set_selected_task_id(remote_hart, old_selected);
    }
    #[test]
    fn worker_resource_reap_waits_for_dma_publication() {
        let _guard = crate::TEST_STATE_LOCK.lock();
        const WORKER_TID: usize = 60_007;
        let mut scheduler = Scheduler::new();
        scheduler.pending_grant_reap.push(WORKER_TID);
        let publication = crate::task::syscall::test_reserve_dma_publication(WORKER_TID)
            .expect("reserve worker DMA publication marker");

        assert!(scheduler.take_pending_grant_reap().is_empty());
        assert_eq!(scheduler.pending_grant_reap, alloc::vec![WORKER_TID]);

        drop(publication);
        assert_eq!(scheduler.take_pending_grant_reap(), alloc::vec![WORKER_TID]);
        assert!(scheduler.pending_grant_reap.is_empty());
    }

    #[test]
    fn matching_zombie_deferred_fault_is_idempotent() {
        let _guard = crate::TEST_STATE_LOCK.lock();
        const TID: usize = 60_003;
        const CELL_RAW: u64 = 62;
        const GENERATION: u64 = 9;
        let mut scheduler = Scheduler::new();
        let mut zombie = Box::new(Task::new(
            TID,
            CellId(CELL_RAW),
            "faulted-zombie",
            alloc::vec![],
        ));
        zombie.cell_generation = GENERATION;
        scheduler.zombies.push(zombie);

        scheduler.retire_deferred_fault(
            crate::sched::hart_local::DeferredFault::test_trap_proven_user(
                TID,
                CELL_RAW as usize,
                GENERATION,
                0xdead,
                0,
                0,
            ),
        );

        assert_eq!(scheduler.zombies.len(), 1);
        assert_eq!(scheduler.zombies[0].id, TID);
    }

    #[test]
    fn owner_watch_tokens_stop_before_the_signed_return_boundary() {
        let _guard = crate::TEST_STATE_LOCK.lock();
        let mut scheduler = Scheduler::new();
        scheduler.next_cell_owner_watch = MAX_RETURNABLE_OWNER_WATCH_TOKEN;

        assert_eq!(
            scheduler.take_cell_owner_watch_token(),
            Some(MAX_RETURNABLE_OWNER_WATCH_TOKEN)
        );
        assert_eq!(
            scheduler.next_cell_owner_watch,
            MAX_RETURNABLE_OWNER_WATCH_TOKEN + 1
        );
        assert_eq!(scheduler.take_cell_owner_watch_token(), None);
        assert!(scheduler.cell_owner_watches.is_empty());
    }

    /// A driver parks on its IRQ (WaitCompletion with a deadline) while it
    /// serves a bounded request. That deadline must leave the request in
    /// place so the driver's reply still completes the caller's operation;
    /// only a receive that times out ends it.
    #[test]
    fn only_a_receive_deadline_ends_the_request_being_served() {
        use crate::task::tcb::Delivery;
        const TID: usize = 60_041;
        const CALLER: usize = 60_042;
        const TOKEN: usize = 4;
        let _guard = crate::TEST_STATE_LOCK.lock();
        let serving = |state: TaskState| {
            let mut task = Box::new(Task::new(TID, CellId(73), "deadline", alloc::vec![]));
            assert_eq!(
                task.set_received_request_context(CALLER, 74, 1, TOKEN),
                Some(TOKEN)
            );
            task.state = state;
            task
        };
        let mut drops = Vec::new();

        for delivery in [Delivery::Queue, Delivery::EventMask(1)] {
            let mut task = serving(TaskState::Blocked {
                wait: WaitKind::Completion {
                    source: 1,
                    delivery,
                },
                deadline: Some(10),
            });
            expire_wait(&mut task, TID, &mut drops);
            assert_eq!(
                task.current_async_op, TOKEN,
                "{delivery:?} deadline dropped the operation being served"
            );
            assert_eq!(task.caller.current, Some(CALLER));
            assert_eq!(task.trap_frame.regs[10], 0);
            assert_eq!(task.sched_stats.deadline_misses, 1);
        }

        let mut task = serving(TaskState::Blocked {
            wait: WaitKind::Recv {
                mask: 0,
                buf_ptr: 0x0200_0000,
                buf_len: 64,
            },
            deadline: Some(10),
        });
        expire_wait(&mut task, TID, &mut drops);
        assert_eq!(
            task.current_async_op, 0,
            "a receive timeout ends the request"
        );
        assert_eq!(task.caller.current, None);
        assert!(drops.is_empty(), "no VFS lease was held");
    }

    #[test]
    fn stop_continue_multi_thread_heartbeat_and_telemetry_v1() {
        let _lock = crate::TEST_STATE_LOCK.lock();
        let mut sched = Scheduler::new();
        let owner = abi::cell_owner::CellOwner::new(50, 1, 950);

        let mut t_ready = Task::of_incarnation(950, CellId(50), 1, "mt-root", Vec::new());
        t_ready.state = TaskState::Ready;
        t_ready.heartbeat_deadline = Some(150);

        let mut t_blocked = Task::of_incarnation(951, CellId(50), 1, "mt-worker-b", Vec::new());
        t_blocked.root_tid = 950;
        t_blocked.state = TaskState::Blocked {
            wait: WaitKind::Sleep,
            deadline: Some(500),
        };
        t_blocked.heartbeat_deadline = Some(200);

        let mut t_running = Task::of_incarnation(952, CellId(50), 1, "mt-worker-r", Vec::new());
        t_running.root_tid = 950;
        t_running.state = TaskState::Running;
        t_running.heartbeat_deadline = Some(180);

        sched.tasks.insert(950, Box::new(t_ready));
        sched.tasks.insert(951, Box::new(t_blocked));
        sched.tasks.insert(952, Box::new(t_running));
        assert!(sched.publish_live_cell_owner(owner));
        let _ = sched.push_ready(950);

        // Stop at tick 100: Ready -> Stopped, Blocked stays Blocked, Running waits for user-return.
        assert!(sched.stop_cell_incarnation(owner, StopReason::Tstp, 100));
        assert_eq!(
            sched.cell_stop_reason(CellId(50), 1),
            Some(StopReason::Tstp)
        );
        assert_eq!(sched.tasks.get(&950).unwrap().state, TaskState::Stopped);
        assert_eq!(sched.tasks.get(&950).unwrap().heartbeat_deadline, None);
        assert_eq!(
            sched.tasks.get(&950).unwrap().paused_heartbeat_remaining,
            Some(50)
        );
        assert!(matches!(
            sched.tasks.get(&951).unwrap().state,
            TaskState::Blocked { .. }
        ));
        assert_eq!(
            sched.tasks.get(&951).unwrap().paused_heartbeat_remaining,
            Some(100)
        );
        assert_eq!(sched.tasks.get(&952).unwrap().state, TaskState::Running);
        assert_eq!(
            sched.tasks.get(&952).unwrap().paused_heartbeat_remaining,
            Some(80)
        );

        // TelemetryTaskV1 compatibility: TaskState::Stopped maps to "stopped" in
        // diagnostics (and WAITING = 2 in encode_task_state, verified in task tests).
        assert_eq!(
            crate::task::tcb::task_state_name(&TaskState::Stopped),
            "stopped"
        );

        // Waking Blocked worker 951 while stopped intercepts at push_ready into Stopped.
        sched.tasks.get_mut(&951).unwrap().state = TaskState::Ready;
        let wake = sched.push_ready(951);
        assert_eq!(wake.priority, 0);
        assert_eq!(sched.tasks.get(&951).unwrap().state, TaskState::Stopped);

        // Running worker 952 parks cleanly at user-mode return boundary.
        assert!(sched.park_running_if_cell_stopped(952, 120));
        assert_eq!(sched.tasks.get(&952).unwrap().state, TaskState::Stopped);

        // Long stop (10_000 ticks > original heartbeat deadline 150): continue restores budgets.
        let woken = sched.continue_cell_incarnation(owner, 10_100);
        assert_eq!(woken, 3);
        assert_eq!(sched.cell_stop_reason(CellId(50), 1), None);
        assert_eq!(sched.tasks.get(&950).unwrap().state, TaskState::Ready);
        assert_eq!(
            sched.tasks.get(&950).unwrap().heartbeat_deadline,
            Some(10_150)
        );
        assert_eq!(
            sched.tasks.get(&951).unwrap().heartbeat_deadline,
            Some(10_200)
        );
        assert_eq!(
            sched.tasks.get(&952).unwrap().heartbeat_deadline,
            Some(10_180)
        );

        // Stopping again and calling exit_task cleans up all Stopped threads cleanly.
        assert!(sched.stop_cell_incarnation(owner, StopReason::User, 10_200));
        sched.exit_task(950, usize::MAX);
        assert_eq!(sched.cell_stop_reason(CellId(50), 1), None);

        for tid in [950, 951, 952] {
            crate::sched::hart_local::ready::remove_from_all(tid);
        }
    }
}

/// Default entry point for kernel tasks
#[no_mangle]
extern "C" fn task_entry_point() {
    // SAFETY: This is the entry point for new tasks. We need to:
    // 1. Force unlock the scheduler (safe because we're in a new task context)
    // 2. Initialize HAL for this task context
    // 3. Enable interrupts (safe because stack is properly set up)
    unsafe {
        crate::task::SCHEDULER.force_unlock();
        crate::hal::arch::init();
        // Enable Interrupts MANUALLY now that we're safe and stack is clean
        crate::hal::arch::enable_interrupts();
    }
    info!("Task started!");
    loop {
        for _ in 0..10_000_000 {
            core::hint::spin_loop();
        }
        info!("Task tick (ID: {})...", crate::task::current_task_id());
        crate::task::yield_cpu();
    }
}
