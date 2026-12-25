//! Private Sv39 roots for native RV64 domains; a root remains private until its builder publishes it.
use super::{
    anon_extent::{AnonProt, AnonWindow, ANON_WINDOW_END, ANON_WINDOW_START},
    cell_quota::Charge,
    frame::{phys_to_virt, OwnedFrame},
    paging::{Flags, PAGE_SIZE},
    tag_pool::{TagLease, TagPool, TagRefusal},
};
use crate::{sync::Spinlock, PhysAddr, VAddr};
use alloc::{boxed::Box, collections::BTreeMap, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use hal::PageTableTrait;
// Exclusive end of the user VA window, from the HAL.
use crate::hal::paging::USER_LIMIT;
static NEXT_DOMAIN: AtomicU64 = AtomicU64::new(1);

/// Width of the architectural tag a root register can carry on this target.
///
/// RV64 `satp` and AArch64 `TTBR0` carry 16-bit ASIDs; x86 PCID is 12-bit. A tag
/// is only ever programmed after the backend has decided the register is usable
/// (x86 needs CPUID `PCID`/`INVPCID` and `CR4.PCIDE`, and a root that cannot carry
/// a tag must use tag 0 with a full flush — never a nonzero value the hardware
/// would ignore or alias).
#[inline]
pub(crate) const fn asid_width() -> usize {
    if cfg!(target_arch = "x86_64") {
        12
    } else {
        16
    }
}

/// Test-hooks view of how many domain identities have been issued. The admission
/// selftest uses it to prove a refused launch creates no domain at all.
#[cfg(all(
    feature = "native-domains",
    feature = "test-hooks",
    target_arch = "riscv64"
))]
pub(crate) fn domain_identity_counter() -> u64 {
    NEXT_DOMAIN.load(Ordering::Relaxed)
}
#[cfg(feature = "test-hooks")]
static FAIL_ALLOCATION_AFTER: AtomicUsize = AtomicUsize::new(usize::MAX);
#[cfg(feature = "test-hooks")]
static FAIL_NEXT_MAP: AtomicU8 = AtomicU8::new(0);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DomainId(u64);
impl DomainId {
    /// Stable per-domain identity for hart-local bookkeeping; it grants no mapping authority.
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MappingKind {
    Private,
    ImmutableImage,
    SharedAbi,
    Grant,
    Anonymous,
}

const ANON_CHUNK_PAGES: usize = 512;
#[allow(dead_code)]
const ANON_CHUNK_BYTES: usize = ANON_CHUNK_PAGES * PAGE_SIZE;
type AnonChunk = Box<[Option<OwnedFrame>; ANON_CHUNK_PAGES]>;

fn anon_prot_flags(prot: AnonProt) -> Flags {
    let rw = match prot {
        AnonProt::None => 0,
        AnonProt::Read => Flags::READ,
        AnonProt::ReadWrite => Flags::READ | Flags::WRITE,
    };
    user_flags(Flags::from_bits(rw))
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressSpaceState {
    Live = 1,
    Dying = 2,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AddressSpaceError {
    OutOfMemory,
    InvalidMapping,
    InvalidHart,
    WriteExecute,
    NotFound,
    Dying,
    InvalidationUnacknowledged,
}
/// A copy lease counted until its guard is dropped; Phase 03 will wait for these before revoking pages.
pub struct CopyReader<'a> {
    address_space: &'a AddressSpace,
}
impl Drop for CopyReader<'_> {
    fn drop(&mut self) {
        self.address_space
            .copy_readers
            .fetch_sub(1, Ordering::Release);
    }
}
/// A mapping is auditable without consulting global SAS state.
#[derive(Clone, Copy, Debug)]
pub struct MappingEntry {
    pub virtual_address: VAddr,
    pub physical_address: PhysAddr,
    pub kind: MappingKind,
    pub flags: Flags,
}
/// A supervisor page can only be supplied by kernel code as part of its narrow map list.
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub(crate) struct SupervisorMapping {
    virtual_address: VAddr,
    physical_address: PhysAddr,
    flags: Flags,
}
impl SupervisorMapping {
    #[cfg(all(
        feature = "native-domains",
        feature = "test-hooks",
        target_arch = "riscv64"
    ))]
    pub(crate) fn identity_page(
        physical_address: PhysAddr,
        flags: Flags,
    ) -> Result<Self, AddressSpaceError> {
        if !physical_address.is_multiple_of(PAGE_SIZE) || flags.bits() & Flags::USER != 0 {
            return Err(AddressSpaceError::InvalidMapping);
        }
        Ok(Self {
            virtual_address: physical_address,
            physical_address,
            flags,
        })
    }
}
#[derive(Clone, Copy)]
pub(crate) struct ExistingUserMapping {
    virtual_address: VAddr,
    physical_address: PhysAddr,
    kind: MappingKind,
    flags: Flags,
}
/// One zeroed frame for a domain (root, intermediate table or private page),
/// billed to `charge`'s memory account. Over the limit it is refused before a
/// frame is taken, as an `OutOfMemory` map failure.
fn allocate_owned_frame(charge: Charge) -> Result<OwnedFrame, AddressSpaceError> {
    #[cfg(feature = "test-hooks")]
    {
        let remaining = FAIL_ALLOCATION_AFTER.load(Ordering::Acquire);
        if remaining == 0 {
            return Err(AddressSpaceError::OutOfMemory);
        }
        if remaining != usize::MAX {
            FAIL_ALLOCATION_AFTER.store(remaining - 1, Ordering::Release);
        }
    }
    let frame = OwnedFrame::allocate(charge).ok_or(AddressSpaceError::OutOfMemory)?;
    // SAFETY: the newly allocated frame is exclusively owned by this value.
    unsafe {
        core::ptr::write_bytes(
            phys_to_virt(frame.physical_address()) as *mut u8,
            0,
            PAGE_SIZE,
        );
    }
    Ok(frame)
}
#[derive(Clone, Copy)]
struct RequestedMapping {
    virtual_address: VAddr,
    kind: MappingKind,
    flags: Flags,
}

/// The uncommitted transaction. Dropping it returns roots, intermediate tables, and pages.
pub struct AddressSpaceBuilder {
    identity: DomainId,
    supervisor: Vec<SupervisorMapping>,
    requests: Vec<RequestedMapping>,
    existing_user: Vec<ExistingUserMapping>,
    /// Whether the shared supervisor ranges are already in `supervisor`.
    ///
    /// A published private root that lacks them is not a slow root, it is a dead
    /// one: a hart that switches to it cannot fetch its own trap vector, so it
    /// never reaches the handler that publishes a tag invalidation — which leaves
    /// every later release of that tag unconfirmed and therefore retained. `build`
    /// therefore adds them for every root that did not already ask for them.
    shared_supervisor: bool,
    /// The incarnation every frame of the root is billed to.
    charge: Charge,
}
impl Default for AddressSpaceBuilder {
    fn default() -> Self {
        Self::new()
    }
}
impl AddressSpaceBuilder {
    /// A root billed to the kernel.
    pub fn new() -> Self {
        Self {
            identity: DomainId(NEXT_DOMAIN.fetch_add(1, Ordering::Relaxed)),
            supervisor: Vec::new(),
            requests: Vec::new(),
            existing_user: Vec::new(),
            shared_supervisor: false,
            charge: Charge::KERNEL,
        }
    }

    /// Bill every frame of the root — at build and as it grows later — to
    /// `charge`'s memory account.
    pub(crate) fn bill_to(&mut self, charge: Charge) {
        self.charge = charge;
    }

    pub(crate) fn allow_supervisor(&mut self, mapping: SupervisorMapping) {
        self.supervisor.push(mapping);
    }

    pub(crate) fn map_registered_execution(&mut self, kernel_stack: &crate::task::stack::Stack) {
        self.map_shared_supervisor();
        // The cell's own kernel stack is a leaf of THIS root. It stays
        // supervisor-only, but it must be non-global: the trap path reprograms
        // `TTBR0_EL1` to the kernel root while still running on this stack, and
        // the kernel root's own identity leaf for the same address — not a
        // surviving global entry of this root — is what must carry the handler.
        // Task teardown then retires it with an ASID-targeted flush.
        let flags = Flags::from_bits(
            Flags::VALID
                | Flags::READ
                | Flags::WRITE
                | Flags::ACCESSED
                | Flags::DIRTY
                | Flags::NON_GLOBAL,
        );
        for address in (kernel_stack.usable_start()..kernel_stack.top).step_by(PAGE_SIZE) {
            self.allow_supervisor(SupervisorMapping {
                virtual_address: address,
                physical_address: address,
                flags,
            });
        }
    }

    /// Map the shared kernel/supervisor ranges into this root.
    ///
    /// Every published private root needs these: a hart that switches to a root
    /// without them cannot fetch its own trap vector, so it never reaches the
    /// handler that acknowledges an invalidation — an unacknowledged remote hart
    /// is what that produces, not a slow one. `map_registered_execution` calls
    /// this first; a fixture that builds a root for a task the scheduler may
    /// dispatch must call it too.
    pub(crate) fn map_shared_supervisor(&mut self) {
        use crate::memory::domain_supervisor_registry::{shared_snapshot, SupervisorRangeKind};

        if self.shared_supervisor {
            return;
        }
        self.shared_supervisor = true;

        for range in shared_snapshot() {
            let flags = match range.kind {
                SupervisorRangeKind::StaticText => {
                    Flags::from_bits(Flags::VALID | Flags::READ | Flags::EXECUTE | Flags::ACCESSED)
                }
                SupervisorRangeKind::StaticReadOnly => {
                    Flags::from_bits(Flags::VALID | Flags::READ | Flags::ACCESSED)
                }
                SupervisorRangeKind::StaticWritable
                | SupervisorRangeKind::KernelHeap
                | SupervisorRangeKind::KernelStack
                | SupervisorRangeKind::PrivatePageTable => Flags::from_bits(
                    Flags::VALID | Flags::READ | Flags::WRITE | Flags::ACCESSED | Flags::DIRTY,
                ),
                SupervisorRangeKind::DeviceMmio => Flags::from_bits(
                    Flags::VALID
                        | Flags::READ
                        | Flags::WRITE
                        | Flags::DEVICE
                        | Flags::ACCESSED
                        | Flags::DIRTY,
                ),
            };
            for address in (range.start..range.end).step_by(PAGE_SIZE) {
                self.allow_supervisor(SupervisorMapping {
                    virtual_address: address,
                    physical_address: address,
                    flags,
                });
            }
        }
    }

    pub fn map_existing_user_page(
        &mut self,
        virtual_address: VAddr,
        physical_address: PhysAddr,
        kind: MappingKind,
        flags: Flags,
    ) -> Result<(), AddressSpaceError> {
        validate_user_mapping(virtual_address, flags)?;
        self.existing_user.push(ExistingUserMapping {
            virtual_address,
            physical_address,
            kind,
            flags,
        });
        Ok(())
    }

    pub fn map_user_page(
        &mut self,
        virtual_address: VAddr,
        kind: MappingKind,
        flags: Flags,
    ) -> Result<(), AddressSpaceError> {
        validate_user_mapping(virtual_address, flags)?;
        self.requests.push(RequestedMapping {
            virtual_address,
            kind,
            flags,
        });
        Ok(())
    }
    pub fn build(self) -> Result<Arc<AddressSpace>, AddressSpaceError> {
        self.build_inner(
            #[cfg(feature = "p01-trace")]
            None,
        )
    }

    fn build_inner(
        mut self,
        #[cfg(feature = "p01-trace")] owner: Option<crate::p01_measurement::Owner>,
    ) -> Result<Arc<AddressSpace>, AddressSpaceError> {
        // Observe the actual Arc/header and retained Vec allocations. A fixture
        // root has shared source custody; launch supplies its finalized root owner.
        #[cfg(feature = "p01-trace")]
        let _semantic = crate::memory::heap::p01_owner::creation(
            owner,
            if owner.is_some() {
                crate::memory::heap::p01_owner::DOMAIN_BACKING
            } else {
                crate::memory::heap::p01_owner::DOMAIN_SHARED
            },
        );
        // Every published private root carries the shared supervisor ranges.
        // Production callers ask for them through `map_registered_execution`;
        // a fixture that only wants a private mapping gets them here, because
        // the scheduler may dispatch any task that owns the root.
        self.map_shared_supervisor();
        let AddressSpaceBuilder {
            identity,
            #[allow(unused_variables)]
            supervisor,
            requests,
            existing_user,
            shared_supervisor: _,
            charge,
        } = self;
        // Claim the architectural tag before anything is allocated: when every tag
        // is held by a live root, or the owner incarnation already holds its
        // private tag, the builder must refuse the domain (no reuse of a live
        // tag, no SAS fallback), and a refused build leaves no frame behind.
        let tag = PRIVATE_ASIDS.acquire(charge).map_err(|refusal| {
            if refusal == TagRefusal::OwnerLimit {
                log::warn!(
                    "[asid] domain {} refused: cell {} generation {} already holds its private tag",
                    identity.raw(),
                    charge.cell().0,
                    charge.generation()
                );
            }
            AddressSpaceError::OutOfMemory
        })?;
        let tag = UnboundTag(Some(tag));
        let root = allocate_owned_frame(charge)?;
        // SAFETY: root is a zeroed private page frame and PageTable has the same page layout.
        unsafe {
            core::ptr::write(
                phys_to_virt(root.physical_address()) as *mut hal::PageTable,
                hal::PageTable::empty(),
            );
        }
        #[cfg(target_arch = "x86_64")]
        if let Some(kernel_root_phys) = *crate::memory::paging::KERNEL_ROOT.lock() {
            let kernel_pml4 =
                unsafe { &*(phys_to_virt(kernel_root_phys) as *const hal::PageTable) };
            let new_pml4 =
                unsafe { &mut *(phys_to_virt(root.physical_address()) as *mut hal::PageTable) };
            new_pml4.copy_kernel_higher_half(kernel_pml4);
        }
        let mut table_frames = Vec::new();
        let mut frames = Vec::new();
        let mut ledger = Vec::new();
        // Every mapping below pushes one entry into `ledger` (32 bytes) and one
        // into `frames` (8 bytes), and both counts are known here. `Vec::push`
        // grows through the infallible allocator, so a growth that cannot be
        // satisfied halts the kernel instead of failing the spawn — measured
        // 2026-10-03: this ledger's growth to 208 entries / 6 656 bytes is what
        // ended the capacity sweep at ~150 parked cells.
        let mapping_count = supervisor.len() + requests.len() + existing_user.len();
        ledger
            .try_reserve_exact(mapping_count)
            .map_err(|_| AddressSpaceError::OutOfMemory)?;
        frames
            .try_reserve_exact(mapping_count)
            .map_err(|_| AddressSpaceError::OutOfMemory)?;
        for mapping in supervisor {
            if mapping.virtual_address < 0x0000_8000_0000_0000 {
                map_page(
                    charge,
                    root.physical_address(),
                    &mut table_frames,
                    mapping.virtual_address,
                    mapping.physical_address,
                    mapping.flags,
                )?;
            }
        }
        for request in requests {
            let page = allocate_owned_frame(charge)?;
            map_page(
                charge,
                root.physical_address(),
                &mut table_frames,
                request.virtual_address,
                page.physical_address(),
                user_flags(request.flags),
            )?;
            ledger.push(MappingEntry {
                virtual_address: request.virtual_address,
                physical_address: page.physical_address(),
                kind: request.kind,
                flags: user_flags(request.flags),
            });
            frames.push(page);
        }
        for mapping in existing_user {
            map_page(
                charge,
                root.physical_address(),
                &mut table_frames,
                mapping.virtual_address,
                mapping.physical_address,
                user_flags(mapping.flags),
            )?;
            ledger.push(MappingEntry {
                virtual_address: mapping.virtual_address,
                physical_address: mapping.physical_address,
                kind: mapping.kind,
                flags: user_flags(mapping.flags),
            });
        }
        #[cfg(feature = "test-hooks")]
        let supervisor_registrations =
            register_private_table_frames(&root, &table_frames, identity.raw())?;
        ledger.sort_unstable_by_key(|e| e.virtual_address);
        Ok(Arc::new(AddressSpace {
            identity,
            charge,
            generation: NEXT_DOMAIN.fetch_add(1, Ordering::Relaxed),
            tag: core::mem::ManuallyDrop::new(tag.bind()),
            #[cfg(feature = "p01-trace")]
            p01_owner: owner,
            state: AtomicU8::new(AddressSpaceState::Live as u8),
            invalidation_pending: Spinlock::new(Vec::new()),
            ledger: Spinlock::new(ledger),
            copy_readers: AtomicUsize::new(0),
            current_harts: AtomicUsize::new(0),
            table_frames: Spinlock::new(table_frames),
            frames: Spinlock::new(frames),
            anon_op_lock: Spinlock::new(()),
            anon: Spinlock::new(AnonWindow::new()),
            anon_chunks: Spinlock::new(BTreeMap::new()),
            anon_table_frames: Spinlock::new(BTreeMap::new()),
            #[cfg(feature = "test-hooks")]
            supervisor_registrations,
            root: core::mem::ManuallyDrop::new(root),
        }))
    }
}

/// A published private root. Its root frame is manually released only after the
/// tag's completion boundary; an unacknowledged teardown hands it — and every
/// frame behind the tag — to the deferred-release reaper, which quarantines them
/// only after its own bounded retry budget is spent.
pub struct AddressSpace {
    identity: DomainId,
    /// The incarnation every frame of this root is billed to, including the
    /// tables and private pages it allocates as it grows.
    charge: Charge,
    generation: u64,
    /// The root's private tag, from [`PRIVATE_ASIDS`]. Released (or handed to
    /// the deferred-release reaper) in `Drop`, before any frame goes back.
    tag: core::mem::ManuallyDrop<TagLease>,
    #[cfg(feature = "p01-trace")]
    p01_owner: Option<crate::p01_measurement::Owner>,
    state: AtomicU8,
    /// VAs removed from the ledger but not yet safe to remap under this tag.
    invalidation_pending: Spinlock<Vec<VAddr>>,
    ledger: Spinlock<Vec<MappingEntry>>,
    copy_readers: AtomicUsize,
    current_harts: AtomicUsize,
    frames: Spinlock<Vec<OwnedFrame>>,
    /// Intermediate Sv39 page-table frames, separate from user mappings.
    table_frames: Spinlock<Vec<OwnedFrame>>,
    /// Serializes concurrent `AnonMemory` operations on this private root.
    #[allow(dead_code)]
    anon_op_lock: Spinlock<()>,
    /// Extent-indexed anonymous VA table for `[ANON_WINDOW_START, ANON_WINDOW_END)`.
    anon: Spinlock<AnonWindow>,
    /// 2 MiB sparse frame chunks holding `OwnedFrame`s billed to `Account::Anon`.
    anon_chunks: Spinlock<BTreeMap<usize, AnonChunk>>,
    /// Intermediate page-table frames created for anonymous mappings, billed to `Account::Anon`.
    anon_table_frames: Spinlock<BTreeMap<PhysAddr, OwnedFrame>>,
    /// Registry tokens retire before the root/page tables return to the allocator.
    #[cfg(feature = "test-hooks")]
    supervisor_registrations: Vec<crate::memory::domain_supervisor_registry::SupervisorRangeId>,
    root: core::mem::ManuallyDrop<OwnedFrame>,
}

impl AddressSpace {
    #[cfg(feature = "p01-trace")]
    fn p01_creation(&self) -> crate::memory::heap::p01_owner::Creation {
        crate::memory::heap::p01_owner::creation(
            self.p01_owner,
            if self.p01_owner.is_some() {
                crate::memory::heap::p01_owner::DOMAIN_BACKING
            } else {
                crate::memory::heap::p01_owner::DOMAIN_SHARED
            },
        )
    }

    pub fn identity(&self) -> DomainId {
        self.identity
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn ledger(&self) -> alloc::vec::Vec<MappingEntry> {
        self.ledger.lock().clone()
    }
    pub fn root_ppn(&self) -> usize {
        self.root.physical_address() >> 12
    }
    pub fn asid(&self) -> usize {
        self.tag.value() as usize
    }

    /// Reports whether new scheduling work may still target this private root.
    #[inline]
    pub fn is_live(&self) -> bool {
        self.state.load(Ordering::Acquire) == AddressSpaceState::Live as u8
    }
    /// Acquires a copy lease only while the root is live. A concurrent retirement makes the lease unavailable.
    pub fn acquire_copy_reader(&self) -> Result<CopyReader<'_>, AddressSpaceError> {
        if self.state.load(Ordering::Acquire) != AddressSpaceState::Live as u8 {
            return Err(AddressSpaceError::Dying);
        }
        self.copy_readers.fetch_add(1, Ordering::AcqRel);
        if self.state.load(Ordering::Acquire) == AddressSpaceState::Live as u8 {
            Ok(CopyReader {
                address_space: self,
            })
        } else {
            self.copy_readers.fetch_sub(1, Ordering::Release);
            Err(AddressSpaceError::Dying)
        }
    }
    pub fn copy_reader_count(&self) -> usize {
        self.copy_readers.load(Ordering::Acquire)
    }
    /// Ledger record (flags + physical frame) for one mapped page base,
    /// without cloning the whole ledger. Used by the user-copy probe pass;
    /// the caller still confirms the live PTE before moving bytes.
    #[allow(dead_code)]
    pub(crate) fn page_proof_for(&self, virtual_address: VAddr) -> Option<(Flags, PhysAddr)> {
        if (ANON_WINDOW_START..ANON_WINDOW_END).contains(&virtual_address) {
            let prot = {
                let anon = self.anon.lock();
                anon.lookup_page(virtual_address)
            };
            if let Some(prot) = prot {
                if !prot.readable() {
                    return None;
                }
                // SAFETY: caller holds a CopyReader pinning this root and its tables live.
                let leaf = unsafe {
                    crate::hal::paging::leaf(self.root.physical_address(), virtual_address)
                }?;
                if !leaf.valid || !leaf.user || !leaf.read || (prot.writable() && !leaf.write) {
                    return None;
                }
                return Some((anon_prot_flags(prot), leaf.pa));
            }
        }
        let ledger = self.ledger.lock();
        let idx = ledger
            .binary_search_by_key(&virtual_address, |e| e.virtual_address)
            .ok()?;
        let entry = &ledger[idx];
        Some((entry.flags, entry.physical_address))
    }

    fn insert_ledger_entry(ledger: &mut Vec<MappingEntry>, entry: MappingEntry) {
        match ledger.binary_search_by_key(&entry.virtual_address, |e| e.virtual_address) {
            Ok(pos) => ledger[pos] = entry,
            Err(pos) => ledger.insert(pos, entry),
        }
    }
    /// Records a hart executing this root; clearing remains available after retirement for Phase 06 acknowledgement.
    pub fn set_current_hart(&self, hart: usize, current: bool) -> Result<(), AddressSpaceError> {
        if hart >= usize::BITS as usize {
            return Err(AddressSpaceError::InvalidHart);
        }
        if current && self.state.load(Ordering::Acquire) != AddressSpaceState::Live as u8 {
            return Err(AddressSpaceError::Dying);
        }
        let bit = 1usize << hart;
        if current {
            self.current_harts.fetch_or(bit, Ordering::AcqRel);
        } else {
            self.current_harts.fetch_and(!bit, Ordering::AcqRel);
        }
        Ok(())
    }
    /// Pins this hart as an executor of this root, failing closed against the
    /// selection-time TOCTOU where retirement lands between the Live check and
    /// the pin. Mirrors `acquire_copy_reader`'s double-check: a retirement that
    /// races the pin makes it unavailable, while retirement AFTER a successful
    /// pin is legal — the set bit pins the space against teardown drain until
    /// the owning hart clears it on its next transition away from this root.
    pub fn begin_execution(&self, hart: usize) -> Result<(), AddressSpaceError> {
        if hart >= usize::BITS as usize {
            return Err(AddressSpaceError::InvalidHart);
        }
        if self.state.load(Ordering::Acquire) != AddressSpaceState::Live as u8 {
            return Err(AddressSpaceError::Dying);
        }
        let bit = 1usize << hart;
        let prior = self.current_harts.fetch_or(bit, Ordering::AcqRel);
        if self.state.load(Ordering::Acquire) == AddressSpaceState::Live as u8 {
            Ok(())
        } else if prior & bit == 0 {
            // Roll back only our own pin: the bit may have been set before we
            // raced (same-domain reselection already executing this root), and
            // erasing a pre-existing pin would drop the hart out of the drain
            // set while it still executes on this root.
            self.current_harts.fetch_and(!bit, Ordering::Release);
            Err(AddressSpaceError::Dying)
        } else {
            Err(AddressSpaceError::Dying)
        }
    }
    pub fn current_harts(&self) -> usize {
        self.current_harts.load(Ordering::Acquire)
    }
    /// Reserve a retired VA until the old translation has been invalidated.
    /// Lock order for mutations is pending -> ledger -> table_frames -> frames;
    /// copy proofs use only ledger, so draining readers never holds that lock.
    fn begin_unmap(
        &self,
        virtual_address: VAddr,
        kind: Option<MappingKind>,
    ) -> Result<MappingEntry, AddressSpaceError> {
        let mut pending = self.invalidation_pending.lock();
        self.forget_confirmed_reservations(&mut pending);
        if pending.contains(&virtual_address) {
            return Err(AddressSpaceError::NotFound);
        }
        let mut ledger = self.ledger.lock();
        let position = ledger
            .iter()
            .position(|entry| {
                entry.virtual_address == virtual_address
                    && kind.is_none_or(|kind| entry.kind == kind)
            })
            .ok_or(AddressSpaceError::NotFound)?;
        #[cfg(feature = "p01-trace")]
        let _semantic = self.p01_creation();
        pending.push(virtual_address);
        Ok(ledger.remove(position))
    }

    fn abort_unmap(&self, entry: MappingEntry) {
        let mut pending = self.invalidation_pending.lock();
        #[cfg(feature = "p01-trace")]
        let _semantic = self.p01_creation();
        Self::insert_ledger_entry(&mut self.ledger.lock(), entry);
        pending.retain(|address| *address != entry.virtual_address);
    }

    fn finish_unmap(&self, virtual_address: VAddr) {
        self.invalidation_pending
            .lock()
            .retain(|address| *address != virtual_address);
    }

    /// Drop VA reservations whose tag invalidation the deferred reaper has since
    /// confirmed.
    ///
    /// A reservation exists only while the tag's invalidation is unconfirmed: it
    /// is what keeps a retired address from being published again under a tag a
    /// remote hart can still resolve. Clearing it on the first mutation after the
    /// acknowledgement lands is what makes a deferred release *recoverable* — with
    /// the reservation left in place the address would stay refused for the
    /// lifetime of the space even though its frames are gone, and a failed release
    /// would never become a completed one.
    fn forget_confirmed_reservations(&self, pending: &mut Vec<VAddr>) {
        if !pending.is_empty()
            && !crate::memory::deferred_release::tag_invalidation_unconfirmed(self.asid())
        {
            pending.clear();
        }
    }

    /// Test-hooks: frames this root still owns — its user leaves, its page-table
    /// frames and its root frame.
    ///
    /// A fixture accounting for a deferred release needs this because a frame can
    /// be owned by a root, queued for the deferred release of a *detached* table,
    /// or held by a grant record, and only the middle one is visible through the
    /// allocator's free count.
    #[cfg(feature = "test-hooks")]
    #[cfg_attr(
        not(cellos_domain_grants),
        allow(dead_code) // reason: the grant fixtures assert on it
    )]
    pub(crate) fn owned_frame_count(&self) -> usize {
        1 + self.frames.lock().len() + self.table_frames.lock().len()
    }

    /// Release one retired address whose tag invalidation has been confirmed.
    ///
    /// The grant lifecycle owns the addresses it revoked and asks for this once
    /// the deferred release reports the tag confirmed; a no-op address (never
    /// reserved, or already released) is harmless.
    #[cfg_attr(
        not(cellos_domain_grants),
        allow(dead_code) // reason: the grant lifecycle calls it
    )]
    pub(crate) fn release_reserved_address(&self, virtual_address: VAddr) {
        self.finish_unmap(virtual_address);
    }

    pub fn map_private_page(
        &self,
        virtual_address: VAddr,
        kind: MappingKind,
        flags: Flags,
    ) -> Result<(), AddressSpaceError> {
        validate_user_mapping(virtual_address, flags)?;
        let mut pending = self.invalidation_pending.lock();
        self.forget_confirmed_reservations(&mut pending);
        if pending.contains(&virtual_address) {
            return Err(AddressSpaceError::InvalidMapping);
        }
        let mut ledger = self.ledger.lock();
        drop(pending);
        if self.state.load(Ordering::Acquire) != AddressSpaceState::Live as u8
            || ledger
                .binary_search_by_key(&virtual_address, |entry| entry.virtual_address)
                .is_ok()
        {
            return Err(AddressSpaceError::Dying);
        }
        // Reserve ledger space before mapping: a late reservation failure after
        // the PTE is installed would create an orphaned mapping.
        ledger
            .try_reserve(1)
            .map_err(|_| AddressSpaceError::OutOfMemory)?;
        let page = allocate_owned_frame(self.charge)?;
        let mut table_frames = self.table_frames.lock();
        let mut frames = self.frames.lock();
        let mut pruned_tables = Vec::new();
        #[cfg(feature = "p01-trace")]
        let _semantic = self.p01_creation();
        let result = map_page_retaining_pruned_tables(
            self.charge,
            self.root.physical_address(),
            &mut table_frames,
            &mut pruned_tables,
            virtual_address,
            page.physical_address(),
            user_flags(flags),
        );
        #[cfg(feature = "p01-trace")]
        drop(_semantic);
        if let Err(error) = result {
            // Allocation can publish an intermediate table before failing. The
            // rollback detached that table, and the tag's invalidation is what
            // makes releasing it safe; unconfirmed, both it and the leaf it was
            // to carry are retained for the reaper instead of leaking here.
            if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
                pruned_tables.push(page);
                crate::memory::deferred_release::defer_frames(
                    self.asid(),
                    self.identity.raw(),
                    pruned_tables,
                    "private map rollback invalidation unacknowledged",
                );
                return Err(AddressSpaceError::InvalidationUnacknowledged);
            }
            return Err(error);
        }
        drop(pruned_tables);
        #[cfg(feature = "p01-trace")]
        let _semantic = self.p01_creation();
        Self::insert_ledger_entry(
            &mut ledger,
            MappingEntry {
                virtual_address,
                physical_address: page.physical_address(),
                kind,
                flags: user_flags(flags),
            },
        );
        frames.push(page);
        Ok(())
    }

    /// Map a newly allocated task's existing stack frames into this live domain
    /// before that task becomes runnable. Kernel stacks remain supervisor-only;
    /// user stacks receive the normal private writable user mapping.
    ///
    /// A failed map rolls its own PTEs back. When the tag's invalidation cannot be
    /// confirmed the rollback retains the tables it owns and returns
    /// `InvalidationUnacknowledged`: the caller's stack backing is then still
    /// reachable through this tag on another hart, so the caller must keep those
    /// frames out of the allocator — the same rule
    /// [`Self::unmap_existing_task_stacks`] states.
    pub(crate) fn map_existing_task_stacks(
        &self,
        kernel_stack: &crate::task::stack::Stack,
        user_stack: &crate::task::stack::Stack,
    ) -> Result<(), AddressSpaceError> {
        if self.state.load(Ordering::Acquire) != AddressSpaceState::Live as u8 {
            return Err(AddressSpaceError::Dying);
        }

        // Same class as `map_registered_execution`'s kernel-stack leaves: a leaf
        // of THIS root only, retired with an ASID-targeted flush.
        let supervisor_flags = Flags::from_bits(
            Flags::VALID
                | Flags::READ
                | Flags::WRITE
                | Flags::ACCESSED
                | Flags::DIRTY
                | Flags::NON_GLOBAL,
        );
        let user_stack_flags = Flags::from_bits(
            Flags::VALID | Flags::READ | Flags::WRITE | Flags::ACCESSED | Flags::DIRTY,
        );
        let mut mapped = Vec::new();
        mapped
            .try_reserve_exact(kernel_stack.pages + user_stack.pages)
            .map_err(|_| {
                log::error!(
                    "[mem] OOM: cell stack pages ({} kernel + {} user)",
                    kernel_stack.pages,
                    user_stack.pages
                );
                AddressSpaceError::OutOfMemory
            })?;

        let mut pending = self.invalidation_pending.lock();
        self.forget_confirmed_reservations(&mut pending);
        let mut ledger = self.ledger.lock();
        if pending.iter().any(|address| {
            (kernel_stack.usable_start()..kernel_stack.top).contains(address)
                || (user_stack.usable_start()..user_stack.top).contains(address)
        }) {
            return Err(AddressSpaceError::InvalidMapping);
        }
        drop(pending);
        if self.state.load(Ordering::Acquire) != AddressSpaceState::Live as u8 {
            return Err(AddressSpaceError::Dying);
        }
        if (user_stack.usable_start()..user_stack.top)
            .step_by(PAGE_SIZE)
            .any(|address| {
                ledger
                    .binary_search_by_key(&address, |entry| entry.virtual_address)
                    .is_ok()
            })
        {
            return Err(AddressSpaceError::InvalidMapping);
        }
        let user_pages = (user_stack.top - user_stack.usable_start()) / PAGE_SIZE;
        ledger
            .try_reserve(user_pages)
            .map_err(|_| AddressSpaceError::OutOfMemory)?;
        let mut table_frames = self.table_frames.lock();
        #[cfg(feature = "p01-trace")]
        let _semantic = self.p01_creation();
        let mut pruned_table_frames = Vec::new();
        let mut unacked = false;
        let result = (|| {
            for address in (kernel_stack.usable_start()..kernel_stack.top).step_by(PAGE_SIZE) {
                let physical_address = crate::memory::paging::virt_to_phys(address)
                    .ok_or(AddressSpaceError::InvalidMapping)?;
                map_page_retaining_pruned_tables(
                    self.charge,
                    self.root.physical_address(),
                    &mut table_frames,
                    &mut pruned_table_frames,
                    address,
                    physical_address,
                    supervisor_flags,
                )?;
                mapped.push(address);
            }
            for address in (user_stack.usable_start()..user_stack.top).step_by(PAGE_SIZE) {
                let physical_address = crate::memory::paging::virt_to_phys(address)
                    .ok_or(AddressSpaceError::InvalidMapping)?;
                map_page_retaining_pruned_tables(
                    self.charge,
                    self.root.physical_address(),
                    &mut table_frames,
                    &mut pruned_table_frames,
                    address,
                    physical_address,
                    user_flags(user_stack_flags),
                )?;
                // Sorted insert: `page_proof_for` binary-searches this ledger,
                // and capacity was reserved above, so this never reallocates.
                Self::insert_ledger_entry(
                    &mut ledger,
                    MappingEntry {
                        virtual_address: address,
                        physical_address,
                        kind: MappingKind::Private,
                        flags: user_flags(user_stack_flags),
                    },
                );
                mapped.push(address);
            }
            Ok(())
        })();
        #[cfg(feature = "p01-trace")]
        drop(_semantic);
        if result.is_err() {
            for address in mapped.into_iter().rev() {
                unmap_existing_page(
                    self.root.physical_address(),
                    &mut table_frames,
                    &mut pruned_table_frames,
                    address,
                );
            }
            ledger.retain(|entry| {
                entry.virtual_address < user_stack.usable_start()
                    || entry.virtual_address >= user_stack.top
            });
            // Both stack ranges belong to this private tag. A current-root
            // page flush cannot invalidate an inactive private root.
            if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
                unacked = true;
            }
        }
        // The stack backing belongs to the caller, who frees it as soon as this
        // returns Err, and it is not this space's to retain. The tables this
        // rollback did own are deferred; the caller is told, through
        // `InvalidationUnacknowledged`, that it must keep the backing out of the
        // allocator until the tag is confirmed.
        if unacked {
            crate::memory::deferred_release::defer_frames(
                self.asid(),
                self.identity.raw(),
                pruned_table_frames,
                "stack map rollback invalidation unacknowledged",
            );
            return Err(AddressSpaceError::InvalidationUnacknowledged);
        }
        drop(pruned_table_frames);
        result
    }

    /// Remove a reaped worker's stack mappings before its frames return to the
    /// global allocator.
    ///
    /// Close new user-copy proofs for a reaped worker's stack mappings, drain
    /// proofs already in flight, then remove the PTEs before the frames return
    /// to the global allocator.
    ///
    /// Returns `Err(InvalidationUnacknowledged)` when the tag's invalidation could
    /// not be confirmed: the detached table frames are then retained by
    /// [`crate::memory::deferred_release`], but the stack backing itself belongs to
    /// the caller, so **the caller must keep those frames out of the allocator**
    /// until the tag is confirmed. It is not this method's call to make, because
    /// the backing is not its to hold and the caller is the only owner that can
    /// leak it loudly.
    pub(crate) fn unmap_existing_task_stacks(
        &self,
        kernel_stack: &crate::task::stack::Stack,
        user_stack: &crate::task::stack::Stack,
    ) -> Result<(), AddressSpaceError> {
        // User-copy takes its mapping proof from this ledger while holding a
        // CopyReader. Removing the entries first prevents a reader admitted
        // after this point from reaching the PTE; a reader that already proved
        // one keeps its lease and must drain before unmapping can begin.
        self.ledger.lock().retain(|entry| {
            entry.virtual_address < user_stack.usable_start()
                || entry.virtual_address >= user_stack.top
        });
        while self.copy_readers.load(Ordering::Acquire) > 0 {
            core::hint::spin_loop();
        }

        let mut table_frames = self.table_frames.lock();
        let mut pruned_table_frames = Vec::new();
        for address in (kernel_stack.usable_start()..kernel_stack.top).step_by(PAGE_SIZE) {
            unmap_existing_page(
                self.root.physical_address(),
                &mut table_frames,
                &mut pruned_table_frames,
                address,
            );
        }
        // Keep detached tables until both ranges have been removed.
        for address in (user_stack.usable_start()..user_stack.top).step_by(PAGE_SIZE) {
            unmap_existing_page(
                self.root.physical_address(),
                &mut table_frames,
                &mut pruned_table_frames,
                address,
            );
        }
        drop(table_frames);
        if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
            crate::memory::deferred_release::defer_frames(
                self.asid(),
                self.identity.raw(),
                pruned_table_frames,
                "task-stack unmap invalidation unacknowledged",
            );
            return Err(AddressSpaceError::InvalidationUnacknowledged);
        }
        drop(pruned_table_frames);
        Ok(())
    }

    pub fn unmap_private_page(&self, virtual_address: VAddr) -> Result<(), AddressSpaceError> {
        let entry = self.begin_unmap(virtual_address, None)?;
        // Wait for all in-flight copy readers to drain before unmapping PTE and reclaiming frame.
        while self.copy_readers.load(Ordering::Acquire) > 0 {
            core::hint::spin_loop();
        }
        let mut table_frames = self.table_frames.lock();
        let mut frames = self.frames.lock();
        // An existing (non-owned) page must not be torn down by this API.
        let Some(index) = frames
            .iter()
            .position(|frame| frame.physical_address() == entry.physical_address)
        else {
            drop(frames);
            drop(table_frames);
            self.abort_unmap(entry);
            return Err(AddressSpaceError::NotFound);
        };
        // Detached frames and the leaf stay owned until the tag flush completes.
        let mut detached_tables = Vec::new();
        // SAFETY: the table_frames lock serializes mutations of this private root.
        let table =
            unsafe { &mut *(phys_to_virt(self.root.physical_address()) as *mut hal::PageTable) };
        if table.unmap(virtual_address).is_err() {
            drop(frames);
            drop(table_frames);
            self.abort_unmap(entry);
            return Err(AddressSpaceError::NotFound);
        }
        table.prune_empty(virtual_address, &mut |physical_address| {
            if let Some(index) = table_frames
                .iter()
                .position(|frame| frame.physical_address() == physical_address)
            {
                detached_tables.push(table_frames.remove(index));
            }
        });
        let leaf = frames.remove(index);
        drop(frames);
        drop(table_frames);
        if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
            // The VA stays reserved: remapping it under a tag whose invalidation is
            // unconfirmed would revive a stale translation. The reserved address is
            // released by the next mutation once the reaper confirms the tag, and
            // the frames go with it — retained, never leaked silently.
            detached_tables.push(leaf);
            crate::memory::deferred_release::defer_frames(
                self.asid(),
                self.identity.raw(),
                detached_tables,
                "private-page unmap invalidation unacknowledged",
            );
            return Err(AddressSpaceError::InvalidationUnacknowledged);
        }
        drop(detached_tables);
        drop(leaf);
        self.finish_unmap(virtual_address);
        Ok(())
    }
    /// TEST-ONLY protocol-violation injection for the user-copy fixtures.
    ///
    /// Performs exactly what [`Self::unmap_private_page`] does — ledger
    /// removal, PTE teardown, table pruning, frame release — but skips the
    /// copy-reader drain spin and flushes the local TLB entry so an in-flight
    /// guarded copy is genuinely left with a dangling mapping. The public API
    /// can never produce this interleaving; that is precisely what the
    /// forced-fault fixture proves.
    #[cfg(feature = "test-hooks")]
    pub fn force_unmap_without_drain_for_test(
        &self,
        virtual_address: VAddr,
    ) -> Result<(), AddressSpaceError> {
        let entry = {
            let mut ledger = self.ledger.lock();
            let position = ledger
                .iter()
                .position(|entry| entry.virtual_address == virtual_address)
                .ok_or(AddressSpaceError::NotFound)?;
            ledger.remove(position)
        };
        let mut table_frames = self.table_frames.lock();
        let mut frames = self.frames.lock();
        // SAFETY: only this address space owns and mutates its root.
        let table =
            unsafe { &mut *(phys_to_virt(self.root.physical_address()) as *mut hal::PageTable) };
        table
            .unmap(virtual_address)
            .map_err(|_| AddressSpaceError::NotFound)?;
        crate::hal::paging::flush_tlb_page(virtual_address);
        table.prune_empty(virtual_address, &mut |physical_address| {
            if let Some(index) = table_frames
                .iter()
                .position(|frame| frame.physical_address() == physical_address)
            {
                table_frames.remove(index);
            }
        });
        let index = frames
            .iter()
            .position(|frame| frame.physical_address() == entry.physical_address)
            .ok_or(AddressSpaceError::NotFound)?;
        frames.remove(index);
        Ok(())
    }
    pub fn map_grant_page(
        &self,
        virtual_address: VAddr,
        physical_address: PhysAddr,
        flags: Flags,
    ) -> Result<(), AddressSpaceError> {
        validate_user_mapping(virtual_address, flags)?;
        let mut pending = self.invalidation_pending.lock();
        self.forget_confirmed_reservations(&mut pending);
        if pending.contains(&virtual_address) {
            return Err(AddressSpaceError::InvalidMapping);
        }
        let mut ledger = self.ledger.lock();
        drop(pending);
        if self.state.load(Ordering::Acquire) != AddressSpaceState::Live as u8
            || ledger
                .binary_search_by_key(&virtual_address, |entry| entry.virtual_address)
                .is_ok()
        {
            return Err(AddressSpaceError::Dying);
        }
        ledger
            .try_reserve(1)
            .map_err(|_| AddressSpaceError::OutOfMemory)?;
        let mut table_frames = self.table_frames.lock();
        let mut pruned_tables = Vec::new();
        #[cfg(feature = "p01-trace")]
        let _semantic = self.p01_creation();
        let result = map_page_retaining_pruned_tables(
            self.charge,
            self.root.physical_address(),
            &mut table_frames,
            &mut pruned_tables,
            virtual_address,
            physical_address,
            user_flags(flags),
        );
        #[cfg(feature = "p01-trace")]
        drop(_semantic);
        if let Err(error) = result {
            if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
                crate::memory::deferred_release::defer_frames(
                    self.asid(),
                    self.identity.raw(),
                    pruned_tables,
                    "grant map rollback invalidation unacknowledged",
                );
                return Err(AddressSpaceError::InvalidationUnacknowledged);
            }
            return Err(error);
        }
        drop(pruned_tables);
        #[cfg(feature = "p01-trace")]
        let _semantic = self.p01_creation();
        Self::insert_ledger_entry(
            &mut ledger,
            MappingEntry {
                virtual_address,
                physical_address,
                kind: MappingKind::Grant,
                flags: user_flags(flags),
            },
        );
        Ok(())
    }

    pub fn unmap_grant_page(&self, virtual_address: VAddr) -> Result<(), AddressSpaceError> {
        let entry = self.begin_unmap(virtual_address, Some(MappingKind::Grant))?;
        while self.copy_readers.load(Ordering::Acquire) > 0 {
            core::hint::spin_loop();
        }
        let mut table_frames = self.table_frames.lock();
        // Pruned tables are detached, not freed: the invalidate below has to
        // complete before a table frame can be handed to another root, or a remote
        // walker could read a table that has already been reused.
        let mut detached_tables = Vec::new();
        let table =
            unsafe { &mut *(phys_to_virt(self.root.physical_address()) as *mut hal::PageTable) };
        if table.unmap(virtual_address).is_err() {
            drop(table_frames);
            self.abort_unmap(entry);
            return Err(AddressSpaceError::NotFound);
        }
        table.prune_empty(virtual_address, &mut |physical_address| {
            if let Some(index) = table_frames
                .iter()
                .position(|frame| frame.physical_address() == physical_address)
            {
                detached_tables.push(table_frames.remove(index));
            }
        });
        drop(table_frames);
        if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
            // Only the pruned tables are this space's: the grant backing belongs to
            // the record, which stays `Revoking` until the tag is confirmed, so it
            // cannot be freed behind an unconfirmed invalidation either.
            crate::memory::deferred_release::defer_frames(
                self.asid(),
                self.identity.raw(),
                detached_tables,
                "grant-page unmap invalidation unacknowledged",
            );
            return Err(AddressSpaceError::InvalidationUnacknowledged);
        }
        drop(detached_tables);
        self.finish_unmap(virtual_address);
        Ok(())
    }

    pub fn retire(&self) {
        self.state
            .store(AddressSpaceState::Dying as u8, Ordering::Release);
    }
}

#[cfg(target_arch = "x86_64")]
impl AddressSpace {
    fn new_anon_chunk() -> Result<AnonChunk, AddressSpaceError> {
        let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
        let mut vec = Vec::new();
        vec.try_reserve_exact(ANON_CHUNK_PAGES)
            .map_err(|_| AddressSpaceError::OutOfMemory)?;
        vec.resize_with(ANON_CHUNK_PAGES, || None);
        vec.into_boxed_slice()
            .try_into()
            .map_err(|_| AddressSpaceError::OutOfMemory)
    }

    fn refresh_anon_pending(&self) {
        if !crate::memory::deferred_release::tag_invalidation_unconfirmed(self.asid()) {
            self.anon.lock().clear_pending_invalidation();
        }
    }

    fn anon_map_page_in_root(
        charge: Charge,
        root: PhysAddr,
        anon_table_frames: &mut BTreeMap<PhysAddr, OwnedFrame>,
        pruned_tables: &mut Vec<OwnedFrame>,
        virtual_address: VAddr,
        physical_address: PhysAddr,
        flags: Flags,
    ) -> Result<(), AddressSpaceError> {
        let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
        // SAFETY: `anon_op_lock` and `anon_table_frames` serialize anon root mutations.
        let table = unsafe { &mut *(phys_to_virt(root) as *mut hal::PageTable) };
        let result = {
            let mut allocate_table = || {
                let frame = OwnedFrame::allocate_anon(charge)?;
                let pa = frame.physical_address();
                anon_table_frames.insert(pa, frame);
                Some(pa)
            };
            table.map(
                virtual_address,
                physical_address,
                flags,
                &mut allocate_table,
            )
        };
        if result.is_err() {
            table.prune_empty(virtual_address, &mut |pa| {
                if let Some(frame) = anon_table_frames.remove(&pa) {
                    pruned_tables.push(frame);
                }
            });
            return Err(AddressSpaceError::OutOfMemory);
        }
        Ok(())
    }

    fn drop_empty_anon_chunks(
        anon_chunks: &mut BTreeMap<usize, AnonChunk>,
        start: usize,
        end: usize,
    ) {
        let first_chunk = start & !(ANON_CHUNK_BYTES - 1);
        let last_chunk = (end - 1) & !(ANON_CHUNK_BYTES - 1);
        let mut chunk_base = first_chunk;
        loop {
            let empty = anon_chunks
                .get(&chunk_base)
                .is_some_and(|chunk| chunk.iter().all(Option::is_none));
            if empty {
                anon_chunks.remove(&chunk_base);
            }
            if chunk_base == last_chunk {
                break;
            }
            chunk_base += ANON_CHUNK_BYTES;
        }
    }

    /// `AnonMemory` op `ANON_MAP` for x86_64 Tier-2 private roots.
    pub(crate) fn anon_map(
        &self,
        addr: usize,
        len: usize,
        fixed: bool,
        read: bool,
        write: bool,
    ) -> usize {
        use abi::anon_memory::*;
        if !self.is_live() || crate::memory::cell_quota::anon_limit_of(self.charge) == 0 {
            return ERR_NOT_SUPPORTED;
        }
        let _op_guard = self.anon_op_lock.lock();
        self.refresh_anon_pending();

        let target_prot = AnonProt::from_rw(read, write);
        let base = if fixed {
            if !AnonWindow::in_window(addr, len) {
                return if addr < ANON_WINDOW_START {
                    ERR_PERMISSION_DENIED
                } else {
                    ERR_INVALID_INPUT
                };
            }
            addr
        } else {
            let Some(found) = self.anon.lock().find_free(len) else {
                return ERR_OUT_OF_MEMORY;
            };
            found
        };
        let end = base + len;

        // Pre-validate pending invalidation and extent cap before allocating.
        let (had_old_readable, had_old_overlap) = {
            let anon = self.anon.lock();
            if anon.overlaps_pending(base, end) {
                return ERR_TRY_AGAIN;
            }
            if !anon.can_apply_range(base, len, Some(target_prot)) {
                return ERR_OUT_OF_MEMORY;
            }
            (
                anon.any_readable_in_range(base, end),
                anon.any_overlap(base, end),
            )
        };

        // Case A: Reservation only (PROT_NONE).
        if target_prot == AnonProt::None {
            {
                let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
                let mut anon = self.anon.lock();
                if anon.apply_range(base, len, Some(AnonProt::None)).is_err() {
                    return ERR_OUT_OF_MEMORY;
                }
            }
            if fixed && had_old_overlap {
                if had_old_readable {
                    while self.copy_readers.load(Ordering::Acquire) > 0 {
                        core::hint::spin_loop();
                    }
                }
                let mut retired_frames = Vec::new();
                {
                    let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
                    let mut chunks = self.anon_chunks.lock();
                    let mut table_frames = self.anon_table_frames.lock();
                    let table = unsafe {
                        &mut *(phys_to_virt(self.root.physical_address()) as *mut hal::PageTable)
                    };
                    for va in (base..end).step_by(PAGE_SIZE) {
                        let _ = table.unmap(va);
                        table.prune_empty(va, &mut |pa| {
                            if let Some(frame) = table_frames.remove(&pa) {
                                retired_frames.push(frame);
                            }
                        });
                        let chunk_base = va & !(ANON_CHUNK_BYTES - 1);
                        let slot = (va - chunk_base) / PAGE_SIZE;
                        if let Some(chunk) = chunks.get_mut(&chunk_base) {
                            if let Some(frame) = chunk[slot].take() {
                                retired_frames.push(frame);
                            }
                        }
                    }
                    Self::drop_empty_anon_chunks(&mut chunks, base, end);
                }
                if had_old_readable && !retired_frames.is_empty() {
                    if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err()
                    {
                        self.anon.lock().mark_pending_invalidation(base, end);
                        crate::memory::deferred_release::defer_frames(
                            self.asid(),
                            self.identity.raw(),
                            retired_frames,
                            "anon_map fixed reserve invalidation unacknowledged",
                        );
                    } else {
                        drop(retired_frames);
                    }
                } else {
                    drop(retired_frames);
                }
            }
            return base;
        }

        // Case B: Commit (`PROT_READ` or `PROT_READ | PROT_WRITE`).
        let page_count = len / PAGE_SIZE;
        let mut fresh_frames = Vec::new();
        {
            let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
            if fresh_frames.try_reserve_exact(page_count).is_err() {
                return ERR_OUT_OF_MEMORY;
            }
        }
        for _ in 0..page_count {
            let Some(frame) = OwnedFrame::allocate_anon(self.charge) else {
                return ERR_OUT_OF_MEMORY;
            };
            fresh_frames.push(frame);
        }

        // Ensure all 2 MiB chunk containers exist before touching page tables.
        {
            let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
            let mut chunks = self.anon_chunks.lock();
            let first_chunk = base & !(ANON_CHUNK_BYTES - 1);
            let last_chunk = (end - 1) & !(ANON_CHUNK_BYTES - 1);
            let mut chunk_base = first_chunk;
            loop {
                if let alloc::collections::btree_map::Entry::Vacant(entry) =
                    chunks.entry(chunk_base)
                {
                    let Ok(chunk) = Self::new_anon_chunk() else {
                        return ERR_OUT_OF_MEMORY;
                    };
                    entry.insert(chunk);
                }
                if chunk_base == last_chunk {
                    break;
                }
                chunk_base += ANON_CHUNK_BYTES;
            }
        }

        // If replacing existing readable pages via FIXED, close new CopyReaders first
        // by marking [base, end) PROT_NONE, drop the extent lock, and drain readers.
        if fixed && had_old_readable {
            {
                let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
                let mut anon = self.anon.lock();
                if anon.apply_range(base, len, Some(AnonProt::None)).is_err() {
                    return ERR_OUT_OF_MEMORY;
                }
            }
            while self.copy_readers.load(Ordering::Acquire) > 0 {
                core::hint::spin_loop();
            }
        }

        let flags = anon_prot_flags(target_prot);
        let mut retired_frames = Vec::new();
        let mut pruned_tables = Vec::new();
        let mut mapped_count = 0usize;
        let map_ok = {
            let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
            let mut chunks = self.anon_chunks.lock();
            let mut table_frames = self.anon_table_frames.lock();
            let mut ok = true;
            for (idx, frame) in fresh_frames.iter().enumerate() {
                let va = base + idx * PAGE_SIZE;
                if Self::anon_map_page_in_root(
                    self.charge,
                    self.root.physical_address(),
                    &mut table_frames,
                    &mut pruned_tables,
                    va,
                    frame.physical_address(),
                    flags,
                )
                .is_err()
                {
                    ok = false;
                    break;
                }
                mapped_count += 1;
            }
            if ok {
                for (idx, frame) in fresh_frames.into_iter().enumerate() {
                    let va = base + idx * PAGE_SIZE;
                    let chunk_base = va & !(ANON_CHUNK_BYTES - 1);
                    let slot = (va - chunk_base) / PAGE_SIZE;
                    if let Some(chunk) = chunks.get_mut(&chunk_base) {
                        if let Some(old) = chunk[slot].replace(frame) {
                            retired_frames.push(old);
                        }
                    }
                }
            } else {
                // Roll back newly mapped PTEs; retain `fresh_frames` until after tag flush.
                let table = unsafe {
                    &mut *(phys_to_virt(self.root.physical_address()) as *mut hal::PageTable)
                };
                for idx in (0..mapped_count).rev() {
                    let va = base + idx * PAGE_SIZE;
                    let _ = table.unmap(va);
                    table.prune_empty(va, &mut |pa| {
                        if let Some(tf) = table_frames.remove(&pa) {
                            pruned_tables.push(tf);
                        }
                    });
                }
                Self::drop_empty_anon_chunks(&mut chunks, base, end);
                pruned_tables.extend(fresh_frames);
            }
            ok
        };

        if !map_ok {
            if mapped_count > 0 || !pruned_tables.is_empty() {
                if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
                    self.anon.lock().mark_pending_invalidation(base, end);
                    crate::memory::deferred_release::defer_frames(
                        self.asid(),
                        self.identity.raw(),
                        pruned_tables,
                        "anon_map rollback invalidation unacknowledged",
                    );
                } else {
                    drop(pruned_tables);
                }
            }
            return ERR_OUT_OF_MEMORY;
        }

        if fixed && had_old_readable && !retired_frames.is_empty() {
            if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
                crate::memory::deferred_release::defer_frames(
                    self.asid(),
                    self.identity.raw(),
                    retired_frames,
                    "anon_map fixed replace invalidation unacknowledged",
                );
            } else {
                drop(retired_frames);
            }
        } else {
            drop(retired_frames);
        }

        {
            let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
            let mut anon = self.anon.lock();
            let _ = anon.apply_range(base, len, Some(target_prot));
        }
        base
    }

    /// `AnonMemory` op `ANON_UNMAP` for x86_64 Tier-2 private roots.
    pub(crate) fn anon_unmap(&self, addr: usize, len: usize) -> usize {
        use abi::anon_memory::*;
        if !self.is_live() || crate::memory::cell_quota::anon_limit_of(self.charge) == 0 {
            return ERR_NOT_SUPPORTED;
        }
        if !AnonWindow::in_window(addr, len) {
            return if addr < ANON_WINDOW_START {
                ERR_PERMISSION_DENIED
            } else {
                ERR_INVALID_INPUT
            };
        }
        let end = addr + len;
        let _op_guard = self.anon_op_lock.lock();
        self.refresh_anon_pending();

        let (had_readable, had_overlap) = {
            let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
            let mut anon = self.anon.lock();
            if anon.overlaps_pending(addr, end) {
                return ERR_TRY_AGAIN;
            }
            if !anon.can_apply_range(addr, len, None) {
                return ERR_OUT_OF_MEMORY;
            }
            let readable = anon.any_readable_in_range(addr, end);
            let overlap = anon.any_overlap(addr, end);
            if overlap && anon.apply_range(addr, len, None).is_err() {
                return ERR_OUT_OF_MEMORY;
            }
            (readable, overlap)
        };

        if !had_overlap {
            return 0;
        }

        if had_readable {
            while self.copy_readers.load(Ordering::Acquire) > 0 {
                core::hint::spin_loop();
            }
        }

        let mut retired_frames = Vec::new();
        {
            let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
            let mut chunks = self.anon_chunks.lock();
            let mut table_frames = self.anon_table_frames.lock();
            let table = unsafe {
                &mut *(phys_to_virt(self.root.physical_address()) as *mut hal::PageTable)
            };
            for va in (addr..end).step_by(PAGE_SIZE) {
                let _ = table.unmap(va);
                table.prune_empty(va, &mut |pa| {
                    if let Some(frame) = table_frames.remove(&pa) {
                        retired_frames.push(frame);
                    }
                });
                let chunk_base = va & !(ANON_CHUNK_BYTES - 1);
                let slot = (va - chunk_base) / PAGE_SIZE;
                if let Some(chunk) = chunks.get_mut(&chunk_base) {
                    if let Some(frame) = chunk[slot].take() {
                        retired_frames.push(frame);
                    }
                }
            }
            Self::drop_empty_anon_chunks(&mut chunks, addr, end);
        }

        if had_readable || !retired_frames.is_empty() {
            if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
                self.anon.lock().mark_pending_invalidation(addr, end);
                crate::memory::deferred_release::defer_frames(
                    self.asid(),
                    self.identity.raw(),
                    retired_frames,
                    "anon_unmap invalidation unacknowledged",
                );
            } else {
                drop(retired_frames);
            }
        }
        0
    }

    /// `AnonMemory` op `ANON_PROTECT` for x86_64 Tier-2 private roots.
    pub(crate) fn anon_protect(&self, addr: usize, len: usize, read: bool, write: bool) -> usize {
        use abi::anon_memory::*;
        if !self.is_live() || crate::memory::cell_quota::anon_limit_of(self.charge) == 0 {
            return ERR_NOT_SUPPORTED;
        }
        if !AnonWindow::in_window(addr, len) {
            return if addr < ANON_WINDOW_START {
                ERR_PERMISSION_DENIED
            } else {
                ERR_INVALID_INPUT
            };
        }
        let end = addr + len;
        let target_prot = AnonProt::from_rw(read, write);
        let _op_guard = self.anon_op_lock.lock();
        self.refresh_anon_pending();

        let had_readable = {
            let anon = self.anon.lock();
            if anon.overlaps_pending(addr, end) {
                return ERR_TRY_AGAIN;
            }
            if !anon.fully_covered(addr, end) {
                return ERR_OUT_OF_MEMORY;
            }
            if !anon.can_apply_range(addr, len, Some(target_prot)) {
                return ERR_OUT_OF_MEMORY;
            }
            anon.any_readable_in_range(addr, end)
        };

        // Case 1: Downgrade to PROT_NONE (unmap PTEs, retain backing frames).
        if target_prot == AnonProt::None {
            {
                let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
                let mut anon = self.anon.lock();
                if anon.apply_range(addr, len, Some(AnonProt::None)).is_err() {
                    return ERR_OUT_OF_MEMORY;
                }
            }
            if had_readable {
                while self.copy_readers.load(Ordering::Acquire) > 0 {
                    core::hint::spin_loop();
                }
                {
                    let _table_guard = self.anon_table_frames.lock();
                    let table = unsafe {
                        &mut *(phys_to_virt(self.root.physical_address()) as *mut hal::PageTable)
                    };
                    for va in (addr..end).step_by(PAGE_SIZE) {
                        let _ = table.unmap(va);
                    }
                }
                if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
                    self.anon.lock().mark_pending_invalidation(addr, end);
                }
            }
            return 0;
        }

        // Case 2: Upgrade/change to PROT_READ or PROT_READ|PROT_WRITE.
        // Count uncommitted reserved pages and pre-allocate their frames atomically.
        let missing_count = {
            let chunks = self.anon_chunks.lock();
            let mut missing = 0usize;
            for va in (addr..end).step_by(PAGE_SIZE) {
                let chunk_base = va & !(ANON_CHUNK_BYTES - 1);
                let slot = (va - chunk_base) / PAGE_SIZE;
                let has_frame = chunks
                    .get(&chunk_base)
                    .is_some_and(|chunk| chunk[slot].is_some());
                if !has_frame {
                    missing += 1;
                }
            }
            missing
        };
        if missing_count * PAGE_SIZE > ANON_COMMIT_MAX_BYTES {
            return ERR_INVALID_INPUT;
        }

        let mut fresh_frames = Vec::new();
        if missing_count > 0 {
            {
                let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
                if fresh_frames.try_reserve_exact(missing_count).is_err() {
                    return ERR_OUT_OF_MEMORY;
                }
            }
            for _ in 0..missing_count {
                let Some(frame) = OwnedFrame::allocate_anon(self.charge) else {
                    return ERR_OUT_OF_MEMORY;
                };
                fresh_frames.push(frame);
            }
            let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
            let mut chunks = self.anon_chunks.lock();
            let first_chunk = addr & !(ANON_CHUNK_BYTES - 1);
            let last_chunk = (end - 1) & !(ANON_CHUNK_BYTES - 1);
            let mut chunk_base = first_chunk;
            loop {
                if let alloc::collections::btree_map::Entry::Vacant(entry) =
                    chunks.entry(chunk_base)
                {
                    let Ok(chunk) = Self::new_anon_chunk() else {
                        return ERR_OUT_OF_MEMORY;
                    };
                    entry.insert(chunk);
                }
                if chunk_base == last_chunk {
                    break;
                }
                chunk_base += ANON_CHUNK_BYTES;
            }
        }

        // If downgrading RW -> R on any page, update extent protection to Read first
        // and drain CopyReaders before changing PTEs.
        let is_read_only_target = target_prot == AnonProt::Read;
        if is_read_only_target && had_readable {
            {
                let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
                let mut anon = self.anon.lock();
                if anon.apply_range(addr, len, Some(AnonProt::Read)).is_err() {
                    return ERR_OUT_OF_MEMORY;
                }
            }
            while self.copy_readers.load(Ordering::Acquire) > 0 {
                core::hint::spin_loop();
            }
        }

        let flags = anon_prot_flags(target_prot);
        let mut newly_committed_vas = Vec::new();
        let mut pruned_tables = Vec::new();
        let map_ok = {
            let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
            let mut chunks = self.anon_chunks.lock();
            let mut table_frames = self.anon_table_frames.lock();
            let mut ok = true;
            for va in (addr..end).step_by(PAGE_SIZE) {
                let chunk_base = va & !(ANON_CHUNK_BYTES - 1);
                let slot = (va - chunk_base) / PAGE_SIZE;
                let existing_pa = chunks
                    .get(&chunk_base)
                    .and_then(|chunk| chunk[slot].as_ref())
                    .map(OwnedFrame::physical_address);
                if let Some(pa) = existing_pa {
                    let table = unsafe {
                        &mut *(phys_to_virt(self.root.physical_address()) as *mut hal::PageTable)
                    };
                    if table.protect(va, flags).is_err()
                        && Self::anon_map_page_in_root(
                            self.charge,
                            self.root.physical_address(),
                            &mut table_frames,
                            &mut pruned_tables,
                            va,
                            pa,
                            flags,
                        )
                        .is_err()
                    {
                        ok = false;
                        break;
                    }
                } else {
                    let Some(frame) = fresh_frames.pop() else {
                        ok = false;
                        break;
                    };
                    let pa = frame.physical_address();
                    if Self::anon_map_page_in_root(
                        self.charge,
                        self.root.physical_address(),
                        &mut table_frames,
                        &mut pruned_tables,
                        va,
                        pa,
                        flags,
                    )
                    .is_err()
                    {
                        fresh_frames.push(frame);
                        ok = false;
                        break;
                    }
                    if let Some(chunk) = chunks.get_mut(&chunk_base) {
                        chunk[slot] = Some(frame);
                    }
                    newly_committed_vas.push(va);
                }
            }
            if !ok {
                let table = unsafe {
                    &mut *(phys_to_virt(self.root.physical_address()) as *mut hal::PageTable)
                };
                for va in newly_committed_vas.iter().copied().rev() {
                    let _ = table.unmap(va);
                    table.prune_empty(va, &mut |pa| {
                        if let Some(tf) = table_frames.remove(&pa) {
                            pruned_tables.push(tf);
                        }
                    });
                    let chunk_base = va & !(ANON_CHUNK_BYTES - 1);
                    let slot = (va - chunk_base) / PAGE_SIZE;
                    if let Some(chunk) = chunks.get_mut(&chunk_base) {
                        if let Some(f) = chunk[slot].take() {
                            pruned_tables.push(f);
                        }
                    }
                }
                Self::drop_empty_anon_chunks(&mut chunks, addr, end);
            }
            ok
        };

        if !map_ok {
            if !newly_committed_vas.is_empty() || !pruned_tables.is_empty() {
                if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
                    self.anon.lock().mark_pending_invalidation(addr, end);
                    crate::memory::deferred_release::defer_frames(
                        self.asid(),
                        self.identity.raw(),
                        pruned_tables,
                        "anon_protect rollback invalidation unacknowledged",
                    );
                } else {
                    drop(pruned_tables);
                }
            }
            return ERR_OUT_OF_MEMORY;
        }

        if is_read_only_target && had_readable {
            if crate::memory::tlb_shootdown::confirm_tag_invalidation(self.asid()).is_err() {
                self.anon.lock().mark_pending_invalidation(addr, end);
            }
        } else {
            let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
            let mut anon = self.anon.lock();
            let _ = anon.apply_range(addr, len, Some(target_prot));
        }
        0
    }
}

/// Build a Tier 2 domain address space covering the kernel supervisor mapping,
/// the cell's own kernel stack, its user stack, and its loaded ELF segments,
/// with every frame of it billed to `charge`.
pub(crate) fn create_cell_domain(
    charge: Charge,
    kstack: &crate::task::stack::Stack,
    ustack: &crate::task::stack::Stack,
    segments: &crate::memory::cell_segments::CellSegments,
    #[cfg(feature = "p01-trace")] owner: crate::p01_measurement::Owner,
) -> Result<Arc<AddressSpace>, AddressSpaceError> {
    let mut builder = AddressSpaceBuilder::new();
    builder.bill_to(charge);
    builder.map_registered_execution(kstack);

    // Map user stack with User Read+Write permissions
    let ustack_flags = Flags::from_bits(Flags::READ | Flags::WRITE);
    for addr in (ustack.usable_start()..ustack.top).step_by(PAGE_SIZE) {
        let phys =
            crate::memory::paging::virt_to_phys(addr).ok_or(AddressSpaceError::InvalidMapping)?;
        builder.map_existing_user_page(addr, phys, MappingKind::Private, ustack_flags)?;
    }

    // Map cell ELF segments with User permissions
    for &(va, _frame) in segments.pages() {
        let (kind, flags) = domain_image_page(segments.is_writable(va), segments.guarded_code());
        let phys =
            crate::memory::paging::virt_to_phys(va).ok_or(AddressSpaceError::InvalidMapping)?;
        builder.map_existing_user_page(va, phys, kind, flags)?;
    }
    #[cfg(feature = "p01-trace")]
    {
        builder.build_inner(Some(owner))
    }
    #[cfg(not(feature = "p01-trace"))]
    {
        builder.build()
    }
}

/// Mapping kind and flags of one ELF image page in a Tier-2 private root.
///
/// Writable pages are private RW; every other image page is the immutable
/// shared image, R+X. When the image is BTI-armed (`guarded`), those R+X
/// pages carry `GUARDED` exactly as the shared-address-space mapping does
/// (`loader::wx::page_flags`), so moving an opted-in Cell into a private root
/// cannot drop its forward-edge CFI. Writable pages are never guarded.
pub(crate) fn domain_image_page(writable: bool, guarded: bool) -> (MappingKind, Flags) {
    if writable {
        (
            MappingKind::Private,
            Flags::from_bits(Flags::READ | Flags::WRITE),
        )
    } else {
        let guard = if guarded { Flags::GUARDED } else { 0 };
        (
            MappingKind::ImmutableImage,
            Flags::from_bits(Flags::READ | Flags::EXECUTE | guard),
        )
    }
}

#[cfg(test)]
mod domain_image_page_tests {
    use super::{domain_image_page, Flags, MappingKind};

    #[test]
    fn armed_image_guards_only_its_immutable_executable_pages() {
        let (kind, code) = domain_image_page(false, true);
        assert!(matches!(kind, MappingKind::ImmutableImage));
        assert_ne!(code.bits() & Flags::GUARDED, 0);
        assert_ne!(code.bits() & Flags::EXECUTE, 0);

        let (kind, data) = domain_image_page(true, true);
        assert!(matches!(kind, MappingKind::Private));
        assert_eq!(data.bits() & (Flags::GUARDED | Flags::EXECUTE), 0);
    }

    #[test]
    fn unarmed_image_maps_exactly_as_before() {
        let (_, code) = domain_image_page(false, false);
        assert_eq!(code.bits(), Flags::READ | Flags::EXECUTE);
        let (_, data) = domain_image_page(true, false);
        assert_eq!(data.bits(), Flags::READ | Flags::WRITE);
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        // SAFETY: Drop runs once and ManuallyDrop suppresses the field destructor.
        let lease = unsafe { core::mem::ManuallyDrop::take(&mut self.tag) };
        #[cfg(feature = "test-hooks")]
        let tag = lease.value() as usize;
        let unconfirmed = release_private_tag(lease, self.identity.raw()).err();
        #[cfg(feature = "test-hooks")]
        for id in self.supervisor_registrations.drain(..) {
            let unregistered = crate::memory::domain_supervisor_registry::unregister(id);
            assert!(unregistered);
        }
        // SAFETY: Drop runs once and ManuallyDrop suppresses the field destructor.
        let root = unsafe { core::mem::ManuallyDrop::take(&mut self.root) };
        let mut frames: Vec<OwnedFrame> = self.frames.lock().drain(..).collect();
        frames.extend(self.table_frames.lock().drain(..));
        {
            let _kernel_scope = crate::memory::heap::ChargeScope::enter(Charge::KERNEL);
            let mut chunks = self.anon_chunks.lock();
            for chunk in chunks.values_mut() {
                for slot in chunk.iter_mut() {
                    if let Some(frame) = slot.take() {
                        frames.push(frame);
                    }
                }
            }
            chunks.clear();
            let mut anon_tables = self.anon_table_frames.lock();
            let drained_tables = core::mem::take(&mut *anon_tables);
            frames.extend(drained_tables.into_values());
        }
        if let Some(lease) = unconfirmed {
            // The invalidation is unconfirmed, so the root and every frame behind
            // it are retained — including the tag's lease, still reserved and
            // counted. A reaper completes the release once a hart acknowledges;
            // until then nothing here can be reached through the old tag.
            #[cfg(feature = "test-hooks")]
            log::info!(
                "[selftest] DOMAIN-FRAME-RELEASE: DEFERRED tag={} frames={}",
                tag,
                frames.len() + 1
            );
            frames.push(root);
            crate::memory::deferred_release::defer_frames_and_tag(
                lease,
                self.identity.raw(),
                frames,
                "root teardown invalidation unacknowledged",
            );
        } else {
            #[cfg(feature = "p01-trace")]
            let p01_owner = crate::p01_resources::owner_for_domain(self.identity.raw());
            #[cfg(feature = "p01-trace")]
            let p01_obligation = p01_owner.and_then(|owner| {
                crate::p01_resources::obligation(owner, 6, ((frames.len() + 1) * PAGE_SIZE) as u64)
            });
            #[cfg(feature = "test-hooks")]
            log::info!(
                "[selftest] DOMAIN-FRAME-RELEASE: PASS tag={} frames={} leaked={}",
                tag,
                frames.len(),
                crate::memory::frame_run::PENDING.counters().leaked()
            );
            drop(frames);
            drop(root);
            #[cfg(feature = "p01-trace")]
            {
                crate::p01_resources::finish(p01_obligation, 1);
                if let Some(owner) = p01_owner {
                    crate::p01_resources::checked(owner, 6);
                }
            }
        }
    }
}

/// Private roots that may hold an architectural tag at once: values
/// `1..=PRIVATE_ASID_COUNT`.
///
/// A fixed pool makes exhaustion a bounded, checkable condition instead of a
/// counter wrap that reissues a live tag. Tag 0 stays reserved for "no
/// architectural tag" (full-flush mode), and no value exceeds what the root
/// register carries: a value outside the width would be truncated or ignored
/// by hardware, which is aliasing under another name. 256 on every target
/// today (the narrowest width, x86 PCID, carries 4095).
const PRIVATE_ASID_COUNT: u32 = {
    let widest = (1u32 << asid_width()) - 1;
    if widest < 256 {
        widest
    } else {
        256
    }
};

/// The private-root tags (census §8.5).
///
/// A tag returns only with the proof that no hart still caches it:
/// `tlb_shootdown::confirm_tag_invalidation` at teardown, or the
/// deferred-release reaper once the tag's epochs are published. One per
/// incarnation: an incarnation publishes exactly one private root
/// (`task::launch::admit_and_bind_domain`, once per freshly minted generation,
/// onto a task that holds none), so a second claim is refused. A retired
/// incarnation's tag stays counted against it until its wait completes, which
/// limits no live owner. Kernel-built roots (fixtures) are bounded by the pool
/// alone.
static PRIVATE_ASIDS: TagPool = TagPool::after_invalidation(1, PRIVATE_ASID_COUNT, 1);

/// The private tag of a root still being built. No root register has carried
/// it under this lease, so a failed build hands it back with
/// [`TagLease::cancel`]: no invalidation is owed. [`Self::bind`] takes it for
/// the published root.
struct UnboundTag(Option<TagLease>);

impl UnboundTag {
    fn bind(mut self) -> TagLease {
        self.0.take().expect("a tag is bound once")
    }
}

impl Drop for UnboundTag {
    fn drop(&mut self) {
        if let Some(lease) = self.0.take() {
            lease.cancel();
        }
    }
}

/// Release private tag `lease` of `domain`: invalidate it locally, confirm
/// every online hart once, and return it to [`PRIVATE_ASIDS`] with that proof.
///
/// An unconfirmed invalidation hands the lease back, still reserved and
/// counted, for the caller to give to `deferred_release` together with the
/// frames behind the tag.
fn release_private_tag(lease: TagLease, domain: u64) -> Result<(), TagLease> {
    match crate::memory::tlb_shootdown::confirm_tag_invalidation(lease.value() as usize) {
        Ok(proof) => {
            lease.release(proof);
            Ok(())
        }
        Err(error) => {
            log::error!(
                "[asid] tag {} for domain {} not recycled: invalidation unconfirmed ({:?})",
                lease.value(),
                domain,
                error
            );
            Err(lease)
        }
    }
}

/// Test-hooks: a real tag for a fixture-owned root that is not published as an
/// `AddressSpace`, owned by the kernel.
///
/// The AArch64 private-root invalidation witness builds its own page tables (it
/// must reach and rewrite a leaf from inside the root under test), so it needs
/// an architectural tag without a builder, and the RV64 lease contract fixture
/// holds the whole pool. Taking it from the same pool keeps the fixture from
/// aliasing a live domain's tag, and dropping it runs the real release path —
/// tag-targeted invalidation, then the slot (or the deferred wait) — before
/// the fixture's frames go back to the allocator.
#[cfg(all(
    feature = "test-hooks",
    any(target_arch = "aarch64", target_arch = "riscv64")
))]
mod fixture_asid_lease {
    use super::*;

    pub(crate) struct FixtureAsidLease {
        lease: Option<TagLease>,
        domain: u64,
    }

    impl FixtureAsidLease {
        /// A tag for fixture root `domain`; `None` when the pool is exhausted.
        pub(crate) fn acquire(domain: u64) -> Option<Self> {
            Some(Self {
                lease: Some(PRIVATE_ASIDS.acquire(Charge::KERNEL).ok()?),
                domain,
            })
        }

        pub(crate) fn value(&self) -> usize {
            self.lease
                .as_ref()
                .map_or(0, |lease| lease.value() as usize)
        }
    }

    impl Drop for FixtureAsidLease {
        fn drop(&mut self) {
            let Some(lease) = self.lease.take() else {
                return;
            };
            if let Err(lease) = release_private_tag(lease, self.domain) {
                // The tag stays reserved, so it cannot alias a new root. A
                // standalone lease has no frames: the entry carries only the lease.
                crate::memory::deferred_release::defer_frames_and_tag(
                    lease,
                    self.domain,
                    Vec::new(),
                    "asid lease release invalidation unacknowledged",
                );
            }
        }
    }
}

#[cfg(all(
    feature = "test-hooks",
    any(target_arch = "aarch64", target_arch = "riscv64")
))]
pub(crate) use fixture_asid_lease::FixtureAsidLease;

fn validate_user_mapping(virtual_address: VAddr, flags: Flags) -> Result<(), AddressSpaceError> {
    if virtual_address >= USER_LIMIT || !virtual_address.is_multiple_of(PAGE_SIZE) {
        return Err(AddressSpaceError::InvalidMapping);
    }
    if flags.bits() & Flags::WRITE != 0 && flags.bits() & Flags::EXECUTE != 0 {
        return Err(AddressSpaceError::WriteExecute);
    }
    Ok(())
}
#[cfg(feature = "test-hooks")]
fn register_private_table_frames(
    root: &OwnedFrame,
    table_frames: &[OwnedFrame],
    owner: u64,
) -> Result<Vec<crate::memory::domain_supervisor_registry::SupervisorRangeId>, AddressSpaceError> {
    use crate::memory::domain_supervisor_registry::{
        is_active, register, unregister, SupervisorRangeKind, SupervisorRangeOwner,
    };

    if !is_active() {
        return Ok(Vec::new());
    }
    // Fallible: `with_capacity` allocates through the infallible allocator, so a
    // full heap would halt the kernel instead of failing the mapping.
    let mut registrations = Vec::new();
    registrations
        .try_reserve_exact(table_frames.len() + 1)
        .map_err(|_| AddressSpaceError::OutOfMemory)?;
    for physical_address in core::iter::once(root.physical_address())
        .chain(table_frames.iter().map(OwnedFrame::physical_address))
    {
        match register(
            physical_address,
            physical_address + PAGE_SIZE,
            SupervisorRangeKind::PrivatePageTable,
            SupervisorRangeOwner::AddressSpace(owner),
        ) {
            Ok(id) => registrations.push(id),
            Err(()) => {
                for id in registrations.drain(..) {
                    let unregistered = unregister(id);
                    debug_assert!(unregistered);
                }
                return Err(AddressSpaceError::OutOfMemory);
            }
        }
    }
    Ok(registrations)
}

/// The flags for a leaf of a **private** root.
///
/// Every user leaf a private root installs — a cell's user stack, its ELF
/// segments, its `map_private_page` and its grant pages — is non-global. These
/// leaves exist only in that root, so an ASID-targeted invalidation
/// (`tlbi aside1is` on AArch64) has to reach them; a global leaf would survive
/// it *and* stay usable after `TTBR0_EL1` is reprogrammed to another root,
/// which is a cross-domain read at EL0 rather than a stale-frame bug. RV64 and
/// x86_64 ignore the bit (see `PageFlags::NON_GLOBAL`).
fn user_flags(flags: Flags) -> Flags {
    Flags::from_bits(
        flags.bits()
            | Flags::VALID
            | Flags::USER
            | Flags::ACCESSED
            | Flags::DIRTY
            | Flags::NON_GLOBAL,
    )
}
fn map_page(
    charge: Charge,
    root: PhysAddr,
    table_frames: &mut Vec<OwnedFrame>,
    virtual_address: VAddr,
    physical_address: PhysAddr,
    flags: Flags,
) -> Result<(), AddressSpaceError> {
    map_page_inner(
        charge,
        root,
        table_frames,
        None,
        virtual_address,
        physical_address,
        flags,
    )
}

fn map_page_retaining_pruned_tables(
    charge: Charge,
    root: PhysAddr,
    table_frames: &mut Vec<OwnedFrame>,
    pruned_table_frames: &mut Vec<OwnedFrame>,
    virtual_address: VAddr,
    physical_address: PhysAddr,
    flags: Flags,
) -> Result<(), AddressSpaceError> {
    map_page_inner(
        charge,
        root,
        table_frames,
        Some(pruned_table_frames),
        virtual_address,
        physical_address,
        flags,
    )
}

/// Map one page, growing the tables it needs; every new table is billed to
/// `charge`, and one that does not fit fails the map before its frame is taken.
fn map_page_inner(
    charge: Charge,
    root: PhysAddr,
    table_frames: &mut Vec<OwnedFrame>,
    mut pruned_table_frames: Option<&mut Vec<OwnedFrame>>,
    virtual_address: VAddr,
    physical_address: PhysAddr,
    flags: Flags,
) -> Result<(), AddressSpaceError> {
    #[cfg(feature = "test-hooks")]
    if FAIL_NEXT_MAP.swap(0, Ordering::AcqRel) != 0 {
        return Err(AddressSpaceError::OutOfMemory);
    }
    // SAFETY: root is private and its page-table frame remains owned for this call.
    let table = unsafe { &mut *(phys_to_virt(root) as *mut hal::PageTable) };
    let result = {
        let mut allocate_table = || {
            let frame = allocate_owned_frame(charge).ok()?;
            let physical_address = frame.physical_address();
            table_frames.push(frame);
            Some(physical_address)
        };
        table.map(
            virtual_address,
            physical_address,
            flags,
            &mut allocate_table,
        )
    };
    if result.is_err() {
        table.prune_empty(virtual_address, &mut |physical_address| {
            if let Some(index) = table_frames
                .iter()
                .position(|frame| frame.physical_address() == physical_address)
            {
                let frame = table_frames.remove(index);
                if let Some(pruned) = pruned_table_frames.as_deref_mut() {
                    pruned.push(frame);
                }
            }
        });
        return Err(AddressSpaceError::OutOfMemory);
    }
    Ok(())
}

fn unmap_existing_page(
    root: PhysAddr,
    table_frames: &mut Vec<OwnedFrame>,
    pruned_table_frames: &mut Vec<OwnedFrame>,
    virtual_address: VAddr,
) {
    // SAFETY: this address space owns its private root and the caller retains
    // pruned page-table frames until its translation teardown is complete.
    let table = unsafe { &mut *(phys_to_virt(root) as *mut hal::PageTable) };
    let _ = table.unmap(virtual_address);
    table.prune_empty(virtual_address, &mut |physical_address| {
        if let Some(index) = table_frames
            .iter()
            .position(|frame| frame.physical_address() == physical_address)
        {
            pruned_table_frames.push(table_frames.remove(index));
        }
    });
}

#[cfg(all(
    feature = "native-domains",
    feature = "test-hooks",
    target_arch = "riscv64"
))]
pub(crate) fn fail_allocation_after(count: usize) {
    FAIL_ALLOCATION_AFTER.store(count, Ordering::Release);
}
#[cfg(all(
    feature = "native-domains",
    feature = "test-hooks",
    target_arch = "riscv64"
))]
pub(crate) fn fail_next_map() {
    FAIL_NEXT_MAP.store(1, Ordering::Release);
}
#[cfg(all(feature = "test-hooks", target_arch = "riscv64"))]
#[path = "address_space_tests.rs"]
pub(crate) mod address_space_tests;

/// Tag-width and CR3-composition policy. These run in the kernel's host lane on
/// x86_64, where the same `hal::domain::cr3_for` the boot path calls is compiled
/// — so the policy is executed, not merely inspected.
#[cfg(all(test, target_arch = "x86_64"))]
mod tag_policy_tests {
    use super::asid_width;

    const ROOT: usize = 0x1_0000_0000;

    #[test]
    fn x86_tag_width_is_the_pcid_width() {
        assert_eq!(asid_width(), 12);
    }

    #[test]
    fn a_tag_is_dropped_rather_than_faulted_when_pcid_is_unusable() {
        // CR4.PCIDE=0 with a nonzero PCID in CR3 is #GP, so the fail-closed value
        // is the untagged root.
        assert_eq!(hal::domain::cr3_for(ROOT, 0x5A5, false), ROOT);
        assert_eq!(hal::domain::cr3_for(ROOT, 0x5A5, false) & 0xFFF, 0);
    }

    #[test]
    fn a_tag_is_carried_and_masked_when_pcid_is_usable() {
        assert_eq!(hal::domain::cr3_for(ROOT, 7, true), ROOT | 7);
        assert_eq!(hal::domain::cr3_for(ROOT, 0x1234, true), ROOT | 0x234);
    }

    #[test]
    fn root_address_bits_are_preserved_and_low_bits_belong_to_the_tag() {
        assert_eq!(hal::domain::cr3_for(ROOT | 0xABC, 3, true), ROOT | 3);
        assert_eq!(hal::domain::cr3_for(ROOT | 0xABC, 3, false), ROOT);
    }

    #[test]
    fn tag_zero_is_identical_in_both_modes() {
        assert_eq!(
            hal::domain::cr3_for(ROOT, 0, true),
            hal::domain::cr3_for(ROOT, 0, false)
        );
    }
}
