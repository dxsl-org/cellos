# Spec 17 — Cell IPC Wire Contract

> **Status**: Ratified 2026-07-07, except §10 which is Draft/reserved-but-unbuilt
> under [ADR 0001](../decisions/0001-readiness-notifications-remain-draft-until-implemented.md).
> New cells and every change to a Ratified IPC path MUST comply. Amendments require
> an entry in §9.
> [Spec 25](25-cell-kernel-authority-contract.md) defines the target Cell/authority
> semantics under [ADR-0024](../decisions/0024-cell-kernel-authority-contract.md);
> it does not amend these frozen wire rules. Concrete deltas still require §9 and
> Law-1 checkpoints. Related unfinished execution is governed by CELL-CONTRACT-0024.
>
> This spec exists because the single largest source of recurring bugs in Cellos
> is not algorithms — it is **unspecified IPC contracts**. Every service invented
> its own framing, discriminant byte, blocking discipline, and buffer size on a
> shared `[u8; N]` message, and the mismatches produced silent, hard-to-trace
> failures (see §8 case studies). This document makes the contract explicit.

---

## 1. Scope & model

Cellos IPC is **kernel-mediated message passing** between cells (not the direct
vtable call that `specs/01` aspires to — see `system-architecture.md`). There is
one request/reply model and one event model (Phase 11, §9 amendment 2026-11-12):

- **Request/reply is an exact operation.** The caller submits one operation
  (`IpcSubmit`) and waits for *that operation's* terminal (`IpcWait`/
  `WaitCompletion(IPC)` → `IpcTake`): the reply, provider death (`PeerGone`), or
  kernel expiry. Request bytes and reply storage are kernel-owned. The provider
  answers with `IpcReply` on the token it captured at receive time
  (`ostd::ipc::Incoming`), or through `ostd::ipc::reply_to`, which the kernel bridge
  checks against the operation's caller. SDK: `ostd::ipc::call_bytes` (byte
  protocols), `service_call*_bounded` (postcard), `ServiceRef::call` (typed
  `CallOutcome`: `Reply | Refused | Uncertain`).
- **Events are posts.** `ostd::ipc::post(target, &[u8])` (`SendGather`) queues into
  the target's bounded mailbox and never parks; it fails `Busy` when the mailbox is
  full. Events never carry a reply.
- `sys_send(target, &[u8])` is the raw blocking primitive: it parks the caller
  until the target takes the message, with no deadline. Outside `libs/ostd` and
  `cells/tests` it is forbidden by the workspace `clippy.toml`; the one sanctioned
  blocking path is `ostd::ipc::post_blocking`, for input-source registration and
  HID events only (§6).
- `sys_try_send(target, &[u8])` — non-blocking: delivers iff the target is in a
  matching `Recv`, else drops (special-cased for the input service — see §6).
- `sys_recv(mask, &mut [u8]) -> sender_tid` — blocks until a message arrives;
  returns the **sender tid**, not a byte count. `mask == 0` = wildcard (any
  sender); `mask == tid` = only that sender.
- `sys_recv_attested(mask, &mut [u8]) -> sender_tid` — as `sys_recv`, plus a
  kernel-written caller identity in the tail of the buffer (§11).
- `sys_recv_timeout(mask, &mut [u8], ticks)` — as `sys_recv`, returns `Ok(0)` on
  timeout (10 ms/tick).
- Providers are resolved by binding (`LookupServiceBound`,
  `ostd::service::lookup`): a tid says where to send, the binding which Cell
  incarnation is there. A provider check on a received message uses
  `ostd::service::sender_is_live_provider`. The retired opcodes (`Call` 2,
  `Reply` 3, `LookupService` 206) decode as unknown syscalls.

There is exactly **one recv buffer per cell**. Everything below exists because
that buffer is untyped and shared across every sender and every protocol.

---

## 2. The recv-mask rule (most important)

> **A raw mailbox request/reply exchange MUST recv masked to the service's tid.**
> SDK RPC instead takes its exact operation completion; it does not receive from
> the ordinary mailbox. `sys_recv(0)` is only for a genuine event loop or server.

Rationale: a cell holding **input focus** has key events queued into its
`pending_msgs` by the input path (§6). If such a cell does
`sys_send(service); sys_recv(0)`, the wildcard recv can return a **queued key
event** instead of the service reply. The client decodes garbage (→ a bogus
"operation failed"), and the real reply arrives later and poisons the *next*
exchange. This desynced every VFS conversation for a day (§8.2).

Kernel guarantee (`kernel/src/task/syscall/ipc.rs:316`, `:732`; Recv & RecvTimeout): the
`pending_msgs` drain **honours the mask** — a masked recv skips non-matching
queued messages and leaves them for the wildcard loop that wants them. Client
code must still pass the right mask.

RPC reply rules:
- An immediate `sys_send(sender, reply)` in the currently served bounded request
  is intercepted by the kernel using its exact operation, caller incarnation and
  provider TID/cell/generation. Duplicate or cancelled late replies are quarantined,
  not delivered into the client's ordinary mailbox.
- A provider that performs nested IPC, defers work, serves multiple outstanding
  requests or emits same-destination events must capture `ostd::ipc::current()`
  and answer with `ostd::ipc::reply(token, bytes)`. A genuine dispatched token may
  be answered by a worker in the same provider cell **and generation**; a different
  incarnation is not authorized. Explicit reply ends only its matching current
  context. Subsequent Send is a one-way message, not an implicit duplicate reply.
- Timeout/cancellation after dispatch is `Indeterminate`; provider death is
  `PeerGone` but does not prove absence of side effects or termination of delegated
  sibling work. Never automatically resend accepted work.
- Terminal Reply is immutable across cancellation, expiry and peer death. A short
  `take` buffer retains the result; SDK errors cancel/drain their owned reservation.
- Raw mixed event/ack protocols (including display ConfigureAck) retain their
  explicit mailbox ordering and are not interchangeable with SDK RPC.

**Do:**
```rust
let vfs = vfs_endpoint();
sys_send(vfs, &req);
match sys_recv(vfs, &mut reply) { /* only the VFS reply, never a keystroke */ }
```
**Don't:** `sys_recv(0, &mut reply)` in any request/reply helper.

---

## 3. Byte-0 discriminant registry

Every message's first byte selects a protocol namespace. These share one buffer,
so the allocation is **global and must not collide**. Current owners:

| byte 0 | Namespace | Direction | Notes |
|--------|-----------|-----------|-------|
| `0x00`–`0x19` | **postcard enum variant index** (VfsRequest, NetRequest, ConfigRequest, AiRequest, …) | client → service | Self-delimiting; variant 0 is the first arm of each enum. Range widened from `0x0F` on 2026-07-31 by the `VfsRequest` directory-capability variants (14–22), then on 2026-08-09 by the file-handle variants (23–25) — see the note below. The AI inference service (`service::AI = 15`) joined on 2026-09-13 with `AiRequest`/`AiResponse` in `libs/ai-proto`: five request variants (`Describe`, `InferSubmit`, `InferStreamPoll`, `InferCancel`, `InferEmbed`) and five reply variants, all inside `0x00`–`0x04`, and it is the only protocol on its receiver (Spec 24 §6) |
| `0x04` | `WIRE_ASCII` — kernel UART relay | kernel → input service | Overlaps the postcard range **but is disambiguated by sender** (kernel sender id `isize::MAX`), not by byte value |
| `0x10` | `INPUT_EVENT_OPCODE` | input service → focused cell | |
| `0x11` | **Reserved:** proposed `NET_READY` readiness edge (§10, Draft) | net service → interest-owner tid | No implementation exists. Held against reuse under ADR 0001; the proposed collision rules remain design constraints, not runtime claims |
| `0x12` | **Reserved:** proposed `REACTOR_WAKE` (§10.5, Draft) | same-cell thread → reactor tid | No implementation exists. Held against reuse under ADR 0001; no same-cell pending-message fallback is claimed yet |
| `0x30`–`0x32` | legacy TLS raw ops (connect/send/recv) in the net service | client → net | Predates typed `NetRequest`; kept for `ostd::tls`. **Client→net only — the net service never emits these toward a client** (§10.2) |
| `0xAC` | `proto::app_envelope::MAGIC` — App SDK envelope | any → `run_app!`/`app_entry!` cell | byte 1 = event type (`0x00` Message, `0xFF` Shutdown, `0xF0`/`0xF1` hotswap, `0xF2` **CapRevoked** — kernel-sent after a runtime capability revocation, payload `[0xAC, 0xF2, mask_le4]`) |
| `0xC2` | `c2c_schema::C2C_METHOD_MAGIC` — Declarative C2C contract header (`C2cMethodHeader`, 16 B LE) | client → `ContractServerDispatcher` service | Carries `mode_flags` (`FLAG_GUEST_PROXIED = 1 << 0`), `export_id: u16`, explicit `payload_len: u16` (`<= 4048` to slice exact postcard bytes out of the zero-padded `4064 B` attested receive window), `reserved: u16 = 0`, and `schema_digest8: u64`. Disjoint from all postcard enum ranges (`0x00`–`0x35`), raw net/TLS ops (`0x30`–`0x42`), and `0xAC` |

**Hazard:** the NIC Driver-Cell raw ops (`OP_TX=0`, `OP_RX=1`, `OP_GETMAC=2`)
live in the SAME low range as postcard variant indices. They do not collide
today only because the NIC driver and the postcard services are **different
target cells**. A cell that serves BOTH a postcard protocol and a raw op-byte
protocol on its single recv buffer is FORBIDDEN — disambiguate by cell, or by
the `0xAC` envelope, never by hoping the ranges don't meet.

**Postcard variant growth past `0x0F` (2026-07-31, then 2026-08-09).** `VfsRequest` now runs to
variant 25 (`0x19`), so its byte-0 values numerically overlap `0x10`
`INPUT_EVENT_OPCODE`, `0x11` `NET_READY` and `0x12` `REACTOR_WAKE`. Safe on the
same grounds those three are safe against each other — **by receiver, not by
value**:

- `0x10` goes to the *focused* cell. The VFS service never calls `SetFocus`, so
  it is never a focus target.
- `0x11` goes to a net-interest owner. The VFS manifest declares `network =
  false` and its syscall allowlist carries no net op, so it can never register
  an interest.
- `0x12` goes to a reactor tid inside the sending cell. The VFS main loop is a
  plain `sys_recv_attested` loop, not a reactor.

**Therefore:** growing `VfsRequest` past variant 25 (byte-0 `0x1A`+), or making
the VFS service a focus target / net-interest owner / reactor host, MUST re-check
this table first. Same standing obligation the `NetRequest` 17/18 rows carry.

**Rule:** a new protocol MUST either (a) use postcard (`wire::ipc::encode`), or
(b) claim an unused byte-0 value here in §3 and §9. Never reuse a value for a
second meaning on the same receiver.

---

## 4. Framing

Raw `sys_recv` hands the receiver its **entire recv buffer** (up to
`IPC_BUF_SIZE` = 4096) with **no length**. The message boundary is not
recoverable from the buffer.

- **Typed messages: use postcard.** `wire::ipc::{encode, decode}` /
  `take_from_bytes` — self-delimiting, tolerant of trailing zeros left by a
  previous larger message. This is the default; prefer it for all new IPC.
- **Raw byte protocols MUST carry an explicit length.** The NIC wire protocol
  learned this the hard way (§8.1): Tx is `[op, len_lo, len_hi] ++ frame`, and
  the receiver bounds the frame by `len`, never by "rest of the buffer".
- **Never assume the tail is zero.** The buffer is reused; a short message
  leaves stale bytes from the previous one. postcard handles this; raw parsers
  must respect the length header.

---

## 5. Buffer sizes

- `IPC_BUF_SIZE = 4096` (`libs/abi/src/kernel_ipc.rs`, re-exported as `wire::ipc::IPC_BUF_SIZE`) is the recv-buffer and
  max message size. A cell's recv buffer MUST be `IPC_BUF_SIZE` bytes.
- **A receiver that opts into caller attestation (§11) gives up the last 32
  bytes** of its recv buffer to the kernel. Max usable payload for it is
  `IPC_BUF_SIZE - CALLER_IDENTITY_LEN`.
- **A reply must fit the frame *after* its postcard envelope.** VFS caps
  `Data` payloads at 480 bytes, not 512, because a full-frame payload made
  `encode` fail and the client saw an *empty* reply (§8.3). The file-handle
  path uses a separate inline cap of 4000 bytes (`IPC_BUF_SIZE - 96`) so the
  reply still leaves postcard headroom. When chunking a large payload, size
  chunks to leave envelope headroom (≤400–480 B is the established safe chunk
  for the legacy path; 4000 B for the file-handle path).
- Send/reply scratch buffers smaller than `IPC_BUF_SIZE` are fine, but must be
  ≥ the largest message they encode; a too-small encode buffer returns `Err`,
  which MUST NOT be swallowed (§7).

---

## 6. Blocking discipline & the input queue

- **A service never parks on a client.** Replies go through the captured
  operation (`Incoming::reply` / `reply_to` → `IpcReply`), or are posted when the
  request came by raw `Send`; events a service emits while serving are posts. A
  client that never receives cannot stall a service (fixture
  `bench nonreceiving-client`). A dropped or expired reply does not prove
  non-execution: retry only under the method's idempotency policy.
- **Requests are bounded.** Every SDK request path is an exact operation with a
  scheduler-tick budget; expiry before dispatch means nothing ran
  (`PreDispatchTimeout`), after dispatch the request may have run (`Indeterminate`).
- **Input.** USB HID producers register and deliver events to the input service
  with `post_blocking` (the input service never waits in a receive for them, so
  backpressure is the only pacing). The input service delivers translated events
  to the focused cell non-blocking; events that do not fit are dropped and counted,
  never by stalling the cells behind it. The UART relay reaches the input service
  through a separate bounded hop so a paste-speed burst is paced end to end. Bounds:
  - `HOTSWAP_MSG_QUEUE_DEPTH = 64` — kernel-to-input UART staging, also used for
    messages buffered for a *frozen* cell during hot-swap.
  - `INPUT_EVENT_QUEUE_DEPTH = 512` — scheduling cushion for nonblocking events
    sent by the input service, such as pointer traffic. Keyboard delivery does not
    use this queue as a reservoir.
  The 64-message UART hop applies pressure into `PENDING_ASCII` and the 4096-byte
  IRQ RX ring while a blocking keyboard event waits for the focused cell.
- **Backpressure over drop.** The kernel UART relay, when the input queue is
  full, parks the byte in `PENDING_ASCII` and retries next tick rather than
  dropping it mid-line (`console_drv.rs`).

---

## 7. Fail loud, never silent

Every silent degrade path in Cellos IPC has been a multi-hour debugging session.
Prohibited:

- **Silent-empty-reply** — returning an empty/zero result where an error
  occurred (the >480 B encode-fail; a decode mismatch treated as "no data").
  Surface a typed error variant (`VfsResponse::Err(code)`), not emptiness.
- **Silent-wrong-sender** — accepting `sys_recv`'s result without checking the
  returned sender tid matches the expected service (belt-and-suspenders on top
  of the mask).
- **Silent-drop** — dropping a message without a log or a retry path where the
  caller expects delivery (input relay drop → char loss).
- **Silent fallback to a weaker mechanism** — e.g. predictable-PRNG entropy when
  the real source is absent (now fail-closed behind `dev-weak-rng`,
  `kernel/src/task/syscall/ipc.rs:1458-1481`). Degrade paths must log or fail closed.

---

## 8. Case studies (the evidence this spec is built on)

**8.1 virtio-net Driver Cell (2026-07-06).** Four independent bugs, each fatal:
`CellHal::share` assumed cell-heap VAs were DMA-identity (they are not — bounce
via grant pages); the net cell's allowlist lacked `RecvTimeout`; driver replies
used blocking `sys_send` (→ permanent desync); Tx had no length header so the
frame boundary was unrecoverable in the padded buffer. Fixes → §4, §6.

**8.2 VFS "total write regression" (2026-07-07).** VFS writes always worked; the
shell's `sys_recv(0)` consumed a queued input key event as the VFS reply,
printing "vwrite failed" while the write succeeded, and the real reply desynced
the next call (vcat hang). Fix → §2. Unblocked ~10 boot tests.

**8.3 VFS empty reply on ≥512 B (earlier).** A full-frame `Data` payload made the
postcard `encode` fail; the client saw an empty reply. Fix → §5 (cap 480).

**8.4 Input burst loss / duplication (2026-06-29 → 2026-07-07).** Two variants:
timeout re-delivering a stale `current_caller` (character duplication), and the
focused cell's `pending_msgs` overflowing the shared 64-slot bound mid-line
(character loss). Fixes → §6 (`INPUT_EVENT_QUEUE_DEPTH`, timeout clears
`current_caller`).

---

## 9. Compliance checklist & amendments

A new or modified IPC path is compliant when:

- [ ] RPC completion is operation-correlated; raw request/reply receives are masked
      to the peer tid (§2); only genuine event loops use `sys_recv(0)`.
- [ ] Payloads are **postcard-typed**, or a raw protocol claims a byte-0 value
      registered in §3 and carries an **explicit length** (§4).
- [ ] The recv buffer is `IPC_BUF_SIZE`; replies fit the frame after the
      envelope; chunks leave headroom (§5).
- [ ] Requests are exact operations with a tick budget; replies use the captured
      operation (`Incoming::reply` / `reply_to`) or a post; events are posts; no
      blocking `sys_send` outside `libs/ostd` and `cells/tests` (§1, §6).
- [ ] No silent-empty / silent-drop / silent-fallback path (§7).
- [ ] Prefer `ostd::ipc::service_call*_bounded` / `call_bytes` / `ServiceRef::call`
      (encapsulate §2/§4/§7) over hand-rolled send+recv.
- [ ] A service that **authorizes** requests reads the caller from the kernel
      attestation (§11), never from the sender tid or the payload, and denies when
      the attestation is absent.

**Byte-0 registry amendments** must add a row to §3 with owner, direction, and
the reason the value is safe against existing owners.

**Amendment log:**
- 2026-10-09 — **Owner-approved stranding cutover:** SDK synchronous and bounded RPC
  use the existing operation lifecycle. Immediate Send replies are exact-context
  completions; deferred/nested providers capture tokens, with same-provider-cell
  generation worker authorization. No syscall IDs, wire enums, flags or API/types
  layouts changed. Raw mailbox/event and display mixed event/ack ordering remain.
  Runtime evidence: `docs/evidence/c2c-stranding-cutover-x86.log`; regression lane
  `tests/integration/tests/local-service-lifecycle-x86.rs`.
- 2026-08-01 — **D8 ruling:** §10 returns to Draft/reserved-but-unbuilt because
  its mechanisms are absent and Spec 21 forbids unbuilt work in a Ratified section.
  `0x11`/`0x12` remain reserved. The 2026-07-23 Law-1 confirmation #1 is historical;
  confirmation #2 is still required immediately before implementation. See ADR 0001.
- 2026-07-23 — **Ratified:** §3 rows `0x11 NET_READY` + `0x12 REACTOR_WAKE`;
  new §10 "Readiness notifications" (G4 P2.5). Design + rationale:
  `.agents/260722-0917-g4-full-std-tier1/design-p25-readiness-protocol-handle-abi.md`.
  Includes user confirm #1 (of the Law-1 2×) for appending `NetRequest`
  variants 17/18; confirm #2 happens at implementation time.
- 2026-07-30 — **Ratified (Law-1 2× confirmed):** new §11 "Caller attestation".
  Adds `abi::caller_identity` (`CallerIdentity`, `CALLER_IDENTITY_LEN`,
  `RECV_ATTEST_CALLER`) and a flag on the previously-unused fourth `Recv`
  argument. No message enum changes, no discriminant changes, no framing change
  for any existing receiver.
- 2026-07-31 — **Ratified (Law-1 2× confirmed):** `VfsRequest` gains nine
  directory-capability variants (14–22) and `VfsResponse` gains `DirHandle`, all
  **appended at the end**; discriminants 0–13 and the existing response variants
  are unchanged, so an unmigrated cell's messages decode exactly as before. The
  §3 postcard range widens to `0x16` with the receiver-disambiguation note there.
  A handle-plus-component request is strictly smaller on the wire than the
  absolute path it replaces, so no message that fitted the frame stops fitting.
  Model and rationale: `docs/specs/09c-vfs-directory-capabilities-adr.md`.
- 2026-08-09 — **Ratified (Law-1 2× confirmed):** `VfsRequest` gains the file-
  handle trio `OpenFileAt` / `ReadFileHandle { max: u32 }` / `CloseFile`
  (variants 23–25), `VfsResponse` gains `FileHandle` (variant 9), and all of
  them are appended without changing the pre-existing discriminants or the
  attested message envelope. `ViVfsFileHandle` is service-local, re-auth happens
  on each attested request, revocation is by parent-dir / owner-death / close,
  hot-swap does not serialize open handles, and the handle path stays message-
  only with no fast arm, async, grant, or raw-pointer lifetime. The §3 postcard
  range widens to `0x19`.
- 2026-10-08 — **Recorded for a changed syscall surface; no ratified wire rule moved:**
  `ViSyscall::LookupServiceBound = 429` was added (`libs/abi/src/syscall.rs`) and shares
  the syscall **allowlist bit 37** with `LookupService = 206`, which owns it as an open
  syscall — the same sharing form already used by the `ReadCap`/`WriteCap` cap syscalls, and
  the reason no cell's pre-existing `__ViCell_syscalls` section is silently denied. No frame,
  byte-0 discriminant, envelope layout, attested tail, buffer size or reply discipline
  changes: the opcode carries no message leg, writes one fixed 24-byte
  `{tid, cell_id, generation}` record, and `LookupService = 206` stays byte-compatible. The
  §9 checklist items that concern message legs therefore do not apply; the one that does —
  no silent-empty/drop/fallback (§7) — holds, because a short buffer returns
  `SyscallError::BufferTooSmall` and a provider with no live recorded identity answers `0`
  rather than a binding the kernel cannot stand behind. Governance is separate and complete:
  [ADR-0023](../decisions/0023-local-service-generation-binding.md) plus both Law-1
  confirmations (`.agents/260927-1100-c2c-anywhere-tier-aware/law1-lookupservicebound.md`),
  with the confirmed revision pinned by
  `scripts/check-lookupservicebound-law1-digests.sh`. Recorded here because §9 is the
  amendment log for a ratified IPC surface and this surface changed — not as a wire
  amendment.
- 2026-11-02 — **Recorded for a changed syscall surface; no ratified wire rule moved (Law-1 2×
  confirmed: `.agents/260927-1100-c2c-anywhere-tier-aware/phase-03d-multi-source-wait-cp1-approval.md`
  and `…-cp2-approval.md`).**
  - **New source:** `abi::completion::source::IPC = 1 << 2` (bytes `04 00 00 00`) is appended.
  - **Mask rule:** `WaitCompletion = 242` takes a non-empty subset of `NET_RX | TIMER | IPC`
    (`source::is_wait_mask_supported`); `TIMER` still needs a finite timeout. Arguments, the return
    convention and allowlist bit 42 are unchanged.
  - **Record:** each successful return writes one v1 24-byte record with exactly one source.
  - **IPC records:** each terminal operation the caller owns produces at most one IPC record,
    scoped to `(cell, generation)` and the owner/consumer thread. The record's `result` is the
    operation token; the terminal kind and bytes remain behind `IpcTake`. A result already reported,
    or already taken, is never reported again. A record the kernel fails to copy out is re-armed and
    reported by the next wait.
  - **Rotation:** ready sources rotate `NET_RX → IPC → TIMER`.
  - **Mailbox interruption:** a queued raw message interrupts only a mask that names `NET_RX`.
  - **Reply exception:** a `Send` from the provider currently serving one of the waiter's
    operations, addressed to that waiter, is not a raw message. It is that operation's reply (the
    Spec 20 §2.6 immediate-reply bridge), so it produces at most that operation's IPC record and no
    mailbox interruption.
  - **Unchanged:** a lone `NET_RX` or `TIMER` wait behaves exactly as before, and
    `IpcSubmit`…`IpcReply`, `IPC_STATUS`, `WaitForEvent` and `events` are unchanged.
  - **Allowlist symbol:** `declare_syscalls!` (and `ostd::app_entry!`) export the
    Cell's allowlist static as `__vicell_syscall_allowlist`; the `__ViCell_syscalls` bytes are
    unchanged. The SDK reads it to use `IpcWait` when the Cell lacks bit 42, so it never issues a
    denied syscall.
  - No frame, byte-0 value, envelope, attested tail, buffer size or reply discipline changes.
  - **Evidence:** `docs/evidence/c2c-multi-source-wait-x86.{txt,log}` at the x86 QEMU/TCG ceiling
    (NET_RX by host test only; two-CPU lane unforced). The frozen items are pinned by
    `scripts/check-multi-source-wait-law1-digests.sh`.
- 2026-11-05 — **Recorded for a changed syscall surface; no ratified wire rule moved (Law-1
  confirmation 1 at CP1: `.agents/261103-2218-x86-platform-breadth/cp1-04b-waitcompletion-irq.md`;
  confirmation 2 is the CP2 decision in `…/cp2-04b-waitcompletion-irq.md`).**
  - **New source:** `abi::completion::source::IRQ = 1 << 3` (bytes `08 00 00 00`) is appended.
    The mask rule becomes a non-empty subset of `NET_RX | TIMER | IPC | IRQ`; record v1, its
    length, version and magic are unchanged.
  - **IRQ records (x86_64 only):** a wait naming `IRQ` covers every MSI/MSI-X line the calling
    task holds from `AllocPcieIrq` (435) at entry. Each record reports one line, whose number is
    `result`; other fired lines stay pending. A record the kernel fails to copy out re-pends its
    line. A raw message does not interrupt an `IRQ` wait.
  - **Errors:** `IRQ` on a kernel other than x86_64 is `InvalidInput`; `IRQ` with no held line (at
    entry, or after every line was revoked mid-wait) is `PermissionDenied`. Bits 32..63 of a0 must be
    zero (`InvalidInput`); they were silently dropped before.
  - **Rotation:** ready sources rotate `NET_RX → IPC → IRQ → TIMER`.
  - **Wake:** the x86 MSI handler still only sets a pending flag, plus an early-sweep hint the
    hart-0 scheduler pass consumes, so an idle BSP wakes the waiter without waiting for the tick.
  - **Unchanged:** opcode 242, its four arguments, allowlist bit 42, `WaitIrq = 234`, the `NET_RX`,
    `TIMER` and `IPC` semantics, and the raw-message rule for masks naming `NET_RX`.
  - Pinned by `scripts/check-multi-source-wait-law1-digests.sh` (amended in the same commit).
- 2026-11-12 — **One IPC operation model (architecture remediation Phase 11; Law-1 confirmation 1
  at CP1: `.agents/261110-1703-architecture-remediation/cp1-ipc-model.md`; confirmation 2 is
  `…/cp2-ipc-model.md`).**
  - **Model (§1):** request/reply is an exact operation; `Send` is a raw primitive and events are
    posts. Services reply through the captured operation or post; SDK requests are bounded.
  - **D1 `RegisterService` (205):** `a2` is `flags` (`abi::syscall::service_flags`:
    `RETAINS_OUTER_CALLER`, `OWNER_WATCH`), namespace owner only. They replace the kernel's
    "VFS cell" rule and its owner-watch table.
  - **D2/D3:** `WaitIrq` (234), `WaitForEvent` (217) and `IpcWait` (258) park as completion-source
    waits; results unchanged. No ABI change.
  - **D4/D5 retired numbers:** `Call` 2, `Reply` 3, `Exec` 6, `AudioPlay` 218, `NetTx` 310, `NetRx` 311
    and `LookupService` 206 are reserved rows in `libs/abi/abi/syscalls.toml`; their allowlist bits
    are never reused (bit 37 stays with `LookupServiceBound`). `Yield` 104 is not retired.
  - **D6:** `ProcessInfo.state` keeps 0/1/2/3; 3 means Terminated or Retiring.
  - **Unchanged:** frames, byte-0 registry, envelopes, attested tails, buffer sizes, the
    `IpcSubmit`…`IpcReply` operation ABI and `IPC_STATUS`.
- 2026-11-13 — **Service wire modules and one service loop (architecture remediation Phase 12;
  Law-1 confirmation 1 at CP1: `.agents/261110-1703-architecture-remediation/cp1-service-wire.md`;
  confirmation 2 is `…/cp2-service-wire.md`).**
  - **W1 owners:** every service opcode, status and error byte lives in one module under
    `libs/wire/src/proto/` (`app_envelope`, `supervisor`, `net`, `tls`, `nic`, `vfs`,
    `config`, `input`, `compositor`), pinned to its previous byte by `proto_tests.rs`.
    `scripts/check-service-wire-literals.py` (CI) refuses copies. The byte-0 collisions listed
    there (net `0xFF` failure/EOF, `0x10` screen size/input event, `TLS_CLOSE` = the next
    `NetRequest` index, …) are documented, not moved; `NetRequest` stays below `0x15`.
  - **W2 `Recv` (1):** `a3` bits 8–31 carry a timeout in ticks (0 = untimed); bit 0 stays
    `RECV_ATTEST_CALLER`; bits 1–7 stay ignored. Expiry is the generic error sentinel. No new
    number or allowlist bit.
  - **W3 VFS:** `VfsRequest::{TrustLookup, TrustChallenge, TrustCommit}` (`0x28`–`0x2a`) are
    tombstones answered `Err(6)`; `VfsResponse::{Trust, TrustChallenged}` are gone.
  - **W4 kms:** `KmsOpcode` 25–29 (staged trust query) and `KmsErrorCode` 39–40 are appended.
  - **W5:** the input trust prompt (`CellSession` selector 29) is accepted from the live kms
    provider instead of VFS.
  - **Services:** config, kms, ai, supervisor, compositor, VFS and net run on
    `ostd::service::serve` (attested receive, owner watches, heartbeat). ai answers only attested
    callers. Unchanged: every frame, buffer size and the operation ABI.
- 2026-11-21 — **VFS raw-pointer read retired (architecture remediation residual N-6,
  owner-approved; `.agents/261110-1703-architecture-remediation/reports/closure-matrix.md`).**
  - `VfsRequest::GetFile` (index 0) is the tombstone `GetFileRetired(&str)`: same byte and field
    layout, answered `Err(6)` before any path is resolved, and neither path-addressed nor
    mutating, so a sealed cell gets the same answer.
  - `VfsResponse::DataPtr { ptr, len }` (index 1) is the unit tombstone `DataPtrRetired`; no reply
    can carry a pointer. An old `DataPtr` frame decodes to it and its fields are ignored.
  - Path reads use `ReadFileGrant` into a caller-owned grant (or the handle-addressed reads). Every
    later request and response keeps its byte (`libs/wire/src/ipc.rs` tests).
- 2026-12-21 — **Declarative C2C contract header `0xC2` registered (plan
  `.agents/261221-0825-varlink-inspired-c2c-evolution`, owner-approved):**
  - Registers byte-0 `0xC2` (`wire::c2c_schema::C2C_METHOD_MAGIC`) in §3 for the 16-byte
    little-endian `C2cMethodHeader` used by `c2c_interface!` services (`ContractServerDispatcher`).
  - Carries explicit `payload_len: u16` (`<= 4048`) to delimit the postcard request body inside the
    zero-padded `4064 B` attested receive window, `schema_digest8: u64` (compile-time SHA-256 prefix),
    and `FLAG_GUEST_PROXIED` (`1 << 0`, accepted only from the live `service::HYPERVISOR` provider
    for `guest_exportable` methods and stripping all hypervisor caller flags).
  - Userspace `libs/wire` + `libs/ostd` only; zero `libs/abi`, `libs/types`, or `kernel` changes.

---

## 10. Readiness notifications (G4 P2.5) — Draft / reserved-but-unbuilt

> How a cell learns "socket X is now readable/writable" without a kernel epoll.
> Consumed by the G4 async reactor (`polling`/`mio` backends); implemented by the
> net cell's readiness engine (G4 P2.6). Kernel stays multiplexing-free.
>
> This section reserves a reviewed design and byte values only. It does not describe
> behavior available in the current implementation. See ADR 0001.

### 10.1 `NET_READY` frame

Fixed 6-byte raw frame, sender = net service tid, target = the **interest-owner
tid** (10.3):

```
[0]      0x11  NET_READY
[1]      events bitmask: READABLE 0x01 · WRITABLE 0x02 · ERROR 0x04 · HUP 0x08
[2..6]   cap_id  u32 LE  (the provider-local socket handle from NetRequest)
```

Fixed length satisfies §4's explicit-boundary rule. Readiness is a **signal,
never data**: the payload carries no bytes; the receiver re-fetches via
`TcpRecv`/`UdpRecv` and must treat the frame as unforgeable only per 10.2.

### 10.2 Collision-safety invariants (normative)

1. `NetResponse` MUST NOT exceed 16 variants — its postcard byte-0 stays ≤
   `0x0F`, disjoint from `0x11`/`0x12` forever.
2. The net service never sends raw ops `0x30`–`0x32` toward a client; a reactor
   receiving them logs and drops (§7).
3. Attacker-controlled remote bytes exist only inside `NetResponse::Data`
   payloads at offset ≥ 2 (postcard variant tag + length varint) — they can
   never occupy byte-0, so `(sender_tid, byte0)` classification is unforgeable.
4. `NetRequest` variants 17/18 postcard-encode to byte-0 `0x11`/`0x12` — the
   same values as the two frames above. Safe **by direction only** (requests
   flow client→net; the frames flow net→client / same-cell→reactor). Therefore:
   the net service tid must never be a reactor's interest owner, and any
   `NetRequest` growth past variant 18 (byte-0 `0x13`+) MUST re-check this
   table before claiming the next index.

### 10.3 Interest registration

`NetRequest::NotifyRegister { cap_id: u32, interest: u8 }` (variant 17) and
`NotifyDeregister { cap_id: u32 }` (variant 18) — **append-only**; discriminants
0–16 are frozen. Interest bits: `READABLE 0x01 · WRITABLE 0x02` (ERROR/HUP are
always-on, unmaskable). Rules:

- Owner = the tid that sent `NotifyRegister`; edges go ONLY to that tid.
  Re-register replaces the interest mask. `TcpClose`/UDP close imply deregister.
- **Registration edge:** registering (or re-registering) immediately emits an
  edge for every interest bit currently level-true — closes the
  register-after-data race (mio semantics).
- Non-owner `NotifyRegister`/ops on a cap → typed `Err(NOT_OWNER)` (fail-loud §7).

### 10.4 Edge semantics + delivery

- **Edge-triggered:** one edge per false→true transition per interest bit.
  The client MUST drain until `WouldBlock`; an undrained level-true socket
  produces no further edges.
- Multiple transitions coalesce: the net cell keeps at most **one pending edge
  slot per (owner, cap)**, OR-merging event bits.
- Fan-out uses `sys_try_send` (§6 — never block on a client). A failed try_send
  keeps the edge in its pending slot and retries next loop iteration until
  delivered or deregistered — a dropped edge is **deferred, never lost**.
  Bounded by construction (≤ 1 slot per interest).

### 10.5 `REACTOR_WAKE` + the kernel same-cell fallback

`notify()` (waking a reactor parked in recv, from another thread of the same
cell or from itself before parking) sends the 1-byte frame `[0x12]` via
`sys_try_send(reactor_tid, ..)`. The kernel's `pending_msgs` fallback (§6,
previously input-service-only) is extended to queue a try_send **iff** the
sender's cell == target's cell **and** byte-0 == `0x12` **and** no same-cell
`0x12` is already queued (wakes are idempotent — coalesced to one slot). All
other same-cell try_sends keep strict drop-if-not-ready.

Because every recv path drains `pending_msgs` mask-honoring on entry, a wake
queued while the reactor was not yet parked is returned at its next recv
entry — no new syscall, and the wake is never *lost*. **SMP caveat:** the
drain and the park take the scheduler lock separately, so a wake landing in
the gap between them is seen only at the *next* recv entry — i.e. delivery
may defer up to one timeout period. Consequently a reactor MUST park with
`sys_recv_timeout` (bounded tick), NEVER bare `sys_recv` — with a bare recv
the deferred wake would be a true lost wakeup.

### 10.6 One recv consumer per tid + demux

**Exactly one code path may recv on a given tid.** A reactor owns wildcard
`sys_recv_timeout(0, ..)` on its own tid and classifies every message:

| Match `(sender, byte0)` | Route |
|---|---|
| net tid, `0x11` | fire waker for the handle; unknown/closed handle → log+drop |
| net tid, ≤ `0x0F` | postcard `NetResponse` → the reactor's in-flight request slot |
| same cell, `0x12` | wake — return from wait (spurious-safe) |
| `0xAC` / `0x10` | forward to the app queue (never dropped) |
| anything else | log + drop (§7) — never decode-guess |

`AppContext::run`/`run_with_lifecycle` on the same tid as a reactor is
**forbidden** (two wildcard consumers = §8.2 poisoning); ostd enforces via a
per-task recv-owner claim that panics at startup on double-claim. Blocking
request/reply on *other* threads keeps the §2 masked-recv rule unchanged —
delivery is tid-targeted, so a sibling's masked recv and the reactor's wildcard
recv cannot steal each other's messages.

### 10.7 Handle namespace (frozen)

The `u32` socket handle is provider-local, allocated monotonically from 1,
**never reused** within a provider's lifetime, `Err` on exhaustion — stale-edge
handling is therefore drop-unknown-handle at the reactor. The std-layer
`AsCellHandle` ABI over this value (class-tagged `u32`) is frozen in
`.agents/260722-0917-g4-full-std-tier1/design-p25-readiness-protocol-handle-abi.md` §D7.

---

## 11. Caller attestation — Ratified 2026-07-30

> How a service learns **which cell** is calling it. Required reading before
> putting an authorization check in any service.

### 11.1 The problem

`sys_recv` returns a **tid**, and a tid is not a cell:

- A cell spawned by the loader gets `cell_id == CellId(tid)`, so for it the two
  coincide — by accident of the spawn path, not by contract.
- A **thread** gets its own tid while inheriting its parent's `cell_id`. A service
  that built `CellId(sender)` therefore invented a cell that does not exist, and
  charged that thread's quota to a ledger row nothing owned.

Deriving identity from the request is worse. The nearest thing to a cell's name in
the system is the last component of the `path_hint` its spawner passed to
`SpawnFromPath` / `SpawnFromElf`, and a spawner chooses that string freely: a cell
spawned as `path_hint = "/bin/vfs"` is named `vfs`. Cell signatures cover the ELF
bytes, not the path, so nothing rejects the lie. **Any ACL keyed on a cell name is
forgeable.** `CapSet` is safe there (the ceiling bounds it, and a lied-about hint
can only lose privilege); a service-side ACL is not.

### 11.2 The mechanism

A receiver opts in by passing `RECV_ATTEST_CALLER` as the **fourth argument of
`ViSyscall::Recv`** — a register that was unused and that every pre-existing
caller passes as 0. `ostd::syscall::sys_recv_attested` is the wrapper.

The kernel then writes a `CallerIdentity` (`cell_id`, `generation`, `sender_tid`;
32 bytes, LE, tagged) into the **last `CALLER_IDENTITY_LEN` bytes of that
receiver's own recv buffer**, and does so **after** copying the payload. Read it
with `CallerIdentity::from_recv_buf(&buf)`.

Why the tail and not a message field: byte 0 is the postcard discriminant, so
widening a request enum or prefixing the frame moves every following byte — the
failure mode §8.1 was built on. `decode` (`take_from_bytes`) consumes exactly one
message and ignores the rest, so a fixed-offset trailer past the payload is
invisible to every existing parser.

### 11.3 Normative rules

- **Absent identity means deny.** `from_recv_buf` returning `None` — no trailer, a
  garbage tail, or `cell_id == 0` — is "unknown caller". Refuse the request. Do
  not fall back to the sender tid, and do not treat it as a caller that merely
  owns nothing: owning nothing still reads everything unowned.
- **Opting in reserves the tail** (§5). Do not expect payload bytes there.
- **The kernel writes the trailer last**, so a sender that pads its message across
  the whole buffer cannot pre-place a forged one.
- **Identity is per cell, not per task.** A thread reports its parent cell, which
  is what makes one attestation serve both authorization and accounting.
- `generation` is a monotonic cell epoch, inherited by a cell's threads. A service
  that holds state against a `CellId` — open handles, pending reads — MUST compare
  the generation too, so a successor cell under a recycled id does not inherit its
  predecessor's state. `generation == 0` means "not attested on this path"; refuse
  to record durable state for it.
- `Recv` and `TryRecv` attest; `RecvTimeout` and `RecvScatter` do **not**.
  `RecvTimeout` already uses the fourth argument for its deadline, and
  `RecvScatter` has no single buffer tail to write. A service that authorizes and
  needs a deadline passes the timeout in `Recv`'s `a3` bits 8–31
  (`abi::caller_identity::recv_flags`, Phase 12 W2): the trailer rule holds, and
  expiry is the generic error sentinel, never sender 0.
- **The trailer must name the sender.** `ostd::service::serve` accepts a trailer
  only when its `sender_tid` equals the returned sender; a death record (sender =
  the dead root tid) carries none.

### 11.4 Direct (non-`ecall`) service calls

**Status: accepted Tier-1 rewrite; no direct dispatch exists.** The unreachable `fast_ipc`
scaffolding was deleted in Phase 11 (§9 amendment 2026-11-12); every call uses the governed
message path.

A future direct path would bypass the trap, so there would be no sender tid and nothing in the
arguments would be trustworthy. It MUST derive identity from live scheduler state, never from a
cell-chosen argument. `TrustedHandle<T>` is advisory and is not an authorization control.

A future fast-path handler MUST authorize exactly as its `ecall` counterpart does and MUST carry
a measured release gate for its maximum interrupt-off duration. No VFS operation returns a raw
pointer: `GetFile`/`DataPtr` are tombstones (§9, 2026-11-21), so no fast path may reintroduce
one; file bytes leave VFS only as bounded inline copies or through a caller-owned grant.

The file-handle ABI added in Phase 04 stays on the ordinary attested message
path as well. `OpenFileAt` / `ReadFileHandle` / `CloseFile` are message-only,
there is no fast arm for them, and their state remains VFS-owned and
session-scoped.

---

## 12. Addendum: Tier 2 Native Domain IPC & Boundary Contracts

**Ratified 2026-09-19** (ADR-0015 & Spec 22 Gate):

### 12.1 Copied IPC across Domain Boundaries
1. **`TaskCopyView` Contract**:
   - Khi một tác vụ gửi hoặc nhận thông điệp IPC (`sys_send`, `sys_recv`), kernel sử dụng `TaskCopyView::of(task)`.
   - Đối với **Tier 1 SAS**: Dữ liệu có thể đọc/ghi trực tiếp qua con trỏ bộ nhớ dùng chung.
   - Đối với **Tier 2 Domain**: Toàn bộ thao tác sao chép con trỏ người dùng (`user_copy`) phải chạy qua hai pha:
     - **Probe pass**: Kiểm tra tính hợp lệ số học của dải địa chỉ (không tràn số, không null, không trỏ vào dải kernel/supervisor, thuộc vùng địa chỉ hợp lệ của domain).
     - **Guarded copy pass**: Bọc việc dereference con trỏ trong rào chắn lỗi có thể phục hồi (`user_copy_guard`). Nếu người dùng truyền địa chỉ unmapped, lỗi Page Fault sẽ kích hoạt cơ chế rewind thanh ghi `sepc` về landing pad của kernel và trả về mã lỗi `SyscallError::InvalidInput` thay vì gây kernel panic.
2. **Loại bỏ con trỏ thô xuyên ranh giới**:
   - Các quy ước con trỏ nhận dạng thô (như `DataPtr` cũ) bị cấm xuyên qua ranh giới Domain. Mọi trao đổi đều thông qua thông điệp sao chép qua buffer của kernel.

### 12.2 Inter-Domain Zero-Copy Grants
1. **Ánh xạ trang Grant vào Domain**:
   - Khi Domain cell phân bổ grant thông qua `Syscall::GrantRegister`, kernel phân bổ khung trang vật lý và ánh xạ trực tiếp vào bảng trang Sv39 của Domain dưới dạng `USER+RW` qua `space.map_grant_page(va, pa, flags)`.
   - Khi giải phóng grant qua `Syscall::GrantUnregister`, kernel thu hồi ánh xạ khỏi bảng trang domain qua `space.unmap_grant_page(va)` trước khi hoàn trả khung trang vật lý về `FRAME_ALLOCATOR`.
2. **Grantee Domain Slicing**:
   - Khi một Domain cell là người thụ hưởng (grantee) gọi `Syscall::GrantSlice` đối với grant được cấp quyền, kernel ánh xạ các trang nhớ của grant vào bảng trang domain của grantee.

### 12.3 Private-root grant lifecycle — Ratified 2026-09-28

Normative cutover contract for `Grant*` between two Tier-2 private roots. Public syscall
numbers and result conventions are unchanged (`libs/abi`, `libs/types` are frozen); the
alloc-safe sentinel for `GrantAlloc`/`GrantRegister` stays `0` and the "not authorized"
sentinel for `GrantSlice` stays `usize::MAX`.

1. **Endpoint identity.** The `target_cell` field of `GrantShare` names the receiving task
   (tid), exactly as the SAS path uses it. The kernel re-resolves the receiving *cell id and
   cell generation* at share time and stores them in the one grant record, so a recycled tid
   cannot inherit a grant and a stale `(cell, generation)` cannot be re-shared. Endpoints are
   task-scoped; the cell-wide root is reached only through the caller's own live task.
2. **Pairing.** Only `private-root owner → private-root receiver` is representable. A
   mixed `SAS ↔ private-root` pair is refused in both directions: the SAS receiver has no
   mapping of the domain owner's frames, and the domain receiver's PTE could not be revoked
   from the SAS side. SAS→SAS keeps today's zero-copy behaviour untouched and does not use
   the lifecycle record.
3. **Virtual identity and collision.** The receiver VA is the grant's physical base. A base
   at or above `USER_LIMIT` (`1 << 38`) or already present in the receiver root's ledger
   fails the operation before anything is published — there is no alternate-VA fallback and
   no silent widening.
4. **Permission and NX policy.** `ReadOnly` → `R+NX`, `ReadWrite` → `RW+NX`. Both are
   published USER in the receiver's root only. Genuine write-only is refused for a domain
   pair until it has a ratified representation. The owner's own mapping is `RW+NX`, and the
   backing is never published USER in the SAS/global root.
5. **Page count.** One record covers `size.div_ceil(4096)` pages of a single contiguous
   allocation (capped by `MAX_GRANT_PAGES`). The owner maps the whole range at allocation;
   the receiver maps the whole range at share/slice. Every page is transactional: a failure
   undoes the pages already mapped (with acknowledgement) and releases the frames instead of
   publishing a partial raw pointer.
6. **State and failure semantics.** The record is `Live → Revoking → Revoked`. `Revoking`
   refuses new slices and shares. Revoke is synchronous with respect to security: mark
   `Revoking`, release every table lock, drain copy readers, unmap the receiver PTE, await
   the local-and-remote invalidation, unmap the owner PTE, then release the frames. An
   unacknowledged invalidation is never treated as success: the frames stay retained with the
   record and the caller receives the bounded existing error, so the operation is idempotent
   and a retry (including a task-retirement sweep) completes it. Receiver death drains only
   the receiver half and leaves the owner's ownership and frames intact.
7. **DMA.** `GrantDma` remains denied for a private-root caller, so no pin or IOMMU
   publication can exist on a domain grant. DMA-visible memory therefore never takes part in
   this lifecycle; a domain grant's frames become reusable as soon as its revoke is
   acknowledged.
